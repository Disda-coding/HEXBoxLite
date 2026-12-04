//! Windows Graphics Capture（WGC）兜底抓屏。
//!
//! GDI 的 `BitBlt` 在「独占全屏 / 硬件叠加 / 驱动走了独立平面」的场景下会拿到纯黑或
//! 过期画面，WGC 走的是 DWM 合成帧，这些场景里仍然有内容，所以作为兜底路径。
//!
//! 两级目标：
//! * `Target::Window`：`IGraphicsCaptureItemInterop::CreateForWindow`，帧就是游戏客户区，最省；
//! * `Target::Monitor`：窗口取不到（切屏瞬间、句柄还没建好）时退到显示器整屏，再按屏幕坐标裁。
//!
//! 帧池用 `CreateFreeThreaded`，不要求调用线程有 `DispatcherQueue`，因此后台轮询线程可以
//! 直接 `TryGetNextFrame` 拉帧，不需要注册 `FrameArrived` 事件（也就没有回调生命周期问题）。

use anyhow::{anyhow, Context, Result};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{factory, Interface};
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{HMODULE, HWND, POINT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Resource, ID3D11Texture2D,
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_BOX, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::Graphics::Dxgi::IDXGIAdapter;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MonitorFromPoint, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindowRect};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::Foundation::RECT;

use crate::capture::RgbImage;

/// 抓帧等待上限：轮询线程一次最多阻塞这么久
const FRAME_TIMEOUT: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Window(isize),
    Monitor(isize),
}

/// 一个常驻的 WGC 会话。窗口/尺寸变化时整体重建（见 [`capture_rect`]）。
struct Grabber {
    ctx: ID3D11DeviceContext,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    /// staging 纹理（CPU 可读），按帧尺寸复用
    staging: Option<(ID3D11Resource, (u32, u32, i32))>,
    target: Target,
    /// 帧左上角对应的屏幕坐标
    origin: (i32, i32),
    /// 帧尺寸（物理像素）
    size: (i32, i32),
    frames: u64,
}

static GRABBER: Mutex<Option<Grabber>> = Mutex::new(None);
static STATE: Mutex<State> = Mutex::new(State {
    available: None,
    frames: 0,
    last_error: None,
    last_ms: 0.0,
});

struct State {
    /// `GraphicsCaptureSession::IsSupported()` 结果（None = 还没问过）
    available: Option<bool>,
    frames: u64,
    last_error: Option<String>,
    last_ms: f64,
}

/// WGC 是否可用（Win10 1903+ 且未在受限策略下禁用）
pub fn available() -> bool {
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(v) = st.available {
        return v;
    }
    let v = unsafe {
        // 静态 WinRT 激活同样要求线程初始化过 COM
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        GraphicsCaptureSession::IsSupported()
    }
    .unwrap_or(false);
    st.available = Some(v);
    v
}

/// （是否可用, 已抓帧数, 最近一次错误, 最近一次抓帧耗时 ms）
pub fn status() -> (bool, u64, Option<String>, f64) {
    let st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    (st.available.unwrap_or(false), st.frames, st.last_error.clone(), st.last_ms)
}

/// 会话是否已经建起来了（用于 UI 上区分「备用中」和「真的在用」）
pub fn active() -> bool {
    GRABBER.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// 丢掉当前会话（游戏退出 / 切分辨率后调用）
pub fn release() {
    let old = GRABBER.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(g) = old {
        unsafe {
            let _ = g.session.Close();
            let _ = g.pool.Close();
        }
    }
}

fn note_error(msg: impl Into<String>) {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).last_error = Some(msg.into());
}

fn monitor_origin(hmon: HMONITOR) -> Option<(i32, i32, i32, i32)> {
    unsafe {
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(hmon, &mut info).as_bool() {
            return None;
        }
        let r = info.rcMonitor;
        Some((r.left, r.top, r.right - r.left, r.bottom - r.top))
    }
}

fn client_origin(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
    unsafe {
        let mut rc = RECT::default();
        if GetClientRect(hwnd, &mut rc).is_err() {
            return None;
        }
        let mut pt = POINT { x: 0, y: 0 };
        if !ClientToScreen(hwnd, &mut pt).as_bool() {
            return None;
        }
        Some((pt.x, pt.y, rc.right - rc.left, rc.bottom - rc.top))
    }
}

