//! PP-OCRv5 识别模型推理（onnxruntime 动态加载）+ CTC 贪心解码。
use crate::preprocess::Preprocessed;
use anyhow::{anyhow, Context, Result};
use ort::session::Session;
use ort::value::Tensor;
use std::path::Path;

pub struct OcrResult {
    pub text: String,
    pub confidence: f64,
    pub elapsed_ms: f64,
}

pub struct OcrEngine {
    session: Session,
    keys: Vec<String>,
    input_name: String,
}

impl OcrEngine {
    pub fn new(model: &Path, keys_file: &Path, ort_dll: Option<&Path>) -> Result<Self> {
        match ort_dll {
            Some(p) => {
                ort::init_from(p.to_string_lossy().to_string())
                    .commit()
                    .with_context(|| format!("加载 onnxruntime 动态库失败: {}", p.display()))?;
            }
            None => {
                ort::init().commit().context("初始化 onnxruntime 失败")?;
            }
        }
        let session = Session::builder()
            .context("创建 SessionBuilder 失败")?
            .commit_from_file(model)
            .with_context(|| format!("加载 ONNX 模型失败: {}", model.display()))?;
        let keys: Vec<String> = std::fs::read_to_string(keys_file)
            .with_context(|| format!("读取字典失败: {}", keys_file.display()))?
            .split('\n')
            .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
            .collect();
        let mut keys = keys;
        if keys.last().map(|s| s.is_empty()).unwrap_or(false) {
            keys.pop();
        }
        let input_name = session.inputs[0].name.clone();
        log::info!(
            "OCR 模型加载完成: 输出 {:?} / 输入 {:?} / 字典 {} 行",
            session.outputs[0],
            session.inputs[0],
            keys.len()
        );
        println!("模型输入 {:?} 输出 {:?}", session.inputs[0].input_type, session.outputs[0].output_type);
        Ok(Self { session, keys, input_name })
    }

    pub fn keys_len(&self) -> usize {
        self.keys.len()
    }

    /// 调试：返回每一步的 argmax 类别号与概率（未解码）
    pub fn recognize_raw(&mut self, p: &Preprocessed) -> Result<Vec<(usize, f32)>> {
        let tensor = Tensor::from_array((vec![1usize, 3, p.height as usize, p.width as usize], p.chw.clone()))
            .map_err(|e| anyhow!("构造输入张量失败: {}", e))?;
        let in_name = self.input_name.as_str();
        let outputs = self.session.run(ort::inputs![in_name => tensor]).map_err(|e| anyhow!("模型推理失败: {}", e))?;
        let (shape, data) = outputs[0].try_extract_tensor::<f32>().map_err(|e| anyhow!("提取输出失败: {}", e))?;
        let steps = shape[1] as usize;
        let classes = shape[2] as usize;
        let mut out = vec![];
        for t in 0..steps {
            let row = &data[t * classes..(t + 1) * classes];
            let (bi, bv) = row.iter().enumerate().fold((0usize, f32::NEG_INFINITY), |(bi, bv), (c, &v)| if v > bv { (c, v) } else { (bi, bv) });
            out.push((bi, bv));
        }
        Ok(out)
    }

    pub fn recognize(&mut self, p: &Preprocessed) -> Result<OcrResult> {
        let t0 = std::time::Instant::now();
        let tensor = Tensor::from_array((vec![1usize, 3, p.height as usize, p.width as usize], p.chw.clone()))
            .map_err(|e| anyhow!("构造输入张量失败: {}", e))?;
        let in_name = self.input_name.as_str();
        let outputs = self
            .session
            .run(ort::inputs![in_name => tensor])
            .map_err(|e| anyhow!("模型推理失败: {}", e))?;
        let (shape, data) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| anyhow!("提取输出失败: {}", e))?;
        if shape.len() != 3 || shape[0] != 1 {
            return Err(anyhow!("输出维度异常: {:?}", shape));
        }
        let steps = shape[1] as usize;
        let classes = shape[2] as usize;
        // PaddleOCR CTC 字符表 = [blank] + 字典 + 可选的末尾空格：类别数比字典多 1 或 2，类别 0 为 blank
        let blank_at_zero = classes == self.keys.len() + 1 || classes == self.keys.len() + 2;

        let mut text = String::new();
        let mut confs: Vec<f32> = vec![];
        let mut last: Option<usize> = None;
        for t in 0..steps {
            let row = &data[t * classes..(t + 1) * classes];
            let mut best = 0usize;
            let mut best_v = f32::NEG_INFINITY;
            let mut row_sum = 0f32;
            let mut row_max = f32::NEG_INFINITY;
            for (c, &v) in row.iter().enumerate() {
                if v > best_v {
                    best_v = v;
                    best = c;
                }
                row_sum += v;
                if v > row_max {
                    row_max = v;
                }
            }
            let is_blank = if blank_at_zero { best == 0 } else { false };
            if !is_blank && Some(best) != last {
                // 输出若已经是 softmax（整行和≈1 且最大值≤1）则直接取概率，否则做 softmax
                let prob = if (row_sum - 1.0).abs() < 0.05 && row_max <= 1.0 {
                    best_v
                } else {
                    let mut sum = 0f32;
                    for &v in row {
                        sum += (v - best_v).exp();
                    }
                    1.0 / sum
                };
                let idx = if blank_at_zero { best - 1 } else { best };
                if let Some(k) = self.keys.get(idx) {
                    text.push_str(k);
                    confs.push(prob);
                }
            }
            last = Some(best);
        }
        let confidence = if confs.is_empty() { 0.0 } else { confs.iter().map(|&c| c as f64).sum::<f64>() / confs.len() as f64 };
        Ok(OcrResult { text, confidence, elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0 })
    }
}
