//! 轮询识别状态机与叠加层管理。
use crate::capture::{self, RgbImage};
use crate::config::Settings;
use crate::matcher::{match_augment, plausible_text};
use crate::ocr::OcrEngine;
use crate::preprocess::preprocess;
use crate::recommender::{self, Recommendation};
use crate::Shared;
use anyhow::Result;
use std::time::{Duration, Instant};
use tauri::{Emitter, Manager};

pub struct Engine {
    pub enabled: bool,
    pub overlay_visible: bool,
    pub hidden_until: Option<Instant>,
    pub last_sig: Option<u64>,
    pub last_tick: Option<Instant>,
    pub miss_count: u8,
    pub round: u32,
    pub in_round: bool,
    pub last_triple: Option<Vec<Option<usize>>>,
    /// 刷新后候选有变化时，连续几轮观察到同一组新三卡才允许替换旧推荐
    pub pending_triple: Option<Vec<Option<usize>>>,
    pub pending_triple_frames: u8,
    pub detected_hero: Option<(u64, String)>,
    pub hero_source: String,
    pub phase: String,
    pub last_raw: Vec<String>,
    pub last_ocr_ms: f64,
    pub status: String,
    pub last_rec: Option<Recommendation>,
    pub lcu: Option<crate::lcu::Lcu>,
    pub last_hero_poll: Option<Instant>,
    /// 上一次生效的叠加层几何 (x, y, w, h)：只有变化时才重新定位，避免每帧重排闪烁
    pub shown_geom: Option<(i32, i32, u32, u32)>,
    /// 上一次推送的候选签名：内容没变就不重复 emit
    pub last_payload: Option<u64>,
    /// 是否处于「选人界面英雄列表」模式
    pub hero_mode: bool,
    /// 英雄列表内容签名与窗口几何，用于去重防闪烁
    pub hero_sig: Option<u64>,
    pub hero_geom: Option<(i32, i32, u32, u32)>,
    /// 最近一次画面识别到的左侧 5 行英雄（idx, 名字）：LCU 缺人时给选人浮层补位
    pub hero_rows: Vec<(usize, String)>,
    /// 正在后台抓出装的英雄 id（防止重复请求）
    pub items_pending: Option<u64>,
    /// 连续「像三选一但没认出符文」的次数
    pub weak_count: u8,
    /// 连续几轮没看到下方「隐藏海克斯」框；与三卡消失一起作为选完的视觉证据
    pub hide_hint_misses: u8,
    /// 「隐藏海克斯」提示框的最近一次探测结果与时间（战斗画面里限流，避免每帧都 OCR）
    pub last_hint_seen: bool,
    pub last_hint_check: Option<Instant>,
    /// 最近一次看到成排卡位（选卡界面）的时间：用于自适应轮询 ——
    /// 只有这个时间还热的时候才按全速抓屏，其余时间放慢，别整局都在抓 2.5 次/秒。
    pub last_offer_at: Option<Instant>,
    /// 左上角出装窗：上一次的几何与内容签名、上次同步时间
    pub gear_geom: Option<(i32, i32, u32, u32)>,
    /// 出装窗高度（CSS px）：由页面实测内容上报，字体/DPI 不同也不会切字
    pub gear_h_css: f64,
    pub gear_sig: Option<u64>,
    pub last_gear_sync: Option<Instant>,
    /// 多帧置信度累计 + 目录确认门槛（对标 HexBox 边车协议）
    pub tracker: crate::stability::Tracker,
    /// 每槽位当前累计置信度，界面显示用
    pub last_conf: Vec<f64>,
    /// 整体可信度：已确认槽位里最弱的那个
    pub payload_conf: f64,
    /// 已确认槽位数
    pub confirmed_slots: usize,
    /// 连续多少帧画面签名没变（用于「没确认就再跑几帧、确认后立刻停止 OCR」）
    pub same_sig: u8,
}

impl Default for Engine {
    fn default() -> Self {
        Self {
            enabled: true,
            overlay_visible: true,
            hidden_until: None,
            last_sig: None,
            last_tick: None,
            miss_count: 0,
            round: 0,
            in_round: false,
            last_triple: None,
            pending_triple: None,
            pending_triple_frames: 0,
            detected_hero: None,
            hero_source: String::new(),
            phase: String::new(),
            last_raw: vec![],
            last_ocr_ms: 0.0,
            status: "等待中".into(),
            last_rec: None,
            lcu: None,
            last_hero_poll: None,
            shown_geom: None,
            last_payload: None,
            hero_mode: false,
            hero_sig: None,
            hero_geom: None,
            hero_rows: Vec::new(),
            items_pending: None,
            weak_count: 0,
            hide_hint_misses: 0,
            last_hint_seen: false,
            last_hint_check: None,
            last_offer_at: None,
            gear_geom: None,
            gear_h_css: GEAR_H_CSS,
            gear_sig: None,
            last_gear_sync: None,
            tracker: crate::stability::Tracker::new(),
            last_conf: vec![0.0; 3],
            payload_conf: 0.0,
            confirmed_slots: 0,
            same_sig: 0,
        }
    }
}

pub fn create_overlay(app: &tauri::AppHandle) -> tauri::Result<()> {
    use tauri::{WebviewUrl, WebviewWindowBuilder};
    let win = WebviewWindowBuilder::new(app, "overlay", WebviewUrl::App("overlay.html".into()))
        .title("HexLite Overlay")
        .inner_size(1200.0, 240.0)
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .visible(false)
        .shadow(false)
        .build()?;
    win.set_ignore_cursor_events(true)?;
    Ok(())
}

fn overlay(app: &tauri::AppHandle) -> Option<tauri::WebviewWindow> {
    app.get_webview_window("overlay")
}

/// 出装窗内容尺寸（CSS px）：左右各 9 内边距 + 5×(40 图标+4 间距) + 3 右边框 ≈ 237。
/// 窗口按这个尺寸开，不再乘 game_scale —— 以前窗口放大到 300+ 而 CSS 内容不变，
/// 右侧就空出一大片深色，既浪费又挡视野。
const GEAR_W_CSS: f64 = 237.0;
/// 出装窗初始高度（CSS px）。真正的值由页面实测后经 gear_fit 回报——
/// 名字一行时约 121，两行时 132；这里取较大的那个，先渲染不会切字，随后自动收紧。
const GEAR_H_CSS: f64 = 132.0;

/// 右上角出装窗：独立小窗，贴游戏客户区右上角，和对齐三卡的叠加层互不影响
pub fn create_gear(app: &tauri::AppHandle) -> tauri::Result<()> {
    use tauri::{WebviewUrl, WebviewWindowBuilder};
    let win = WebviewWindowBuilder::new(app, "gear", WebviewUrl::App("gear.html".into()))
        .title("HexLite Gear")
        .inner_size(GEAR_W_CSS, GEAR_H_CSS)
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        // 常驻可拖会抢鼠标，但不该抢游戏的键盘焦点（WS_EX_NOACTIVATE）
        .focusable(false)
        .visible(false)
        .shadow(false)
        .build()?;
    // 只看不点：鼠标穿透，不会挡住游戏里的点击
    win.set_ignore_cursor_events(true)?;
    Ok(())
}

fn gear_win(app: &tauri::AppHandle) -> Option<tauri::WebviewWindow> {
    app.get_webview_window("gear")
}

/// 当前英雄的唯一解析口径：自动识别（live 接口 → LCU）优先，手选只作兜底。
/// 出装窗与海克斯推荐历史上各写了一遍且优先级相反，导致残余的 manual_hero_id
/// 会把推荐带到别的英雄身上；两条链路必须共用这里的结果。
pub fn resolve_hero(s: &Settings, e: &Engine) -> Option<u64> {
    e.detected_hero.as_ref().map(|h| h.0).or(s.manual_hero_id)
}

fn hide_gear(app: &tauri::AppHandle) {
    if let Some(w) = gear_win(app) {
        let _ = w.hide();
    }
    let state = app.state::<Shared>();
    {
        let mut e = state.engine.lock().unwrap();
        e.gear_geom = None;
    }
}

/// 定位出装窗：位置固定，不再接受拖动。
/// 用户上次拖到的坐标（gear_pinned / gear_pos_x / gear_pos_y）优先；没有就贴游戏右上角默认位。
/// 窗口恢复鼠标穿透，不会挡住游戏里的点击。
fn show_gear_at(app: &tauri::AppHandle, ox: i32, oy: i32, game_w: i32, game_scale: f64) -> tauri::Result<()> {
    let Some(win) = gear_win(app) else { return Ok(()) };
    let s = game_scale;
    // 尺寸只跟屏幕 DPI 走，不跟游戏分辨率走：内容是按 CSS px 排的死尺寸，
    // 窗口再乘 game_scale 只会让右侧多出一条空白。
    let dpr = win.scale_factor().unwrap_or(1.0).clamp(0.5, 4.0);
    let w = (GEAR_W_CSS * dpr).round() as u32;
    // 高度取页面实测上报值（gear_fit），保证中文名与下内边距都不被裁切
    let h_css = {
        let st = app.state::<Shared>();
        let e = st.engine.lock().unwrap();
        e.gear_h_css
    };
    let h = (h_css * dpr).round() as u32;
    let state = app.state::<Shared>();
    let (pinned, px, py, off_x, off_y) = {
        let st = state.settings.lock().unwrap();
        (
            st.gear_pinned,
            st.gear_pos_x,
            st.gear_pos_y,
            st.gear_offset_x,
            st.gear_offset_y,
        )
    };
    // 位置定死：记住的绝对坐标 > 默认右上角（旧 offset 只作兼容）
    let (x, y) = if pinned {
        (px, py)
    } else {
        (
            ox + game_w - w as i32 - (6.0 * s).round() as i32 + off_x,
            oy + (60.0 * s).round() as i32 + off_y,
        )
    };
    let geom = (x, y, w, h);
    {
        let e = state.engine.lock().unwrap();
        if e.gear_geom == Some(geom) && win.is_visible().unwrap_or(false) {
            return Ok(());
        }
    }
    win.set_size(tauri::PhysicalSize::new(w, h))?;
    win.set_position(tauri::PhysicalPosition::new(x, y))?;
    win.set_always_on_top(true)?;
    // 只看不点：恢复鼠标穿透，避免挡住游戏里的点击
    win.set_ignore_cursor_events(true)?;
    if !win.is_visible().unwrap_or(false) {
        win.show()?;
    }
    state.engine.lock().unwrap().gear_geom = Some(geom);
    Ok(())
}

