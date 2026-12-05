//! OCR 文本 → 符文目录 的模糊匹配。
use crate::aliases;
use crate::catalog::{normalize, similarity, Catalog};

pub struct MatchResult {
    pub augment_index: usize,
    pub score: f64,
    pub raw_text: String,
    pub ocr_confidence: f64,
}

/// 第一名与第二名分差小于这个值，视为「没分辨出来」而不是「认出来了」
const NEAR_TIE_GAP: f64 = 6.0;
/// 近似重名时给的分：低于确认门槛（0.62），只会作为「疑似」出现在面板里
const NEAR_TIE_SCORE: f64 = 60.0;

/// 在目录中查找最相似的符文；低于阈值返回 None
///
/// 顺序：① HexBox 别名表精确命中（白名单，救 OCR 常见误识）→ ② 模糊匹配
pub fn match_augment(raw: &str, ocr_conf: f64, catalog: &Catalog, cutoff: f64) -> Option<MatchResult> {
    let q = normalize(raw);
    if q.is_empty() {
        return None;
    }
    // ① 别名表：变体 → 规范名 → 目录下标
    if let Some(canon) = aliases::lookup_canonical(raw) {
        if let Some(&idx) = catalog.name_index.get(&normalize(canon)) {
            return Some(MatchResult {
                augment_index: idx,
                score: 100.0,
                raw_text: raw.to_string(),
                ocr_confidence: ocr_conf,
            });
        }
    }
    let qlen = q.chars().count();
    // 单字：目录里没有单字符文，只有「唯一前缀」才可信。
    // 实测 OCR 会把「拯救」这类两字标题只认出头一个字（日志里就是「拯」），
    // 旧逻辑对单字只认完全一致，于是整张卡直接判 0 分。
    if qlen == 1 {
        let mut hit: Option<usize> = None;
        let mut ambiguous = false;
        for (i, a) in catalog.augments.iter().enumerate() {
            if a.norm_name == q {
                return Some(MatchResult {
                    augment_index: i,
                    score: 100.0,
                    raw_text: raw.to_string(),
                    ocr_confidence: ocr_conf,
                });
            }
            if a.norm_name.starts_with(q.as_str()) {
                if hit.is_some() {
                    ambiguous = true;
                    break;
                }
                hit = Some(i);
            }
        }
        return match (hit, ambiguous) {
            (Some(i), false) => Some(MatchResult {
                augment_index: i,
                // 只认出头一个字只是「猜」：88 分会被算成 0.9 的高置信，
                // 而实机里「易」「大」这种残字常常来自完全不相干的名字。压到确认门槛附近，
                // 让它在面板里以「疑似」出现，而不是冒充认出来的结果。
                score: 66.0,
                raw_text: raw.to_string(),
                ocr_confidence: ocr_conf,
            }),
            _ => None,
        };
    }
    let mut best: Option<(usize, f64)> = None;
    let mut second: f64 = 0.0;
    for (i, a) in catalog.augments.iter().enumerate() {
        // 只来自官方名单、没有统计数据的条目单独走严格兜底，不参与普通模糊打分：
        // 否则候选池从 239 涨到 ~380，会把本来正确的答案抢走。
        if a.official_only {
            continue;
        }
        let mut s = similarity(&q, &a.norm_name);
        if !a.slug.is_empty() {
            let s2 = similarity(&q, &a.norm_slug);
            s = s.max(s2);
        }
        let top = best.map(|b| b.1).unwrap_or(0.0);
        if s > top {
            second = top;
            best = Some((i, s));
        } else if s > second {
            second = s;
        }
    }
    // 目录里全是无统计数据条目时会没有 best，别在这里短路掉官方名单兜底
    let Some((idx, score)) = best else {
        return match_official_only(&q, raw, ocr_conf, catalog);
    };
    // 按查询长度分级阈值：越长越宽容（OCR 漏 1 字对长文本影响小）
    let need = match qlen {
        2 => 88.0,
        3 => 80.0,
        _ => cutoff - 4.0,
    };
    // OCR 置信度低时提高要求
    let need = if ocr_conf < 0.6 { need + 6.0 } else { need };
    if score >= need {
        // 近似重名保护：目录里有一批「只差一个字」的孪生条目
        // （更万用的瞄准镜 / 最万用的瞄准镜、珠光护手 / 珠光手镯、多重射击 / 三重射击）。
        // OCR 漏认或认错那个关键字时会在两者之间跳，第二名咬得很近就说明这一帧根本没分辨出来，
        // 与其按 90 分猜一个，不如压到确认门槛以下（0.60 < 0.62）当「疑似」。
        let exact = catalog.augments[idx].norm_name == q;
        if !exact && score - second < NEAR_TIE_GAP {
            return Some(MatchResult {
                augment_index: idx,
                score: score.min(NEAR_TIE_SCORE),
                raw_text: raw.to_string(),
                ocr_confidence: ocr_conf,
            });
        }
        return Some(MatchResult { augment_index: idx, score, raw_text: raw.to_string(), ocr_confidence: ocr_conf });
    }
    // ③ 全目录最近邻兜底：OCR 常把形近字成串认错。实机「罪恶快感」被读成
    //    「菲悉快感 / 非悉快感 / 罪悉快感」，错 2 个字时比例相似度只有 50，
    //    按阈值永远判 0。这里允许：
    //      · 编辑距离 1（增删改，长度可差 1）
    //      · 等长替换 2 个字（纯汉明距离 2）
    //    条件是**唯一最近邻**：第二名必须是不同名字且距离严格更大；
    //    两个候选距离相同就仍然拒绝，避免张冠李戴。
    if (3..=8).contains(&qlen) && ocr_conf >= 0.5 {
        let mut best: Option<(usize, usize)> = None; // (下标, 距离)
        let mut second_dist = usize::MAX;
        for (i, a) in catalog.augments.iter().enumerate() {
            if a.norm_name == q {
                continue; // 完全一致的话上面已经返回了
            }
            let nlen = a.norm_name.chars().count();
            if nlen.abs_diff(qlen) > 1 {
                continue;
            }
            let d = rapidfuzz::distance::levenshtein::distance(q.chars(), a.norm_name.chars());
            // 距离 ≤2 都先进候选，但“删字凑出来的 2”必须有一端锚定：
            // 实机「巨人杀手」被 OCR 读成「巨人条」——3 字对 4 字、距离 2（漏了
            // 「杀手」两字），旧规则只收等长替换，恰好把它卡在门外。要求 q 与候选
            // 共享 ≥2 字的连续前缀或后缀，才允许这种不等长的距离 2，
            // 避免任意两个不相干的两三字名靠“删字”硬凑成最近邻。
            let anchored = if d <= 1 {
                true
            } else if nlen == qlen {
                true // 等长纯替换
            } else {
                let qq: Vec<char> = q.chars().collect();
                let nn: Vec<char> = a.norm_name.chars().collect();
                let anchor = qlen.min(nlen).saturating_sub(1).max(1); // 至少 2 字（短名则 1）
                let prefix = (0..anchor).all(|k| qq[k] == nn[k]);
                let suffix = (0..anchor).all(|k| qq[qlen - 1 - k] == nn[nlen - 1 - k]);
                prefix || suffix
            };
            if d > 2 || !anchored {
                continue;
            }
            match best {
                None => best = Some((i, d)),
                Some((p, pd)) => {
                    if catalog.augments[p].norm_name == a.norm_name {
                        continue; // 同名条目（如「罪恶快感」与「罪恶快感！」）不算歧义
                    }
                    if d < pd {
                        second_dist = pd;
                        best = Some((i, d));
                    } else if d < second_dist {
                        second_dist = d;
                    } else if d == pd {
                        // 两个不同名字同样近：判不出，后面会拒绝
                        second_dist = d;
                    }
                }
            }
        }
        if let Some((i, d)) = best {
            if second_dist > d {
                // 66/68 都高于确认门槛 62，但低于单帧 92，仍要多帧确认
                let sc = if d <= 1 { 68.0 } else { 66.0 };
                return Some(MatchResult {
                    augment_index: i,
                    score: sc,
                    raw_text: raw.to_string(),
                    ocr_confidence: ocr_conf,
                });
            }
        }
    }
    // ④ 官方名单里「社区站没收录、因而没有统计」的条目：只认精确与字面近似。
    //    这些名字（地狱三头犬、空投熊、量子计算…）原本根本不在候选池里，抽到必然判 0。
    match_official_only(&q, raw, ocr_conf, catalog)
}

