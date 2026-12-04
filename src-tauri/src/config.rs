//! 运行时配置：设置文件、路径、屏幕预设。
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 游戏所在显示器索引（0 起）
    pub monitor_index: usize,
    /// 游戏客户端渲染分辨率（像素），用于把 1080p 基准坐标等比放大
    pub game_width: u32,
    pub game_height: u32,
    /// 手动覆盖：三选一界面的三个符文名矩形（物理像素，显示器坐标）。为空则用预设换算
    pub custom_rects: Option<Vec<Rect>>,
    /// 轮询间隔（毫秒）
    pub poll_interval_ms: u64,
    /// 模糊匹配阈值 0~100
    pub match_cutoff: f64,
    /// 多帧确认门槛：累计置信度 0~1，对齐竞品 CATALOGUE_CONFIRM_MIN_CONFIDENCE
    pub confirm_min_confidence: f64,
    /// 首次确认至少要观测到几帧（手动「现在截一张」强制为 1）
    pub confirm_min_frames: u32,
    /// 是否启用 LCU 自动识别当前英雄
    pub lcu_enabled: bool,
    /// 手动指定英雄 id：自动识别（live/LCU）拿不到时兜底；控制台账本仍可手选优先浏览
    pub manual_hero_id: Option<u64>,
    /// 叠加层位置偏移（像素）
    pub overlay_offset_y: i32,
    /// 叠加层缩放
    pub overlay_scale: f64,
    /// 出装窗被用户拖走后记住的位置偏移（物理像素，相对自动贴位基准）
    pub gear_offset_x: i32,
    pub gear_offset_y: i32,
    /// 用户是否已经把出装窗拖到自定义位置：true 后彻底停用自动贴位，
    /// 只按最后一次拖动留下的绝对坐标显示（不再跟随游戏窗口/分辨率变化）。
    pub gear_pinned: bool,
    /// 用户最后一次拖到的绝对位置（物理像素），gear_pinned 为 true 时生效
    pub gear_pos_x: i32,
    pub gear_pos_y: i32,
    /// 调试：保存裁剪图到目录
    pub debug_dir: Option<PathBuf>,
    /// 用卡牌检测器自动定位三张卡（本机有 own-card-detector.onnx 时生效），关闭则用固定坐标
    pub use_detector: bool,
    /// 抓屏方式：wgc（默认，WGC 为主、失败自动退 GDI）/ auto（GDI 为主，纯黑帧转 WGC）/ gdi
    pub capture_backend: String,
    /// 老配置里 capture_backend 的默认值是 auto（GDI 为主）。这个标记只用于
    /// 把那次「旧默认」一次性迁到新的 WGC 默认，用户自己选过的值不会被反复覆盖。
    pub capture_backend_v2: bool,
    /// 三选一判定失败时，把三张裁剪图和整屏存到 debug 目录（排障用）
    pub dump_offer_crops: bool,
    /// 更新清单地址（默认指向 GitHub Release 的 latest.json，留空即用默认）
    pub update_url: String,
    /// 启动时悄悄查一次更新
    pub update_auto_check: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            monitor_index: 0,
            game_width: 2560,
            game_height: 1440,
            custom_rects: None,
            poll_interval_ms: 300,
            match_cutoff: 78.0,
            confirm_min_confidence: crate::stability::CATALOGUE_CONFIRM_MIN_CONFIDENCE,
            confirm_min_frames: 2,
            lcu_enabled: true,
            manual_hero_id: None,
            overlay_offset_y: 24,
            overlay_scale: 1.0,
            gear_offset_x: 0,
            gear_offset_y: 0,
            gear_pinned: false,
            gear_pos_x: 0,
            gear_pos_y: 0,
            debug_dir: None,
            use_detector: true,
            capture_backend: "wgc".into(),
            capture_backend_v2: true,
            dump_offer_crops: true,
            update_url: crate::update::MANIFEST_URL_DEFAULT.to_string(),
            update_auto_check: true,
        }
    }
}

