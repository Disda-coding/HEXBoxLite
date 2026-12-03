//! 更新链路端到端自测：本地起一个 HTTP 服务当「发布服务器」，把
//! 「查清单 → 下载 → sha256 → minisign 验签 → 解包 → 换文件」整条走一遍。
//!
//! ```text
//! cargo run --example update_selftest
//! ```
//!
//! 不联网、不动本机安装目录（用临时目录假装安装位置）；有任何一项不对就非零退出。

mod common;

use anyhow::{bail, Context, Result};
use hexlite_lib::update;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

static FAILS: AtomicUsize = AtomicUsize::new(0);
static ROUTES: OnceLock<Arc<Mutex<HashMap<String, Vec<u8>>>>> = OnceLock::new();

fn main() -> Result<()> {
    let root = std::env::temp_dir().join(format!("hexlite-update-selftest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root)?;
    println!("工作目录 {}\n", root.display());

    // 1) 发版方密钥（自测临时密钥，跟项目内嵌的那把无关）
    let pair = common::keygen()?;
    println!("[准备] 临时签名密钥 {}", pair.keyid_hex());

    // 2) 造「新版本」发布包
    let zip_path = root.join("HexLite_9.9.9_x64.zip");
    make_zip(
        &zip_path,
        &[
            ("hexlite.exe", b"MZ new build".as_slice()),
            ("models/fake.onnx", b"model v2".as_slice()),
            ("README.md", b"new readme".as_slice()),
        ],
    )?;
    let data = std::fs::read(&zip_path)?;
    let digest = hex(&Sha256::digest(&data));
    let sig_text = common::sign_text(&pair, &data, "HexLite_9.9.9_x64.zip", 1_766_000_000);
    println!("[准备] 包 {} 字节 sha256 {}", data.len(), &digest[..16]);

    // 3) 本地发布服务
    let routes: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::new(Mutex::new(HashMap::new()));
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    routes.lock().unwrap().insert("/payload.zip".into(), data.clone());
    let mut tampered = data.clone();
    let mid = tampered.len() / 2;
    tampered[mid] ^= 0x01;
    routes.lock().unwrap().insert("/tampered.zip".into(), tampered);
    ROUTES.set(routes.clone()).ok();
    serve(listener, routes.clone());
    println!("[准备] 本地发布服务 http://127.0.0.1:{}\n", port);

    let base = format!("http://127.0.0.1:{}", port);
    let manifest_url = format!("{}/latest.json", base);

    // ---------------- A. 正常一版
    put(
        "/latest.json",
        manifest("9.9.9", &format!("{}/payload.zip", base), data.len() as u64, Some(&digest), Some(&sig_text)),
    );
    match update::check(&manifest_url, &pair.pub_text, false) {
        Ok(s) if s.phase == "available" && s.version == "9.9.9" => {
            ok(&format!("A 检查更新：本机 v{}，远端 v{}，phase={}", s.current, s.version, s.phase));
        }
        Ok(s) => bad(&format!("A 检查更新：phase={} version={}", s.phase, s.version)),
        Err(e) => bad(&format!("A 检查更新失败：{}", first_line(&format!("{:#}", e)))),
    }

    let staged = match update::pending_manifest() {
        Some(m) => match update::stage(&m, &pair.pub_text, |_, _| {}) {
            Ok(s) if s.files == 3 && s.dir.join("hexlite.exe").is_file() => {
                ok(&format!("A 下载 + 验签 + 解包：{} 个文件，{} 字节", s.files, s.bytes));
                Some(s)
            }
            Ok(s) => {
                bad(&format!("A 解包结果不对：{} 个文件，{}", s.files, s.dir.display()));
                Some(s)
            }
            Err(e) => {
                bad(&format!("A 解包失败：{}", first_line(&format!("{:#}", e))));
                None
            }
        },
        None => {
            bad("A 检查后没留下待装清单");
            None
        }
    };

    // ---------------- B/C/D/E 负例
    let m = manifest("9.9.8", &format!("{}/tampered.zip", base), 0, Some(&digest), Some(&sig_text));
    expect_err("B 篡改包（清单带 sha256）", update::stage(&m, &pair.pub_text, |_, _| {}), &["sha256"]);

    let m = manifest("9.9.8", &format!("{}/tampered.zip", base), 0, None, Some(&sig_text));
    expect_err("C 篡改包（清单没写 sha256，只能靠签名）", update::stage(&m, &pair.pub_text, |_, _| {}), &["签名"]);

    let m = manifest("9.9.8", &format!("{}/payload.zip", base), 0, None, Some(&sig_text));
    expect_err("D 换成项目正式公钥（key id 必须对不上）", update::stage(&m, update::EMBEDDED_PUBKEY, |_, _| {}), &["密钥 ID"]);

    let m = manifest("9.9.8", &format!("{}/payload.zip", base), 0, None, None);
    expect_err("E 清单里没有签名", update::stage(&m, &pair.pub_text, |_, _| {}), &["签名"]);

    // ---------------- F. 版本没变
    put(
        "/latest.json",
        manifest(update::current(), &format!("{}/payload.zip", base), data.len() as u64, Some(&digest), Some(&sig_text)),
    );
    match update::check(&manifest_url, &pair.pub_text, false) {
        Ok(s) if s.phase == "latest" && update::pending_manifest().is_none() => {
            ok("F 同版本：phase=latest，不留待装清单");
        }
        Ok(s) => bad(&format!("F 同版本却报 {}（{}）", s.phase, s.version)),
        Err(e) => bad(&format!("F 同版本检查失败：{}", first_line(&format!("{:#}", e)))),
    }

    // ---------------- G. 真跑一次换文件脚本
    if let Some(staged) = &staged {
        let dest = root.join("install");
        std::fs::create_dir_all(dest.join("models"))?;
        std::fs::write(dest.join("hexlite.exe"), b"MZ old build")?;
        std::fs::write(dest.join("README.md"), b"old readme")?;
        std::fs::write(dest.join("user-notes.txt"), b"keep me")?;
        let log = root.join("update.log");

        let plan = update::ApplyPlan {
            stage: staged.dir.clone(),
            dest: dest.clone(),
            exe: dest.join("hexlite.exe"),
            version: "9.9.9".into(),
            // 不存在的 PID：脚本等一轮就往下走
            pid: 999_999,
            launch: false,
            log: log.clone(),
        };
        let script = root.join("apply.cmd");
        std::fs::write(&script, update::build_apply_script(&plan))?;
        let out = std::process::Command::new("cmd").arg("/c").arg(&script).output().context("跑更新脚本失败")?;
        let logtxt = std::fs::read_to_string(&log).unwrap_or_default();

        let exe_now = std::fs::read(dest.join("hexlite.exe")).unwrap_or_default();
        let readme_now = std::fs::read(dest.join("README.md")).unwrap_or_default();
        let kept = dest.join("user-notes.txt").is_file();
        let model = dest.join("models/fake.onnx").is_file();
        let stage_gone = !staged.dir.exists();
        let bak_gone = !dest.join("hexlite.exe.bak").exists();

        if exe_now == b"MZ new build" && readme_now == b"new readme" && kept && model && stage_gone && bak_gone {
            ok("G 换文件脚本：exe/README 已换新，models 到位，用户自己的文件没被删，备份与 staging 已清");
        } else {
            bad(&format!(
                "G 换文件脚本结果不对：exe={} readme={} 用户文件={} model={} staging已删={} 备份已清={} 日志=[{}] 退出码={:?}",
                exe_now == b"MZ new build",
                readme_now == b"new readme",
                kept,
                model,
                stage_gone,
                bak_gone,
                logtxt.trim().replace(['\r', '\n'], " | "),
                out.status.code()
            ));
        }
    }

    let fails = FAILS.load(Ordering::Relaxed);
    println!("\n失败 {} 项（B/C/D/E 是故意失败的负例，通过会打印 PASS）", fails);
    let _ = std::fs::remove_dir_all(&root);
    if fails > 0 {
        bail!("自测有 {} 项没过", fails);
    }
    println!("全部通过");
    Ok(())
}

fn ok(msg: &str) {
    println!("PASS  {}", msg);
}

fn bad(msg: &str) {
    FAILS.fetch_add(1, Ordering::Relaxed);
    println!("FAIL  {}", msg);
}

fn expect_err(what: &str, r: Result<update::Staged>, wants: &[&str]) {
    match r {
        Ok(_) => bad(&format!("{}：本该失败却成功了", what)),
        Err(e) => {
            let msg = format!("{:#}", e);
            if wants.iter().any(|w| msg.contains(w)) {
                ok(&format!("{}：{}", what, first_line(&msg)));
            } else {
                bad(&format!("{}：错误信息不含「{}」，实际 {}", what, wants.join("/"), first_line(&msg)));
            }
        }
    }
}

fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or("").chars().take(96).collect()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{:02x}", x)).collect()
}

fn manifest(version: &str, url: &str, size: u64, sha256: Option<&str>, signature: Option<&str>) -> String {
    let mut platform = serde_json::json!({ "url": url, "size": size });
    if let Some(s) = sha256 {
        platform["sha256"] = serde_json::json!(s);
    }
    if let Some(sig) = signature {
        platform["signature"] = serde_json::json!(sig);
    }
    serde_json::json!({
        "version": version,
        "notes": "自测版：修了三个 bug，加了两个功能",
        "pub_date": "2026-12-03T10:00:00Z",
        "platforms": { update::platform_key(): platform }
    })
    .to_string()
}

fn put(path: &str, body: &str) {
    if let Some(r) = ROUTES.get() {
        r.lock().unwrap().insert(path.to_string(), body.as_bytes().to_vec());
    }
}

fn make_zip(path: &Path, files: &[(&str, &[u8])]) -> Result<()> {
    let f = std::fs::File::create(path)?;
    let mut w = zip::ZipWriter::new(f);
    for (name, body) in files {
        w.start_file(*name, zip::write::SimpleFileOptions::default())?;
        w.write_all(body)?;
    }
    w.finish()?;
    Ok(())
}

/// 极简 HTTP：够 ureq 用（支持 Content-Length 与 Connection: close）
fn serve(listener: TcpListener, routes: Arc<Mutex<HashMap<String, Vec<u8>>>>) {
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let routes = routes.clone();
            std::thread::spawn(move || {
                let mut stream = stream;
                let mut buf = [0u8; 4096];
                let n = match stream.read(&mut buf) {
                    Ok(n) => n,
                    Err(_) => return,
                };
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_string();
                let body = routes.lock().unwrap().get(&path).cloned().unwrap_or_default();
                let (code, reason) = if body.is_empty() { (404, "Not Found") } else { (200, "OK") };
                let head = format!(
                    "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n",
                    code,
                    reason,
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            });
        }
    });
}
