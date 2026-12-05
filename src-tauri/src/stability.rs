//! 多帧置信度累计 + 目录确认门槛。
//!
//! 对标 HexBox OCR 边车协议里的 `observed_confidences` / `average_confidence` /
//! `payload_confidence` / `CATALOGUE_CONFIRM_MIN_CONFIDENCE`：
//! 一帧 OCR 结果不再直接上屏，而是先按槽位累计「同一符文」的跨帧证据，够了才确认。
//!
//! 为什么需要：
//! - 三选一界面有淡入/位移动画，动画期 OCR 常只认到半个名字，单帧模糊匹配容易认成别的符文；
//! - 战斗画面偶尔也会让检测器吐出「像三张卡」的区域，单帧命中不足以证明是三选一；
//! - 但只要求「连续 N 帧完全一致」又太脆：偶发一帧漏检就把结果清空，叠加层闪烁。
//!
//! 所以这里用三件事组合：
//! 1. **单帧目录门槛**（[`ConfirmConfig::frame_min_confidence`]）：一帧的可信度不够，根本不计入累计；
//! 2. **置信度累计**：同一槽位同一符文记多帧平均置信度（对齐 `average_confidence`），
//!    单帧忽高忽低不会直接决定结果，但只要平均分不够就是不够；
//! 3. **确认门槛 + 保持窗口**：平均置信度过 [`CATALOGUE_CONFIRM_MIN_CONFIDENCE`]、且至少
//!    [`ConfirmConfig::min_frames`] 帧才确认；确认后漏检的前几帧沿用旧值（hold），
//!    但一旦这一帧认出了**别的**符文，就不再沿用旧值，避免旧卡挂在新卡上。

/// 单帧目录确认门槛：累计置信度低于此值不算「确认」。
/// 名字对齐竞品协议里的 `CATALOGUE_CONFIRM_MIN_CONFIDENCE` 语义。
pub const CATALOGUE_CONFIRM_MIN_CONFIDENCE: f64 = 0.62;

/// 目录匹配分低于此值时，即便 OCR 概率再高也只能算「疑似」：
/// 卡上印的名字对不对由匹配分决定，OCR 概率只说明「这些字形看得清」。
pub const LOW_MATCH_CONFIDENCE: f64 = 0.90;

/// 单帧单槽位观测。`augment_index = None` 表示这一帧没匹配到目录条目。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Observation {
    pub augment_index: Option<usize>,
    /// 单帧可信度 0~1，见 [`frame_confidence`]
    pub confidence: f64,
}

impl Observation {
    /// 空观测：这一帧没认出来（OCR 失败 / 文本不像符文名 / 低于匹配阈值）
    pub fn none() -> Self {
        Self::default()
    }

    /// 由匹配结果构造：`match_score` 为 0~100 的模糊匹配分，`ocr_confidence` 为 CTC 平均概率
    pub fn new(augment_index: Option<usize>, match_score: f64, ocr_confidence: f64) -> Self {
        Self::with_floor(augment_index, match_score, ocr_confidence, 0.0)
    }

    /// 带保底的观测：`floor` 是这条观测的可信度下限。
    ///
    /// 为什么需要：标题被裁掉半个字时，逐字解码会掉字（「侵蚀」→「侵」），OCR 的
    /// 平均概率跟着掉到 0.6 附近 —— 刚好卡在 `min_confidence` 0.62 下面，于是**名字
    /// 匹配 100 分也永远不确认**（实测 21:40 那一轮，槽0 每帧都是「侵」100 分，
    /// `累计确认` 却连续 8 秒停在 2/3）。
    ///
    /// 但 CTC 目录打分的分数由 **margin（第一名与第二名的似然差）** 主导，margin≥20
    /// 就是 100 分 —— 它不依赖逐字解码，掉字也照样能把整个名字从目录里分出来。
    /// 所以 margin 足够大时，OCR 概率只用来「别太自信」，不该一票否决。
    ///
    /// 保底**只作用于 OCR 概率这一项**：名字对不对仍然只由匹配分决定，
    /// 匹配分低的时候保底救不了它（否则就成了「模糊匹配 40 分也敢上屏」）。
    pub fn with_floor(augment_index: Option<usize>, match_score: f64, ocr_confidence: f64, floor: f64) -> Self {
        match augment_index {
            None => Self::none(),
            Some(idx) => {
                let m = (match_score / 100.0).clamp(0.0, 1.0);
                let o = ocr_confidence.clamp(0.0, 1.0).max(floor.clamp(0.0, 1.0));
                Self { augment_index: Some(idx), confidence: m.min(o) }
            }
        }
    }
}