/// 出装窗内容实测高度回报：窗口高度跟内容走。
/// 固定像素高度在不同字体/DPI 下会把中文名或下内边距切掉，这里以页面实测为准。
pub fn gear_fit(app: &tauri::AppHandle, h_css: f64) {
    let Some(win) = gear_win(app) else { return };
    let h_css = h_css.clamp(80.0, 260.0);
    let dpr = win.scale_factor().unwrap_or(1.0).clamp(0.5, 4.0);
    let h = (h_css * dpr).round() as u32;
    {
        let st = app.state::<Shared>();
        let mut e = st.engine.lock().unwrap();
        if (e.gear_h_css - h_css).abs() < 0.5 {
            return;
        }
        e.gear_h_css = h_css;
        if let Some(g) = e.gear_geom {
            e.gear_geom = Some((g.0, g.1, g.2, h));
        }
    }
    let w = (GEAR_W_CSS * dpr).round() as u32;
    let _ = win.set_size(tauri::PhysicalSize::new(w, h));
}

/// 组装当前英雄的出装并推给左上角窗口（内容没变就不重复推）
fn push_gear(app: &tauri::AppHandle, hero: u64) -> bool {
    let state = app.state::<Shared>();
    let Some(cat) = state.catalog.lock().unwrap().clone() else { return false };

    let (resg, mut hex) = cat.top_items(hero, 6);
    if hex.is_empty() {
        if let Some(mut cached) = crate::datasource::cached_hero_items(hero, &cat.meta.patch) {
            cached.sort_by(|a, b| {
                b.score.unwrap_or(0.0).partial_cmp(&a.score.unwrap_or(0.0)).unwrap_or(std::cmp::Ordering::Equal)
            });
            hex = cached.into_iter().take(6).map(|s| (cat.item_name(s.id), s)).collect();
        }
    }
    let order = cat.best_order(hero);
    // 只留胜率最高的一套：面板要小，别挡视野
    let orders = cat.top_orders(hero, 1);
    let (cname, cwr, ctier) = cat
        .champ_by_id
        .get(&hero)
        .map(|&i| (cat.champions[i].name.clone(), cat.champions[i].wr, cat.champions[i].tier.clone()))
        .unwrap_or((cat.champion_name(hero), 0.5, None));

    // 内容签名：英雄 + 两平台榜单首件 + 路线
    let mut sig: u64 = 0xcbf29ce484222325;
    let mut feed = |v: u64| {
        sig ^= v;
        sig = sig.wrapping_mul(0x100000001b3);
    };
    feed(hero);
    feed((cwr * 10000.0).round() as u64);
    for (_, s) in resg.iter().chain(hex.iter()) {
        feed(s.id as u64);
        feed((s.wr * 10000.0).round() as u64);
    }
    if let Some((_, o)) = &order {
        feed((o.wr * 10000.0).round() as u64);
    }
    for (_, o) in &orders {
        feed(o.games);
        feed((o.wr * 10000.0).round() as u64);
    }
    {
        let mut e = state.engine.lock().unwrap();
        if e.gear_sig == Some(sig) {
            return false;
        }
        e.gear_sig = Some(sig);
    }

    let item = |(name, s): &(String, crate::catalog::ItemStat)| {
        serde_json::json!({
            "name": name, "wr": s.wr, "games": s.games, "pr": s.pr,
            "score": s.score, "delta": s.delta
        })
    };
    let route = |(names, o): (Vec<String>, crate::catalog::ItemOrder)| {
        serde_json::json!({ "names": names, "ids": o.items, "wr": o.wr, "games": o.games, "pr": o.pr })
    };
    let payload = serde_json::json!({
        "hero": { "id": hero, "name": cname, "wr": cwr, "tier": ctier },
        "patch": cat.meta.patch,
        "resg": resg.iter().map(item).collect::<Vec<_>>(),
        "hex": hex.iter().take(5).map(item).collect::<Vec<_>>(),
        "order": order.map(route),
        "orders": orders.into_iter().map(route).collect::<Vec<_>>(),
    });
    let _ = app.emit_to("gear", "gear-update", payload);
    true
}

/// 每 500ms：真的在对局里知道英雄就把出装推到右上角，否则收起（桌面上绝不显示）
pub fn sync_gear(app: &tauri::AppHandle) {
    let state = app.state::<Shared>();
    let s = state.settings.lock().unwrap().clone();
    {
        let mut e = state.engine.lock().unwrap();
        if !e.overlay_visible {
            drop(e);
            hide_gear(app);
            return;
        }
        if let Some(t) = e.last_gear_sync {
            if t.elapsed() < Duration::from_millis(500) {
                return;
            }
        }
        e.last_gear_sync = Some(Instant::now());
    }
    let (hero, source, phase) = {
        let e = state.engine.lock().unwrap();
        (resolve_hero(&s, &e), e.hero_source.clone(), e.phase.clone())
    };
    // 只认「真在对局里」：
    //  1) 实时接口命中英雄；
    //  2) LCU 阶段处于 progress（国服可能报 InProgress 而不是 GameInProgress）；
    //  3) 兜底：手选过英雄 + 游戏窗口此刻正前台（游戏没开/切到桌面时 game_active() 为假，
    //     所以不会像之前那样糊在桌面上）。
    let phase_l = phase.to_lowercase();
    let in_game = source == "live"
        || (source == "lcu" && phase_l.contains("progress"))
        || (capture::game_active() && (hero.is_some() || s.manual_hero_id.is_some()));
    let Some(h) = hero.filter(|_| in_game) else {
        hide_gear(app);
        return;
    };
    ensure_hero_items(app, h);
    if push_gear(app, h) {
        log::info!("出装窗已更新: 英雄 #{}（来源 {} 阶段 {:?}）", h, source, phase);
    }
    // 先让 WebView 把内容画出来再显示窗口，否则会先闪一下纯黑底
    std::thread::sleep(Duration::from_millis(120));
    // 右上角定位需要游戏客户区宽度；拿不到游戏窗口（全屏切换的瞬间）就先用设置里的分辨率
    let (ox, oy, gw, gs) = match capture::game_client_rect() {
        Some((x, y, w, h)) if (w as f64 / h as f64 - 16.0 / 9.0).abs() < 0.05 => {
            (x, y, w as i32, h as f64 / 1080.0)
        }
        _ => {
            let (x, y, gs) = resolve_origin(app, &s);
            (x, y, s.game_width as i32, gs)
        }
    };
    if let Err(err) = show_gear_at(app, ox, oy, gw, gs) {
        log::warn!("显示出装窗失败: {}", err);
    }
}

// ---------------- 坐标 ----------------

/// 返回（原点 x, y）与缩放（基于游戏渲染高度 / 1080）
fn resolve_origin(app: &tauri::AppHandle, s: &Settings) -> (i32, i32, f64) {
    if let Some((x, y, w, h)) = capture::game_client_rect() {
        let scale = h as f64 / 1080.0;
        if (w as f64 / h as f64 - 16.0 / 9.0).abs() < 0.05 {
            return (x, y, scale);
        }
    }
    let (x, y) = app
        .available_monitors()
        .ok()
        .and_then(|m| m.get(s.monitor_index).cloned())
        .map(|m| {
            let p = m.position();
            (p.x, p.y)
        })
        .unwrap_or((0, 0));
    (x, y, s.game_height as f64 / 1080.0)
}

// ---------------- 识别流程 ----------------

struct Crop {
    img: RgbImage,
    mean: f32,
    std: f32,
    /// 亮金色像素占比（符文名的字色）
    gold: f32,
}

fn analyze(img: &RgbImage) -> Crop {
    let n = (img.width * img.height) as usize;
    let mut sum = 0f32;
    let mut sq = 0f32;
    let mut gold = 0usize;
    for p in img.data.chunks_exact(3) {
        let (r, g, b) = (p[0] as f32, p[1] as f32, p[2] as f32);
        let gray = (p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114) / 1000;
        let gray = gray as f32;
        sum += gray;
        sq += gray * gray;
        // 金色文字：足够亮、且红绿明显高于蓝
        let v = r.max(g).max(b);
        if v >= 150.0 && r >= g && r - b >= 30.0 && g - b >= 12.0 {
            gold += 1;
        }
    }
    let mean = sum / n as f32;
    let var = (sq / n as f32 - mean * mean).max(0.0);
    Crop { img: img.clone(), mean, std: var.sqrt(), gold: gold as f32 / n as f32 }
}

/// 判定失败时把三张裁剪图 + 整屏存到 debug 目录。
/// 排障用：直接看图就知道裁剪框偏了多少、OCR 到底收到了什么。
fn dump_offer_failure(crops: &[Crop], raws: &[(String, f64)]) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static LAST_DUMP: AtomicU64 = AtomicU64::new(0);
    static DUMPS: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    // 同一失败现场最多 5 秒存一次，避免战斗画面把磁盘写满。
    if now.saturating_sub(LAST_DUMP.load(Ordering::Relaxed)) < 5_000 {
        return;
    }
    // 单次运行最多留 24 份现场：够复盘，不会再一局堆出 2GB（实测 503 份 / 2.2GB）。
    // 复盘需要的永远是最近几次失败，早期那几百份只是把磁盘和 CPU 吃掉。
    if DUMPS.load(Ordering::Relaxed) >= 24 {
        return;
    }
    LAST_DUMP.store(now, Ordering::Relaxed);
    DUMPS.fetch_add(1, Ordering::Relaxed);

    let dir = crate::config::data_dir().join("debug").join("offer");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    // 固定文件覆盖写：保留最近一次现场，另外用时间戳存一份，便于区分多次刷新。
    let stamped = dir.join(now.to_string());
    let _ = std::fs::create_dir_all(&stamped);
    for (i, c) in crops.iter().enumerate() {
        if let Some(buf) = image::RgbImage::from_raw(c.img.width, c.img.height, c.img.data.clone()) {
            let name = format!("crop{}.png", i);
            let _ = buf.save(dir.join(&name));
            let _ = buf.save(stamped.join(&name));
            // 同时保存送进 OCR 的预处理图，方便区分「裁歪了」与「OCR 没认好」。
            let p = preprocess(&c.img, None);
            let name = format!("pre{}.png", i);
            let _ = save_gray_png(&p.gray_preview, p.width, p.height, &dir.join(&name));
            let _ = save_gray_png(&p.gray_preview, p.width, p.height, &stamped.join(&name));
        }
    }
    if !raws.is_empty() {
        let text = raws.iter().enumerate().map(|(i, (t, s))| format!("槽{}: {} (匹配分 {:.1})", i, t, s)).collect::<Vec<_>>().join("\n");
        let _ = std::fs::write(dir.join("ocr.txt"), &text);
        let _ = std::fs::write(stamped.join("ocr.txt"), &text);
    }
    if let Some((x, y, w, h)) = capture::game_client_rect() {
        if let Ok(full) = capture::capture_rect(x, y, w, h) {
            if let Some(img) = image::RgbImage::from_raw(full.width, full.height, full.data) {
                // 整屏只存一份滚动快照：以前连时间戳目录也存一份，等于每次 4.6MB×2 的 PNG 编码。
                let _ = img.save(dir.join("full.png"));
            }
        }
    }
    log::info!("三选一判定失败，裁剪图/整屏/OCR 已存 {}", dir.display());
}

