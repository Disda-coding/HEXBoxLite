//! 抓屏自检：不启动 GUI，直接对比 GDI 与 WGC 在**同一块屏幕区域**上的结果。
//!
//! 为什么需要它：WGC 换成默认抓屏方式之后，出问题只有两种形态 ——
//! 「拿不到帧」（黑屏 / 报错）和「拿到了但位置不对」（窗口化模式下的标题栏偏移）。
//! 前者在日志里能看出来，后者非常隐蔽：OCR 只会一直认错，看起来像识别率问题。
//! 这里把两块图直接相减，并扫一遍垂直位移找出真实偏移量，一次跑完就能定性。
//!
//! 用法：`hexlite.exe --capture-selftest`
use crate::capture::{self, RgbImage};
use anyhow::Result;
use std::time::Instant;

/// 垂直位移搜索范围（像素）。窗口标题栏 + 边框最多也就 40px 量级。
const SHIFT_RANGE: i32 = 40;

fn mean_luma(img: &RgbImage) -> f64 {
    let n = (img.width as usize * img.height as usize).max(1);
    let mut sum = 0u64;
    for p in img.data.chunks_exact(3) {
        sum += (p[0] as u64 * 299 + p[1] as u64 * 587 + p[2] as u64 * 114) / 1000;
    }
    sum as f64 / n as f64
}

/// 两张同尺寸图在垂直位移 `dy` 下的平均绝对亮度差（只比重叠部分）
fn diff_at(a: &RgbImage, b: &RgbImage, dy: i32) -> Option<f64> {
    if a.width != b.width || a.height != b.height {
        return None;
    }
    let (w, h) = (a.width as i32, a.height as i32);
    let y0 = 0.max(-dy);
    let y1 = (h - 1).min(h - 1 - dy);
    if y1 <= y0 {
        return None;
    }
    let mut sum = 0u64;
    let mut n = 0u64;
    // 每隔 2 行 2 列采样：2560×1440 全扫要几毫秒，样本足够定性
    let mut y = y0;
    while y <= y1 {
        let ay = (y * w) as usize;
        let by = ((y + dy) * w) as usize;
        let mut x = 0;
        while x < w {
            let ia = (ay + x as usize) * 3;
            let ib = (by + x as usize) * 3;
            let la = (a.data[ia] as i32 * 299 + a.data[ia + 1] as i32 * 587 + a.data[ia + 2] as i32 * 114) / 1000;
            let lb = (b.data[ib] as i32 * 299 + b.data[ib + 1] as i32 * 587 + b.data[ib + 2] as i32 * 114) / 1000;
            sum += (la - lb).unsigned_abs() as u64;
            n += 1;
            x += 2;
        }
        y += 2;
    }
    (n > 0).then(|| sum as f64 / n as f64)
}

fn timed<F: FnMut() -> Result<RgbImage>>(mut f: F, times: usize) -> (Vec<f64>, Option<RgbImage>, Option<String>) {
    let mut ms = vec![];
    let mut last = None;
    let mut err = None;
    for _ in 0..times {
        let t = Instant::now();
        match f() {
            Ok(img) => {
                ms.push(t.elapsed().as_secs_f64() * 1000.0);
                last = Some(img);
            }
            Err(e) => {
                err = Some(format!("{e:#}"));
                break;
            }
        }
    }
    (ms, last, err)
}

