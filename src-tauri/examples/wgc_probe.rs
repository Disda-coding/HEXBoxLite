//! WGC 抓屏自检：抓一次主屏 + 若干次局部，落 PNG 并打印耗时。
//!
//! 用法：`cargo run --example wgc_probe [输出目录]`
//! 没有游戏在跑也能验证（走显示器帧路径）；游戏在跑时会额外测一次窗口帧。
use std::time::Instant;

use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

fn main() {
    hexlite_lib::capture::ensure_dpi_aware();
    let out_dir = std::env::args().nth(1).unwrap_or_else(|| "_probe/shots".to_string());
    std::fs::create_dir_all(&out_dir).ok();

    println!("WGC 可用: {}", hexlite_lib::wgc::available());

    let w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    println!("主屏 {}x{}", w, h);

    // 1) GDI 整屏
    let t0 = Instant::now();
    match hexlite_lib::capture::capture_rect_gdi(0, 0, w, h) {
        Ok(img) => println!(
            "GDI 整屏: {:.1}ms 纯黑={} 首像素={:?}",
            t0.elapsed().as_secs_f64() * 1000.0,
            hexlite_lib::capture::looks_blank(&img),
            &img.data[..3]
        ),
        Err(e) => println!("GDI 整屏失败: {e}"),
    }

    // 2) WGC 整屏（冷启动含建会话）
    let t0 = Instant::now();
    match hexlite_lib::wgc::capture_rect(0, 0, w, h) {
        Ok(img) => {
            println!("WGC 整屏(冷): {:.1}ms 纯黑={}", t0.elapsed().as_secs_f64() * 1000.0, hexlite_lib::capture::looks_blank(&img));
            save(&out_dir, "wgc-full.png", &img);
        }
        Err(e) => println!("WGC 整屏失败: {e}"),
    }

    // 3) 连续局部抓帧（热路径）
    let rw = (w / 4).max(64);
    let rh = (h / 4).max(64);
    let rx = (w - rw) / 2;
    let ry = (h - rh) / 2;
    for i in 0..5 {
        let t0 = Instant::now();
        match hexlite_lib::wgc::capture_rect(rx, ry, rw, rh) {
            Ok(img) => println!(
                "WGC 局部#{}: {:.1}ms {}x{} 纯黑={}",
                i + 1,
                t0.elapsed().as_secs_f64() * 1000.0,
                img.width,
                img.height,
                hexlite_lib::capture::looks_blank(&img)
            ),
            Err(e) => println!("WGC 局部#{} 失败: {e}", i + 1),
        }
    }

    // 4) 游戏窗口（有就跑）
    if let Some((x, y, cw, ch)) = hexlite_lib::capture::game_client_rect() {
        println!("游戏客户区: {}x{} @({},{})", cw, ch, x, y);
        let cw2 = cw.min(960);
        let ch2 = ch.min(540);
        let t0 = Instant::now();
        match hexlite_lib::wgc::capture_rect(x, y, cw2, ch2) {
            Ok(img) => {
                println!("WGC 游戏窗: {:.1}ms 纯黑={}", t0.elapsed().as_secs_f64() * 1000.0, hexlite_lib::capture::looks_blank(&img));
                save(&out_dir, "wgc-game.png", &img);
            }
            Err(e) => println!("WGC 游戏窗失败: {e}"),
        }
    } else {
        println!("没有游戏窗口，跳过窗口帧");
    }

    let (ok, frames, err, ms) = hexlite_lib::wgc::status();
    println!("会话状态: available={} frames={} last={:.1}ms err={:?}", ok, frames, ms, err);

    // 5) 走 `capture::capture_rect` 的统一入口，验证三种模式都通
    let rw2 = 320;
    let rh2 = 180;
    for mode in ["auto", "gdi", "wgc"] {
        hexlite_lib::capture::set_backend(hexlite_lib::capture::Backend::parse(mode));
        let t0 = Instant::now();
        match hexlite_lib::capture::capture_rect(rx, ry, rw2, rh2) {
            Ok(img) => println!(
                "模式 {:5}: {:.1}ms {}x{} 纯黑={}",
                mode,
                t0.elapsed().as_secs_f64() * 1000.0,
                img.width,
                img.height,
                hexlite_lib::capture::looks_blank(&img)
            ),
            Err(e) => println!("模式 {:5} 失败: {e}", mode),
        }
    }
    hexlite_lib::capture::set_backend(hexlite_lib::capture::Backend::Auto);
    println!("report: {}", hexlite_lib::capture::report_json());
}

fn save(dir: &str, name: &str, img: &hexlite_lib::capture::RgbImage) {
    let path = std::path::Path::new(dir).join(name);
    match image::save_buffer(&path, &img.data, img.width, img.height, image::ColorType::Rgb8) {
        Ok(_) => println!("  已保存 {}（{}x{}）", path.display(), img.width, img.height),
        Err(e) => println!("  保存失败: {e}"),
    }
}
