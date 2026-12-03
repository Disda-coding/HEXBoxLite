//! OCR 文本 → 符文目录 的模糊匹配。
use crate::aliases;
use crate::catalog::{normalize, similarity, Catalog};

pub struct MatchResult {
    pub augment_index: usize,
    pub score: f64,
    pub raw_text: String,
    pub ocr_confidence: f64,
}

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
                score: 88.0,
                raw_text: raw.to_string(),
                ocr_confidence: ocr_conf,
            }),
            _ => None,
        };
    }
    let mut best: Option<(usize, f64)> = None;
    for (i, a) in catalog.augments.iter().enumerate() {
        let mut s = similarity(&q, &a.norm_name);
        if !a.slug.is_empty() {
            let s2 = similarity(&q, &a.norm_slug);
            s = s.max(s2);
        }
        if s > best.map(|b| b.1).unwrap_or(0.0) {
            best = Some((i, s));
        }
    }
    let (idx, score) = best?;
    // 按查询长度分级阈值：越长越宽容（OCR 漏 1 字对长文本影响小）
    let need = match qlen {
        2 => 88.0,
        3 => 80.0,
        _ => cutoff - 4.0,
    };
    // OCR 置信度低时提高要求
    let need = if ocr_conf < 0.6 { need + 6.0 } else { need };
    if score >= need {
        return Some(MatchResult { augment_index: idx, score, raw_text: raw.to_string(), ocr_confidence: ocr_conf });
    }
    // ③ 短名字的单字错字兜底：OCR 常把形近字认错（小蜜峰 → 小蜜蜂、死亡之坏 → 死亡之环），
    //    这种 3~4 字名字错一个字后比例相似度只有 60 多，按阈值永远判 0。
    //    只在「编辑距离 ≤1 且候选唯一」时认；两个名字都只差一个字就仍然拒绝，避免张冠李戴。
    if (3..=4).contains(&qlen) && ocr_conf >= 0.5 {
        let mut hit: Option<usize> = None;
        let mut ambiguous = false;
        for (i, a) in catalog.augments.iter().enumerate() {
            if a.norm_name == q {
                continue; // 完全一致的话上面已经返回了
            }
            if a.norm_name.chars().count().abs_diff(qlen) > 1 {
                continue;
            }
            let d = rapidfuzz::distance::levenshtein::distance(q.chars(), a.norm_name.chars());
            if d > 1 {
                continue;
            }
            match hit {
                None => hit = Some(i),
                Some(p) => {
                    // 同名条目（如「罪恶快感」与「罪恶快感！」）不算歧义
                    if catalog.augments[p].norm_name != a.norm_name {
                        ambiguous = true;
                        break;
                    }
                }
            }
        }
        if let (Some(i), false) = (hit, ambiguous) {
            return Some(MatchResult {
                augment_index: i,
                score: score.max(68.0),
                raw_text: raw.to_string(),
                ocr_confidence: ocr_conf,
            });
        }
    }
    None
}

/// 文本是否"像一个符文名"（过滤明显不是符文的内容）
///
/// 允许单字：OCR 偶尔只认出头一个字，交给 match_augment 做「唯一前缀」判定；
/// 模糊匹配对单字仍然只认完全一致，不会放宽长文本的阈值。
pub fn plausible_text(raw: &str) -> bool {
    let n = normalize(raw);
    let len = n.chars().count();
    (1..=16).contains(&len)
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
    fn one_char_typo_with_two_candidates_is_rejected() {
        let c = cat_with(&["大法师", "大法帅"]);
        assert!(match_augment("大法币", 0.9, &c, 78.0).is_none());
    }

    #[test]
    fn two_char_names_still_strict() {
        let c = cat_with(&["拯救", "夜狩"]);
        assert!(match_augment("夜守", 0.9, &c, 78.0).is_none());
    }

    #[test]
    fn long_garbage_text_is_rejected() {
        let c = cat_with(&["死亡之环", "拯救"]);
        assert!(match_augment("现前", 0.9, &c, 78.0).is_none());
    }
}
