//! CTC 目录打分：把 OCR 模型逐帧输出的字符概率，直接对整个符文目录算似然，
//! 取代「逐字解码 → 字符串模糊匹配」。
//!
//! 为什么：PP-OCR 这类识别模型每一步输出的是「全字符表上的概率分布」，逐字贪心
//! 解码先强行把每一步定成一个字，遇到半截字 / 模糊字 / 动效遮挡就会定错，后面的
//! 模糊匹配再去找「最像的」，置信度已经被压低。CTC 前向算法不要求先确定每个字，
//! 而是问「这帧概率更像目录里的哪个名字」——竞品 HexBox 的 OCR 边车就是这么做的
//! （其自测：2461 张截图 / 6981 张卡，99.6% 读对、0 错；逐字 + 模糊匹配只有 94.0%）。
//!
//! 算法：对每个候选名字 `l`，在扩展序列 `l' = [blank, l0, blank, l1, …]`（长度 2L+1）
//! 上做标准 CTC 前向 DP：
//!   alpha[t][s] = log P(l'[0..=s] 在前 t 帧内被读出的概率)
//! 终值 = logsumexp(alpha[T-1][2L-1], alpha[T-1][2L])（最后一个可以是最后一个字或 blank）
//! 所有候选共享同一份 (T, C) 的 log 概率矩阵，一次 DP 一个候选，T≈30、L≈6 时约 400 次运算。

/// 单张裁剪图的 CTC 匹配结果
#[derive(Debug, Clone)]
pub struct CtcMatch {
    pub augment_index: usize,
    /// 最高分候选的 log 似然（越大越好，≤0）
    pub best_ll: f32,
    /// 第一名与第二名的分差（log 域，越大越确定）
    pub margin: f32,
    /// 第一名读出的名字（调试用）
    pub label: String,
    /// 转成 0~100 的匹配分：与旧 matcher 的 score 同一尺度
    pub score: f64,
}

/// 0~100 匹配分，由 **margin（第一名与第二名的似然差）** 主导。
///
/// 为什么不用绝对似然：CTC 的似然是整条路径上 T 步概率的乘积，T≈30~40 步，
/// 即使每步 0.99，绝对值也只有 e^-1 量级，而且随卡名字数变化剧烈 ——
/// 实测同一帧三张卡，逐字置信度都是 0.97~1.00，绝对似然却横跨 32~85 分。
/// 真正说明「认出来了」的是**区分度**：最佳候选把第二名甩开多远。
/// 实测清晰帧的 margin 普遍在 20 以上（相差约 5 亿倍），模糊帧只有 0.5~2。
///
///   margin=20 → 100；margin=5 → 98；margin=2 → 81；margin=1 → 56；margin=0 → 0
fn score_from(margin: f32) -> f64 {
    if margin <= 0.0 {
        return 0.0;
    }
    (100.0 * (1.0 - (-margin as f64 / 1.2).exp())).clamp(0.0, 100.0)
}

/// 目录里每个名字的扩展序列（已按字典编码为类别号，blank 用 `BLANK` 标记）。
/// 构建一次，之后每帧只做 DP。
#[derive(Debug, Clone)]
pub struct CatalogEncoder {
    pub entries: Vec<Entry>,
}

pub const BLANK: u32 = u32::MAX;

#[derive(Debug, Clone)]
pub struct Entry {
    pub augment_index: usize,
    pub name: String,
    /// 编码后的扩展序列（含 blank）
    pub ext: Vec<u32>,
    pub official_only: bool,
}