/// 官方 ARAM 名单条目的兜底匹配：精确命中，或「编辑距离 ≤1 且候选唯一」。
/// 刻意不做比例相似度——池子变大后靠模糊分会张冠李戴。
fn match_official_only(q: &str, raw: &str, ocr_conf: f64, catalog: &Catalog) -> Option<MatchResult> {
    let qlen = q.chars().count();
    // 先做与长度无关的精确命中：官方池里有「慢炖」「圣火」这种两字名，
    // 它们不进普通模糊池，如果这里再按长度卡掉就永远认不出来。
    for (i, a) in catalog.augments.iter().enumerate() {
        if a.official_only && a.norm_name == q {
            return Some(MatchResult {
                augment_index: i,
                score: 100.0,
                raw_text: raw.to_string(),
                ocr_confidence: ocr_conf,
            });
        }
    }
    if qlen < 3 || ocr_conf < 0.6 {
        return None;
    }
    let mut hit: Option<usize> = None;
    let mut ambiguous = false;
    for (i, a) in catalog.augments.iter().enumerate() {
        if !a.official_only {
            continue;
        }
        if a.norm_name.chars().count().abs_diff(qlen) > 1 {
            continue;
        }
        if rapidfuzz::distance::levenshtein::distance(q.chars(), a.norm_name.chars()) > 1 {
            continue;
        }
        match hit {
            None => hit = Some(i),
            Some(p) => {
                if catalog.augments[p].norm_name != a.norm_name {
                    ambiguous = true;
                    break;
                }
            }
        }
    }
    match (hit, ambiguous) {
        (Some(i), false) => Some(MatchResult {
            augment_index: i,
            score: 84.0,
            raw_text: raw.to_string(),
            ocr_confidence: ocr_conf,
        }),
        _ => None,
    }
}

