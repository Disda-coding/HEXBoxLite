//! GDI 屏幕区域截图（物理像素），以及游戏窗口定位。
use anyhow::{anyhow, Result};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, SRCCOPY,
};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetAncestor, GetClientRect, GetForegroundWindow, IsIconic, GA_ROOT,
};

/// RGB24 图像（每像素 3 字节）
#[derive(Clone)]
pub struct RgbImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// 建议在程序启动最早处调用，使所有坐标都为物理像素
pub fn ensure_dpi_aware() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// 游戏窗口句柄；找不到返回 None
pub fn game_window() -> Option<HWND> {
    unsafe {
        let title: Vec<u16> = "League of Legends (TM) Client\0".encode_utf16().collect();
        let hwnd = FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())).ok()?;
        if hwnd.is_invalid() {
            return None;
        }
        Some(hwnd)
    }
}

/// 游戏窗口是否在前台（切出去就别扫屏，免得把桌面当三选一）
pub fn game_active() -> bool {
    unsafe {
        let Some(w) = game_window() else {
            return false;
        };
        if IsIconic(w).as_bool() {
            return false;
        }
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return false;
        }
        GetAncestor(fg, GA_ROOT) == w
    }
}

/// 游戏窗口客户区在屏幕上的原点与尺寸；找不到或最小化时返回 None
pub fn game_client_rect() -> Option<(i32, i32, i32, i32)> {
    unsafe {
        let hwnd = game_window()?;
        if IsIconic(hwnd).as_bool() {
            return None;
        }
        let mut r = RECT::default();
        if GetClientRect(hwnd, &mut r).is_err() {
            return None;
        }
        let mut pt = POINT { x: 0, y: 0 };
        if !ClientToScreen(hwnd, &mut pt).as_bool() {
            return None;
        }
        Some((pt.x, pt.y, r.right - r.left, r.bottom - r.top))
    }
}

/// 截取屏幕上的一块矩形（物理像素坐标）
pub fn capture_rect(x: i32, y: i32, w: i32, h: i32) -> Result<RgbImage> {
    if w <= 0 || h <= 0 {
        return Err(anyhow!("非法截图尺寸 {}x{}", w, h));
    }
    unsafe {
        let hdc = GetDC(None);
        if hdc.is_invalid() {
            return Err(anyhow!("GetDC 失败"));
        }
        let mem = CreateCompatibleDC(hdc);
        let bmp = CreateCompatibleBitmap(hdc, w, h);
        let old = SelectObject(mem, bmp);
        let ok = BitBlt(mem, 0, 0, w, h, hdc, x, y, SRCCOPY);
        let mut out = Err(anyhow!("BitBlt 失败"));
        if ok.is_ok() {
            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // 自顶向下
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: 0, // BI_RGB
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut raw = vec![0u8; (w as usize) * (h as usize) * 4];
            let lines = GetDIBits(mem, bmp, 0, h as u32, Some(raw.as_mut_ptr() as *mut core::ffi::c_void), &mut bmi, DIB_RGB_COLORS);
            if lines == h {
                let mut data = Vec::with_capacity((w as usize) * (h as usize) * 3);
                for px in raw.chunks_exact(4) {
                    data.push(px[2]); // R
                    data.push(px[1]); // G
                    data.push(px[0]); // B
                }
                out = Ok(RgbImage { width: w as u32, height: h as u32, data });
            } else {
                out = Err(anyhow!("GetDIBits 返回 {}", lines));
            }
        }
        SelectObject(mem, old);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(mem);
        ReleaseDC(None, hdc);
        out
    }
}
