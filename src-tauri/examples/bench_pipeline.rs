//! 识别链路基准：用真机截图测检测器 / 预处理 / OCR 的耗时。
//!
//! 用法：cargo run --release --example bench_pipeline -- <截图.png> [截图2.png ...]

use hexlite_lib::capture::RgbImage;
use hexlite_lib::{config, locator, ocr, preprocess};
use std::time::Instant;

fn pct(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn stats(name: &str, samples: &mut Vec<f64>) {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let avg = samples.iter().sum::<f64>() / samples.len().max(1) as f64;
    println!(
        "{name:<28} n={:<3} p50={:>6.1}ms p90={:>6.1}ms avg={:>6.1}ms",
        samples.len(),
        pct(samples, 0.5),
        pct(samples, 0.9),
        avg
    );
}

/// 越界夹紧的矩形裁剪
fn grab(src: &RgbImage, x: i32, y: i32, w: i32, h: i32) -> RgbImage {
    let (sw, sh) = (src.width as i32, src.height as i32);
    let x0 = x.max(0).min(sw - 1);
    let y0 = y.max(0).min(sh - 1);
    let x1 = (x + w).max(x0 + 1).min(sw);
    let y1 = (y + h).max(y0 + 1).min(sh);
    let (cw, ch) = ((x1 - x0) as u32, (y1 - y0) as u32);
    let mut data = Vec::with_capacity((cw * ch * 3) as usize);
    for row in 0..ch as i32 {
        let off = (((y0 + row) * sw + x0) * 3) as usize;
        data.extend_from_slice(&src.data[off..off + (cw * 3) as usize]);
    }
    RgbImage { width: cw, height: ch, data }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("用法: bench_pipeline <截图.png> [截图2.png ...]");
        std::process::exit(2);
    }
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0);
    println!("逻辑核心数={cores}");

    let keys = config::resolve_model("PP-OCRv5_mobile_rec_keys.txt").expect("找不到字典");
    let rec_model = config::resolve_model("PP-OCRv5_mobile_rec.onnx").expect("找不到 PP-OCRv5_mobile_rec.onnx");
    let det_model = locator::default_model().expect("找不到 own-card-detector.onnx");
    let ort = config::resolve_ort_dll();
    println!("识别模型: {}", rec_model.display());

    let mut det = locator::Detector::open(&det_model, ort.as_deref()).expect("加载检测器失败");
    let mut ocr = ocr::OcrEngine::new(&rec_model, &keys, ort.as_deref()).expect("加载 OCR 失败");
    let mut ocr_1t = ocr::OcrEngine::with_threads(&rec_model, &keys, ort.as_deref(), 1).expect("加载 OCR(1线程) 失败");
    let mut ocr_4t = ocr::OcrEngine::with_threads(&rec_model, &keys, ort.as_deref(), 4).expect("加载 OCR(4线程) 失败");

    // 目录 + CTC 编码（真实数据）
    let data_dir = config::data_dir();
    let cat = hexlite_lib::catalog::Catalog::load(&data_dir).unwrap_or_else(|e| panic!("加载目录失败 {e}: {}", data_dir.display()));
    let t = Instant::now();
    let ctc_enc = hexlite_lib::ctc::CatalogEncoder::build(ocr.keys(), &cat);
    println!("CTC 编码：{} 条候选 / {}ms", ctc_enc.entries.len(), t.elapsed().as_millis());

    let mut det_ms = Vec::new();
    let mut letterbox_ms = Vec::new();
    let mut prep_ms = Vec::new();
    let mut ocr_ms = Vec::new();
    let mut crops_kept: Vec<RgbImage> = Vec::new();

    for path in &args {
        let img = image::open(path).expect("打不开截图").to_rgb8();
        let rgb = RgbImage { width: img.width(), height: img.height(), data: img.into_raw() };
        println!("\n== {path} ({}x{}) ==", rgb.width, rgb.height);

        // 小图直接当裁剪图（卡名条），跳过检测器
        if rgb.width < 1024 {
            let t = Instant::now();
            let p = preprocess::preprocess(&rgb, None);
            prep_ms.push(t.elapsed().as_secs_f64() * 1000.0);
            let t = Instant::now();
            let r = ocr.recognize(&p).expect("OCR 失败");
            ocr_ms.push(t.elapsed().as_secs_f64() * 1000.0);
            let fuzzy = hexlite_lib::matcher::match_augment(r.text.trim(), r.confidence, &cat, 78.0);
            let t = Instant::now();
            let ctc_m = ctc_enc.score(&r.logp, r.classes, -6.0);
            let ctc_ms = t.elapsed().as_secs_f64() * 1000.0;
            println!(
                "  OCR {:>5.1}ms 逐字「{}」{:.2} → 模糊「{}」{:.0} | CTC「{}」{:.0} (margin {:.2}, {:.1}ms)",
                ocr_ms.last().unwrap(),
                r.text,
                r.confidence,
                fuzzy.as_ref().map(|m| cat.augments[m.augment_index].name.as_str()).unwrap_or("—"),
                fuzzy.as_ref().map(|m| m.score).unwrap_or(0.0),
                ctc_m.as_ref().map(|m| m.label.as_str()).unwrap_or("—"),
                ctc_m.as_ref().map(|m| m.score).unwrap_or(0.0),
                ctc_m.as_ref().map(|m| m.margin).unwrap_or(0.0),
                ctc_ms
            );
            crops_kept.push(rgb);
            continue;
        }

        // 检测器总耗时 + 其中 letterbox 预处理的耗时
        let t = Instant::now();
        let centers = det.centers(&rgb).expect("检测失败");
        det_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        let t = Instant::now();
        let _ = letterbox_only(&rgb);
        letterbox_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        println!(
            "检测器: {} 个候选 ({:?})",
            centers.len(),
            centers.iter().map(|c| format!("({},{},{:.2})", c.0 as i32, c.1 as i32, c.2)).collect::<Vec<_>>()
        );

        // 扫参数：裁框高度 × 相对标题中心的上下偏移，找 OCR 最稳的组合
        if std::env::var("SWEEP").is_ok() {
            for hh in [64i32, 72, 80, 88, 96, 104] {
                for shade in [-12i32, 0, 12] {
                    let mut out = String::new();
                    for (cx, _, _) in centers.iter().take(3) {
                        let x = (*cx as i32 - 200).max(0);
                        let y = (591 - hh / 2 + shade).clamp(0, rgb.height as i32 - hh);
                        let g = grab(&rgb, x, y, 400, hh);
                        let p = preprocess::preprocess(&g, None);
                        let r = ocr.recognize(&p).expect("OCR");
                        out.push_str(&format!("「{}」{:.2}  ", r.text.trim(), r.confidence));
                    }
                    println!("  h={hh:<3} shift={shade:<4} {out}");
                }
            }
            continue;
        }

        // 与 pipeline::detect_crops 一致：400×72 裁框，先取 190px 高的大框，用 title_row_offset 找标题行
        let (fw, fh, tall_h) = (400i32, 88i32, 190i32);
        let mut ys: Vec<f32> = centers.iter().map(|c| c.1).collect();
        ys.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let row_y = ys[ys.len() / 2];
        let mut crops: Vec<(String, RgbImage)> = Vec::new();
        for (i, (cx, _, _)) in centers.iter().take(4).enumerate() {
            let x = (*cx as i32 - fw / 2).max(0);
            let ty = (row_y as i32 - tall_h / 2).max(0);
            let tall = grab(&rgb, x, ty, fw, tall_h);
            let expect = (row_y as i32 - ty - fh / 2).clamp(0, (tall.height as i32 - fh).max(0)) as usize;
            let off = hexlite_lib::pipeline::title_row_offset(&tall, fh as usize, expect);
            let cy = ty + off as i32 + fh / 2;
            let y = (cy - fh / 2).clamp(0, (rgb.height as i32 - fh).max(0));
            let g = grab(&rgb, x, y, fw, fh);
            let _ = image::save_buffer(format!("F:/project/new-chat-3/_probe/bench_crop_{i}.png"), &g.data, g.width, g.height, image::ColorType::Rgb8);
            println!("  card{i} 裁框 y={} (检测器 y={}，标题偏移 {off})", y, cy);
            crops.push((format!("card{i}"), g));
        }
        if crops.is_empty() {
            continue;
        }

        let t = Instant::now();
        let preps: Vec<_> = crops.iter().map(|(_, c)| preprocess::preprocess(c, None)).collect();
        prep_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        println!("预处理 {} 张: {:.1}ms", preps.len(), prep_ms.last().unwrap());

        for (i, (name, _)) in crops.iter().enumerate() {
            let p = &preps[i];
            let t = Instant::now();
            let r = ocr.recognize(p).expect("OCR 失败");
            ocr_ms.push(t.elapsed().as_secs_f64() * 1000.0);
            println!("  {name}: {:>5.1}ms conf={:.3} {:?}", ocr_ms.last().unwrap(), r.confidence, r.text);
        }
        for (_, c) in crops {
            crops_kept.push(c);
        }
    }

    // 同一张裁剪图重复 OCR，看稳定态耗时（排除首次冷启动）；对比 1/2/4 线程
    if let Some(c) = crops_kept.first() {
        let p = preprocess::preprocess(c, None);
        let mut warm = Vec::new();
        let mut w1 = Vec::new();
        let mut w4 = Vec::new();
        for _ in 0..20 {
            let t = Instant::now();
            let _ = ocr.recognize(&p).expect("OCR 失败");
            warm.push(t.elapsed().as_secs_f64() * 1000.0);
            let t = Instant::now();
            let _ = ocr_1t.recognize(&p).expect("OCR 失败");
            w1.push(t.elapsed().as_secs_f64() * 1000.0);
            let t = Instant::now();
            let _ = ocr_4t.recognize(&p).expect("OCR 失败");
            w4.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        stats("\nOCR 热身后重复 · 2 线程(新默认)", &mut warm);
        stats("OCR 热身后重复 · 1 线程", &mut w1);
        stats("OCR 热身后重复 · 4 线程", &mut w4);
    }

    println!("\n==== 汇总 ====");
    stats("检测器(整窗 letterbox+推理)", &mut det_ms);
    stats("  其中 letterbox 预处理", &mut letterbox_ms);
    stats("预处理(3 张合计)", &mut prep_ms);
    stats("OCR(单张, 冷)", &mut ocr_ms);
}

