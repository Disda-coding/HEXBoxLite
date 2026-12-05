//! 数据目录：符文、英雄、英雄×符文 的离线结构与加载。
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CatalogMeta {
    pub patch: String,
    pub generated_at: String,
    pub resg_version: String,
    pub hexdata_build: String,
    /// ResG CDN 的内容指纹（versions.js 的 ETag，退化用 Last-Modified）。
    ///
    /// 为什么需要：patch 号在整个版本周期里不变，而 ResG 会反复重新采集并整站
    /// 重传（实测 12-04 18:53 全站文件一起换新，versions.js 首条 collectedAt
    /// 仍是 12-01）。只看 patch 号，同版本内的数据更新永远检测不到。
    #[serde(default)]
    pub resg_stamp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Augment {
    pub id: u64,
    pub name: String,
    /// 英文 slug（来自 hexdata URL），用于 OCR 匹配
    pub slug: String,
    /// 稀有度：silver / gold / prismatic
    pub quality: String,
    /// resg 全局数据
    pub wr: f64,
    pub pr: f64,
    pub games: u64,
    pub tier: Option<String>,
    /// hexdata 综合评分 0~100
    pub hex_score: Option<f64>,
    pub hex_wr: Option<f64>,
    /// 只来自官方 ARAM 名单、没有社区统计数据的条目：仅参与识别，不参与推荐打分
    #[serde(default)]
    pub official_only: bool,
    #[serde(skip)]
    pub norm_name: String,
    #[serde(skip)]
    pub norm_slug: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Champion {
    pub id: u64,
    pub name: String,
    pub title: String,
    pub alias: String,
    pub wr: f64,
    pub tier: Option<String>,
    #[serde(skip)]
    pub norm_name: String,
}

/// 单件装备在某英雄上的表现
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ItemStat {
    pub id: u32,
    pub games: u64,
    pub wr: f64,
    /// 出场率（ResG 有，Hexdata 页面不给则 0）
    pub pr: f64,
    /// Hexdata 的 HexScore
    pub score: Option<f64>,
    /// 胜率影响：该装备局胜率 − 本英雄整体胜率（正=提升，负=拉低）
    #[serde(default)]
    pub delta: Option<f64>,
}

/// 一条完整出装路线（ResG 的 combos，按购买顺序）
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ItemOrder {
    pub items: Vec<u32>,
    pub games: u64,
    pub wr: f64,
    pub pr: f64,
}

/// 一个英雄的出装推荐：两个平台各一份
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ChampionItems {
    pub resg: Vec<ItemStat>,
    pub hex: Vec<ItemStat>,
    /// ResG 的成品出装路线（5 件套，按胜率排）
    #[serde(default)]
    pub orders: Vec<ItemOrder>,
}

/// 英雄在某符文上的表现
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct HeroAugmentStat {
    pub augment_id: u64,
    pub games: u64,
    pub wr: f64,
    pub pr: f64,
    pub ci_low: f64,
    pub ci_high: f64,
    /// 相对本英雄基础胜率的增量（resg dl）
    pub delta: Option<f64>,
    pub label: Option<String>,
}

/// 符文在两个伤害类型上的证据：[收缩后的 delta, 样本量]
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MatchupSplit {
    #[serde(default)]
    pub physical: Option<[f64; 2]>,
    #[serde(default)]
    pub magic: Option<[f64; 2]>,
}

/// 英雄的伤害构成与符文证据
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MatchupHero {
    #[serde(default)]
    pub physical: f64,
    #[serde(default)]
    pub magic: f64,
    #[serde(default)]
    pub augments: HashMap<u64, MatchupSplit>,
}

/// 某符文在某阶段的胜率偏移及其方差
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StageShift {
    pub shift: f64,
    #[serde(default)]
    pub variance: f64,
}

/// 双重差分收缩模型（baseline 内嵌进二进制，运行时可被 data 目录下的同名文件覆盖）
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MatchupModel {
    #[serde(default, rename = "schemaVersion")]
    pub schema_version: u32,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub patch: String,
    #[serde(default, rename = "shrinkGames")]
    pub shrink_games: f64,
    #[serde(default)]
    pub heroes: HashMap<u64, MatchupHero>,
    #[serde(default)]
    pub stages: HashMap<String, StageShift>,
}

/// 一次英雄×符文查询的证据，供打分与低置信度标注使用
#[derive(Debug, Clone, Copy)]
pub struct MatchupEvidence {
    /// 按英雄伤害构成加权后的收缩 delta（已是 [p_c(H,A)-p(H,A)]-[p_c(H)-p(H)] 口径）
    pub delta: f64,
    /// 两个伤害类型的样本量之和
    pub games: u64,
    /// n / (n + K)，样本越厚越接近 1
    pub confidence: f64,
    pub stage_shift: Option<f64>,
    pub stage_sigma: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Catalog {
    pub meta: CatalogMeta,
    pub augments: Vec<Augment>,
    pub champions: Vec<Champion>,
    /// hero_id → 符文统计
    pub hero_augments: HashMap<u64, Vec<HeroAugmentStat>>,
    /// 装备 id → 中文名（来自 Riot Data Dragon）
    #[serde(default)]
    pub item_names: HashMap<u32, String>,
    /// hero_id → 两平台出装
    #[serde(default)]
    pub items: HashMap<u64, ChampionItems>,
    #[serde(skip)]
    pub aug_by_id: HashMap<u64, usize>,
    #[serde(skip)]
    pub champ_by_id: HashMap<u64, usize>,
    /// hero_id → 英雄名小写（手动匹配用）
    #[serde(skip)]
    pub champ_norm: HashMap<String, u64>,
    /// 归一化符文名 → augments 下标（别名表命中后回查用）
    #[serde(skip)]
    pub name_index: HashMap<String, usize>,
    /// 双重差分 + K 收缩 + 伤害类型拆分的精修模型（可选）
    #[serde(skip)]
    pub matchup: Option<MatchupModel>,
}

/// 官方 LCU 的 ARAM 海克斯名单（CommunityDragon 镜像，由 tools/sync_augments.py 生成）。
///
/// 为什么需要：ResG / HexData 这类社区统计站只收录「有样本量」的条目，官方池里
/// 新上线或冷门的名字拿不到（实测当前版本缺 40 个：地狱三头犬、空投熊、量子计算…），
/// OCR 就算认对了字也对不上名单。这份表只补名字，不带任何统计量。
const OFFICIAL_ARAM: &str = include_str!("../data/aram_official.json");

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct OfficialEntry {
    /// 官方 augment id —— 与 ResG / HexData 同一套 id（实测 131 条全对、名字零冲突），
    /// 所以补进来的条目用真实 id，将来统计库补上数据时能直接对上
    #[serde(default)]
    id: Option<u64>,
    #[serde(default)]
    name_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    name_en: String,
    #[serde(default)]
    rarity: String,
    #[serde(default)]
    icon: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct OfficialPool {
    #[serde(default)]
    augments: Vec<OfficialEntry>,
}

/// 统计站还没命名时给的占位名，形如「海克斯 #3176」
fn is_placeholder_name(name: &str) -> bool {
    name.trim().starts_with("海克斯 #")
}

/// 文本归一化：小写、去空白与标点、常见 OCR 混淆字符归并
pub fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let c = match ch {
            '０'..='９' => (ch as u32 - 0xFF10 + b'0' as u32) as u8 as char,
            'Ａ'..='Ｚ' => (ch as u32 - 0xFF21 + b'A' as u32) as u8 as char,
            'ａ'..='ｚ' => (ch as u32 - 0xFF41 + b'a' as u32) as u8 as char,
            _ => ch,
        };
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        }
    }
    out
}

/// 相似度 0~100：取「字符比例」与「Levenshtein 归一化相似度」的较大者（后者对 OCR 错字更友好）
pub fn similarity(a: &str, b: &str) -> f64 {
    let r = rapidfuzz::fuzz::ratio(a.chars(), b.chars());
    let l = rapidfuzz::distance::levenshtein::normalized_similarity(a.chars(), b.chars());
    r.max(l) * 100.0
}

impl Catalog {
    pub fn load(dir: &Path) -> Result<Catalog> {
        let p = dir.join("catalog.json");
        let txt = std::fs::read_to_string(&p)?;
        let mut c: Catalog = serde_json::from_str(&txt)?;
        c.finalize();
        // 基线模型编译期内嵌，无需安装 HexBox；data 目录下的同名文件可覆盖（便于后续换数据源）。
        c.matchup = serde_json::from_str(include_str!("../data/matchup_model.json")).ok();
        let override_path = dir.join("matchup_model.json");
        if override_path.is_file() {
            match std::fs::read_to_string(&override_path)
                .map_err(anyhow::Error::from)
                .and_then(|t| serde_json::from_str::<MatchupModel>(&t).map_err(anyhow::Error::from))
            {
                Ok(m) => {
                    log::info!("matchup 模型已从 {} 覆盖加载", override_path.display());
                    c.matchup = Some(m);
                }
                Err(e) => log::warn!("matchup_model.json 解析失败，使用内嵌基线: {}", e),
            }
        }
        Ok(c)
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir)?;
        std::fs::write(dir.join("catalog.json"), serde_json::to_string(self)?)?;
        Ok(())
    }

    /// 把官方 ARAM 名单并进识别目录。
    ///
    /// 两件事：
    /// 1. **按 id 补名**：目录里名字是「海克斯 #3176」这种占位的，用官方中文名替换。
    ///    这类条目本身带着统计（om 967 万局），补上名字推荐立刻可用。
    /// 2. **补缺**：官方池里目录完全没有的，用官方 id 建条目，`official_only = true`、
    ///    `games = 0`，只用于识别；将来统计库补上同一 id 的数据会自动接上。
    ///
    /// 幂等：同 id 已在目录里就跳过，重复 finalize 不会堆积。
    fn merge_official_aram(&mut self) {
        let Ok(pool) = serde_json::from_str::<OfficialPool>(OFFICIAL_ARAM) else {
            log::warn!("aram_official.json 解析失败，跳过官方名单合并");
            return;
        };
        if pool.augments.is_empty() {
            return;
        }
        let mut by_id: HashMap<u64, usize> =
            self.augments.iter().enumerate().map(|(i, a)| (a.id, i)).collect();
        let mut seen: std::collections::HashSet<String> =
            self.augments.iter().map(|a| normalize(&a.name)).collect();
        let mut added = 0usize;
        let mut renamed = 0usize;
        for e in &pool.augments {
            let name = e.name.trim();
            let nn = normalize(name);
            // 「？？？」这类纯符号名不参与匹配
            if nn.is_empty() || nn.chars().all(|c| !c.is_alphanumeric()) {
                continue;
            }
            // ① 同 id 已存在：占位名用官方名补全
            if let Some(id) = e.id {
                if let Some(&i) = by_id.get(&id) {
                    let a = &mut self.augments[i];
                    if is_placeholder_name(&a.name) && normalize(&a.name) != nn {
                        log::info!("官方名单补名: {} → {}", a.name.trim(), name);
                        a.name = name.to_string();
                        a.official_only = false;
                        renamed += 1;
                    }
                    continue;
                }
            }
            if !seen.insert(nn.clone()) {
                continue;
            }
            let quality = match e.rarity.as_str() {
                "silver" | "gold" | "prismatic" => e.rarity.clone(),
                _ => "silver".to_string(),
            };
            let id = e.id.unwrap_or(900_000 + added as u64);
            self.augments.push(Augment {
                id,
                name: name.to_string(),
                slug: normalize(&e.name_en),
                quality,
                wr: 0.0,
                pr: 0.0,
                games: 0,
                tier: None,
                hex_score: None,
                hex_wr: None,
                official_only: true,
                norm_name: nn,
                norm_slug: String::new(),
            });
            by_id.insert(id, self.augments.len() - 1);
            added += 1;
        }
        if added > 0 || renamed > 0 {
            log::info!("官方 ARAM 名单：补名 {} 条 / 新增仅识别条目 {} 条", renamed, added);
        }
    }

    pub fn finalize(&mut self) {
        self.merge_official_aram();
        self.aug_by_id.clear();
        self.champ_by_id.clear();
        self.champ_norm.clear();
        self.name_index.clear();
        for (i, a) in self.augments.iter_mut().enumerate() {
            a.norm_name = normalize(&a.name);
            a.norm_slug = normalize(&a.slug);
            self.aug_by_id.insert(a.id, i);
            self.name_index.insert(a.norm_name.clone(), i);
        }
        for (i, c) in self.champions.iter_mut().enumerate() {
            c.norm_name = normalize(&c.name);
            self.champ_by_id.insert(c.id, i);
            self.champ_norm.insert(c.norm_name.clone(), c.id);
            for n in [c.title.as_str(), c.alias.as_str()] {
                let n = normalize(n);
                if !n.is_empty() {
                    self.champ_norm.insert(n, c.id);
                }
            }
        }
    }

    pub fn hero_stats(&self, hero: u64, augment: u64) -> Option<&HeroAugmentStat> {
        self.hero_augments.get(&hero)?.iter().find(|s| s.augment_id == augment)
    }

    /// 查询精修模型：按英雄的物理/魔法伤害构成对两侧 delta 加权。
    /// 只有一个伤害类型有数据时直接用该侧；两侧都缺则视作无证据。
    pub fn matchup_evidence(&self, hero: u64, augment: u64, stage: u32) -> Option<MatchupEvidence> {
        let model = self.matchup.as_ref()?;
        let mh = model.heroes.get(&hero)?;
        let split = mh.augments.get(&augment)?;

        let (delta, games) = match (split.physical, split.magic) {
            (Some([pd, pn]), Some([md, mn])) => {
                let total = mh.physical + mh.magic;
                if total > 0.0 {
                    ((pd * mh.physical + md * mh.magic) / total, pn + mn)
                } else if pn >= mn {
                    (pd, pn)
                } else {
                    (md, mn)
                }
            }
            (Some([d, n]), None) => (d, n),
            (None, Some([d, n])) => (d, n),
            (None, None) => return None,
        };

        let k = if model.shrink_games > 0.0 { model.shrink_games } else { 16000.0 };
        let g = games as f64;
        let key = format!("{}:{}", augment, stage.min(4));
        let ss = model.stages.get(&key);
        Some(MatchupEvidence {
            delta,
            games: games as u64,
            confidence: g / (g + k),
            stage_shift: ss.map(|s| s.shift),
            stage_sigma: ss.map(|s| s.variance.sqrt()),
        })
    }

    pub fn item_name(&self, id: u32) -> String {
        self.item_names.get(&id).cloned().unwrap_or_else(|| format!("#{}", id))
    }

    /// 当前英雄出装：ResG 取 6 件（带胜率影响），Hexdata 取 5 件
    pub fn top_items(&self, hero: u64, n: usize) -> (Vec<(String, ItemStat)>, Vec<(String, ItemStat)>) {
        let Some(ci) = self.items.get(&hero) else {
            return (vec![], vec![]);
        };
        let base = self.champ_by_id.get(&hero).map(|&i| self.champions[i].wr).unwrap_or(0.5);

        let mut resg = ci.resg.clone();
        // 样本不足的低频装备胜率虚高，先按「至少 2000 局」过滤
        resg.retain(|s| s.games >= 2000);
        for s in resg.iter_mut() {
            s.delta = Some(s.wr - base);
        }
        resg.sort_by(|a, b| b.wr.partial_cmp(&a.wr).unwrap_or(std::cmp::Ordering::Equal));
        let resg_out: Vec<_> = resg.into_iter().take(n).map(|s| (self.item_name(s.id), s)).collect();

        let mut hex = ci.hex.clone();
        // Hexdata 的 HexScore 已做过样本收缩，优先按分数排；没有分数再按胜率
        hex.sort_by(|a, b| {
            b.score
                .unwrap_or(0.0)
                .partial_cmp(&a.score.unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(b.wr.partial_cmp(&a.wr).unwrap_or(std::cmp::Ordering::Equal))
        });
        let hex_out: Vec<_> = hex.into_iter().take(n).map(|s| (self.item_name(s.id), s)).collect();
        (resg_out, hex_out)
    }

    /// 成品出装路线排行榜：五件套里按胜率排，取前 n 条（样本不足 50 的跳过）
    pub fn top_orders(&self, hero: u64, n: usize) -> Vec<(Vec<String>, ItemOrder)> {
        let Some(ci) = self.items.get(&hero) else { return vec![] };
        let mut list: Vec<ItemOrder> = ci.orders.iter().filter(|o| o.games >= 50).cloned().collect();
        list.sort_by(|a, b| b.wr.partial_cmp(&a.wr).unwrap_or(std::cmp::Ordering::Equal));
        list.into_iter()
            .take(n)
            .map(|o| {
                let names = o.items.iter().map(|id| self.item_name(*id)).collect();
                (names, o)
            })
            .collect()
    }

    /// 最佳成品出装路线：5 件套里胜率最高的一条（样本不足 50 的跳过）
    pub fn best_order(&self, hero: u64) -> Option<(Vec<String>, ItemOrder)> {
        let ci = self.items.get(&hero)?;
        let mut list: Vec<ItemOrder> = ci.orders.iter().filter(|o| o.games >= 50).cloned().collect();
        list.sort_by(|a, b| b.wr.partial_cmp(&a.wr).unwrap_or(std::cmp::Ordering::Equal));
        let best = list.into_iter().next()?;
        let names = best.items.iter().map(|id| self.item_name(*id)).collect();
        Some((names, best))
    }

    /// 全部成品组合（ResG 第5件「装备组合」），带装备中文名，按选用率降序
    pub fn combos(&self, hero: u64) -> Vec<(Vec<String>, ItemOrder)> {
        let Some(ci) = self.items.get(&hero) else {
            return vec![];
        };
        let mut list: Vec<ItemOrder> = ci.orders.clone();
        list.sort_by(|a, b| b.pr.partial_cmp(&a.pr).unwrap_or(std::cmp::Ordering::Equal));
        list.into_iter()
            .map(|o| {
                let names = o.items.iter().map(|id| self.item_name(*id)).collect::<Vec<_>>();
                (names, o)
            })
            .collect()
    }

    pub fn champion_name(&self, id: u64) -> String {
        self.champ_by_id
            .get(&id)
            .map(|&i| self.champions[i].name.clone())
            .unwrap_or_else(|| format!("#{}", id))
    }

    /// 按英文别名匹配（游戏内实时接口给的是 Ashe / TwistedFate 这种名字）
    pub fn hero_by_alias(&self, alias: &str) -> Option<u64> {
        let want = alias.trim();
        if want.is_empty() {
            return None;
        }
        self.champions
            .iter()
            .find(|c| c.alias.eq_ignore_ascii_case(want))
            .map(|c| c.id)
            .or_else(|| {
                let n = normalize(want);
                self.champions.iter().find(|c| normalize(&c.alias) == n).map(|c| c.id)
            })
            // 国服 Live Client Data 给的是本地化中文名（例如「英勇投弹手」），按中文名再匹配一次
            .or_else(|| self.champions.iter().find(|c| c.name.trim() == want).map(|c| c.id))
            .or_else(|| {
                let n = normalize(want);
                self.champions.iter().find(|c| normalize(&c.name) == n).map(|c| c.id)
            })
    }

    pub fn search_hero(&self, text: &str) -> Option<u64> {
        let n = normalize(text);
        if let Some(id) = self.champ_norm.get(&n) {
            return Some(*id);
        }
        let mut best: Option<(f64, u64)> = None;
        for c in &self.champions {
            let score = similarity(&n, &c.norm_name);
            if score > best.map(|b| b.0).unwrap_or(0.0) {
                best = Some((score, c.id));
            }
        }
        best.filter(|b| b.0 >= 70.0).map(|b| b.1)
    }
}
