//! 探测 HexBox 的 own-card-detector.onnx（卡牌中心点检测）能否直接复用。
//!
//! 只读本地已安装的模型文件，用于评估「用检测器替代硬编码坐标」的可行性：
//! 输入 1×3×512×512 RGB（letterbox），输出 centre_logits / box_logits，stride 8。

use crate::config;
use anyhow::{anyhow, Context, Result};
use ort::session::Session;
use ort::value::Tensor;
use std::path::Path;

fn topk(shape: &[i64], data: &[f32], k: usize) -> Vec<(f32, usize, usize)> {
    // 支持 [1,1,H,W] / [1,H,W] / [1,C,H,W]
    let (h, w) = match shape.len() {
        4 => (shape[2] as usize, shape[3] as usize),
        3 => (shape[1] as usize, shape[2] as usize),
        _ => (0, 0),
    };
    if h == 0 || w == 0 || data.len() < h * w {
        return vec![];
    }
    let plane = &data[data.len() - h * w..];
    let mut idx: Vec<usize> = (0..h * w).collect();
    idx.sort_by(|&a, &b| plane[b].partial_cmp(&plane[a]).unwrap_or(std::cmp::Ordering::Equal));
    let mut out = vec![];
    for &i in idx.iter().take(k * 40) {
        let (y, x) = (i / w, i % w);
        // 简单 NMS：跟已选点太近就跳过
        if out.iter().any(|&(_, oy, ox): &(f32, usize, usize)| (oy as i32 - y as i32).abs() <= 2 && (ox as i32 - x as i32).abs() <= 2) {
            continue;
        }
        out.push((plane[i], y, x));
        if out.len() >= k {
            break;
        }
    }
    out
}

/// 验证「检测中心 → 裁标题框 → OCR」这条链路
pub fn run_ocr(args: &[String]) -> Result<()> {
    let img_path = args
        .iter()
        .position(|a| a == "--detect-ocr")
        .and_then(|i| args.get(i + 1))
        .map(|s| std::path::PathBuf::from(s))
        .context("缺少 --detect-ocr <截图路径>")?;
    let model = crate::locator::default_model().context("找不到 own-card-detector.onnx")?;
    let dll = config::resolve_ort_dll();
    let mut det = crate::locator::Detector::open(&model, dll.as_deref())?;

    let img = image::open(&img_path)?.to_rgb8();
    let (w, h) = img.dimensions();
    let full = crate::capture::RgbImage { width: w, height: h, data: img.into_raw() };
    let t0 = std::time::Instant::now();
    let cs = det.centers(&full)?;
    println!("检测 {} 个中心，用时 {:.1} ms", cs.len(), t0.elapsed().as_secs_f64() * 1000.0);
    for (i, (x, y, v)) in cs.iter().enumerate() {
        println!("  中心{} ({:.0},{:.0}) score={:.2}", i, x, y, v);
    }

    let cat = crate::catalog::Catalog::load(&config::data_dir()).context("读取目录失败")?;
    let m = config::resolve_model("PP-OCRv5_mobile_rec.onnx").context("找不到识别模型")?;
    let k = config::resolve_model("PP-OCRv5_mobile_rec_keys.txt").context("找不到字典")?;
    let mut eng = crate::ocr::OcrEngine::new(&m, &k, dll.as_deref())?;

    let fw = 400i32;
    let fh = 72i32;
    // 跟正式流程同一套挑卡逻辑，避免「探测看着对、实机少一张」
    let row = crate::pipeline::cluster_offer_row(
        &cs.iter().map(|c| (c.0, c.1)).collect::<Vec<_>>(),
        h as f32,
    );
    let picked = crate::pipeline::pick_offer_row(&row, w as f32).unwrap_or_else(|| row.clone());
    println!(
        "同一行 {} 个点，按等距挑出 {} 张：{:?}",
        row.len(),
        picked.len(),
        picked.iter().map(|p| p.0 as i32).collect::<Vec<_>>()
    );
    for (i, (cx, cy)) in picked.iter().enumerate() {
        let x = (*cx as i32 - fw / 2).max(0);
        let y = (*cy as i32 - fh / 2).max(0);
        let rgb = crate::pipeline::grab_rect_of(&full, x, y, fw as u32, fh as u32)?;
        let p = crate::preprocess::preprocess(&rgb, None);
        let r = eng.recognize(&p)?;
        let text = r.text.trim().to_string();
        let hit = crate::matcher::match_augment(&text, r.confidence, &cat, 78.0)
            .map(|mm| cat.augments[mm.augment_index].name.clone());
        println!("  槽{} 框({},{}) 「{}」 conf={:.2} → {:?}", i, x, y, text, r.confidence, hit);
    }
    Ok(())
}

