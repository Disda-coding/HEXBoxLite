//! 选人助手：把 LCU 的选人会话翻译成「带胜率的英雄列表」，贴在客户端旁边。
//!
//! 设计取舍：
//! - 只做只读展示，不替用户点选、不注入客户端 UI（政策安全）。
//! - 数据全部来自本地 `catalog.json`（ResG 大乱斗梯度榜口径），不额外联网。
//! - 拿不到 LCU 时不是"静默失败"：把原因（多为需要管理员权限）原样告诉前端。

use crate::catalog::Catalog;
use crate::lcu::{self, Lcu};
use serde::Serialize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::Manager;

/// 预览期间暂停自动轮询，否则「不在选人阶段」会立刻把窗口藏起来
static PREVIEW_UNTIL: AtomicU64 = AtomicU64::new(0);

/// 浮层宽度 / 初始高度（CSS px）。高度由 picker.js 量测内容后经 picker_fit 命令收紧，
/// 这里只给一个足够大的初值：原来写死 470，5 我方 + 9 替补实测约 600，首帧必被裁。
const PICKER_W_CSS: f64 = 320.0;
const PICKER_H_INIT: f64 = 640.0;

/// 一行展示数据（我方 / 敌方 / 替补席共用）
#[derive(Debug, Clone, Serialize, Default)]
pub struct Row {
    pub champion_id: u64,
    pub name: String,
    pub title: String,
    pub alias: String,
    /// 全服胜率（0~1）
    pub wr: f64,
    pub tier: String,
    pub games: u64,
    /// ally / enemy / bench
    pub side: String,
    /// 队内序号（1~5）
    pub slot: i32,
    pub is_local: bool,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct PickerState {
    pub connected: bool,
    pub phase: String,
    pub mode: String,
    pub error: Option<String>,
    pub admin: bool,
    pub source: String,
    pub rows: Vec<Row>,
    pub updated_at: u64,
    /// 本英雄在替补席里是否还有更高胜率可换
    pub bench_best: Option<u64>,
}

fn state() -> &'static Mutex<PickerState> {
    static S: OnceLock<Mutex<PickerState>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(PickerState::default()))
}

fn conn() -> &'static Mutex<Option<Lcu>> {
    static C: OnceLock<Mutex<Option<Lcu>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

pub fn snapshot() -> PickerState {
    state().lock().map(|s| s.clone()).unwrap_or_default()
}

/// 模式中文名（只覆盖大乱斗相关，其余原样）
fn mode_label(mode: &str) -> String {
    match mode {
        "KIWI" => "大乱斗".into(),
        "ARAM" => "极地大乱斗".into(),
        "CHERRY" => "斗魂竞技场".into(),
        "CLASSIC" => "召唤师峡谷".into(),
        other => other.to_string(),
    }
}

/// 按英雄名构造一行：画面识别只给名字、没有 id
fn row_by_name(cat: &Catalog, name: &str, side: &str, slot: i32) -> Option<Row> {
    let c = cat.champions.iter().find(|c| c.name == name)?;
    let games = crate::hexbox::roster_for(&c.name).map(|r| r.games).unwrap_or(0);
    Some(Row {
        champion_id: c.id,
        name: c.name.clone(),
        title: c.title.clone(),
        alias: c.alias.clone(),
        wr: c.wr,
        tier: c.tier.clone().unwrap_or_default(),
        games,
        side: side.to_string(),
        slot,
        is_local: false,
    })
}