/// 抓帧内容的左上角与尺寸。
///
/// `CreateForWindow` 抓到的是**整个窗口**（含标题栏/边框），不是客户区。
/// 以前这里用客户区原点当帧原点，于是窗口化模式下所有裁剪都往下偏了一个标题栏
/// 的高度（~31px）—— 400×72 的裁框偏 31px，标题基本就出框了。
/// `DWMWA_EXTENDED_FRAME_BOUNDS` 给的正是「不含投影阴影的窗口矩形」，
/// 和 WGC 帧一一对应；取不到再退回 `GetWindowRect`。
fn window_frame(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
    unsafe {
        let mut rc = RECT::default();
        let hr = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rc as *mut RECT as *mut core::ffi::c_void,
            std::mem::size_of::<RECT>() as u32,
        );
        if hr.is_ok() && rc.right > rc.left && rc.bottom > rc.top {
            return Some((rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top));
        }
        let mut rc2 = RECT::default();
        if GetWindowRect(hwnd, &mut rc2).is_err() || rc2.right <= rc2.left {
            return None;
        }
        Some((rc2.left, rc2.top, rc2.right - rc2.left, rc2.bottom - rc2.top))
    }
}

impl Grabber {
    fn new(target: Target) -> Result<Self> {
        unsafe {
            // WinRT 抓屏在 MTA 上最省事；线程已经初始化过会返回 RPC_E_CHANGED_MODE，忽略即可
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

            let mut device: Option<ID3D11Device> = None;
            let mut ctx: Option<ID3D11DeviceContext> = None;
            D3D11CreateDevice(
                None::<&IDXGIAdapter>,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE(std::ptr::null_mut()),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )
            .context("D3D11CreateDevice 失败（显卡驱动不支持 D3D11？）")?;
            let device = device.ok_or_else(|| anyhow!("D3D11 设备为空"))?;
            let ctx = ctx.ok_or_else(|| anyhow!("D3D11 上下文为空"))?;

            let dxgi: IDXGIDevice = device.cast().context("IDXGIDevice 转换失败")?;
            let inspectable =
                CreateDirect3D11DeviceFromDXGIDevice(&dxgi).context("包装 WinRT D3D 设备失败")?;
            let rt_device: IDirect3DDevice = inspectable.cast().context("IDirect3DDevice 转换失败")?;

            let interop: IGraphicsCaptureItemInterop =
                factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
                    .context("拿不到 IGraphicsCaptureItemInterop")?;
            let item: GraphicsCaptureItem = match target {
                Target::Window(h) => interop
                    .CreateForWindow(HWND(h as *mut core::ffi::c_void))
                    .context("CreateForWindow 失败")?,
                Target::Monitor(h) => interop
                    .CreateForMonitor(HMONITOR(h as *mut core::ffi::c_void))
                    .context("CreateForMonitor 失败")?,
            };
            let size = item.Size().context("读取抓取目标尺寸失败")?;
            if size.Width <= 0 || size.Height <= 0 {
                return Err(anyhow!("抓取目标尺寸为 {}x{}", size.Width, size.Height));
            }

            let origin = match target {
                Target::Window(h) => {
                    // 帧是「整个窗口」（含标题栏），原点必须用窗口矩形而不是客户区，
                    // 否则窗口化模式下所有裁剪都会偏一个标题栏的高度。
                    let (x, y, _, _) = window_frame(HWND(h as *mut core::ffi::c_void))
                        .or_else(|| client_origin(HWND(h as *mut core::ffi::c_void)))
                        .ok_or_else(|| anyhow!("读不到窗口位置"))?;
                    (x, y)
                }
                Target::Monitor(h) => {
                    let (x, y, _, _) = monitor_origin(HMONITOR(h as *mut core::ffi::c_void))
                        .ok_or_else(|| anyhow!("读不到显示器位置"))?;
                    (x, y)
                }
            };

            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
                &rt_device,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                2,
                size,
            )
            .context("CreateFreeThreaded 失败")?;
            let session = pool
                .CreateCaptureSession(&item)
                .context("CreateCaptureSession 失败")?;
            // 这两项在 Win10 / 旧策略下可能不支持，失败不影响抓屏
            let _ = session.SetIsCursorCaptureEnabled(false);
            let _ = session.SetIsBorderRequired(false);
            session.StartCapture().context("StartCapture 失败")?;

            Ok(Self {
                ctx,
                pool,
                session,
                staging: None,
                target,
                origin,
                size: (size.Width, size.Height),
                frames: 0,
            })
        }
    }

    fn next_frame(&self) -> Result<Direct3D11CaptureFrame> {
        let t0 = Instant::now();
        loop {
            match self.pool.TryGetNextFrame() {
                Ok(f) => return Ok(f),
                Err(_) => {
                    if t0.elapsed() > FRAME_TIMEOUT {
                        return Err(anyhow!(
                            "WGC 等帧超时 {}ms（窗口可能刚被销毁或处于独占全屏切换中）",
                            FRAME_TIMEOUT.as_millis()
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(3));
                }
            }
        }
    }

    /// 只把帧里需要的那块拷到同尺寸 staging 纹理，再读回 CPU。
    ///
    /// 整帧 `CopyResource` + 全帧读回在 2560×1440 上要 85ms，而三张卡合起来不过几百像素宽；
    /// 换成 `CopySubresourceRegion` 只搬需要的区域后，单帧读回降到几毫秒。
    fn read_region(
        &mut self,
        frame: &Direct3D11CaptureFrame,
        lx: u32,
        ly: u32,
        w: u32,
        h: u32,
    ) -> Result<RgbImage> {
        unsafe {
            let surface = frame.Surface().context("取帧表面失败")?;
            let access: IDirect3DDxgiInterfaceAccess = surface
                .cast()
                .context("IDirect3DDxgiInterfaceAccess 转换失败")?;
            let tex: ID3D11Texture2D = access.GetInterface().context("帧表面不是 D3D11 纹理")?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            tex.GetDesc(&mut desc);
            if desc.Width == 0 || desc.Height == 0 {
                return Err(anyhow!("WGC 帧尺寸为 0"));
            }
            if lx + w > desc.Width || ly + h > desc.Height {
                return Err(anyhow!(
                    "裁剪区 ({},{} {}x{}) 超出帧 {}x{}",
                    lx,
                    ly,
                    w,
                    h,
                    desc.Width,
                    desc.Height
                ));
            }
            let fmt = desc.Format.0;

            let need_new = match &self.staging {
                Some((_, key)) => *key != (w, h, fmt),
                None => true,
            };
            if need_new {
                let sdesc = D3D11_TEXTURE2D_DESC {
                    Width: w,
                    Height: h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: desc.Format,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    MiscFlags: 0,
                };
                let device: ID3D11Device = self.ctx.GetDevice().context("取 D3D11 设备失败")?;
                let mut created: Option<ID3D11Texture2D> = None;
                device
                    .CreateTexture2D(&sdesc, None, Some(&mut created))
                    .context("创建 staging 纹理失败")?;
                let created = created.ok_or_else(|| anyhow!("staging 纹理为空"))?;
                let res: ID3D11Resource = created.cast().context("staging 纹理转换失败")?;
                self.staging = Some((res, (w, h, fmt)));
            }

            let (staging, _) = self.staging.as_ref().unwrap();
            let src: ID3D11Resource = tex.cast().context("帧纹理转换失败")?;
            let bx = D3D11_BOX {
                left: lx,
                top: ly,
                front: 0,
                right: lx + w,
                bottom: ly + h,
                back: 1,
            };
            self.ctx
                .CopySubresourceRegion(staging, 0, 0, 0, 0, &src, 0, Some(&bx));

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .context("Map staging 纹理失败")?;
            let (uw, uh) = (w as usize, h as usize);
            let pitch = mapped.RowPitch as usize;
            let mut data = Vec::with_capacity(uw * uh * 3);
            if !mapped.pData.is_null() {
                let bytes = std::slice::from_raw_parts(mapped.pData as *const u8, pitch * uh);
                for row in 0..uh {
                    let line = &bytes[row * pitch..row * pitch + uw * 4];
                    for px in line.chunks_exact(4) {
                        data.push(px[2]);
                        data.push(px[1]);
                        data.push(px[0]);
                    }
                }
            }
            self.ctx.Unmap(staging, 0);
            if data.len() != uw * uh * 3 {
                return Err(anyhow!("读回像素字节数不对"));
            }
            Ok(RgbImage { width: w, height: h, data })
        }
    }

    /// 抓一帧并按屏幕坐标裁切
    fn grab(&mut self, x: i32, y: i32, w: u32, h: u32) -> Result<RgbImage> {
        let (ox, oy) = self.origin;
        let lx = x - ox;
        let ly = y - oy;
        if lx < 0 || ly < 0 || lx + w as i32 > self.size.0 || ly + h as i32 > self.size.1 {
            return Err(anyhow!(
                "裁剪区 ({},{} {}x{}) 超出抓取帧 {}x{}",
                x,
                y,
                w,
                h,
                self.size.0,
                self.size.1
            ));
        }
        let t0 = Instant::now();
        // 新建会话的第一帧经常是空的（DWM 还没合出内容），能拿到第二帧就先丢掉第一帧
        if self.frames == 0 {
            if let Ok(stale) = self.pool.TryGetNextFrame() {
                let _ = stale.Close();
            }
        }
        let frame = self.next_frame()?;
        let out = self.read_region(&frame, lx as u32, ly as u32, w, h);
        let _ = frame.Close();
        let img = out?;
        self.frames += 1;
        let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
        st.frames += 1;
        st.last_ms = t0.elapsed().as_secs_f64() * 1000.0;
        Ok(img)
    }
}

/// 优先游戏窗口，窗口盖不住这块区域就退到所在显示器
fn pick_target(x: i32, y: i32, w: i32, h: i32) -> Target {
    if let Some(hwnd) = crate::capture::game_window() {
        if let Some((cx, cy, cw, ch)) = client_origin(hwnd) {
            if x >= cx && y >= cy && x + w <= cx + cw && y + h <= cy + ch {
                return Target::Window(hwnd.0 as isize);
            }
        }
    }
    monitor_target(x, y)
}

fn monitor_target(x: i32, y: i32) -> Target {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        Target::Monitor(hmon.0 as isize)
    }
}

