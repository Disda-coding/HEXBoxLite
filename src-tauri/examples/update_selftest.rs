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
    // --dir <dist 目录>：不造假的包，直接把真实发布产物（latest.json + zip + 签名）
    // 用内置公钥从头验一遍，等于「如果这就是线上发布，客户端能不能装」。
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(i) = args.iter().position(|a| a == "--dir") {
        let dir = args.get(i + 1).context("--dir 后面要跟发布目录")?;
        return real_dir(Path::new(dir));
    }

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
    routes.lock().unwrap().insert("/HexLite_9.9.9_x64.zip".into(), data.clone());
    let mut tampered = data.clone();
    let mid = tampered.len() / 2;
    tampered[mid] ^= 0x01;
    routes.lock().unwrap().insert("/bad/HexLite_9.9.9_x64.zip".into(), tampered);
    ROUTES.set(routes.clone()).ok();
    serve(listener, routes.clone());
    println!("[准备] 本地发布服务 http://127.0.0.1:{}\n", port);

    let base = format!("http://127.0.0.1:{}", port);
    let manifest_url = format!("{}/latest.json", base);

    // ---------------- A. 正常一版
    put(
        "/latest.json",
        &manifest("9.9.9", &format!("{}/HexLite_9.9.9_x64.zip", base), data.len() as u64, Some(&digest), Some(&sig_text)),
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
    let m = manifest("9.9.8", &format!("{}/bad/HexLite_9.9.9_x64.zip", base), 0, Some(&digest), Some(&sig_text));
    expect_err("B 篡改包（清单带 sha256）", update::stage(&m, &pair.pub_text, |_, _| {}), &["sha256"]);

    let m = manifest("9.9.8", &format!("{}/bad/HexLite_9.9.9_x64.zip", base), 0, None, Some(&sig_text));
    expect_err("C 篡改包（清单没写 sha256，只能靠签名）", update::stage(&m, &pair.pub_text, |_, _| {}), &["签名"]);

    let m = manifest("9.9.8", &format!("{}/HexLite_9.9.9_x64.zip", base), 0, None, Some(&sig_text));
    expect_err("D 换成项目正式公钥（key id 必须对不上）", update::stage(&m, update::EMBEDDED_PUBKEY, |_, _| {}), &["密钥 ID"]);

    let m = manifest("9.9.8", &format!("{}/HexLite_9.9.9_x64.zip", base), 0, None, None);
    expect_err("E 清单里没有签名", update::stage(&m, &pair.pub_text, |_, _| {}), &["签名"]);

    // ---------------- F. 版本没变
    put(
        "/latest.json",
        &manifest(update::current(), &format!("{}/HexLite_9.9.9_x64.zip", base), data.len() as u64, Some(&digest), Some(&sig_text)),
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

/// 拿真实的发布产物验一遍：清单/包/签名都是 `build.ps1 -Release` 出来的那份
fn real_dir(dir: &Path) -> Result<()> {
    let manifest_path = dir.join("latest.json");
    let text = std::fs::read_to_string(&manifest_path)
        .with_context(|| format!("读不到 {}，先跑 build.ps1 -Release", manifest_path.display()))?;
    let mut manifest: update::Manifest = serde_json::from_str(&text).context("latest.json 不是合法清单")?;

    // 把包地址换成本地 HTTP，其余字段（sha256 / 签名）原样保留
    let entry = manifest.entry().cloned().context("清单里没有 windows-x86_64")?;
    let asset = entry
        .url
        .split('/')
        .next_back()
        .context("清单里的下载地址没有文件名")?
        .to_string();
    let zip = dir.join(&asset);
    if !zip.is_file() {
        bail!("清单指向的包不在目录里：{}", zip.display());
    }

    let routes: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::new(Mutex::new(HashMap::new()));
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    routes.lock().unwrap().insert(format!("/{}", asset), std::fs::read(&zip)?);
    routes.lock().unwrap().insert("/latest.json".into(), text.clone().into_bytes());
    ROUTES.set(routes.clone()).ok();
    serve(listener, routes.clone());

    let local = format!("http://127.0.0.1:{}/{}", port, asset);
    println!("发布目录 {}", dir.display());
    println!("清单版本 v{}，包 {}（{}）", manifest.version, asset, human(entry.size));
    println!("本地地址 {}\n", local);

    if let Some(p) = manifest.platforms.get_mut(update::platform_key()) {
        p.url = local;
    }

    match update::check(&format!("http://127.0.0.1:{}/latest.json", port), update::EMBEDDED_PUBKEY, false) {
        Ok(s) => ok(&format!("清单可读且内嵌公钥认它：本机 v{}，远端 v{}，phase={}", s.current, s.version, s.phase)),
        Err(e) => bad(&format!("清单检查失败：{}", first_line(&format!("{:#}", e)))),
    }

    match update::stage(&manifest, update::EMBEDDED_PUBKEY, |_, _| {}) {
        Ok(s) => ok(&format!(
            "真实包通过 sha256 + minisign 并解包：{} 个文件，{}（含 {}）",
            s.files,
            human(s.bytes),
            if s.dir.join("hexlite.exe").is_file() { "hexlite.exe" } else { "根目录 exe" }
        )),
        Err(e) => bad(&format!("真实包没通过：{}", first_line(&format!("{:#}", e)))),
    }

    let fails = FAILS.load(Ordering::Relaxed);
    println!("\n失败 {} 项", fails);
    if fails > 0 {
        bail!("真实产物校验没过");
    }
    Ok(())
}

fn human(n: u64) -> String {
    if n >= 1024 * 1024 {
        format!("{:.1} MB", n as f64 / 1024.0 / 1024.0)
    } else if n >= 1024 {
        format!("{:.0} KB", n as f64 / 1024.0)
    } else {
        format!("{} B", n)
    }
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

fn manifest(version: &str, url: &str, size: u64, sha256: Option<&str>, signature: Option<&str>) -> update::Manifest {
    let mut platforms = HashMap::new();
    platforms.insert(
        update::platform_key().to_string(),
        update::Platform {
            url: url.to_string(),
            size,
            sha256: sha256.map(str::to_string),
            signature: signature.map(str::to_string),
            signature_url: None,
        },
    );
    update::Manifest {
        version: version.to_string(),
        notes: "自测版：修了三个 bug，加了两个功能".into(),
        pub_date: Some("2026-12-03T10:00:00Z".into()),
        platforms,
    }
}

fn put(path: &str, m: &update::Manifest) {
    if let Some(r) = ROUTES.get() {
        let body = serde_json::to_vec(m).expect("清单序列化");
        r.lock().unwrap().insert(path.to_string(), body);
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
