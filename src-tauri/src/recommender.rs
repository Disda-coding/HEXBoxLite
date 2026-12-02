//! 推荐引擎：对一次三选一中的候选符文打分排序。
use crate::catalog::Catalog;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct CandidateView {
    pub slot: usize,           // 0..2 屏幕左→右
    pub augment_id: u64,
    pub name: String,
    pub quality: String,
    pub score: f64,
    pub rank: usize,           // 1 = 最推荐
    pub label: String,         // 推荐 / 可用 / 别选 / 低样本 / 未识别
    pub color: String,         // #rrggbb
    pub wr: f64,
    pub games: u64,
    pub hex_score: Option<f64>,
    pub hero_wr: Option<f64>,
    pub hero_games: Option<u64>,
    pub hero_delta: Option<f64>,
    pub matched: bool,
    pub raw_text: String,
    pub match_score: f64,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct ItemView {
    pub source: String,
    pub name: String,
    pub wr: f64,
    pub games: u64,
    pub score: Option<f64>,
    /// 相对本英雄整体胜率的增量（正=提升）
    pub delta: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Recommendation {
    pub hero_id: Option<u64>,
    pub hero_name: String,
    pub stage: u32,
    pub round: u32,
    pub candidates: Vec<CandidateView>,
    /// 当前英雄两平台推荐装备（各取前 3）
    pub items: Vec<ItemView>,
    /// 三张卡在叠加层窗口里的归一化中心位置（0~1），用于精确对齐游戏里的卡
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout: Option<[f64; 3]>,
    pub patch: String,
    pub elapsed_ms: f64,
    pub generated_at: String,
}

pub struct Options {
    pub hero_id: Option<u64>,
    pub stage: u32,
    pub round: u32,
}

/// 全局基础分：优先 hexdata 综合评分；否则由胜率线性映射（0.5→50, 0.6→90）
fn base_score(a: &crate::catalog::Augment) -> f64 {
    if let Some(h) = a.hex_score {
        return h;
    }
    50.0 + (a.wr - 0.5) * 400.0
}

/// 标签与配色：全局样本太少 → 低样本；否则按分数分档
fn grade(score: f64, games: u64) -> (&'static str, &'static str) {
    if games < 819 {
        ("低样本", "#95a5a6")
    } else if score >= 70.0 {
        ("推荐", "#2ecc71")
    } else if score >= 55.0 {
        ("可用", "#f1c40f")
    } else {
        ("别选", "#e74c3c")
    }
}

/// 某英雄名下全部符文的排名（控制台查用，不依赖截图）
pub fn rank_all(catalog: &Catalog, hero_id: u64, limit: usize) -> Vec<CandidateView> {
    let Some(list) = catalog.hero_augments.get(&hero_id) else {
        return vec![];
    };
    let mut out: Vec<CandidateView> = Vec::with_capacity(list.len());
    for st in list {
        let Some(&ai) = catalog.aug_by_id.get(&st.augment_id) else {
            continue;
        };
        let a = &catalog.augments[ai];
        let base = base_score(a);
        let d = st.delta.unwrap_or(st.wr - a.wr);
        let adj = if st.games >= 300 { (d * 500.0).clamp(-15.0, 15.0) } else { 0.0 };
        let score = (base + adj).clamp(0.0, 100.0);
        let (label, color) = grade(score, a.games);
        out.push(CandidateView {
            slot: 0,
            augment_id: a.id,
            name: a.name.clone(),
            quality: a.quality.clone(),
            score,
            rank: 0,
            label: label.to_string(),
            color: color.to_string(),
            wr: a.wr,
            games: a.games,
            hex_score: a.hex_score,
            hero_wr: Some(st.wr),
            hero_games: Some(st.games),
            hero_delta: Some(d),
            matched: true,
            raw_text: String::new(),
            match_score: 100.0,
        });
    }
    out.sort_by(|x, y| y.score.partial_cmp(&x.score).unwrap_or(std::cmp::Ordering::Equal));
    for (i, c) in out.iter_mut().enumerate() {
        c.rank = i + 1;
    }
    out.truncate(limit);
    out
}

pub fn recommend(catalog: &Catalog, slots: Vec<Option<usize>>, opts: &Options) -> Recommendation {
    let mut cands: Vec<CandidateView> = vec![];
    for (slot, m) in slots.iter().enumerate() {
        match m {
            Some(i) => {
                let i = *i;
                let a = &catalog.augments[i];
                let base = base_score(a);
                let mut adj = 0.0;
                let mut hero_wr = None;
                let mut hero_games = None;
                let mut hero_delta = None;
                if let Some(h) = opts.hero_id {
                    if let Some(st) = catalog.hero_stats(h, a.id) {
                        // 优先用 resg 提供的「相对本英雄胜率增量」，否则用与全局胜率做差
                        let d = st.delta.unwrap_or(st.wr - a.wr);
                        // 无论样本多少都展示联动数据，但只有样本够厚才参与打分
                        hero_wr = Some(st.wr);
                        hero_games = Some(st.games);
                        hero_delta = Some(d);
                        if st.games >= 300 {
                            adj = (d * 500.0).clamp(-15.0, 15.0);
                        }
                    }
                }
                let score = (base + adj).clamp(0.0, 100.0);
                let (label, color) = grade(score, a.games);
                cands.push(CandidateView {
                    slot,
                    augment_id: a.id,
                    name: a.name.clone(),
                    quality: a.quality.clone(),
                    score,
                    rank: 0,
                    label: label.to_string(),
                    color: color.to_string(),
                    wr: a.wr,
                    games: a.games,
                    hex_score: a.hex_score,
                    hero_wr,
                    hero_games,
                    hero_delta,
                    matched: true,
                    raw_text: String::new(),
                    match_score: 100.0,
                });
            }
            None => cands.push(CandidateView {
                slot,
                augment_id: 0,
                name: String::new(),
                quality: String::new(),
                score: 0.0,
                rank: 0,
                label: "未识别".to_string(),
                color: "#95a5a6".to_string(),
                wr: 0.0,
                games: 0,
                hex_score: None,
                hero_wr: None,
                hero_games: None,
                hero_delta: None,
                matched: false,
                raw_text: String::new(),
                match_score: 0.0,
            }),
        }
    }
    // 排序：已识别的按分数，未识别排末尾
    let mut order: Vec<usize> = (0..cands.len()).collect();
    order.sort_by(|&x, &y| {
        let a = &cands[x];
        let b = &cands[y];
        b.matched.cmp(&a.matched).then_with(|| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal))
    });
    for (r, &i) in order.iter().enumerate() {
        cands[i].rank = r + 1;
    }
    cands.sort_by_key(|c| c.slot);
    let mut items: Vec<ItemView> = vec![];
    if let Some(h) = opts.hero_id {
        let (resg, hex) = catalog.top_items(h, 6);
        for (name, s) in resg {
            items.push(ItemView { source: "ResG".into(), name, wr: s.wr, games: s.games, score: s.score, delta: s.delta });
        }
        for (name, s) in hex {
            items.push(ItemView { source: "Hexdata".into(), name, wr: s.wr, games: s.games, score: s.score, delta: s.delta });
        }
    }
    Recommendation {
        hero_id: opts.hero_id,
        hero_name: opts.hero_id.map(|h| catalog.champion_name(h)).unwrap_or_default(),
        stage: opts.stage,
        round: opts.round,
        candidates: cands,
        items,
        layout: None,
        patch: catalog.meta.patch.clone(),
        elapsed_ms: 0.0,
        generated_at: String::new(),
    }
}

/// 把 OCR 结果（含原文/匹配分）合并到推荐里
pub fn fill_raw(rec: &mut Recommendation, raws: &[(String, f64)]) {
    for c in rec.candidates.iter_mut() {
        if let Some((t, s)) = raws.get(c.slot) {
            c.raw_text = t.clone();
            c.match_score = *s;
        }
    }
}