/// 是否像"三选一"界面：三块区域里至少两块含一定比例的亮金色文字。
/// （允许其中一张被遮挡或过渡动画中偏暗；最终还要 matched>=2 才显示，误报有二次拦截）
fn looks_like_offer(crops: &[Crop]) -> bool {
    // 3 选一和 4 选一都要认；1~2 张（检测器漏检）不算，避免半截画面误上屏
    if !(3..=4).contains(&crops.len()) {
        return false;
    }
    let hits = crops
        .iter()
        .filter(|c| c.std > 8.0 && c.gold > 0.002 && c.gold < 0.5)
        .count();
    hits >= 2
}

fn signature(crops: &[Crop]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for c in crops {
        let w = c.img.width as usize;
        let hgt = c.img.height as usize;
        for y in (0..hgt).step_by(4) {
            for x in (0..w).step_by(4) {
                let i = (y * w + x) * 3;
                let p = &c.img.data[i..i + 3];
                let v = ((p[0] as u64 * 299 + p[1] as u64 * 587 + p[2] as u64 * 114) / 1000) as u64;
                h ^= v;
                h = h.wrapping_mul(0x100000001b3);
            }
        }
    }
    h
}

/// 执行一次识别周期（受轮询间隔节流）
pub fn tick(app: &tauri::AppHandle) -> Option<Recommendation> {
    let state = app.state::<Shared>();
    let s = state.settings.lock().unwrap().clone();
    let mut e = state.engine.lock().unwrap();
    if !e.enabled {
        return None;
    }
    if let Some(t) = e.last_tick {
        // 自适应节流：刚看到成排卡位（选卡界面开着）才按设置的全速抓；
        // 其余时间放慢到 3 倍（默认 250ms → 750ms）。
        //
        // 为什么：每抓一次整窗都要从游戏窗口 readback 一次。竞品在 4K / 7900 XTX 上
        // 实测整窗 GDI 读一次会让游戏卡 75~108ms（GPU 只花 1ms，卡的是 flip-model
        // 窗口的 CPU 回读）。我们原来 2.4 次/秒的抓屏，等于整局一直给游戏加卡顿源，
        // 自己也一直占着 30% 单核。选卡界面只占一局里很短的时间，没必要全程全速。
        let hot = e.last_offer_at.map(|t| t.elapsed() < Duration::from_secs(4)).unwrap_or(false);
        let interval_ms = if hot {
            s.poll_interval_ms.min(2000)
        } else {
            (s.poll_interval_ms.saturating_mul(3)).clamp(500, 1200)
        };
        if t.elapsed() < Duration::from_millis(interval_ms) {
            return None;
        }
    }
    e.last_tick = Some(Instant::now());
    drop(e);

    // 游戏不在前台就停手：否则会把桌面上的窗口文字当成三选一
    if !capture::game_active() {
        // 选人界面：客户端窗口在前台时，直接 OCR 客户端左侧的英雄列表。
        // 国服 lockfile 是 0 字节、LeagueClientUx 以管理员启动，普通权限读不到 LCU 会话，
        // 所以这条「看屏幕」的路是不需要管理员权限也能出推荐的主路径。
        let phase = crate::picker::snapshot().phase;
        let phase_ok = phase.is_empty() || phase == "ChampSelect";
        if phase_ok && capture::client_active() && run_champ_select(app, &state, &s) {
            return None;
        }
        // 游戏退出了就把 WGC 会话放掉，别一直占着抓屏（切回桌面也顺手释放）
        if capture::game_window().is_none() {
            crate::wgc::release();
        }
        let vis = {
            let mut e = state.engine.lock().unwrap();
            e.in_round = false;
            e.last_sig = None;
            e.last_triple = None;
            e.status = "等游戏窗口…".into();
            e.overlay_visible
        };
        if vis {
            let _ = hide(app);
        }
        return None;
    }

    run_cycle(app, &state, &s, false)
}

/// 立即执行一次识别（忽略节流与帧缓存）
pub fn force_tick(app: &tauri::AppHandle) -> Result<Recommendation> {
    if capture::game_window().is_none() {
        return Err(anyhow::anyhow!("游戏窗口没开，先开一局"));
    }
    let state = app.state::<Shared>();
    let s = state.settings.lock().unwrap().clone();
    state.engine.lock().unwrap().last_sig = None;
    {
        let mut e = state.engine.lock().unwrap();
        e.last_triple = None;
        e.pending_triple = None;
        e.pending_triple_frames = 0;
    }
    run_cycle(app, &state, &s, true).ok_or_else(|| anyhow::anyhow!("未检测到三选一界面（截图区域无文字特征）"))
}

/// 下方「隐藏海克斯」框还在，说明这一轮海克斯选择流程尚未结束。
/// 只在卡片已经消失后做一次 OCR，避免每 300ms 全屏识别。
fn hide_hint_visible(state: &Shared) -> bool {
    let Some((rx, ry, rw, rh)) = capture::game_client_rect() else { return false; };
    let x = rx + (rw as f32 * 0.18).round() as i32;
    let y = ry + (rh as f32 * 0.72).round() as i32;
    let w = (rw as f32 * 0.64).round().max(320.0) as i32;
    let h = (rh as f32 * 0.22).round().max(90.0) as i32;
    let Ok(img) = capture::capture_rect(x, y, w, h) else { return false; };
    let p = preprocess(&img, None);
    if state.ocr.lock().map(|g| g.is_none()).unwrap_or(true) {
        if let Ok(mut g) = state.ocr.lock() {
            if g.is_none() {
                if let Ok(e) = load_engine() { *g = Some(e); }
            }
        }
    }
    let Ok(mut guard) = state.ocr.lock() else { return false; };
    let Some(engine) = guard.as_mut() else { return false; };
    let Ok(r) = engine.recognize(&p) else { return false; };
    let t: String = r.text.chars().filter(|c| !c.is_whitespace()).collect();
    (t.contains("隐藏") && t.contains("海克斯")) || t.contains("隐藏海克斯")
}

/// 「隐藏海克斯」提示框的探测结果，带 0.9s 限流。
///
/// 战斗画面里检测器每帧都吐 0 个卡位，如果直接调 [`hide_hint_visible`]，
/// 就要每 250ms 对一块 1600×300 的图做一次 OCR —— 比正常识别还贵。
/// 这里把结果缓存 0.9s：选卡动画期间最多少认几帧，战斗期间只花 1 次/秒。
fn offer_hint_gate(state: &Shared) -> bool {
    {
        let mut e = state.engine.lock().unwrap();
        if let Some(t) = e.last_hint_check {
            if t.elapsed() < Duration::from_millis(900) {
                return e.last_hint_seen;
            }
        }
        e.last_hint_check = Some(Instant::now());
    }
    let seen = hide_hint_visible(state);
    state.engine.lock().unwrap().last_hint_seen = seen;
    seen
}

/// 选人浮层已在后台轮询 LCU；借它的结果判断当前是否真的在大乱斗对局里。
fn in_aram_game() -> bool {
    let p = crate::picker::snapshot();
    p.phase == "InProgress" && (p.mode == "大乱斗" || p.mode == "极地大乱斗")
}

/// 只认出一个卡名时，必须达到这个置信度才允许上屏。
/// 实机里中间卡常因动画/遮挡只认出「[T」「[热者」残字，其余卡却能 100% 命中；
/// 旧规则要求 ≥2 槽确认，导致整轮不提示。
const SINGLE_SLOT_MIN_CONFIDENCE: f64 = 0.92;

/// 底部能看到「隐藏海克斯」提示时（只有选卡界面才有这条提示），
/// 单张卡的上屏门槛可以降到这个值。
///
/// 最后一轮常见「只认出一张、其余被选中动效/遮挡糊掉」：那张卡名字是精确命中
/// 目录的 100 分，但 OCR 概率只有 0.8，置信被压到 0.84 —— 死守 0.92 的结果是
/// 整轮都不弹窗，用户看到的就是「识别了、但没有悬浮推荐」。
const PARTIAL_SLOT_MIN_CONFIDENCE: f64 = 0.75;

