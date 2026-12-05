//! 自动更新：查清单 → 下载 → 校验（sha256 + minisign）→ 解包 → 换文件重启。
//!
//! 分发方式跟 Tauri updater 的清单形状一致（`version` / `notes` / `platforms`），
//! 但安装动作是自己做的：HexLite 是**免安装的绿色包**（exe + models + onnxruntime.dll），
//! 没有 NSIS 安装器，所以不能直接套 `tauri-plugin-updater`（它只会跑安装器）。
//!
//! 流程：
//! ```text
//! GET latest.json  →  版本比当前新？
//!    → GET 包  →  sha256 对得上？  →  minisign 验签（内嵌公钥）
//!    → 解包到 %LOCALAPPDATA%\HexLite\update\<版本>\staging
//!    → 写 apply-<版本>.cmd（等本进程退出 → robocopy 覆盖 → 启动 → 自删）
//!    → 本进程退出 → 脚本接手
//! ```
//!
//! 安全边界：**签名先行**。包先下载到本地、验完签才解压，验不过就不产生任何可执行文件；
//! 换文件用写死的脚本 + 固定路径，不执行包内任何东西（包里只有 exe / dll / models / md）。

use anyhow::{anyhow, bail, Context, Result};
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// 默认清单地址：GitHub Release 的固定别名，永远指向最新一版
pub const MANIFEST_URL_DEFAULT: &str =
    "https://github.com/Disda-coding/HEXBoxLite/releases/latest/download/latest.json";
/// 内嵌公钥：换密钥必须发新版，否则老版本验不过新包
pub const EMBEDDED_PUBKEY: &str = include_str!("../keys/updater.pub");
const UA: &str = "HexLite/0.1 (portable updater)";
/// 下载失败后多久之内不重复提示（秒）
const CHECK_COOLDOWN_SECS: u64 = 6 * 3600;

// ---------------------------------------------------------------- 清单

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Platform {
    pub url: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub sha256: Option<String>,
    /// minisign 签名文件全文（与 Tauri updater 的 `signature` 字段同义）
    #[serde(default)]
    pub signature: Option<String>,
    /// 签名另放一个文件时用它
    #[serde(default)]
    pub signature_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Manifest {
    pub version: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default, rename = "pub_date")]
    pub pub_date: Option<String>,
    #[serde(default)]
    pub platforms: HashMap<String, Platform>,
}

impl Manifest {
    pub fn entry(&self) -> Option<&Platform> {
        self.platforms.get(platform_key())
    }
}

/// 平台键沿用 Tauri 的命名，方便哪天真的换成官方 updater
pub fn platform_key() -> &'static str {
    "windows-x86_64"
}

// ---------------------------------------------------------------- 状态

#[derive(Debug, Clone, Serialize, Default)]
pub struct Snapshot {
    /// 当前程序版本（编译期写死）
    pub current: String,
    /// idle / checking / latest / available / downloading / ready / failed
    pub phase: String,
    pub version: String,
    pub notes: String,
    pub published: String,
    pub size: u64,
    pub got: u64,
    pub pct: f64,
    /// 清单地址
    pub url: String,
    /// 包地址
    pub package: String,
    pub error: String,
    pub checked_at: String,
    pub pubkey_id: String,
    pub install_dir: String,
    pub staged: bool,
}

static STATE: Lazy<Mutex<Snapshot>> = Lazy::new(|| Mutex::new(Snapshot::default()));
/// 上次成功拉到的「有新版」清单，安装时直接用，避免又拉一遍
static PENDING: Lazy<Mutex<Option<(Manifest, String)>>> = Lazy::new(|| Mutex::new(None));
static LAST_CHECK: Lazy<Mutex<Option<std::time::Instant>>> = Lazy::new(|| Mutex::new(None));

pub fn current() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

