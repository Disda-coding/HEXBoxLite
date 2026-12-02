//! 选人界面的英雄列表 OCR 探测（5 个候选英雄）。
//!
//! 客户端选人界面以 1280×720 为基准，左侧列表 5 行，行高 79，首行文字框 (103,106,210,24)。
//! 这里先做离线验证：给一张截图，按比例缩放后逐行 OCR，再用英雄目录匹配并打印胜率。

use crate::catalog::Catalog;
use crate::ocr::OcrEngine;
use crate::preprocess::preprocess;
use anyhow::{anyhow, Context, Result};
use std::path::Path;

/// 1280×720 基准下的 5 个英雄名框（行距 79，文字实际占据 y 113~137）
pub const HERO_RECTS_1280: [(i32, i32, i32, i32); 5] = [
    (100, 113, 220, 26),
    (100, 192, 220, 26),
    (100, 271, 220, 26),
    (100, 350, 220, 26),
    (100, 429, 220, 26),
];

/// 选人界面里一行英雄的信息（已匹配到目录）
#[derive(Clone, Debug, serde::Serialize)]
pub struct HeroEntry {
    pub idx: usize,
    pub text: String,
    pub conf: f64,
    pub name: String,
    pub title: String,
    pub wr: f64,
    pub tier: String,
}

/// 在屏幕上按 1280 基准坐标逐行截图 + OCR + 匹配，返回命中的英雄行。
pub fn detect_at(engine: &mut OcrEngine, cat: &Catalog, ox: i32, oy: i32, scale: f64) -> Vec<HeroEntry> {
    let mut out = Vec::new();
    for (i, (x, y, w, h)) in HERO_RECTS_1280.iter().enumerate() {
        let rx = ox + (*x as f64 * scale).round() as i32;
        let ry = oy + (*y as f64 * scale).round() as i32;
        let rw = (*w as f64 * scale).round() as i32;
        let rh = (*h as f64 * scale).round() as i32;
        let img = match crate::capture::capture_rect(rx, ry, rw, rh) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let p = preprocess(&img, None);
        let r = match engine.recognize(&p) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let text = r.text.trim().to_string();
        if text.chars().count() < 3 {
            continue;
        }
        if let Some(id) = cat.search_hero(&text) {
            if let Some(&idx) = cat.champ_by_id.get(&id) {
                let c = &cat.champions[idx];
                out.push(HeroEntry {
                    idx: i,
                    text,
                    conf: r.confidence,
                    name: c.name.clone(),
                    title: c.title.clone(),
                    wr: c.wr,
                    tier: c.tier.clone().unwrap_or_default(),
                });
            }
        }
    }
    out
}

pub fn run(args: &[String]) -> Result<()> {
    let img_path = args
        .iter()
        .position(|a| a == "--heroes-image")
        .and_then(|i| args.get(i + 1))
        .map(|s| std::path::PathBuf::from(s))
        .context("缺少 --heroes-image <截图路径>")?;

    let dir = crate::config::data_dir();
    let cat = Catalog::load(&dir).with_context(|| format!("读取目录失败: {}", dir.display()))?;
    let model = crate::config::resolve_model("PP-OCRv5_mobile_rec.onnx").context("找不到识别模型")?;
    let keys = crate::config::resolve_model("PP-OCRv5_mobile_rec_keys.txt").context("找不到字典")?;
    let dll = crate::config::resolve_ort_dll();
    let mut eng = OcrEngine::new(&model, &keys, dll.as_deref())?;

    let img = image::open(&img_path).with_context(|| format!("读取 {} 失败", img_path.display()))?.to_rgb8();
    let (w, h) = img.dimensions();
    let s = w as f64 / 1280.0;
    println!("图片 {}×{}，缩放基准 {:.3}", w, h, s);

    let mut hit = 0;
    for (i, (x, y, rw, rh)) in HERO_RECTS_1280.iter().enumerate() {
        let rx = (*x as f64 * s).round() as u32;
        let ry = (*y as f64 * s).round() as u32;
        let rww = (*rw as f64 * s).round() as u32;
        let rhh = (*rh as f64 * s).round() as u32;
        let crop = image::imageops::crop_imm(&img, rx, ry, rww.min(w - rx), rhh.min(h - ry)).to_image();
        let rgb = crate::capture::RgbImage { width: crop.width(), height: crop.height(), data: crop.into_raw() };
        let p = preprocess(&rgb, None);
        let r = eng.recognize(&p)?;
        let text = r.text.trim().to_string();
        let hero = cat.search_hero(&text);
        let info = hero.map(|id| {
            let idx = *cat.champ_by_id.get(&id).unwrap();
            let c = &cat.champions[idx];
            format!("{} / {} 胜率 {:.1}% {}", c.name, c.title, c.wr * 100.0, c.tier.clone().unwrap_or_default())
        });
        if hero.is_some() {
            hit += 1;
        }
        println!("  行{} 「{}」 conf={:.2} → {}", i, text, r.confidence, info.unwrap_or_else(|| "未匹配".into()));
    }
    println!("命中 {}/5", hit);
    if hit == 0 {
        return Err(anyhow!("一个都没认出来，坐标可能需要调整"));
    }
    Ok(())
}

pub fn _unused(_p: &Path) {}