/// 构建一行；目录里查不到就不显示（避免出现空壳行）
fn row_for(cat: &Catalog, id: u64, side: &str, slot: i32, is_local: bool) -> Option<Row> {
    let idx = *cat.champ_by_id.get(&id)?;
    let c = &cat.champions[idx];
    // 场次取竞品名册口径（ResG 目录里没有总场次），拿不到就 0
    let games = crate::hexbox::roster_for(&c.name).map(|r| r.games).unwrap_or(0);
    Some(Row {
        champion_id: id,
        name: c.name.clone(),
        title: c.title.clone(),
        alias: c.alias.clone(),
        wr: c.wr,
        tier: c.tier.clone().unwrap_or_default(),
        games,
        side: side.to_string(),
        slot,
        is_local,
    })
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// 状态变化才写日志（700ms 一轮，不去重会把日志刷爆）
fn log_change(key: &str, msg: &str, warn: bool) {
    static LAST: OnceLock<Mutex<String>> = OnceLock::new();
    let m = LAST.get_or_init(|| Mutex::new(String::new()));
    let Ok(mut g) = m.lock() else { return };
    if *g == key {
        return;
    }
    *g = key.to_string();
    if warn {
        log::warn!("选人助手：{}", msg);
    } else {
        log::info!("选人助手：{}", msg);
    }
}

/// 尝试获取连接；失败时把原因留在 state.error，不再反复重试风暴
fn ensure_conn() -> Result<Lcu, String> {
    let mut guard = conn().lock().unwrap();
    if let Some(l) = guard.as_ref() {
        return Ok(l.clone());
    }
    match lcu::discover() {
        Ok((l, src)) => {
            let out = l.clone();
            if let Ok(mut s) = state().lock() {
                s.source = src;
            }
            *guard = Some(l);
            Ok(out)
        }
        Err(e) => Err(format!("{e}")),
    }
}

fn drop_conn() {
    if let Ok(mut g) = conn().lock() {
        *g = None;
    }
}

/// 一轮轮询：只在选人阶段显示浮层
pub fn tick(app: &tauri::AppHandle) {
    if now_secs() < PREVIEW_UNTIL.load(Ordering::Relaxed) {
        return;
    }
    let cat = {
        let state = app.state::<crate::Shared>();
        let g = state.catalog.lock().unwrap();
        g.clone()
    };
    let Some(cat) = cat else {
        set_error(app, "尚无英雄数据，请先在控制台点「更新数据」");
        return;
    };

    let lcu = match ensure_conn() {
        Ok(l) => l,
        Err(e) => {
            set_error(app, &e);
            return;
        }
    };

    let (phase, mode) = match lcu.gameflow() {
        Ok(v) => v,
        Err(e) => {
            // 客户端关了/端口换了：断开，下一轮重新发现
            drop_conn();
            log_change(&format!("gf-err:{e}"), &format!("读大厅状态失败（{e}），准备重连"), true);
            set_error(app, &format!("读取大厅状态失败：{e}"));
            return;
        }
    };
    log_change(&format!("phase:{phase}/{mode}"), &format!("阶段 {phase}，模式 {mode}"), false);

    if phase != "ChampSelect" {
        hide(app);
        if let Ok(mut s) = state().lock() {
            s.connected = true;
            s.phase = phase;
            s.mode = mode_label(&mode);
            s.error = None;
            s.rows.clear();
            s.updated_at = now_secs();
        }
        return;
    }

    let cs = match lcu.champ_select() {
        Ok(Some(v)) => v,
        Ok(None) => {
            hide(app);
            return;
        }
        Err(e) => {
            set_error(app, &format!("读取选人会话失败：{e}"));
            return;
        }
    };

    let mut rows: Vec<Row> = Vec::new();
    for (i, p) in cs.my_team.iter().enumerate() {
        let id = if p.champion_id > 0 { p.champion_id } else { p.intent_id };
        if let Some(r) = row_for(&cat, id, "ally", (i + 1) as i32, p.cell == cs.local_cell) {
            rows.push(r);
        }
    }
    // 国服大乱斗里 LCU 有时只同步了 3 个队友的 championId（其余还在同步/换英雄），
    // 而客户端左侧 5 行英雄名在画面上是齐的 —— 用 pipeline 的画面识别结果补齐。
    if rows.iter().filter(|r| r.side == "ally").count() < 5 {
        let already: Vec<String> = rows.iter().filter(|r| r.side == "ally").map(|r| r.name.clone()).collect();
        let extra = {
            let st = app.state::<crate::Shared>();
            let e = st.engine.lock().unwrap();
            e.hero_rows.clone()
        };
        for (idx, name) in extra {
            if rows.iter().filter(|r| r.side == "ally").count() >= 5 {
                break;
            }
            if already.contains(&name) {
                continue;
            }
            if let Some(r) = row_by_name(&cat, &name, "ally", (idx + 1) as i32) {
                rows.push(r);
            }
        }
    }
    for (i, p) in cs.their_team.iter().enumerate() {
        let id = if p.champion_id > 0 { p.champion_id } else { p.intent_id };
        if let Some(r) = row_for(&cat, id, "enemy", (i + 1) as i32, false) {
            rows.push(r);
        }
    }
    let own: Vec<u64> = rows.iter().filter(|r| r.side == "ally").map(|r| r.champion_id).collect();
    let mut bench_rows: Vec<Row> = cs
        .bench
        .iter()
        .filter(|id| !own.contains(id))
        .filter_map(|id| row_for(&cat, *id, "bench", 0, false))
        .collect();
    bench_rows.sort_by(|a, b| b.wr.partial_cmp(&a.wr).unwrap_or(std::cmp::Ordering::Equal));
    let bench_best = bench_rows.first().map(|r| r.champion_id);
    rows.extend(bench_rows);

    if let Ok(mut s) = state().lock() {
        s.connected = true;
        s.phase = phase;
        s.mode = mode_label(&mode);
        s.error = None;
        s.rows = rows;
        s.bench_best = bench_best;
        s.updated_at = now_secs();
    }
    // 选人阶段的会话内容变化才记一条，避免每轮刷屏
    let sig = format!(
        "cs:{}|{}",
        cs.my_team.iter().map(|p| p.champion_id.to_string()).collect::<Vec<_>>().join(","),
        cs.bench.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",")
    );
    let detail = {
        let st = state().lock().map(|s| s.clone()).unwrap_or_default();
        let ally: Vec<String> = st
            .rows
            .iter()
            .filter(|r| r.side == "ally")
            .map(|r| format!("{}({:.1}% {})", r.name, r.wr * 100.0, r.tier))
            .collect();
        let bench: Vec<String> = st
            .rows
            .iter()
            .filter(|r| r.side == "bench")
            .map(|r| format!("{}({:.1}%)", r.name, r.wr * 100.0))
            .collect();
        format!("我方 [{}] 替补 [{}]", ally.join(", "), bench.join(", "))
    };
    log_change(&sig, &format!("浮层显示 · {}", detail), false);
    show_and_place(app);
}

