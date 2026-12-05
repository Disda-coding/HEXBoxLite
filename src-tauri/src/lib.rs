//! HexLite 核心装配：应用状态、轮询识别状态机、叠加层窗口、命令与热键。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

pub mod capture;
pub mod capture_probe;
pub mod aliases;
pub mod catalog;
pub mod config;
pub mod ctc;
pub mod dataupdate;
pub mod datasource;
pub mod hexbox;
pub mod detector_probe;
pub mod hero_pick;
pub mod locator;
pub mod lcu;
pub mod matcher;
pub mod minisign;
pub mod ocr;
pub mod picker;
pub mod pipeline;
pub mod preprocess;
pub mod recommender;
pub mod selftest;
pub mod stability;
pub mod update;
pub mod wgc;

use anyhow::Result;
use config::Settings;
use std::sync::{Arc, Mutex};
use tauri::{Emitter, Manager};

pub struct AppState {
    pub settings: Mutex<Settings>,
    pub catalog: Mutex<Option<Arc<catalog::Catalog>>>,
    /// 目录代次：每次换目录 +1。CTC 索引按它判断自己是不是给旧目录建的。
    ///
    /// 以前靠「候选条数 ≠ 目录条数」判断，目录里改了名字但条数不变时索引会一直是旧的，
    /// 预热和启动时的数据更新又是并发的，预热很可能拿到旧目录（实测预热建了 277 条、
    /// 目录是 278 条，首个识别周期被迫在关键路径上重建）。
    pub catalog_gen: std::sync::atomic::AtomicU64,
    pub ocr: Mutex<Option<ocr::OcrEngine>>,
    /// CTC 目录打分索引：按 OCR 字典把符文目录编码一次，每帧只做 DP。
    /// 第二个元素是建索引时的目录代次。
    pub ctc: Mutex<Option<(Arc<ctc::CatalogEncoder>, u64)>>,
    /// 卡牌中心检测器（可选，本机存在 HexBox 的 own-card-detector.onnx 时才启用）
    pub detector: Mutex<Option<locator::Detector>>,
    pub engine: Mutex<pipeline::Engine>,
    pub data_log: Mutex<Vec<String>>,
    pub data_building: Mutex<bool>,
    /// 最近一次启动时的两源版本检查状态（idle / checking / up-to-date / updating / updated / failed）
    pub data_check: Mutex<serde_json::Value>,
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