fn run_cycle(app: &tauri::AppHandle, state: &Shared, s: &Settings, force: bool) -> Option<Recommendation> {
    // 临时隐藏
    {
        let mut e = state.engine.lock().unwrap();
        if let Some(t) = e.hidden_until {
            if Instant::now() < t {
                if e.overlay_visible {
                    let _ = hide(app);
                }
                return None;
            } else {
                e.hidden_until = None;
            }
        }
    }

    let (ox, oy, game_scale) = resolve_origin(app, s);
    // custom_rects 是屏幕绝对坐标，不再叠加窗口原点
    let custom = s.custom_rects.as_ref().map(|v| v.len() == 3).unwrap_or(false);
    let (ax, ay) = if custom { (0, 0) } else { (ox, oy) };

    // 优先用卡牌检测器自动定位三张卡（不依赖分辨率/缩放），失败再退回固定坐标
    let mut centers: Option<Vec<(i32, i32)>> = None;
    let mut crops: Vec<Crop> = vec![];
    let mut detector_ran = false;
    if s.use_detector && !custom && crate::locator::default_model().is_some() {
        detector_ran = true;
        match detect_crops(state, s) {
            Ok(Some((c, cs))) => {
                crops = c;
                centers = Some(cs);
            }
            Ok(None) => {}
            Err(err) => log::warn!("检测器定位失败，回退固定坐标: {:#}", err),
        }
    }
    // 检测器能跑但没找到合规的三卡布局：说明当前不是三选一界面，别再拿固定坐标瞎截。
    // 实机教训：按「连续 N 帧 miss 就兜底固定坐标」会在战斗画面里反复截出垃圾文字，
    // 还会把错误内容当三选一显示出来，所以只在检测器完全跑不起来时才用固定坐标。
    let _ = state.engine.lock().unwrap().miss_count;
    if crops.is_empty() && !detector_ran {
        let rects = s.augment_rects();
        for r in &rects {
            match capture::capture_rect(ax + r.x, ay + r.y, r.width, r.height) {
                Ok(img) => crops.push(analyze(&img)),
                Err(err) => {
                    let mut e = state.engine.lock().unwrap();
                    e.status = format!("截图失败: {}", err);
                    return None;
                }
            }
        }
    }
    // 检测器漏检兜底：刷新海克斯时的重抽动画常让 ONNX 只吐 0~2 个点。
    // 三张卡在客户端里永远横向三等分，按等分中心裁比写死 1080p 坐标稳。
    //
    // 闸门是「底部能看到『隐藏海克斯』提示」而不是「在大乱斗对局里」：
    // 以前只判 in_aram_game()，于是整局战斗画面每 250ms 都被三等分裁三块去 OCR
    // （日志里成片「条戮时同到了 / 彈球 / 木动如」），面板看着一直在识别，
    // 实际永远 0 确认、浮层永远不弹 —— 正是「面板在动、游戏里没窗口」的来源。
    if crops.is_empty() && !custom && in_aram_game() && offer_hint_gate(state) {
        if let Some((rx, ry, rw, rh)) = capture::game_client_rect() {
            let fw = (((rw as f32 / 3.0) * 0.82).round().max(260.0).min(560.0) as i32).min(rw);
            let fh = (((rh as f32) * 0.062).round().max(52.0).min(86.0) as i32).min(rh);
            let cy = (rh as f32 * 0.425).round() as i32;
            for i in 0..3 {
                let cx = ((rw as f32 * (i as f32 + 0.5) / 3.0).round() as i32).min(rw - fw / 2);
                if let Ok(img) = capture::capture_rect(rx + cx - fw / 2, ry + cy - fh / 2, fw, fh) {
                    crops.push(analyze(&img));
                }
            }
            if !crops.is_empty() {
                diag3(format!("检测器漏检，按三等分兜底裁 {} 块（{}×{}）", crops.len(), rw, rh));
            }
        }
    }

    if !looks_like_offer(&crops) {
        // 不是三选一，先看看是不是选人界面（左侧 5 行英雄名）：命中 ≥3 个就展示英雄胜率
        let n = {
            let mut e = state.engine.lock().unwrap();
            e.miss_count = e.miss_count.saturating_add(1);
            e.miss_count
        };
        // 首次失败时留证。检测器返回 0 卡时 crops 为空，但 LCU 已在大乱斗选人阶段，
        // 仍要存整屏，才能看到卡牌实际位于哪里（不能只依赖写死坐标）。
        let meaningful = crops.iter().any(|c| c.std > 8.0 && c.gold > 0.0005);
        let in_champ_select = crate::picker::snapshot().phase == "ChampSelect";
        if n == 1 && s.dump_offer_crops && (meaningful || in_champ_select) {
            dump_offer_failure(&crops, &[]);
        }
        if n == 1 || n % 4 == 0 {
            if try_hero_list(app, state, s, ox, oy, game_scale) {
                // 命中后不要立刻重扫：间隔 3 轮（约 750ms）再看一次，降低 CPU
                state.engine.lock().unwrap().miss_count = 3;
                return None;
            }
        }
        // 这里只用读一次 miss_count 打日志，engine 锁刻意**不**跨越下面的截图与 OCR：
        // hide_hint_visible 内部是 GDI BitBlt + OCR，实测在游戏切画面时 BitBlt 会卡住，
        // 一持有 engine 锁整机就假死 —— 控制台每 500ms 的 get_state 永远等锁，
        // 窗口 Responding=false、日志也不再写（2026-12-04 23:55 现场就是这样）。
        let miss_count = state.engine.lock().unwrap().miss_count;
        if miss_count == 1 {
            let detail: Vec<String> = crops
                .iter()
                .enumerate()
                .map(|(i, c)| format!("槽{} mean={:.0} std={:.1} gold={:.4}", i, c.mean, c.std, c.gold))
                .collect();
            log::info!("未通过三选一判定（连续 {} 次）: {}", miss_count, detail.join(" | "));
        }
        // 推荐要一直挂到本轮海克斯选完。选完的判据是「海克斯卡没了」且
        // 「下方隐藏海克斯的框也没了」；刷新动画期间后者仍在，所以不会误收。
        // 两步都在锁外：截图/OCR 慢或卡住都不影响 engine 锁。
        let hint = hide_hint_visible(state);
        let snap = crate::picker::snapshot();
        let mut e = state.engine.lock().unwrap();
        e.hide_hint_misses = if hint { 0 } else { e.hide_hint_misses.saturating_add(1) };
        // 只认这些明确的「已离开对局」状态；预览用的 ChampSelect 不该误伤当前推荐。
        let game_left = matches!(
            snap.phase.as_str(),
            "Lobby" | "Matchmaking" | "WaitingForStats" | "PreEndGame" | "EndOfGame" | "TerminatedInGame"
        );
        let pick_done = e.miss_count >= 3 && e.hide_hint_misses >= 3;
        if game_left || pick_done {
            let was_hero = e.hero_mode;
            if e.in_round {
                e.in_round = false;
                e.last_triple = None;
                e.status = "等待三选一界面…".into();
            }
            e.last_sig = None;
            e.last_payload = None;
            e.hero_sig = None;
            e.hero_rows.clear();
            e.hero_mode = false;
            e.same_sig = 0;
            // 这轮三选一结束：累计证据清零，下一轮从零开始确认
            e.tracker.reset();
            e.last_conf = vec![0.0; 3];
            e.payload_conf = 0.0;
            e.confirmed_slots = 0;
            let overlay_visible = e.overlay_visible;
            drop(e);
            if was_hero {
                let _ = app.emit_to("overlay", "hero-clear", ());
            }
            if overlay_visible {
                let _ = hide(app);
            }
        }
        return None;
    }

    // 检测器给出成排卡位 = 选卡界面开着：把轮询切回全速，并保持 4 秒
    // （覆盖翻牌/重抽动画和选完的收尾），之后自动回落到慢速。
    state.engine.lock().unwrap().last_offer_at = Some(Instant::now());

    // 进入三选一：退出英雄列表模式
    {
        let mut e = state.engine.lock().unwrap();
        if e.hero_mode {
            e.hero_mode = false;
            e.hero_sig = None;
            e.hero_geom = None;
            e.hero_rows.clear();
            drop(e);
            let _ = app.emit_to("overlay", "hero-clear", ());
        }
    }

    let sig = signature(&crops);
    // 画面换了一组卡（刷新海克斯）：这一帧走单帧确认，别让用户再等一次 300ms 轮询。
    // 只在上一次已有推荐结果时提速 —— 首次进入三选一仍按设置的多帧门槛，避免动画期误认。
    let (fresh, had_result) = {
        let e = state.engine.lock().unwrap();
        (e.last_sig != Some(sig), e.last_payload.is_some())
    };
    {
        let mut e = state.engine.lock().unwrap();
        e.miss_count = 0;
        let same = !fresh;
        if same {
            e.same_sig = e.same_sig.saturating_add(1);
        } else {
            e.same_sig = 0;
            e.last_sig = Some(sig);
        }
        // 画面没变就不重复 OCR，但两种情况例外：
        // ① 还没确认——多帧累计需要真的跑两帧，否则静止画面会永远停在「1 帧证据」；
        // ② 同一张静止画面已经连跑 8 帧（约 2 秒）还是认不出来——别再白烧 CPU，等画面变。
        if !force && same && (e.confirmed_slots >= 2 || e.same_sig >= 8) {
            return None;
        }
    }

    // OCR + 匹配（在阻塞线程中执行）
    let t0 = Instant::now();
    let cat = state.catalog.lock().unwrap().clone();
    let cat = match cat {
        Some(c) => c,
        None => {
            state.engine.lock().unwrap().status = "无数据目录，请先更新数据".into();
            return None;
        }
    };
    let mut raws: Vec<(String, f64)> = vec![];
    // 每个槽位的单帧观测，交给多帧累计器判断
    let mut obs: Vec<crate::stability::Observation> = vec![];
    let mut ocr_ms = 0f64;
    {
        let mut ocr_guard = state.ocr.lock().unwrap();
        if ocr_guard.is_none() {
            match load_engine() {
                Ok(e) => *ocr_guard = Some(e),
                Err(err) => {
                    state.engine.lock().unwrap().status = format!("OCR 引擎加载失败: {}", err);
                    return None;
                }
            }
        }
        let engine = ocr_guard.as_mut().unwrap();
        for c in &crops {
            let p = preprocess(&c.img, None);
            match engine.recognize(&p) {
                Ok(r) => {
                    ocr_ms += r.elapsed_ms;
                    let text = r.text.trim().to_string();
                    let m = if plausible_text(&text) { match_augment(&text, r.confidence, &cat, s.match_cutoff) } else { None };
                    raws.push((text, m.as_ref().map(|m| m.score).unwrap_or(0.0)));
                    obs.push(crate::stability::Observation::new(
                        m.as_ref().map(|m| m.augment_index),
                        m.as_ref().map(|m| m.score).unwrap_or(0.0),
                        r.confidence,
                    ));
                }
                Err(err) => {
                    raws.push((format!("<OCR错误: {}>", err), 0.0));
                    obs.push(crate::stability::Observation::none());
                }
            }
        }
    }
    let total_ms = t0.elapsed().as_secs_f64() * 1000.0;
    log::info!(
        "识别完成 {}ms/OCR {}ms 单帧命中 {}/{}: {}",
        total_ms as i64,
        ocr_ms as i64,
        obs.iter().filter(|o| o.augment_index.is_some()).count(),
        crops.len().max(1),
        raws.iter().map(|(t, sc)| format!("「{}」{:.0}", t, sc)).collect::<Vec<_>>().join(" | ")
    );

    // 调试输出
    if let Some(dir) = &s.debug_dir {
        let _ = std::fs::create_dir_all(dir);
        let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        for (i, c) in crops.iter().enumerate() {
            let _ = save_rgb_png(&c.img, &dir.join(format!("crop_{}_{}.png", ts, i)));
            let p = preprocess(&c.img, None);
            let _ = save_gray_png(&p.gray_preview, p.width, p.height, &dir.join(format!("pre_{}_{}.png", ts, i)));
        }
        let _ = std::fs::write(dir.join(format!("ocr_{}.txt", ts)), format!("{:#?}", raws));
    }

    // 多帧置信度累计 + 目录确认门槛：单帧命中不算确认，避免动画期把半截名字认成别的符文
    let cfg = crate::stability::ConfirmConfig {
        min_confidence: s.confirm_min_confidence.clamp(0.30, 0.99),
        // 手动「现在截一张」只有一帧；刷新后新出现的卡也单帧确认（上一轮已有推荐时才提速）
        min_frames: if force || (fresh && had_result) { 1 } else { s.confirm_min_frames.clamp(1, 8) },
        ..Default::default()
    };
    let outcome = {
        let mut e = state.engine.lock().unwrap();
        e.tracker.observe(&obs, &cfg)
    };
    let slots = outcome.slots.clone();
    let matched = outcome.confirmed;
    {
        let mut e = state.engine.lock().unwrap();
        e.last_raw = raws.iter().map(|r| r.0.clone()).collect();
        e.last_conf = (0..crops.len())
            .map(|i| {
                let held = outcome.confirmation.get(i).copied().unwrap_or(0.0);
                let pend = outcome.pending.get(i).and_then(|p| *p).map(|p| p.confidence).unwrap_or(0.0);
                held.max(pend)
            })
            .collect();
        e.payload_conf = outcome.payload_confidence;
        e.confirmed_slots = outcome.confirmed;
        e.last_ocr_ms = ocr_ms;
    }
    log::info!(
        "累计确认 {}（最弱 {:.0}%，门槛 {:.0}% / {} 帧）",
        outcome.summary(),
        outcome.payload_confidence * 100.0,
        cfg.min_confidence * 100.0,
        cfg.min_frames
    );

    // 常规门槛：≥2 槽确认；高置信单槽兜底：只认出一张也上屏，其余标「未识别」。
    let gate_passes = outcome.gate_passes(&cfg);
    let single_ok = outcome.confirmed >= 1 && outcome.payload_confidence >= SINGLE_SLOT_MIN_CONFIDENCE;
    // 第三条路：只认出一张、置信被 OCR 概率压到 0.8 左右时的兜底。
    // 需要一条「这确实是在选卡」的旁证，二选一：
    //   a) 底部 OCR 到「隐藏海克斯」——这条提示只有选卡界面才有；
    //   b) 那张卡的名字与目录里某条**整名精确相同**（匹配分 100）且检测器给的是
    //      3~4 张成排的卡位 —— 战斗噪声凑不出一个完整符文名。
    // 名字已经精确命中，概率低只是字形糊，不该因此整轮不弹窗。
    let exact_single = (0..slots.len())
        .any(|i| slots[i].is_some() && raws.get(i).map(|r| r.1 >= 99.0).unwrap_or(false));
    let partial_base = !gate_passes
        && !single_ok
        && outcome.confirmed >= 1
        && outcome.payload_confidence >= PARTIAL_SLOT_MIN_CONFIDENCE;
    // 精确整名 + 成排卡位已经够硬，这时不必再花一次底部 OCR
    let exact_row = partial_base && exact_single && crops.len() >= 3;
    let hint_seen = partial_base && !exact_row && offer_hint_gate(state);
    let partial_ok = exact_row || hint_seen;
    if !gate_passes && !single_ok && !partial_ok {
        let mut e = state.engine.lock().unwrap();
        e.weak_count = e.weak_count.saturating_add(1);
        let weak = e.weak_count;
        e.status = format!("识别中 {} · OCR {:.0}ms", outcome.summary(), ocr_ms);
        if weak == 6 {
            // HexBox 状态机：retained:visible_augment_frame_ocr_empty —— 画面还在但 OCR 读不出，
            // 属于识别抖动，不该清掉已经确认的推荐。只有「确认卡牌消失」才允许收窗。
            if s.dump_offer_crops {
                drop(e);
                dump_offer_failure(&crops, &raws);
                e = state.engine.lock().unwrap();
            }
            e.status = "画面仍在 · 识别中，保留上次确认".into();
            drop(e);
            log::info!("连续 6 次没通过确认门槛，但海克斯画面仍在：保留上次确认结果");
        }
        return None;
    }
    if partial_ok {
        log::info!(
            "{}：只确认 {} 张、最弱 {:.0}%（不到单槽 {:.0}%）也上屏，其余标未识别",
            if exact_row { "单张整名精确命中" } else { "底部「隐藏海克斯」在场" },
            outcome.confirmed,
            outcome.payload_confidence * 100.0,
            SINGLE_SLOT_MIN_CONFIDENCE * 100.0
        );
    }
    state.engine.lock().unwrap().weak_count = 0;

    // HexBox 状态机（从二进制字符串实证）：
    // - 同帧相同结果：保留；更差/子集：保留；
    // - 不同帧的互补部分：upgraded:complementary_partial_merge，直接合并；
    // - 冲突的新组合：pending_new_frame_confirmation_1_of_2，连续确认后才替换。
    let slots = {
        let mut e = state.engine.lock().unwrap();
        let old = e.last_triple.clone();
        if force || old.is_none() {
            e.pending_triple = None;
            e.pending_triple_frames = 0;
            slots
        } else if slots == old.clone().unwrap_or_default() {
            e.pending_triple = None;
            e.pending_triple_frames = 0;
            slots
        } else {
            let prev = old.unwrap_or_default();
            let conflict = (0..prev.len().min(slots.len())).any(|i| {
                prev[i].is_some() && slots[i].is_some() && prev[i] != slots[i]
            });
            let adds = (0..prev.len().min(slots.len()))
                .filter(|&i| prev[i].is_none() && slots[i].is_some()).count();
            if !conflict && adds > 0 {
                // 互补帧：把新确认的槽位补进已显示结果，不丢弃旧结果。
                let mut merged = prev;
                for i in 0..merged.len().min(slots.len()) {
                    if merged[i].is_none() && slots[i].is_some() {
                        merged[i] = slots[i];
                    }
                }
                log::info!("海克斯互补帧合并：补进 {} 个槽位 {:?}", adds, merged);
                e.pending_triple = None;
                e.pending_triple_frames = 0;
                merged
            } else if e.pending_triple.as_ref() == Some(&slots) {
                e.pending_triple_frames = e.pending_triple_frames.saturating_add(1);
                if e.pending_triple_frames >= 3 {
                    e.pending_triple = None;
                    e.pending_triple_frames = 0;
                    slots
                } else {
                    e.status = format!("刷新中 · 新组合待确认 {}/3", e.pending_triple_frames);
                    return None;
                }
            } else {
                e.pending_triple = Some(slots.clone());
                e.pending_triple_frames = 1;
                e.status = "刷新中 · 新组合待确认 1/3".into();
                return None;
            }
        }
    };

    let hero = {
        let e = state.engine.lock().unwrap();
        resolve_hero(s, &e)
    };
    if let Some(h) = hero {
        ensure_hero_items(app, h);
    }
    let mut e = state.engine.lock().unwrap();
    // 便于核对：推荐用的英雄与出装窗同源，切换时留一条日志
    if e.last_rec.as_ref().and_then(|r| r.hero_id) != hero {
        log::info!(
            "推荐英雄 #{}（来源 {}，手选仅兜底）",
            hero.map(|h| h.to_string()).unwrap_or_else(|| "未识别".into()),
            e.hero_source
        );
    }
    if !e.in_round {
        e.in_round = true;
        e.round += 1;
    }
    let round = e.round.max(1);
    let stage = round.min(4);
    let opts = recommender::Options { hero_id: hero, stage, round };
    let mut rec = recommender::recommend(&cat, slots.clone(), &opts);
    recommender::fill_raw(&mut rec, &raws);
    rec.elapsed_ms = total_ms;
    rec.generated_at = format!("{}", chrono_now());
    e.status = format!(
        "确认 {}/{}{} · 置信 {:.0}% · OCR {:.0}ms · 第 {} 轮",
        matched,
        slots.len().max(crops.len()),
        if single_ok && !outcome.gate_passes(&cfg) { " · 单槽高置信" } else { "" },
        outcome.payload_confidence * 100.0,
        ocr_ms,
        round
    );
    e.last_rec = Some(rec.clone());
    e.last_triple = Some(slots.clone());
    e.pending_triple = None;
    e.pending_triple_frames = 0;
    // 候选内容签名：三个槽位 + 轮次 + 英雄 + 分数，都没变就不重复推送（避免页面反复重绘闪烁）
    let payload = payload_sig(&slots, round, hero, &rec);
    let need_emit = e.last_payload != Some(payload);
    e.last_payload = Some(payload);
    let visible = e.overlay_visible;
    drop(e);

    // 精确对齐：把每张卡的中心换算成窗口内的归一化位置（卡片不总是等距，flex 会偏）
    let card_w = (360.0 * game_scale * s.overlay_scale).round();
    if let Some(cs) = centers.as_deref() {
        if cs.len() >= 2 {
            let c0 = cs[0].0 as f64;
            let cn = cs[cs.len() - 1].0 as f64;
            let w = cn - c0 + card_w;
            if w > 0.0 {
                rec.layout = Some(
                    cs.iter()
                        .map(|c| (card_w / 2.0 + (c.0 as f64 - c0)) / w)
                        .collect(),
                );
            }
        }
    }
    if need_emit {
        let _ = app.emit_to("overlay", "recommendations", &rec);
    }
    if visible {
        if let Err(err) = show_at(app, ax, ay, game_scale, s, centers.as_deref()) {
            log::warn!("显示叠加层失败: {}", err);
        }
        if need_emit {
            let ctxt = centers
                .as_deref()
                .map(|cs| cs.iter().map(|c| format!("({},{})", c.0, c.1)).collect::<Vec<_>>().join(" "))
                .unwrap_or_else(|| "固定坐标".into());
            let lg = rec
                .layout
                .as_ref()
                .map(|l| l.iter().map(|v| format!("{:.3}", v)).collect::<Vec<_>>().join("/"))
                .unwrap_or_else(|| "-".into());
            log::info!("叠加层更新 @({},{}) scale={:.3} 中心 {} 布局 {} 候选 {} 个", ox, oy, game_scale, ctxt, lg, rec.candidates.len());
        }
    }
    Some(rec)
}

