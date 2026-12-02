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
    let mut best: Option<(usize, f64)> = None;
    for (i, a) in catalog.augments.iter().enumerate() {
        let mut s = similarity(&q, &a.norm_name);
        if !a.slug.is_empty() {
            let s2 = similarity(&q, &a.norm_slug);
            s = s.max(s2);
        }
        // 短文本在目录中容易撞车：1 字只认完全一致；2 字要求接近一致
        if qlen == 1 {
            s = if q == a.norm_name { 100.0 } else { 0.0 };
        }
        if s > best.map(|b| b.1).unwrap_or(0.0) {
            best = Some((i, s));
        }
    }
    let (idx, score) = best?;
    // 按查询长度分级阈值：越长越宽容（OCR 漏 1 字对长文本影响小）
    let need = match qlen {
        1 => 100.0,
        2 => 88.0,
        3 => 80.0,
        _ => cutoff - 4.0,
    };
    // OCR 置信度低时提高要求
    let need = if ocr_conf < 0.6 { need + 6.0 } else { need };
    if score >= need {
        Some(MatchResult { augment_index: idx, score, raw_text: raw.to_string(), ocr_confidence: ocr_conf })
    } else {
        None
    }
}

/// 文本是否"像一个符文名"（过滤明显不是符文的内容）
pub fn plausible_text(raw: &str) -> bool {
    let n = normalize(raw);
    let len = n.chars().count();
    (2..=16).contains(&len)
}
