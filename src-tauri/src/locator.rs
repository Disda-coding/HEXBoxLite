//! 卡牌中心定位：复用 HexBox 的 own-card-detector.onnx（512×512 输入，64×64 中心热图）。
//!
//! 用途：不再依赖「1080p 基准 × 缩放」的硬编码坐标，直接在当前画面里找三张卡的中心，
//! 再按中心裁标题条。检测器不存在时调用方回退到固定坐标。

use crate::capture::RgbImage;
use anyhow::{anyhow, Context, Result};
use ort::session::Session;
use ort::value::Tensor;
use std::path::{Path, PathBuf};

pub struct Detector {
    session: Session,
    input: String,
}

impl Detector {
    pub fn open(model: &Path, ort_dll: Option<&Path>) -> Result<Self> {
        match ort_dll {
            Some(p) => {
                ort::init_from(p.to_string_lossy().to_string()).commit().ok();
            }
            None => {
                let _ = ort::init().commit();
            }
        }
        let session = Session::builder()?
            .commit_from_file(model)
            .with_context(|| format!("加载卡牌检测模型失败: {}", model.display()))?;
        let input = session.inputs[0].name.clone();
        Ok(Self { session, input })
    }

    /// 在整屏图像里找卡牌中心，返回按 x 排序的最多 3 个点（图像坐标系）
    pub fn centers(&mut self, img: &RgbImage) -> Result<Vec<(f32, f32, f32)>> {
        let side = 512usize;
        // 最近邻缩放（比 Lanczos 快一个量级，热图定位够用）
        let mut chw = vec![0f32; 3 * side * side];
        let inv_x = img.width as f32 / side as f32;
        let inv_y = img.height as f32 / side as f32;
        for y in 0..side {
            let sy = ((y as f32 + 0.5) * inv_y) as usize;
            let sy = sy.min(img.height as usize - 1);
            for x in 0..side {
                let sx = ((x as f32 + 0.5) * inv_x) as usize;
                let sx = sx.min(img.width as usize - 1);
                let si = (sy * img.width as usize + sx) * 3;
                let di = y * side + x;
                chw[di] = img.data[si] as f32 / 255.0;
                chw[side * side + di] = img.data[si + 1] as f32 / 255.0;
                chw[2 * side * side + di] = img.data[si + 2] as f32 / 255.0;
            }
        }
        let tensor = Tensor::from_array((vec![1usize, 3, side, side], chw)).map_err(|e| anyhow!("构造输入失败: {}", e))?;
        let outs = self.session.run(ort::inputs![self.input.as_str() => tensor]).map_err(|e| anyhow!("检测推理失败: {}", e))?;
        let (shape, data) = outs[0].try_extract_tensor::<f32>().map_err(|e| anyhow!("提取热图失败: {}", e))?;
        let (gh, gw) = (shape[2] as usize, shape[3] as usize);
        let plane = &data[data.len() - gh * gw..];

        // 贪心取峰 + 半径 2 格的抑制
        let mut order: Vec<usize> = (0..gh * gw).collect();
        order.sort_by(|&a, &b| plane[b].partial_cmp(&plane[a]).unwrap_or(std::cmp::Ordering::Equal));
        let mut picked: Vec<(usize, usize, f32)> = vec![];
        for i in order {
            let (y, x) = (i / gw, i % gw);
            if picked.iter().any(|&(py, px, _)| (py as i32 - y as i32).abs() <= 6 && (px as i32 - x as i32).abs() <= 3) {
                continue;
            }
            picked.push((y, x, plane[i]));
            if picked.len() >= 3 {
                break;
            }
        }
        // 把格子坐标换成原图坐标；经验校正 +8/-11（检测热图中心相对标题框中心略偏左下）
        let fx = img.width as f32 / gw as f32;
        let fy = img.height as f32 / gh as f32;
        let mut out: Vec<(f32, f32, f32)> = picked
            .iter()
            .map(|&(y, x, v)| {
                let cx = (x as f32 + 0.5) * fx + 8.0;
                let cy = (y as f32 + 0.5) * fy - 11.0;
                (cx.min(img.width as f32), cy.max(0.0).min(img.height as f32), v)
            })
            .collect();
        out.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        Ok(out)
    }
}

/// 默认模型路径：本地已安装的 HexBox；也可用 HEXLITE_DETECTOR 指定
pub fn default_model() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("HEXLITE_DETECTOR") {
        let p = PathBuf::from(p);
        if p.exists() {
            return Some(p);
        }
    }
    if let Some(dir) = dirs::data_local_dir() {
        let p = dir.join("HexBox").join("models").join("own-card-detector.onnx");
        if p.exists() {
            return Some(p);
        }
    }
    let p = crate::config::data_dir_opt()?.join("own-card-detector.onnx");
    p.exists().then_some(p)
}
