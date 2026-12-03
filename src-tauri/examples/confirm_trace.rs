//! 多帧确认的逐帧轨迹（肉眼核对门槛行为，不接游戏）。
//!
//! 运行：`cargo run --example confirm_trace`
//! 输出：每帧三槽位的接受结果 + 累计置信度 + 整体门槛是否通过。

use hexlite_lib::stability::{ConfirmConfig, Observation, Tracker};

fn obs(idx: Option<usize>, conf: f64) -> Observation {
    Observation { augment_index: idx, confidence: conf }
}

fn row(t: &mut Tracker, cfg: &ConfirmConfig, label: &str, o: [Observation; 3]) {
    let out = t.observe(&o, cfg);
    let cell = |i: usize| match out.slots[i] {
        Some(k) => format!("#{k} {:.0}%", out.confirmation[i] * 100.0),
        None => "—".to_string(),
    };
    println!(
        "{:<24} | {:<11} {:<11} {:<11} | {:>3}/3 | {:>5} | {}",
        label,
        cell(0),
        cell(1),
        cell(2),
        out.confirmed,
        format!("{:.0}%", out.payload_confidence * 100.0),
        if out.gate_passes(cfg) { "上屏" } else { "等" }
    );
}

fn header(title: &str) {
    println!("\n{title}");
    println!(
        "{:<24} | {:<11} {:<11} {:<11} | {:>4} | {:>5} | {}",
        "帧", "槽1", "槽2", "槽3", "确认", "最弱", "判定"
    );
    println!("{}", "-".repeat(88));
}

fn main() {
    let cfg = ConfirmConfig::default();
    println!(
        "门槛 {:.0}% / {} 帧 / 单帧下限 {:.0}% / hold {} 帧 / 衰减 {:.2}",
        cfg.min_confidence * 100.0,
        cfg.min_frames,
        cfg.frame_min_confidence * 100.0,
        cfg.hold_frames,
        cfg.decay
    );

    // A. 干净三卡：别名表精确命中（匹配分 100）+ OCR 0.95
    header("A. 干净三卡（每帧都认对，匹配 100 / OCR 0.95）");
    let mut t = Tracker::new();
    for f in 1..=3 {
        row(&mut t, &cfg, &format!("第 {f} 帧"), [obs(Some(11), 0.9775), obs(Some(12), 0.9775), obs(Some(13), 0.9775)]);
    }

    // B. 动画期：前两帧只认到半截/认成邻近符文，第三帧才稳定
    header("B. 动画期噪声（帧1 模糊 0.52 / 帧2 认成别的符文 / 帧3 起稳定）");
    let mut t = Tracker::new();
    row(&mut t, &cfg, "第 1 帧（半截）", [obs(Some(11), 0.52), obs(Some(21), 0.55), obs(Some(13), 0.50)]);
    row(&mut t, &cfg, "第 2 帧（认错卡）", [obs(Some(31), 0.90), obs(Some(21), 0.58), obs(Some(13), 0.52)]);
    row(&mut t, &cfg, "第 3 帧（稳定）", [obs(Some(11), 0.96), obs(Some(12), 0.95), obs(Some(13), 0.95)]);
    row(&mut t, &cfg, "第 4 帧（稳定）", [obs(Some(11), 0.96), obs(Some(12), 0.95), obs(Some(13), 0.95)]);

    // C. 确认后漏检一帧：hold 住，不上不下反复闪
    header("C. 确认后漏检（下一帧整屏空，再下一帧恢复）");
    row(&mut t, &cfg, "第 5 帧（全漏）", [Observation::none(); 3]);
    row(&mut t, &cfg, "第 6 帧（恢复）", [obs(Some(11), 0.96), obs(Some(12), 0.95), obs(Some(13), 0.95)]);

    // D. 低置信持续：单帧可信度永远够不到单帧下限
    header("D. 低置信持续（每帧 45%，低于单帧下限）");
    let mut t = Tracker::new();
    for f in 1..=5 {
        row(&mut t, &cfg, &format!("第 {f} 帧"), [obs(Some(11), 0.45), obs(Some(12), 0.45), obs(Some(13), 0.45)]);
    }

    // E. 手动「现在截一张」：单帧就要结果
    header("E. 手动单帧（min_frames = 1）");
    let mut t = Tracker::new();
    let manual = ConfirmConfig { min_frames: 1, ..ConfirmConfig::default() };
    for f in 1..=2 {
        row(&mut t, &manual, &format!("第 {f} 帧"), [obs(Some(11), 0.90), obs(Some(12), 0.88), obs(Some(13), 0.86)]);
    }
}
