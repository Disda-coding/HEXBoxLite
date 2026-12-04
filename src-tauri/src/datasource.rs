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
const UA: &str = "HexLite/0.1 (+screen-OCR assistant; contact: local user)";

pub struct Progress<F: Fn(String)> {
    pub log: F,
}

/// 轻量检查两个源的远端版本：只拉 ResG 版本列表 + Hexdata build id，
/// 不拉 173 个英雄详情。用于启动时判断本地 catalog 是否过期。
pub fn remote_stamp() -> Result<(String, String)> {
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
    // Hexdata 的 build id 在页面一个属性里，取到即停，不解析整张表
    let html = P::get_text(&client, &format!("{}/augments", HEXDATA_SITE))?;
    let hex_build = html
        .split("data-hexdata-build-id=\"")
        .nth(1)
        .and_then(|s| s.split('"').next())
        .unwrap_or("")
        .trim()
        .to_string();
    Ok((patch, hex_build))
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
        let client = Self::client()?;
        std::fs::create_dir_all(cache_dir)?;

        // ---- ResG ----
        (self.log)("ResG: 获取版本列表…".into());
        let versions: Vec<VersionInfo> = serde_json::from_value(Self::get_json_esm(&client, &format!("{}/versions.js", RESG_CDN))?)?;
        let latest = versions.first().ok_or_else(|| anyhow!("ResG 无可用版本"))?;
        (self.log)(format!("ResG: 当前版本 {}", latest.version));

        let champs_doc = Self::get_json_esm(&client, &format!("{}/versions/{}/champions.js", RESG_CDN, latest.version))?;
        let augs_doc = Self::get_json_esm(&client, &format!("{}/versions/{}/augments.js", RESG_CDN, latest.version))?;
        let patch = latest.version.clone();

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
            let f = cache_dir.join(format!("resg_hero_{}_{}.json", patch, c.id));
            let doc: Value = if f.exists() {
                cached_heroes += 1;
                serde_json::from_str(&std::fs::read_to_string(&f)?)?
            } else {
                let url = format!("{}/versions/{}/champions/{}.js", RESG_CDN, patch, c.id);
                let d = Self::get_json_esm(&client, &url)?;
                std::fs::write(&f, serde_json::to_string(&d)?)?;
                std::thread::sleep(Duration::from_millis(120));
                d
            };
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
        if cache.exists() {
            if let Ok(m) = serde_json::from_str::<HashMap<u32, String>>(&std::fs::read_to_string(&cache)?) {
                if !m.is_empty() {
                    return Ok(m);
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