fn pct(v: &[f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let i = ((s.len() as f64 - 1.0) * p).round() as usize;
    s[i.min(s.len() - 1)]
}

pub fn run() -> Result<()> {
    capture::ensure_dpi_aware();
    println!("== HexLite 抓屏自检 ==");

    let s = crate::config::Settings::load().unwrap_or_default();
    println!("设置里的抓屏方式: {}（WGC 可用性见下）", s.capture_backend);
    println!("WGC 系统支持: {}", if crate::wgc::available() { "是" } else { "否 / 被策略禁用" });

    // 目标区域：优先游戏客户区，没有游戏就抓主屏
    let (x, y, w, h, what) = match capture::game_client_rect() {
        Some(r) => (r.0, r.1, r.2, r.3, "游戏客户区"),
        None => {
            let (sw, sh) = capture::screen_size();
            (0, 0, sw, sh, "主屏（没找到游戏窗口）")
        }
    };
    println!("抓取目标: {} @ ({}, {}) {}x{}", what, x, y, w, h);

    // 1) GDI
    let (gdi_ms, gdi_img, gdi_err) = timed(|| capture::capture_rect_gdi(x, y, w, h), 5);    match (&gdi_img, &gdi_err) {
        (Some(img), _) => println!(
            "GDI : 成功 {}x{}  中位 {:.1}ms  p90 {:.1}ms  平均亮度 {:.1}  死黑帧 {}",
            img.width,
            img.height,
            pct(&gdi_ms, 0.5),
            pct(&gdi_ms, 0.9),
            mean_luma(img),
            capture::looks_dead(img)
        ),
        (None, Some(e)) => println!("GDI : 失败 {e}"),
        _ => println!("GDI : 失败（未知）"),
    }

    // 2) WGC
    // 先热一下：第一次调用要建 D3D 设备 + 抓取会话，几百毫秒，不能计入稳态
    let _ = crate::wgc::capture_rect(x, y, w, h);
    let (wgc_ms, wgc_img, wgc_err) = timed(|| crate::wgc::capture_rect(x, y, w, h), 5);
    match (&wgc_img, &wgc_err) {
        (Some(img), _) => println!(
            "WGC : 成功 {}x{}  中位 {:.1}ms  p90 {:.1}ms  平均亮度 {:.1}  死黑帧 {}",
            img.width,
            img.height,
            pct(&wgc_ms, 0.5),
            pct(&wgc_ms, 0.9),
            mean_luma(img),
            capture::looks_dead(img)
        ),
        (None, Some(e)) => println!("WGC : 失败 {e}"),
        _ => println!("WGC : 失败（未知）"),
    }

    // 3) 对齐检查：同尺寸才能直接相减
    let mut verdict = String::new();
    if let (Some(g), Some(wg)) = (&gdi_img, &wgc_img) {
        if g.width == wg.width && g.height == wg.height {
            let d0 = diff_at(g, wg, 0).unwrap_or(-1.0);
            let mut best = (f64::MAX, 0i32);
            for dy in -SHIFT_RANGE..=SHIFT_RANGE {
                if let Some(d) = diff_at(g, wg, dy) {
                    if d < best.0 {
                        best = (d, dy);
                    }
                }
            }
            println!(
                "对齐 : 同一位置平均差 {:.1} 亮度级；最佳垂直位移 {:+#}px（差 {:.1}）",
                d0, best.1, best.0
            );
            if best.1.abs() >= 4 && best.0 + 2.0 < d0 {
                verdict = format!(
                    "WGC 画面整体垂直偏移 {}px —— 窗口化模式下裁剪会偏，需要校准窗口原点",
                    best.1
                );
            } else if d0 <= 6.0 {
                verdict = "GDI 与 WGC 画面一致，坐标对齐正常".into();
            } else {
                // 常见原因是鼠标指针（WGC 主动不抓指针）和动态画面。垂直对齐没偏就够用了。
                verdict = format!(
                    "垂直对齐 0px（差异 {:.1} 来自鼠标指针/动态画面，WGC 不抓指针属正常）",
                    d0
                );
            }
        } else {
            println!("对齐 : 尺寸不一致（GDI {}x{} / WGC {}x{}），跳过比对", g.width, g.height, wg.width, wg.height);
            verdict = "两路尺寸不一致，WGC 不能直接替代 GDI".into();
        }
    } else if wgc_img.is_none() {
        verdict = "WGC 拿不到帧：保持自动回退（当前会走 GDI，不影响识别）".into();
    }

    // 4) 小区域：单卡宽 vs 整行宽。
    // 这一组决定条带闸门该怎么抓 —— WGC 单次抓取有约一帧的等帧延迟，
    // 跟区域大小关系不大，所以要看清「抓一次宽带」和「抓三次小带」差多少。
    let bw = ((w as f32 * 0.17) as i32).clamp(200, 620);
    let bh = ((h as f32 * 0.062) as i32).clamp(48, 90);
    let bx = x + w / 2 - bw / 2;
    let by = (y + (h as f32 * 0.425) as i32 - bh / 2).max(y);
    let (g_ms, _, _) = timed(|| capture::capture_rect_gdi(bx, by, bw, bh), 10);
    let (w_ms, w_img, w_err) = timed(|| crate::wgc::capture_rect(bx, by, bw, bh), 10);
    println!(
        "单卡带 {}x{}: GDI 中位 {:.2}ms / WGC 中位 {:.2}ms{}",
        bw,
        bh,
        pct(&g_ms, 0.5),
        pct(&w_ms, 0.5),
        w_err.map(|e| format!("（WGC 失败: {e}）")).unwrap_or_default()
    );
    let (gw_ms, _, _) = timed(|| capture::capture_rect_gdi(x, by, w, bh), 10);
    let (ww_ms, _, _) = timed(|| crate::wgc::capture_rect(x, by, w, bh), 10);
    println!(
        "整行带 {}x{}: GDI 中位 {:.2}ms / WGC 中位 {:.2}ms（闸门用这一种：一次抓完整行）",
        w,
        bh,
        pct(&gw_ms, 0.5),
        pct(&ww_ms, 0.5)
    );

    // 5) 存图，方便人工肉眼看有没有错位
    let dir = crate::config::app_dir()?.join("debug").join("capture_selftest");
    let _ = std::fs::create_dir_all(&dir);
    for (name, img) in [("gdi.png", &gdi_img), ("wgc.png", &wgc_img), ("wgc_band.png", &w_img)] {
        if let Some(im) = img {
            let _ = crate::pipeline::save_rgb_png(im, &dir.join(name));
        }
    }

    println!("\n结论: {verdict}");
    println!("对照图: {}", dir.display());
    if wgc_err.is_some() || wgc_img.as_ref().map(capture::looks_dead).unwrap_or(false) {
        println!("提示: WGC 这条路当前不可用，程序会自动继续用 GDI 顶替，识别不受影响。");
    }
    Ok(())
}