fn set_error(app: &tauri::AppHandle, msg: &str) {
    let admin = lcu::is_admin();
    log_change(&format!("err:{admin}:{msg}"), msg, true);
    if let Ok(mut s) = state().lock() {
        s.connected = false;
        s.error = Some(msg.to_string());
        s.admin = admin;
        s.updated_at = now_secs();
    }
    hide(app);
}

fn hide(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("picker") {
        if w.is_visible().unwrap_or(false) {
            let _ = w.hide();
        }
    }
}

/// 贴客户端窗口右侧（右边放不下就退回左侧），竖直居上。
/// 尺寸交给 picker_fit 命令按内容量测后收紧 —— 700ms 一轮的轮询如果
/// 在这里再 set_size，会把页面算好的高度覆盖回去，又变回裁切。
fn show_and_place(app: &tauri::AppHandle) {
    let Some(w) = app.get_webview_window("picker") else {
        return;
    };
    let dpr = w.scale_factor().unwrap_or(1.0).clamp(0.5, 4.0);
    let ww = (PICKER_W_CSS * dpr).round() as i32;
    let (mut x, mut y) = (40, 120);
    if let Some((cx, cy, cw, _ch)) = crate::capture::client_rect() {
        let (sw, _sh) = crate::capture::screen_size();
        // 默认贴右边；右边出屏再退回左边，两边都放不下就压到屏幕右缘内侧。
        // 用物理宽度算，别再拿 CSS 的 320 去比（高 DPI 下会挤到屏外）。
        x = cx + cw + 10;
        if x + ww > sw {
            x = cx - ww - 10;
            if x < 0 {
                x = (sw - ww - 8).max(0);
            }
        }
        y = cy + 64;
    }
    let _ = w.set_position(tauri::PhysicalPosition::new(x, y));
    if !w.is_visible().unwrap_or(false) {
        let _ = w.show();
    }
}

/// 选人浮层按内容实测高度自适配：页面布局完成后把需要的高度报过来，
/// 这里换算成物理像素 set_size。内容超过屏幕可用高度时返回 compact=true，
/// 让前端切紧凑排版再量一次（压缩行距而不是裁掉行）。
/// 与 gear_fit 同一套路，只依赖 invoke，不依赖 window.__TAURI__.webviewWindow / dpi。
pub fn fit_height(app: &tauri::AppHandle, need: f64, compact: bool) -> serde_json::Value {
    let Some(w) = app.get_webview_window("picker") else {
        return serde_json::json!({ "compact": false, "h": need, "max": need });
    };
    let dpr = w.scale_factor().unwrap_or(1.0).clamp(0.5, 4.0);
    let (_, sh) = crate::capture::screen_size();
    let y = w.outer_position().map(|p| p.y as f64).unwrap_or(0.0);
    // outer_position / screen_size 都是物理像素，换回 CSS px，底部留 12px 余量
    let max_h = ((sh as f64 - y) / dpr - 12.0).max(200.0);
    let need_compact = need > max_h && !compact;
    let h = need.min(max_h).max(200.0);
    let _ = w.set_size(tauri::PhysicalSize::new(
        (PICKER_W_CSS * dpr).round() as u32,
        (h * dpr).round() as u32,
    ));
    serde_json::json!({ "compact": need_compact, "h": h, "max": max_h })
}

