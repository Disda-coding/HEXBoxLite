//! HexLite 核心装配：应用状态、轮询识别状态机、叠加层窗口、命令与热键。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

pub mod capture;
pub mod aliases;
pub mod catalog;
pub mod config;
pub mod datasource;
pub mod hexbox;
pub mod detector_probe;
pub mod hero_pick;
pub mod locator;
pub mod lcu;
pub mod matcher;
pub mod ocr;
pub mod pipeline;
pub mod preprocess;
pub mod recommender;
pub mod selftest;
pub mod stability;
pub mod wgc;

use anyhow::Result;
use config::Settings;
use std::sync::{Arc, Mutex};
use tauri::{Emitter, Manager};

pub struct AppState {
    pub settings: Mutex<Settings>,
    pub catalog: Mutex<Option<Arc<catalog::Catalog>>>,
    pub ocr: Mutex<Option<ocr::OcrEngine>>,
    /// 卡牌中心检测器（可选，本机存在 HexBox 的 own-card-detector.onnx 时才启用）
    pub detector: Mutex<Option<locator::Detector>>,
    pub engine: Mutex<pipeline::Engine>,
    pub data_log: Mutex<Vec<String>>,
    pub data_building: Mutex<bool>,
}

impl AppState {
    pub fn log(&self, s: String) {
        log::info!("{}", s);
        if let Ok(mut l) = self.data_log.lock() {
            l.push(s);
            let n = l.len();
            if n > 300 {
                let drain = n - 300;
                l.drain(0..drain);
            }
        }
    }
}

pub type Shared = Arc<AppState>;