pub fn snapshot() -> Snapshot {
    let mut s = STATE.lock().unwrap().clone();
    if s.current.is_empty() {
        s.current = current().to_string();
    }
    if s.install_dir.is_empty() {
        s.install_dir = install_dir().map(|p| p.display().to_string()).unwrap_or_default();
    }
    if s.pubkey_id.is_empty() {
        s.pubkey_id = pubkey_id();
    }
    s
}

fn mutate<F: FnOnce(&mut Snapshot)>(f: F) -> Snapshot {
    let mut g = STATE.lock().unwrap();
    // current 是编译期常量，任何一次读取都该带上，免得界面显示 "v"
    if g.current.is_empty() {
        g.current = current().to_string();
    }
    f(&mut g);
    g.clone()
}

fn stamp() -> String {
    chrono_like_now()
}

/// 不引 chrono，按本地时间手搓一个 `MM-DD HH:MM`
fn chrono_like_now() -> String {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::SYSTEMTIME;
        use windows::Win32::System::SystemInformation::GetLocalTime;
        unsafe {
            let t: SYSTEMTIME = GetLocalTime();
            return format!("{:02}-{:02} {:02}:{:02}", t.wMonth, t.wDay, t.wHour, t.wMinute);
        }
    }
    #[allow(unreachable_code)]
    String::new()
}

fn pubkey_id() -> String {
    crate::minisign::PublicKey::parse(EMBEDDED_PUBKEY)
        .map(|k| k.fingerprint())
        .unwrap_or_else(|_| "未配置".into())
}

// ---------------------------------------------------------------- 路径

/// 程序所在目录（绿色包的「安装位置」）
pub fn install_dir() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("取不到当前 exe 路径")?;
    let dir = exe
        .parent()
        .ok_or_else(|| anyhow!("exe 没有父目录"))?
        .to_path_buf();
    Ok(dir)
}

pub fn update_dir() -> Result<PathBuf> {
    let d = crate::config::app_dir()?.join("update");
    fs::create_dir_all(&d).with_context(|| format!("建更新目录失败: {}", d.display()))?;
    Ok(d)
}

fn pending_marker() -> Result<PathBuf> {
    Ok(update_dir()?.join("pending.json"))
}

fn log_file() -> PathBuf {
    crate::config::app_dir()
        .map(|d| d.join("update.log"))
        .unwrap_or_else(|_| PathBuf::from("update.log"))
}

// ---------------------------------------------------------------- 版本

/// 远端版本是否比本地新（`1.2.10 > 1.2.9`，正式版 > 同号预发布版）
pub fn version_newer(remote: &str, local: &str) -> bool {
    fn parse(v: &str) -> (Vec<u64>, bool) {
        let v = v.trim().trim_start_matches(['v', 'V']);
        let (core, rest) = match v.find(['-', '+']) {
            Some(i) => (&v[..i], &v[i..]),
            None => (v, ""),
        };
        let nums = core
            .split('.')
            .map(|s| s.trim().parse::<u64>().unwrap_or(0))
            .collect::<Vec<_>>();
        let pre = rest.starts_with('-');
        (nums, pre)
    }
    let (a, a_pre) = parse(remote);
    let (b, b_pre) = parse(local);
    let n = a.len().max(b.len());
    for i in 0..n {
        let x = *a.get(i).unwrap_or(&0);
        let y = *b.get(i).unwrap_or(&0);
        if x != y {
            return x > y;
        }
    }
    // 数字一样：正式版更新；本地是预发布而远端是正式版也算更新
    !a_pre && b_pre
}

// ---------------------------------------------------------------- 网络

fn agent_short() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(20))
        .timeout_write(Duration::from_secs(20))
        .build()
}

fn agent_download() -> ureq::Agent {
    // 下载用分项超时：整体 timeout 会把大包掐断
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(60))
        .timeout_write(Duration::from_secs(60))
        .build()
}