/// 用 WGC 抓屏幕区域（物理像素）
pub fn capture_rect(x: i32, y: i32, w: i32, h: i32) -> Result<RgbImage> {
    if w <= 0 || h <= 0 {
        return Err(anyhow!("非法截图尺寸 {}x{}", w, h));
    }
    if !available() {
        return Err(anyhow!("当前系统不支持 Windows Graphics Capture"));
    }
    let target = pick_target(x, y, w, h);

    let mut guard = GRABBER.lock().unwrap_or_else(|e| e.into_inner());
    // 目标或尺寸变了就重建会话（重建有 ~100ms 开销，只在切换时付一次）
    let stale = match guard.as_ref() {
        Some(g) => g.target != target || {
            // 窗口可能被拉伸：尺寸不符时也重建，否则裁剪会越界。
            // 容差 2px：DWM 的扩展边框和 item.Size() 之间偶尔差一个像素，
            // 用严格相等会导致每帧都重建会话（比不建还慢）。
            match target {
                Target::Window(hwnd) => window_frame(HWND(hwnd as *mut core::ffi::c_void))
                    .map(|(_, _, cw, ch)| (cw - g.size.0).abs() > 2 || (ch - g.size.1).abs() > 2)
                    .unwrap_or(true),
                Target::Monitor(_) => false,
            }
        },
        None => true,
    };
    if stale {
        *guard = None;
        let mut built = Grabber::new(target);
        // 有些窗口（分层窗口 / 受保护内容）拿不到 item，退到所在显示器整屏再裁
        if built.is_err() {
            if let Target::Window(_) = target {
                if let Ok(g) = Grabber::new(monitor_target(x, y)) {
                    built = Ok(g);
                }
            }
        }
        match built {
            Ok(g) => *guard = Some(g),
            Err(e) => {
                note_error(format!("建立 WGC 会话失败: {e}"));
                return Err(e);
            }
        }
    }

    let g = guard.as_mut().unwrap();
    match g.grab(x, y, w as u32, h as u32) {
        Ok(img) => Ok(img),
        Err(e) => {
            // 会话可能在窗口重建 / 切分辨率时失效：丢掉它，下次调用重建
            note_error(format!("WGC 抓帧失败: {e}"));
            *guard = None;
            Err(e)
        }
    }
}
