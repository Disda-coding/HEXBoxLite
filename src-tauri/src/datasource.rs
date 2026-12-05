//! 数据抓取：ResG CDN（结构化 ESM）+ Hexdata（服务端渲染表格）。
//!
//! ResG 端点（公开 CDN，无验证）：
//!   https://cdn.resg.top/api/v1/versions.js
//!   .../versions/{patch}/champions.js        英雄榜（wr/tier/场次）
//!   .../versions/{patch}/augments.js         符文榜（wr/pr/场次/梯度/稀有度/适配英雄）
//!   .../versions/{patch}/champions/{id}.js   英雄详情，ra = 该英雄各符文统计
//! Hexdata 端点（无防爬，robots 允许公开页）：
//!   https://hexdata.com.cn/augments  服务端渲染表格：名称 / 综合评分 · 胜率
use crate::catalog::{Augment, Catalog, CatalogMeta, Champion, ChampionItems, HeroAugmentStat, ItemStat};
use anyhow::{anyhow, Context, Result};
use scraper::{Html, Selector};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

const RESG_CDN: &str = "https://cdn.resg.top/api/v1";
const HEXDATA_SITE: &str = "https://hexdata.com.cn";
/// UA 里带项目地址：站方能一眼看出是谁在请求、有问题找谁。
/// 抓的都是公开静态端点（ResG 是无验证的公开 CDN，hexdata 的公开页面 robots 允许），
/// 但请求量上刻意保持克制：启动只查 3~4 个请求，全量重建串行 + 随机间隔 + 退避重试。
const UA: &str = "HexLite/0.1 (+screen-OCR assistant; https://github.com/Disda-coding/HEXBoxLite)";

pub struct Progress<F: Fn(String)> {
    pub log: F,
}

/// 远端两源的轻量版本指纹。三个字段都只用于「本地数据是不是过期了」的判断。
#[derive(Debug, Clone, Default)]
pub struct RemoteStamp {
    /// ResG 最新 patch 号
    pub patch: String,
    /// Hexdata 页面上的 build id（取不到就是空串，空值不能算「有新版本」）
    pub hex_build: String,
    /// ResG CDN 内容指纹：versions.js 的 ETag，退化用 Last-Modified。
    /// patch 号在整个版本周期里不变，而 ResG 会整站重传（实测 12-04 18:53
    /// 全站文件一起换新），只看 patch 号会漏掉同版本内的数据更新。
    pub resg_stamp: String,
}

/// 轻量检查两个源的远端版本：只拉 ResG 版本列表 + Hexdata build id，
/// 不拉 173 个英雄详情。用于启动时判断本地 catalog 是否过期。
pub fn remote_stamp() -> Result<RemoteStamp> {
    let client = ureq::AgentBuilder::new().timeout(Duration::from_secs(20)).build();
    // get_text / get_json_esm 是 Progress 的关联函数（不带 self），不能当实例方法调。
    // F 只用于 build() 的进度回调，这里给个空实现即可。
    type P = Progress<fn(String)>;
    let doc = P::get_json_esm(&client, &format!("{}/versions.js", RESG_CDN))?;
    let versions: Vec<VersionInfo> = serde_json::from_value(doc)
        .context("解析 ResG 版本列表失败")?;
    let patch = versions
        .first()
        .map(|v| v.version.clone())
        .ok_or_else(|| anyhow!("ResG 无可用版本"))?;
    log::debug!(
        "ResG 最新 patch {}（采集于 {}）",
        patch,
        versions.first().map(|v| v.collected_at.as_str()).unwrap_or("?")
    );
    // 内容指纹：HEAD 一次 versions.js 拿 ETag / Last-Modified，不下载正文（260 字节，
    // 但意义在于「CDN 上的东西换没换」，与 patch 号无关）。
    let resg_stamp = head_stamp(&client, &format!("{}/versions.js", RESG_CDN));
    // Hexdata 的 build id 在页面一个属性里，取到即停，不解析整张表
    let html = P::get_text(&client, &format!("{}/augments", HEXDATA_SITE))?;
    let hex_build = html
        .split("data-hexdata-build-id=\"")
        .nth(1)
        .and_then(|s| s.split('"').next())
        .unwrap_or("")
        .trim()
        .to_string();
    Ok(RemoteStamp { patch, hex_build, resg_stamp })
}