fn http_get(url: &str, download: bool) -> Result<ureq::Response> {
    let agent = if download { agent_download() } else { agent_short() };
    match agent.get(url).set("User-Agent", UA).call() {
        Ok(r) => Ok(r),
        Err(ureq::Error::Status(code, r)) => {
            let body = r.into_string().unwrap_or_default();
            let body = body.chars().take(160).collect::<String>();
            Err(anyhow!("HTTP {} {}{}", code, url, if body.is_empty() { String::new() } else { format!(" · {}", body.trim()) }))
        }
        Err(e) => Err(anyhow!("请求失败 {}: {}", url, e)),
    }
}

pub fn fetch_manifest(url: &str) -> Result<Manifest> {
    let text = http_get(url, false)?
        .into_string()
        .context("读清单响应失败")?;
    let m: Manifest = serde_json::from_str(&text)
        .with_context(|| format!("清单不是合法 JSON（前 120 字：{}）", text.chars().take(120).collect::<String>()))?;
    if m.version.trim().is_empty() {
        bail!("清单缺少 version 字段");
    }
    Ok(m)
}

// ---------------------------------------------------------------- 检查

/// 拉清单比版本。
///
/// `quiet` 用于启动时的静默检查：失败不把界面染成报错，只记日志/时间。
pub fn check(url: &str, pubkey: &str, quiet: bool) -> Result<Snapshot> {
    let url = if url.trim().is_empty() { MANIFEST_URL_DEFAULT } else { url.trim() };
    mutate(|s| {
        s.phase = "checking".into();
        s.url = url.to_string();
        s.error.clear();
    });

    if crate::minisign::PublicKey::parse(pubkey).is_err() {
        let snap = mutate(|s| {
            s.phase = "failed".into();
            s.error = "内置更新公钥无效（keys/updater.pub 没配好），自动更新不可用".into();
            s.checked_at = stamp();
        });
        return Err(anyhow!(snap.error));
    }

    let result = fetch_manifest(url).and_then(|m| {
        let has = m.entry().is_some();
        if !has {
            bail!("清单里没有 {} 平台的包", platform_key());
        }
        Ok(m)
    });

    match result {
        Ok(m) => {
            let e = m.entry().unwrap().clone();
            let newer = version_newer(&m.version, current());
            let snap = mutate(|s| {
                s.version = m.version.clone();
                s.notes = m.notes.clone();
                s.published = m.pub_date.clone().unwrap_or_default();
                s.size = e.size;
                s.package = e.url.clone();
                s.got = 0;
                s.pct = 0.0;
                s.staged = false;
                s.phase = if newer { "available" } else { "latest" }.into();
                s.checked_at = stamp();
                s.error.clear();
            });
            *LAST_CHECK.lock().unwrap() = Some(std::time::Instant::now());
            if newer {
                *PENDING.lock().unwrap() = Some((m, url.to_string()));
            } else {
                *PENDING.lock().unwrap() = None;
            }
            Ok(snap)
        }
        Err(e) => {
            let msg = format!("{:#}", e);
            let snap = mutate(|s| {
                s.phase = if quiet { "idle".into() } else { "failed".into() };
                s.error = msg.clone();
                s.checked_at = stamp();
            });
            Err(anyhow!(if snap.error.is_empty() { msg } else { snap.error }))
        }
    }
}

/// 启动后静默检查：同一天不重复查、失败不打扰
pub fn auto_check(url: &str) -> Result<Snapshot> {
    if let Some(t) = *LAST_CHECK.lock().unwrap() {
        if t.elapsed() < Duration::from_secs(CHECK_COOLDOWN_SECS) {
            return Ok(snapshot());
        }
    }
    check(url, EMBEDDED_PUBKEY, true)
}

/// 检查出来待装的那份清单（「下载并安装」直接用它，不再重复拉）
pub fn pending_manifest() -> Option<Manifest> {
    PENDING.lock().unwrap().as_ref().map(|(m, _)| m.clone())
}

pub fn pending_version() -> Option<String> {
    PENDING.lock().unwrap().as_ref().map(|(m, _)| m.version.clone())
}