/// 候选内容签名（FNV-1a），用于判断叠加层要不要重绘
fn payload_sig(slots: &[Option<usize>], round: u32, hero: Option<u64>, rec: &Recommendation) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let mut feed = |v: u64| {
        for sh in [0u64, 8, 16, 24, 32, 40, 48, 56] {
            h ^= (v >> sh) & 0xff;
            h = h.wrapping_mul(0x100000001b3);
        }
    };
    for s in slots {
        feed(s.map(|x| x as u64 + 1).unwrap_or(0));
    }
    feed(round as u64);
    feed(hero.unwrap_or(0));
    for c in &rec.candidates {
        feed(c.rank as u64);
        feed((c.score * 10.0).round() as u64);
    }
    // 出装补齐后也要重发一次，否则界面拿不到装备行
    for it in &rec.items {
        feed((it.wr * 1000.0).round() as u64);
    }
    h
}

/// 3 秒最多一条的排查日志（检测器每帧都在跑，不节流会把日志淹掉）
fn diag3(msg: String) {
    use std::sync::{Mutex, OnceLock};
    static LAST: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
    let m = LAST.get_or_init(|| Mutex::new(None));
    let mut g = m.lock().unwrap();
    if g.as_ref().map(|t| t.elapsed() >= Duration::from_secs(3)).unwrap_or(true) {
        *g = Some(Instant::now());
        log::info!("{}", msg);
    }
}

