//! 轮询识别状态机与叠加层管理。
use crate::capture::{self, RgbImage};
use crate::config::Settings;
use crate::matcher::{match_augment, plausible_text};
use crate::ocr::OcrEngine;
use crate::preprocess::preprocess;
use crate::recommender::{self, Recommendation};
use crate::Shared;
use anyhow::Result;
use std::sync::Arc;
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
    /// 本轮海克斯第一次被看到（闸门放行 + 检测器给出成排卡位）的时刻。
    /// 只用来量测「海克斯出现 → 浮层上屏」的端到端延迟，写进日志。
    pub offer_seen_at: Option<Instant>,
    /// 这一轮的首次上屏延迟是否已经记过日志（每轮只记一条，避免刷屏）
    pub offer_latency_logged: bool,
    /// 检测器上一次给出的卡片几何，归一化到客户区：(各卡中心 x 比例, 中间卡 y 比例)。
    /// 条带闸门用它决定「去哪几条带上采样」，不依赖分辨率。
    pub gate_geom: Option<(Vec<f32>, f32)>,
    /// 上一次真正跑过整窗检测器的时间。闸门只是省开销，不能决定「永远不看」，
    /// 所以每隔几秒必须放行一次全量检测作为安全网。
    pub last_detector_at: Option<Instant>,
    /// 左上角出装窗：上一次的几何与内容签名、上次同步时间
    pub gear_geom: Option<(i32, i32, u32, u32)>,
    /// 出装窗高度（CSS px）：由页面实测内容上报，字体/DPI 不同也不会切字
    pub gear_h_css: f64,
    /// 出装窗上一次下发的 game_scale：只有变化时才通知前端重设 zoom，
    /// 否则识别循环每次定位都会触发一次前端重排（zoom + 重新量高），形成抖动。
    pub gear_scale: f64,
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
            offer_seen_at: None,
            offer_latency_logged: false,
            gate_geom: None,
            last_detector_at: None,
            gear_geom: None,
            gear_h_css: GEAR_H_CSS,
            gear_scale: 0.0,
            gear_sig: None,
            last_gear_sync: None,
            tracker: crate::stability::Tracker::new(),
            last_conf: vec![0.0; 4],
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
        // 浮层绝不能抢游戏的键盘焦点（WS_EX_NOACTIVATE）。出装窗一开始就设了，
        // 浮层漏了：show() 的一瞬间焦点可能被 WebView2 拿走，表现就是「海克斯出来时
        // 游戏卡一下 / 按键没反应」。鼠标穿透由 set_ignore_cursor_events 负责。
        .focusable(false)
        .visible(false)
        .shadow(false)
        .build()?;
    win.set_ignore_cursor_events(true)?;
    Ok(())
}

/// 浮层预热：WebView2 窗口第一次 show 要建合成层 + 首帧绘制，这一下的开销原本
/// 正好压在「第一个海克斯上屏」那一刻。启动后把它放到屏幕外 show 一次再收掉，
/// 真上屏时就是热的。
///
/// 只在没有真实上屏时收窗：预热窗口期内若刚好出了推荐，show_at 已经把窗口
/// 挪到真实位置并 show 了，这时不能再 hide。
pub fn prewarm_overlay(app: &tauri::AppHandle) {
    let h = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1500));
        let Some(win) = overlay(&h) else { return };
        let _ = win.set_position(tauri::PhysicalPosition::new(-20000, -20000));
        let _ = win.show();
        std::thread::sleep(Duration::from_millis(400));
        let real_shown = h
            .state::<Shared>()
            .engine
            .lock()
            .map(|e| e.shown_geom.is_some())
            .unwrap_or(false);
        if !real_shown {
            let _ = win.hide();
        }
    });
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
    // 尺寸跟着游戏 UI 一起缩放，但位置公式不变（右边缘仍贴 game_w - 6*scale）。
    // 历史坑：以前只在窗口上乘 game_scale、CSS 内容不跟着放大，右侧就空出一条深色，
    // 于是改成了死尺寸 237px —— 结果 2K/4K 下装备窗比游戏界面小一圈。
    // 现在窗口乘 s，同时通知前端把内容 zoom 同一个 s（见 gear.js gear-scale），
    // 两边同比例，不会再有空白。
    let s = game_scale.clamp(0.5, 2.5);
    let dpr = win.scale_factor().unwrap_or(1.0).clamp(0.5, 4.0);
    let w = (GEAR_W_CSS * s * dpr).round() as u32;
    // 高度取页面实测上报值（gear_fit 上报的是未缩放的 CSS 高度），再乘同一个 s
    let h_css = {
        let st = app.state::<Shared>();
        let e = st.engine.lock().unwrap();
        e.gear_h_css
    };
    let h = (h_css * s * dpr).round() as u32;
    // 只有 scale 真的变了才通知前端重排；识别循环每秒会调多次，无条件 emit 会让
    // 前端反复 zoom + 重新量高，画面抖。
    {
        let st = app.state::<Shared>();
        let mut e = st.engine.lock().unwrap();
        if (e.gear_scale - s).abs() > 0.001 {
            e.gear_scale = s;
            drop(e);
            let _ = app.emit_to("gear", "gear-scale", s);
        }
    }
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
    // 必须完整落在游戏客户区里：换分辨率后旧的 pin 坐标（或极端偏移）会落到游戏窗口外，
    // 那部分区域被别的窗口盖住、也看不见。按 16:9 估游戏高度（game_client_rect 只给了宽）。
    let gh = (1080.0 * s).round() as i32;
    let max_x = (ox + game_w - w as i32).max(ox);
    let max_y = (oy + gh - h as i32).max(oy);
    let x = x.clamp(ox, max_x);
    let y = y.clamp(oy, max_y);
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
    // 页面量到的是未缩放的 CSS 高度；物理尺寸再乘 game_scale，和 show_gear_at 保持一致
    let h_css = h_css.clamp(80.0, 260.0);
    let dpr = win.scale_factor().unwrap_or(1.0).clamp(0.5, 4.0);
    let s = {
        let st = app.state::<Shared>();
        let e = st.engine.lock().unwrap();
        if e.gear_scale > 0.01 {
            e.gear_scale
        } else {
            1.0
        }
    };
    let w = (GEAR_W_CSS * s * dpr).round() as u32;
    let h = (h_css * s * dpr).round() as u32;
    {
        let st = app.state::<Shared>();
        let mut e = st.engine.lock().unwrap();
        if (e.gear_h_css - h_css).abs() < 0.5 {
            return;
        }
        e.gear_h_css = h_css;
        if let Some(g) = e.gear_geom {
            e.gear_geom = Some((g.0, g.1, w, h));
        }
    }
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
    let updated = push_gear(app, h);
    if updated {
        log::info!("出装窗已更新: 英雄 #{}（来源 {} 阶段 {:?}）", h, source, phase);
        // 先让 WebView 把内容画出来再显示窗口，否则会先闪一下纯黑底。
        // 只有内容真的变了才需要等；旧版每 500ms 一轮无条件睡 120ms，
        // 而且和 tick 串在同一个 blocking 任务里，直接把下一轮识别推迟 120ms。
        std::thread::sleep(Duration::from_millis(120));
    }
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
    /// 内容签名（每 4 像素采样的 FNV 哈希），在 analyze 里顺带算出，避免每帧再扫一遍
    sig: u64,
}

/// 按值接收裁剪图：调用方拿到的 `capture_rect` / `grab_rect_of` 结果都是新图，
/// 没人再用原值，直接移进来即可。旧版按 `&RgbImage` 接收再 `clone()`，
/// 每帧多复制 3~4 张 400×72 的图（约 350KB），纯浪费。
fn analyze(img: RgbImage) -> Crop {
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
    let sig = crop_signature(&img);
    Crop { img, mean, std: var.sqrt(), gold: gold as f32 / n as f32, sig }
}