/// 下载进度（供命令回调与界面轮询共用一份真值）
pub fn set_progress(got: u64, total: u64) {
    mutate(|s| {
        s.phase = "downloading".into();
        s.got = got;
        if total > 0 {
            s.size = total;
        }
        s.pct = if total > 0 {
            ((got as f64 / total as f64) * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };
    });
}

// ---------------------------------------------------------------- 下载 + 校验

pub struct Staged {
    pub dir: PathBuf,
    pub files: usize,
    pub bytes: u64,
}

/// 下载到 `dest`，边下边算 sha256；回调给出 (已下载, 总大小)
fn download(url: &str, dest: &Path, total_hint: u64, mut on: impl FnMut(u64, u64)) -> Result<(u64, String)> {
    let resp = http_get(url, true)?;
    let total = resp
        .header("Content-Length")
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(total_hint);
    let mut reader = resp.into_reader();
    if let Some(dir) = dest.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut out = BufWriter::new(File::create(dest).with_context(|| format!("建临时文件失败: {}", dest.display()))?);
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut got = 0u64;
    on(0, total);
    loop {
        let n = reader.read(&mut buf).context("读下载流失败")?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).context("写临时文件失败")?;
        hasher.update(&buf[..n]);
        got += n as u64;
        on(got, total);
    }
    out.flush()?;
    Ok((got, hex(&hasher.finalize())))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{:02x}", x)).collect()
}

/// 下载 + 校验 + 解包。验签在解包之前，验不过不会落地任何文件。
pub fn stage(manifest: &Manifest, pk_text: &str, mut progress: impl FnMut(u64, u64)) -> Result<Staged> {
    let entry = manifest
        .entry()
        .cloned()
        .ok_or_else(|| anyhow!("清单里没有 {} 平台的包", platform_key()))?;
    if entry.url.trim().is_empty() {
        bail!("清单没给下载地址");
    }
    let url = entry.url.trim().to_string();
    let work = update_dir()?.join(format!("{}", manifest.version.trim()));
    if work.exists() {
        fs::remove_dir_all(&work).ok();
    }
    fs::create_dir_all(&work)?;

    // 用发布包本来的文件名落盘：minisign 的 trusted comment 里会写 `file:xxx`，
    // 存成 payload.zip 这种临时名会跟签名里的名字对不上（真发版时必然踩到）。
    let asset = url
        .split('?')
        .next()
        .unwrap_or(&url)
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string();
    let asset = if asset.is_empty() || asset.contains(['\\', ':', '*', '?', '"', '<', '>', '|']) {
        "payload.zip".to_string()
    } else {
        asset
    };
    let zip_path = work.join(&asset);
    let (got, digest) = download(&url, &zip_path, entry.size, &mut progress)?;

    if entry.size > 0 && got != entry.size {
        bail!("包大小不对：清单写 {} 字节，实际下了 {} 字节", entry.size, got);
    }
    if let Some(want) = entry.sha256.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if !want.eq_ignore_ascii_case(&digest) {
            bail!("sha256 对不上\n  清单: {}\n  实际: {}", want, digest);
        }
    }

    let sig_text = match (entry.signature.as_deref(), entry.signature_url.as_deref()) {
        (Some(s), _) if !s.trim().is_empty() => s.trim().to_string(),
        (_, Some(su)) if !su.trim().is_empty() => http_get(su.trim(), false)?
            .into_string()
            .context("读签名文件失败")?,
        _ => bail!("清单没给签名，拒绝安装（没有签名就没法确认包是不是官方的）"),
    };
    let file_name = zip_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("payload.zip");
    crate::minisign::verify_file(pk_text, &sig_text, &zip_path)
        .map_err(|e| anyhow!("{}（{}）", e, file_name))?;

    let staging = work.join("staging");
    fs::create_dir_all(&staging)?;
    let files = extract_zip(&zip_path, &staging)?;

    // 只要求根目录有个 exe：绿包就是「exe + 一堆资源」，名字可能被改过（自测里就跑的是
    // update_selftest.exe），所以不强绑 hexlite.exe
    let has_exe = fs::read_dir(&staging)
        .with_context(|| format!("读解包目录失败: {}", staging.display()))?
        .flatten()
        .any(|e| {
            let p = e.path();
            p.is_file() && p.extension().map(|s| s.to_string_lossy().eq_ignore_ascii_case("exe")).unwrap_or(false)
        });
    if !has_exe {
        bail!("包里根目录没有 .exe，不像 HexLite 的发布包");
    }

    mutate(|s| {
        s.phase = "ready".into();
        s.got = got;
        s.size = if entry.size > 0 { entry.size } else { got };
        s.pct = 100.0;
        s.staged = true;
        s.error.clear();
    });
    Ok(Staged { dir: staging, files, bytes: got })
}