/// 命名互斥体实现单实例；句柄故意泄漏，随进程退出释放
fn acquire_single_instance() -> bool {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    unsafe {
        let name = HSTRING::from("Local\\HexLite_SingleInstance_v1");
        match CreateMutexW(None, true, &name) {
            Ok(_handle) => GetLastError() != ERROR_ALREADY_EXISTS,
            Err(_) => true,
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() -> Result<()> {
    capture::ensure_dpi_aware();
    // 单实例：避免两个进程抢同一组全局热键
    if !acquire_single_instance() {
        return Err(anyhow::anyhow!("HexLite 已在运行（请检查托盘或任务管理器）"));
    }
    // rustls 加密提供者（ring，纯 Rust + 少量 C，无需 CMake/NASM）
    let _ = rustls::crypto::ring::default_provider().install_default();
    init_logger();

    let settings = Settings::load().unwrap_or_default();
    // 抓屏后端跟着设置走（默认 auto：GDI 为主，纯黑帧转 WGC）
    capture::set_backend(capture::Backend::parse(&settings.capture_backend));
    let state = Arc::new(AppState {
        settings: Mutex::new(settings),
        catalog: Mutex::new(None),
        ocr: Mutex::new(None),
        detector: Mutex::new(None),
        engine: Mutex::new(pipeline::Engine::default()),
        data_log: Mutex::new(vec![format!("HexLite {} 启动", env!("CARGO_PKG_VERSION"))]),
        data_building: Mutex::new(false),
    });

    // 启动时加载离线目录（若有）
    {
        let dir = config::data_dir();
        match catalog::Catalog::load(&dir) {
            Ok(c) => {
                state.log(format!("已加载目录：{} 符文 / {} 英雄 / patch {}", c.augments.len(), c.champions.len(), c.meta.patch));
                *state.catalog.lock().unwrap() = Some(Arc::new(c));
            }
            Err(_) => state.log("本地无数据目录，请点击「更新数据」".into()),
        }
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_global_shortcut::Builder::new().with_handler(shortcut_handler).build())
        .manage(state)
        .setup(|app| {
            use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut};
            // 热键可能被其他实例占用：注册失败只记日志，不阻止启动
            for sc in [
                Shortcut::new(Some(Modifiers::SHIFT), Code::F7),
                Shortcut::new(Some(Modifiers::SHIFT), Code::F8),
                Shortcut::new(Some(Modifiers::SHIFT), Code::F9),
            ] {
                if let Err(e) = app.global_shortcut().register(sc) {
                    log::warn!("热键 {:?} 注册失败（可能已被其他实例占用）: {}", sc, e);
                }
            }

            pipeline::create_overlay(app.handle())?;
            pipeline::create_gear(app.handle())?;

            // 启动后静默检查 HexBox 公开数据：缓存 24h 内不重复拉取，
            // 请求失败只记日志并继续用缓存/内置快照，不阻塞界面。
            tauri::async_runtime::spawn(async move {
                let dir = config::data_dir();
                let _ = tauri::async_runtime::spawn_blocking(move || {
                    let _ = hexbox::auto_refresh_if_stale(&dir, 24 * 3600);
                })
                .await;
            });

            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut ticker = tokio::time::interval(std::time::Duration::from_millis(100));
                loop {
                    ticker.tick().await;
                    let app = handle.clone();
                    let _ = tauri::async_runtime::spawn_blocking(move || {
                        pipeline::tick(&app);
                        pipeline::sync_gear(&app);
                    })
                    .await;
                }
            });
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut ticker = tokio::time::interval(std::time::Duration::from_secs(5));
                loop {
                    ticker.tick().await;
                    let app = handle.clone();
                    let _ = tauri::async_runtime::spawn_blocking(move || pipeline::refresh_hero(&app)).await;
                }
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            // 关主窗口 = 退出整个程序：浮窗/出装窗是独立窗口，
            // 不处理的话主窗关了进程还活着，后台仍在截屏识别。
            if let tauri::WindowEvent::CloseRequested { .. } = event {
                if window.label() == "main" {
                    let app = window.app_handle();
                    for label in ["overlay", "gear"] {
                        if let Some(w) = app.get_webview_window(label) {
                            let _ = w.hide();
                        }
                    }
                    {
                        let state = app.state::<Shared>();
                        let guard = state.engine.lock();
                        if let Ok(mut e) = guard {
                            e.enabled = false;
                            e.overlay_visible = false;
                        }
                    }
                    log::info!("主窗口关闭，退出进程");
                    app.exit(0);
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            update_settings,
            refresh_data,
            set_hero,
            hero_detail,
            hero_items,
            manual_ocr,
            hexbox_status,
            hexbox_hero,
            hexbox_refresh,
            toggle_overlay,
            debug_capture,
            show_overlay_window,
            hide_overlay_temporarily,
            set_overlay_interactive,
            last_recommendation,
            apply_rect_offset,
            reset_rects,
            ui_debug,
        ])
        .run(tauri::generate_context!())?;
    Ok(())
}

fn shortcut_handler(app: &tauri::AppHandle, shortcut: &tauri_plugin_global_shortcut::Shortcut, event: tauri_plugin_global_shortcut::ShortcutEvent) {
    use tauri_plugin_global_shortcut::{Code, Modifiers, Shortcut, ShortcutState};
    if event.state() != ShortcutState::Pressed {
        return;
    }
    let f7 = Shortcut::new(Some(Modifiers::SHIFT), Code::F7);
    let f8 = Shortcut::new(Some(Modifiers::SHIFT), Code::F8);
    let f9 = Shortcut::new(Some(Modifiers::SHIFT), Code::F9);
    if *shortcut == f7 {
        pipeline::toggle_visible(app);
    } else if *shortcut == f8 {
        let _ = pipeline::force_tick(app);
    } else if *shortcut == f9 {
        pipeline::hide_temporarily(app);
    }
}

// ---------------- 命令 ----------------

/// 叠加层页面加载完成后主动拉取一次当前结果，避免错过启动阶段的事件
/// 叠加层/控制台页面把自身状态写进日志，便于排查页面是否加载
#[tauri::command]
fn ui_debug(state: tauri::State<'_, Shared>, msg: String) {
    state.log(format!("[ui] {}", msg));
}

#[tauri::command]
fn last_recommendation(app: tauri::AppHandle) -> Option<recommender::Recommendation> {
    pipeline::last_recommendation(&app)
}

#[tauri::command]
fn get_state(state: tauri::State<'_, Shared>) -> serde_json::Value {
    let s = state.settings.lock().unwrap().clone();
    let cat = state.catalog.lock().unwrap().clone();
    let engine = state.engine.lock().unwrap();
    let heroes: Vec<serde_json::Value> = cat
        .as_ref()
        .map(|c| {
            c.champions
                .iter()
                .map(|h| {
                    // 名册页双信源：ResG 全局胜率 + 竞品 HexBox 胜率/出场率/场次
                    let hb = hexbox::roster_for(&h.name);
                    let (hex_wr, hex_pr, hex_games) = match hb {
                        Some(r) => (
                            Some(r.win_rate),
                            Some(r.pick_rate),
                            Some(r.games),
                        ),
                        None => (None, None, None),
                    };
                    serde_json::json!({
                        "id": h.id, "name": h.name, "title": h.title, "alias": h.alias,
                        "wr": h.wr, "tier": h.tier,
                        "hex_wr": hex_wr, "hex_pr": hex_pr, "hex_games": hex_games,
                        "hex_delta": hex_wr.map(|x| x - h.wr),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "settings": s,
        "catalog": cat.as_ref().map(|c| serde_json::json!({
            "patch": c.meta.patch, "generated_at": c.meta.generated_at, "augments": c.augments.len(), "champions": c.champions.len(),
            "hex_scored": c.augments.iter().filter(|a| a.hex_score.is_some()).count()
        })),
        "heroes": heroes,
        "rects": s.augment_rects(),
        "engine": {
            "enabled": engine.enabled,
            "overlay_visible": engine.overlay_visible,
            "detected_hero": engine.detected_hero.as_ref().map(|h| h.0),
            "detected_hero_name": engine.detected_hero.as_ref().map(|h| h.1.clone()),
            "hero_source": engine.hero_source,
            "phase": engine.phase,
            "last_ocr": engine.last_raw,
            "last_conf": engine.last_conf,
            "payload_conf": engine.payload_conf,
            "confirmed_slots": engine.confirmed_slots,
            "last_ocr_ms": engine.last_ocr_ms,
            "round": engine.round,
            "status": engine.status,
        },
        "logs": state.data_log.lock().unwrap().clone(),
        "capture": capture::report_json(),
        "building": *state.data_building.lock().unwrap(),
    })
}

#[tauri::command]
fn update_settings(state: tauri::State<'_, Shared>, patch: serde_json::Value) -> Result<(), String> {
    {
        let mut s = state.settings.lock().unwrap();
        if let Some(v) = patch.get("game_width").and_then(|v| v.as_u64()) {
            s.game_width = v as u32;
        }
        if let Some(v) = patch.get("game_height").and_then(|v| v.as_u64()) {
            s.game_height = v as u32;
        }
        if let Some(v) = patch.get("monitor_index").and_then(|v| v.as_u64()) {
            s.monitor_index = v as usize;
        }
        if let Some(v) = patch.get("poll_interval_ms").and_then(|v| v.as_u64()) {
            s.poll_interval_ms = v;
        }
        if let Some(v) = patch.get("match_cutoff").and_then(|v| v.as_f64()) {
            s.match_cutoff = v;
        }
        if let Some(v) = patch.get("confirm_min_confidence").and_then(|v| v.as_f64()) {
            s.confirm_min_confidence = v.clamp(0.30, 0.99);
        }
        if let Some(v) = patch.get("confirm_min_frames").and_then(|v| v.as_u64()) {
            s.confirm_min_frames = (v as u32).clamp(1, 8);
        }
        if let Some(v) = patch.get("lcu_enabled").and_then(|v| v.as_bool()) {
            s.lcu_enabled = v;
        }
        if let Some(v) = patch.get("capture_backend").and_then(|v| v.as_str()) {
            let b = capture::Backend::parse(v);
            s.capture_backend = b.as_str().to_string();
            capture::set_backend(b);
        }
        if let Some(v) = patch.get("overlay_offset_y").and_then(|v| v.as_i64()) {
            s.overlay_offset_y = v as i32;
        }
        if let Some(v) = patch.get("overlay_scale").and_then(|v| v.as_f64()) {
            s.overlay_scale = v;
        }
        if let Some(v) = patch.get("custom_rects") {
            if v.is_null() {
                s.custom_rects = None;
            } else if let Ok(r) = serde_json::from_value::<Vec<config::Rect>>(v.clone()) {
                if r.len() == 3 {
                    s.custom_rects = Some(r);
                }
            }
        }
        if let Some(v) = patch.get("debug_dir").and_then(|v| v.as_str()) {
            s.debug_dir = if v.is_empty() { None } else { Some(std::path::PathBuf::from(v)) };
        }
        if let Err(e) = s.save() {
            return Err(format!("保存设置失败: {}", e));
        }
    }
    Ok(())
}

/// 在当前预设基础上整体偏移三个识别框（识别框偏了时用），并写成自定义区域
#[tauri::command]
fn apply_rect_offset(state: tauri::State<'_, Shared>, dx: i32, dy: i32) -> Result<Vec<config::Rect>, String> {
    let mut s = state.settings.lock().unwrap();
    let mut rects = s.augment_rects();
    for r in rects.iter_mut() {
        r.x += dx;
        r.y += dy;
    }
    s.custom_rects = Some(rects.clone());
    s.save().map_err(|e| format!("保存失败: {:#}", e))?;
    Ok(rects)
}

/// 清除自定义区域，回到按分辨率换算的预设
#[tauri::command]
fn reset_rects(state: tauri::State<'_, Shared>) -> Result<Vec<config::Rect>, String> {
    let mut s = state.settings.lock().unwrap();
    s.custom_rects = None;
    s.save().map_err(|e| format!("保存失败: {:#}", e))?;
    Ok(s.augment_rects())
}

#[tauri::command]
fn set_hero(state: tauri::State<'_, Shared>, id: Option<u64>) {    let mut s = state.settings.lock().unwrap();
    s.manual_hero_id = id;
    let _ = s.save();
    let mut e = state.engine.lock().unwrap();
    e.hero_source = if id.is_some() { "manual" } else { "" }.into();
}

/// 单个英雄的两源账本：Hexdata 综合评分 + ResG 本英雄统计
#[tauri::command]
fn hero_detail(state: tauri::State<'_, Shared>, hero_id: u64) -> Option<serde_json::Value> {
    let cat = state.catalog.lock().unwrap().clone()?;
    let idx = *cat.champ_by_id.get(&hero_id)?;
    let c = cat.champions[idx].clone();

    let mut rows: Vec<serde_json::Value> = Vec::new();
    let mut total_games = 0u64;
    if let Some(list) = cat.hero_augments.get(&hero_id) {
        for st in list {
            let Some(&ai) = cat.aug_by_id.get(&st.augment_id) else {
                continue;
            };
            let a = &cat.augments[ai];
            total_games += st.games;
            rows.push(serde_json::json!({
                "augment_id": a.id,
                "name": a.name,
                "quality": a.quality,
                "hex_score": a.hex_score,
                "hex_wr": a.hex_wr,
                "global_wr": a.wr,
                "global_games": a.games,
                "hero_wr": st.wr,
                "hero_games": st.games,
                "delta": st.delta,
                "label": st.label,
            }));
        }
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r["hero_games"].as_u64().unwrap_or(0)));
    let hex_rows = rows.iter().filter(|r| !r["hex_score"].is_null()).count();

    // 推荐榜：按浮窗同一套公式排（Hexdata 底分 + 本英雄增量）；多给一些，前端再按胜率/品质重排
    let recs = recommender::rank_all(&cat, hero_id, 60);

    // 出装：六神装，两平台各取前六（ResG 有胜率/出场率/胜负影响，Hexdata 有 HexScore）
    let (resg_items, mut hex_items) = cat.top_items(hero_id, 6);
    // Hexdata 是按需抓的，目录里可能还空着；本地有缓存就直接补上，不发网络请求
    if hex_items.is_empty() {
        if let Some(mut cached) = crate::datasource::cached_hero_items(hero_id, &cat.meta.patch) {
            cached.sort_by(|a, b| {
                b.score.unwrap_or(0.0).partial_cmp(&a.score.unwrap_or(0.0)).unwrap_or(std::cmp::Ordering::Equal)
            });
            hex_items = cached.into_iter().take(6).map(|s| (cat.item_name(s.id), s)).collect();
        }
    }
    let pack = |list: Vec<(String, catalog::ItemStat)>| {
        list.into_iter()
            .map(|(name, s)| {
                serde_json::json!({
                    "name": name, "wr": s.wr, "games": s.games, "pr": s.pr, "score": s.score,
                    "delta": s.delta
                })
            })
            .collect::<Vec<_>>()
    };
    // ResG 第5件「装备组合」：整条五件套，不是单件装备排行
    let order = cat.best_order(hero_id).map(|(names, o)| {
        serde_json::json!({ "names": names, "wr": o.wr, "games": o.games, "pr": o.pr })
    });
    let combos: Vec<serde_json::Value> = cat
        .combos(hero_id)
        .into_iter()
        .map(|(names, o)| {
            serde_json::json!({
                "names": names, "wr": o.wr, "games": o.games, "pr": o.pr,
                "delta": o.wr - c.wr
            })
        })
        .collect();

    Some(serde_json::json!({
        "hero": { "id": c.id, "name": c.name, "title": c.title, "alias": c.alias, "wr": c.wr, "tier": c.tier },
        "total_games": total_games,
        "augment_count": rows.len(),
        "hex_count": hex_rows,
        "rows": rows,
        "recs": recs,
        "items": { "resg": pack(resg_items), "hex": pack(hex_items), "order": order, "combos": combos },
    }))
}

/// HexBox 信源状态：缓存元信息 + 是否找到竞品安装目录
#[tauri::command]
fn hexbox_status() -> serde_json::Value {
    let dir = config::data_dir();
    let info = hexbox::destiny_cache_info(&dir);
    serde_json::json!({
        "cache": info.clone(),
        "snapshot": info.as_ref().map(|v| v.get("source").and_then(|s| s.as_str()) == Some("snapshot")).unwrap_or(false),
        "install_dir": hexbox::hexbox_install_dir().map(|p| p.to_string_lossy().to_string()),
        "endpoint": "https://box.hexdata.com.cn/v1/web/hexdata/destiny.json",
    })
}

/// HexBox 英雄查询：公开 destiny.json（线上缓存）+ 竞品随附公式出装
#[tauri::command]
fn hexbox_hero(hero_id: u64) -> Result<serde_json::Value, String> {
    let dir = config::data_dir();
    let d = hexbox::load_destiny(&dir).map_err(|e| e.to_string())?;
    let formulas = hexbox::load_formula_builds().unwrap_or_default();
    Ok(hexbox::hero_view(&d, hero_id, &formulas))
}

/// 刷新 HexBox 公开数据（只访问公开端点，失败回退缓存）
#[tauri::command]
fn hexbox_refresh() -> Result<serde_json::Value, String> {
    let dir = config::data_dir();
    let d = hexbox::refresh_destiny(&dir, true).map_err(|e| e.to_string())?;
    Ok(serde_json::json!({
        "patch": d.patch,
        "generated_at": d.generated_at,
        "heroes": d.heroes.len(),
    }))
}

/// 当前英雄的推荐出装（ResG 6 件 + Hexdata 5 件 + 最佳 5 件套路线）
#[tauri::command]
fn hero_items(state: tauri::State<'_, Shared>, hero_id: u64) -> Option<serde_json::Value> {
    let cat = state.catalog.lock().unwrap().clone()?;
    let (resg, mut hex) = cat.top_items(hero_id, 6);
    if hex.is_empty() {
        if let Some(mut cached) = crate::datasource::cached_hero_items(hero_id, &cat.meta.patch) {
            cached.sort_by(|a, b| {
                b.score.unwrap_or(0.0).partial_cmp(&a.score.unwrap_or(0.0)).unwrap_or(std::cmp::Ordering::Equal)
            });
            hex = cached.into_iter().take(6).map(|s| (cat.item_name(s.id), s)).collect();
        }
    }
    let pack = |list: Vec<(String, crate::catalog::ItemStat)>| -> Vec<serde_json::Value> {
        list.into_iter()
            .map(|(name, s)| {
                serde_json::json!({
                    "name": name,
                    "wr": s.wr,
                    "games": s.games,
                    "pr": s.pr,
                    "score": s.score,
                    "delta": s.delta,
                })
            })
            .collect()
    };
    let order = cat.best_order(hero_id).map(|(names, o)| {
        serde_json::json!({ "names": names, "wr": o.wr, "games": o.games, "pr": o.pr })
    });
    Some(serde_json::json!({
        "hero_id": hero_id,
        "name": cat.champion_name(hero_id),
        "resg": pack(resg),
        "hex": pack(hex).into_iter().take(5).collect::<Vec<_>>(),
        "order": order,
    }))
}

#[tauri::command]
fn refresh_data(app: tauri::AppHandle, state: tauri::State<'_, Shared>) -> Result<String, String> {
    {
        let mut b = state.data_building.lock().unwrap();
        if *b {
            return Err("数据正在构建中".into());
        }
        *b = true;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<Shared>();
        let dir = config::data_dir();
        let st = state.inner().clone();
        let st2 = st.clone();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            datasource::Progress { log: move |s: String| st2.log(s) }.build(&dir)
        }));
        match result {
            Ok(Ok(c)) => {
                st.log(format!("目录构建成功：{} 符文 / {} 英雄", c.augments.len(), c.champions.len()));
                *state.catalog.lock().unwrap() = Some(Arc::new(c));
            }
            Ok(Err(e)) => st.log(format!("目录构建失败: {:#}", e)),
            Err(_) => st.log("目录构建过程中发生 panic".into()),
        }
        *state.data_building.lock().unwrap() = false;
        let _ = app.emit_to("main", "data-progress", ());
    });
    Ok("已开始构建".into())
}

#[tauri::command]
fn manual_ocr(app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    pipeline::force_tick(&app).map(|r| serde_json::to_value(r).unwrap_or(serde_json::Value::Null)).map_err(|e| format!("{:#}", e))
}

#[tauri::command]
fn toggle_overlay(app: tauri::AppHandle) -> bool {
    pipeline::toggle_visible(&app)
}

#[tauri::command]
fn show_overlay_window(app: tauri::AppHandle, show: bool) {
    pipeline::set_overlay_visible(&app, show);
}

#[tauri::command]
fn hide_overlay_temporarily(app: tauri::AppHandle) {
    pipeline::hide_temporarily(&app);
}

#[tauri::command]
fn set_overlay_interactive(app: tauri::AppHandle, interactive: bool) {
    pipeline::set_overlay_interactive(&app, interactive);
}

#[tauri::command]
fn debug_capture(app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    pipeline::debug_capture(&app).map_err(|e| format!("{:#}", e))
}

// ---------------- 日志 ----------------

struct FileLogger {
    file: Mutex<std::fs::File>,
}

impl log::Log for FileLogger {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, record: &log::Record) {
        use std::io::Write;
        if let Ok(mut f) = self.file.lock() {
            let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let _ = writeln!(f, "[{}] {} {}", secs, record.level(), record.args());
        }
    }
    fn flush(&self) {}
}

fn init_logger() {
    let path = config::app_dir().map(|d| d.join("hexlite.log")).unwrap_or_else(|_| std::path::PathBuf::from("hexlite.log"));
    if let Ok(f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = log::set_boxed_logger(Box::new(FileLogger { file: Mutex::new(f) }));
        log::set_max_level(log::LevelFilter::Info);
    }
}