/// HEAD 一次拿内容指纹：优先 ETag，其次 Last-Modified；都拿不到返回空串
/// （空串与本地空串相等，不会误判成「有更新」）。
fn head_stamp(client: &ureq::Agent, url: &str) -> String {
    let resp = match client.head(url).set("User-Agent", UA).call() {
        Ok(r) => r,
        Err(e) => {
            log::debug!("HEAD {} 失败（不影响版本判断）: {}", url, e);
            return String::new();
        }
    };
    let pick = |name: &str| {
        resp.header(name)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    pick("ETag").or_else(|| pick("Last-Modified")).unwrap_or_default()
}

/// 远端指纹变了就把按 patch 命名的缓存作废。
///
/// 这些缓存原本**永不失效**：`resg_hero_{patch}_{id}.json` /
/// `hexdata_items_{patch}_{id}.json` 只在文件不存在时才下载。于是同一 patch 内
/// ResG 重新采集后，即使触发了重建，173 个英雄详情也全部走旧文件 —— 实测本地
/// 173 个英雄详情缓存全部停在 12-01 23:05，而 CDN 12-04 18:53 就整站换新了。
///
/// 刻意**不删**而是改名成 `.stale`：指纹变化后要重新拉 173 个文件，万一中途被
/// 限流或断网，`hero_doc()` 还能回退到旧副本，不至于整轮重建失败、本地数据清空。
fn purge_stale_caches(cache_dir: &Path, old_stamp: &str, new_stamp: &str) -> usize {
    if old_stamp == new_stamp {
        return 0;
    }
    let Ok(rd) = std::fs::read_dir(cache_dir) else { return 0 };
    let mut moved = 0usize;
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        let is_cache = (name.starts_with("resg_hero_") || name.starts_with("hexdata_items_"))
            && name.ends_with(".json");
        if !is_cache {
            continue;
        }
        let stale = ent.path().with_extension("json.stale");
        let _ = std::fs::remove_file(&stale);
        if std::fs::rename(ent.path(), &stale).is_ok() {
            moved += 1;
        }
    }
    log::info!(
        "远端内容指纹变化（{} → {}）：{} 个英雄/出装缓存已作废，重新拉取（失败时回退旧副本）",
        if old_stamp.is_empty() { "无" } else { old_stamp },
        if new_stamp.is_empty() { "无" } else { new_stamp },
        moved
    );
    moved
}

/// 本机当前日期（UTC+8），`YYYY-MM-DD`。用于「每天第一次打开」的判定。
pub fn local_date_string() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    date_string_of((secs + 8 * 3600) as i64)
}

/// 某个 Unix 时间戳（秒）对应的 UTC+8 日期
pub fn date_string_of(secs: i64) -> String {
    let days = secs.div_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    format!("{:04}-{:02}-{:02}", y, m, d)
}

/// 解析 `YYYY-MM-DDTHH:MM:SSZ` → Unix 秒（`chrono_like_now` 的逆运算）。
/// 格式不对返回 None —— 只用于「本地目录多久以前构建的」这种粗判，不追求完备。
pub fn parse_iso_utc(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if s.len() != 20 || b[10] != b'T' || b[19] != b'Z' {
        return None;
    }
    let num = |a: usize, n: usize| -> Option<i64> { s.get(a..a + n)?.parse::<i64>().ok() };
    let (y, mo, d) = (num(0, 4)?, num(5, 2)?, num(8, 2)?);
    let (h, mi, se) = (num(11, 2)?, num(14, 2)?, num(17, 2)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return None;
    }
    // days_from_civil（Howard Hinnant 的算法，civil_from_days 的逆）
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = if y2 >= 0 { y2 } else { y2 - 399 } / 400;
    let yoe = y2 - era * 400;
    let mp = if mo > 2 { mo - 3 } else { mo + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * 86400 + h * 3600 + mi * 60 + se)
}

impl<F: Fn(String)> Progress<F> {
    fn client() -> Result<ureq::Agent> {
        Ok(ureq::AgentBuilder::new().timeout(Duration::from_secs(60)).build())
    }

    fn get_text(client: &ureq::Agent, url: &str) -> Result<String> {
        match client.get(url).set("User-Agent", UA).call() {
            Ok(r) => Ok(r.into_string()?),
            Err(ureq::Error::Status(c, _)) => Err(anyhow!("{} 返回 HTTP {}", url, c)),
            Err(e) => Err(anyhow!("请求失败 {}: {}", url, e)),
        }
    }

