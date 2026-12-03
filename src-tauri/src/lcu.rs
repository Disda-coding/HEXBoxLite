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

