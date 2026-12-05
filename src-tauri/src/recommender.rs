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
    /// `hero_delta` 的含义随 `delta_source` 变，**不是**「hero_wr − 基线」：
    /// - `hexbox-matchup`：精修模型的净贡献（伤害类型加权 + 双重差分 + K 收缩），
    ///   已经把英雄自身强度扣掉，所以胜率高于基线时它仍可能是负的；
    /// - `resg-shrunk`：ResG 的英雄内增量（`dl`）再按 n/(n+K) 收缩；`dl` 缺失时
    ///   退化成 `hero_wr − 该符文全网胜率`，基线就不是英雄基线了。
    pub hero_delta: Option<f64>,
    /// 「本英雄 − 基线」的**未收缩**差值，界面上的 ▲/▼ 用它。
    ///
    /// 为什么不能直接显示 `hero_delta`：后者按样本量收缩（`raw × n/(n+K)`），
    /// 而每张卡的样本量不同，收缩系数就不同。实测德莱文同一轮三张卡：
    /// 急急小子 3771 局 → 0.19、暴击律动 43361 局 → 0.73、属性叠属性 13236 局 → 0.45，
    /// 于是「本英雄 47.1% ▼0.9」反推基线 48.0%、「47.9% ▼2.8」反推 50.7%、
    /// 「52.1% ▲0.2」反推 51.9% —— 同一局里冒出三个基线，而顶栏只有一个 51.7%。
    /// 收缩值只该用于**打分排序**（低样本不该因极端胜率虚高），展示必须用原始差值。
    #[serde(default)]
    pub hero_delta_raw: Option<f64>,
    /// 上面那个差值的显著性 z 值（差值 / 抽样标准误）。|z| < 2 视为与基线无差别，
    /// 界面改显示灰色「≈」而不是红绿箭头。样本量为 0 时没有值。
    #[serde(default)]
    pub hero_delta_z: Option<f64>,
    /// 该英雄的整体胜率（基线），界面用来对照 `hero_wr`
    #[serde(default)]
    pub hero_base: Option<f64>,
    pub matched: bool,
    pub raw_text: String,
    pub match_score: f64,
    /// 打分证据来源：hexbox-matchup / resg-shrunk / base-only
    #[serde(default)]
    pub delta_source: String,
    /// 收缩后的置信度 n/(n+K)，0~1
    #[serde(default)]
    pub confidence: Option<f64>,
    /// 低置信 / 阶段显著性标注
    #[serde(default)]
    pub delta_note: String,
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
    /// 该英雄的整体胜率（基线）。浮窗顶栏显示它，用户才能核对卡上的 ▲/▼ ——
    /// 箭头比的是「本英雄带这个符文 vs 英雄基线」，不是 vs 50%，也不是 vs 全网胜率。
    #[serde(default)]
    pub hero_base: Option<f64>,
    pub stage: u32,
    pub round: u32,
    pub candidates: Vec<CandidateView>,
    /// 当前英雄两平台推荐装备（各取前 3）
    pub items: Vec<ItemView>,
    /// 每张卡在叠加层窗口里的归一化中心位置（0~1），用于精确对齐游戏里的卡。
    /// 海克斯大乱斗第 4 轮起会一次给 4 张，所以长度不固定（3 或 4）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout: Option<Vec<f64>>,
    pub patch: String,
    pub elapsed_ms: f64,
    pub generated_at: String,
}

pub struct Options {
    pub hero_id: Option<u64>,
    pub stage: u32,
    pub round: u32,
}

/// K 收缩样本量：与竞品数据 method.shrinkGames 对齐，小样本向 0 收缩
const SHRINK_K: f64 = 16000.0;
/// 显性的英雄内增量到分数的映射（与旧版 ×500 保持一致，便于横向比较）
const DELTA_TO_SCORE: f64 = 500.0;
const MAX_ADJ: f64 = 15.0;

/// 一次符文评估的全部打分证据
struct Eval {
    adj: f64,
    hero_wr: Option<f64>,
    hero_games: Option<u64>,
    hero_delta: Option<f64>,
    source: &'static str,
    confidence: Option<f64>,
    note: String,
}