impl CatalogEncoder {
    /// 用 OCR 字典（`keys`，类别 0 为 blank）和符文目录构建索引。
    /// 名字里字典没有的字符（生僻字、emoji）直接跳过该候选，不会误匹配。
    pub fn build(keys: &[String], catalog: &crate::catalog::Catalog) -> Self {
        let mut char_index = std::collections::HashMap::with_capacity(keys.len());
        for (i, k) in keys.iter().enumerate() {
            // PP-OCR 字典每行一个 token；多字符 token（如英文单词）无法按字符编码，跳过
            let mut chars = k.chars();
            let (Some(c0), None) = (chars.next(), chars.next()) else { continue };
            char_index.entry(c0).or_insert(i + 1); // 类别 0 是 blank，字典第 i 行是类别 i+1
        }
        let mut entries: Vec<Entry> = Vec::new();
        for (i, a) in catalog.augments.iter().enumerate() {
            let norm = crate::catalog::normalize(&a.name);
            if norm.is_empty() {
                continue;
            }
            let mut codes = Vec::with_capacity(norm.chars().count());
            let mut ok = true;
            for ch in norm.chars() {
                match char_index.get(&ch) {
                    Some(&c) => codes.push(c as u32),
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            if !ok || codes.is_empty() {
                continue;
            }
            // 同名不同条目（「罪恶快感」与「罪恶快感！」归一化后相同）只保留第一条
            if entries.iter().any(|e| e.name.as_str() == norm) {
                continue;
            }
            let mut ext = Vec::with_capacity(codes.len() * 2 + 1);
            ext.push(BLANK);
            for &c in &codes {
                ext.push(c);
                ext.push(BLANK);
            }
            entries.push(Entry { augment_index: i, name: norm, ext, official_only: a.official_only });
        }
        Self { entries }
    }

    /// 对一帧的 (T, C) log 概率矩阵，给每个目录条目算 CTC 似然，取最高分。
    ///
    /// `logp` 形状 (T, C)，类别 0 为 blank，类别 i+1 对应字典第 i 行。
    /// 返回 None 表示没有候选的似然高于 `min_ll`。
    pub fn score(&self, logp: &[f32], classes: usize, min_ll: f32) -> Option<CtcMatch> {
        let t_len = logp.len() / classes.max(1);
        if t_len == 0 || classes == 0 || self.entries.is_empty() {
            return None;
        }
        let mut best: Option<(usize, f32)> = None; // (entry idx, ll)
        let mut second_ll = f32::NEG_INFINITY;
        for (ei, e) in self.entries.iter().enumerate() {
            let ll = ctc_ll(logp, t_len, classes, &e.ext);
            match best {
                None => best = Some((ei, ll)),
                Some((_, b)) => {
                    if ll > b {
                        second_ll = second_ll.max(b);
                        best = Some((ei, ll));
                    } else if ll > second_ll {
                        second_ll = ll;
                    }
                }
            }
        }
        let (bi, bl) = best?;
        if bl < min_ll {
            return None;
        }
        let margin = bl - second_ll.max(bl - 20.0);
        Some(CtcMatch {
            augment_index: self.entries[bi].augment_index,
            best_ll: bl,
            label: self.entries[bi].name.clone(),
            margin,
            score: score_from(margin),
        })
    }
}

/// 标准 CTC 前向算法（log 域），返回该候选的 log 似然。
fn ctc_ll(logp: &[f32], t_len: usize, classes: usize, ext: &[u32]) -> f32 {
    let s = ext.len();
    let neg_inf = f32::NEG_INFINITY;
    let lp = |t: usize, c: u32| -> f32 {
        if c == BLANK {
            logp[t * classes]
        } else {
            let c = c as usize;
            if c < classes { logp[t * classes + c] } else { neg_inf }
        }
    };
    let mut prev = vec![neg_inf; s];
    let mut cur = vec![neg_inf; s];
    // 初始：只有 blank 或第一个字能在 t=0 发射
    prev[0] = lp(0, ext[0]);
    if s > 1 {
        prev[1] = lp(0, ext[1]);
    }
    for t in 1..t_len {
        cur.iter_mut().for_each(|v| *v = neg_inf);
        for (si, &c) in ext.iter().enumerate() {
            let emis = lp(t, c);
            let a = prev[si];
            let b = if si >= 1 { prev[si - 1] } else { neg_inf };
            // 跳两格只在「不是同一个字」时允许（CTC 规则：连续两个相同字之间必须有 blank）
            let cc = if si >= 2 && c != BLANK && ext[si - 2] != c { prev[si - 2] } else { neg_inf };
            cur[si] = logsumexp3(a, b, cc) + emis;
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    // 终值：最后一个状态（blank）或倒数第二个（最后一个字）
    prev[s - 1].max(if s >= 2 { prev[s - 2] } else { neg_inf })
}

#[inline]
fn logsumexp3(a: f32, b: f32, c: f32) -> f32 {
    let m = a.max(b).max(c);
    if m == f32::NEG_INFINITY {
        return m;
    }
    m + ((a - m).exp() + (b - m).exp() + (c - m).exp()).ln()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys() -> Vec<String> {
        vec!["死".into(), "亡".into(), "之".into(), "环".into(), "拯".into(), "救".into(), "坏".into(), "杀".into(), "手".into(), "巨".into(), "人".into()]
    }

    fn cat_with(names: &[&str]) -> crate::catalog::Catalog {
        let mut c = crate::catalog::Catalog::default();
        for n in names {
            c.augments.push(crate::catalog::Augment { name: n.to_string(), ..Default::default() });
        }
        c.finalize();
        c
    }

    /// 构造一帧「逐字清晰」的 log 概率矩阵：每两步读一个字，中间是 blank
    fn clear_frame(text: &str, classes: usize) -> Vec<f32> {
        let mut rows = Vec::new();
        let mut push = |c: Option<usize>| {
            let mut row = vec![-20.0f32; classes];
            row[c.unwrap_or(0)] = -0.05;
            rows.extend(row);
        };
        push(None);
        for ch in text.chars() {
            let idx = keys().iter().position(|k| k.as_str() == ch.to_string()).unwrap() + 1;
            push(Some(idx));
            push(Some(idx));
            push(None);
        }
        rows
    }

    #[test]
    fn exact_name_wins_with_high_score() {
        let cat = cat_with(&["死亡之环", "拯救", "巨人杀手"]);
        let enc = CatalogEncoder::build(&keys(), &cat);
        let f = clear_frame("死亡之环", 12);
        let m = enc.score(&f, 12, -12.0).expect("应命中");
        assert_eq!(cat.augments[m.augment_index].name, "死亡之环");
        assert!(m.score > 80.0, "清晰帧应由 margin 主导拿到高分，实际 {}", m.score);
    }

    #[test]
    fn one_wrong_char_still_finds_right_name() {
        // 「死亡之坏」：第四个字认成「坏」。逐字解码会读成「死亡之坏」，
        // 模糊匹配靠编辑距离兜底；CTC 直接看「环」在那一帧的概率是否还够高。
        let cat = cat_with(&["死亡之环", "拯救", "巨人杀手"]);
        let enc = CatalogEncoder::build(&keys(), &cat);
        let mut f = clear_frame("死亡之环", 12);
        // 把最后一字的帧改成「坏」0.6 / 「环」0.4
        let t = f.len() / 12 - 2;
        for tt in [t - 1, t] {
            for c in 0..12 {
                f[tt * 12 + c] = -20.0;
            }
            f[tt * 12 + 7] = 0.6f32.ln(); // 坏
            f[tt * 12 + 4] = 0.4f32.ln(); // 环
        }
        let m = enc.score(&f, 12, -20.0).expect("应命中");
        assert_eq!(cat.augments[m.augment_index].name, "死亡之环", "坏/环 概率 0.6/0.4 时仍应读出死亡之环");
    }

    #[test]
    fn garbage_frame_is_rejected() {
        let cat = cat_with(&["死亡之环", "拯救"]);
        let enc = CatalogEncoder::build(&keys(), &cat);
        // 整帧都是均匀分布
        let f = vec![-12.0f32; 20 * 12];
        assert!(enc.score(&f, 12, -8.0).is_none(), "均匀分布不该认成任何名字");
    }

    #[test]
    fn blank_required_between_repeated_chars() {
        let cat = cat_with(&["拯救", "拯拯救"]);
        let enc = CatalogEncoder::build(&keys(), &cat);
        let f = clear_frame("拯救", 12);
        let m = enc.score(&f, 12, -20.0).expect("应命中");
        assert_eq!(cat.augments[m.augment_index].name, "拯救");
    }
}