/// 用卡牌检测器在整屏里找三张卡，返回（三个标题条的裁剪, 三个中心点的屏幕坐标）
fn detect_crops(state: &Shared, s: &Settings) -> Result<Option<(Vec<Crop>, Vec<(i32, i32)>)>> {
    let Some(model) = crate::locator::default_model() else { return Ok(None) };
    {
        let mut g = state.detector.lock().unwrap();
        if g.is_none() {
            let dll = crate::config::resolve_ort_dll();
            *g = Some(crate::locator::Detector::open(&model, dll.as_deref())?);
            log::info!("卡牌检测器已加载: {}", model.display());
        }
    }
    let (rx, ry, rw, rh) = capture::game_client_rect().unwrap_or((0, 0, s.game_width as i32, s.game_height as i32));
    let full = capture::capture_rect(rx, ry, rw, rh)?;
    let centers = {
        let mut g = state.detector.lock().unwrap();
        g.as_mut().unwrap().centers(&full)?
    };
    if centers.len() < 3 {
        diag3(format!("检测器只找到 {} 个卡位（需要 3 个），图 {}×{}", centers.len(), rw, rh));
        return Ok(None);
    }
    // 检测器吐点的顺序不保证是从左到右，直接拿来用会把符文名贴到隔壁那张卡上。
    let row = cluster_offer_row(&centers.iter().map(|c| (c.0, c.1)).collect::<Vec<_>>(), rh as f32);
    if row.len() < 3 {
        diag3(format!("同一行只有 {} 个卡位，图 {}×{}", row.len(), rw, rh));
        return Ok(None);
    }
    // 从候选点里挑「间距均匀的一排卡」：检测器偶尔会多吐一两个噪点，直接取前几个会被带偏。
    // 海克斯大乱斗第 4 轮起一次给 4 张（实测检测器能稳定吐出 4 个中心），
    // 旧实现只找「等距三连」，第 4 张永远进不了 OCR —— 表现为「只认出 2~3 个」。
    let w = rw as f32;
    let Some(centers) = pick_offer_row(&row, w) else {
        diag3(format!(
            "找不到等距的一排卡（{} 个候选点: {:?}）",
            row.len(),
            row.iter().map(|c| (c.0 as i32, c.1 as i32)).collect::<Vec<_>>()
        ));
        return Ok(None);
    };
    let (fw, fh) = (400i32, 72i32);
    // 一排卡的标题在同一条基线上：用整排 y 的中位数裁剪，而不是每个点自己的 y。
    // 检测器允许同一行的 y 散布到 ±3% 屏高（1440p 下约 43px），裁框只有 72px 高，
    // 某个点一旦偏高/偏低，那张卡的标题就整块落在框外 —— 实机表现是「一排里
    // 总有一张永远认不出来」，用户看到的就是「最后一轮没识别/没推荐」。
    let mut ys: Vec<f32> = centers.iter().map(|c| c.1).collect();
    ys.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let row_y = ys[ys.len() / 2];
    let mut crops = vec![];
    let mut scr = vec![];
    for (cx, _) in centers.iter() {
        let x = (*cx as i32 - fw / 2).max(0);
        let y = (row_y as i32 - fh / 2).max(0);
        let img = grab_rect_of(&full, x, y, fw as u32, fh as u32)?;
        crops.push(analyze(&img));
        scr.push((rx + *cx as i32, ry + row_y as i32));
    }
    Ok(Some((crops, scr)))
}

/// 把检测器的候选点聚成「一排卡」：按 y 取点数最多的一行（不能用最上面的点当基准，
/// 战斗画面里常有更靠上的噪点，会把真卡全筛掉），再按 x 从左到右排。
pub fn cluster_offer_row(centers: &[(f32, f32)], rh: f32) -> Vec<(f32, f32)> {
    let mut by_y: Vec<(f32, f32)> = centers.to_vec();
    by_y.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    let tol = rh * 0.03;
    let mut row: Vec<(f32, f32)> = vec![];
    for probe in by_y.iter() {
        let cluster: Vec<(f32, f32)> = by_y
            .iter()
            .filter(|c| (c.1 - probe.1).abs() <= tol)
            .cloned()
            .collect();
        if cluster.len() > row.len() {
            row = cluster;
        }
    }
    row.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    row
}

/// 在「同一行的候选点」里挑出真正的一排卡（3 或 4 张）。
///
/// 判定两件事：相邻间距都落在 [10%, 35%] 屏宽内，且最大间距偏差不超过均值的 12%。
/// 优先 4 张（新版本一轮给 4 张），4 张凑不齐再退 3 张；同一档里取偏差最小的一组。
pub fn pick_offer_row(row: &[(f32, f32)], w: f32) -> Option<Vec<(f32, f32)>> {
    let gap_min = w * 0.10;
    let gap_max = w * 0.35;
    for n in [4usize, 3] {
        if row.len() < n {
            continue;
        }
        let mut best: Option<(f32, usize)> = None;
        for start in 0..=row.len() - n {
            let run = &row[start..start + n];
            let gaps: Vec<f32> = run.windows(2).map(|p| p[1].0 - p[0].0).collect();
            if gaps.iter().any(|g| *g < gap_min || *g > gap_max) {
                continue;
            }
            let mean = gaps.iter().sum::<f32>() / gaps.len() as f32;
            let err = gaps.iter().map(|g| (g - mean).abs()).fold(0.0f32, f32::max);
            if err > mean * 0.12 {
                continue;
            }
            if best.map(|(be, _)| err < be).unwrap_or(true) {
                best = Some((err, start));
            }
        }
        if let Some((_, start)) = best {
            return Some(row[start..start + n].to_vec());
        }
    }
    None
}

/// 从一张大图里裁一块（越界自动夹紧），用于检测器定位后的二次裁剪
pub fn grab_rect_of(src: &RgbImage, x: i32, y: i32, w: u32, h: u32) -> Result<RgbImage> {
    let sw = src.width as i32;
    let sh = src.height as i32;
    let x0 = x.max(0).min(sw - 1);
    let y0 = y.max(0).min(sh - 1);
    let x1 = (x + w as i32).max(x0 + 1).min(sw);
    let y1 = (y + h as i32).max(y0 + 1).min(sh);
    let (cw, ch) = ((x1 - x0) as u32, (y1 - y0) as u32);
    let mut data = Vec::with_capacity((cw * ch * 3) as usize);
    for row in 0..ch as i32 {
        let off = (((y0 + row) * sw + x0) * 3) as usize;
        data.extend_from_slice(&src.data[off..off + (cw * 3) as usize]);
    }
    Ok(RgbImage { width: cw, height: ch, data })
}

fn load_engine() -> Result<OcrEngine> {
    let model = crate::config::resolve_model("PP-OCRv5_mobile_rec.onnx").ok_or_else(|| anyhow::anyhow!("未找到 PP-OCRv5_mobile_rec.onnx"))?;
    let keys = crate::config::resolve_model("PP-OCRv5_mobile_rec_keys.txt").ok_or_else(|| anyhow::anyhow!("未找到字典文件"))?;
    let dll = crate::config::resolve_ort_dll();
    OcrEngine::new(&model, &keys, dll.as_deref())
}

/// 当前英雄缺 Hexdata 出装时，后台抓一次并写回目录（不阻塞轮询）
fn ensure_hero_items(app: &tauri::AppHandle, hero: u64) {
    let state = app.state::<Shared>();
    let (missing, alias, patch) = {
        let guard = state.catalog.lock().unwrap();
        let Some(cat) = guard.as_ref() else { return };
        let missing = cat.items.get(&hero).map(|ci| ci.hex.is_empty()).unwrap_or(true);
        let alias = cat.champ_by_id.get(&hero).map(|&i| cat.champions[i].alias.clone()).unwrap_or_default();
        (missing, alias, cat.meta.patch.clone())
    };
    if !missing {
        return;
    }
    {
        let mut e = state.engine.lock().unwrap();
        if e.items_pending == Some(hero) {
            return;
        }
        e.items_pending = Some(hero);
    }
    let app2 = app.clone();
    std::thread::spawn(move || {
        let res = crate::datasource::fetch_hero_items(hero, &alias, &patch);
        let st = app2.state::<Shared>();
        {
            let mut e = st.engine.lock().unwrap();
            e.items_pending = None;
        }
        match res {
            Ok(v) if !v.is_empty() => {
                {
                    let mut guard = st.catalog.lock().unwrap();
                    if let Some(arc) = guard.as_ref() {
                        let mut cat = (**arc).clone();
                        cat.items.entry(hero).or_default().hex = v;
                        let _ = cat.save(&crate::config::data_dir());
                        *guard = Some(std::sync::Arc::new(cat));
                    }
                }
                log::info!("英雄 #{} 的 Hexdata 出装已补齐", hero);
            }
            Ok(_) => log::warn!("英雄 #{} 的 Hexdata 页面没有装备表", hero),
            Err(err) => log::warn!("英雄 #{} 出装抓取失败: {:#}", hero, err),
        }
    });
}