/// 浮层窗口：透明、置顶、不拦鼠标（只用来"看"，不影响点选）
pub fn create_picker(app: &tauri::AppHandle) -> tauri::Result<()> {
    use tauri::{WebviewUrl, WebviewWindowBuilder};
    let win = WebviewWindowBuilder::new(app, "picker", WebviewUrl::App("picker.html".into()))
        .title("HexLite Picker")
        .inner_size(PICKER_W_CSS, PICKER_H_INIT)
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

/// 不用进选人也能看效果：塞一组样例数据并显示 6 秒
pub fn preview(app: &tauri::AppHandle) {
    let cat = {
        let st = app.state::<crate::Shared>();
        let g = st.catalog.lock().unwrap();
        g.clone()
    };
    let Some(cat) = cat else {
        return;
    };
    let mock_ally = [103u64, 81, 157, 35, 161];
    let mock_bench = [222u64, 29, 64];
    let mock_enemy = [22u64, 99, 17, 145, 202];
    let mut rows = Vec::new();
    for (i, id) in mock_ally.iter().enumerate() {
        if let Some(r) = row_for(&cat, *id, "ally", (i + 1) as i32, i == 0) {
            rows.push(r);
        }
    }
    for id in mock_enemy {
        if let Some(r) = row_for(&cat, id, "enemy", 0, false) {
            rows.push(r);
        }
    }
    let mut bench: Vec<Row> = mock_bench
        .iter()
        .filter_map(|id| row_for(&cat, *id, "bench", 0, false))
        .collect();
    bench.sort_by(|a, b| b.wr.partial_cmp(&a.wr).unwrap_or(std::cmp::Ordering::Equal));
    let best = bench.first().map(|r| r.champion_id);
    rows.extend(bench);

    if let Ok(mut s) = state().lock() {
        s.connected = true;
        s.phase = "ChampSelect".into();
        s.mode = "海克斯大乱斗（预览）".into();
        s.error = None;
        s.rows = rows;
        s.bench_best = best;
        s.updated_at = now_secs();
    }
    show_and_place(app);
    // 给用户 12 秒看效果，这期间不让自动轮询把窗口收掉
    PREVIEW_UNTIL.store(now_secs() + 12, Ordering::Relaxed);

    let app2 = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(12));
        let app3 = app2.clone();
        let _ = app2.run_on_main_thread(move || {
            if let Ok(mut s) = state().lock() {
                s.phase = String::new();
                s.mode = String::new();
                s.rows.clear();
            }
            hide(&app3);
        });
    });
}

/// 以管理员身份重启自己（读客户端进程命令行需要同等权限）
pub fn relaunch_as_admin() -> Result<(), String> {
    relaunch_as_admin_with_args("")
}

/// 以管理员身份重启自己，并带上启动参数。
/// 启动自检传 `--elevated` 标记，让提权后的实例跳过自检，避免反复弹 UAC。
pub fn relaunch_as_admin_with_args(params: &str) -> Result<(), String> {
    #[cfg(windows)]
    unsafe {
        #[link(name = "shell32")]
        extern "system" {
            fn ShellExecuteW(
                hwnd: isize,
                op: *const u16,
                file: *const u16,
                params: *const u16,
                dir: *const u16,
                show: i32,
            ) -> isize;
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
        let op = wide("runas");
        let file = wide(&exe.to_string_lossy());
        let param_buf = wide(params);
        let ret = ShellExecuteW(
            0,
            op.as_ptr(),
            file.as_ptr(),
            param_buf.as_ptr(),
            std::ptr::null(),
            1, // SW_SHOWNORMAL
        );
        // ShellExecuteW 返回值 >32 视为成功
        if ret as isize > 32 {
            Ok(())
        } else {
            Err("提权被取消或失败".into())
        }
    }
    #[cfg(not(windows))]
    {
        let _ = params;
        Err("仅支持 Windows".into())
    }
}
