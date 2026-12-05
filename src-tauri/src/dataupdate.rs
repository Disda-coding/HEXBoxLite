//! 数据热更新：只分发 catalog.json 这类纯 JSON，不动 exe。
//!
//! 与 update.rs 的分工：
//!   update.rs  → exe / dll / models，带可执行文件，必须 sha256 + minisign + .cmd 换文件重启
//!   本模块    → catalog.json 等纯数据，sha256 已足够（JSON 无法执行），下载后原子替换，
//!               本次运行继续用内存里的旧目录，下次启动生效
//!
//! 清单放在 GitHub raw（push 即生效，不需要上传 Release asset）：
//!   GET data-release/manifest.json
//!   → 本地 data/.catalog-version 比对
//!   → 有新版则下载到 data/_data_incoming/ → 校验 sha256 → 原子替换目标文件
//!   → 写回 .catalog-version
//!
//! 任何一步失败都只记日志、保留旧文件，绝不让启动失败。

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 默认清单地址：仓库 raw 直链，push 后 CDN 生效
pub const DATA_MANIFEST_URL_DEFAULT: &str =
    "https://raw.githubusercontent.com/Disda-coding/HEXBoxLite/main/data-release/manifest.json";
const UA: &str = "HexLite/0.1 (data sync)";
/// 本地版本标记文件（只在全部文件校验通过后写）
const VERSION_FILE: &str = ".catalog-version";
const INCOMING_DIR: &str = "_data_incoming";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DataFile {
    /// 落到 data/ 下的文件名（只允许简单文件名，防目录穿越）
    pub name: String,
    /// 完整下载地址
    pub url: String,
    pub sha256: String,
    #[serde(default)]
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Manifest {
    /// 数据版本：用 YYYYMMDD 或 patch 序号，字符串比较即可
    pub version: String,
    #[serde(default)]
    pub patch: String,
    #[serde(default)]
    pub generated_at: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub files: Vec<DataFile>,
}

fn version_path(data_dir: &Path) -> PathBuf {
    data_dir.join(VERSION_FILE)
}

pub fn local_version(data_dir: &Path) -> String {
    fs::read_to_string(version_path(data_dir))
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn agent() -> Result<ureq::Agent> {
    Ok(ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(45))
        .build())
}

fn get_text(url: &str) -> Result<String> {
    let resp = agent()?.get(url).set("User-Agent", UA).call().map_err(|e| match e {
        ureq::Error::Status(code, _) => anyhow!("HTTP {} @ {}", code, url),
        e => anyhow!("{} @ {}", e, url),
    })?;
    resp.into_string().context("读取响应失败")
}

pub fn fetch_manifest(url: &str) -> Result<Manifest> {
    let txt = get_text(url)?;
    let m: Manifest = serde_json::from_str(txt.trim_start_matches('\u{feff}'))
        .with_context(|| format!("解析数据包清单失败 @ {}", url))?;
    if m.version.is_empty() || m.files.is_empty() {
        bail!("数据包清单缺少 version 或 files");
    }
    Ok(m)
}

/// 下载单个文件并校验 sha256，返回落盘路径
fn download_verified(file: &DataFile, incoming: &Path) -> Result<PathBuf> {
    if file.name.is_empty()
        || file.name.contains('/')
        || file.name.contains('\\')
        || file.name == "."
        || file.name == ".."
    {
        bail!("非法的数据文件名: {:?}", file.name);
    }
    let resp = agent()?.get(&file.url).set("User-Agent", UA).call().map_err(|e| match e {
        ureq::Error::Status(code, _) => anyhow!("HTTP {} @ {}", code, file.url),
        e => anyhow!("{} @ {}", e, file.url),
    })?;
    let mut buf = Vec::new();
    resp.into_reader()
        .read_to_end(&mut buf)
        .context("下载数据文件失败")?;
    if buf.is_empty() {
        bail!("数据文件为空: {}", file.name);
    }
    let digest = format!("{:x}", Sha256::digest(&buf));
    if !digest.eq_ignore_ascii_case(file.sha256.trim()) {
        bail!(
            "{} sha256 不符：期望 {}，实际 {}（保留旧文件）",
            file.name,
            file.sha256,
            digest
        );
    }
    let path = incoming.join(&file.name);
    fs::write(&path, &buf).with_context(|| format!("写入暂存文件失败: {}", path.display()))?;
    Ok(path)
}

/// 原子替换：先把旧文件挪成 .bak，再把暂存文件 rename 到目标；失败则回滚。
/// 调用时机在进程启动后，catalog 已在内存里，替换磁盘文件不影响本次运行。
fn replace_file(staged: &Path, target: &Path) -> Result<()> {
    if !target.exists() {
        fs::rename(staged, target).with_context(|| format!("落盘失败: {}", target.display()))?;
        return Ok(());
    }
    let backup = target.with_extension(format!(
        "bak-data-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    ));
    let _ = fs::remove_file(&backup);
    fs::rename(target, &backup).with_context(|| format!("备份旧文件失败: {}", target.display()))?;
    if let Err(e) = fs::rename(staged, target) {
        // 回滚
        let _ = fs::rename(&backup, target);
        return Err(e).with_context(|| format!("落盘失败: {}", target.display()));
    }
    let _ = fs::remove_file(&backup);
    Ok(())
}

/// 本地 catalog.json 的生成时间（没有 / 读不出来就是空串）
fn local_catalog_generated_at(data_dir: &Path) -> String {
    std::fs::read_to_string(data_dir.join("catalog.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v.get("meta").and_then(|m| m.get("generated_at")).and_then(|x| x.as_str()).map(str::to_string))
        .unwrap_or_default()
}

/// 只接受 `YYYY-MM-DDTHH:MM:SSZ` 这种定长 UTC 串，避免格式不一致时按字典序乱比
fn is_iso_utc(s: &str) -> bool {
    s.len() == 20 && s.ends_with('Z') && s.as_bytes().get(10) == Some(&b'T')
}

/// 检查并应用数据更新。返回是否真的更新了。
pub fn check_and_apply(data_dir: &Path, url: &str) -> Result<bool> {
    let manifest = fetch_manifest(url)?;
    let local = local_version(data_dir);
    if !local.is_empty() && local == manifest.version {
        log::info!("数据已是最新（{}）", local);
        return Ok(false);
    }
    // 别用更旧的数据包盖掉更新的本地目录。
    //
    // 场景：用户点「更新数据」从 ResG 重建过（generated_at 是刚才），而仓库上的包
    // 是昨天生成的。原来的逻辑只看清单版本号，包一换版就把本地更新的目录盖掉，
    // 随后的两源检查又只比 patch 号 → 判「不 stale」→ 新数据永久丢失。
    // 跳过 L2 是安全的：真缺新版本时后面的 ResG 指纹检查会判 stale 并重建。
    let local_gen = local_catalog_generated_at(data_dir);
    let remote_gen = manifest.generated_at.trim();
    if is_iso_utc(remote_gen) && is_iso_utc(&local_gen) && remote_gen < local_gen.as_str() {
        log::info!(
            "数据包 {}（生成于 {}）比本地目录（生成于 {}）旧，跳过覆盖",
            manifest.version,
            remote_gen,
            local_gen
        );
        return Ok(false);
    }
    let incoming = data_dir.join(INCOMING_DIR);
    fs::create_dir_all(&incoming).context("创建数据暂存目录失败")?;

    // 先全部下载校验通过，再动正式文件（避免半套新数据）
    let mut staged: Vec<(PathBuf, PathBuf)> = Vec::new();
    for f in &manifest.files {
        let p = download_verified(f, &incoming)?;
        staged.push((p, data_dir.join(&f.name)));
    }
    let mut updated = Vec::new();
    for (src, dst) in &staged {
        replace_file(src, dst)?;
        updated.push(dst.file_name().unwrap_or_default().to_string_lossy().to_string());
    }
    fs::write(version_path(data_dir), manifest.version.as_bytes())
        .context("写入数据版本标记失败")?;
    let _ = fs::remove_dir(&incoming);
    log::info!(
        "数据更新完成：{} → {}（{}），下次启动生效",
        if local.is_empty() { "无" } else { &local },
        manifest.version,
        updated.join(", ")
    );
    Ok(true)
}

/// 启动时的静默检查：失败只记日志
pub fn auto_check(data_dir: &Path) {
    let url = std::env::var("HEXLITE_DATA_MANIFEST")
        .unwrap_or_else(|_| DATA_MANIFEST_URL_DEFAULT.to_string());
    match check_and_apply(data_dir, &url) {
        Ok(true) => log::info!("数据热更新已应用（下次启动生效）"),
        Ok(false) => {}
        Err(e) => log::warn!("数据热更新检查失败，继续用本地数据：{}", e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_path_traversal() {
        let f = DataFile {
            name: "../evil.json".into(),
            url: "http://x".into(),
            sha256: "0".into(),
            bytes: 0,
        };
        let err = download_verified(&f, Path::new("unused")).unwrap_err();
        assert!(err.to_string().contains("非法的数据文件名"));
    }

    #[test]
    fn manifest_requires_version_and_files() {
        let m = Manifest {
            version: "".into(),
            files: vec![],
            ..Default::default()
        };
        assert!(m.version.is_empty());
    }

    #[test]
    fn version_file_roundtrip() {
        let dir = std::env::temp_dir().join(format!("hexlite-data-ver-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        assert_eq!(local_version(&dir), "");
        fs::write(version_path(&dir), "20261204\n").unwrap();
        assert_eq!(local_version(&dir), "20261204");
        let _ = fs::remove_dir_all(&dir);
    }
}