/// 解包；遇到「所有文件都在同一个顶层目录」的包会自动去掉那层
fn extract_zip(zip_path: &Path, out: &Path) -> Result<usize> {
    let file = File::open(zip_path).with_context(|| format!("打开包失败: {}", zip_path.display()))?;
    let mut ar = zip::ZipArchive::new(file).context("这不是合法的 zip 包")?;
    let prefix = common_prefix(&mut ar);
    let mut n = 0;
    for i in 0..ar.len() {
        let mut e = ar.by_index(i).with_context(|| format!("读第 {} 个条目失败", i))?;
        let Some(name) = e.enclosed_name() else {
            bail!("包里有非法路径: {}（疑似 zip slip）", e.name());
        };
        let rel = match &prefix {
            Some(p) => match name.strip_prefix(p) {
                Ok(r) => r.to_path_buf(),
                Err(_) => continue,
            },
            None => name,
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        let dst = out.join(&rel);
        if e.is_dir() {
            fs::create_dir_all(&dst)?;
            continue;
        }
        if let Some(dir) = dst.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut w = File::create(&dst).with_context(|| format!("写 {} 失败", dst.display()))?;
        std::io::copy(&mut e, &mut w).with_context(|| format!("解出 {} 失败", dst.display()))?;
        n += 1;
    }
    if n == 0 {
        bail!("包里没有任何文件");
    }
    Ok(n)
}

fn common_prefix(ar: &mut zip::ZipArchive<File>) -> Option<PathBuf> {
    let mut first: Option<String> = None;
    let mut total = 0;
    for i in 0..ar.len() {
        let Ok(e) = ar.by_index_raw(i) else { continue };
        let name = e.name().to_string();
        if name.is_empty() {
            continue;
        }
        total += 1;
        let comp = name.split('/').next().unwrap_or("").to_string();
        // 顶层直接有文件 → 说明没有统一前缀
        if !name.contains('/') {
            return None;
        }
        match &first {
            None => first = Some(comp),
            Some(f) if *f == comp => {}
            _ => return None,
        }
    }
    match (first, total) {
        (Some(f), n) if n > 0 && !f.is_empty() => Some(PathBuf::from(f)),
        _ => None,
    }
}

// ---------------------------------------------------------------- 安装

/// 换文件脚本的输入
pub struct ApplyPlan {
    pub stage: PathBuf,
    pub dest: PathBuf,
    pub exe: PathBuf,
    pub version: String,
    pub pid: u32,
    /// 测试里关掉，免得真去启动一个假 exe
    pub launch: bool,
    /// 过程日志落在哪
    pub log: PathBuf,
}

impl ApplyPlan {
    pub fn for_current(stage: &Path, version: &str) -> Result<Self> {
        let dest = install_dir()?;
        let exe = std::env::current_exe()?;
        Ok(Self {
            stage: stage.to_path_buf(),
            dest,
            exe,
            version: version.to_string(),
            pid: std::process::id(),
            launch: true,
            log: log_file(),
        })
    }
}

fn q(p: &Path) -> String {
    p.display().to_string().replace('"', "")
}

/// 生成 cmd 脚本：等旧进程退出 → 备份 exe → 覆盖 → 启动 → 自删
pub fn build_apply_script(p: &ApplyPlan) -> String {
    let log = &p.log;
    let exe = q(&p.exe);
    let bak = format!("{}.bak", exe);
    let mut s = String::new();
    s.push_str("@echo off\r\n");
    s.push_str("setlocal enableextensions\r\n");
    s.push_str("rem HexLite 更新脚本：等旧进程退出后覆盖文件再启动（由 update.rs 生成）\r\n");
    s.push_str(&format!("set \"PID={}\"\r\n", p.pid));
    s.push_str(&format!("set \"DEST={}\"\r\n", q(&p.dest)));
    s.push_str(&format!("set \"STAGE={}\"\r\n", q(&p.stage)));
    s.push_str(&format!("set \"EXE={}\"\r\n", exe));
    s.push_str(&format!("set \"LOG={}\"\r\n", q(&log)));
    s.push_str(&format!("set \"VER={}\"\r\n", p.version));
    s.push_str(":wait\r\n");
    // DETACHED_PROCESS 下，凡是从 stdin 读的命令都会永久挂住（拿不到会正常关闭的 stdin）。
    // 实测踩过：`tasklist | find` 的 find.exe 卡死 25 分钟（v0.1.1 的 bug）。
    // 所以这里一律不用管道：tasklist 写临时文件 + findstr 读文件。
    s.push_str(">nul 2>nul tasklist /FI \"PID eq %PID%\" /NH > \"%TEMP%\\hl-wait-%PID%.txt\"\r\n");
    s.push_str(">nul 2>nul findstr /C:\"%PID%\" \"%TEMP%\\hl-wait-%PID%.txt\"\r\n");
    s.push_str("if not errorlevel 1 (\r\n");
    // 不能用 timeout：脱离控制台时它会报「不支持输入重定向」
    s.push_str("  >nul ping -n 2 127.0.0.1\r\n");
    s.push_str("  goto wait\r\n");
    s.push_str(")\r\n");
    s.push_str("del /q \"%TEMP%\\hl-wait-%PID%.txt\" >nul 2>nul\r\n");
    s.push_str(">>\"%LOG%\" echo [%DATE% %TIME%] 开始安装 v%VER%\r\n");
    s.push_str("copy /y \"%EXE%\" \"%EXE%.bak\" >nul 2>nul\r\n");
    // 复制整个 staging：必须用 xcopy，不能用 robocopy。
    // 实测（detached + CREATE_NO_WINDOW）：robocopy 0.6s 就退出但**一个文件都没拷过去**
    // （静默失败，update.log 已经写了「开始安装」所以看不出错）；xcopy 正常拷完。
    //
    // 但 xcopy 偶尔会返回 4（初始化错误）—— 旧进程刚退出、句柄还在回收时踩到。
    // 所以重试 3 次，每次间隔 1 秒；只有 3 次都失败才走回滚。
    s.push_str("set /a XC=0\r\n");
    s.push_str(":xcopy\r\n");
    s.push_str("xcopy \"%STAGE%\\*\" \"%DEST%\" /E /I /Y /Q >nul\r\n");
    s.push_str("if not errorlevel 1 goto xcopy_ok\r\n");
    s.push_str("set /a XC+=1\r\n");
    s.push_str("if %XC% lss 3 (\r\n");
    s.push_str("  >nul ping -n 2 127.0.0.1\r\n");
    s.push_str("  goto xcopy\r\n");
    s.push_str(")\r\n");
    s.push_str(">>\"%LOG%\" echo [%DATE% %TIME%] xcopy 重试 3 次仍失败（errorlevel %XC%），回滚 exe\r\n");
    if p.launch {
        s.push_str(&format!("  if exist \"{}\" copy /y \"{}\" \"%EXE%\" >nul 2>nul\r\n", bak, bak));
        s.push_str("  start \"\" \"%EXE%\"\r\n");
    }
    s.push_str("exit /b 1\r\n");
    s.push_str(":xcopy_ok\r\n");
    s.push_str(">>\"%LOG%\" echo [%DATE% %TIME%] 文件已覆盖：%DEST%\r\n");
    s.push_str(&format!("del /q \"{}\" >nul 2>nul\r\n", bak));
    if p.launch {
        s.push_str("start \"\" \"%EXE%\"\r\n");
        s.push_str(">>\"%LOG%\" echo [%DATE% %TIME%] 已重启 v%VER%\r\n");
    }
    s.push_str("rd /s /q \"%STAGE%\" >nul 2>nul\r\n");
    s.push_str("del /q \"%~f0\" >nul 2>nul\r\n");
    s.push_str("exit /b 0\r\n");
    s
}

pub fn write_apply_script(p: &ApplyPlan) -> Result<PathBuf> {
    let path = update_dir()?.join(format!("apply-{}-{}.cmd", p.version.trim(), p.pid));
    // cmd 认 GBK/ANSI 注释更稳，但这里注释是中文；用 UTF-8 + chcp 反而更乱，
    // 所以注释保持中文、命令全英文——cmd 按 ANSI 读注释不会影响执行
    fs::write(&path, build_apply_script(p)).with_context(|| format!("写更新脚本失败: {}", path.display()))?;
    Ok(path)
}

/// 检查安装目录可写（装在 Program Files 下时得先让用户换位置）
fn ensure_writable(dir: &Path) -> Result<()> {
    let probe = dir.join(".hexlite-write-test");
    fs::write(&probe, b"ok").with_context(|| format!("{} 不可写（装到 Program Files 之类的位置了？）", dir.display()))?;
    let _ = fs::remove_file(&probe);
    Ok(())
}

/// 真安装：写脚本 → 脱离父进程启动 → 由调用方负责退出
pub fn launch_apply(stage: &Path, version: &str) -> Result<PathBuf> {
    let plan = ApplyPlan::for_current(stage, version)?;
    ensure_writable(&plan.dest)?;
    let script = write_apply_script(&plan)?;

    // 记下「装的是哪个版本」，下次启动时确认是否真的换成新版了
    let marker = pending_marker()?;
    fs::write(
        &marker,
        serde_json::json!({ "version": version, "stage": stage.display().to_string(), "at": stamp() }).to_string(),
    )?;

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        // CREATE_NO_WINDOW：不弹控制台窗口。漏了它就是点更新时冒一个黑框杵在那儿。
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut cmd = std::process::Command::new("cmd");
        cmd.arg("/c")
            .arg(&script)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW);
        cmd.spawn().with_context(|| format!("启动更新脚本失败: {}", script.display()))?;
    }
    mutate(|s| s.phase = "ready".into());
    Ok(script)
}

