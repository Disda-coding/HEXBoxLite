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
    /// 逐帧 log-softmax 概率 (T, C)，供 CTC 目录打分用（T×C 个 f32，约 30×7000）
    pub logp: Vec<f32>,
    pub classes: usize,
}

pub struct OcrEngine {
    session: Session,
    keys: Vec<String>,
    input_name: String,
}

/// 推理线程数：竞品边车在 16 线程机器上实测「3 张一批：1 线程 37ms 墙钟 / 36ms CPU，
/// 4 线程 14ms / 46ms」—— 线程越多答得越快但抢游戏的 CPU 越多。
/// 单张串行时 2 线程是墙钟/CPU 的平衡点；超过 4 线程后 MLAS 的线程池同步开销反超收益。
pub const OCR_INTRA_THREADS: usize = 2;
pub const DETECTOR_INTRA_THREADS: usize = 2;

impl OcrEngine {
    pub fn new(model: &Path, keys_file: &Path, ort_dll: Option<&Path>) -> Result<Self> {
        Self::with_threads(model, keys_file, ort_dll, OCR_INTRA_THREADS)
    }

    /// 指定 intra-op 线程数构建（基准测试用；主程序走 [`Self::new`]）
    pub fn with_threads(model: &Path, keys_file: &Path, ort_dll: Option<&Path>, threads: usize) -> Result<Self> {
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
        // 不限线程数时 ort 默认用满全部逻辑核心：在 20 线程机器上 OCR 一次会拉起 20 个
        // 工作线程和游戏抢核，墙钟反而被线程池同步拖慢（实测单张 38ms）。
        let session = Session::builder()
            .context("创建 SessionBuilder 失败")?
            .with_intra_threads(threads.max(1))
            .context("设置 OCR 线程数失败")?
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

    /// 字典（类别 i+1 对应第 i 行，类别 0 是 blank），供 CTC 目录编码用
    pub fn keys(&self) -> &[String] {
        &self.keys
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

        // PP-OCRv5 的 rec 输出已经是 softmax 概率（每行和≈1、全部非负）。
        // 不能再做一次 softmax：二次 softmax 会把 0.99 压成 0.02，置信度全归零、CTC 全废。
        // 这里先判断行和，是概率就直接取 log；否则（裸 logits）才做 log-softmax。
        let mut logp = Vec::with_capacity(steps * classes);
        let mut text = String::new();
        let mut confs: Vec<f32> = vec![];
        let mut last: Option<usize> = None;
        for t in 0..steps {
            let row = &data[t * classes..(t + 1) * classes];
            let (mut best, mut best_v) = (0usize, f32::NEG_INFINITY);
            let mut row_sum = 0f32;
            for (c, &v) in row.iter().enumerate() {
                if v > best_v {
                    best_v = v;
                    best = c;
                }
                row_sum += v;
            }
            let is_prob = row_sum > 0.5 && row_sum < 1.5 && best_v >= 0.0 && best_v <= 1.0;
            let lse = if is_prob { 0.0 } else { best_v + row.iter().map(|&u| (u - best_v).exp()).sum::<f32>().ln() };
            for &v in row.iter() {
                logp.push(if is_prob { v.max(1e-12).ln() } else { v - lse });
            }
            let is_blank = blank_at_zero && best == 0;
            let prob = logp[t * classes + best].exp();
            if !is_blank && Some(best) != last {
                let idx = if blank_at_zero { best - 1 } else { best };
                if let Some(k) = self.keys.get(idx) {
                    text.push_str(k);
                    confs.push(prob);
                }
            }
            last = Some(best);
        }
        let confidence = if confs.is_empty() { 0.0 } else { confs.iter().map(|&c| c as f64).sum::<f64>() / confs.len() as f64 };
        Ok(OcrResult { text, confidence, elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0, logp, classes })
    }
}