/// 统一评分入口：精修模型（双重差分 + K 收缩 + 伤害类型拆分）优先，ResG 降级。
/// 两条路径都做 K 收缩，低样本不会因极端胜率虚高。
fn evaluate(catalog: &Catalog, a: &crate::catalog::Augment, hero: Option<u64>, stage: u32) -> Eval {
    if let Some(h) = hero {
        if let Some(ev) = catalog.matchup_evidence(h, a.id, stage) {
            // 竞品 delta 已经是 n/(n+K) 收缩后的值，不可重复收缩
            let adj = (ev.delta * DELTA_TO_SCORE).clamp(-MAX_ADJ, MAX_ADJ);
            let mut notes: Vec<&str> = Vec::new();
            if ev.confidence < 0.5 {
                notes.push("低置信");
            }
            if let (Some(shift), Some(sigma)) = (ev.stage_shift, ev.stage_sigma) {
                if sigma > 0.0 && shift.abs() > 2.0 * sigma {
                    notes.push(if shift > 0.0 { "阶段强势" } else { "阶段弱势" });
                }
            }
            // 胜率与局数仍展示 ResG 原值，避免丢失用户熟悉的上下文
            let (wr, games) = catalog
                .hero_stats(h, a.id)
                .map(|s| (Some(s.wr), Some(s.games)))
                .unwrap_or((None, None));
            return Eval {
                adj,
                hero_wr: wr,
                hero_games: games,
                hero_delta: Some(ev.delta),
                source: "hexbox-matchup",
                confidence: Some(ev.confidence),
                note: notes.join(" · "),
            };
        }
    }

    if let Some(h) = hero {
        if let Some(st) = catalog.hero_stats(h, a.id) {
            let raw = st.delta.unwrap_or(st.wr - a.wr);
            // ResG 的 delta 未收缩：乘以 n/(n+K) 后再打分
            let n = st.games as f64;
            let conf = n / (n + SHRINK_K);
            let d = raw * conf;
            let mut adj = (d * DELTA_TO_SCORE).clamp(-MAX_ADJ, MAX_ADJ);
            if st.games < 300 {
                adj = 0.0; // 极薄样本仍不参与打分，只展示
            }
            return Eval {
                adj,
                hero_wr: Some(st.wr),
                hero_games: Some(st.games),
                hero_delta: Some(d),
                source: "resg-shrunk",
                confidence: Some(conf),
                note: if st.games < 300 { "低样本".into() } else { String::new() },
            };
        }
    }

    Eval {
        adj: 0.0,
        hero_wr: None,
        hero_games: None,
        hero_delta: None,
        source: "base-only",
        confidence: None,
        note: String::new(),
    }
}

/// 该英雄的整体胜率（基线）。界面上和 `hero_wr` 并排显示，
/// 用户才能自己判断「这个符文把胜率抬高了还是拉低了」。
fn hero_baseline(catalog: &Catalog, hero: Option<u64>) -> Option<f64> {
    let h = hero?;
    catalog.champ_by_id.get(&h).map(|&i| catalog.champions[i].wr)
}

/// 「本英雄 − 基线」的未收缩差值：两个数缺一就没有。
///
/// 界面上这三个数（顶栏基线、卡片「本英雄 xx.x%」、箭头）必须自洽，否则用户一减
/// 就会发现箭头对不上。收缩后的 `hero_delta` 不满足这个要求，见 `hero_delta_raw`。
fn raw_delta(hero_wr: Option<f64>, base: Option<f64>) -> Option<f64> {
    match (hero_wr, base) {
        (Some(w), Some(b)) => Some(w - b),
        _ => None,
    }
}

/// 「本英雄 − 基线」的显著性 z 值 = 差值 / 抽样标准误。
///
/// 标准误按该符文在本英雄下的样本算：`SE = √(p(1−p)/n)`。|z| < 2 时这个差值和
/// 「没有差别」在统计上区分不开 —— 实测德莱文「属性叠属性！」+0.44% / 13,236 局
/// 只有 z = +1.0，而「急急小子」−4.59% / 3,771 局是 z = −5.6。
/// 界面在 |z| < 2 时不该用红绿箭头暗示方向，改显示灰色「≈」。
fn delta_z(hero_wr: Option<f64>, base: Option<f64>, games: Option<u64>) -> Option<f64> {
    let (w, b, n) = (hero_wr?, base?, games?);
    if n == 0 {
        return None;
    }
    let se = (w * (1.0 - w) / n as f64).sqrt();
    if se <= 0.0 {
        return None;
    }
    Some((w - b) / se)
}

/// 全局基础分：优先 hexdata 综合评分；否则由胜率线性映射（0.5→50, 0.6→90）
///
/// 只来自官方名单、社区站没统计的条目给中性 50 分：认得出名字，但不假装有结论。
fn base_score(a: &crate::catalog::Augment) -> f64 {
    if a.official_only {
        return 50.0;
    }
    if let Some(h) = a.hex_score {
        return h;
    }
    50.0 + (a.wr - 0.5) * 400.0
}