    fn get_json_esm(client: &ureq::Agent, url: &str) -> Result<Value> {
        let txt = Self::get_text(client, url)?;
        let body = txt.trim().strip_prefix("export default").unwrap_or(txt.trim());
        Ok(serde_json::from_str(body.trim()).with_context(|| format!("解析 ESM JSON 失败: {}", url))?)
    }

    pub fn build(&self, cache_dir: &Path) -> Result<Catalog> {
        // CLI / 手动路径：自己查一次远端指纹再构建
        let stamp = remote_stamp()?;
        self.build_with(cache_dir, &stamp)
    }

    /// 用已查好的远端指纹构建目录。启动流程里 `remote_stamp()` 已经查过一次，
    /// 直接传进来省掉重复请求。
    pub fn build_with(&self, cache_dir: &Path, stamp: &RemoteStamp) -> Result<Catalog> {
        let client = Self::client()?;
        std::fs::create_dir_all(cache_dir)?;

        // 远端内容指纹变了 → 按 patch 命名的英雄/出装缓存全部作废。
        // 旧指纹从磁盘上现有的 catalog.json 里读（内嵌的官方名单不带 meta）。
        let old_stamp = std::fs::read_to_string(cache_dir.join("catalog.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .and_then(|v| v.get("meta").and_then(|m| m.get("resg_stamp")).and_then(|x| x.as_str()).map(str::to_string))
            .unwrap_or_default();
        purge_stale_caches(cache_dir, &old_stamp, &stamp.resg_stamp);

        // ---- ResG ----
        (self.log)(format!("ResG: 当前版本 {}（指纹 {}）", stamp.patch, if stamp.resg_stamp.is_empty() { "无" } else { &stamp.resg_stamp }));
        let patch = stamp.patch.clone();

        let champs_doc = Self::get_json_esm(&client, &format!("{}/versions/{}/champions.js", RESG_CDN, patch))?;
        let augs_doc = Self::get_json_esm(&client, &format!("{}/versions/{}/augments.js", RESG_CDN, patch))?;

        let mut champions: Vec<Champion> = vec![];
        let mut champ_wr: HashMap<u64, f64> = HashMap::new();
        if let Some(items) = champs_doc.get("items").and_then(|v| v.as_array()) {
            for it in items {
                let c: ResgChampion = serde_json::from_value(it.clone())?;
                champ_wr.insert(c.id, c.wr);
                champions.push(Champion {
                    id: c.id,
                    name: c.name,
                    title: c.title,
                    alias: c.alias,
                    wr: c.wr,
                    tier: Some(c.tier),
                    norm_name: String::new(),
                });
            }
        }

        let mut augments: Vec<Augment> = vec![];
        if let Some(items) = augs_doc.get("items").and_then(|v| v.as_array()) {
            for it in items {
                let a: ResgAugment = serde_json::from_value(it.clone())?;
                augments.push(Augment {
                    id: a.id,
                    name: a.name,
                    slug: String::new(),
                    quality: quality_name(a.quality),
                    wr: a.wr,
                    pr: a.pr,
                    games: a.tm,
                    tier: Some(a.tier),
                    hex_score: None,
                    hex_wr: None,
                    official_only: false,
                    norm_name: String::new(),
                    norm_slug: String::new(),
                });
            }
        }

        // ---- Hexdata 全局综合评分 ----
        let hex_build;
        let hex_rows = match self.fetch_hexdata_augments(&client, cache_dir) {
            Ok(v) => {
                hex_build = std::fs::read_to_string(cache_dir.join("hexdata_build.txt")).unwrap_or_default();
                v
            }
            Err(e) => {
                (self.log)(format!("Hexdata 抓取失败（将仅使用 ResG 数据）: {}", e));
                // 保留旧目录里的 build id：避免写空后下次启动误判「远端有新版本」
                // 而反复触发全量重建。评分列虽然掉了，meta 仍如实反映上次成功的版本。
                hex_build = std::fs::read_to_string(cache_dir.join("catalog.json"))
                    .ok()
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                    .and_then(|v| v.get("meta").and_then(|m| m.get("hexdata_build")).and_then(|x| x.as_str()).map(str::to_string))
                    .unwrap_or_default();
                HashMap::new()
            }
        };
        for a in augments.iter_mut() {
            if let Some((score, wr, slug)) = hex_rows.get(&a.name) {
                a.hex_score = Some(*score);
                a.hex_wr = Some(*wr);
                a.slug = slug.clone();
            }
        }

        // ---- 装备字典（Riot Data Dragon 中文名）----
        let item_names = match self.fetch_item_names(&client, cache_dir) {
            Ok(m) => m,
            Err(e) => {
                (self.log)(format!("装备名抓取失败（装备只显示 ID）: {}", e));
                HashMap::new()
            }
        };

        // ---- 英雄 × 符文（ResG 英雄详情 ra）----
        let total = champions.len();
        let mut hero_augments: HashMap<u64, Vec<HeroAugmentStat>> = HashMap::new();
        let mut champ_items: HashMap<u64, ChampionItems> = HashMap::new();
        let mut cached_heroes = 0usize;
        for (idx, c) in champions.iter().enumerate() {
            let (doc, from_cache) = self.hero_doc(&client, cache_dir, &patch, c.id)?;
            if from_cache {
                cached_heroes += 1;
            }
            if let Some(ra) = doc.get("ra").and_then(|v| v.as_array()) {
                let mut v = vec![];
                for row in ra {
                    if let Some(arr) = row.as_array() {
                        if let Some(s) = parse_ra_row(arr) {
                            v.push(s);
                        }
                    }
                }
                v.sort_by(|x, y| y.games.cmp(&x.games));
                hero_augments.insert(c.id, v);
            }
            // 出装：ResG 英雄详情 ia.items，行格式 [itemId, games, wins, ?, ?]
            let hero_tm = doc.get("champion").and_then(|v| v.get("tm")).and_then(|v| v.as_u64()).unwrap_or(0);
            if let Some(arr) = doc.get("ia").and_then(|v| v.get("items")).and_then(|v| v.as_array()) {
                let mut v: Vec<ItemStat> = vec![];
                for row in arr.iter().take(16) {
                    let Some(r) = row.as_array() else { continue };
                    let id = r.first().and_then(|x| x.as_u64()).map(|x| x as u32);
                    let games = r.get(1).and_then(|x| x.as_u64()).unwrap_or(0);
                    let wins = r.get(2).and_then(|x| x.as_u64()).unwrap_or(0);
                    if let (Some(id), true) = (id, games > 0) {
                        v.push(ItemStat {
                            id,
                            games,
                            wr: wins as f64 / games as f64,
                            pr: if hero_tm > 0 { games as f64 / hero_tm as f64 } else { 0.0 },
                            score: None,
                            delta: None,
                        });
                    }
                }
                if !v.is_empty() {
                    champ_items.entry(c.id).or_default().resg = v;
                }
            }
            // 成品出装路线：ia.combos["5"] = [[rank, [itemIds], games, wins, wr×1e4, pr×1e4], ...]
            if let Some(arr) = doc.get("ia").and_then(|v| v.get("combos")).and_then(|v| v.get("5")).and_then(|v| v.as_array()) {
                let mut orders: Vec<crate::catalog::ItemOrder> = vec![];
                for row in arr.iter().take(10) {
                    let Some(r) = row.as_array() else { continue };
                    let Some(ids) = r.get(1).and_then(|x| x.as_array()) else { continue };
                    let items: Vec<u32> = ids.iter().filter_map(|x| x.as_u64()).map(|x| x as u32).collect();
                    if items.len() < 4 {
                        continue;
                    }
                    let games = r.get(2).and_then(|x| x.as_u64()).unwrap_or(0);
                    let wr = r.get(4).and_then(|x| x.as_f64()).unwrap_or(0.0) / 10000.0;
                    let pr = r.get(5).and_then(|x| x.as_f64()).unwrap_or(0.0) / 10000.0;
                    if games > 0 && wr > 0.0 {
                        orders.push(crate::catalog::ItemOrder { items, games, wr, pr });
                    }
                }
                if !orders.is_empty() {
                    champ_items.entry(c.id).or_default().orders = orders;
                }
            }
            if idx % 20 == 0 || idx + 1 == total {
                (self.log)(format!("ResG: 英雄详情 {}/{}（缓存命中 {}）", idx + 1, total, cached_heroes));
            }
        }

        // Hexdata 的出装只按需抓（站方对批量请求限流 429），见 fetch_hero_items

        let meta = CatalogMeta {
            patch: patch.clone(),
            generated_at: chrono_like_now(),
            resg_version: patch,
            hexdata_build: hex_build,
            resg_stamp: stamp.resg_stamp.clone(),
        };
        let mut cat = Catalog {
            meta,
            augments,
            champions,
            hero_augments,
            item_names,
            items: champ_items,
            aug_by_id: HashMap::new(),
            champ_by_id: HashMap::new(),
            champ_norm: HashMap::new(),
            name_index: HashMap::new(),
            matchup: None,
        };
        cat.finalize();
        cat.save(cache_dir)?;
        (self.log)(format!("目录构建完成：{} 符文 / {} 英雄 / patch {}", cat.augments.len(), cat.champions.len(), cat.meta.patch));
        Ok(cat)
    }

    /// 取一个英雄的 ResG 详情：缓存优先 → 联网（带退避重试）→ 上一次的 `.stale` 兜底。
    ///
    /// 返回 `(doc, 是否来自缓存)`。三个设计点都是为了「别把站方当爬虫」和
    /// 「别因为一次 429 就把整轮重建搞崩」：
    /// - 逐个请求、串行、带 250~350ms 随机间隔（原 120ms）：173 个英雄详情
    ///   从 21 秒拉长到 ~50 秒，请求速率 ~3.4/s。
    /// - 429 / 5xx 指数退避重试（2s / 4s / 8s），三次都失败才放弃。
    /// - 放弃时用指纹变化前留下的 `.stale` 副本：数据旧一点，但不会整轮没数据。
    fn hero_doc(&self, client: &ureq::Agent, cache_dir: &Path, patch: &str, id: u64) -> Result<(Value, bool)> {
        let f = cache_dir.join(format!("resg_hero_{}_{}.json", patch, id));
        if f.exists() {
            if let Ok(txt) = std::fs::read_to_string(&f) {
                match serde_json::from_str::<Value>(&txt) {
                    Ok(v) => return Ok((v, true)),
                    // 缓存文件坏了（上次写盘被打断）就当没有，走联网
                    Err(e) => log::warn!("英雄详情缓存损坏，重新拉取 {}: {:#}", f.display(), e),
                }
            }
        }
        let url = format!("{}/versions/{}/champions/{}.js", RESG_CDN, patch, id);
        let mut last_err = String::new();
        for attempt in 0..3 {
            match Self::get_json_esm(client, &url) {
                Ok(d) => {
                    std::fs::write(&f, serde_json::to_string(&d)?)?;
                    // 随机间隔：固定 120ms 的等间隔请求最像爬虫
                    let jitter = 250 + (id % 7) * 15 + (attempt as u64) * 10;
                    std::thread::sleep(Duration::from_millis(jitter));
                    return Ok((d, false));
                }
                Err(e) => {
                    let msg = format!("{:#}", e);
                    let retryable = msg.contains("429") || msg.contains("HTTP 5") || msg.contains("请求失败");
                    last_err = msg;
                    if !retryable || attempt == 2 {
                        break;
                    }
                    std::thread::sleep(Duration::from_secs(2 << attempt));
                }
            }
        }
        // 兜底：指纹变化前留下的旧副本
        let stale = f.with_extension("json.stale");
        if let Ok(txt) = std::fs::read_to_string(&stale) {
            if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                log::warn!("英雄 #{} 详情拉取失败（{}），沿用上一次的旧数据", id, last_err);
                return Ok((v, true));
            }
        }
        Err(anyhow!("英雄 #{} 详情拉取失败: {}", id, last_err))
    }

    /// 抓 hexdata /augments 表格：名称 → (综合评分, 胜率, slug)
    fn fetch_hexdata_augments(&self, client: &ureq::Agent, cache_dir: &Path) -> Result<HashMap<String, (f64, f64, String)>> {
        (self.log)("Hexdata: 抓取符文榜…".into());
        let html = Self::get_text(client, &format!("{}/augments", HEXDATA_SITE))?;
        if let Some(b) = html.split("data-hexdata-build-id=\"").nth(1).and_then(|s| s.split('"').next()) {
            let _ = std::fs::write(cache_dir.join("hexdata_build.txt"), b);
        }
        std::fs::write(cache_dir.join("hexdata_augments.html"), &html)?;
        let doc = Html::parse_document(&html);
        let rows = Selector::parse("table tbody tr").unwrap();
        let link = Selector::parse("td a").unwrap();
        let mut out = HashMap::new();
        for tr in doc.select(&rows) {
            let tds: Vec<_> = tr.select(&Selector::parse("td").unwrap()).collect();
            if tds.len() < 2 {
                continue;
            }
            let name = tds[0].text().collect::<String>().trim().to_string();
            let metric = tds[1].text().collect::<String>();
            let slug = tr
                .select(&link)
                .next()
                .and_then(|a| a.value().attr("href"))
                .map(|h| h.rsplit('/').next().unwrap_or("").splitn(2, '-').nth(1).unwrap_or("").to_string())
                .unwrap_or_default();
            let number = |s: &str| s.replace('%', " ").replace('·', " ").split_whitespace().last().and_then(|t| t.parse::<f64>().ok());
            let parts: Vec<&str> = metric.split('·').map(str::trim).collect();
            let score = parts.first().and_then(|s| number(s));
            let wr = parts.get(1).and_then(|s| number(s));
            if let (Some(sc), Some(w)) = (score, wr) {
                out.insert(name, (sc, w / 100.0, slug));
            }
        }
        if out.is_empty() {
            return Err(anyhow!("hexdata 页面未解析到符文表格（页面结构可能变化）"));
        }
        (self.log)(format!("Hexdata: 解析到 {} 个符文评分", out.len()));
        if let Ok(b) = std::fs::read_to_string(cache_dir.join("hexdata_build.txt")) {
            let _ = b;
        }
        Ok(out)
    }

    /// Riot Data Dragon 的中文装备字典：item id → 装备名
    fn fetch_item_names(&self, client: &ureq::Agent, cache_dir: &Path) -> Result<HashMap<u32, String>> {
        let cache = cache_dir.join("ddragon_item_names.json");
        // 装备名跟着游戏版本走，新装备上线后老字典会缺名字。原来是「存在就永远用」，
        // 加个 7 天 TTL：新版本上线一周内自动跟上。
        const ITEM_NAMES_TTL_SECS: u64 = 7 * 24 * 3600;
        if cache.exists() {
            let fresh = std::fs::metadata(&cache)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .map(|d| d.as_secs() < ITEM_NAMES_TTL_SECS)
                .unwrap_or(false);
            if fresh {
                if let Ok(m) = serde_json::from_str::<HashMap<u32, String>>(&std::fs::read_to_string(&cache)?) {
                    if !m.is_empty() {
                        return Ok(m);
                    }
                }
            }
        }
        let ver_txt = Self::get_text(client, "https://ddragon.leagueoflegends.com/api/versions.json")?;
        let vers: Value = serde_json::from_str(&ver_txt)?;
        let ver = vers.get(0).and_then(|v| v.as_str()).ok_or_else(|| anyhow!("ddragon 版本列表为空"))?.to_string();
        let url = format!("https://ddragon.leagueoflegends.com/cdn/{}/data/zh_CN/item.json", ver);
        let doc: Value = serde_json::from_str(&Self::get_text(client, &url)?)?;
        let mut out = HashMap::new();
        if let Some(data) = doc.get("data").and_then(|v| v.as_object()) {
            for (id, it) in data {
                if let (Ok(id), Some(name)) = (id.parse::<u32>(), it.get("name").and_then(|v| v.as_str())) {
                    out.insert(id, name.to_string());
                }
            }
        }
        if out.is_empty() {
            return Err(anyhow!("ddragon 装备字典为空"));
        }
        std::fs::write(&cache, serde_json::to_string(&out)?)?;
        (self.log)(format!("装备字典: {} 件（ddragon {}）", out.len(), ver));
        Ok(out)
    }

    /// 抓 hexdata 英雄页的「装备」表：装备名 / HexScore / 胜率 / 样本
    fn fetch_hexdata_hero_items(
        &self,
        client: &ureq::Agent,
        cache_dir: &Path,
        patch: &str,
        hero_id: u64,
        alias: &str,
    ) -> Result<Vec<ItemStat>> {
        let f = cache_dir.join(format!("hexdata_items_{}_{}.json", patch, hero_id));
        if let Ok(txt) = std::fs::read_to_string(&f) {
            if let Ok(v) = serde_json::from_str::<Vec<ItemStat>>(&txt) {
                if !v.is_empty() {
                    return Ok(v);
                }
            }
        }
        let slug: String = alias.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_lowercase();
        let url = format!("{}/hero/{}-{}", HEXDATA_SITE, hero_id, slug);
        let html = Self::get_text(client, &url)?;
        let doc = Html::parse_document(&html);
        let table_sel = Selector::parse("table").unwrap();
        let tr_sel = Selector::parse("tbody tr").unwrap();
        let td_sel = Selector::parse("td").unwrap();
        let a_sel = Selector::parse("td a").unwrap();
        let mut out: Vec<ItemStat> = vec![];
        for table in doc.select(&table_sel) {
            let head: String = table
                .select(&Selector::parse("thead th").unwrap())
                .map(|th| th.text().collect::<String>())
                .collect::<Vec<_>>()
                .join("|");
            if !head.contains("装备") {
                continue;
            }
            for tr in table.select(&tr_sel) {
                let tds: Vec<_> = tr.select(&td_sel).collect();
                if tds.len() < 4 {
                    continue;
                }
                let id = tr
                    .select(&a_sel)
                    .next()
                    .and_then(|a| a.value().attr("href"))
                    .and_then(|h| h.rsplit('/').next())
                    .and_then(|s| s.parse::<u32>().ok());
                let score = tds[1].text().collect::<String>().trim().parse::<f64>().ok();
                let wr = tds[2].text().collect::<String>().replace('%', "").trim().parse::<f64>().ok().map(|v| v / 100.0);
                let games = tds[3].text().collect::<String>().replace(',', "").trim().parse::<u64>().ok();
                if let (Some(id), Some(wr)) = (id, wr) {
                    out.push(ItemStat { id, games: games.unwrap_or(0), wr, pr: 0.0, score, delta: None });
                }
            }
            break;
        }
        if !out.is_empty() {
            let _ = std::fs::write(&f, serde_json::to_string(&out)?);
        }
        Ok(out)
    }
}

/// 按需抓某个英雄的 Hexdata 出装（1 个请求，带缓存与 429 退避）。
/// 批量抓会触发站方限流，所以只在真正需要该英雄时调用。
/// 只读本地缓存（不发网络请求）：控制台打开英雄页时先用它，避免等 Hexdata
pub fn cached_hero_items(hero_id: u64, patch: &str) -> Option<Vec<ItemStat>> {
    let f = crate::config::data_dir().join(format!("hexdata_items_{}_{}.json", patch, hero_id));
    let txt = std::fs::read_to_string(&f).ok()?;
    let v: Vec<ItemStat> = serde_json::from_str(&txt).ok()?;
    if v.is_empty() { None } else { Some(v) }
}

pub fn fetch_hero_items(hero_id: u64, alias: &str, patch: &str) -> Result<Vec<ItemStat>> {
    let cache_dir = crate::config::data_dir();
    let f = cache_dir.join(format!("hexdata_items_{}_{}.json", patch, hero_id));
    if let Ok(txt) = std::fs::read_to_string(&f) {
        if let Ok(v) = serde_json::from_str::<Vec<ItemStat>>(&txt) {
            if !v.is_empty() {
                return Ok(v);
            }
        }
    }
    let client = ureq::AgentBuilder::new().timeout(Duration::from_secs(30)).build();
    let slug: String = alias.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_lowercase();
    let url = format!("{}/hero/{}-{}", HEXDATA_SITE, hero_id, slug);
    let mut html = String::new();
    for attempt in 0..3 {
        match client.get(&url).set("User-Agent", UA).call() {
            Ok(r) => {
                html = r.into_string()?;
                break;
            }
            Err(ureq::Error::Status(429, _)) if attempt < 2 => {
                std::thread::sleep(Duration::from_secs(4));
            }
            Err(ureq::Error::Status(c, _)) => return Err(anyhow!("{} 返回 HTTP {}", url, c)),
            Err(e) => return Err(anyhow!("请求失败 {}: {}", url, e)),
        }
    }
    if html.is_empty() {
        return Err(anyhow!("{} 被限流，稍后再试", url));
    }
    let doc = Html::parse_document(&html);
    let table_sel = Selector::parse("table").unwrap();
    let tr_sel = Selector::parse("tbody tr").unwrap();
    let td_sel = Selector::parse("td").unwrap();
    let a_sel = Selector::parse("td a").unwrap();
    let mut out: Vec<ItemStat> = vec![];
    for table in doc.select(&table_sel) {
        let head: String = table
            .select(&Selector::parse("thead th").unwrap())
            .map(|th| th.text().collect::<String>())
            .collect::<Vec<_>>()
            .join("|");
        if !head.contains("装备") {
            continue;
        }
        for tr in table.select(&tr_sel) {
            let tds: Vec<_> = tr.select(&td_sel).collect();
            if tds.len() < 4 {
                continue;
            }
            let id = tr
                .select(&a_sel)
                .next()
                .and_then(|a| a.value().attr("href"))
                .and_then(|h| h.rsplit('/').next())
                .and_then(|s| s.parse::<u32>().ok());
            let score = tds[1].text().collect::<String>().trim().parse::<f64>().ok();
            let wr = tds[2].text().collect::<String>().replace('%', "").trim().parse::<f64>().ok().map(|v| v / 100.0);
            let games = tds[3].text().collect::<String>().replace(',', "").trim().parse::<u64>().ok();
            if let (Some(id), Some(wr)) = (id, wr) {
                out.push(ItemStat { id, games: games.unwrap_or(0), wr, pr: 0.0, score, delta: None });
            }
        }
        break;
    }
    if !out.is_empty() {
        let _ = std::fs::write(&f, serde_json::to_string(&out)?);
    }
    Ok(out)
}

fn chrono_like_now() -> String {
    // 简易 UTC 时间格式化（不引入 chrono）：2026-12-01T12:00:00Z
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let days = secs / 86400;
    let rem = secs % 86400;
    let (y, m, d) = civil_from_days(days as i64);
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", y, m, d, rem / 3600, (rem % 3600) / 60, rem % 60)
}

pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn quality_name(q: u8) -> String {
    match q {
        1 => "silver".into(),
        2 => "gold".into(),
        3 => "prismatic".into(),
        _ => format!("q{}", q),
    }
}

/// resg 英雄详情 ra 行：[augmentId, quality, games, wins, wr×1e4, pr×1e4, wr×1e4, delta×1e4, ciLow×1e4, ciHigh×1e4, label]
fn parse_ra_row(a: &[Value]) -> Option<HeroAugmentStat> {
    if a.len() < 6 {
        return None;
    }
    let num = |i: usize| a.get(i).and_then(|v| v.as_f64());
    Some(HeroAugmentStat {
        augment_id: a[0].as_u64()?,
        games: a[2].as_u64()?,
        wr: num(4)? / 10000.0,
        pr: num(5).unwrap_or(0.0) / 10000.0,
        ci_low: num(8).unwrap_or(0.0) / 10000.0,
        ci_high: num(9).unwrap_or(0.0) / 10000.0,
        delta: num(7).map(|d| d / 10000.0),
        label: a.get(10).and_then(|v| v.as_str()).map(String::from),
    })
}

#[derive(Deserialize)]
struct VersionInfo {
    version: String,
    /// ResG 自己的采集时间。patch 号不变但这个字段会随重新采集前进，
    /// 只用于日志佐证，过期判定靠 ETag。
    #[serde(default, rename = "collectedAt")]
    collected_at: String,
}

#[derive(Deserialize)]
struct ResgChampion {
    id: u64,
    name: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    alias: String,
    #[serde(default)]
    wr: f64,
    #[serde(default)]
    tier: String,
}

#[derive(Deserialize)]
struct ResgAugment {
    id: u64,
    name: String,
    #[serde(default)]
    tm: u64,
    #[serde(default)]
    wm: u64,
    #[serde(default)]
    wr: f64,
    #[serde(default)]
    pr: f64,
    #[serde(default)]
    tier: String,
    #[serde(default)]
    quality: u8,
}


#[cfg(test)]
mod tests {
    use super::*;