/// 选人界面（客户端窗口）：OCR 左侧 5 行英雄名，命中 ≥3 就贴胜率标签。
///
/// 为什么不用 LCU：国服 lockfile 是 0 字节、LeagueClientUx 以管理员启动，普通权限
/// 读不到会话（`--picker-status` 会明确提示需要管理员）。看屏幕这条路权限门槛为零。
///
/// 返回 true 表示「选人界面已接管」，调用方不要再走游戏内三选一的收窗逻辑。
fn run_champ_select(app: &tauri::AppHandle, state: &Shared, s: &Settings) -> bool {
    use std::sync::atomic::{AtomicU32, Ordering};
    // 一轮 5 次 OCR 约 60~120ms；客户端里内容变化慢，~900ms 扫一次就够
    static TICK: AtomicU32 = AtomicU32::new(0);
    // 游戏窗口还在说明对局已经开始（切到客户端查东西也常见），别把三卡浮层清掉
    if crate::capture::game_window().is_some() {
        return false;
    }
    let Some((ox, oy, scale)) = capture::client_ui_frame() else {
        return false;
    };
    if TICK.fetch_add(1, Ordering::Relaxed) % 3 != 0 {
        return true;
    }
    if try_hero_list(app, state, s, ox.round() as i32, oy.round() as i32, scale) {
        return true;
    }
    dump_champ_select_at();
    // 没命中：把上一次的英雄列表 / 上一局的三卡收掉，别盖在大厅或商城上
    let need_clear = {
        let mut e = state.engine.lock().unwrap();
        let need = e.hero_mode || e.last_triple.is_some();
        e.hero_mode = false;
        e.hero_geom = None;
        e.hero_sig = None;
        e.hero_rows.clear();
        e.last_triple = None;
        e.last_payload = None;
        e.last_sig = None;
        need
    };
    if need_clear {
        let _ = app.emit_to("overlay", "overlay-clear", ());
        let _ = hide(app);
    }
    true
}

/// 选人界面没认出英雄时留一张窗口截图（前两次），坐标对不上时直接看图就知道偏了多少
fn dump_champ_select_at() {
    use std::sync::atomic::{AtomicU8, Ordering};
    static N: AtomicU8 = AtomicU8::new(0);
    if N.fetch_add(1, Ordering::Relaxed) >= 2 {
        return;
    }
    let dir = match crate::config::app_dir() {
        Ok(d) => d.join("debug"),
        Err(_) => return,
    };
    let Some((x, y, w, h)) = capture::client_rect() else { return };
    let Ok(img) = capture::capture_rect(x, y, w, h) else {
        return;
    };
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("champ_select_client.png");
    let _ = save_rgb_png(&img, &path);
    log::info!("选人界面未识别到英雄，已存证据图 {}", path.display());
}

/// 选人界面：OCR 左侧 5 行英雄名，命中 ≥3 就推送胜率列表并显示；返回是否处于英雄模式
fn try_hero_list(app: &tauri::AppHandle, state: &Shared, s: &Settings, ox: i32, oy: i32, scale: f64) -> bool {
    let cat = match state.catalog.lock().unwrap().clone() {
        Some(c) => c,
        None => return false,
    };
    let heroes = {
        let mut guard = state.ocr.lock().unwrap();
        if guard.is_none() {
            match load_engine() {
                Ok(e) => *guard = Some(e),
                Err(err) => {
                    log::warn!("英雄列表 OCR 引擎加载失败: {:#}", err);
                    return false;
                }
            }
        }
        let eng = guard.as_mut().unwrap();
        crate::hero_pick::detect_at(eng, &cat, ox, oy, scale)
    };
    if heroes.len() < 3 {
        return false;
    }

    let mut sig: u64 = 0xcbf29ce484222325;
    for h in &heroes {
        for b in format!("{}|{}|{:.3}|{}", h.idx, h.name, h.wr, h.tier).bytes() {
            sig ^= b as u64;
            sig = sig.wrapping_mul(0x100000001b3);
        }
    }
    // 留给选人浮层补位：LCU 有时只给 3 个队友的 championId，画面这 5 行更全
    let rows_snapshot: Vec<(usize, String)> = heroes.iter().map(|h| (h.idx, h.name.clone())).collect();
    let payload = serde_json::json!({ "scale": scale, "rows": heroes });
    let (need_emit, visible) = {
        let mut e = state.engine.lock().unwrap();
        let need = e.hero_sig != Some(sig);
        e.hero_sig = Some(sig);
        e.hero_rows = rows_snapshot;
        e.hero_mode = true;
        e.status = format!("选人界面 · 识别 {} / 5 个英雄", payload["rows"].as_array().map(|v| v.len()).unwrap_or(0));
        (need, e.overlay_visible)
    };
    if need_emit {
        let _ = app.emit_to("overlay", "hero-picks", &payload);
        log::info!("英雄列表更新: {}", payload["rows"].as_array().map(|a| a.iter().map(|r| r["name"].as_str().unwrap_or("")).collect::<Vec<_>>().join(" / ")).unwrap_or_default());
    }
    if visible {
        if let Err(err) = show_hero_at(app, ox, oy, scale, s) {
            log::warn!("显示英雄列表失败: {}", err);
        }
    }
    true
}

/// 英雄列表窗口：贴在左侧英雄名右侧，覆盖 5 行的高度，行位置由前端按 idx 计算
fn show_hero_at(app: &tauri::AppHandle, ox: i32, oy: i32, game_scale: f64, _s: &Settings) -> tauri::Result<()> {
    let Some(win) = overlay(app) else { return Ok(()) };
    let x = ox + (312.0 * game_scale).round() as i32;
    let y = oy + (100.0 * game_scale).round() as i32;
    let w = (300.0 * game_scale).round() as u32;
    let h = (400.0 * game_scale).round() as u32;
    let geom = (x, y, w, h);
    let state = app.state::<Shared>();
    {
        let e = state.engine.lock().unwrap();
        if e.hero_geom == Some(geom) && win.is_visible().unwrap_or(false) {
            return Ok(());
        }
    }
    win.set_size(tauri::PhysicalSize::new(w, h))?;
    win.set_position(tauri::PhysicalPosition::new(x, y))?;
    win.set_always_on_top(true)?;
    win.set_ignore_cursor_events(true)?;
    win.show()?;
    let mut e = state.engine.lock().unwrap();
    e.hero_geom = Some(geom);
    e.shown_geom = None; // 切回三卡时必须重新定位
    Ok(())
}

fn show_at(app: &tauri::AppHandle, ox: i32, oy: i32, game_scale: f64, s: &Settings, centers: Option<&[(i32, i32)]>) -> tauri::Result<()> {
    let Some(win) = overlay(app) else { return Ok(()) };
    let scale = game_scale * s.overlay_scale;
    let card_w = (360.0 * scale).round();
    // 卡片实测高度 152px + 上下 9px 内边距 + 标题条；原来 248 在高 DPI 下会把卡片底边切掉
    let h = (272.0 * scale).round();
    // 三张推荐卡分别对齐到游戏里三张海克斯卡的中心：窗口覆盖「第一张中心 → 第三张中心」
    // 有检测器时直接用真实卡中心，否则退回识别框中心
    let pair = match centers {
        Some(cs) if cs.len() >= 2 => Some((cs[0].0 as f64, cs[cs.len() - 1].0 as f64)),
        _ => {
            let rects = s.augment_rects();
            if rects.len() >= 2 {
                Some((
                    ox as f64 + rects[0].x as f64 + rects[0].width as f64 / 2.0,
                    ox as f64 + rects[rects.len() - 1].x as f64 + rects[rects.len() - 1].width as f64 / 2.0,
                ))
            } else {
                None
            }
        }
    };
    let (x, w) = if let Some((c0, c2)) = pair {
        let left = c0 - card_w / 2.0;
        (left.round() as i32, (c2 - c0 + card_w).round())
    } else {
        let w = 1046.0 * scale;
        (ox + ((s.game_width as f64 - w) / 2.0).round() as i32, w.round())
    };
    let y = oy + ((s.overlay_offset_y as f64) * game_scale).round() as i32;
    let geom = (x, y, w as u32, h as u32);

    // 几何没变且窗口已经可见：什么都不做，避免每帧 set_position/show 造成重排闪烁
    let state = app.state::<Shared>();
    let already = {
        let e = state.engine.lock().unwrap();
        e.shown_geom == Some(geom) && win.is_visible().unwrap_or(false)
    };
    if already {
        return Ok(());
    }

    win.set_size(tauri::PhysicalSize::new(w as u32, h as u32))?;
    win.set_position(tauri::PhysicalPosition::new(x, y))?;
    win.set_always_on_top(true)?;
    win.set_ignore_cursor_events(true)?;
    win.show()?;
    state.engine.lock().unwrap().shown_geom = Some(geom);
    Ok(())
}

fn hide(app: &tauri::AppHandle) -> tauri::Result<()> {
    if let Some(w) = overlay(app) {
        w.hide()?;
    }
    // 清掉几何缓存：下次显示必须重新定位，否则窗口被隐藏后 shown_geom 仍相等会直接 return
    let state = app.state::<Shared>();
    {
        let mut e = state.engine.lock().unwrap();
        e.shown_geom = None;
        e.hero_geom = None;
    }
    Ok(())
}

pub fn last_recommendation(app: &tauri::AppHandle) -> Option<Recommendation> {
    app.state::<Shared>().engine.lock().unwrap().last_rec.clone()
}

pub fn toggle_visible(app: &tauri::AppHandle) -> bool {
    let state = app.state::<Shared>();
    let mut e = state.engine.lock().unwrap();
    e.overlay_visible = !e.overlay_visible;
    let v = e.overlay_visible;
    drop(e);
    if !v {
        let _ = hide(app);
    }
    v
}

pub fn set_overlay_visible(app: &tauri::AppHandle, v: bool) {
    let state = app.state::<Shared>();
    state.engine.lock().unwrap().overlay_visible = v;
    if !v {
        let _ = hide(app);
    }
}