/// 标签与配色：无统计数据 → 无数据；全局样本太少 → 低样本；否则按分数分档
fn grade(score: f64, games: u64) -> (&'static str, &'static str) {
    if games == 0 {
        ("无数据", "#95a5a6")
    } else if games < 819 {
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
        // 控制台查询不带当前轮次，stage=0 不触发阶段标注
        let ev = evaluate(catalog, a, Some(hero_id), 0);
        let score = (base + ev.adj).clamp(0.0, 100.0);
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
            hero_wr: ev.hero_wr,
            hero_games: ev.hero_games,
            hero_delta: ev.hero_delta,
            hero_delta_raw: raw_delta(ev.hero_wr, hero_baseline(catalog, Some(hero_id))),
            hero_delta_z: delta_z(ev.hero_wr, hero_baseline(catalog, Some(hero_id)), ev.hero_games),
            hero_base: hero_baseline(catalog, Some(hero_id)),
            matched: true,
            raw_text: String::new(),
            match_score: 100.0,
            delta_source: ev.source.into(),
            confidence: ev.confidence,
            delta_note: ev.note,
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
                let ev = evaluate(catalog, a, opts.hero_id, opts.stage);
                let score = (base + ev.adj).clamp(0.0, 100.0);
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
                    hero_wr: ev.hero_wr,
                    hero_games: ev.hero_games,
                    hero_delta: ev.hero_delta,
                    hero_delta_raw: raw_delta(ev.hero_wr, hero_baseline(catalog, opts.hero_id)),
                    hero_delta_z: delta_z(ev.hero_wr, hero_baseline(catalog, opts.hero_id), ev.hero_games),
                    hero_base: hero_baseline(catalog, opts.hero_id),
                    matched: true,
                    raw_text: String::new(),
                    match_score: 100.0,
                    delta_source: ev.source.into(),
                    confidence: ev.confidence,
                    delta_note: ev.note,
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
                hero_delta_raw: None,
                hero_delta_z: None,
                hero_base: hero_baseline(catalog, opts.hero_id),
                matched: false,
                raw_text: String::new(),
                match_score: 0.0,
                delta_source: "base-only".into(),
                confidence: None,
                delta_note: String::new(),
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
        hero_base: hero_baseline(catalog, opts.hero_id),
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

#[cfg(test)]
mod tests {
    use super::{delta_z, raw_delta};

    /// 显著性门槛 |z| < 2：用德莱文的真实样本钉住。
    /// 「属性叠属性！」+0.44% / 13,236 局 → z ≈ +1.0，必须标灰（不给方向）；
    /// 「急急小子」−4.59% / 3,771 局 → z ≈ −5.6，必须给方向。
    #[test]
    fn z_matches_real_draven_samples() {
        let base = 0.5166;
        let bee = delta_z(Some(0.5210), Some(base), Some(13_236)).unwrap();
        let rush = delta_z(Some(0.4707), Some(base), Some(3_771)).unwrap();
        assert!((bee - 1.01).abs() < 0.05, "bee z = {}", bee);
        assert!((rush + 5.65).abs() < 0.3, "rush z = {}", rush);
        assert!(bee.abs() < 2.0, "不显著，应标灰");
        assert!(rush.abs() >= 2.0, "显著，应给方向");
    }

    #[test]
    fn z_is_none_without_samples_or_sides() {
        assert!(delta_z(Some(0.52), Some(0.51), Some(0)).is_none());
        assert!(delta_z(None, Some(0.51), Some(100)).is_none());
        assert!(delta_z(Some(0.52), None, Some(100)).is_none());
        assert!(delta_z(Some(0.52), Some(0.51), None).is_none());
    }

    /// 胜率恰好 0 或 1 时标准误为 0，不能除出 inf / NaN 污染界面。
    #[test]
    fn z_guards_zero_standard_error() {
        assert!(delta_z(Some(1.0), Some(0.5), Some(100)).is_none());
        assert!(delta_z(Some(0.0), Some(0.5), Some(100)).is_none());
    }

    #[test]
    fn raw_delta_is_none_when_either_side_missing() {
        // 0.52 − 0.51 在 f64 里是 0.010000000000000009，不能用 assert_eq 比精确值
        let d = raw_delta(Some(0.52), Some(0.51)).unwrap();
        assert!((d - 0.01).abs() < 1e-12, "d = {}", d);
        assert_eq!(raw_delta(None, Some(0.51)), None);
        assert_eq!(raw_delta(Some(0.52), None), None);
    }
}