impl Settings {
    pub fn file_path() -> Result<PathBuf> {
        Ok(paths()?.join("settings.json"))
    }

    pub fn load() -> Result<Self> {
        let p = Self::file_path()?;
        if !p.exists() {
            let s = Self::default();
            s.save()?;
            return Ok(s);
        }
        let txt = std::fs::read_to_string(&p).with_context(|| format!("读取设置失败: {}", p.display()))?;
        let mut s: Self = serde_json::from_str(&txt).unwrap_or_default();
        // 一次性迁移：老版本的「auto」就是默认值（GDI 为主，会整窗 BitBlt 卡游戏一帧）。
        // 新默认改成 WGC 后，把没动过这个选项的配置搬过来；迁移过就不再碰，
        // 用户之后自己选 auto / gdi 都会照原样保存。
        if !s.capture_backend_v2 {
            s.capture_backend_v2 = true;
            if s.capture_backend.trim().eq_ignore_ascii_case("auto") {
                s.capture_backend = "wgc".into();
            }
            let _ = s.save();
        }
        Ok(s)
    }

    pub fn save(&self) -> Result<()> {
        let p = Self::file_path()?;
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&p, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }

    /// 三选一界面的三个符文名矩形（显示器物理坐标）
    pub fn augment_rects(&self) -> Vec<Rect> {
        if let Some(r) = &self.custom_rects {
            if r.len() == 3 {
                return r.clone();
            }
        }
        let s = self.game_height as f64 / 1080.0;
        BASE_RECTS
            .iter()
            .map(|r| Rect {
                x: (r.x as f64 * s).round() as i32,
                y: (r.y as f64 * s).round() as i32,
                width: (r.width as f64 * s).round() as i32,
                height: (r.height as f64 * s).round() as i32,
            })
            .collect()
    }
}

/// 1920×1080 下的基准矩形（来自 HexBox 预设，按分辨率等比缩放）
pub const BASE_RECTS: [Rect; 3] = [
    Rect { x: 462, y: 433, width: 260, height: 47 },
    Rect { x: 830, y: 433, width: 260, height: 47 },
    Rect { x: 1199, y: 433, width: 260, height: 47 },
];

pub fn app_dir() -> Result<PathBuf> {
    let base = dirs::data_local_dir().context("无法定位 LocalAppData")?;
    let dir = base.join("HexLite");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn paths() -> Result<PathBuf> {
    app_dir()
}

/// 数据目录（目录文件、缓存）
pub fn data_dir() -> PathBuf {
    let d = app_dir().map(|d| d.join("data")).unwrap_or_else(|_| PathBuf::from("data"));
    let _ = std::fs::create_dir_all(&d);
    d
}

/// 数据目录的只读版本（不创建目录，供别名表探测用）
pub fn data_dir_opt() -> Option<PathBuf> {
    app_dir().ok().map(|d| d.join("data"))
}

/// 模型目录：优先 exe 同级 models/，其次项目根 models/
pub fn resolve_model(name: &str) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(exe) = std::env::current_exe().ok().and_then(|p| std::path::absolute(p).ok()) {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("models").join(name));
            candidates.push(dir.join("../models").join(name));
            candidates.push(dir.join("../../models").join(name)); // target/debug → 项目根
            candidates.push(dir.join("../../../models").join(name)); // target/release → HexLite/models
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("models").join(name));
        candidates.push(cwd.join("../models").join(name));
    }
    candidates.push(PathBuf::from(name));
    candidates.into_iter().find(|p| p.is_file())
}

pub fn resolve_ort_dll() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(exe) = std::env::current_exe().ok().and_then(|p| std::path::absolute(p).ok()) {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("onnxruntime.dll"));
            candidates.push(dir.join("resources").join("onnxruntime.dll"));
            candidates.push(dir.join("../../resources/onnxruntime.dll"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("resources").join("onnxruntime.dll"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

pub fn exists(p: &Path) -> bool {
    p.exists()
}
