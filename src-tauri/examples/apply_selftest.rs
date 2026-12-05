//! 更新脚本「真执行」自测：验证 apply 脚本在 DETACHED_PROCESS + CREATE_NO_WINDOW
//! 下能走完，不会像旧版那样卡死在 `tasklist | find`（find 从 stdin 读，脱离控制台时挂死）。
//!
//! ```text
//! cargo run --example apply_selftest
//! ```
//!
//! 做法：造一个假的「安装目录」和一个假「exe」（用 ping 冒充，能撑几秒），
//! 让脚本去等这个假 exe 退出，然后验证：等待循环能退出、文件被覆盖、log 写出来了、
//! 没有任何残留进程、且全程不弹控制台窗口。

use anyhow::{bail, Context, Result};
use hexlite_lib::update;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn main() -> Result<()> {
    let root = std::env::temp_dir().join(format!("hexlite-apply-selftest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dest = root.join("app");
    let stage = root.join("stage");
    std::fs::create_dir_all(&dest)?;
    std::fs::create_dir_all(&stage)?;

    println!("工作目录 {}\n", root.display());

    // 假 exe：复制一个系统里的 ping.exe 当「正在运行的旧程序」
    let fake_exe = dest.join("hexlite.exe");
    let ping = PathBuf::from(r"C:\Windows\System32\ping.exe");
    if !ping.is_file() {
        bail!("找不到 {}，没法造假 exe", ping.display());
    }
    std::fs::copy(&ping, &fake_exe)?;

    // staging 里放「新版」：一个可辨识内容的文件 + 一个假 exe
    std::fs::write(stage.join("VERSION.txt"), "9.9.9-NEW")?;
    // 新版 exe 用 notepad（和假旧进程 ping 不同源，避免 kill 后句柄未释放）
    std::fs::copy(r"C:\Windows\System32\notepad.exe", stage.join("hexlite.exe"))?;

    // 起一个「旧进程」占住 PID：ping 自己 30 秒（脚本必须等它退出）
    let mut child = std::process::Command::new(&fake_exe)
        .args(["-n", "30", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("起假 exe 失败")?;
    let old_pid = child.id();
    println!("[准备] 假旧进程 PID {}（占位 30 秒，脚本必须等它退出）", old_pid);

    // 造 ApplyPlan，launch=false（不真启动新 exe，避免拉起 ping）
    let log = root.join("update.log");
    let plan = update::ApplyPlan {
        stage: stage.clone(),
        dest: dest.clone(),
        exe: fake_exe.clone(),
        version: "9.9.9".into(),
        pid: old_pid,
        launch: false,
        log: log.clone(),
    };
    let script_text = update::build_apply_script(&plan);
    let script = root.join("apply-test.cmd");
    std::fs::write(&script, &script_text)?;
    println!("[准备] 脚本 {}\n", script.display());

    // ---- 断言 1：不能有会挂死的管道 find ----
    let mut fails = 0;
    if script_text.contains("| find ") || script_text.contains("|find ") {
        println!("FAIL  脚本里还有 `| find`（脱离控制台时会挂死）");
        fails += 1;
    } else {
        println!("PASS  脚本不含 `| find` 管道");
    }
    if script_text.contains("findstr") && script_text.contains("hl-wait-") {
        println!("PASS  改用 findstr 读临时文件");
    } else {
        println!("FAIL  没找到 findstr + 临时文件的写法");
        fails += 1;
    }
    if script_text.contains("xcopy") && !script_text.contains("robocopy") {
        println!("PASS  用 xcopy 而非 robocopy（robocopy 脱离控制台时静默失败）");
    } else {
        println!("FAIL  还在用 robocopy（detached 下会静默不拷文件）");
        fails += 1;
    }

    // ---- 真执行：用和 launch_apply 一样的标志起脚本 ----
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut c = std::process::Command::new("cmd");
        c.arg("/c").arg(&script)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = std::process::Command::new("cmd");
        c.arg("/c").arg(&script);
        c
    };

    let t0 = Instant::now();
    let script_proc = cmd.spawn().context("起脚本失败")?;
    let script_pid = script_proc.id();
    println!("[执行] 脚本 PID {}，开始等旧进程退出…", script_pid);

    // 2 秒后杀掉假旧进程，模拟「用户关掉了程序」
    std::thread::sleep(Duration::from_secs(2));
    let _ = child.kill();
    let _ = child.wait();
    // OS 释放文件句柄需要一点时间，kill 完立刻 xcopy 可能撞上「拒绝访问」
    std::thread::sleep(Duration::from_millis(800));
    println!("[执行] 已杀旧进程 PID {}（用时 {:.1}s）", old_pid, t0.elapsed().as_secs_f32());

    // ---- 断言 2：脚本必须在超时内自己走完（不能挂死）----
    let deadline = Duration::from_secs(20);
    let mut done = false;
    while t0.elapsed() < deadline {
        if !pid_alive(script_pid) {
            done = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    let elapsed = t0.elapsed().as_secs_f32();

    if done {
        println!("PASS  脚本自己退出了（总用时 {:.1}s，未挂死）", elapsed);
    } else {
        println!("FAIL  脚本 {} 秒还没退出 —— 卡死了", deadline.as_secs());
        kill_tree(script_pid);
        fails += 1;
    }

    // ---- 断言 3：没有残留的 find/findstr/tasklist 子进程 ----
    // 脚本退出后文件系统落定还要一点时间（xcopy 的写入、del 自删）
    std::thread::sleep(Duration::from_millis(1500));
    if let Some(leftover) = find_children(script_pid) {
        println!("FAIL  脚本留下残留子进程：{}", leftover);
        fails += 1;
    } else {
        println!("PASS  没有残留子进程（find/findstr/tasklist 都干净退出）");
    }

    // ---- 断言 4：文件真的被覆盖了 ----
    let ver = dest.join("VERSION.txt");
    if ver.is_file() && std::fs::read_to_string(&ver).unwrap_or_default().contains("9.9.9-NEW") {
        println!("PASS  staging 的新文件已覆盖到安装目录");
    } else {
        println!("FAIL  新文件没覆盖过去（VERSION.txt 缺失或内容不对）");
        fails += 1;
    }

    // ---- 断言 5：log 写出来了（说明走到了安装那步，不是卡在等待循环）----
    if log.is_file() {
        // log 是 cmd 写的 GBK，中文读出来是乱码；按行数 + ASCII 特征判断更稳
        let raw = std::fs::read(&log).unwrap_or_default();
        let txt = String::from_utf8_lossy(&raw);
        let lines = txt.lines().filter(|l| !l.trim().is_empty()).count();
        let has_ver = txt.contains("v9.9.9");
        let has_dest = txt.contains("hexlite-apply-selftest");
        if lines >= 2 && has_ver && has_dest {
            println!("PASS  update.log 有 {} 行，含版本号和目标路径", lines);
        } else {
            println!("FAIL  update.log 内容不对（{} 行）：\n{}", lines, txt);
            fails += 1;
        }
    } else {
        println!("FAIL  update.log 没生成 —— 脚本没走到安装那步（卡在等待循环）");
        fails += 1;
    }

    // ---- 断言 6：临时等待文件被清掉 ----
    let leftover_tmp: Vec<_> = std::fs::read_dir(std::env::temp_dir())
        .ok()
        .map(|rd| rd.filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("hl-wait-"))
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect())
        .unwrap_or_default();
    if leftover_tmp.is_empty() {
        println!("PASS  临时等待文件已清理");
    } else {
        println!("WARN  临时文件残留：{:?}（不影响功能）", leftover_tmp);
    }

    // ---- 断言 7：备份 exe 已删除 ----
    if dest.join("hexlite.exe.bak").exists() {
        println!("FAIL  备份 hexlite.exe.bak 没删掉");
        fails += 1;
    } else {
        println!("PASS  备份 exe 已清理");
    }

    if fails > 0 {
        println!("\n=== 现场保留：{} ===", root.display());
        println!("--- update.log ---\n{}", std::fs::read_to_string(&log).unwrap_or_default());
        let xo = std::env::temp_dir().join("xcopy-out.txt");
        if xo.is_file() {
            println!("--- xcopy 真实输出 ---\n{}", std::fs::read_to_string(&xo).unwrap_or_default());
        }
        println!("--- app 目录 ---");
        if let Ok(rd) = std::fs::read_dir(&dest) {
            for e in rd.filter_map(|e| e.ok()) { println!("  {}", e.file_name().to_string_lossy()); }
        }
        println!("--- 脚本关键行 ---");
        for l in script_text.lines() {
            if l.contains("xcopy") || l.contains("STAGE") || l.contains("DEST") || l.contains("errorlevel") {
                println!("  {}", l);
            }
        }
    } else {
        let _ = std::fs::remove_dir_all(&root);
    }
    println!("\n失败 {} 项", fails);
    if fails > 0 {
        bail!("apply 自测未通过");
    }
    println!("全部通过");
    Ok(())
}

/// 进程是否还活着（Windows：用 tasklist 查，避免依赖额外 crate）
fn pid_alive(pid: u32) -> bool {
    let out = std::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {}", pid), "/NH"])
        .output();
    match out {
        Ok(o) => {
            let s = String::from_utf8_lossy(&o.stdout);
            s.contains(&pid.to_string())
        }
        Err(_) => false,
    }
}

/// 找脚本留下的子进程（用 wmic 查 ParentProcessId）
fn find_children(parent: u32) -> Option<String> {
    let out = std::process::Command::new("wmic")
        .args(["process", "where", &format!("ParentProcessId={}", parent), "get", "ProcessId,Name", "/format:csv"])
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout);
    let hits: Vec<&str> = s.lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with("Node") && l.contains(','))
        .collect();
    if hits.is_empty() { None } else { Some(hits.join(" | ")) }
}

fn kill_tree(pid: u32) {
    let _ = std::process::Command::new("taskkill")
        .args(["/F", "/T", "/PID", &pid.to_string()])
        .output();
}

#[allow(dead_code)]
fn _unused(_: &Path) {}
