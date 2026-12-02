//! 离线自检：用系统字体渲染符文名 → 预处理 → PP-OCRv5 → 模糊匹配，打印识别准确率。
//! 用途：不进游戏也能验证 OCR 链路、模型输入归一化与解码是否正确。
use crate::capture::RgbImage;
use crate::matcher::match_augment;
use crate::ocr::OcrEngine;
use crate::preprocess::preprocess;
use anyhow::{Context, Result};
use ab_glyph::{Font, ScaleFont};
use std::path::Path;

const SAMPLES: &[&str] = &[
    "亮出你的剑", "风语者的祝福", "男爵之手", "艾卡西亚的陷落", "科学狂人", "史莱姆时间", "叠角龙", "迷人蝴蝶",
    "逃跑计划", "装甲冲击", "喂呜喂呜", "回归基本功", "咏叹奏鸣", "鼓声暴起 低音轰鸣", "保持坚定", "蓝色屏障",
    "命运之武器", "终极九头蛇", "灵魄炸弹", "坦克引擎", "巨人杀手", "升级：献祭", "大力", "侵蚀", "最终形态",
    "质变：混沌", "三重射击", "热舞怪兽", "死亡之环", "星界躯体", "活力焕发", "防护面纱", "虚幻武器", "狙神飞星",
    "属性叠属性叠属性！", "升级：死亡之舞", "珠光手镯", "物理转魔法", "易损", "升级：中娅", "仁慈打击", "双生火焰",
    "更万用的瞄准镜", "小小的额外帮助", "杀意翻涌", "点亮他们！", "质变：黄金阶", "火狐", "会心治疗", "回力OK镖",
];

pub fn run() -> Result<()> {
    println!("== HexLite OCR 自检 ==");
    let model = crate::config::resolve_model("PP-OCRv5_mobile_rec.onnx").context("未找到 PP-OCRv5_mobile_rec.onnx")?;
    let keys = crate::config::resolve_model("PP-OCRv5_mobile_rec_keys.txt").context("未找到字典文件")?;
    let dll = crate::config::resolve_ort_dll();
    println!("模型: {}\n字典: {}\nORT: {}", model.display(), keys.display(), dll.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "(系统)".into()));
    let mut engine = OcrEngine::new(&model, &keys, dll.as_deref())?;
    println!("字典行数: {}", engine.keys_len());

    let font_path = Path::new("C:\\Windows\\Fonts\\msyh.ttc");
    let font_bytes = std::fs::read(font_path).with_context(|| format!("读取字体失败: {}", font_path.display()))?;
    let font = ab_glyph::FontArc::try_from_vec(font_bytes).context("解析字体失败")?;

    // 构建临时目录
    let mut cat = crate::catalog::Catalog::default();
    cat.augments = SAMPLES.iter().enumerate().map(|(i, n)| crate::catalog::Augment { id: i as u64 + 1, name: n.to_string(), ..Default::default() }).collect();
    cat.finalize();

    // 基准尺寸：1440p 下 347×63；再测 1080p 下 260×47
    for (w, h, px) in [(347u32, 63u32, 24.0f32), (260, 47, 18.0)] {
        let mut ok = 0usize;
        let mut total_ms = 0f64;
        for name in SAMPLES {
            let img = render_text(&font, name, w, h, px, (240, 196, 96));
            let p = preprocess(&img, None);
            // 保存前 3 张的渲染图与预处理图供人工核对（exe 同级 selftest_debug/）
            if ok == 0 && *name == SAMPLES[0] {
                if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("selftest_debug"))) {
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = crate::pipeline::save_rgb_png(&img, &dir.join(format!("render_{}x{}.png", w, h)));
                    let _ = crate::pipeline::save_gray_png(&p.gray_preview, p.width, p.height, &dir.join(format!("pre_{}x{}.png", w, h)));
                }
            }
            let r = engine.recognize(&p)?;
            total_ms += r.elapsed_ms;
            let m = match_augment(r.text.trim(), r.confidence, &cat, 78.0);
            let hit = m.as_ref().map(|m| m.augment_index).map(|i| cat.augments[i].name == *name).unwrap_or(false);
            if hit {
                ok += 1;
            } else {
                println!("  [{}x{}] MISS 期望「{}」 识别「{}」 conf={:.2} match={:?}", w, h, name, r.text, r.confidence, m.as_ref().map(|m| (m.score, cat.augments[m.augment_index].name.clone())));
            }
        }
        println!("尺寸 {}×{} (字号 {}px): 命中 {}/{}  平均 {:.1} ms/张", w, h, px, ok, SAMPLES.len(), total_ms / SAMPLES.len() as f64);
    }

    // 暗色/亮色背景两种情形
    let img = render_text(&font, "亮出你的剑", 347, 63, 24.0, (60, 60, 60));
    let p = preprocess(&img, None);
    let r = engine.recognize(&p)?;
    println!("深色字浅底反色测试: 识别「{}」 conf={:.2} inverted={}", r.text, r.confidence, p.inverted);
    println!("== 自检结束 ==");
    Ok(())
}

fn render_text(font: &ab_glyph::FontArc, text: &str, w: u32, h: u32, px: f32, color: (u8, u8, u8)) -> RgbImage {
    let scaled = font.as_scaled(px);
    let ids: Vec<ab_glyph::GlyphId> = text.chars().map(|ch| scaled.glyph_id(ch)).collect();
    let width_total: f32 = ids.iter().map(|g| scaled.h_advance(*g)).sum();
    let start_x = (w as f32 - width_total) / 2.0;
    let ascent = scaled.ascent();
    let start_y = (h as f32 - scaled.height()) / 2.0 + ascent;
    let mut data = vec![14u8; (w * h * 3) as usize];
    // 背景
    for i in 0..(w * h) as usize {
        data[i * 3] = 12;
        data[i * 3 + 1] = 16;
        data[i * 3 + 2] = 26;
    }
    let mut x = start_x;
    for id in ids {
        let g = ab_glyph::Glyph { id, scale: px.into(), position: ab_glyph::point(x, start_y) };
        if let Some(og) = font.outline_glyph(g) {
            let b = og.px_bounds();
            og.draw(|gx, gy, c| {
                let px = (b.min.x as i32 + gx as i32).max(0) as u32;
                let py = (b.min.y as i32 + gy as i32).max(0) as u32;
                if px < w && py < h {
                    let idx = ((py * w + px) * 3) as usize;
                    let a = c;
                    for k in 0..3 {
                        let fgk = [color.0, color.1, color.2][k] as f32;
                        data[idx + k] = (data[idx + k] as f32 * (1.0 - a) + fgk * a) as u8;
                    }
                }
            });
        }
        x += scaled.h_advance(id);
    }
    RgbImage { width: w, height: h, data }
}
