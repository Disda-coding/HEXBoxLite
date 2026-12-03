//! 英雄联盟客户端（LCU）只读接口：通过 lockfile 鉴权，读取当前对局阶段与我方英雄。
//!
//! 仅使用 Riot 官方开放的本地 LCU REST 接口，不读写游戏进程内存。
use anyhow::{anyhow, Context, Result};
use serde::Deserialize;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Deserialize, Default)]
pub struct LcuSession {
    #[serde(default)]
    pub phase: String,
    #[serde(default)]
    pub champion_id: Option<u64>,
}

/// LCU 客户端（可廉价克隆：内部 agent 是 Arc 包装）
#[derive(Clone)]
pub struct Lcu {
    pub port: u16,
    pub password: String,
    agent: ureq::Agent,
    basic: String,
}

/// 标准BASE64编码（无依赖）
fn base64(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    for chunk in input.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// 对局内「实时客户端数据」接口（http://127.0.0.1:2999，无需鉴权）。
/// 比 LCU session 更可靠：进了游戏、甚至客户端最小化都还在，返回自己的英文英雄名。
pub fn live_champion() -> Option<String> {
    // 实机验证：国服的 Live Client Data 只开 HTTPS（自签证书），纯 http 一律拿不到数据
    let mut cfg = rustls::ClientConfig::builder()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAny))
        .with_no_client_auth();
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    let agent = ureq::AgentBuilder::new()
        .tls_config(Arc::new(cfg))
        .timeout(Duration::from_millis(700))
        .build();

    for base in ["https://127.0.0.1:2999", "http://127.0.0.1:2999"] {
        // activeplayer 是首选；少数版本里 championName 为空，再用 playerlist 按自己名字反查
        if let Ok(resp) = agent
            .get(&format!("{}/liveclientdata/activeplayer", base))
            .call()
        {
            if let Ok(v) = resp.into_json::<Value>() {
                if let Some(name) = v
                    .get("championName")
                    .and_then(|c| c.as_str())
                    .filter(|s| !s.is_empty())
                {
                    return Some(name.to_string());
                }
                let summ = v
                    .get("summonerName")
                    .and_then(|c| c.as_str())
                    .unwrap_or("")
                    .to_string();
                if !summ.is_empty() {
                    if let Ok(resp) = agent
                        .get(&format!("{}/liveclientdata/playerlist", base))
                        .call()
                    {
                        if let Ok(list) = resp.into_json::<Value>() {
                            if let Some(arr) = list.as_array() {
                                for p in arr {
                                    let n = p.get("summonerName").and_then(|c| c.as_str()).unwrap_or("");
                                    if n == summ {
                                        if let Some(cn) =
                                            p.get("championName").and_then(|c| c.as_str())
                                        {
                                            if !cn.is_empty() {
                                                return Some(cn.to_string());
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

impl Lcu {
    /// 从 lockfile 解析端口与密码
    pub fn from_lockfile() -> Result<Self> {
        let mut candidates: Vec<PathBuf> = vec![];
        if let Some(l) = dirs::data_local_dir() {
            candidates.push(l.join("Riot Games").join("Riot Client").join("Config").join("lockfile"));
        }
        if let Some(l) = std::env::var_os("LOCALAPPDATA") {
            candidates.push(PathBuf::from(l).join("Riot Games").join("Riot Client").join("Config").join("lockfile"));
        }
        for p in candidates {
            if p.exists() {
                let txt = std::fs::read_to_string(&p).with_context(|| format!("读取 lockfile 失败: {}", p.display()))?;
                let parts: Vec<&str> = txt.trim().split(':').collect();
                if parts.len() >= 5 {
                    let port = parts[2].parse().map_err(|_| anyhow!("lockfile 端口非法"))?;
                    return Ok(Self::new(port, parts[3].to_string()));
                }
            }
        }
        // 回退：扫描 LeagueClientUx 进程命令行中的 --app-port / --remoting-auth-token
        if let Some((port, pw)) = parse_client_cmdline()? {
            return Ok(Self::new(port, pw));
        }
        Err(anyhow!("未找到英雄联盟客户端（lockfile 不存在且未检测到 LeagueClientUx 进程）"))
    }

    pub fn new(port: u16, password: String) -> Self {
        // LCU 使用自签名证书，这里接受任意证书（仅连接 127.0.0.1）
        let mut cfg = rustls::ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptAny))
            .with_no_client_auth();
        cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        let agent = ureq::AgentBuilder::new()
            .tls_config(Arc::new(cfg))
            .timeout(Duration::from_secs(4))
            .build();
        let basic = format!("Basic {}", base64(format!("riot:{}", password).as_bytes()));
        Self { port, password, agent, basic }
    }

    pub fn get(&self, path: &str) -> Result<Value> {
        let url = format!("https://127.0.0.1:{}{}", self.port, path);
        let resp = self
            .agent
            .get(&url)
            .set("User-Agent", "HexLite")
            .set("Authorization", &self.basic)
            .call()
            .map_err(|e| match e {
                ureq::Error::Status(code, _) => anyhow!("LCU {} 返回 {}", path, code),
                other => anyhow!("连接 LCU 失败: {}", other),
            })?;
        Ok(resp.into_json()?)
    }

    /// 对局流程：phase（None/Lobby/ChampSelect/GameInProgress/Ended…）与当前选择的英雄
    pub fn session(&self) -> Result<LcuSession> {
        let v = self.get("/lol-gameflow/v1/session")?;
        let phase = v.get("phase").and_then(|p| p.as_str()).unwrap_or("").to_string();
        let champion_id = v
            .pointer("/gameData/playerChampionSelection/championId")
            .and_then(|c| c.as_u64())
            .or_else(|| v.pointer("/gameData/playerChampionSelection/championId").and_then(|c| c.as_i64()).map(|c| c as u64));
        Ok(LcuSession { phase, champion_id })
    }

    /// 对局内玩家（summonerId, championId），游戏进行中可用
    pub fn roster(&self) -> Result<Vec<(i64, i64)>> {
        let v = self.get("/lol-gameflow/v1/session")?;
        let mut out = vec![];
        if let Some(players) = v.pointer("/gameData/playerChampionSelections").and_then(|p| p.as_array()) {
            for p in players {
                let cid = p.get("championId").and_then(|x| x.as_i64()).unwrap_or(0);
                let sid = p.get("summonerId").and_then(|x| x.as_i64()).unwrap_or(0);
                out.push((sid, cid));
            }
        }
        Ok(out)
    }
}

/// 接受任意服务端证书（仅用于本机 LCU 自签名证书）
#[derive(Debug)]
struct AcceptAny;

impl rustls::client::danger::ServerCertVerifier for AcceptAny {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        rustls::crypto::ring::default_provider().signature_verification_algorithms.supported_schemes()
    }
}

/// 距上次拉起 PowerShell 的秒级时间戳，用于限流：这条兜底路径以前每次轮询（5s）
/// 都会起一个 powershell.exe，窗口可见时会疯狂闪黑框。现在最多 30 秒一次。
static LAST_PS_AT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
const PS_MIN_INTERVAL_SECS: u64 = 30;

fn parse_client_cmdline() -> Result<Option<(u16, String)>> {
    use std::sync::atomic::Ordering;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let last = LAST_PS_AT.load(Ordering::Relaxed);
    if last != 0 && now.saturating_sub(last) < PS_MIN_INTERVAL_SECS {
        return Ok(None);
    }
    LAST_PS_AT.store(now, Ordering::Relaxed);

    let ps = which_powershell()?;
    let mut cmd = std::process::Command::new(ps);
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "Get-CimInstance Win32_Process -Filter \"Name='LeagueClientUx.exe'\" | Select-Object -First 1 -ExpandProperty CommandLine",
    ]);
    // CREATE_NO_WINDOW：不弹控制台窗口。漏了它的表现就是每隔几秒闪一次黑框。
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd
        .output()
        .context("调用 PowerShell 查询客户端进程失败")?;
    let txt = String::from_utf8_lossy(&out.stdout).to_string();
    let port = txt.split("--app-port=").nth(1).and_then(|s| s.split_whitespace().next()).and_then(|s| s.parse::<u16>().ok());
    let token = txt.split("--remoting-auth-token=").nth(1).and_then(|s| s.split_whitespace().next()).map(String::from);
    match (port, token) {
        (Some(p), Some(t)) => Ok(Some((p, t))),
        _ => Ok(None),
    }
}

fn which_powershell() -> Result<String> {
    for p in ["C:\\Program Files\\PowerShell\\7\\pwsh.exe", "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"] {
        if PathBuf::from(p).exists() {
            return Ok(p.to_string());
        }
    }
    Ok("powershell.exe".into())
}

// ===========================================================================
// 连接发现：国服/WeGame 环境下 lockfile 常被清空（实测 0 字节），
// 因此补一条「读 LeagueClientUx 进程命令行」的路子。
// 该进程以管理员启动，所以只有 HexLite 同样以管理员运行时才读得到。
// ===========================================================================

/// 当前进程是否管理员（用于给用户明确提示，而不是干等 403）
pub fn is_admin() -> bool {
    #[cfg(windows)]
    unsafe {
        #[link(name = "shell32")]
        extern "system" {
            fn IsUserAnAdmin() -> i32;
        }
        IsUserAnAdmin() != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(windows)]
mod win32 {
    use std::ffi::c_void;

    pub const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    pub const PROCESS_QUERY_INFORMATION: u32 = 0x0400;
    pub const PROCESS_VM_READ: u32 = 0x0010;
    pub const INVALID_HANDLE_VALUE: isize = -1;

    #[repr(C)]
    pub struct ProcessEntry32W {
        pub dw_size: u32,
        pub cnt_usage: u32,
        pub th32_process_id: u32,
        pub th32_default_heap_id: usize,
        pub th32_module_id: u32,
        pub cnt_threads: u32,
        pub th32_parent_process_id: u32,
        pub pc_pri_class_base: i32,
        pub dw_flags: u32,
        pub sz_exe_file: [u16; 260],
    }

    #[repr(C)]
    pub struct ProcessBasicInformation {
        pub reserved1: *mut c_void,
        pub peb_base_address: *mut c_void,
        pub reserved2: [*mut c_void; 2],
        pub unique_process_id: *mut c_void,
        pub reserved3: *mut c_void,
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> isize;
        pub fn Process32FirstW(snap: isize, entry: *mut ProcessEntry32W) -> i32;
        pub fn Process32NextW(snap: isize, entry: *mut ProcessEntry32W) -> i32;
        pub fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
        pub fn ReadProcessMemory(h: isize, base: *const c_void, buf: *mut c_void, size: usize, read: *mut usize) -> i32;
        pub fn CloseHandle(h: isize) -> i32;
        pub fn GetModuleHandleA(name: *const u8) -> isize;
        pub fn GetProcAddress(module: isize, name: *const u8) -> *const c_void;
    }

    type NtQueryInformationProcessFn =
        unsafe extern "system" fn(isize, u32, *mut c_void, u32, *mut u32) -> i32;

    /// 找 LeagueClientUx.exe 的 PID（可能有多个，取第一个能读到的）
    pub fn ux_pids() -> Vec<u32> {
        let mut out = Vec::new();
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE || snap == 0 {
                return out;
            }
            let mut e: ProcessEntry32W = std::mem::zeroed();
            e.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
            if Process32FirstW(snap, &mut e) != 0 {
                loop {
                    let name = String::from_utf16_lossy(
                        &e.sz_exe_file.iter().take_while(|c| **c != 0).copied().collect::<Vec<u16>>(),
                    );
                    if name.eq_ignore_ascii_case("LeagueClientUx.exe") {
                        out.push(e.th32_process_id);
                    }
                    if Process32NextW(snap, &mut e) == 0 {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }
        out
    }

    unsafe fn rpm(h: isize, addr: usize, size: usize) -> Option<Vec<u8>> {
        let mut buf = vec![0u8; size];
        let mut read: usize = 0;
        if ReadProcessMemory(h, addr as *const c_void, buf.as_mut_ptr() as *mut c_void, size, &mut read) != 0
            && read == size
        {
            Some(buf)
        } else {
            None
        }
    }

    fn ptr_at(buf: &[u8], off: usize) -> usize {
        usize::from_le_bytes(buf[off..off + 8].try_into().unwrap())
    }

    /// 读某进程的完整命令行（PEB → ProcessParameters → CommandLine）
    pub fn process_cmdline(pid: u32) -> Result<String, &'static str> {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid);
            if h == 0 || h == INVALID_HANDLE_VALUE {
                return Err("OpenProcess 被拒绝（客户端以更高权限运行）");
            }
            struct Guard(isize);
            impl Drop for Guard {
                fn drop(&mut self) {
                    unsafe {
                        let _ = CloseHandle(self.0);
                    }
                }
            }
            let _g = Guard(h);

            let ntdll = GetModuleHandleA(b"ntdll.dll\0".as_ptr());
            if ntdll == 0 {
                return Err("取不到 ntdll 句柄");
            }
            let f = GetProcAddress(ntdll, b"NtQueryInformationProcess\0".as_ptr());
            if f.is_null() {
                return Err("取不到 NtQueryInformationProcess");
            }
            let nt: NtQueryInformationProcessFn = std::mem::transmute(f);

            let mut pbi: ProcessBasicInformation = std::mem::zeroed();
            let mut ret: u32 = 0;
            let st = nt(
                h,
                0, // ProcessBasicInformation
                &mut pbi as *mut _ as *mut c_void,
                std::mem::size_of::<ProcessBasicInformation>() as u32,
                &mut ret,
            );
            if st != 0 || pbi.peb_base_address.is_null() {
                return Err("NtQueryInformationProcess 失败");
            }

            let peb = pbi.peb_base_address as usize;
            // x64: PEB->ProcessParameters @0x20；RTL_USER_PROCESS_PARAMETERS->CommandLine @0x70
            let pp_buf = rpm(h, peb + 0x20, 8).ok_or("读 PEB 失败")?;
            let pp = ptr_at(&pp_buf, 0);
            if pp == 0 {
                return Err("ProcessParameters 为空");
            }
            let us_buf = rpm(h, pp + 0x70, 16).ok_or("读 ProcessParameters 失败")?;
            let len = u16::from_le_bytes([us_buf[0], us_buf[1]]) as usize;
            let ptr = ptr_at(&us_buf, 8);
            if len == 0 || ptr == 0 {
                return Err("命令行长度为空");
            }
            let raw = rpm(h, ptr, len).ok_or("读命令行缓冲区失败")?;
            let wide: Vec<u16> = raw
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            Ok(String::from_utf16_lossy(&wide))
        }
    }
}

/// 从命令行里抠出 --app-port / --remoting-auth-token / --install-directory
fn parse_cmdline(cmd: &str) -> (Option<u16>, Option<String>, Option<PathBuf>) {
    let take = |key: &str| -> Option<String> {
        cmd.split(key)
            .nth(1)
            .and_then(|s| s.split_whitespace().next())
            .map(|s| s.trim_matches('"').to_string())
    };
    let port = take("--app-port=").and_then(|s| s.parse::<u16>().ok());
    let token = take("--remoting-auth-token=");
    let dir = take("--install-directory=").map(PathBuf::from);
    (port, token, dir)
}

/// lockfile 候选目录（LCU 与 Riot Client 都试试；国服 WeGame 版路径带中文）
fn lockfile_candidates(install_dir: Option<&PathBuf>) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    if let Some(d) = install_dir {
        v.push(d.join("lockfile"));
        v.push(d.join("LeagueClient").join("lockfile"));
        v.push(d.join("Riot Client").join("Client").join("lockfile"));
    }
    for base in [
        r"C:\Program Files (x86)\英雄联盟(26)",
        r"C:\Program Files\英雄联盟(26)",
        r"C:\Riot Games\League of Legends",
        r"D:\Riot Games\League of Legends",
        r"E:\Riot Games\League of Legends",
    ] {
        v.push(PathBuf::from(base).join("lockfile"));
        v.push(PathBuf::from(base).join("LeagueClient").join("lockfile"));
    }
    if let Some(l) = dirs::data_local_dir() {
        v.push(l.join("Riot Games").join("Riot Client").join("Config").join("lockfile"));
    }
    if let Ok(p) = std::env::var("LOCALAPPDATA") {
        v.push(PathBuf::from(p).join("Riot Games").join("Riot Client").join("Config").join("lockfile"));
    }
    v
}

fn read_lockfile(p: &PathBuf) -> Option<(u16, String)> {
    let txt = std::fs::read_to_string(p).ok()?;
    let txt = txt.trim();
    // 空文件（国服常见）直接跳过
    let parts: Vec<&str> = txt.split(':').collect();
    if parts.len() < 5 {
        return None;
    }
    let port = parts[2].parse::<u16>().ok()?;
    if parts[3].is_empty() {
        return None;
    }
    Some((port, parts[3].to_string()))
}

/// 连接发现的完整过程，返回 (连接, 来源说明)
pub fn discover() -> Result<(Lcu, String)> {
    // 1) 进程命令行：既给 token 也给安装目录（最可靠）
    let mut last_err = String::new();
    for pid in win32::ux_pids() {
        match win32::process_cmdline(pid) {
            Ok(cmd) => {
                let (port, token, dir) = parse_cmdline(&cmd);
                if let (Some(port), Some(token)) = (port, token) {
                    return Ok((Lcu::new(port, token), format!("进程命令行(pid {})", pid)));
                }
                // 命令行读到了但没 token：用安装目录找 lockfile
                if let Some(d) = dir {
                    for c in lockfile_candidates(Some(&d)) {
                        if let Some((port, pw)) = read_lockfile(&c) {
                            return Ok((Lcu::new(port, pw), format!("lockfile {}", c.display())));
                        }
                    }
                }
                last_err = "命令行里没有 --remoting-auth-token".into();
            }
            Err(e) => last_err = format!("{}", e),
        }
    }
    // 2) lockfile
    for c in lockfile_candidates(None) {
        if let Some((port, pw)) = read_lockfile(&c) {
            return Ok((Lcu::new(port, pw), format!("lockfile {}", c.display())));
        }
    }
    // 3) PowerShell（WMI 被策略拦截时通常也失败，留作最后兜底）
    if let Some((port, pw)) = parse_client_cmdline().unwrap_or(None) {
        return Ok((Lcu::new(port, pw), "PowerShell 进程查询".into()));
    }
    let hint = if is_admin() {
        "未找到英雄联盟客户端"
    } else {
        "未找到客户端：lockfile 为空，且读取客户端进程需要管理员权限"
    };
    Err(anyhow!(
        "{}（{}）",
        hint,
        if last_err.is_empty() { "lockfile 不可用" } else { &last_err }
    ))
}

// ===========================================================================
// 选人会话（Champ Select）
// ===========================================================================

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct PickSlot {
    pub cell: i64,
    pub champion_id: u64,
    pub intent_id: u64,
    pub position: String,
    pub summoner_id: i64,
    pub name: String,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ChampSelect {
    pub local_cell: i64,
    pub my_team: Vec<PickSlot>,
    pub their_team: Vec<PickSlot>,
    pub bench: Vec<u64>,
}

impl Lcu {
    /// 大厅流程阶段 + 模式（None/Lobby/Matchmaking/ChampSelect/InProgress…）
    pub fn gameflow(&self) -> Result<(String, String)> {
        let v = self.get("/lol-gameflow/v1/session")?;
        let phase = v.get("phase").and_then(|p| p.as_str()).unwrap_or("").to_string();
        let mode = v
            .pointer("/gameData/queue/gameMode")
            .and_then(|p| p.as_str())
            .unwrap_or("")
            .to_string();
        Ok((phase, mode))
    }

    /// 选人会话；不在选人阶段时返回 None
    pub fn champ_select(&self) -> Result<Option<ChampSelect>> {
        let v = match self.get("/lol-champ-select/v1/session") {
            Ok(v) => v,
            Err(e) => {
                let msg = e.to_string();
                // 404 = 还没进选人（正常情况，不当作错误）
                if msg.contains("404") {
                    return Ok(None);
                }
                return Err(e);
            }
        };
        let num = |p: &Value| -> i64 { p.as_i64().unwrap_or(0) };
        let mut cs = ChampSelect {
            local_cell: v.get("localPlayerCellId").map(num).unwrap_or(-1),
            ..Default::default()
        };
        let slots = |arr: Option<&Vec<Value>>| -> Vec<PickSlot> {
            arr.map(|a| {
                a.iter()
                    .map(|p| PickSlot {
                        cell: p.get("cellId").map(num).unwrap_or(0),
                        champion_id: p.get("championId").map(num).unwrap_or(0) as u64,
                        intent_id: p.get("championPickIntent").map(num).unwrap_or(0) as u64,
                        position: p.get("assignedPosition").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                        summoner_id: p.get("summonerId").map(num).unwrap_or(0),
                        name: String::new(),
                    })
                    .collect()
            })
            .unwrap_or_default()
        };
        cs.my_team = slots(v.get("myTeam").and_then(|x| x.as_array()));
        cs.their_team = slots(v.get("theirTeam").and_then(|x| x.as_array()));
        if let Some(b) = v.get("benchChampions").and_then(|x| x.as_array()) {
            for it in b {
                let id = it.get("championId").map(num).unwrap_or(0) as u64;
                if id > 0 {
                    cs.bench.push(id);
                }
            }
        }
        Ok(Some(cs))
    }

    /// 召唤师名（给队友行显示人名，失败就留空）
    pub fn summoner_name(&self, summoner_id: i64) -> Option<String> {
        if summoner_id <= 0 {
            return None;
        }
        let v = self.get(&format!("/lol-summoner/v1/summoners/{}", summoner_id)).ok()?;
        v.get("gameName")
            .or_else(|| v.get("displayName"))
            .and_then(|x| x.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.to_string())
    }
}

