//! HexBox 信源：竞品公开 web 端点 + 随附离线数据。
//!
//! 端点实测（2026-12-03）：
//!   GET https://box.hexdata.com.cn/v1/web/hexdata/destiny.json  -> 200，公开
//!   GET https://hexdata.com.cn/data/hero-augment-items          -> 403 data_not_public
//!   GET https://box.hexdata.com.cn/api/hexdata/*                 -> 301 跳官网
//! 本模块只访问公开端点，不绕过任何授权限制。
//!
//! 本地补充数据来自竞品安装目录的随附 JSON（用户机器上已安装的 shipping artifact）：
//!   data/hero_formula_items.json   172 英雄的公式出装（ starterItems / coreItems ）
//!   data/item_names.json           装备 id -> 名称
//! 这些数据只读、不修改竞品安装。

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

const DESTINY_URL: &str = "https://box.hexdata.com.cn/v1/web/hexdata/destiny.json";
const UA: &str = "HexLite/0.1 (local data viewer)";

/// 内置快照：首次安装 / 离线时也能查，不必先联网
const DESTINY_SNAPSHOT: &str = include_str!("../data/destiny_snapshot.json");

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DestinyItem {
    #[serde(rename = "itemId")]
    pub item_id: String,
    pub games: u64,
    pub wins: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DestinyStage {
    pub stage: u32,
    pub games: u64,
    pub wins: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DestinyHero {
    #[serde(rename = "heroId")]
    pub hero_id: String,
    #[serde(rename = "heroGames")]
    pub hero_games: u64,
    pub games: u64,
    pub wins: u64,
    #[serde(rename = "recommendedItemId")]
    pub recommended_item_id: Option<String>,
    #[serde(default)]
    pub stages: Vec<DestinyStage>,
    #[serde(default)]
    pub items: Vec<DestinyItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DestinyData {
    #[serde(rename = "schemaVersion", default)]
    pub schema_version: String,
    #[serde(rename = "augmentId", default)]
    pub augment_id: String,
    #[serde(default)]
    pub patch: String,
    #[serde(rename = "generatedAt", default)]
    pub generated_at: String,
    #[serde(default)]
    pub heroes: Vec<DestinyHero>,
    #[serde(default)]
    pub item_names: HashMap<String, String>,
}

/// 竞品安装目录（Windows LocalAppData），可用环境变量覆盖
pub fn hexbox_install_dir() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("HEXBOX_INSTALL_DIR") {
        let p = PathBuf::from(p);
        if p.is_dir() {
            return Some(p);
        }
    }
    let base = dirs::data_local_dir()?;
    let dir = base.join("HexBox");
    if dir.is_dir() {
        Some(dir)
    } else {
        None
    }
}

fn cache_path(data_dir: &Path) -> PathBuf {
    data_dir.join("hexbox_destiny.json")
}

/// 拉取公开 destiny.json 并缓存；失败时回退到上次缓存。
pub fn refresh_destiny(data_dir: &Path, force: bool) -> Result<DestinyData> {
    let path = cache_path(data_dir);
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(45))
        .build();
    let resp = agent.get(DESTINY_URL).set("User-Agent", UA).call();
    let text = match resp {
        Ok(r) => r.into_string().context("读取 destiny 响应失败")?,
        Err(ureq::Error::Status(code, _)) => {
            return Err(anyhow!("destiny 端点返回 HTTP {}（仍用本地缓存/内置快照）", code))
        }
        Err(e) => return Err(anyhow!("请求 destiny 失败: {}（仍用本地缓存/内置快照）", e)),
    };
    let mut d: DestinyData = serde_json::from_str(&text).context("解析 destiny.json 失败")?;
    d.item_names = load_item_names_optional();
    std::fs::create_dir_all(data_dir)?;
    std::fs::write(&path, &text)?;
    if !force {
        // 缓存的是原始 JSON（不含 item_names），读取时再补
    }
    Ok(d)
}

/// 读取 destiny：优先本地缓存，其次内置快照（首装/离线可用）
pub fn load_destiny(data_dir: &Path) -> Result<DestinyData> {
    let path = cache_path(data_dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(_) => DESTINY_SNAPSHOT.to_string(),
    };
    let mut d: DestinyData = serde_json::from_str(&text)
        .with_context(|| format!("解析 HexBox 数据失败: {}", path.display()))?;
    d.item_names = load_item_names_optional();
    Ok(d)
}

pub fn destiny_cache_info(data_dir: &Path) -> Option<Value> {
    let path = cache_path(data_dir);
    if let Ok(meta) = std::fs::metadata(&path) {
        if let Ok(d) = serde_json::from_str::<DestinyData>(&std::fs::read_to_string(&path).ok()?) {
            return Some(serde_json::json!({
                "source": "cache",
                "patch": d.patch,
                "generated_at": d.generated_at,
                "schema_version": d.schema_version,
                "cached_at": meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs(),
                "heroes": d.heroes.len(),
            }));
        }
    }
    // 没有缓存：报内置快照
    let d: DestinyData = serde_json::from_str(DESTINY_SNAPSHOT).ok()?;
    Some(serde_json::json!({
        "source": "snapshot",
        "patch": d.patch,
        "generated_at": d.generated_at,
        "schema_version": d.schema_version,
        "heroes": d.heroes.len(),
    }))
}

/// 内嵌的竞品随附数据（装备名 + 公式出装 + 名册胜率），不依赖 HexBox 是否安装
#[derive(Debug, Clone, Deserialize, Default)]
struct EmbeddedLocal {
    #[serde(default)]
    item_names: HashMap<String, String>,
    #[serde(default)]
    formulas: Vec<Value>,
    #[serde(default)]
    champions: Vec<Value>,
}

fn embedded_local() -> EmbeddedLocal {
    serde_json::from_str(include_str!("../data/hexbox_local.json")).unwrap_or_default()
}

/// 竞品名册口径的单英雄数据（胜率 / 出场率 / 场次）
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RosterChamp {
    #[serde(default)]
    pub name: String,
    #[serde(rename = "full_name", default)]
    pub full_name: String,
    #[serde(rename = "win_rate", default)]
    pub win_rate: f64,
    #[serde(rename = "pick_rate", default)]
    pub pick_rate: f64,
    #[serde(default)]
    pub games: u64,
    #[serde(default)]
    pub wins: u64,
}

/// 名册数据只解析一次（get_state 会被前端高频轮询，不能每次读盘/解 JSON）
pub fn load_roster() -> &'static HashMap<String, RosterChamp> {
    static CACHE: std::sync::OnceLock<HashMap<String, RosterChamp>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        let mut out: HashMap<String, RosterChamp> = HashMap::new();
        // 内嵌基线：任何机器都有
        for it in &embedded_local().champions {
            if let Ok(c) = serde_json::from_value::<RosterChamp>(it.clone()) {
                let key = if c.full_name.is_empty() { c.name.clone() } else { c.full_name.clone() };
                if !key.is_empty() {
                    out.insert(key, c);
                }
            }
        }
        // 竞品安装目录里的版本可能有更新，覆盖
        if let Some(dir) = hexbox_install_dir() {
            let p = dir.join("data").join("champions.json");
            if let Ok(txt) = std::fs::read_to_string(p) {
                if let Ok(arr) = serde_json::from_str::<Vec<RosterChamp>>(&txt) {
                    for c in arr {
                        let key = if c.full_name.is_empty() { c.name.clone() } else { c.full_name.clone() };
                        if !key.is_empty() {
                            out.insert(key, c);
                        }
                    }
                }
            }
        }
        out
    })
}