/// 单帧可信度 = min(目录匹配分, OCR 概率)。
///
/// 以前用 0.55·匹配分 + 0.45·OCR 概率的加权平均，实机吃了大亏：CTC 对「字形」
/// 一向很自信（0.98~0.99），于是模糊匹配只有 75 分的张冠李戴会被抬到 0.86，
/// 80 分抬到 0.89，用户看到的是「0.9 以上」却明显认错了名字。
/// 名字对不对**只由匹配分决定**，OCR 概率只能往下压（字形都没看清就别谈名字），
/// 所以改成取小值：0.9 以上 ⇔ 目录匹配真的在 90 分以上。
pub fn frame_confidence(match_score: f64, ocr_confidence: f64) -> f64 {
    let m = (match_score / 100.0).clamp(0.0, 1.0);
    let o = ocr_confidence.clamp(0.0, 1.0);
    m.min(o)
}

/// 确认门槛与累计参数
#[derive(Debug, Clone, Copy)]
pub struct ConfirmConfig {
    /// 槽位确认门槛（累计置信度）
    pub min_confidence: f64,
    /// 首次确认至少要观测到几帧（手动「现在截一张」时传 1）
    pub min_frames: u32,
    /// 单帧进累计的最低可信度，低于它只当没认出来
    pub frame_min_confidence: f64,
    /// 确认后允许沿用旧值的漏检帧数
    pub hold_frames: u32,
    /// 超过 hold 窗口后每帧的衰减系数
    pub decay: f64,
    /// 每个槽位最多保留几个候选（防止噪声候选无限增长）
    pub max_candidates: usize,
}

impl Default for ConfirmConfig {
    fn default() -> Self {
        Self {
            min_confidence: CATALOGUE_CONFIRM_MIN_CONFIDENCE,
            min_frames: 2,
            frame_min_confidence: 0.55,
            hold_frames: 3,
            decay: 0.55,
            max_candidates: 4,
        }
    }
}

/// 某一槽位正在累计、但还没确认的最好候选（状态栏/日志用）
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pending {
    pub augment_index: usize,
    pub confidence: f64,
    pub frames: u32,
}

/// 一帧累计之后的结果
#[derive(Debug, Clone, Default)]
pub struct ConfirmOutcome {
    /// 每个槽位确认下来的符文下标（None = 这一帧不算数）
    pub slots: Vec<Option<usize>>,
    /// 每个槽位的累计置信度（未确认的槽位为 0）
    pub confirmation: Vec<f64>,
    /// 整体可信度：已确认槽位里最弱的那个（木桶原理，不拿平均分掩盖短板）
    pub payload_confidence: f64,
    /// 确认了几个槽位
    pub confirmed: usize,
    /// 这一帧确认结果相对上一帧是否变化
    pub changed: bool,
    /// 每个槽位正在累计的最好候选
    pub pending: Vec<Option<Pending>>,
}

impl ConfirmOutcome {
    /// 能不能上屏：至少 2 个槽位确认，且最弱槽位也过了门槛
    pub fn gate_passes(&self, cfg: &ConfirmConfig) -> bool {
        self.confirmed >= 2 && self.payload_confidence >= cfg.min_confidence
    }

    /// 状态栏一行字，例如 `识别中 1/3 · 最强 78%`（分母是本次实际裁到的卡数，3 或 4）
    pub fn summary(&self) -> String {
        let best = self
            .pending
            .iter()
            .flatten()
            .map(|p| p.confidence)
            .fold(0.0f64, f64::max);
        format!(
            "{}/{} · 置信 {:.0}%",
            self.confirmed,
            self.slots.len().max(1),
            self.payload_confidence.max(best) * 100.0
        )
    }
}

