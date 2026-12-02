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
        Ok(c)
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir)?;
        std::fs::write(dir.join("catalog.json"), serde_json::to_string(self)?)?;
        Ok(())
    }

    pub fn finalize(&mut self) {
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