/// 按英雄中文名查竞品名册数据
pub fn roster_for(name: &str) -> Option<&'static RosterChamp> {
    load_roster().get(name.trim())
}

fn load_item_names_optional() -> HashMap<String, String> {
    let mut out = embedded_local().item_names;
    // 竞品安装目录里的同名文件可能有更新，优先采用
    if let Some(dir) = hexbox_install_dir() {
        let p = dir.join("data").join("item_names.json");
        if let Ok(txt) = std::fs::read_to_string(p) {
            if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                if let Some(obj) = v.as_object() {
                    for (k, val) in obj {
                        if let Some(s) = val.as_str() {
                            out.insert(k.clone(), s.to_string());
                        }
                    }
                }
            }
        }
    }
    out
}

/// 竞品随附的公式出装（本地只读）
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FormulaItem {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FormulaBuild {
    #[serde(rename = "heroId")]
    pub hero_id: String,
    #[serde(rename = "heroName")]
    pub hero_name: String,
    #[serde(rename = "starterItems", default)]
    pub starter_items: Vec<FormulaItem>,
    #[serde(rename = "coreItems", default)]
    pub core_items: Vec<FormulaItem>,
}

pub fn load_formula_builds() -> Result<HashMap<u64, FormulaBuild>> {
    // 内嵌基线：任何机器都有
    let mut out = HashMap::new();
    for it in &embedded_local().formulas {
        if let Ok(b) = serde_json::from_value::<FormulaBuild>(it.clone()) {
            if let Ok(id) = b.hero_id.parse::<u64>() {
                out.insert(id, b);
            }
        }
    }
    // 竞品安装目录里的版本更新时覆盖
    if let Some(dir) = hexbox_install_dir() {
        let p = dir.join("data").join("hero_formula_items.json");
        if let Ok(txt) = std::fs::read_to_string(&p) {
            if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                if let Some(arr) = v.get("items").and_then(|x| x.as_array()) {
                    for it in arr {
                        if let Ok(b) = serde_json::from_value::<FormulaBuild>(it.clone()) {
                            if let Ok(id) = b.hero_id.parse::<u64>() {
                                out.insert(id, b);
                            }
                        }
                    }
                }
            }
        }
    }
    if out.is_empty() {
        Err(anyhow!("没有可用的 HexBox 公式出装数据"))
    } else {
        Ok(out)
    }
}