/// 启动时收尾：确认更新是否生效、清掉残留的解包目录
pub fn after_start() -> Option<String> {
    let marker = pending_marker().ok()?;
    let msg = if marker.is_file() {
        let txt = fs::read_to_string(&marker).unwrap_or_default();
        let want = serde_json::from_str::<serde_json::Value>(&txt)
            .ok()
            .and_then(|v| v.get("version").and_then(|x| x.as_str()).map(str::to_string))
            .unwrap_or_default();
        let _ = fs::remove_file(&marker);
        if !want.is_empty() && want.trim() == current() {
            Some(format!("更新完成：当前版本 v{}", current()))
        } else if !want.is_empty() {
            Some(format!("更新没生效：包里是 v{}，现在还是 v{}（看 %LOCALAPPDATA%\\HexLite\\update.log）", want, current()))
        } else {
            Some("更新脚本留下了标记但没写版本，已清掉".into())
        }
    } else {
        None
    };

    // 上次没装完的临时目录（脚本会自己删，漏了就在这里收）
    if let Ok(dir) = update_dir() {
        if let Ok(rd) = fs::read_dir(&dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    let _ = fs::remove_dir_all(&p);
                } else if p.extension().and_then(|s| s.to_str()) == Some("zip") {
                    let _ = fs::remove_file(&p);
                }
            }
        }
    }
    msg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_compare() {
        assert!(version_newer("0.1.1", "0.1.0"));
        assert!(version_newer("0.2.0", "0.10.0") == false);
        assert!(version_newer("1.0.0", "0.9.9"));
        assert!(!version_newer("0.1.0", "0.1.0"));
        assert!(version_newer("v1.2.3", "1.2.2"));
        // 位数不一样也要按数值比
        assert!(version_newer("1.2.10", "1.2.9"));
        assert!(version_newer("1.3", "1.2.9"));
        // 正式版 > 同号预发布
        assert!(version_newer("1.2.0", "1.2.0-beta.1"));
        assert!(!version_newer("1.2.0-beta.1", "1.2.0"));
    }

    #[test]
    fn manifest_parse_and_platform_pick() {
        let json = r#"{
            "version": "0.1.1",
            "notes": "修了个闪退",
            "pub_date": "2026-12-03T10:00:00Z",
            "platforms": {
                "windows-x86_64": {"url": "https://x/y.zip", "size": 1024, "sha256": "AB", "signature": "sig"}
            }
        }"#;
        let m: Manifest = serde_json::from_str(json).unwrap();
        assert_eq!(m.version, "0.1.1");
        let e = m.entry().expect("应能挑到 windows-x86_64");
        assert_eq!(e.size, 1024);
        // 别的平台不会串
        let m2: Manifest = serde_json::from_str(r#"{"version":"1","platforms":{"darwin-aarch64":{"url":"x"}}}"#).unwrap();
        assert!(m2.entry().is_none());
    }

    #[test]
    fn apply_script_has_wait_and_copy() {
        let plan = ApplyPlan {
            stage: PathBuf::from(r"C:\tmp\stage"),
            dest: PathBuf::from(r"C:\app"),
            exe: PathBuf::from(r"C:\app\hexlite.exe"),
            version: "9.9.9".into(),
            pid: 4321,
            launch: false,
            log: PathBuf::from(r"C:\Users\x\AppData\Local\HexLite\update.log"),
        };
        let s = build_apply_script(&plan);
        assert!(s.contains("set \"PID=4321\""));
        assert!(s.contains("tasklist /FI \"PID eq %PID%\""));
        // 复制必须用 xcopy：robocopy 脱离控制台时静默不拷文件（实测）
        assert!(s.contains("xcopy \"%STAGE%\\*\" \"%DEST%\" /E /I /Y"));
        assert!(!s.contains("robocopy"));
        // xcopy 偶尔返回 4（句柄回收期），必须带重试
        assert!(s.contains(":xcopy"));
        assert!(s.contains("goto xcopy"));
        assert!(s.contains("if %XC% lss 3"));
        // 不能有会挂死的管道 find（脱离控制台时 find.exe 读不到 stdin）
        assert!(!s.contains("| find "));
        assert!(s.contains("findstr /C:\"%PID%\""));
        // launch=false 时不能出现启动命令（测试里不许真跑 exe）
        assert!(!s.contains("start \"\""));
    }

    #[test]
    fn zip_prefix_strip() {
        // 造一个「所有文件都在 HexLite/ 下」的包
        let tmp = std::env::temp_dir().join(format!("hexlite-zip-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let zip_path = tmp.join("p.zip");
        {
            let f = File::create(&zip_path).unwrap();
            let mut w = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            w.start_file("HexLite/hexlite.exe", opts).unwrap();
            w.write_all(b"MZfake").unwrap();
            w.start_file("HexLite/models/a.onnx", opts).unwrap();
            w.write_all(b"model").unwrap();
            w.finish().unwrap();
        }
        let out = tmp.join("out");
        let n = extract_zip(&zip_path, &out).unwrap();
        assert_eq!(n, 2);
        assert!(out.join("hexlite.exe").is_file(), "顶层目录应被剥掉");
        assert!(out.join("models/a.onnx").is_file());
        fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn embedded_pubkey_is_valid() {
        let pk = crate::minisign::PublicKey::parse(EMBEDDED_PUBKEY)
            .expect("src-tauri/keys/updater.pub 必须是合法 minisign 公钥");
        assert_eq!(pk.fingerprint().len(), 16);
    }
}