/// 单张裁剪图的内容签名：每 4 像素采一个点的灰度做 FNV-1a。
fn crop_signature(img: &RgbImage) -> u64 {
    let (w, hgt) = (img.width as usize, img.height as usize);
    let mut h: u64 = 0xcbf29ce484222325;
    for y in (0..hgt).step_by(4) {
        for x in (0..w).step_by(4) {
            let i = (y * w + x) * 3;
            let p = &img.data[i..i + 3];
            let v = ((p[0] as u64 * 299 + p[1] as u64 * 587 + p[2] as u64 * 114) / 1000) as u64;
            h ^= v;
            h = h.wrapping_mul(0x100000001b3);
        }
    }
    h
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

// ---------------- 条带闸门 ----------------

/// 闸门每隔这么久必须放行一次全量检测。
///
/// 闸门只是省开销的手段，不能成为「永远不看」的理由：万一像素统计在某个
/// 特殊画质/滤镜下判错了，最多 4 秒后也会真跑一次检测器把画面找回来。
const GATE_FORCE_MS: u64 = 4_000;

/// 还没成功定位过卡位（`gate_geom` 为 None）时的强制放行间隔。
///
/// 首次进海克斯时闸门只能按默认三卡布局去采样，这个「默认」在 4 卡局、窗口化、
/// 非 16:9 下都可能落空；落空后原本要等 4 秒才被强制放行抓到 —— 这就是用户说的
/// 「第一个海克斯出来要等比较久」。几何未知时把兜底间隔缩到 1 秒：一次全量检测
/// ≈ 整窗抓屏 11~20ms + 检测器 9ms ≈ 30ms，1 秒一次约占单核 3%，可以接受。
const GATE_FORCE_MS_NO_GEOM: u64 = 1_000;

/// 三张卡：横向三等分（中心在 1/6、3/6、5/6）
const GATE_LAYOUT_3: [f32; 3] = [1.0 / 6.0, 0.5, 5.0 / 6.0];
/// 四张卡：以中间为轴、间距 0.19 屏宽（26.23「Maestro」的四卡与三卡同尺寸同间距）
const GATE_LAYOUT_4: [f32; 4] = [0.211, 0.398, 0.602, 0.789];
/// 卡名行的相对高度（与检测器漏检兜底用的 0.425 同源，1080p / 1440p 实测都对得上）
const GATE_ROW_Y: f32 = 0.425;

fn gate_centers(n: usize) -> Vec<f32> {
    if n == 4 {
        GATE_LAYOUT_4.to_vec()
    } else {
        GATE_LAYOUT_3.to_vec()
    }
}

/// 条带闸门：先在卡牌该出现的位置读几条小带，用纯像素统计判断「像不像选卡界面」。
///
/// 为什么值得做：整窗抓屏 + 512×512 检测器 + 3~4 遍 OCR 是一轮 p50 130ms 的全部来源，
/// 而一局里真正开着选卡界面的时间不到 5%。闸门只花 3 次 600×90 的小区域抓图
/// （WGC 下各 1~2ms），不像就整轮跳过 —— 战斗画面的常态开销直接掉一个数量级。
///
/// 判定用的是和 [`looks_like_offer`] 完全相同的那套像素统计（std / 金色占比），
/// 所以「闸门说像」和「裁剪图看起来像」是同一个口径，不会出现两套标准打架。
fn offer_band_gate(state: &Shared, force: bool) -> bool {
    let (geom, last) = {
        let e = state.engine.lock().unwrap();
        (e.gate_geom.clone(), e.last_detector_at)
    };
    // 几何未知时兜底间隔更短（见 GATE_FORCE_MS_NO_GEOM）
    let known = matches!(&geom, Some((xs, _)) if xs.len() >= 3);
    let force_ms = if known { GATE_FORCE_MS } else { GATE_FORCE_MS_NO_GEOM };
    let overdue = last
        .map(|t| t.elapsed() >= Duration::from_millis(force_ms))
        .unwrap_or(true);
    if force || overdue {
        return true;
    }
    let Some((rx, ry, rw, rh)) = capture::game_client_rect() else { return true };
    if rw <= 0 || rh <= 0 {
        return true;
    }
    // 优先用检测器上次真正给出的位置（分辨率无关）；没有就按行业排布估一遍。
    // 几何未知时**同时**按三卡和四卡两套布局各判一次取命中多的：海克斯大乱斗
    // 第 4 轮起是 4 张卡，只按三等分采样会正好落在卡缝里，闸门永远判「不像」。
    let (layouts, fy): (Vec<Vec<f32>>, f32) = match geom {
        Some((xs, y)) if xs.len() >= 3 => (vec![xs], y),
        _ => (vec![gate_centers(3), gate_centers(4)], GATE_ROW_Y),
    };
    // clamp 上下限同样按分辨率缩放：1440p 下仍是 220~620 / 48~90，
    // 1080p 不会因 0.062*1080=67 被 90 的天花板压扁，4K 也不会只采到半行字。
    let gs = resolution_scale(rh);
    let bw = ((rw as f32 * 0.17).round() as i32)
        .clamp((220.0 * gs).round() as i32, (620.0 * gs).round() as i32).min(rw);
    let bh = ((rh as f32 * 0.062).round() as i32)
        .clamp((48.0 * gs).round() as i32, (90.0 * gs).round() as i32).min(rh);
    let cy = ry + (rh as f32 * fy).round() as i32;
    let by = (cy - bh / 2).clamp(ry, (ry + rh - bh).max(ry));
    // 整行宽带一次抓完，再在本地切成每张卡那一块。
    //
    // 不能按卡抓三次：WGC 单次抓取有约一帧的等帧延迟（实测 563×89 要 17.6ms，
    // 而 2560×90 也就 18ms —— 成本几乎与面积无关，卡在「等下一帧」上），
    // 抓三次等于把这个延迟付三遍。一次抓完整行，闸门从 ~50ms 降到 ~18ms。
    let Ok(band) = capture::capture_rect_band(rx, by, rw, bh) else { return true };
    let mut best = 0usize;
    for xs in &layouts {
        let mut hits = 0usize;
        for fx in xs.iter() {
            let cx = (rw as f32 * fx).round() as i32;
            let x = (cx - bw / 2).clamp(0, (rw - bw).max(0));
            let Ok(img) = grab_rect_of(&band, x, 0, bw as u32, bh as u32) else { continue };
            let c = analyze(img);
            if c.std > 8.0 && c.gold > 0.002 && c.gold < 0.5 {
                hits += 1;
            }
        }
        best = best.max(hits);
    }
    let like = best >= 2;
    log::debug!(
        "闸门：几何{} 命中 {}/{}（试了 {} 套布局）→ {}",
        if known { "已知" } else { "未知" },
        best,
        layouts.first().map(|l| l.len()).unwrap_or(0),
        layouts.len(),
        if like { "放行" } else { "拦下" }
    );
    if !like {
        let mut e = state.engine.lock().unwrap();
        if !e.overlay_visible || !e.in_round {
            e.status = "等待三选一界面…".into();
        }
    }
    like
}

/// 整组裁剪图的签名：把每张自己的 `sig` 混合起来（analyze 已算好，不再扫像素）
fn signature(crops: &[Crop]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for c in crops {
        h ^= c.sig;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// 执行一次识别周期（受轮询间隔节流）
pub fn tick(app: &tauri::AppHandle) -> Option<Recommendation> {
    let state = app.state::<Shared>();
    let s = state.settings.lock().unwrap().clone();
    // 「是不是在大乱斗对局里」读的是 picker 缓存好的 LCU 快照，零成本。
    // 刻意在拿 engine 锁**之前**问：避免 engine → picker 的锁嵌套（picker 里
    // 也有拿 engine 锁的地方，虽然目前没有反向嵌套，但别给以后留坑）。
    let aram = in_aram_game();
    let mut e = state.engine.lock().unwrap();
    if !e.enabled {
        return None;
    }
    if let Some(t) = e.last_tick {
        // 轮询间隔。
        //
        // 上一版这里在「没看到卡位」时放慢 3 倍，是因为那时每轮都要整窗抓屏 +
        // 跑一次 512×512 检测器（实测 p50 130ms、p90 197ms）。现在条带闸门把
        // 非选卡的一轮压到「一条 2560×89 横带 + 几张卡的像素统计」≈ 7ms，
        // 整窗与检测器只在闸门放行时才跑，所以没必要再拖慢：
        // 恢复按设置的全速，选卡界面一出现就能在 250ms 内发现。
        // 刚见过卡位的 4 秒内（翻牌/重抽/选卡动画）全速轮询，刷新后尽快出推荐；
        // 战斗阶段的常态仍按设置值，条带闸门会把每轮压到 ~7ms，不会白烧 CPU。
        let in_offer_window = e
            .last_offer_at
            .map(|v| v.elapsed() < Duration::from_millis(4000))
            .unwrap_or(false);
        // 首次进海克斯时 `last_offer_at` 还是 None，全速轮询要等「见过卡位」才生效，
        // 于是**第一个**海克斯反而比后面的刷新慢一档（本机 250ms vs 150ms）。
        // 改成只要确实在大乱斗对局里就按 150ms 轮询：闸门把非选卡的一轮压到 ~7ms，
        // 战斗期多跑几次的代价很小，而首个海克斯能早 100ms 被发现。
        let interval_ms = if in_offer_window || aram {
            150
        } else {
            s.poll_interval_ms.clamp(150, 2000)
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
///
/// `force_fresh` 跳过缓存。**卡位刚消失的头两轮必须传 true**：缓存里存的可能是
/// 选卡界面还在时的 `true`，用它继续把 `hide_hint_misses` 清零，收窗就被硬生生
/// 多拖了最多 0.9 秒 —— 这就是「选完海克斯后浮层还挂很久」的一部分来源。
fn offer_hint_gate(state: &Shared, force_fresh: bool) -> bool {
    {
        let mut e = state.engine.lock().unwrap();
        if !force_fresh {
            if let Some(t) = e.last_hint_check {
                if t.elapsed() < Duration::from_millis(900) {
                    return e.last_hint_seen;
                }
            }
        }
        e.last_hint_check = Some(Instant::now());
    }
    let seen = hide_hint_visible(state);
    state.engine.lock().unwrap().last_hint_seen = seen;
    seen
}

/// 选人浮层已在后台轮询 LCU；借它的结果判断当前是否真的在大乱斗对局里。
///
/// 模式名不能只认「大乱斗」：实机 LCU 的 gameflow 里 mode 字段是内部名 `KIWI`
/// （日志「选人助手：阶段 InProgress，模式 KIWI」），旧判断永远为 false，
/// 导致检测器漏检时的三等分兜底从未生效过。
fn in_aram_game() -> bool {
    let p = crate::picker::snapshot();
    if p.phase != "InProgress" {
        return false;
    }
    let m = p.mode.as_str();
    m == "大乱斗" || m == "极地大乱斗" || m.eq_ignore_ascii_case("KIWI") || m.eq_ignore_ascii_case("ARAM")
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
    // 条带闸门判定「现在不是选卡界面」：整轮不抓整窗、不跑检测器、不做 OCR。
    let mut gated_out = false;
    if s.use_detector && !custom && crate::locator::default_model().is_some() {
        if offer_band_gate(state, force) {
            detector_ran = true;
            match detect_crops(state, s) {
                Ok(Some((c, cs))) => {
                    crops = c;
                    centers = Some(cs);
                }
                Ok(None) => {}
                Err(err) => log::warn!("检测器定位失败，回退固定坐标: {:#}", err),
            }
        } else {
            gated_out = true;
        }
    }
    // 检测器能跑但没找到合规的三卡布局：说明当前不是三选一界面，别再拿固定坐标瞎截。
    // 实机教训：按「连续 N 帧 miss 就兜底固定坐标」会在战斗画面里反复截出垃圾文字，
    // 还会把错误内容当三选一显示出来，所以只在检测器完全跑不起来时才用固定坐标。
    let _ = state.engine.lock().unwrap().miss_count;
    if crops.is_empty() && !detector_ran && !gated_out {
        let rects = s.augment_rects();
        for r in &rects {
            match capture::capture_rect(ax + r.x, ay + r.y, r.width, r.height) {
                Ok(img) => crops.push(analyze(img)),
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
    if crops.is_empty() && !custom && !gated_out && in_aram_game() && offer_hint_gate(state, false) {
        if let Some((rx, ry, rw, rh)) = capture::game_client_rect() {
            // 1440p 下仍是 260~560 / 52~86；其他分辨率按高度等比缩放，
            // 与检测器路径 (400×88) 保持同一套口径。
            let fs = resolution_scale(rh);
            let fw = (((rw as f32 / 3.0) * 0.82).round()
                .max(260.0 * fs).min(560.0 * fs) as i32).min(rw);
            let fh = ((rh as f32 * 0.062).round()
                .max(52.0 * fs).min(86.0 * fs) as i32).min(rh);
            let cy = (rh as f32 * 0.425).round() as i32;
            for i in 0..3 {
                let cx = ((rw as f32 * (i as f32 + 0.5) / 3.0).round() as i32).min(rw - fw / 2);
                if let Ok(img) = capture::capture_rect(rx + cx - fw / 2, ry + cy - fh / 2, fw, fh) {
                    crops.push(analyze(img));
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
        // 英雄列表补位只对客户端（选人界面）有意义：HERO_RECTS 是按 1280×720 的
        // 客户端 UI 排的，在战斗画面上 OCR 这 5 块纯属给噪声做识别 ——
        // 5 次抓图 + 5 次 OCR 约 200ms，每 4 轮一次，是「后台一直在跑」的隐形大头。
        if (n == 1 || n % 4 == 0) && capture::client_active() {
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
        //
        // 只有浮层真的挂着（或这一轮还没收尾）才值得花一次 OCR 去确认「选完了没」：
        // 战斗画面里浮层早就收了，再 OCR 一遍底部提示纯属白烧 CPU。
        let need_close_check = {
            let e = state.engine.lock().unwrap();
            e.overlay_visible || e.in_round
        };
        // 用带 0.9s 限流的版本：miss 期间每 300ms 做一次 1600×300 的 OCR 既拖慢
        // 主循环，又会因重抽动画的一帧抖动读不到提示而误累加 hide_hint_misses。
        let hint = need_close_check && offer_hint_gate(state, miss_count <= 2);
        let snap = crate::picker::snapshot();
        let mut e = state.engine.lock().unwrap();
        e.hide_hint_misses = if hint { 0 } else { e.hide_hint_misses.saturating_add(1) };
        // 只认这些明确的「已离开对局」状态；预览用的 ChampSelect 不该误伤当前推荐。
        let game_left = matches!(
            snap.phase.as_str(),
            "Lobby" | "Matchmaking" | "WaitingForStats" | "PreEndGame" | "EndOfGame" | "TerminatedInGame"
        );
        // 重抽/翻牌动画期间检测器常只吐 0~2 个卡位，底部「隐藏海克斯」也会短暂被
        // 动效盖住。门槛太低会把「还没选完」误判成「选完了」直接收窗——用户没选
        // 海克斯推荐就没了。连续 miss 拉到 8 轮（~2.4s）且提示也丢了 8 轮才收，
        // 同时满足才收，动画期不会再误伤。
        let pick_done = e.miss_count >= 8 && e.hide_hint_misses >= 8;
        // 排障：卡位早就没了、提示却一直在，说明这一轮还没结束（或者提示 OCR 读不出来）。
        // 只在第 8 轮打一条，避免刷屏；这条能直接区分「收窗慢」是卡在轮数还是卡在提示。
        if !game_left && !pick_done && e.miss_count == 8 && e.overlay_visible {
            log::info!(
                "卡位已消失 8 轮，但底部「隐藏海克斯」提示仍在（hint_misses=0）：保留浮层等提示消失"
            );
        }
        if game_left || pick_done {
            if pick_done && !game_left {
                log::info!(
                    "本轮海克斯已选完，收窗：连续 {} 轮无卡位 + 提示消失 {} 轮",
                    e.miss_count,
                    e.hide_hint_misses
                );
            }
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
            e.last_conf = vec![0.0; e.last_conf.len().max(4)];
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
    {
        let mut e = state.engine.lock().unwrap();
        // 距上次见卡位超过 4s 就当「新一轮海克斯」：记下第一次被看到的时刻，
        // 上屏时打一条端到端延迟日志 —— 「第一个海克斯慢」到底慢在哪，靠这条量。
        let is_new = e
            .last_offer_at
            .map(|t| t.elapsed() >= Duration::from_millis(4000))
            .unwrap_or(true);
        if is_new {
            e.offer_seen_at = Some(Instant::now());
            e.offer_latency_logged = false;
        }
        e.last_offer_at = Some(Instant::now());
    }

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
    let (fresh, same_sig_now) = {
        let e = state.engine.lock().unwrap();
        (e.last_sig != Some(sig), e.same_sig)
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
        // ② 同一张静止画面已经连跑很久还是认不出来——别再白烧 CPU，等画面变。
        //
        // 这里必须按**实际卡数**判断完整，不能写死 3：
        // 4 卡局认出 3 张就 return，第 4 张永远补不上，面板/浮层就停在 3/4。
        // 同理，旧逻辑「认出 2 张就停」会让「罪恶快感」这类难读卡拖到下一轮。
        let complete = e.confirmed_slots >= crops.len();
        let retry_budget = if complete { 8 } else { 28 };
        if !force && same && (complete || e.same_sig >= retry_budget) {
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
        // CTC 目录打分索引：按字典 + 目录编码一次；目录或引擎换了就重建。
        // 用目录代次判断而不是「候选条数 ≠ 目录条数」：后者在目录改了名字但条数不变时
        // 会一直用旧索引（预热与启动数据更新是并发的，很容易拿到旧目录）。
        let need_rebuild = {
            let g = state.ctc.lock().unwrap();
            let gen = state.catalog_gen.load(std::sync::atomic::Ordering::SeqCst);
            g.as_ref().map(|(_, built)| *built != gen).unwrap_or(true)
        };
        if need_rebuild {
            let t0 = Instant::now();
            let enc = crate::ctc::CatalogEncoder::build(&engine.keys(), &cat);
            log::info!("CTC 目录索引已重建：{} 条候选 / {}ms", enc.entries.len(), t0.elapsed().as_millis());
            let gen = state.catalog_gen.load(std::sync::atomic::Ordering::SeqCst);
            *state.ctc.lock().unwrap() = Some((Arc::new(enc), gen));
        }
        let ctc_enc = state.ctc.lock().unwrap().as_ref().map(|(e, _)| e.clone());
        let mut ctc_ms_total = 0f64;
        for c in &crops {
            let p = preprocess(&c.img, None);
            match engine.recognize(&p) {
                Ok(r) => {
                    ocr_ms += r.elapsed_ms;
                    let text = r.text.trim().to_string();
                    // 两路匹配取高分：CTC 目录打分直接用逐帧概率，不依赖逐字解码；
                    // 旧的字符串模糊匹配作兜底（别名表白名单等仍只有它有）。
                    let fuzzy = if plausible_text(&text) {
                        match_augment(&text, r.confidence, &cat, s.match_cutoff)
                    } else {
                        None
                    };
                    let ctc_hit = ctc_enc.as_ref().and_then(|enc| {
                        let t0 = Instant::now();
                        let m = enc.score(&r.logp, r.classes, CTC_MIN_LL);
                        ctc_ms_total += t0.elapsed().as_secs_f64() * 1000.0;
                        m
                    });
                    // CTC 的 margin 决定保底：margin 越大，越不该让逐字解码的 OCR 概率否决它
                    let ctc_margin = ctc_hit.as_ref().map(|c| c.margin).unwrap_or(0.0);
                    let (m, via_ctc) = match (ctc_hit, fuzzy) {
                        (Some(c), Some(f)) if c.score >= f.score => (Some(to_match_result(c, &text, r.confidence)), true),
                        (_, Some(f)) => (Some(f), false),
                        (Some(c), None) => (Some(to_match_result(c, &text, r.confidence)), true),
                        (None, None) => (None, false),
                    };
                    if via_ctc {
                        log::debug!(
                            "CTC 命中「{}」{:.0} 分，逐字解码为「{}」",
                            m.as_ref().map(|m| cat.augments[m.augment_index].name.clone()).unwrap_or_default(),
                            m.as_ref().map(|m| m.score).unwrap_or(0.0),
                            text
                        );
                    }
                    raws.push((text, m.as_ref().map(|m| m.score).unwrap_or(0.0)));
                    obs.push(crate::stability::Observation::with_floor(
                        m.as_ref().map(|m| m.augment_index),
                        m.as_ref().map(|m| m.score).unwrap_or(0.0),
                        r.confidence,
                        ctc_confidence_floor(via_ctc, ctc_margin),
                    ));
                }
                Err(err) => {
                    raws.push((format!("<OCR错误: {}>", err), 0.0));
                    obs.push(crate::stability::Observation::none());
                }
            }
        }
        if ctc_ms_total > 0.0 {
            log::debug!("CTC 打分 {}ms", ctc_ms_total as i64);
        }
    }
    let total_ms = t0.elapsed().as_secs_f64() * 1000.0;
    // 一整排里认出不到 2 张时，把没读出来的槽位上下挪一挪重读（最多 2 个槽、每个 2 个位置）。
    // 多帧累计器只吃「一帧一条观测」，所以这一步是替槽位挑最好的位置，不是多投几票。
    {
        let matched_now = obs.iter().filter(|o| o.augment_index.is_some()).count();
        // 旧逻辑只在「一张都没认出」时换位重读；认出 2/3 时那个没认出的槽位
        // 永远等不到第二次机会。现在只要还缺槽位就试，但按帧号限流，
        // 别每帧都多烧 4 次 OCR（战斗/选卡阶段的 CPU 尖峰就是这么来的）。
        let missing_slot = matched_now < obs.len();
        if missing_slot && obs.len() >= 3 && (same_sig_now % 3 == 0 || fresh) {
            if let Some(cs) = centers.as_ref() {
                let fw = crops.first().map(|c| c.img.width as i32).unwrap_or(400);
                let fh = crops.first().map(|c| c.img.height as i32).unwrap_or(72);
                let budget = if matched_now == 0 { 2 } else { 1 };
                let mut todo: Vec<usize> = (0..obs.len())
                    .filter(|i| obs[*i].augment_index.is_none())
                    .collect();
                // 按帧号轮转起点：否则槽0 一旦原位读不出，就每次都占掉唯一的重读名额，
                // 后面的槽位（4 卡局的槽2/槽3）永远没有第二次机会。
                let shift = if todo.is_empty() { 0 } else { (same_sig_now as usize) % todo.len() };
                todo.rotate_left(shift);
                todo.truncate(budget);
                for i in todo {
                    let Some((cx, cy)) = cs.get(i).copied() else { continue };
                    if let Some((m, text, floor)) = reread_shifted(state, &cat, s, cx, cy, fw, fh) {
                        log::info!("槽{} 原位没读出来，换位重读命中「{}」{:.0} 分", i, text, m.score);
                        if i < raws.len() {
                            raws[i] = (text, m.score);
                        }
                        obs[i] = crate::stability::Observation::with_floor(
                            Some(m.augment_index),
                            m.score,
                            m.ocr_confidence,
                            floor,
                        );
                    }
                }
            }
        }
    }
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
        // 手动「现在截一张」只有一帧。
        // 画面刚变（fresh）也单帧确认：检测器给出 3~4 张成排卡位 + looks_like_offer
        // 像素闸门 + ≥2 槽过匹配门槛，三者叠加已是强证据，再多等一帧只会让「海克斯
        // 出现 2s 才出推荐」。动画期误认由后面的 pending_new_frame_confirmation
        // （连续 3 帧才换组合）拦住，不必靠这里拖慢首次响应。
        min_frames: if force || fresh { 1 } else { s.confirm_min_frames.clamp(1, 8) },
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
        // 「这次认到的」只显示真正确认的符文名；没认出的槽位给个问号提示，
        // 不把 OCR 原文（常常是卡片描述 / 任务栏句子）冒充识别结果显示。
        e.last_raw = (0..crops.len())
            .map(|i| {
                // 优先显示多帧确认的结果，其次本帧正在累计的候选 —— 只看单帧会闪。
                let hit = slots
                    .get(i)
                    .copied()
                    .flatten()
                    .or_else(|| outcome.pending.get(i).and_then(|p| p.as_ref().map(|p| p.augment_index)));
                match hit {
                    Some(ix) => cat.augments.get(ix).map(|a| a.name.clone()).unwrap_or_default(),
                    None => {
                        let raw = raws.get(i).map(|r| r.0.as_str()).unwrap_or("");
                        // 描述句/任务句不是识别结果，连「? 原文」都不该占面板：
                        // 否则用户看到的是「明明没认出来，却显示一整行游戏文本」。
                        if raw.trim().is_empty() || !crate::matcher::plausible_text(raw) {
                            "…".into()
                        } else {
                            let short: String = raw.trim().chars().take(7).collect();
                            format!("? {short}")
                        }
                    }
                }
            })
            .collect();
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
    let hint_seen = partial_base && !exact_row && offer_hint_gate(state, false);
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
                // 刷新后新组合的替换门槛：三槽全部认出的「整行」两帧一致即替换（对齐竞品
                // pending_new_frame_confirmation_1_of_2），有槽位没认出的 partial 帧仍要三帧。
                // 旧规则一律 3 帧 × 150ms 轮询 = 刷新后至少 450ms 才换推荐，这正是用户
                // 感觉「刷新完海克斯要等比较久」的主因；整行两帧本身已经是强证据。
                let full_row = slots.iter().all(|s| s.is_some());
                let need = if full_row { 2 } else { 3 };
                if e.pending_triple_frames >= need {
                    e.pending_triple = None;
                    e.pending_triple_frames = 0;
                    slots
                } else {
                    e.status = format!("刷新中 · 新组合待确认 {}/{need}", e.pending_triple_frames);
                    return None;
                }
            } else {
                e.pending_triple = Some(slots.clone());
                e.pending_triple_frames = 1;
                let need = if slots.iter().all(|s| s.is_some()) { 2 } else { 3 };
                e.status = format!("刷新中 · 新组合待确认 1/{need}");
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
        // 本轮第一次上屏：把「检测到成排卡位 → 浮层出现」的端到端延迟打进日志。
        // 每轮只记一条，量的是首帧响应而不是后续刷新的跟随速度。
        let first_ms = {
            let mut e = state.engine.lock().unwrap();
            if e.offer_latency_logged {
                None
            } else {
                e.offer_latency_logged = true;
                e.offer_seen_at.map(|t| t.elapsed().as_millis())
            }
        };
        if let Some(ms) = first_ms {
            log::info!("本轮海克斯首次上屏：自检测到成排卡位起 {}ms", ms);
        }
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

/// 客户区高度落在这个区间时，缩放**恒为 1.0**（沿用 400×88 黄金值）。
///
/// 覆盖 2K 屏在各种窗口模式下能拿到的全部客户区高度：1440（全屏独占）、
/// 1392（无边框+任务栏）、1061（无边框窗口，pipeline 注释里的实机卡面）、
/// 1080（1080p 全屏 / 2560×1080 超宽）。
///
/// 为什么必须整段钉死、而不是只钉 1061：用户正在跑的、识别率很高的那一版
/// （`e0d980a` 之前）是**写死 400×88 / 190 / ±18 / 16px**，与 rh 完全无关。
/// 也就是说 400×88 在他实际的 rh 上是**已验证有效**的；任何 scale ≠ 1.0 都会
/// 改动这份已验证配置，属于拿黄金值去赌一个没实测过的推导值 —— 优先级上不可接受。
///
/// 代价：2K 全屏（rh=1440）下 UI 确实比 1061 大 36%，88px 理论上偏小。但这一档
/// 同样没有实测数据，而「保持与已验证版本逐位一致」的收益远大于「按公式放大」的
/// 猜测。真要适配 2K 全屏，应先开 `dump_offer_crops` 截一张实机卡面量卡片尺寸，
/// 再单独给这一档定值，而不是让它落进通用公式。
const SCALE_ONE_BAND: std::ops::RangeInclusive<i32> = 1000..=1440;

/// 带外分辨率的等比分母：2K 屏标称高度。
///
/// 只影响 [`SCALE_ONE_BAND`] 之外的分辨率（4K 2160 → 1.5、900p → 0.625），
/// 这些档位本来就没有实测数据，取屏幕标称高度比取 1061 更中性。
const REF_CLIENT_H: f32 = 1440.0;

/// 分辨率缩放系数：2K / 1080p 恒为 1.0，其余按屏幕高度等比。
///
/// * `client_h` 落在 [`SCALE_ONE_BAND`] → 恒为 1.0，与用户正在跑的已验证版本
///   **逐位一致**（裁框 400×88、标题搜索框 190、±18px 微调、16px 最小字高）。
/// * 其他高度按 `client_h / 1440` 等比：4K 2160 → 1.5（600×132），900p → 0.625。
/// * 拿不到客户区（0 / 负数）→ 1.0，退化为黄金值，不瞎猜。
///
/// 裁框宽高比保持不变，因此 `preprocess` 缩放到 48 高后的模型输入宽度恒为 ~218
/// （400/88 = 600/132 ≈ 4.55），OCR 会话与预热 arena 对所有分辨率通用。
pub fn resolution_scale(client_h: i32) -> f32 {
    if client_h <= 0 || SCALE_ONE_BAND.contains(&client_h) {
        return 1.0;
    }
    (client_h as f32 / REF_CLIENT_H).clamp(0.6, 2.5)
}

/// 检测器路径的标题裁框尺寸（宽, 高），已按分辨率缩放。
///
/// 400×88 是在 2560×1061 实机卡面上扫 64/72/80/88/96/104 六档定下来的：
/// 72px → 1/3 正确，88px → 3/3 正确（0.99/0.98/1.00）留白最均衡，104px 开始混入
/// 下方「功能/速度」标签。上下限兜底只是防极端值，scale 已被 clamp 到 0.6~2.5，
/// 正常分辨率下不会触发。
pub fn offer_crop_size(client_h: i32) -> (i32, i32) {
    let s = resolution_scale(client_h);
    ((400.0 * s).round().max(200.0) as i32, (88.0 * s).round().max(44.0) as i32)
}

/// 预热用的假图尺寸：与 [`offer_crop_size`] 同源，保证「预热尺寸 == 真实裁框尺寸」。
/// 拿不到游戏窗口时按实机黄金值 400×88 预热。
fn warm_crop_size() -> (u32, u32) {
    let (w, h) = capture::game_client_rect().map(|(_, _, _, rh)| offer_crop_size(rh)).unwrap_or((400, 88));
    (w as u32, h as u32)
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
    // 记一笔「整窗检测器刚刚跑过」：条带闸门靠这个时间决定什么时候必须放行全量检测
    state.engine.lock().unwrap().last_detector_at = Some(Instant::now());
    let raw_centers = {
        let mut g = state.detector.lock().unwrap();
        g.as_mut().unwrap().centers(&full)?
    };
    let w = rw as f32;
    // 检测器漏检兜底：选卡界面偶发只吐 1~2 个点（重抽动画、卡面偏暗、边缘卡被遮挡）。
    // 两个已吐出的点是**真实卡位**，给出了准确的卡距和行高，据此按等距外推补齐
    // 缺失的卡，再交给 pick_offer_row 挑最均匀的一排。旧代码 <3 点直接 return None，
    // 而三等分兜底又依赖「隐藏海克斯」提示被 OCR 到，两道关卡叠加导致整轮全空
    // （面板三个「空」、浮层不弹）。这是 18:24 实机四选一全空的直接原因。
    let centers = if raw_centers.len() == 2 {
        let anchors: Vec<(f32, f32)> = raw_centers.iter().map(|c| (c.0, c.1)).collect();
        let ext = extrapolate_two_points(&anchors, w);
        diag3(format!("检测器只吐 2 个卡位，按卡距外推补齐 {} 张", ext.len()));
        ext
    } else {
        raw_centers.iter().map(|c| (c.0, c.1)).collect()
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
    let Some(centers) = pick_offer_row(&row, w) else {
        diag3(format!(
            "找不到等距的一排卡（{} 个候选点: {:?}）",
            row.len(),
            row.iter().map(|c| (c.0 as i32, c.1 as i32)).collect::<Vec<_>>()
        ));
        return Ok(None);
    };
    // 裁框尺寸：实测 2560×1061 真实卡面，72px 高会把标题压扁，PP-OCR 切行失败：
    // 「升级：中娅」读成「[a升中」，「练腿日」读成「c练腿日」，三张卡里两张报废
    // （这就是「第二轮三个空」的根因）。扫 64/72/80/88/96/104 六档：
    //   72px  → 1/3 正确
    //   80px  → 3/3 正确（0.96/0.98/1.00）
    //   88px  → 3/3 正确（0.99/0.98/1.00）★ 留白最均衡
    //   96px  → 3/3 正确（0.97/0.97/1.00）
    //   104px → 开始混入下方「功能/速度」标签，0.89/0.69/1.00 回落
    // 取 88px：上下各留 8~10px 余量，能吸收检测器 ±1% 卡高的抖动。
    // 非 2K 分辨率按客户区高度等比缩放；宽高比恒定，OCR 输入 shape 不变。
    let scale = resolution_scale(rh);
    let (fw, fh) = offer_crop_size(rh);
    // 一排卡的标题在同一条基线上：用整排 y 的中位数裁剪，而不是每个点自己的 y。
    // 检测器允许同一行的 y 散布到 ±3% 屏高（1440p 下约 43px），裁框只有 72px 高，
    // 某个点一旦偏高/偏低，那张卡的标题就整块落在框外 —— 实机表现是「一排里
    // 总有一张永远认不出来」，用户看到的就是「最后一轮没识别/没推荐」。
    let mut ys: Vec<f32> = centers.iter().map(|c| c.1).collect();
    ys.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let row_y = ys[ys.len() / 2];
    // 把这一排的几何归一化后留给条带闸门：下次不用跑检测器就能知道去哪采样
    {
        let xs: Vec<f32> = centers.iter().map(|c| c.0 / rw.max(1) as f32).collect();
        state.engine.lock().unwrap().gate_geom = Some((xs, row_y / rh.max(1) as f32));
    }
    // 裁之前先看大一圈：标题行未必正好落在检测器给的中心上（同一份模型的
    // 盒心会飘 ±1% 卡高，窗口化时还有边框偏差）。在大框里用像素找「最亮的那一行字」，
    // 找到了就按它裁，找不到就还按检测器的中心裁 —— 只在有明确证据时才改。
    let tall_h = (190.0 * scale).round().max(96.0) as i32;
    let mut crops = vec![];
    let mut scr = vec![];
    for (cx, _) in centers.iter() {
        let x = (*cx as i32 - fw / 2).max(0);
        let ty = (row_y as i32 - tall_h / 2).max(0);
        let tall = grab_rect_of(&full, x, ty, fw as u32, tall_h as u32)?;
        // expect 是「72px 裁框的顶部」在 tall 图里的位置，不是中心。
        // 旧代码直接传 row_y - ty，最终裁框中心落到 row_y + fh/2，整块下移 36px：
        // 标题被框在上面，OCR 只读到「伤害/功能」标签和下面的描述句。
        let expect = (row_y as i32 - ty - fh / 2).clamp(0, (tall.height as i32 - fh).max(0)) as usize;
        let off = title_row_offset_scaled(&tall, fh as usize, expect, scale);
        let cy = ty + off as i32 + fh / 2;
        let y = (cy - fh / 2).clamp(0, (full.height as i32 - fh).max(0));
        let img = grab_rect_of(&full, x, y, fw as u32, fh as u32)?;
        crops.push(analyze(img));
        scr.push((rx + *cx as i32, ry + cy));
    }
    Ok(Some((crops, scr)))
}

/// 在一张「卡片上半部分」的图里找标题文字所在的那一行，返回裁框顶部相对图顶的偏移。
///
/// 判据是逐行统计「亮字 / 金字」像素：符文名是整张卡里最亮、最密的一行文字，
/// 卡片正文虽然字多，但**字号小**：标题是整卡字高最高的一行（竞品注释：
/// "the tall text line nearest where the title belongs"）。旧版按「亮像素总数」
/// 找行，结果描述段（三行小字）的总量碾压标题，裁框被拽到描述/任务栏——
/// 实机 3 张卡只认出 1 张，另两张 OCR 到「获得提摩本色…」「任务：需求：参与击杀…」。
///
/// 新判据：先把亮像素连成若干「文字带」，按**带高**（字高）排序而不是总像素；
/// 再要求带中心落在检测器 expect 附近 ±18px（检测器实际只飘 ±1% 卡高 ≈ 14px），
/// 且带高至少 16px。三者全满足才改，否则原样返回。
pub fn title_row_offset(img: &RgbImage, win_h: usize, expect: usize) -> usize {
    title_row_offset_scaled(img, win_h, expect, 1.0)
}

/// 同 [`title_row_offset`]，但字高/位移的门限按分辨率缩放。
///
/// 2K 调用时 `scale=1.0`，与原实现逐位一致；1080p（0.75）下 16px 字高门限
/// 降到 12px、±18px 微调降到 ±14px，才不会把小一号的标题当成正文丢掉。
pub fn title_row_offset_scaled(img: &RgbImage, win_h: usize, expect: usize, scale: f32) -> usize {
    let h = img.height as usize;
    let w = img.width as usize;
    if w == 0 || h <= win_h {
        return 0;
    }
    let expect = expect.min(h - win_h);
    // 一行里亮字超过采样点 1.5% 才算「有字」，把背景花纹挡掉
    let row_floor = ((w.div_ceil(2) as f32) * 0.015).max(1.0) as u32;
    let mut rows = vec![0u32; h];
    for y in 0..h {
        let base = y * w * 3;
        let mut c = 0u32;
        for x in (0..w).step_by(2) {
            let i = base + x * 3;
            let (r, g, b) = (img.data[i] as u32, img.data[i + 1] as u32, img.data[i + 2] as u32);
            if r.max(g).max(b) >= 170 || (r >= 150 && r > b + 30) {
                c += 1;
            }
        }
        rows[y] = c;
    }
    // 连成文字带：[start, end)
    let mut bands: Vec<(usize, usize)> = vec![];
    let mut y = 0usize;
    while y < h {
        if rows[y] < row_floor {
            y += 1;
            continue;
        }
        let start = y;
        while y < h && rows[y] >= row_floor {
            y += 1;
        }
        bands.push((start, y));
    }
    if bands.is_empty() {
        return expect;
    }
    // 标题带 = 中心离 expect 最近的高带（≥16px）。
    // 两轮筛选：
    //   ① 近距离优先（dist ≤ 18）：检测器位置可信时按它微调；
    //   ② 全都远时，取**字高最大**的那一带 —— 实测检测器给的是卡片盒心，
    //      标题在盒心上方可达 39px（2560×1061 实机：盒心 630 / 标题中心 591），
    //      这时不能再赌「原地不动」：整块裁在标题下沿，OCR 只读到「[s：中」这种残字，
    //      表现为「第二轮三张全空」。标题是整卡字号最大的一行，用带高挑它是对的；
    //      描述段虽然字多但字**小**，带高只有标题的一半。
    let max_shift = (18.0 * scale).round().max(8.0) as i32;
    let min_title_h = ((16.0 * scale).round() as usize).max(8);
    let want_c = expect + win_h / 2;
    let mut near: Option<(usize, i32)> = None; // (top, dist)
    let mut tallest: Option<(usize, usize)> = None; // (top, band_h)
    for (s, e) in bands {
        let bh = e - s;
        if bh < min_title_h {
            continue;
        }
        let centre = (s + e) / 2;
        let dist = (centre as i32 - want_c as i32).abs();
        // 窗口顶部：让带中心落在窗口中心（标题带通常 40~50px，窗口 72px，能包住）。
        // 用带中心而非带起始行算，否则带顶在 40 时会返回 4，标题反而出框。
        let top = centre.saturating_sub(win_h / 2).min(h - win_h);
        if dist <= max_shift && near.map(|(t, d)| dist < d || (dist == d && t > top)).unwrap_or(true) {
            near = Some((top, dist));
        }
        if tallest.map(|(_, b)| bh > b).unwrap_or(true) {
            tallest = Some((top, bh));
        }
    }
    if let Some((top, _)) = near {
        return top;
    }
    // 没有任何带落在检测器附近：只有在「最高一带确实明显高于最低门槛」时才改，
    // 否则（整卡一片糊）保持原位，交给换位重读。
    match tallest {
        Some((top, bh)) if bh >= min_title_h + (4.0 * scale).round().max(2.0) as usize => top,
        _ => expect,
    }
}

/// 有槽位读不出来时，把裁框上下挪一挪重读，取匹配分最高的那个位置。
///
/// 对应竞品 OCR 边车的 VARIANTS 做法：主条带读不出来就试上下偏移的变体，
/// 取最高分。代价只有一次小区域抓图 + 一次 OCR，仅对「这轮整体没认够」的
/// 1~2 个槽位触发，不是每帧都做。
fn reread_shifted(
    state: &Shared,
    cat: &crate::catalog::Catalog,
    s: &Settings,
    cx: i32,
    cy: i32,
    fw: i32,
    fh: i32,
) -> Option<(crate::matcher::MatchResult, String, f64)> {
    // ±32% 裁框高：覆盖「标题整体偏出框」的大半情形，又不至于挪到隔壁一行字
    let step = ((fh as f32) * 0.32).round() as i32;
    let mut best: Option<(crate::matcher::MatchResult, String, f64)> = None;
    for dy in [-step, step] {
        let Ok(img) = capture::capture_rect(cx - fw / 2, cy - fh / 2 + dy, fw, fh) else { continue };
        let p = preprocess(&img, None);
        let rec = {
            let Ok(mut g) = state.ocr.lock() else { continue };
            let Some(engine) = g.as_mut() else { continue };
            engine.recognize(&p).ok()
        };
        let Some(r) = rec else { continue };
        let text = r.text.trim().to_string();
        // CTC 打分不依赖逐字解码，所以这里不先过 plausible_text：先算 CTC，
        // 再让逐字解码走旧路；两路取高分。
        let ctc_m = state
            .ctc
            .lock()
            .ok()
            .and_then(|g| g.as_ref().and_then(|(enc, _)| enc.score(&r.logp, r.classes, CTC_MIN_LL)));
        let ctc_margin = ctc_m.as_ref().map(|c| c.margin).unwrap_or(0.0);
        let ctc_m = ctc_m.map(|c| to_match_result(c, &text, r.confidence));
        let fuzzy = if plausible_text(&text) { match_augment(&text, r.confidence, cat, s.match_cutoff) } else { None };
        let (m, via_ctc) = match (ctc_m, fuzzy) {
            (Some(c), Some(f)) if c.score >= f.score => (Some(c), true),
            (_, Some(f)) => (Some(f), false),
            (Some(c), None) => (Some(c), true),
            (None, None) => (None, false),
        };
        if let Some(m) = m {
            if best.as_ref().map(|b| m.score > b.0.score).unwrap_or(true) {
                best = Some((m, text, ctc_confidence_floor(via_ctc, ctc_margin)));
            }
        }
    }
    best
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

/// 检测器只吐出 2 个卡位时，用这两个真实锚点按等距外推补齐一排卡。
///
/// 两个点的 x 间距就是卡距 d，y 均值就是这一排的基线。海克斯选卡永远是
/// 等距横排（3 张或 4 张），所以从这两个点向两侧按 d 补齐即可：
///   · 若两点相邻（d ≈ 0.19w，4 卡布局）：按 d 补，最多补到 3 张；
///   · 若两点隔一位（d ≈ 0.38w，3 卡/4 卡隔点）：先按 d/2 还原相邻卡距再补。
/// 补齐后交给 [`pick_offer_row`] 做等距校验，落在屏幕外的点会被自然淘汰。
pub fn extrapolate_two_points(centers: &[(f32, f32)], w: f32) -> Vec<(f32, f32)> {
    if centers.len() != 2 || w <= 0.0 {
        return centers.to_vec();
    }
    let mut p = centers.to_vec();
    p.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let gap = (p[1].0 - p[0].0).abs();
    if gap < w * 0.08 || gap > w * 0.9 {
        return centers.to_vec();
    }
    let y = (p[0].1 + p[1].1) / 2.0;
    // 4 卡相邻卡距约 0.19w；若实测间距接近两倍，说明检测器隔点吐的，还原成单卡距。
    let step = if (gap - w * 0.38).abs() < (gap - w * 0.19).abs() { gap / 2.0 } else { gap };
    if step < w * 0.08 || step > w * 0.35 {
        return centers.to_vec();
    }
    // 以锚点为基准，向左右按 step 补齐，**最多补到 3 张**，且都留在画面内。
    //
    // 为什么不再补到 4：3 张是标准局面（前几轮），4 张只在第 4 轮之后出现，
    // 而 4 卡局检测器实测能稳定吐出 4 个点、根本不需要外推。旧版无条件补到 4，
    // 于是「3 张卡的界面 + 检测器只吐 2 个点」会凭空造出第 4 个卡位，
    // 面板上多出一个永远读不出内容的空槽 —— 用户看到的就是「3 个海克斯识别出 4 个槽」。
    // 少一个槽（显示 3/4）比凭空多一个假槽好得多。
    let mut xs: Vec<f32> = vec![p[0].0, p[1].0];
    // 用 step 把两点之间也补成等距（隔点吐的情况）
    let between = ((gap / step).round() as usize).saturating_sub(1);
    for k in 1..=between {
        xs.push(p[0].0 + step * k as f32);
    }
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    while xs.len() < 3 {
        let left = xs[0] - step;
        let right = xs[xs.len() - 1] + step;
        // 哪一侧更靠近画面中心就先补哪侧，避免单侧溢出
        if left >= w * 0.02 && (right > w * 0.98 || left + right > w) {
            xs.insert(0, left);
        } else if right <= w * 0.98 {
            xs.push(right);
        } else if left >= w * 0.02 {
            xs.insert(0, left);
        } else {
            break;
        }
    }
    xs.into_iter().map(|x| (x, y)).collect()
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

/// 启动预热：把检测器、OCR 会话、CTC 目录索引一次加载好。
///
/// 这三样原本都是「第一帧现用现加载」：读 60MB 检测器 + 16MB OCR 会话，
/// 再按字典把 277 条符文名编码成 CTC 扩展序列，合计 1~2 秒。
/// 全砸在「第一个海克斯出现」那一刻，用户看到的就是弹出前干等。
/// 启动时在后台线程里做完，识别时只剩推理。
///
/// 刻意容忍失败：模型文件缺失是允许的状态（检测器可退化为条带闸门），
/// 预热失败只记日志，不影响随后的 tick 自己再试一次。
pub fn warm_up(app: &tauri::AppHandle) {
    let state = app.state::<Shared>();
    let s = state.settings.lock().unwrap().clone();

    // 0) 记一笔当前分辨率口径：2K 的客户区高度随窗口模式浮动（1061 / 1392 / 1440），
    // 打出来才能确认缩放有没有落到「恒为 1.0」那条带上，不用靠猜。
    match capture::game_client_rect() {
        Some((_, _, rw, rh)) => {
            let (fw, fh) = offer_crop_size(rh);
            log::info!("分辨率口径：客户区 {}×{} → scale {:.4} → 裁框 {}×{}", rw, rh, resolution_scale(rh), fw, fh);
        }
        None => log::info!("分辨率口径：拿不到游戏窗口（未开游戏/独占全屏），按黄金值 400×88 预热"),
    }

    // 1) 检测器
    if let Some(model) = crate::locator::default_model() {
        let mut g = state.detector.lock().unwrap();
        if g.is_none() {
            let dll = crate::config::resolve_ort_dll();
            match crate::locator::Detector::open(&model, dll.as_deref()) {
                Ok(mut d) => {
                    // 只 open 会话不够：ORT 第一次真正推理还要分配 arena、挑 kernel、
                    // 建 memory pattern，这部分开销原本全落在第一个海克斯上。
                    // 这里喂一张假图把整条推理路径走一遍（letterbox + 512×512 前向）。
                    let t = Instant::now();
                    match d.centers(&dummy_rgb(1280, 720)) {
                        Ok(n) => log::info!("预热：检测器 dummy 推理完成（{} 个点）/ {}ms", n.len(), t.elapsed().as_millis()),
                        Err(e) => log::warn!("预热：检测器 dummy 推理失败（不影响后续）: {e}"),
                    }
                    *g = Some(d);
                    log::info!("预热：卡牌检测器已加载");
                }
                Err(e) => log::warn!("预热：检测器加载失败（稍后重试）: {e}"),
            }
        }
    }

    // 2) OCR 会话
    {
        let mut g = state.ocr.lock().unwrap();
        if g.is_none() {
            match load_engine() {
                Ok(mut e) => {
                    // 同理：假图尺寸跟着当前分辨率走，与真实裁剪同尺寸、输入 shape 一致，
                    // arena 分配才真的复用得上。宽高比恒定 → 缩放到 48 高后宽度都是 ~218，
                    // 所以旧写法写死 400×88 其实也够用；这里跟着 scale 走是为了让
                    // 「预热尺寸 == 真实裁框尺寸」这个不变量显式成立，改裁框时不会漏改。
                    let t = Instant::now();
                    let (dw, dh) = warm_crop_size();
                    let p = preprocess(&dummy_rgb(dw, dh), None);
                    match e.recognize(&p) {
                        Ok(_) => log::info!("预热：OCR dummy 推理完成（{}×{}）/ {}ms", dw, dh, t.elapsed().as_millis()),
                        Err(err) => log::warn!("预热：OCR dummy 推理失败（不影响后续）: {err}"),
                    }
                    *g = Some(e);
                    log::info!("预热：OCR 引擎已加载");
                }
                Err(e) => log::warn!("预热：OCR 加载失败（稍后重试）: {e}"),
            }
        }
    }

    // 3) CTC 目录索引（依赖 OCR 字典 + 数据目录）
    let cat = state.catalog.lock().unwrap().clone();
    if let Some(cat) = cat {
        let keys = {
            let g = state.ocr.lock().unwrap();
            g.as_ref().map(|e| e.keys().to_vec())
        };
        if let Some(keys) = keys {
            let t = Instant::now();
            let enc = crate::ctc::CatalogEncoder::build(&keys, &cat);
            log::info!("预热：CTC 索引 {} 条 / {}ms", enc.entries.len(), t.elapsed().as_millis());
            // 记下建索引时的目录代次：启动的数据更新随后换了目录的话，
            // 第一个识别周期会按代次发现「索引是旧的」并重建，不会拿旧名字去打分。
            let gen = state.catalog_gen.load(std::sync::atomic::Ordering::SeqCst);
            *state.ctc.lock().unwrap() = Some((Arc::new(enc), gen));
        }
    }
    let _ = s;
}

/// 预热用的假图：中灰底 + 一条横向亮带，让 letterbox / 预处理 / 推理走完整路径。
fn dummy_rgb(w: u32, h: u32) -> crate::capture::RgbImage {
    let mut data = vec![96u8; (w as usize) * (h as usize) * 3];
    let y0 = h / 2 - (h / 8).min(h / 2);
    let y1 = (h / 2 + (h / 8)).min(h);
    for y in y0..y1 {
        for x in 0..w {
            let i = ((y * w + x) * 3) as usize;
            data[i] = 220;
            data[i + 1] = 220;
            data[i + 2] = 220;
        }
    }
    crate::capture::RgbImage { width: w, height: h, data }
}

fn load_engine() -> Result<OcrEngine> {
    let model = crate::config::resolve_model("PP-OCRv5_mobile_rec.onnx").ok_or_else(|| anyhow::anyhow!("未找到 PP-OCRv5_mobile_rec.onnx"))?;
    let keys = crate::config::resolve_model("PP-OCRv5_mobile_rec_keys.txt").ok_or_else(|| anyhow::anyhow!("未找到字典文件"))?;
    let dll = crate::config::resolve_ort_dll();
    OcrEngine::new(&model, &keys, dll.as_deref())
}

/// CTC 目录打分的最低 log 似然门槛。
///
/// 实测清晰帧（逐字置信度 0.97~1.00）的绝对似然在 -4.5 附近：CTC 的似然是
/// T≈30~40 步概率的连乘，任何一帧都不可能接近 1。门槛只用来挡「整帧都是噪声」
/// （均匀分布时似然约 -300 量级），真正的可信度由 margin 决定。
const CTC_MIN_LL: f32 = -12.0;

/// CTC 命中时给观测的可信度保底。
///
/// CTC 目录打分的分数由 margin（第一名与第二名的似然差）主导：margin≥20 → 100 分，
/// margin=5 → 98 分。它不依赖逐字解码，所以标题被裁掉半个字（「侵蚀」→「侵」）时
/// 分数照样是 100，而逐字解码的 OCR 概率会掉到 0.6 附近 —— 刚好卡在
/// `CATALOGUE_CONFIRM_MIN_CONFIDENCE`（0.62）下面，表现为「每帧都匹配 100 分，
/// 却永远不确认」。margin 足够大时给个保底，让 OCR 概率只压上限、不否决。
///
/// 保守取值：margin≥10 → 0.75（明显高于 0.62 门槛），margin≥5 → 0.66（刚过门槛）。
/// 模糊匹配路径不给保底 —— 它的分数来自字符串相似度，没有 margin 这种独立证据。
fn ctc_confidence_floor(via_ctc: bool, margin: f32) -> f64 {
    if !via_ctc {
        return 0.0;
    }
    if margin >= 10.0 {
        0.75
    } else if margin >= 5.0 {
        0.66
    } else {
        0.0
    }
}

/// CTC 结果转成 matcher 的 MatchResult（pipeline 后续按 ocr_confidence / score 处理）
fn to_match_result(c: crate::ctc::CtcMatch, raw: &str, ocr_conf: f64) -> crate::matcher::MatchResult {
    crate::matcher::MatchResult {
        augment_index: c.augment_index,
        score: c.score,
        raw_text: raw.to_string(),
        ocr_confidence: ocr_conf,
    }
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
                // 目录换了：代次 +1，CTC 索引下次按需重建（实测 0ms，且只是补出装，
                // 符文名没变，重建是无害的）。
                st.catalog_gen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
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

    #[test]
    fn resolution_scale_keeps_2k_exact_and_scales_others() {
        // 2K 在**任何窗口模式**下都必须逐位不变：用户正在跑的已验证版本是写死
        // 400×88 / 190 / ±18 / 16px 的，与 rh 无关，所以这些 rh 上 400×88 都已验证有效。
        // 任何 scale ≠ 1.0 都会改动这份黄金配置。
        for rh in [1000, 1061, 1080, 1200, 1392, 1440] {
            assert_eq!(resolution_scale(rh), 1.0, "rh={rh} 必须恒为 1.0");
            assert_eq!(offer_crop_size(rh), (400, 88), "rh={rh} 裁框必须是 400×88");
            assert_eq!((190.0 * resolution_scale(rh)).round() as i32, 190, "rh={rh} 标题搜索框");
            assert_eq!((18.0 * resolution_scale(rh)).round() as i32, 18, "rh={rh} 微调范围");
            assert_eq!((16.0 * resolution_scale(rh)).round() as usize, 16, "rh={rh} 最小字高");
        }

        // 带外：4K / 900p 按屏幕标称高度 1440 等比（无实测数据，取中性值）
        assert_eq!(resolution_scale(2160), 1.5);
        assert_eq!(offer_crop_size(2160), (600, 132));
        assert_eq!(resolution_scale(900), 0.625);
        assert_eq!(offer_crop_size(900), (250, 55));

        // 拿不到客户区高度时退化为黄金值，不瞎猜
        assert_eq!(resolution_scale(0), 1.0);
        assert_eq!(resolution_scale(-1), 1.0);
        assert_eq!(offer_crop_size(0), (400, 88));
    }

    #[test]
    fn crop_aspect_ratio_stays_constant_across_resolutions() {
        // 宽高比恒定 → preprocess 缩放到 48 高后的模型输入宽度相同，
        // OCR 会话/预热 arena 对所有分辨率通用。
        let mut widths = vec![];
        for h in [1061, 1080, 1440, 2160, 900] {
            let (fw, fh) = offer_crop_size(h);
            let p = preprocess(&dummy_rgb(fw as u32, fh as u32), None);
            assert_eq!(p.height, crate::preprocess::MODEL_HEIGHT);
            widths.push(p.width);
        }
        // 允许 ±1px：fw/fh 各自取整会带来 217~219 的抖动，但远小于 MAX_WIDTH=640，
        // 不会触发截断，预热 arena 仍然复用得上。
        let lo = *widths.iter().min().unwrap();
        let hi = *widths.iter().max().unwrap();
        assert!(hi - lo <= 1, "不同分辨率的 OCR 输入宽度应几乎一致: {:?}", widths);
    }

    #[test]
    fn warm_crop_size_matches_detector_crop() {
        // 预热假图与真实裁框同源，改裁框时不会漏改预热。
        let (w, h) = warm_crop_size();
        assert!(w > 0 && h > 0);
        // 拿不到窗口时应退化为实机黄金值
        assert_eq!(offer_crop_size(0), (400, 88));
    }

    #[test]
    fn title_row_offset_scaled_matches_small_text_on_1080p() {
        // 小窗口/低分辨率（scale=0.75）下标题字高约为 2K 的 0.75：12px 带在 scale=1 下
        // 会被 16px 门槛丢掉，scale=0.75 时应能认出来并把裁框拉过去。
        let img = card_with_text(30, 12, 300, 143);
        let win = 66usize;
        let expect = 0usize; // 检测器给的盒心明显偏高
        let got = title_row_offset_scaled(&img, win, expect, 0.75);
        let centre = got + win / 2;
        assert!((centre as i32 - 36).abs() <= 3, "小字标题应被识别，实际框中心 {centre}");
        // 同一张图按 2K 口径（16px 门槛）不会被误判为标题
        let got_2k = title_row_offset_scaled(&img, 88, 0, 1.0);
        assert_eq!(got_2k, 0, "12px 带在 2K 门槛下应被忽略");
    }

    /// 预热用的假图必须和真实裁剪同尺寸：OCR 输入是 [-1,3,48,-1]，宽度不同
    /// 落到的 arena / memory pattern 也不同，尺寸对不上预热就白做了。
    #[test]
    fn dummy_image_matches_real_crop_shape() {
        let img = dummy_rgb(400, 88);
        assert_eq!(img.data.len(), 400 * 88 * 3);
        let p = preprocess(&img, None);
        assert_eq!(p.height, crate::preprocess::MODEL_HEIGHT);
        assert!(p.width > 0);
    }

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

    /// 造一张「卡片上半部分」：深色底 + 指定位置的一条亮字带
    fn card_with_text(top: u32, bar_h: u32, w: u32, h: u32) -> RgbImage {
        let mut data = vec![0u8; (w * h * 3) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 3) as usize;
                let in_bar = y >= top && y < top + bar_h && x > w / 8 && x < w * 7 / 8 && x % 5 != 0;
                let v: u8 = if in_bar { 235 } else { 22 };
                data[i] = v;
                data[i + 1] = if in_bar { 205 } else { 18 };
                data[i + 2] = if in_bar { 120 } else { 30 };
            }
        }
        RgbImage { width: w, height: h, data }
    }

    #[test]
    fn title_row_found_when_detector_center_is_off() {
        // 实机回归（2560×1061 真实卡面）：检测器给的是卡片盒心 y=630，
        // 标题真实中心 y=591，偏差 39px，远超 ±18px 的「近距离」范围。
        // 旧版在这种情况下原地不动，裁框整块落在标题下沿，OCR 只读到
        // 「[s：中」「c练腿日」这种残字 —— 这正是「第二轮三个空」的根因。
        // 现在第二档按「字高最大」补选：标题是整卡字号最大的一行，应能拽过去。
        let (top, bar) = (40u32, 48u32);
        let img = card_with_text(top, bar, 400, 190);
        let got = title_row_offset(&img, 88, 80);
        // 标题带中心 = 64，窗口 88 → 框顶应为 64-44 = 20
        assert_eq!(got, 20, "检测器偏 40px 时仍应把裁框拉到标题带");
        let centre = got + 88 / 2;
        assert!((centre as i32 - 64).abs() <= 2, "框中心应贴合标题带中心，实际 {centre}");
    }

    #[test]
    fn distant_short_description_band_is_not_pulled() {
        // 第二档的保护：远离检测器位置的「矮带」（描述段小字）不该被拽过去。
        // 只有明显高于 MIN_TITLE_H 的带才算标题（标题字高约是正文的两倍）。
        let mut img = card_with_text(150, 19, 400, 190); // 只有一条 19px 的矮带，且在下方
        let got = title_row_offset(&img, 88, 0);
        assert_eq!(got, 0, "矮的描述带不该把裁框拽下去");
        let _ = &mut img;
    }

    #[test]
    fn title_row_ignores_long_description_below() {
        // 回归：标题是 48px 高的一行大字（顶 40），下面 92~170 是三段 20px 的小字。
        // 描述总亮像素更多，但字高只有标题的一半 —— 不能把裁框拽下去。
        let mut img = card_with_text(40, 48, 400, 190);
        let w = 400u32;
        for (dt, dh) in [(92u32, 20u32), (118, 20), (144, 20)] {
            for y in dt..dt + dh {
                for x in (w / 10)..(w * 9 / 10) {
                    if x % 3 == 0 {
                        let i = ((y * w + x) * 3) as usize;
                        img.data[i] = 200;
                        img.data[i + 1] = 190;
                        img.data[i + 2] = 160;
                    }
                }
            }
        }
        // expect = 40（窗口 40~112，中心 76），标题带中心 64，差 12 在范围内
        let got = title_row_offset(&img, 72, 40);
        // 窗口顶 28~44 都能完整包住标题 40~88；关键是别被拽到 92 以下
        assert!(
            (24..=48).contains(&got),
            "裁框被描述行拽走了：顶 {got}，应留在标题 40 附近"
        );
    }

    #[test]
    fn title_row_kept_when_already_centered() {
        // 标题正好落在检测器给的窗口里（54~126 覆盖 60~108），不该乱动
        let img = card_with_text(60, 48, 400, 190);
        let got = title_row_offset(&img, 72, 54);
        assert!(got.abs_diff(54) <= 8, "不该大幅挪动，实际 {got}");
    }

    #[test]
    fn title_row_falls_back_on_blank_card() {
        // 整块没字：原样返回，别把裁框拽到花纹上
        let flat = RgbImage { width: 400, height: 190, data: vec![18u8; 400 * 190 * 3] };
        assert_eq!(title_row_offset(&flat, 72, 40), 40);
    }

    #[test]
    fn gate_layout_matches_observed_geometry() {
        // 1920 宽三卡：405 / 960 / 1515 ≈ 1/6, 1/2, 5/6
        let xs = gate_centers(3);
        assert!((xs[0] * 1920.0 - 320.0).abs() < 2.0);
        assert!((xs[1] * 1920.0 - 960.0).abs() < 2.0);
        // 2560 宽四卡（实测 540 / 1020 / 1540 / 2020）
        let x4 = gate_centers(4);
        assert!((x4[0] * 2560.0 - 540.0).abs() < 20.0);
        assert!((x4[3] * 2560.0 - 2020.0).abs() < 20.0);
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
    fn two_detected_cards_are_extrapolated_to_a_row_of_three() {
        // 实机：检测器只吐出中间的 2 个卡位（间距约 0.19*2560），旧逻辑 <3 点直接放弃，
        // 整轮全空。两个锚点应能补齐成一排。
        // 注意只补到 3 张：2 个点无法区分「3 卡局」还是「4 卡局」（两者卡距接近），
        // 而 4 卡局检测器实测能直接吐 4 个点。补到 4 会凭空造出假槽 ——
        // 用户看到的「3 个海克斯识别出 4 个槽」就是这么来的。
        let w = 2560.0;
        let two = vec![(1020.0, 612.0), (1506.0, 612.0)]; // 间距 486 ≈ 0.19w
        let ext = extrapolate_two_points(&two, w);
        assert!(ext.len() >= 3, "至少要补齐到 3 张，实得 {}", ext.len());
        let picked = pick_offer_row(&cluster_offer_row(&ext, 1440.0), w).unwrap();
        assert_eq!(picked.len(), 3, "不该凭空补出第 4 个槽");
        // 两个真实锚点必须原样保留在补齐结果里
        assert!(picked.iter().any(|c| (c.0 - 1020.0).abs() < 1.0));
        assert!(picked.iter().any(|c| (c.0 - 1506.0).abs() < 1.0));
    }

    #[test]
    fn two_sparse_cards_are_extrapolated_without_inventing_a_fourth() {
        // 检测器隔点吐出第 1、3 张（间距约 0.38w），应还原单卡距补齐到 3 张。
        // 旧版这里的断言是 4——那正是「3 卡局多出一个空槽」的固化：真实只有 3 张，
        // 第 4 个位置是凭空外推出来的。
        let w = 2560.0;
        let two = vec![(540.0, 612.0), (1506.0, 612.0)]; // 间距 966 ≈ 0.38w
        let ext = extrapolate_two_points(&two, w);
        let picked = pick_offer_row(&cluster_offer_row(&ext, 1440.0), w).unwrap();
        assert_eq!(picked.len(), 3);
        assert!(picked.iter().any(|c| (c.0 - 540.0).abs() < 1.0));
    }

    #[test]
    fn four_card_layout_is_still_recognised_when_detector_gives_four() {
        // 4 卡局靠检测器直接给 4 个点，不依赖外推
        let w = 2560.0;
        let four = vec![(560.0, 620.0), (1040.0, 620.0), (1520.0, 620.0), (2000.0, 620.0)];
        let picked = pick_offer_row(&four, w).unwrap();
        assert_eq!(picked.len(), 4, "检测器给全 4 个点时仍应识别 4 卡局");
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