    /// 换目录的唯一入口：存 Arc 并把代次 +1。
    /// 任何绕过它直接写 `catalog` 字段的地方都会让 CTC 索引误判成「还是新的」。
    pub fn install_catalog(&self, c: catalog::Catalog) {
        self.catalog_gen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        *self.catalog.lock().unwrap() = Some(Arc::new(c));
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
        catalog_gen: std::sync::atomic::AtomicU64::new(0),
        ocr: Mutex::new(None),
        ctc: Mutex::new(None),
        detector: Mutex::new(None),
        engine: Mutex::new(pipeline::Engine::default()),
        data_log: Mutex::new(vec![format!("HexLite {} 启动", env!("CARGO_PKG_VERSION"))]),
        data_building: Mutex::new(false),
        data_check: Mutex::new(serde_json::json!({
            "phase": "idle", "checked_at": "", "remote_resg": "", "remote_hexdata": "",
            "stale": false, "message": "还没检查",
        })),
    });

    // 启动时加载离线目录（若有）
    {
        let dir = config::data_dir();
        match catalog::Catalog::load(&dir) {
            Ok(c) => {
                state.log(format!("已加载目录：{} 符文 / {} 英雄 / patch {}", c.augments.len(), c.champions.len(), c.meta.patch));
                state.install_catalog(c);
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
            pipeline::prewarm_overlay(app.handle());
            pipeline::create_gear(app.handle())?;
            picker::create_picker(app.handle())?;
            // 调试/自测：--picker-preview 启动后直接把浮层亮出来
            if std::env::args().any(|a| a == "--picker-preview") {
                let h = app.handle().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(1500));
                    let h2 = h.clone();
                    let _ = h.run_on_main_thread(move || picker::preview(&h2));
                });
            }

            // 自动更新：先把上次装的尾收掉（成功/没生效都记一行），再按设置悄悄查一次
            {
                let shared = app.state::<Shared>().inner().clone();
                if let Some(msg) = update::after_start() {
                    shared.log(msg);
                }
                let (auto, url) = {
                    let s = shared.settings.lock().unwrap();
                    (s.update_auto_check, s.update_url.clone())
                };
                if auto {
                    tauri::async_runtime::spawn(async move {
                        let _ = tauri::async_runtime::spawn_blocking(move || {
                            if let Err(e) = update::auto_check(&url) {
                                log::info!("自动更新检查没成功：{:#}", e);
                            }
                        })
                        .await;
                    });
                }
            }

            // 启动后静默检查 HexBox 公开数据：缓存 24h 内不重复拉取，
            // 请求失败只记日志并继续用缓存/内置快照，不阻塞界面。
            tauri::async_runtime::spawn(async move {
                let dir = config::data_dir();
                let _ = tauri::async_runtime::spawn_blocking(move || {
                    let _ = hexbox::auto_refresh_if_stale(&dir, 24 * 3600);
                })
                .await;
            });

            // 启动时完整数据更新：数据包 → 重载目录 → 联网比对两源版本 → 过期则重建。
            // 每一步都会通知面板刷新状态；失败只记日志、保留旧数据，不阻塞界面。
            {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    let _ = tauri::async_runtime::spawn_blocking(move || {
                        auto_check_sources(&handle);
                    })
                    .await;
                });
            }

            // 预热：检测器 / OCR 模型 / CTC 目录索引原本都是**第一帧现用现加载**。
            // 一次加载要读 onnx 会话（检测器 60MB、OCR 16MB）+ 建 277 条候选的编码表，
            // 实测合起来 1~2 秒，全压在「第一个海克斯出现」那一刻 —— 这就是用户说的
            // 冷启动慢（第一个海克斯出来要等比较久）。启动后立刻在后台加载好，
            // 等到真要识别时只剩推理本身。
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let app = handle.clone();
                let _ = tauri::async_runtime::spawn_blocking(move || {
                    let t = std::time::Instant::now();
                    pipeline::warm_up(&app);
                    log::info!("识别引擎预热完成 {}ms", t.elapsed().as_millis());
                })
                .await;
            });

            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut ticker = tokio::time::interval(std::time::Duration::from_millis(100));
                loop {
                    ticker.tick().await;
                    let app = handle.clone();
                    let _ = tauri::async_runtime::spawn_blocking(move || pipeline::tick(&app)).await;
                }
            });
            // 出装窗同步单独一个任务：它内部有 120ms 的「等 WebView 画完」，
            // 和 tick 串在一起会把下一轮识别整体推迟（旧版就是串在同一个任务里）。
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut ticker = tokio::time::interval(std::time::Duration::from_millis(500));
                loop {
                    ticker.tick().await;
                    let app = handle.clone();
                    let _ = tauri::async_runtime::spawn_blocking(move || pipeline::sync_gear(&app)).await;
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
            // 选人助手：只在 ChampSelect 阶段显示，平时隐藏，代价是一次本地 HTTP
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut ticker = tokio::time::interval(std::time::Duration::from_millis(700));
                loop {
                    ticker.tick().await;
                    let app = handle.clone();
                    let _ = tauri::async_runtime::spawn_blocking(move || picker::tick(&app)).await;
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
                    for label in ["overlay", "gear", "picker"] {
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
            update_check,
            update_install,
            data_update_check,
            toggle_overlay,
            debug_capture,
            show_overlay_window,
            hide_overlay_temporarily,
            set_overlay_interactive,
            last_recommendation,
            apply_rect_offset,
            reset_rects,
            ui_debug,
            gear_fit,
            picker_fit,
            get_picker_state,
            picker_preview,
            relaunch_as_admin,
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

/// 出装窗按内容实测高度自适配（页面在布局完成后调用）
#[tauri::command]
fn gear_fit(app: tauri::AppHandle, h: f64) {
    pipeline::gear_fit(&app, h);
}

/// 选人浮层按内容实测高度自适配（页面在布局完成后调用）
#[tauri::command]
fn picker_fit(app: tauri::AppHandle, need: f64, compact: bool) -> serde_json::Value {
    picker::fit_height(&app, need, compact)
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
        "catalog": cat.as_ref().map(|c| {
            // 两个统计源各自的更新状态：ResG 给版本，Hexdata 给 build id。
            // hexdata_build 为空表示上次构建时该源抓取失败（只剩 ResG 数据）。
            let sources = serde_json::json!([
                {
                    "key": "resg",
                    "name": "ResG",
                    "version": c.meta.resg_version,
                    "updated_at": c.meta.generated_at,
                    "ok": !c.meta.resg_version.is_empty(),
                },
                {
                    "key": "hexdata",
                    "name": "Hexdata",
                    "version": c.meta.hexdata_build,
                    "updated_at": c.meta.generated_at,
                    "ok": !c.meta.hexdata_build.is_empty(),
                }
            ]);
            serde_json::json!({
                "patch": c.meta.patch, "generated_at": c.meta.generated_at, "augments": c.augments.len(), "champions": c.champions.len(),
                "hex_scored": c.augments.iter().filter(|a| a.hex_score.is_some()).count(),
                "resg_version": c.meta.resg_version,
                "hexdata_build": c.meta.hexdata_build,
                "sources": sources,
            })
        }),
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
        "data_check": state.data_check.lock().unwrap().clone(),
        "capture": capture::report_json(),
        "update": update::snapshot(),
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
        if let Some(v) = patch.get("update_url").and_then(|v| v.as_str()) {
            let v = v.trim();
            s.update_url = if v.is_empty() { update::MANIFEST_URL_DEFAULT.to_string() } else { v.to_string() };
        }
        if let Some(v) = patch.get("update_auto_check").and_then(|v| v.as_bool()) {
            s.update_auto_check = v;
        }
        if let Some(v) = patch.get("overlay_offset_y").and_then(|v| v.as_i64()) {
            s.overlay_offset_y = v as i32;
        }
        if let Some(v) = patch.get("overlay_scale").and_then(|v| v.as_f64()) {
            s.overlay_scale = v;
        }
        // 出装窗：用户拖过就固定（gear_pinned），复位时清掉固定位置与旧偏移
        if let Some(v) = patch.get("gear_pinned").and_then(|v| v.as_bool()) {
            s.gear_pinned = v;
            if !v {
                s.gear_offset_x = 0;
                s.gear_offset_y = 0;
            }
        }
        // 旧字段：保留兼容（未固定时才作为自动贴位的基准偏移）
        if let Some(v) = patch.get("gear_offset_x").and_then(|v| v.as_i64()) {
            s.gear_offset_x = v as i32;
        }
        if let Some(v) = patch.get("gear_offset_y").and_then(|v| v.as_i64()) {
            s.gear_offset_y = v as i32;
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
                    "id": s.id, "name": name, "wr": s.wr, "games": s.games, "pr": s.pr, "score": s.score,
                    "delta": s.delta
                })
            })
            .collect::<Vec<_>>()
    };
    // ResG 第5件「装备组合」：整条五件套，不是单件装备排行
    // ids 是给控制台画装备图标用的（只给中文名没法一眼认出五件套的差异）
    let order = cat.best_order(hero_id).map(|(names, o)| {
        serde_json::json!({ "ids": o.items, "names": names, "wr": o.wr, "games": o.games, "pr": o.pr })
    });
    let combos: Vec<serde_json::Value> = cat
        .combos(hero_id)
        .into_iter()
        .map(|(names, o)| {
            serde_json::json!({
                "ids": o.items, "names": names, "wr": o.wr, "games": o.games, "pr": o.pr,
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

/// 启动时的完整数据更新流程（顺序执行，全程后台静默）：
///   1. L2 数据包：拉仓库 raw 上的 catalog.json，sha256 校验后替换磁盘文件
///   2. 重新从磁盘载入目录到内存（这样 L2 的新数据本次启动就生效，不用重启）
///   3. 联网比对 ResG / Hexdata 的远端版本与 catalog.meta，过期则重建目录并热替换内存
/// 任何一步失败都只写日志和状态、保留旧数据，不影响识别和界面。
fn auto_check_sources(app: &tauri::AppHandle) {
    use tauri::Emitter;
    let shared = app.state::<Shared>().inner().clone();

    // 全程占住「正在构建」标记：手动「更新数据」和这条启动流程会并发写 catalog.json
    // 和同一批缓存文件。原来只在重建阶段才置位，L2 阶段和远端比对阶段是裸奔的。
    {
        let mut b = shared.data_building.lock().unwrap();
        if *b {
            shared.log("已有数据构建在进行，启动检查跳过".into());
            return;
        }
        *b = true;
    }
    struct BuildingGuard(Shared);
    impl Drop for BuildingGuard {
        fn drop(&mut self) {
            *self.0.data_building.lock().unwrap() = false;
        }
    }
    let _guard = BuildingGuard(shared.clone());

    fn set_check(app: &tauri::AppHandle, shared: &Shared, v: serde_json::Value) {
        *shared.data_check.lock().unwrap() = v;
        let _ = app.emit_to("main", "data-progress", ());
    }

    set_check(app, &shared, serde_json::json!({
        "phase": "checking", "checked_at": "", "remote_resg": "", "remote_hexdata": "",
        "stale": false, "message": "正在检查数据包…",
    }));

    // 1) 数据包热更新（纯 JSON，失败不影响后续）
    let dir = config::data_dir();
    dataupdate::auto_check(&dir);

    // 2) 重新载入磁盘目录：L2 刚替换过文件也能本次启动就生效
    match catalog::Catalog::load(&dir) {
        Ok(c) => {
            shared.log(format!("载入目录：patch {} / ResG {} / Hexdata {}", c.meta.patch, c.meta.resg_version, c.meta.hexdata_build));
            shared.install_catalog(c);
        }
        Err(e) => shared.log(format!("磁盘目录读取失败（沿用内存数据）：{:#}", e)),
    }

    let local = shared.catalog.lock().unwrap().as_ref().map(|c| {
        (
            c.meta.resg_version.clone(),
            c.meta.hexdata_build.clone(),
            c.meta.resg_stamp.clone(),
            c.meta.generated_at.clone(),
        )
    });
    set_check(app, &shared, serde_json::json!({
        "phase": "checking", "checked_at": "", "remote_resg": "", "remote_hexdata": "",
        "stale": false, "message": "正在联网查两个源…",
    }));

    // 3) 轻量拉远端版本
    let stamp = match datasource::remote_stamp() {
        Ok(v) => v,
        Err(e) => {
            log::warn!("两源版本检查失败，继续用本地数据：{:#}", e);
            set_check(app, &shared, serde_json::json!({
                "phase": "failed", "checked_at": now_stamp(), "remote_resg": "", "remote_hexdata": "",
                "stale": false, "message": format!("检查失败：{}，用本地缓存", e),
            }));
            return;
        }
    };
    let remote_resg = stamp.patch.clone();
    let remote_hexdata = stamp.hex_build.clone();

    let (local_resg, local_hexdata, local_stamp, local_generated) = local.unwrap_or_default();
    // Hexdata 页面偶尔拿不到 build id（改版/超时），空值不能算「有新版本」，
    // 否则每次启动都会误判 stale 并重复跑一次一分钟的全量重建。
    let hex_changed = !remote_hexdata.is_empty() && local_hexdata != remote_hexdata;
    // ResG 内容指纹：patch 号在整个版本周期里不变，但 ResG 会整站重传（实测
    // 12-04 18:53 全站文件一起换新，patch 仍是 16.23）。只看 patch 号，同版本内
    // 的数据更新永远检测不到 —— 本地 173 个英雄详情缓存因此停在 12-01。
    // 远端指纹拿不到（HEAD 失败）时是空串，与本地空串相等，不会误判。
    let stamp_changed = !stamp.resg_stamp.is_empty() && local_stamp != stamp.resg_stamp;
    let stale = local_resg != remote_resg || hex_changed || stamp_changed;
    set_check(app, &shared, serde_json::json!({
        "phase": if stale { "updating" } else { "up-to-date" },
        "checked_at": now_stamp(),
        "remote_resg": remote_resg, "remote_hexdata": remote_hexdata,
        "remote_resg_stamp": stamp.resg_stamp, "local_resg_stamp": local_stamp,
        "stale": stale,
        "message": if stale { "发现新数据，正在更新…" } else { "两个源都是最新" },
    }));

    if !stale {
        shared.log(format!(
            "两源检查：已是最新（ResG {} / 指纹 {} / Hexdata {}）",
            remote_resg,
            if stamp.resg_stamp.is_empty() { "无" } else { &stamp.resg_stamp },
            remote_hexdata
        ));
        return;
    }

    // 全量重建要串行拉 173 个英雄详情（现在带随机间隔，约 50 秒），是唯一像爬虫
    // 的一段流量。同 patch 内只是统计刷新时，限制成最多 6 小时一次；换 patch
    // （local_resg != remote_resg）不受限，新版本数据必须马上跟上。
    const MIN_REBUILD_INTERVAL_SECS: i64 = 6 * 3600;
    if local_resg == remote_resg {
        if let Some(built) = datasource::parse_iso_utc(local_generated.trim()) {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let age = now - built;
            if age >= 0 && age < MIN_REBUILD_INTERVAL_SECS {
                shared.log(format!(
                    "两源检查：远端有更新（指纹 {} → {}），但本地目录 {} 分钟前刚构建过，\
                     本次跳过重建（6 小时内不重复全量抓取）",
                    if local_stamp.is_empty() { "无" } else { &local_stamp },
                    if stamp.resg_stamp.is_empty() { "无" } else { &stamp.resg_stamp },
                    age / 60
                ));
                set_check(app, &shared, serde_json::json!({
                    "phase": "up-to-date", "checked_at": now_stamp(),
                    "remote_resg": remote_resg, "remote_hexdata": remote_hexdata,
                    "remote_resg_stamp": stamp.resg_stamp, "local_resg_stamp": local_stamp,
                    "stale": true,
                    "message": format!("远端有更新，{} 分钟前刚构建过，本次跳过", age / 60),
                }));
                return;
            }
        }
    }

    shared.log(format!(
        "两源检查：本地 {} / {} / {} → 远端 {} / {} / {}，开始重建…",
        local_resg,
        if local_stamp.is_empty() { "无指纹" } else { &local_stamp },
        local_hexdata,
        remote_resg,
        if stamp.resg_stamp.is_empty() { "无指纹" } else { &stamp.resg_stamp },
        remote_hexdata
    ));
    let st = shared.clone();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let progress = datasource::Progress {
            log: move |s: String| st.log(s),
        };
        progress.build_with(&dir, &stamp)
    }));
    match result {
        Ok(Ok(c)) => {
            shared.log(format!("目录已更新：{} 符文 / {} 英雄", c.augments.len(), c.champions.len()));
            shared.install_catalog(c);
            set_check(app, &shared, serde_json::json!({
                "phase": "updated", "checked_at": now_stamp(),
                "remote_resg": remote_resg, "remote_hexdata": remote_hexdata,
                "remote_resg_stamp": stamp.resg_stamp, "local_resg_stamp": stamp.resg_stamp,
                "stale": false, "message": "已更新到最新",
            }));
        }
        Ok(Err(e)) => {
            shared.log(format!("目录更新失败，继续用本地数据: {:#}", e));
            set_check(app, &shared, serde_json::json!({
                "phase": "failed", "checked_at": now_stamp(),
                "remote_resg": remote_resg, "remote_hexdata": remote_hexdata,
                "stale": true, "message": format!("更新失败：{}", e),
            }));
        }
        Err(_) => {
            shared.log("目录更新过程中发生 panic，继续用本地数据".into());
            set_check(app, &shared, serde_json::json!({
                "phase": "failed", "checked_at": now_stamp(),
                "remote_resg": remote_resg, "remote_hexdata": remote_hexdata,
                "stale": true, "message": "更新失败（内部错误）",
            }));
        }
    }
}

/// 给状态面板用的短时间戳（本地时间 hh:mm:ss）
fn now_stamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        % 86400;
    // UTC+8，仅展示用
    let local = (secs + 8 * 3600) % 86400;
    format!("{:02}:{:02}:{:02}", local / 3600, (local % 3600) / 60, local % 60)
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
                st.install_catalog(c);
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

// ---- 选人助手（ChampSelect 浮层） ----

#[tauri::command]
fn get_picker_state() -> picker::PickerState {
    picker::snapshot()
}

/// 不进选人也能看浮层效果（塞样例数据 6 秒）
#[tauri::command]
fn picker_preview(app: tauri::AppHandle) {
    picker::preview(&app);
}

/// 以管理员重启（读客户端进程命令行需要同等权限）
#[tauri::command]
fn relaunch_as_admin(app: tauri::AppHandle) -> Result<(), String> {
    picker::relaunch_as_admin()?;
    app.exit(0);
    Ok(())
}

// ---- 自动更新 ----

/// 查有没有新版。网络在阻塞线程里跑，返回最新的状态快照。
#[tauri::command]
async fn update_check(state: tauri::State<'_, Shared>) -> Result<serde_json::Value, String> {
    let url = {
        let s = state.settings.lock().unwrap();
        if s.update_url.trim().is_empty() {
            update::MANIFEST_URL_DEFAULT.to_string()
        } else {
            s.update_url.clone()
        }
    };
    let out = tauri::async_runtime::spawn_blocking(move || update::check(&url, update::EMBEDDED_PUBKEY, false))
        .await
        .map_err(|e| e.to_string())?;
    let snap = serde_json::to_value(update::snapshot()).unwrap_or(serde_json::Value::Null);
    match out {
        Ok(_) => Ok(snap),
        Err(e) => Err(format!("{:#}", e)),
    }
}

/// 手动检查 / 应用数据热更新（纯 JSON，不需要重启，下次启动生效）
#[tauri::command]
async fn data_update_check() -> Result<serde_json::Value, String> {
    let url = std::env::var("HEXLITE_DATA_MANIFEST")
        .unwrap_or_else(|_| dataupdate::DATA_MANIFEST_URL_DEFAULT.to_string());
    let dir = config::data_dir();
    let local = dataupdate::local_version(&dir);
    let work_dir = dir.clone();
    let out = tauri::async_runtime::spawn_blocking(move || dataupdate::check_and_apply(&work_dir, &url))
        .await
        .map_err(|e| e.to_string())?;
    match out {
        Ok(updated) => Ok(serde_json::json!({
            "ok": true,
            "updated": updated,
            "local_version": dataupdate::local_version(&dir),
            "old_version": local,
            "message": if updated { "数据已更新，下次启动生效" } else { "数据已是最新" },
        })),
        Err(e) => Err(format!("{:#}", e)),
    }
}

/// 下载 → 验签 → 解包 → 换文件重启。返回值只是给界面一句提示，进程随后就退出了。
#[tauri::command]
async fn update_install(app: tauri::AppHandle) -> Result<String, String> {
    let manifest = update::pending_manifest().ok_or_else(|| "还没有待安装的新版本，先点「查一下」".to_string())?;
    let version = manifest.version.trim().to_string();

    let app2 = app.clone();
    let staged = tauri::async_runtime::spawn_blocking(move || {
        let mut last = std::time::Instant::now();
        update::stage(&manifest, update::EMBEDDED_PUBKEY, |got, total| {
            update::set_progress(got, total);
            // 界面每秒轮询一次，事件只在跨过阈值时发，免得刷爆 IPC
            if last.elapsed().as_millis() >= 150 || (total > 0 && got >= total) {
                last = std::time::Instant::now();
                let _ = app2.emit("update-progress", serde_json::json!({"got": got, "total": total}));
            }
        })
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("{:#}", e))?;

    update::launch_apply(&staged.dir, &version).map_err(|e| format!("{:#}", e))?;
    // 脚本在等这个进程退出，给界面 400ms 把「正在重启」画出来
    std::thread::sleep(std::time::Duration::from_millis(400));
    app.exit(0);
    Ok(format!("正在安装 v{}，装完会自己重启", version))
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