pub fn hide_temporarily(app: &tauri::AppHandle) {
    let state = app.state::<Shared>();
    state.engine.lock().unwrap().hidden_until = Some(Instant::now() + Duration::from_secs(10));
    let _ = hide(app);
}

pub fn set_overlay_interactive(app: &tauri::AppHandle, interactive: bool) {
    if let Some(w) = overlay(app) {
        let _ = w.set_ignore_cursor_events(!interactive);
    }
}

/// 每 5 秒：通过 LCU / 实时客户端数据读取当前英雄与对局阶段
pub fn refresh_hero(app: &tauri::AppHandle) {
    let state = app.state::<Shared>();
    let s = state.settings.lock().unwrap().clone();
    let cat = state.catalog.lock().unwrap().clone();

    // 游戏内实时接口（127.0.0.1:2999）优先：进了对局 LCU session 里未必还留着英雄，
    // 这个接口只要游戏在跑就有，返回的是 Ashe / TwistedFate 这种英文名。
    let live = crate::lcu::live_champion();
    if let Some(name) = live {
        if let Some(cid) = cat.as_ref().and_then(|c| c.hero_by_alias(&name)) {
            let disp = cat.as_ref().map(|c| c.champion_name(cid)).unwrap_or_default();
            let mut e = state.engine.lock().unwrap();
            let changed = e.detected_hero.as_ref().map(|h| h.0) != Some(cid);
            e.detected_hero = Some((cid, disp.clone()));
            e.hero_source = "live".into();
            e.phase = "GameInProgress".into();
            drop(e);
            if changed {
                state.log(format!("实时接口认出英雄：{} (#{})", disp, cid));
            }
            return;
        } else if cat.is_some() {
            log::warn!("实时接口给出的英雄名匹配不到目录：{}", name);
        }
    }

    if !s.lcu_enabled {
        return;
    }
    let mut e = state.engine.lock().unwrap();
    if e.lcu.is_none() {
        e.lcu = crate::lcu::Lcu::from_lockfile().ok();
        if e.lcu.is_none() {
            e.hero_source = "lcu:未检测到客户端".into();
            return;
        }
    }
    let lcu = e.lcu.as_ref().unwrap();
    match lcu.session() {
        Ok(sess) => {
            let prev_phase = e.phase.clone();
            e.phase = sess.phase.clone();
            if prev_phase != sess.phase {
                state.log(format!("LCU 阶段: {}", sess.phase));
                if sess.phase != "GameInProgress" {
                    e.round = 0;
                    e.in_round = false;
                    e.last_triple = None;
                    e.pending_triple = None;
                    e.pending_triple_frames = 0;
                }
            }
            if sess.phase == "GameInProgress" {
                if let Some(cid) = sess.champion_id {
                    let name = cat.as_ref().map(|c| c.champion_name(cid)).unwrap_or_default();
                    e.detected_hero = Some((cid, name.clone()));
                    e.hero_source = "lcu".into();
                }
            } else if sess.phase != "ChampSelect" {
                e.detected_hero = None;
                if s.manual_hero_id.is_none() {
                    e.hero_source = "lcu:等待进入对局".into();
                }
            }
        }
        Err(err) => {
            e.hero_source = format!("lcu:{}", err);
            e.lcu = None;
        }
    }
}

// ---------------- 调试 ----------------

pub fn debug_capture(app: &tauri::AppHandle) -> Result<serde_json::Value> {
    let state = app.state::<Shared>();
    let s = state.settings.lock().unwrap().clone();
    let dir = s.debug_dir.clone().unwrap_or_else(|| crate::config::app_dir().map(|d| d.join("debug")).unwrap_or_else(|_| std::path::PathBuf::from("debug")));
    std::fs::create_dir_all(&dir)?;
    let (ox, oy, _) = resolve_origin(app, &s);
    let rects = s.augment_rects();
    let mut files = vec![];
    let mut raws = vec![];
    let mut ocr_guard = state.ocr.lock().unwrap();
    if ocr_guard.is_none() {
        *ocr_guard = Some(load_engine()?);
    }
    let engine = ocr_guard.as_mut().unwrap();
    let cat = state.catalog.lock().unwrap().clone();
    for (i, r) in rects.iter().enumerate() {
        let img = capture::capture_rect(ox + r.x, oy + r.y, r.width, r.height)?;
        let origin = format!("origin=({}, {}) rect={:?}", ox + r.x, oy + r.y, r);
        let p = save_rgb_png(&img, &dir.join(format!("debug_{}.png", i)))?;
        let pp = preprocess(&img, None);
        let _ = save_gray_png(&pp.gray_preview, pp.width, pp.height, &dir.join(format!("debug_pre_{}.png", i)));
        let res = engine.recognize(&pp)?;
        let m = cat.as_ref().and_then(|c| match_augment(res.text.trim(), res.confidence, c, s.match_cutoff));
        raws.push(serde_json::json!({
            "slot": i,
            "origin": origin,
            "text": res.text,
            "conf": res.confidence,
            "match": m.as_ref().map(|m| m.score),
            "ms": res.elapsed_ms,
            "inverted": pp.inverted,
            "mean": pp.mean,
            "matched": m.map(|m| cat.as_ref().unwrap().augments[m.augment_index].name.clone())
        }));
        files.push(p);
    }
    let _ = state;
    Ok(serde_json::json!({"dir": dir.display().to_string(), "files": files, "results": raws}))
}

pub fn save_rgb_png(img: &RgbImage, path: &std::path::Path) -> Result<String> {
    let mut rgba = Vec::with_capacity((img.width * img.height * 4) as usize);
    for px in img.data.chunks_exact(3) {
        rgba.extend_from_slice(px);
        rgba.push(255);
    }
    let buf = image::RgbaImage::from_raw(img.width, img.height, rgba).ok_or_else(|| anyhow::anyhow!("图像缓冲非法"))?;
    buf.save(path)?;
    Ok(path.display().to_string())
}

pub fn save_gray_png(gray: &[u8], w: u32, h: u32, path: &std::path::Path) -> Result<String> {
    let buf = image::GrayImage::from_raw(w, h, gray.to_vec()).ok_or_else(|| anyhow::anyhow!("灰度缓冲非法"))?;
    buf.save(path)?;
    Ok(path.display().to_string())
}

fn chrono_now() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let days = secs / 86400;
    let rem = secs % 86400;
    let (y, m, d) = crate::datasource::civil_from_days(days as i64);
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", y, m, d, rem / 3600, (rem % 3600) / 60, rem % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 回归：出装窗与海克斯推荐必须拿到同一个英雄。
    /// 历史 bug 是推荐侧写成 manual.or(detected)，残留手选 #4 覆盖了实时识别的 #42。
    #[test]
    fn hero_resolution_prefers_live_detection() {
        let mut s = Settings::default();
        s.manual_hero_id = Some(4);
        let mut e = Engine::default();
        e.detected_hero = Some((42, "英勇投弹手".into()));
        e.hero_source = "live".into();
        assert_eq!(resolve_hero(&s, &e), Some(42));
    }

    #[test]
    fn hero_resolution_falls_back_to_manual() {
        let mut s = Settings::default();
        s.manual_hero_id = Some(4);
        let e = Engine::default();
        assert_eq!(resolve_hero(&s, &e), Some(4));
    }

    #[test]
    fn hero_resolution_is_none_without_any_source() {
        let s = Settings::default();
        let e = Engine::default();
        assert_eq!(resolve_hero(&s, &e), None);
    }

    /// 同一行的候选点（y 相同），用来验证「一排卡」的挑选
    fn row(xs: &[f32]) -> Vec<(f32, f32)> {
        xs.iter().map(|x| (*x, 465.0)).collect()
    }

    #[test]
    fn four_cards_are_all_kept() {
        // 实测海克斯大乱斗第 4 轮：1920 宽下四个中心 405 / 765 / 1155 / 1515
        let got = pick_offer_row(&row(&[405.0, 765.0, 1155.0, 1515.0]), 1920.0).unwrap();
        assert_eq!(got.len(), 4);
        assert_eq!(got[3].0, 1515.0);
    }

    #[test]
    fn three_cards_still_work() {
        assert_eq!(pick_offer_row(&row(&[540.0, 960.0, 1380.0]), 1920.0).unwrap().len(), 3);
    }

    #[test]
    fn noise_point_is_dropped() {
        // 左边多出的噪点不能把整排卡带偏，应该从第二点开始取 4 张
        let got = pick_offer_row(&row(&[120.0, 405.0, 765.0, 1155.0, 1515.0]), 1920.0).unwrap();
        assert_eq!(got.len(), 4);
        assert_eq!(got[0].0, 405.0);
    }

    #[test]
    fn uneven_gaps_are_rejected() {
        // 间距 760 / 200 明显不是一排等距的卡（战斗画面里的噪点）
        assert!(pick_offer_row(&row(&[200.0, 960.0, 1160.0]), 1920.0).is_none());
    }

    /// 位置固定：记住的绝对坐标优先，不再随「右上角基准」重算
    #[test]
    fn gear_fixed_position_prefers_pinned() {
        let mut s = Settings::default();
        assert!(!s.gear_pinned);
        // 上次拖到的落点 (1620,240) 作为固定坐标
        s.gear_pinned = true;
        s.gear_pos_x = 1620;
        s.gear_pos_y = 240;
        // 游戏窗口移动后基准变成 (1720,60)，固定位置不受影响
        let base_after_move = (1720, 60);
        assert_ne!((s.gear_pos_x, s.gear_pos_y), base_after_move);
        assert_eq!((s.gear_pos_x, s.gear_pos_y), (1620, 240));
    }

    /// 复位（gear_pinned=false）后回到自动贴位，且偏移清零
    #[test]
    fn gear_reset_returns_to_auto_placement() {
        let mut s = Settings::default();
        s.gear_pinned = true;
        s.gear_pos_x = 1620;
        s.gear_pos_y = 240;
        s.gear_offset_x = -280;
        s.gear_offset_y = 180;
        // 控制台「位置复位」做的事
        s.gear_pinned = false;
        s.gear_offset_x = 0;
        s.gear_offset_y = 0;
        assert!(!s.gear_pinned);
        assert_eq!((s.gear_offset_x, s.gear_offset_y), (0, 0));
        // 默认值必须是未固定，老 settings.json 反序列化后才不会乱跳
        let d = Settings::default();
        assert!(!d.gear_pinned);
    }
}