/// 文本是否"像一个符文名"（过滤明显不是符文的内容）
///
/// 允许单字：OCR 偶尔只认出头一个字，交给 match_augment 做「唯一前缀」判定；
/// 模糊匹配对单字仍然只认完全一致，不会放宽长文本的阈值。
/// 候选 OCR 文本是否可能是一个符文名。
///
/// 只查长度不够：裁框偶尔落在卡片描述行 / 客户端任务栏，读出来的句子长度
/// 恰好合法（如「任务：需求：参与击杀1次。」13 字），会挤进匹配池把槽位占掉。
/// 目录 278 条里没有任何一条含下面的词，所以可以直接排除。
pub fn plausible_text(raw: &str) -> bool {
    let n = normalize(raw);
    let len = n.chars().count();
    if !(1..=16).contains(&len) {
        return false;
    }
    const SENTENCE_MARKERS: &[&str] = &[
        "任务", "需求", "参与击杀", "击杀", "评价等级", "获得提摩", "获得",
        "持续时间", "已完成", "进度", "奖励", "挑战", "玩家", "队伍", "回合",
        "造成伤害", "生命值", "最大生命", "符文", "装备", "金币", "等级时",
    ];
    if SENTENCE_MARKERS.iter().any(|m| n.contains(m)) {
        return false;
    }
    // 一句话通常带多个标点/数字，符文名最多一个（如「虚空之杖·强化」）
    let punct = n.chars().filter(|c| matches!(c, '。' | '，' | '：' | '、' | '；' | '！' | '？')).count();
    if punct >= 2 {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{Augment, Catalog};

    fn cat_with(names: &[&str]) -> Catalog {
        let mut c = Catalog::default();
        for (i, n) in names.iter().enumerate() {
            c.augments.push(Augment {
                name: n.to_string(),
                norm_name: normalize(n),
                ..Default::default()
            });
            c.name_index.insert(normalize(n), i);
        }
        c
    }

    #[test]
    fn single_char_unique_prefix_matches() {
        let c = cat_with(&["拯救", "夜狩", "无尽大杀四方"]);
        let m = match_augment("拯", 0.95, &c, 78.0).expect("「拯」应补全为「拯救」");
        assert_eq!(c.augments[m.augment_index].name, "拯救");
    }

    #[test]
    fn single_char_ambiguous_prefix_is_rejected() {
        let c = cat_with(&["拯救", "拯救者"]);
        assert!(match_augment("拯", 0.95, &c, 78.0).is_none());
    }

    #[test]
    fn single_char_without_prefix_is_rejected() {
        let c = cat_with(&["拯救", "夜狩"]);
        assert!(match_augment("龙", 0.95, &c, 78.0).is_none());
    }

    #[test]
    fn exact_two_char_still_matches() {
        let c = cat_with(&["拯救", "夜狩"]);
        let m = match_augment("拯救", 0.95, &c, 78.0).expect("完整名字应命中");
        assert_eq!(c.augments[m.augment_index].name, "拯救");
    }

    #[test]
    fn one_char_typo_on_three_char_name_matches() {
        // 日志实测：「小蜜峰！」是「小蜜蜂！！！」的 OCR 误识（峰/蜂）
        let c = cat_with(&["小蜜蜂！！！", "罪恶快感！", "死亡之环"]);
        let m = match_augment("小蜜峰", 0.92, &c, 78.0).expect("错一个字应兜底命中");
        assert_eq!(c.augments[m.augment_index].name, "小蜜蜂！！！");
    }

    #[test]
    fn one_char_typo_on_four_char_name_matches() {
        let c = cat_with(&["死亡之环", "拯救", "夜狩"]);
        let m = match_augment("死亡之坏", 0.9, &c, 78.0).expect("死亡之坏 应命中 死亡之环");
        assert_eq!(c.augments[m.augment_index].name, "死亡之环");
    }

    #[test]
    fn two_char_typos_unique_nearest_neighbor_matches() {
        // 实机：OCR 把「罪恶快感」读成「菲悉快感」（错 2 个字），
        // 比例相似度只有 50，旧阈值直接判 0，整张卡一直不推荐。
        let c = cat_with(&["罪恶快感", "双发快射", "死亡之环"]);
        let m = match_augment("菲悉快感", 0.88, &c, 78.0).expect("唯一最近邻应兜底命中");
        assert_eq!(c.augments[m.augment_index].name, "罪恶快感");
        assert!((62.0..92.0).contains(&m.score), "应低于单帧门槛，仍要多帧确认");
    }

    #[test]
    fn ocr_truncated_tail_matches_by_anchor() {
        // 实机第二轮：OCR 把「巨人杀手」读成「巨人条」（漏尾字，3 字对 4 字、编辑距离 2）。
        // 旧兜底只收距离 1 或等长替换，恰好卡在门外。共享 2 字前缀即可安全兜底。
        let c = cat_with(&["巨人杀手", "歌利亚巨人", "死亡之环"]);
        let m = match_augment("巨人条", 0.88, &c, 78.0).expect("前缀锚定的唯一最近邻应兜底命中");
        assert_eq!(c.augments[m.augment_index].name, "巨人杀手");
        assert!(m.score < 92.0, "兜底分应低于单帧门槛，仍要多帧确认");
    }

    #[test]
    fn one_char_typo_with_two_candidates_is_rejected() {
        let c = cat_with(&["大法师", "大法帅"]);
        assert!(match_augment("大法币", 0.9, &c, 78.0).is_none());
    }

    #[test]
    fn sentence_from_task_bar_rejected() {
        // 回归：裁框落到任务栏时读出的句子长度合法（13 字），旧版会放行去匹配
        assert!(!plausible_text("任务：需求：参与击杀1次。"));
        assert!(!plausible_text("，获得提勇本色。在你法到与评价等级时，自。"));
        assert!(!plausible_text("玩家造成伤害，获得金币。"));
        // 真名照常放行，含一个标点/一个数字都可以
        assert!(plausible_text("沃格勒特的巫师帽"));
        assert!(plausible_text("更万用的瞄准镜"));
        assert!(plausible_text("虚空之杖·强化"));
    }

    #[test]
    fn two_char_names_still_strict() {
        let c = cat_with(&["拯救", "夜狩"]);
        assert!(match_augment("夜守", 0.9, &c, 78.0).is_none());
    }

    /// 目录里真实存在的孪生条目：只差一个字，OCR 漏掉关键字时两边分数咬得很近
    #[test]
    fn near_duplicate_pair_is_not_guessed() {
        let c = cat_with(&["更万用的瞄准镜", "最万用的瞄准镜", "万用瞄准镜"]);
        // OCR 只认出后半截（首字丢了），两个候选分数几乎一样 → 不许按 90 分硬猜
        let m = match_augment("万用的瞄准镜", 0.99, &c, 78.0).expect("应给出疑似候选");
        assert!(m.score <= NEAR_TIE_SCORE, "近似重名必须压到确认门槛以下，实际 {}", m.score);
    }

    /// 但完整名字必须照常 100 分命中，别被近似重名保护误伤
    #[test]
    fn exact_name_still_wins_in_duplicate_pair() {
        let c = cat_with(&["更万用的瞄准镜", "最万用的瞄准镜"]);
        let m = match_augment("更万用的瞄准镜", 0.95, &c, 78.0).expect("完整名字应命中");
        assert_eq!(c.augments[m.augment_index].name, "更万用的瞄准镜");
        assert!((m.score - 100.0).abs() < 1e-9);
    }

    #[test]
    fn long_garbage_text_is_rejected() {
        let c = cat_with(&["死亡之环", "拯救"]);
        assert!(match_augment("现前", 0.9, &c, 78.0).is_none());
    }

    /// 目录 + 官方名单（无统计）两种条目混在一起
    fn cat_with_official(owned: &[&str], official: &[&str]) -> Catalog {
        let mut c = cat_with(owned);
        for n in official {
            let i = c.augments.len();
            c.augments.push(Augment {
                id: 900_000 + i as u64,
                name: n.to_string(),
                norm_name: normalize(n),
                official_only: true,
                ..Default::default()
            });
            c.name_index.insert(normalize(n), i);
        }
        c
    }

    #[test]
    fn official_only_exact_match() {
        // 「地狱三头犬」只在官方池里，社区站没有统计数据
        let c = cat_with_official(&["珠光护手"], &["地狱三头犬", "量子计算"]);
        let m = match_augment("地狱三头犬", 0.95, &c, 78.0).expect("官方条目应精确命中");
        assert_eq!(c.augments[m.augment_index].name, "地狱三头犬");
        assert!(c.augments[m.augment_index].official_only);
    }

    #[test]
    fn official_only_one_char_typo_matches() {
        let c = cat_with_official(&["珠光护手"], &["地狱三头犬", "量子计算"]);
        let m = match_augment("地狱三头大", 0.9, &c, 78.0).expect("官方条目错一个字应命中");
        assert_eq!(c.augments[m.augment_index].name, "地狱三头犬");
    }

    #[test]
    fn official_only_does_not_steal_fuzzy_match() {
        // 「量子算术」与官方「量子计算」只差 2 个字：不做模糊兜底，应判 0
        let c = cat_with_official(&["珠光护手"], &["量子计算"]);
        assert!(match_augment("量子算术", 0.95, &c, 78.0).is_none());
    }

    #[test]
    fn official_only_two_char_exact_match() {
        // 官方池里的两字名（慢炖/圣火）不进普通模糊池，必须靠精确命中救回
        let c = cat_with_official(&["珠光护手"], &["慢炖", "坚韧"]);
        let m = match_augment("慢炖", 0.95, &c, 78.0).expect("两字官方条目应精确命中");
        assert_eq!(c.augments[m.augment_index].name, "慢炖");
    }

    #[test]
    fn official_only_ambiguous_rejected() {
        let c = cat_with_official(&[], &["升级弯刀", "升级弯刃"]);
        assert!(match_augment("升级弯叉", 0.9, &c, 78.0).is_none());
    }
}