/// 组装英雄查询视图：destiny（线上/缓存）+ 公式出装（本地）
pub fn hero_view(d: &DestinyData, hero_id: u64, formulas: &HashMap<u64, FormulaBuild>) -> Value {
    let key = hero_id.to_string();
    let h = d.heroes.iter().find(|h| h.hero_id == key);
    let name = |id: &str| -> String {
        d.item_names.get(id).cloned().unwrap_or_else(|| format!("#{}", id))
    };
    let destiny = h.map(|h| {
        let mut items: Vec<Value> = h.items.iter().map(|it| {
            serde_json::json!({
                "id": it.item_id,
                "name": name(&it.item_id),
                "games": it.games,
                "wins": it.wins,
                "wr": if it.games > 0 { it.wins as f64 / it.games as f64 } else { 0.0 },
            })
        }).collect();
        items.sort_by(|a, b| b["games"].as_u64().unwrap_or(0).cmp(&a["games"].as_u64().unwrap_or(0)));
        serde_json::json!({
            "augment_id": d.augment_id,
            "patch": d.patch,
            "generated_at": d.generated_at,
            "hero_games": h.hero_games,
            "games": h.games,
            "wins": h.wins,
            "wr": if h.games > 0 { h.wins as f64 / h.games as f64 } else { 0.0 },
            "without_games": h.hero_games.saturating_sub(h.games),
            "recommended_item": h.recommended_item_id.as_ref().map(|id| serde_json::json!({"id": id, "name": name(id)})),
            "stages": h.stages.iter().map(|s| serde_json::json!({
                "stage": s.stage, "games": s.games, "wins": s.wins,
                "wr": if s.games > 0 { s.wins as f64 / s.games as f64 } else { 0.0 },
            })).collect::<Vec<_>>(),
            "items": items,
        })
    });
    let formula = formulas.get(&hero_id).map(|f| serde_json::json!({
        "hero_name": f.hero_name,
        "starter": f.starter_items.iter().map(|i| serde_json::json!({"id": i.id, "name": i.name})).collect::<Vec<_>>(),
        "core": f.core_items.iter().map(|i| serde_json::json!({"id": i.id, "name": i.name})).collect::<Vec<_>>(),
    }));
    serde_json::json!({ "destiny": destiny, "formula": formula })
}

/// 缓存是否过期：没有缓存视为过期（首启拉一次）。
///
/// `same_day` 是「上次成功拉取是不是今天（本地自然日）」。
/// 为什么要这一条：纯 24 小时窗口做不到「每天第一次打开读最新」—— 昨天 22:24
/// 拉过，今天 20:50 打开时 age 只有 22 小时，会被判「仍新鲜」而跳过（实测日志
/// 「HexBox 数据缓存仍新鲜（19 小时），跳过启动更新」就是这个情况）。
fn cache_is_stale(age_secs: Option<u64>, max_age_secs: u64, same_day: bool) -> bool {
    match age_secs {
        Some(a) => a >= max_age_secs || !same_day,
        None => true,
    }
}

/// 启动时静默检查：缓存超过 max_age_secs、**或者上次拉取不是今天**才请求公开端点；
/// 失败只记日志，继续用缓存。
pub fn auto_refresh_if_stale(data_dir: &Path, max_age_secs: u64) -> Result<bool> {
    let path = cache_path(data_dir);
    let modified = std::fs::metadata(&path).ok().and_then(|m| m.modified().ok());
    let age_secs = modified
        .and_then(|t| t.elapsed().ok())
        .map(|d| d.as_secs());
    // 上次拉取的本地日期 vs 今天
    let last_date = modified
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| crate::datasource::date_string_of(d.as_secs() as i64));
    let today = crate::datasource::local_date_string();
    let same_day = last_date.as_deref() == Some(today.as_str());
    if !cache_is_stale(age_secs, max_age_secs, same_day) {
        log::info!(
            "HexBox 数据缓存仍是今天拉的（{} 小时前），跳过启动更新",
            age_secs.unwrap_or(0) / 3600
        );
        return Ok(false);
    }
    match refresh_destiny(data_dir, false) {
        Ok(d) => {
            log::info!("HexBox 数据启动更新成功：patch {}，{} 个英雄", d.patch, d.heroes.len());
            Ok(true)
        }
        Err(e) => {
            log::warn!("HexBox 数据启动更新失败，继续用缓存/内置快照：{}", e);
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::cache_is_stale;

    #[test]
    fn missing_cache_is_stale() {
        assert!(cache_is_stale(None, 86_400, true));
    }

    #[test]
    fn fresh_cache_is_not_stale() {
        assert!(!cache_is_stale(Some(3_600), 86_400, true));
    }

    #[test]
    fn old_cache_is_stale() {
        assert!(cache_is_stale(Some(90_000), 86_400, true));
    }

    /// 回归：昨天拉过、今天第一次打开必须刷新，哪怕还不到 24 小时
    #[test]
    fn fresh_but_not_today_is_stale() {
        assert!(cache_is_stale(Some(3_600), 86_400, false));
    }
}
