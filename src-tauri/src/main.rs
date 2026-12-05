// 发布版按 GUI 子系统编译：双击不再弹黑框；命令行参数仍可写管道/重定向
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // 只读诊断：确认能不能拿到 LCU 连接（选人浮层的前提）
    // 同时写一份到 %LOCALAPPDATA%\HexLite\picker_status.txt —— 以管理员重启后没有控制台，
    // 只能靠文件把结果捞出来。
    if args.iter().any(|a| a == "--picker-status") {
        let mut out = String::new();
        out.push_str(&format!("HexLite 管理员权限: {}\n", hexlite_lib::lcu::is_admin()));
        match hexlite_lib::lcu::discover() {
            Ok((l, src)) => {
                out.push_str(&format!("LCU 连接成功：来源 {src}，端口 {}\n", l.port));
                match l.gameflow() {
                    Ok((phase, mode)) => out.push_str(&format!("  大厅阶段 {phase}，模式 {mode}\n")),
                    Err(e) => out.push_str(&format!("  读大厅阶段失败: {e}\n")),
                }
                match l.champ_select() {
                    Ok(Some(cs)) => {
                        out.push_str(&format!(
                            "  选人中：我方 {} 人，替补 {} 个，对手 {} 人\n",
                            cs.my_team.len(),
                            cs.bench.len(),
                            cs.their_team.len()
                        ));
                        for p in &cs.my_team {
                            out.push_str(&format!(
                                "    cell {} 英雄 {} 预选 {} 位置 {} 名字 {}\n",
                                p.cell, p.champion_id, p.intent_id, p.position, p.name
                            ));
                        }
                        for id in &cs.bench {
                            out.push_str(&format!("    替补 {id}\n"));
                        }
                    }
                    Ok(None) => out.push_str("  当前不在选人阶段\n"),
                    Err(e) => out.push_str(&format!("  读选人会话失败: {e}\n")),
                }
            }
            Err(e) => out.push_str(&format!("LCU 连接失败：{e}\n")),
        }
        print!("{out}");
        let p = hexlite_lib::config::data_dir().join("picker_status.txt");
        let _ = std::fs::write(&p, &out);
        return;
    }
    if args.iter().any(|a| a == "--aliases") {
        println!("别名表已加载: {}", hexlite_lib::aliases::loaded());
        for p in hexlite_lib::aliases::candidates() {
            println!("  候选 {} 存在={}", p.display(), p.exists());
        }
        for probe in ["喂鸣喂鸣", "喂呜喂鸣", "recursi0n", "infinite-recursion", "珠光护手"] {
            println!("  {:<22} => {:?}", probe, hexlite_lib::aliases::lookup_canonical(probe));
        }
        return;
    }
    if args.iter().any(|a| a == "--live") {
        match hexlite_lib::lcu::live_champion() {
            Some(name) => {
                let dir = hexlite_lib::config::data_dir();
                let cat = hexlite_lib::catalog::Catalog::load(&dir).ok();
                let id = cat.as_ref().and_then(|c| c.hero_by_alias(&name));
                println!("实时接口英雄名: {}", name);
                match id {
                    Some(id) => println!(
                        "  => #{} {}（{}）",
                        id,
                        cat.as_ref().map(|c| c.champion_name(id)).unwrap_or_default(),
                        cat.as_ref().and_then(|c| c.champ_by_id.get(&id).map(|&i| c.champions[i].tier.clone().unwrap_or_default())).unwrap_or_default()
                    ),
                    None => println!("  => 目录里没匹配到，检查 alias 表"),
                }
            }
            None => println!("实时接口没数据（现在不在对局里，或者游戏没跑）"),
        }
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--items") {
        let hero: u64 = args.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(22);
        let dir = hexlite_lib::config::data_dir();
        let cat = hexlite_lib::catalog::Catalog::load(&dir).expect("读取目录失败");
        let (resg, hex) = cat.top_items(hero, 6);
        println!("英雄 #{} {}", hero, cat.champion_name(hero));
        println!("ResG:");
        for (n, s) in &resg {
            println!("  {:<12} 胜率 {:.1}%  影响 {:+.1}pt  出场 {:.1}%  {} 局", n, s.wr * 100.0, s.delta.unwrap_or(0.0) * 100.0, s.pr * 100.0, s.games);
        }
        let alias = cat.champ_by_id.get(&hero).map(|&j| cat.champions[j].alias.clone()).unwrap_or_default();
        let patch = cat.meta.patch.clone();
        match hexlite_lib::datasource::fetch_hero_items(hero, &alias, &patch) {
            Ok(v) => {
                println!("Hexdata: {} 件", v.len());
                let mut v2 = v.clone();
                v2.sort_by(|a, b| b.score.unwrap_or(0.0).partial_cmp(&a.score.unwrap_or(0.0)).unwrap_or(std::cmp::Ordering::Equal));
                for s in v2.iter().take(5) {
                    println!("  {:<12} 胜率 {:.1}%  Hex {:.1}  {} 局", cat.item_name(s.id), s.wr * 100.0, s.score.unwrap_or(0.0), s.games);
                }
                println!("(目录里已有 Hexdata: {})", hex.len());
            }
            Err(e) => println!("Hexdata 抓取失败: {:#}", e),
        }
        return;
    }    if args.iter().any(|a| a == "--lcu") {
        match hexlite_lib::lcu::Lcu::from_lockfile() {
            Ok(l) => {
                match l.session() {
                    Ok(s) => println!("phase = {}", s.phase),
                    Err(e) => println!("session 读取失败: {:#}", e),
                }
                match l.get("/lol-champ-select/v1/session") {
                    Ok(v) => println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default()),
                    Err(e) => println!("champ-select 读取失败: {:#}", e),
                }
            }
            Err(e) => println!("LCU 不可用: {:#}", e),
        }
        return;
    }    if args.iter().any(|a| a == "--detect-ocr") {
        if let Err(e) = hexlite_lib::detector_probe::run_ocr(&args) {
            eprintln!("探测失败: {:#}", e);
            std::process::exit(1);
        }
        return;
    }
    if args.iter().any(|a| a == "--heroes-image") {
        if let Err(e) = hexlite_lib::hero_pick::run(&args) {
            eprintln!("探测失败: {:#}", e);
            std::process::exit(1);
        }
        return;
    }
    if args.iter().any(|a| a == "--detect") {
        if let Err(e) = hexlite_lib::detector_probe::run(&args) {
            eprintln!("探测失败: {:#}", e);
            std::process::exit(1);
        }
        return;
    }
    if args.iter().any(|a| a == "--capture-selftest") {
        // 抓屏自检：GDI vs WGC 同区域对比，验证 WGC 能出帧且坐标对齐
        if let Err(e) = hexlite_lib::capture_probe::run() {
            eprintln!("抓屏自检失败: {:#}", e);
            std::process::exit(1);
        }
        return;
    }
    if args.iter().any(|a| a == "--selftest") {
        if let Err(e) = hexlite_lib::selftest::run() {
            eprintln!("自检失败: {:#}", e);
            std::process::exit(1);
        }
        return;
    }
    if args.iter().any(|a| a == "--game") {
        // 诊断：游戏窗口在不在、在不在前台
        hexlite_lib::capture::ensure_dpi_aware();
        println!(
            "window={} active={}",
            hexlite_lib::capture::game_window().is_some(),
            hexlite_lib::capture::game_active()
        );
        return;
    }
    if args.iter().any(|a| a == "--sources") {
        // 诊断：只查两源指纹 + 本地目录 meta，不下载任何数据、不动缓存。
        // 用来回答「本地数据到底是不是最新的」，以及「判定依据是什么」。
        let dir = hexlite_lib::config::data_dir();
        println!("数据目录: {}", dir.display());
        match hexlite_lib::datasource::remote_stamp() {
            Ok(s) => {
                println!("远端 ResG patch   : {}", s.patch);
                println!("远端 ResG 指纹    : {}", if s.resg_stamp.is_empty() { "（拿不到）" } else { &s.resg_stamp });
                println!("远端 Hexdata build: {}", if s.hex_build.is_empty() { "（拿不到）" } else { &s.hex_build });
                match hexlite_lib::catalog::Catalog::load(&dir) {
                    Ok(c) => {
                        println!("本地 ResG patch   : {}", c.meta.resg_version);
                        println!("本地 ResG 指纹    : {}", if c.meta.resg_stamp.is_empty() { "（无）" } else { &c.meta.resg_stamp });
                        println!("本地 Hexdata build: {}", if c.meta.hexdata_build.is_empty() { "（无）" } else { &c.meta.hexdata_build });
                        println!("本地目录生成于    : {}", c.meta.generated_at);
                        let stale = c.meta.resg_version != s.patch
                            || (!s.hex_build.is_empty() && c.meta.hexdata_build != s.hex_build)
                            || (!s.resg_stamp.is_empty() && c.meta.resg_stamp != s.resg_stamp);
                        println!("结论              : {}", if stale { "本地已过期，下次启动会重建" } else { "本地是最新的" });
                    }
                    Err(e) => println!("本地目录读取失败: {:#}", e),
                }
            }
            Err(e) => println!("两源指纹查询失败: {:#}", e),
        }
        return;
    }
    if args.iter().any(|a| a == "--fetch") {
        // 仅抓取数据并构建目录（不启动 GUI），用于命令行验证数据源
        let dir = hexlite_lib::config::data_dir();
        println!("数据目录: {}", dir.display());
        let progress = hexlite_lib::datasource::Progress { log: |s: String| println!("[log] {}", s) };
        match progress.build(&dir) {
            Ok(c) => {
                println!(
                    "目录构建成功: {} 符文 / {} 英雄 / {} 英雄有专属数据, patch={}, resg={}, hexdata_build={}",
                    c.augments.len(),
                    c.champions.len(),
                    c.hero_augments.len(),
                    c.meta.patch,
                    c.meta.resg_version,
                    c.meta.hexdata_build
                );
                for a in c.augments.iter().take(8) {
                    println!(
                        "  [{}] {:<14} wr={:.3} pr={:.3} games={} hex={:?}",
                        a.quality, a.name, a.wr, a.pr, a.games, a.hex_score
                    );
                }
                let with_hex = c.augments.iter().filter(|a| a.hex_score.is_some()).count();
                println!("含 Hexdata 评分的符文: {}/{}", with_hex, c.augments.len());
                if let Some((hid, stats)) = c.hero_augments.iter().max_by_key(|(_, v)| v.len()) {
                    println!("英雄 #{} ({}) 有 {} 条符文统计，样例:", hid, c.champion_name(*hid), stats.len());
                    for s in stats.iter().take(3) {
                        println!("    aug={} games={} wr={:.4} delta={:?}", s.augment_id, s.games, s.wr, s.delta);
                    }
                }
            }
            Err(e) => {
                eprintln!("目录构建失败: {:#}", e);
                std::process::exit(1);
            }
        }
        return;
    }
    if args.iter().any(|a| a == "--verify") {
        // 离线验证：加载目录 → 用给定英雄 + 三个符文名跑完整匹配与打分
        let dir = hexlite_lib::config::data_dir();
        let cat = match hexlite_lib::catalog::Catalog::load(&dir) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("加载目录失败: {:#}", e);
                std::process::exit(1);
            }
        };
        println!("目录: {} 符文 / {} 英雄 / patch {} / hexdata {}", cat.augments.len(), cat.champions.len(), cat.meta.patch, cat.meta.hexdata_build);
        // 用法: --verify [英雄名或ID] [符文1] [符文2] [符文3]
        let hero_arg = args.iter().skip_while(|a| *a != "--verify").nth(1).cloned().unwrap_or_else(|| "22".into());
        let hero_id = hero_arg.parse::<u64>().ok().or_else(|| cat.search_hero(&hero_arg));
        println!("英雄: {} → {:?}", hero_arg, hero_id.map(|id| (id, cat.champion_name(id))));
        let names: Vec<String> = args.iter().skip_while(|a| *a != "--verify").skip(2).cloned().collect();
        let names: Vec<String> = if names.is_empty() {
            vec!["珠光护手".into(), "无限循环往复".into(), "尤里卡".into()]
        } else {
            names
        };
        let mut slots = vec![];
        for n in &names {
            let m = hexlite_lib::matcher::match_augment(n, 1.0, &cat, 78.0);
            match &m {
                Some(m) => println!("  匹配「{}」→「{}」 score={:.1}", n, cat.augments[m.augment_index].name, m.score),
                None => println!("  匹配「{}」→ 未命中", n),
            }
            slots.push(m.map(|m| m.augment_index));
        }
        let opts = hexlite_lib::recommender::Options { hero_id, stage: 1, round: 1 };
        let rec = hexlite_lib::recommender::recommend(&cat, slots, &opts);
        println!("\n推荐结果（第 1 轮）:\n{}", serde_json::to_string_pretty(&rec).unwrap_or_default());
        return;
    }
    if args.iter().any(|a| a == "--capture") {
        // 实机校准：不启动 GUI，直接按当前游戏窗口截取三个符文区域并 OCR
        hexlite_lib::capture::ensure_dpi_aware();
        let s = hexlite_lib::config::Settings::load().unwrap_or_default();
        println!("设置: 游戏分辨率 {}x{} 轮询 {}ms 匹配阈值 {:.0}", s.game_width, s.game_height, s.poll_interval_ms, s.match_cutoff);
        let (ox, oy, scale) = match hexlite_lib::capture::game_client_rect() {
            Some((x, y, w, h)) => {
                println!("游戏窗口客户区: 原点 ({}, {}) 尺寸 {}x{} (缩放 {:.3})", x, y, w, h, h as f64 / 1080.0);
                (x, y, h as f64 / 1080.0)
            }
            None => {
                let s2 = s.game_height as f64 / 1080.0;
                println!("未找到游戏窗口，改用显示器原点 + 设置分辨率缩放 {:.3}", s2);
                (0, 0, s2)
            }
        };
        let dir = hexlite_lib::config::app_dir().map(|d| d.join("debug")).unwrap_or_else(|_| std::path::PathBuf::from("debug"));
        std::fs::create_dir_all(&dir).unwrap();
        let model = hexlite_lib::config::resolve_model("PP-OCRv5_mobile_rec.onnx");
        let keys = hexlite_lib::config::resolve_model("PP-OCRv5_mobile_rec_keys.txt");
        let dll = hexlite_lib::config::resolve_ort_dll();
        let mut engine = model
            .zip(keys)
            .map(|(m, k)| hexlite_lib::ocr::OcrEngine::new(&m, &k, dll.as_deref()))
            .transpose()
            .ok()
            .flatten();
        let cat = hexlite_lib::catalog::Catalog::load(&hexlite_lib::config::data_dir()).ok();
        for (i, r) in s.augment_rects().iter().enumerate() {
            let (x, y, w, h) = (ox + r.x, oy + r.y, r.width, r.height);
            match hexlite_lib::capture::capture_rect(x, y, w, h) {
                Ok(img) => {
                    let path = dir.join(format!("capture_{}.png", i));
                    let _ = hexlite_lib::pipeline::save_rgb_png(&img, &path);
                    let mean = img.data.iter().step_by(3).map(|&v| v as u32).sum::<u32>() / img.data.len() as u32 * 3;
                    let p = hexlite_lib::preprocess::preprocess(&img, None);
                    let _ = hexlite_lib::pipeline::save_gray_png(&p.gray_preview, p.width, p.height, &dir.join(format!("capture_pre_{}.png", i)));
                    let text = engine.as_mut().map(|e| e.recognize(&p)).transpose();
                    let (t, conf) = match &text {
                        Ok(Some(r)) => (r.text.clone(), r.confidence),
                        _ => ("".into(), 0.0),
                    };
                    let m = cat.as_ref().and_then(|c| hexlite_lib::matcher::match_augment(t.trim(), conf, c, 78.0));
                    println!(
                        "  槽{} 截图({},{},{}x{}) 平均亮度~{} 灰度均值{:.1} OCR「{}」 conf={:.2} 匹配={:?} → {}",
                        i,
                        x,
                        y,
                        w,
                        h,
                        mean,
                        p.mean,
                        t.trim(),
                        conf,
                        m.as_ref().map(|m| m.score),
                        m.map(|m| cat.as_ref().unwrap().augments[m.augment_index].name.clone()).unwrap_or_else(|| "-".into())
                    );
                }
                Err(e) => println!("  槽{} 截图失败: {:#}", i, e),
            }
        }
        println!("图片目录: {}", dir.display());
        return;
    }
    if args.iter().any(|a| a == "--watch") {
        // 后台采样：持续观察三个符文区域，一旦 OCR 出较多文字就保存整屏 + 裁剪图作为真实样本
        hexlite_lib::capture::ensure_dpi_aware();
        let secs: u64 = args
            .iter()
            .skip_while(|a| *a != "--watch")
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(600);
        let s = hexlite_lib::config::Settings::load().unwrap_or_default();
        let dir = hexlite_lib::config::app_dir().map(|d| d.join("watch")).unwrap_or_else(|_| std::path::PathBuf::from("watch"));
        std::fs::create_dir_all(&dir).unwrap();
        let model = hexlite_lib::config::resolve_model("PP-OCRv5_mobile_rec.onnx").expect("未找到模型");
        let keys = hexlite_lib::config::resolve_model("PP-OCRv5_mobile_rec_keys.txt").expect("未找到字典");
        let dll = hexlite_lib::config::resolve_ort_dll();
        let mut engine = hexlite_lib::ocr::OcrEngine::new(&model, &keys, dll.as_deref()).expect("OCR 引擎加载失败");
        let cat = hexlite_lib::catalog::Catalog::load(&hexlite_lib::config::data_dir()).ok();
        println!("开始采样 {} 秒，输出目录 {}", secs, dir.display());
        let start = std::time::Instant::now();
        let mut last_sig: u64 = 0;
        let mut saved = 0;
        while start.elapsed().as_secs() < secs {
            let (ox, oy, scale) = match hexlite_lib::capture::game_client_rect() {
                Some((x, y, _w, h)) => (x, y, h as f64 / 1080.0),
                None => {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    continue;
                }
            };
            let rects = s.augment_rects();
            let mut imgs = vec![];
            for r in &rects {
                if let Ok(img) = hexlite_lib::capture::capture_rect(ox + r.x, oy + r.y, r.width, r.height) {
                    imgs.push(img);
                }
            }
            if imgs.len() == 3 {
                // 简易签名：抽样灰度
                let mut sig: u64 = 0xcbf29ce484222325;
                for img in &imgs {
                    for v in img.data.iter().step_by(37) {
                        sig ^= *v as u64;
                        sig = sig.wrapping_mul(0x100000001b3);
                    }
                }
                if sig != last_sig {
                    last_sig = sig;
                    let mut texts = vec![];
                    let mut means = vec![];
                    for img in &imgs {
                        let p = hexlite_lib::preprocess::preprocess(img, None);
                        means.push(p.mean);
                        let t = engine.recognize(&p).map(|r| r.text.trim().to_string()).unwrap_or_default();
                        texts.push(t);
                    }
                    let nonempty = texts.iter().filter(|t| t.chars().count() >= 2).count();
                    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                    if nonempty >= 2 {
                        saved += 1;
                        let sub = dir.join(format!("sample_{}", ts));
                        let _ = std::fs::create_dir_all(&sub);
                        for (i, img) in imgs.iter().enumerate() {
                            let _ = hexlite_lib::pipeline::save_rgb_png(img, &sub.join(format!("slot_{}.png", i)));
                            let p = hexlite_lib::preprocess::preprocess(img, None);
                            let _ = hexlite_lib::pipeline::save_gray_png(&p.gray_preview, p.width, p.height, &sub.join(format!("slot_{}_pre.png", i)));
                        }
                        if let Ok(full) = hexlite_lib::capture::capture_rect(ox, oy, s.game_width as i32, s.game_height as i32) {
                            let _ = hexlite_lib::pipeline::save_rgb_png(&full, &sub.join("full.png"));
                        }
                        let matched: Vec<String> = texts
                            .iter()
                            .map(|t| {
                                cat.as_ref()
                                    .and_then(|c| hexlite_lib::matcher::match_augment(t, 1.0, c, 78.0))
                                    .map(|m| format!("{} ({:.0})", c_aug_name(cat.as_ref().unwrap(), m.augment_index), m.score))
                                    .unwrap_or_else(|| "-".into())
                            })
                            .collect();
                        println!(
                            "[{}] 候选 screen_scale={:.3} 均值=[{:.0},{:.0},{:.0}] OCR={:?} 匹配={:?} → {}",
                            ts, scale, means[0], means[1], means[2], texts, matched, sub.display()
                        );
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
        println!("采样结束，共保存 {} 个样本", saved);
        return;
    }
    // 启动自检：国服 lockfile 常被清空，选人浮层必须读管理员级客户端进程命令行。
    // 普通权限启动 GUI 时自动拉起一个管理员实例后退出；子命令已在上面 return，不会被弹 UAC。
    ensure_admin_once(&args);
    hide_console();
    hexlite_lib::run().expect("HexLite 启动失败");
}

/// 启动自检：普通权限时请求 UAC 提权并退出当前实例。
/// 提权后的实例带 `--elevated` 标记，不会再次自检；用户拒绝 UAC 时写日志并继续普通权限运行。
#[cfg(windows)]
fn ensure_admin_once(args: &[String]) {
    if hexlite_lib::lcu::is_admin() || args.iter().any(|a| a == "--elevated") {
        return;
    }
    let note = |s: &str| {
        if let Ok(dir) = hexlite_lib::config::app_dir() {
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let line = format!("[{ts}] {s}\n");
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("startup_elevate.log"))
            {
                use std::io::Write;
                let _ = f.write_all(line.as_bytes());
            }
        }
    };
    note("普通权限启动，请求管理员提权");
    match hexlite_lib::picker::relaunch_as_admin_with_args("--elevated") {
        Ok(()) => {
            note("已拉起管理员实例，当前实例退出");
            std::process::exit(0);
        }
        Err(e) => note(&format!("提权失败或用户取消：{e}；继续以普通权限运行")),
    }
}

#[cfg(not(windows))]
fn ensure_admin_once(_args: &[String]) {}

/// GUI 启动时把自己那块控制台窗口藏掉（CLI 子命令仍保留输出）
#[cfg(windows)]
fn hide_console() {
    use windows::Win32::System::Console::GetConsoleWindow;
    use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
    unsafe {
        let h = GetConsoleWindow();
        if !h.is_invalid() {
            let _ = ShowWindow(h, SW_HIDE);
        }
    }
}

#[cfg(not(windows))]
fn hide_console() {}

fn c_aug_name(cat: &hexlite_lib::catalog::Catalog, i: usize) -> String {
    cat.augments.get(i).map(|a| a.name.clone()).unwrap_or_default()
}