    /// parse_iso_utc 必须和 chrono_like_now / civil_from_days 互逆，
    /// 否则「本地目录多久以前构建的」会算错，重建限流就形同虚设。
    #[test]
    fn iso_utc_roundtrips() {
        for secs in [1_796_394_296i64, 1_700_000_000, 1_000_000_000, 1_800_000_000] {
            let s = {
                let days = secs.div_euclid(86400);
                let rem = secs.rem_euclid(86400);
                let (y, m, d) = civil_from_days(days);
                format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", y, m, d, rem / 3600, (rem % 3600) / 60, rem % 60)
            };
            assert_eq!(parse_iso_utc(&s), Some(secs), "{}", s);
        }
    }

    #[test]
    fn iso_utc_rejects_garbage() {
        assert_eq!(parse_iso_utc(""), None);
        assert_eq!(parse_iso_utc("2026-12-04 14:24:56Z"), None);
        assert_eq!(parse_iso_utc("2026-13-04T14:24:56Z"), None);
        assert_eq!(parse_iso_utc("2026-12-04T14:24:56"), None);
    }

    /// 本地日期用 UTC+8：跨天判定必须按本地自然日，不能按 UTC。
    #[test]
    fn local_date_uses_utc_plus_8() {
        // 2026-12-04T16:30:00Z（Unix 1796401800）= 本地 12-05 00:30
        assert_eq!(date_string_of(1_796_401_800 + 8 * 3600), "2026-12-05");
        // 同一个时刻按 UTC 算还是 12-04
        assert_eq!(date_string_of(1_796_401_800), "2026-12-04");
    }
}