#[derive(Debug, Clone)]
struct Candidate {
    key: usize,
    /// 多帧平均置信度（对齐竞品 average_confidence 的口径）
    conf: f64,
    /// 累计观测帧数（不是连续）
    hits: u32,
    /// 连续观测帧数（漏检即清零）
    streak: u32,
    last_frame: u64,
    /// 是否曾经达到过确认条件（确认后漏检沿用旧值时用）
    confirmed: bool,
}

#[derive(Debug, Clone, Default)]
struct SlotTrack {
    cands: Vec<Candidate>,
}

/// 三槽位置信度累计器
#[derive(Debug, Clone, Default)]
pub struct Tracker {
    frame: u64,
    slots: Vec<SlotTrack>,
    accepted: Vec<Option<usize>>,
}

impl Tracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// 换一轮（三选一消失 / 识别彻底失败）时清空，避免上局的累计值污染下一轮
    pub fn reset(&mut self) {
        self.frame = 0;
        self.slots.clear();
        self.accepted.clear();
    }

    pub fn frames(&self) -> u64 {
        self.frame
    }

    pub fn observe(&mut self, obs: &[Observation], cfg: &ConfirmConfig) -> ConfirmOutcome {
        self.frame += 1;
        if self.slots.len() != obs.len() {
            self.slots.resize_with(obs.len(), SlotTrack::default);
            self.accepted.resize(obs.len(), None);
        }
        let mut out = ConfirmOutcome {
            slots: vec![None; obs.len()],
            confirmation: vec![0.0; obs.len()],
            pending: vec![None; obs.len()],
            ..Default::default()
        };

        for (i, o) in obs.iter().enumerate() {
            let slot = &mut self.slots[i];

            // ① 漏检衰减：hold 窗口内不衰减，超过之后每多漏一帧乘一次 decay
            for c in slot.cands.iter_mut() {
                let missed = self.frame.saturating_sub(c.last_frame + 1);
                if missed > cfg.hold_frames as u64 {
                    c.conf *= cfg.decay.powi((missed - cfg.hold_frames as u64) as i32);
                }
            }

            // ② 计入本帧观测：同一候选走滑动平均（多帧互相印证），新候选单独立项
            if let Some(key) = o.augment_index.filter(|_| o.confidence >= cfg.frame_min_confidence) {
                match slot.cands.iter_mut().find(|c| c.key == key) {
                    Some(c) => {
                        let n = c.hits as f64;
                        c.conf = (c.conf * n + o.confidence) / (n + 1.0);
                        c.hits += 1;
                        c.streak += 1;
                        c.last_frame = self.frame;
                        if c.streak >= cfg.min_frames.max(1) {
                            c.confirmed = true;
                        }
                    }
                    None => {
                        let confirmed = cfg.min_frames.max(1) <= 1;
                        slot.cands.push(Candidate {
                            key,
                            conf: o.confidence,
                            hits: 1,
                            streak: 1,
                            last_frame: self.frame,
                            confirmed,
                        });
                    }
                }
            }

            // ③ 断档：这一帧没观测到的候选，连续帧数清零（累计置信度仍保留，按 hold 衰减）
            for c in slot.cands.iter_mut() {
                if c.last_frame != self.frame {
                    c.streak = 0;
                }
            }

            // ④ 淘汰：太弱或太久没出现的候选直接丢掉
            let keep_until = cfg.hold_frames as u64 + 8;
            slot.cands
                .retain(|c| c.conf >= 0.10 && self.frame.saturating_sub(c.last_frame) <= keep_until);
            if slot.cands.len() > cfg.max_candidates {
                slot.cands.sort_by(|a, b| b.conf.partial_cmp(&a.conf).unwrap_or(std::cmp::Ordering::Equal));
                slot.cands.truncate(cfg.max_candidates);
            }

            // ⑤ 接受判定：
            //    - 本帧认出来了 → 只认本帧这个候选，且必须已经确认过或连续够了帧数；
            //    - 本帧没认出来 → 只沿用「确认过 + 还在 hold 窗口内」的旧候选。
            let observed = o.augment_index.filter(|_| o.confidence >= cfg.frame_min_confidence);
            let best = slot
                .cands
                .iter()
                .filter(|c| c.conf >= cfg.min_confidence)
                .filter(|c| match observed {
                    Some(key) => {
                        c.key == key
                            && c.last_frame == self.frame
                            && (c.confirmed || c.streak >= cfg.min_frames.max(1))
                    }
                    None => {
                        c.confirmed && self.frame.saturating_sub(c.last_frame) <= cfg.hold_frames as u64
                    }
                })
                .max_by(|a, b| {
                    a.conf
                        .partial_cmp(&b.conf)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then(a.hits.cmp(&b.hits))
                });
            if let Some(c) = best {
                out.slots[i] = Some(c.key);
                out.confirmation[i] = c.conf;
            }
            out.pending[i] = slot
                .cands
                .iter()
                .filter(|c| c.last_frame == self.frame)
                .max_by(|a, b| a.conf.partial_cmp(&b.conf).unwrap_or(std::cmp::Ordering::Equal))
                .map(|c| Pending { augment_index: c.key, confidence: c.conf, frames: c.streak });

            if out.pending[i].is_none() {
                // 漏检帧也报一下 hold 中的候选，状态栏才看得出「在等下一帧」
                out.pending[i] = slot
                    .cands
                    .iter()
                    .filter(|c| c.confirmed)
                    .max_by(|a, b| a.conf.partial_cmp(&b.conf).unwrap_or(std::cmp::Ordering::Equal))
                    .map(|c| Pending { augment_index: c.key, confidence: c.conf, frames: c.hits });
            }
        }

        out.confirmed = out.slots.iter().filter(|s| s.is_some()).count();
        out.payload_confidence = out
            .slots
            .iter()
            .zip(out.confirmation.iter())
            .filter(|(s, _)| s.is_some())
            .map(|(_, c)| *c)
            .fold(f64::INFINITY, f64::min);
        if !out.payload_confidence.is_finite() {
            out.payload_confidence = 0.0;
        }
        out.changed = out.slots != self.accepted;
        self.accepted = out.slots.clone();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(key: Option<usize>, conf: f64) -> Observation {
        Observation { augment_index: key, confidence: conf }
    }

    fn clean(idx: usize) -> Observation {
        Observation::new(Some(idx), 100.0, 0.95)
    }

    #[test]
    fn single_frame_never_confirms() {
        let mut t = Tracker::new();
        let cfg = ConfirmConfig::default();
        let out = t.observe(&[clean(1), clean(2), clean(3)], &cfg);
        assert_eq!(out.confirmed, 0);
        assert!(!out.gate_passes(&cfg));
        // 单帧可信度 = min(匹配分, OCR 概率) = 0.95，但帧数不够，只算候选
        assert!((out.pending[0].unwrap().confidence - 0.95).abs() < 1e-9);
        assert_eq!(out.pending[0].unwrap().frames, 1);
    }

    #[test]
    fn two_consistent_frames_confirm() {
        let mut t = Tracker::new();
        let cfg = ConfirmConfig::default();
        t.observe(&[clean(1), clean(2), clean(3)], &cfg);
        let out = t.observe(&[clean(1), clean(2), clean(3)], &cfg);
        assert_eq!(out.confirmed, 3);
        assert_eq!(out.slots, vec![Some(1), Some(2), Some(3)]);
        assert!(out.gate_passes(&cfg));
        // 两帧都是 min(100 匹配, 0.95 OCR) = 0.95，平均后仍是 0.95
        assert!(out.payload_confidence > 0.94);
        assert!(out.changed);
        // 第三帧内容不变，changed 应为 false
        let out3 = t.observe(&[clean(1), clean(2), clean(3)], &cfg);
        assert!(!out3.changed);
        assert_eq!(out3.confirmed, 3);
    }

    #[test]
    fn low_confidence_never_accumulates() {
        let mut t = Tracker::new();
        let cfg = ConfirmConfig::default();
        let mut last = ConfirmOutcome::default();
        for _ in 0..12 {
            last = t.observe(&[obs(Some(7), 0.30), obs(Some(8), 0.30), obs(Some(9), 0.30)], &cfg);
            assert_eq!(last.confirmed, 0);
        }
        assert!(!last.gate_passes(&cfg));
        assert!(last.pending.iter().all(|p| p.is_none()));
    }

    #[test]
    fn mediocre_frames_never_add_up_to_a_confirmation() {
        let mut t = Tracker::new();
        let cfg = ConfirmConfig::default();
        let mut out = ConfirmOutcome::default();
        // 每帧 58%：能进累计，但平均分始终到不了 62%，再多帧也不该确认
        for _ in 0..10 {
            out = t.observe(&[obs(Some(1), 0.58), obs(Some(2), 0.58), obs(Some(3), 0.58)], &cfg);
        }
        assert_eq!(out.confirmed, 0);
        assert!(!out.gate_passes(&cfg));
        assert!(out.pending[0].unwrap().confidence < 0.62);
    }

    #[test]
    fn animation_noise_does_not_confirm() {
        let mut t = Tracker::new();
        let cfg = ConfirmConfig::default();
        // 动画期每帧都认成不同的符文：任何一帧都不该被确认
        let keys = [(1usize, 2usize, 3usize), (4, 5, 6), (7, 8, 9), (4, 5, 6), (7, 8, 9)];
        let mut out = ConfirmOutcome::default();
        for k in keys {
            out = t.observe(&[clean(k.0), clean(k.1), clean(k.2)], &cfg);
            assert!(!out.gate_passes(&cfg), "动画噪声不应通过门槛");
        }
        assert_eq!(out.confirmed, 0);
    }

    #[test]
    fn noise_frame_does_not_steal_confirmed_slot() {
        let mut t = Tracker::new();
        let cfg = ConfirmConfig::default();
        t.observe(&[clean(1), clean(2), clean(3)], &cfg);
        let ok = t.observe(&[clean(1), clean(2), clean(3)], &cfg);
        assert_eq!(ok.confirmed, 3);
        // 单帧误读成别的符文：不能立刻顶掉已确认的卡，也不能继续沿用旧卡（避免错位展示）
        let noise = t.observe(&[clean(9), clean(2), clean(3)], &cfg);
        assert_eq!(noise.slots[0], None, "本帧认到别的符文时不能沿用旧卡");
        assert_eq!(noise.confirmed, 2);
        // 噪声只出现一帧，下一帧回到正确符文，旧证据还在，立即恢复
        let back = t.observe(&[clean(1), clean(2), clean(3)], &cfg);
        assert_eq!(back.slots[0], Some(1));
    }

    #[test]
    fn missing_frames_hold_then_expire() {
        let mut t = Tracker::new();
        let cfg = ConfirmConfig::default();
        t.observe(&[clean(1), clean(2), clean(3)], &cfg);
        t.observe(&[clean(1), clean(2), clean(3)], &cfg);
        // 漏检 1~3 帧：沿用旧值（hold）
        for _ in 0..cfg.hold_frames {
            let out = t.observe(&[Observation::none(); 3], &cfg);
            assert_eq!(out.confirmed, 3);
            assert!(out.gate_passes(&cfg));
        }
        // 继续漏检：衰减到门槛以下，停止确认
        let mut last = ConfirmOutcome::default();
        for _ in 0..4 {
            last = t.observe(&[Observation::none(); 3], &cfg);
        }
        assert!(last.confirmed < 3);
    }

    #[test]
    fn manual_single_frame_confirms() {
        let mut t = Tracker::new();
        let cfg = ConfirmConfig { min_frames: 1, ..ConfirmConfig::default() };
        let out = t.observe(&[clean(1), clean(2), clean(3)], &cfg);
        assert_eq!(out.confirmed, 3);
        assert!(out.gate_passes(&cfg));
    }

    #[test]
    fn payload_confidence_is_weakest_link() {
        let mut t = Tracker::new();
        let cfg = ConfirmConfig::default();
        t.observe(&[obs(Some(1), 0.95), obs(Some(2), 0.95), obs(Some(3), 0.66)], &cfg);
        let out = t.observe(&[obs(Some(1), 0.95), obs(Some(2), 0.95), obs(Some(3), 0.66)], &cfg);
        assert_eq!(out.confirmed, 3);
        // 第三槽两帧都是 0.66，平均 0.66，压在最弱链路上
        assert!((out.payload_confidence - 0.66).abs() < 1e-9, "{}", out.payload_confidence);

        // 第三槽这一帧可信度掉到单帧门槛以下：当漏检处理，沿用已确认的旧卡
        let held = t.observe(&[obs(Some(1), 0.95), obs(Some(2), 0.95), obs(Some(6), 0.40)], &cfg);
        assert_eq!(held.confirmed, 3);
        assert_eq!(held.slots[2], Some(3));

        // 一直没再认出来：hold 窗口过后第三槽失效，只剩 2 个确认仍可上屏
        let mut last = held;
        for _ in 0..5 {
            last = t.observe(&[obs(Some(1), 0.95), obs(Some(2), 0.95), Observation::none()], &cfg);
        }
        assert_eq!(last.confirmed, 2);
        assert!(last.gate_passes(&cfg));
    }

    #[test]
    fn reset_clears_everything() {
        let mut t = Tracker::new();
        let cfg = ConfirmConfig::default();
        t.observe(&[clean(1), clean(2), clean(3)], &cfg);
        t.observe(&[clean(1), clean(2), clean(3)], &cfg);
        t.reset();
        assert_eq!(t.frames(), 0);
        let out = t.observe(&[clean(1), clean(2), clean(3)], &cfg);
        assert_eq!(out.confirmed, 0, "reset 后需要重新累计");
    }

    #[test]
    fn frame_confidence_shape() {
        // 取小值：OCR 再自信也抬不高匹配分（这正是「显示 0.9 却认错字」的根因）
        assert!((frame_confidence(100.0, 0.95) - 0.95).abs() < 1e-9);
        assert!((frame_confidence(82.0, 0.72) - 0.72).abs() < 1e-9);
        assert!((frame_confidence(75.0, 0.99) - 0.75).abs() < 1e-9);
        assert_eq!(frame_confidence(0.0, 0.0), 0.0);
        assert!((frame_confidence(-10.0, 2.0) - 0.0).abs() < 1e-9);
    }

    /// 回归：CTC margin 足够大时，逐字解码掉字导致的低 OCR 概率不该一票否决。
    /// 实测 21:40 那一轮槽0 每帧都是「侵」100 分（CTC margin 很高），OCR 概率
    /// ~0.6 卡在 0.62 门槛下面，`累计确认` 连续 8 秒停在 2/3。
    #[test]
    fn ctc_margin_floor_rescues_dropped_glyph() {
        // min_frames=1 对应「画面刚变（fresh）」的单帧确认路径
        let cfg = ConfirmConfig { min_frames: 1, ..ConfirmConfig::default() };
        // 匹配 100 分、OCR 概率只有 0.60：没有保底时这个槽位永远确认不了
        let mut t = Tracker::new();
        let weak = Observation::new(Some(7), 100.0, 0.60);
        let out = t.observe(&[weak, clean(2), clean(3)], &cfg);
        assert_eq!(out.slots[0], None, "无保底时 0.60 低于门槛，这个槽位不该确认");
        assert_eq!(out.confirmed, 2, "另外两个槽位正常确认");

        // 带保底（CTC margin≥10 → 0.75）后单帧即可确认
        let mut t2 = Tracker::new();
        let floored = Observation::with_floor(Some(7), 100.0, 0.60, 0.75);
        let out2 = t2.observe(&[floored, clean(2), clean(3)], &cfg);
        assert_eq!(out2.confirmed, 3);
        assert!(out2.gate_passes(&cfg));
    }

    /// 保底只抬高可信度，不改变「名字对不对由匹配分决定」：匹配分低时保底无效。
    #[test]
    fn floor_does_not_rescue_bad_match() {
        let o = Observation::with_floor(Some(7), 40.0, 0.60, 0.75);
        assert!(o.confidence < 0.62, "匹配分 40 时保底不该把它抬到门槛以上");
    }

}