pub fn run(args: &[String]) -> Result<()> {
    let model = args
        .iter()
        .position(|a| a == "--detect")
        .and_then(|i| args.get(i + 1))
        .filter(|s| !s.starts_with("--"))
        .map(|s| std::path::PathBuf::from(s))
        .or_else(|| {
            let p = dirs::data_local_dir()?.join("HexBox").join("models").join("own-card-detector.onnx");
            p.exists().then_some(p)
        })
        .context("找不到 own-card-detector.onnx（可用 --detect <模型路径> 指定）")?;
    let img_path = args
        .iter()
        .position(|a| a == "--image")
        .and_then(|i| args.get(i + 1))
        .map(|s| std::path::PathBuf::from(s))
        .context("缺少 --image <截图路径>")?;

    if let Some(dll) = config::resolve_ort_dll() {
        ort::init_from(dll.to_string_lossy().to_string()).commit()?;
    } else {
        ort::init().commit()?;
    }
    let mut session = Session::builder()?.commit_from_file(&model).with_context(|| format!("加载 {} 失败", model.display()))?;
    println!("模型: {}", model.display());
    for i in &session.inputs {
        println!("  输入 {} {:?}", i.name, i.input_type);
    }
    for o in &session.outputs {
        println!("  输出 {} {:?}", o.name, o.output_type);
    }

    let img = image::open(&img_path).with_context(|| format!("读取 {} 失败", img_path.display()))?.to_rgb8();
    let (w, h) = img.dimensions();
    println!("图片: {} ({}×{})", img_path.display(), w, h);

    let side = 512usize;
    let small = image::imageops::resize(&img, side as u32, side as u32, image::imageops::FilterType::Triangle);
    let mut chw = vec![0f32; 3 * side * side];
    for (x, y, p) in small.enumerate_pixels() {
        let i = y as usize * side + x as usize;
        chw[i] = p[0] as f32 / 255.0;
        chw[side * side + i] = p[1] as f32 / 255.0;
        chw[2 * side * side + i] = p[2] as f32 / 255.0;
    }
    let tensor = Tensor::from_array((vec![1usize, 3, side, side], chw)).map_err(|e| anyhow!("构造输入失败: {}", e))?;
    let in_name = session.inputs[0].name.clone();
    let t0 = std::time::Instant::now();
    let outputs = session.run(ort::inputs![in_name.as_str() => tensor]).map_err(|e| anyhow!("推理失败: {}", e))?;
    println!("推理耗时 {:.1} ms，输出 {} 个", t0.elapsed().as_secs_f64() * 1000.0, outputs.len());

    for i in 0..outputs.len() {
        let (shape, data) = outputs[i].try_extract_tensor::<f32>().map_err(|e| anyhow!("提取输出 {} 失败: {}", i, e))?;
        let dims: Vec<i64> = shape.iter().copied().collect();
        println!("  输出[{}] shape={:?} 值域 {:.3}~{:.3}", i, dims, data.iter().cloned().fold(f32::INFINITY, f32::min), data.iter().cloned().fold(f32::NEG_INFINITY, f32::max));
        let peaks = topk(&dims, data, 3);
        let (gh, gw) = (dims[dims.len() - 2] as f32, dims[dims.len() - 1] as f32);
        for (v, y, x) in peaks {
            let ox = if gw > 0.0 { x as f32 / gw * w as f32 } else { 0.0 };
            let oy = if gh > 0.0 { y as f32 / gh * h as f32 } else { 0.0 };
            println!("    峰值 {:.3} @格子({},{}) → 原图({:.0},{:.0})", v, x, y, ox, oy);
        }
    }
    Ok(())
}
