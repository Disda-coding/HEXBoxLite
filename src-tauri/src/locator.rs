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
    /// centre_logits 在输出列表中的下标（box_logits 同尺寸，不能盲取最后一个）
    centre_idx: usize,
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
            .with_intra_threads(crate::ocr::DETECTOR_INTRA_THREADS)?
            .commit_from_file(model)
            .with_context(|| format!("加载卡牌检测模型失败: {}", model.display()))?;
        let input = session.inputs[0].name.clone();
        let centre_idx = session.outputs.iter().position(|o| o.name.contains("centre")).unwrap_or(0);
        Ok(Self { session, input, centre_idx })
    }

    /// 在整屏图像里找卡牌中心，返回按 x 排序的候选点（最多 12 个，已做 NMS）。
    ///
    /// 对齐竞品 `own-card-detector.json` 的推理参数：Pillow bilinear letterbox、
    /// padding 32、confidence 0.35、nmsIoU 0.5。返回多于 3 个候选，让调用方的
    /// 「等距三连」有机会剔除噪点；只取 top3 时一个噪点就会把真卡挤掉。
    pub fn centers(&mut self, img: &RgbImage) -> Result<Vec<(f32, f32, f32)>> {
        const SIDE: usize = 512;
        const MAX_POINTS: usize = 12;
        const CONF: f32 = 0.35;

        // 1) bilinear letterbox：保持纵横比，灰底 32/255（竞品 padding=32）
        let scale = (SIDE as f32 / img.width as f32).min(SIDE as f32 / img.height as f32);
        let nw = ((img.width as f32 * scale).round() as usize).clamp(1, SIDE);
        let nh = ((img.height as f32 * scale).round() as usize).clamp(1, SIDE);
        let pad_x = (SIDE - nw) / 2;
        let pad_y = (SIDE - nh) / 2;
        let fill = 32.0 / 255.0;
        let mut chw = vec![fill; 3 * SIDE * SIDE];
        let iw = img.width as usize;
        let ih = img.height as usize;
        // x 方向的采样坐标与 y 无关：预计算一次，内层只做 y 方向插值。
        // 旧实现对每个像素都重算 sx/x0/x1/fx，1440p 整窗 147K 像素 × 3 通道里
        // 超过一半的浮点运算都花在重复算这 4 个量上（实测 letterbox 占检测器 13/42ms）。
        let mut xs = vec![(0usize, 0usize, 0f32); nw];
        for x in 0..nw {
            let sx = (x as f32 + 0.5) / scale - 0.5;
            let x0 = sx.floor().max(0.0) as usize;
            let x1 = (x0 + 1).min(iw - 1);
            let fx = (sx - x0 as f32).clamp(0.0, 1.0);
            xs[x] = (x0, x1, fx);
        }
        for y in 0..nh {
            let sy = (y as f32 + 0.5) / scale - 0.5;
            let y0 = sy.floor().max(0.0) as usize;
            let y1 = (y0 + 1).min(ih - 1);
            let fy = (sy - y0 as f32).clamp(0.0, 1.0);
            let gy = 1.0 - fy;
            let row0 = y0 * iw;
            let row1 = y1 * iw;
            let di0 = (y + pad_y) * SIDE + pad_x;
            for x in 0..nw {
                let (x0, x1, fx) = xs[x];
                let gx = 1.0 - fx;
                let di = di0 + x;
                let i00 = (row0 + x0) * 3;
                let i10 = (row0 + x1) * 3;
                let i01 = (row1 + x0) * 3;
                let i11 = (row1 + x1) * 3;
                let (w00, w10, w01, w11) = (gx * gy, fx * gy, gx * fy, fx * fy);
                for c in 0..3 {
                    let v = img.data[i00 + c] as f32 * w00
                        + img.data[i10 + c] as f32 * w10
                        + img.data[i01 + c] as f32 * w01
                        + img.data[i11 + c] as f32 * w11;
                    chw[c * SIDE * SIDE + di] = v / 255.0;
                }
            }
        }

        let tensor = Tensor::from_array((vec![1usize, 3, SIDE, SIDE], chw)).map_err(|e| anyhow!("构造输入失败: {}", e))?;
        let outs = self.session.run(ort::inputs![self.input.as_str() => tensor]).map_err(|e| anyhow!("检测推理失败: {}", e))?;
        // 2) 明确取 centre_logits：box_logits 也是同一尺寸，盲取最后一个输出会读错热图
        let (shape, data) = outs[self.centre_idx]
            .try_extract_tensor::<f32>()
            .map_err(|e| anyhow!("提取热图失败: {}", e))?;
        let (gh, gw) = match shape.len() {
            4 => (shape[2] as usize, shape[3] as usize),
            3 => (shape[1] as usize, shape[2] as usize),
            _ => return Err(anyhow!("热图维度异常: {:?}", shape)),
        };
        let plane = &data[data.len() - gh * gw..];

        // logits -> 0~1；若模型已输出概率则直接使用
        let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
        for &v in plane {
            lo = lo.min(v);
            hi = hi.max(v);
        }
        let already_prob = lo >= 0.0 && hi <= 1.0;
        let conf = |v: f32| if already_prob { v } else { 1.0 / (1.0 + (-v).exp()) };

        // 3) 过阈值的峰 + NMS，最多 12 个候选
        let mut order: Vec<usize> = (0..gh * gw).collect();
        order.sort_by(|&a, &b| plane[b].partial_cmp(&plane[a]).unwrap_or(std::cmp::Ordering::Equal));
        let mut picked: Vec<(usize, usize, f32)> = vec![];
        for i in order {
            let (y, x) = (i / gw, i % gw);
            let s = conf(plane[i]);
            if s < CONF {
                break;
            }
            // 同一张卡可能在标题/插画各出一个峰：按格子距离抑制（x 6 格≈半张卡宽）
            if picked.iter().any(|&(py, px, _)| (py as i32 - y as i32).abs() <= 4 && (px as i32 - x as i32).abs() <= 6) {
                continue;
            }
            picked.push((y, x, s));
            if picked.len() >= MAX_POINTS {
                break;
            }
        }

        // 4) 反 letterbox：格子中心 -> 512 画布 -> 原图
        let cell = SIDE as f32 / gw as f32;
        let mut out: Vec<(f32, f32, f32)> = picked
            .iter()
            .map(|&(y, x, v)| {
                let cx = ((x as f32 + 0.5) * cell - pad_x as f32) / scale;
                let cy = ((y as f32 + 0.5) * cell - pad_y as f32) / scale;
                (cx.clamp(0.0, img.width as f32), cy.clamp(0.0, img.height as f32), v)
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