/// 只做 detector 的 letterbox 部分，量化它占总耗时的比例
fn letterbox_only(img: &RgbImage) -> Vec<f32> {
    const SIDE: usize = 512;
    let scale = (SIDE as f32 / img.width as f32).min(SIDE as f32 / img.height as f32);
    let nw = ((img.width as f32 * scale).round() as usize).clamp(1, SIDE);
    let nh = ((img.height as f32 * scale).round() as usize).clamp(1, SIDE);
    let (pad_x, pad_y) = ((SIDE - nw) / 2, (SIDE - nh) / 2);
    let fill = 32.0 / 255.0;
    let mut chw = vec![fill; 3 * SIDE * SIDE];
    let (iw, ih) = (img.width as usize, img.height as usize);
    for y in 0..nh {
        let sy = (y as f32 + 0.5) / scale - 0.5;
        let y0 = sy.floor().max(0.0) as usize;
        let y1 = (y0 + 1).min(ih - 1);
        let fy = (sy - y0 as f32).clamp(0.0, 1.0);
        for x in 0..nw {
            let sx = (x as f32 + 0.5) / scale - 0.5;
            let x0 = sx.floor().max(0.0) as usize;
            let x1 = (x0 + 1).min(iw - 1);
            let fx = (sx - x0 as f32).clamp(0.0, 1.0);
            let di = (y + pad_y) * SIDE + (x + pad_x);
            for c in 0..3 {
                let p00 = img.data[(y0 * iw + x0) * 3 + c] as f32;
                let p10 = img.data[(y0 * iw + x1) * 3 + c] as f32;
                let p01 = img.data[(y1 * iw + x0) * 3 + c] as f32;
                let p11 = img.data[(y1 * iw + x1) * 3 + c] as f32;
                let v = p00 * (1.0 - fx) * (1.0 - fy) + p10 * fx * (1.0 - fy) + p01 * (1.0 - fx) * fy + p11 * fx * fy;
                chw[c * SIDE * SIDE + di] = v / 255.0;
            }
        }
    }
    chw
}
