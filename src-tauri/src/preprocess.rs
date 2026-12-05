//! OCR 预处理：裁剪图 → 灰度 → 自动对比度 → （亮字暗底时）反色 → 缩放到模型高度 48。
use crate::capture::RgbImage;

pub const MODEL_HEIGHT: u32 = 48;
pub const MAX_WIDTH: u32 = 640;

/// 预处理结果：3×48×W 的 f32 CHW（已归一到 [-1,1]）
pub struct Preprocessed {
    pub width: u32,
    pub height: u32,
    pub chw: Vec<f32>,
    /// 原图灰度均值（用于诊断）
    pub mean: f32,
    /// 是否发生了反色
    pub inverted: bool,
    pub gray_preview: Vec<u8>,
}

pub fn preprocess(img: &RgbImage, force_invert: Option<bool>) -> Preprocessed {
    let w = img.width as usize;
    let h = img.height as usize;
    let mut gray = vec![0u8; w * h];
    for i in 0..w * h {
        let p = &img.data[i * 3..i * 3 + 3];
        gray[i] = ((p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114) / 1000) as u8;
    }

    // 百分位对比度拉伸（2%~98%）
    let mut hist = [0u32; 256];
    for &g in &gray {
        hist[g as usize] += 1;
    }
    let total = (w * h) as u32;
    let mut lo = 0;
    let mut hi = 255;
    let mut acc = 0;
    for v in 0..256 {
        acc += hist[v];
        if acc as f32 / total as f32 >= 0.02 {
            lo = v as u8;
            break;
        }
    }
    let mut acc = 0;
    for v in (0..256).rev() {
        acc += hist[v];
        if acc as f32 / total as f32 >= 0.02 {
            hi = v as u8;
            break;
        }
    }
    let mean = gray.iter().map(|&g| g as f32).sum::<f32>() / total as f32;
    let invert = force_invert.unwrap_or(mean < 128.0);
    let range = (hi - lo).max(1) as f32;
    let mut norm = vec![0u8; w * h];
    for i in 0..w * h {
        let mut v = ((gray[i] as i32 - lo as i32) as f32 / range * 255.0).clamp(0.0, 255.0);
        if invert {
            v = 255.0 - v;
        }
        norm[i] = v as u8;
    }

    // 缩放到高度 48，宽度按比例（限制最大宽度）。
    // 用 Triangle（双线性）而不是 Lanczos3：竞品对齐 PillOW bilinear，三张卡实测
    // Lanczos3 的 6 次采样在 48px 高的小图上收益为零，却是预处理里最贵的一步。
    let target_w = ((w as f32 * MODEL_HEIGHT as f32 / h as f32).round() as u32).clamp(32, MAX_WIDTH);
    let src = image::GrayImage::from_raw(img.width, img.height, norm.clone()).expect("灰度缓冲尺寸一致");
    let resized = image::imageops::resize(&src, target_w, MODEL_HEIGHT, image::imageops::FilterType::Triangle);

    let mut chw = vec![0f32; (3 * MODEL_HEIGHT * target_w) as usize];
    let plane = (MODEL_HEIGHT * target_w) as usize;
    for (idx, p) in resized.pixels().enumerate() {
        let v = (p.0[0] as f32 / 255.0 - 0.5) / 0.5; // PP-OCR 标准：/255 后 (x-0.5)/0.5
        chw[idx] = v;
        chw[plane + idx] = v;
        chw[2 * plane + idx] = v;
    }

    Preprocessed { width: target_w, height: MODEL_HEIGHT, chw, mean, inverted: invert, gray_preview: resized.into_raw() }
}
