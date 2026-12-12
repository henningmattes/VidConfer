//! Screen and window sharing: sources and capture.
//!
//! Like the browser's `share()` (apps/web/src/media/local.ts): a whole monitor or one
//! top-level window, at most 1920 × 1080 at about 10 frames per second, no audio, at most
//! two shares at a time, each its own MediaStream. Capture uses Windows Graphics Capture
//! (WGC): a Direct3D 11 frame pool for a `GraphicsCaptureItem` created from an HMONITOR or
//! an HWND. A dedicated thread copies the newest frame to a CPU texture, converts BGRA to
//! I420 with libyuv and scales it to fit. When the window closes or the monitor goes away
//! the capture ends on its own, like `track.onended` in the browser.
//!
//! A synthetic source (a moving "document" pattern) serves tests and the headless client.
//! The glue to WebRTC lives in `media::share`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use libwebrtc::prelude::*;

use crate::quality::{self, Profile};

/// `share()` refuses a third share.
pub const MAX_SHARES: usize = 2;
pub const TOO_MANY_SHARES: &str = "Es können bis zu zwei Fenster gleichzeitig freigegeben werden.";
/// getDisplayMedia `{ width: { ideal: 1920 }, height: { ideal: 1080 } }`.
pub const SCREEN_MAX: (u32, u32) = (1920, 1080);
/// getDisplayMedia `frameRate: { ideal: 10 }` and mesh.ts `maxFramerate = 10`.
pub const SCREEN_FPS: u32 = 10;
/// mesh.ts `quality()`: `maxBitrate = 1_200_000` for screen senders.
pub const SCREEN_BITRATE: u64 = 1_200_000;
/// `track.label || 'Bildschirmfreigabe'`.
pub const DEFAULT_LABEL: &str = "Bildschirmfreigabe";
pub const SYNTHETIC_LABEL: &str = "Testbildschirm";
/// Labels are cut to this many UTF-16 units (the receiver's `cleanName` keeps 60).
pub const MAX_LABEL: usize = 60;
/// A static picture produces no new WGC frames; the last one is repeated this often so
/// that late receivers and keyframe requests get a picture.
const REPEAT_AFTER: Duration = Duration::from_millis(1000);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShareTarget {
    /// An HMONITOR.
    Monitor(isize),
    /// A top-level HWND.
    Window(isize),
    /// A moving test pattern of this size.
    Synthetic(u32, u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    Monitor,
    Window,
    Synthetic,
}

/// One entry of the share picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareSource {
    pub kind: SourceKind,
    pub target: ShareTarget,
    /// Sent to the others as the stream label ("Bildschirm 1", a window title).
    pub label: String,
    /// Shown in the picker only ("2560 × 1440, Hauptbildschirm").
    pub detail: String,
}

/// The synthetic test source (1280 × 720).
pub fn synthetic_source() -> ShareSource {
    ShareSource {
        kind: SourceKind::Synthetic,
        target: ShareTarget::Synthetic(1280, 720),
        label: SYNTHETIC_LABEL.into(),
        detail: "Bewegtes Testbild, 1280 × 720".into(),
    }
}

/// Monitors, the primary one first ("Bildschirm 1"), then from left to right.
pub fn list_monitors() -> Vec<ShareSource> {
    imp::monitors()
}

/// Visible top-level windows that can be shared, in Z order (front first). Windows of
/// this process are left out.
pub fn list_windows() -> Vec<ShareSource> {
    imp::windows()
}

/// Monitors, then windows.
pub fn list_sources() -> Vec<ShareSource> {
    let mut all = list_monitors();
    all.extend(list_windows());
    all
}

/// The window titled `needle`, else the first (frontmost) whose title contains it; both
/// case-insensitive.
pub fn find_window(needle: &str) -> Option<ShareSource> {
    let needle = needle.to_lowercase();
    let windows = list_windows();
    let exact = windows.iter().position(|s| s.label.to_lowercase() == needle);
    let index = exact.or_else(|| windows.iter().position(|s| s.label.to_lowercase().contains(&needle)))?;
    windows.into_iter().nth(index)
}

/// Whether Windows Graphics Capture is available (Windows 10 1903 and later).
pub fn capture_supported() -> bool {
    imp::supported()
}

/// A label for the stream: control and bidirectional formatting characters removed,
/// whitespace collapsed, at most [`MAX_LABEL`] UTF-16 units with an ellipsis. Empty if
/// nothing printable is left.
pub fn clean_label(text: &str) -> String {
    let filtered: String = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control() && !matches!(*c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}'))
        .collect();
    let collapsed = filtered.split(' ').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    if collapsed.encode_utf16().count() <= MAX_LABEL {
        return collapsed;
    }
    let mut out = String::new();
    let mut units = 0;
    for c in collapsed.chars() {
        if units + c.len_utf16() > MAX_LABEL - 1 {
            break;
        }
        units += c.len_utf16();
        out.push(c);
    }
    format!("{}…", out.trim_end())
}

/// What the window filter looks at (gathered from Win32 by `list_windows`).
#[derive(Debug, Clone, Default)]
pub struct WindowFacts {
    pub title: String,
    pub class: String,
    pub visible: bool,
    pub minimized: bool,
    /// DWM cloaked: on another virtual desktop, a suspended UWP app, hidden shell windows.
    pub cloaked: bool,
    pub tool_window: bool,
    pub app_window: bool,
    pub has_owner: bool,
    pub own_process: bool,
    pub width: i32,
    pub height: i32,
}

/// The windows a user would expect in the picker (similar to Alt+Tab): visible, not cloaked,
/// not minimised (WGC delivers no picture for those), no tool or owned windows unless they
/// ask for a taskbar button, a title, a useful size, not this app and not the desktop.
pub fn window_eligible(f: &WindowFacts) -> bool {
    const SHELL: [&str; 4] = ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"];
    f.visible
        && !f.cloaked
        && !f.minimized
        && !f.own_process
        && (!f.tool_window || f.app_window)
        && (!f.has_owner || f.app_window)
        && f.width >= 50
        && f.height >= 50
        && !SHELL.contains(&f.class.as_str())
        && !clean_label(&f.title).is_empty()
}

/// Size a captured picture is sent at: fits 1920 × 1080 without upscaling, even sides.
pub fn fit_screen(width: u32, height: u32) -> (u32, u32) {
    quality::fit(width, height, Profile { width: SCREEN_MAX.0, height: SCREEN_MAX.1, frame_rate: SCREEN_FPS, bitrate: SCREEN_BITRATE })
}

/// Converts a BGRA picture (DXGI `B8G8R8A8`, libyuv "ARGB") with `stride` bytes per row to
/// I420 and scales it to [`fit_screen`]. `None` for pictures smaller than 2 × 2.
pub fn bgra_to_i420(data: &[u8], stride: u32, width: u32, height: u32) -> Option<I420Buffer> {
    let (w, h) = (width & !1, height & !1);
    if w < 2 || h < 2 || stride < width * 4 || data.len() < (stride * (h - 1) + w * 4) as usize {
        return None;
    }
    let mut buffer = I420Buffer::new(w, h);
    let (sy, su, sv) = buffer.strides();
    let (y, u, v) = buffer.data_mut();
    // The safety check in yuv_helper wants stride × height bytes; the last row may be short.
    if data.len() < (stride * h) as usize {
        let mut padded = data.to_vec();
        padded.resize((stride * h) as usize, 0);
        libwebrtc::native::yuv_helper::argb_to_i420(&padded, stride, y, sy, u, su, v, sv, w as i32, h as i32);
    } else {
        libwebrtc::native::yuv_helper::argb_to_i420(data, stride, y, sy, u, su, v, sv, w as i32, h as i32);
    }
    let (fw, fh) = fit_screen(w, h);
    Some(if (fw, fh) != (w, h) { buffer.scale(fw as i32, fh as i32) } else { buffer })
}

/// A copy of an I420 buffer (to repeat the last picture).
pub fn copy_i420(source: &I420Buffer) -> I420Buffer {
    let (w, h) = (source.width(), source.height());
    let mut copy = I420Buffer::new(w, h);
    let (sy, su, sv) = source.strides();
    let (dy, du, dv) = copy.strides();
    let (y, u, v) = source.data();
    let (ty, tu, tv) = copy.data_mut();
    let rows = |src: &[u8], ss: u32, dst: &mut [u8], ds: u32, width: usize, height: usize| {
        for row in 0..height {
            let (s, d) = (row * ss as usize, row * ds as usize);
            dst[d..d + width].copy_from_slice(&src[s..s + width]);
        }
    };
    let (cw, ch) = (w.div_ceil(2) as usize, h.div_ceil(2) as usize);
    rows(y, sy, ty, dy, w as usize, h as usize);
    rows(u, su, tu, du, cw, ch);
    rows(v, sv, tv, dv, cw, ch);
    copy
}

/// A light "document" with scrolling text lines, a dark title bar with a binary frame
/// counter and a blue block moving across, so a receiver can tell it from the camera
/// pattern and see that it moves.
pub fn draw_screen_pattern(buffer: &mut I420Buffer, index: u32) {
    let (w, h) = (buffer.width() as usize, buffer.height() as usize);
    let (sy, su, sv) = buffer.strides();
    let (sy, su, sv) = (sy as usize, su as usize, sv as usize);
    let (y_plane, u_plane, v_plane) = buffer.data_mut();
    let bar = (h / 18).max(4);
    let line = (h / 30).max(4);
    let scroll = index as usize * 3;
    let margin = w / 20;
    for row in 0..h {
        let target = &mut y_plane[row * sy..row * sy + w];
        if row < bar {
            target.fill(40);
            continue;
        }
        target.fill(225);
        // Text lines of varying length scroll upwards.
        let r = row - bar + scroll;
        if r % (line * 2) < line {
            let length = w * (40 + (r / (line * 2) * 37) % 55) / 100;
            target[margin..(margin + length).min(w)].fill(90);
        }
    }
    u_plane[..su * h.div_ceil(2)].fill(128);
    v_plane[..sv * h.div_ceil(2)].fill(128);
    // Blue block (BT.601 limited: Y 41, U 240, V 110).
    let size = (h / 5).max(8);
    let span = w.saturating_sub(size).max(1);
    let x0 = (index as usize * 11) % span;
    let y0 = h / 2 - size / 2;
    for row in y0..(y0 + size).min(h) {
        for x in x0..(x0 + size).min(w) {
            y_plane[row * sy + x] = 41;
        }
    }
    for row in y0 / 2..((y0 + size) / 2).min(h / 2) {
        for x in x0 / 2..((x0 + size) / 2).min(w / 2) {
            u_plane[row * su + x] = 240;
            v_plane[row * sv + x] = 110;
        }
    }
    // Frame counter in the title bar: 16 squares, bright for 1.
    let cell = (bar - 2).max(2);
    for bit in 0..16usize {
        let value = if index >> (15 - bit) & 1 == 1 { 235 } else { 70 };
        let left = w - (16 - bit) * (cell + 2) - 4;
        for row in 1..(1 + cell).min(bar) {
            for x in left..(left + cell).min(w) {
                y_plane[row * sy + x] = value;
            }
        }
    }
}

pub type ScreenFrameCallback = Box<dyn FnMut(I420Buffer) + Send>;
pub type ScreenEndCallback = Box<dyn FnOnce(String) + Send>;

/// A running capture on its own thread. Dropping it stops the thread (without calling the
/// end callback).
pub struct ScreenCapture {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ScreenCapture {
    /// Starts capturing `target` at `fps`. Every picture arrives converted and scaled
    /// ([`bgra_to_i420`]); `on_end` is called once if the capture fails or the source goes
    /// away (window closed, monitor disconnected).
    pub fn start(target: ShareTarget, fps: u32, on_frame: ScreenFrameCallback, on_end: ScreenEndCallback) -> ScreenCapture {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let interval = Duration::from_secs_f64(1.0 / fps.max(1) as f64);
        let thread = std::thread::Builder::new()
            .name("vidconfer-screen".into())
            .spawn(move || {
                let result = match target {
                    ShareTarget::Synthetic(w, h) => synthetic(w, h, interval, &flag, on_frame),
                    other => imp::capture(other, interval, &flag, on_frame),
                };
                if let Err(reason) = result {
                    if !flag.load(Ordering::Relaxed) {
                        on_end(reason);
                    }
                }
            })
            .ok();
        ScreenCapture { stop, thread }
    }
}

impl Drop for ScreenCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            // The end callback may drop the capture on its own thread; never join oneself.
            if thread.thread().id() != std::thread::current().id() {
                let _ = thread.join();
            }
        }
    }
}

/// Sleeps until `next` in short steps, so a stop request is noticed quickly.
fn wait_until(next: Instant, stop: &AtomicBool) {
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if now >= next {
            return;
        }
        std::thread::sleep((next - now).min(Duration::from_millis(20)));
    }
}

fn synthetic(w: u32, h: u32, interval: Duration, stop: &AtomicBool, mut on_frame: ScreenFrameCallback) -> Result<(), String> {
    let (w, h) = (w.max(2) & !1, h.max(2) & !1);
    let mut next = Instant::now();
    let mut index = 0u32;
    while !stop.load(Ordering::Relaxed) {
        let mut buffer = I420Buffer::new(w, h);
        draw_screen_pattern(&mut buffer, index);
        let (fw, fh) = fit_screen(w, h);
        on_frame(if (fw, fh) != (w, h) { buffer.scale(fw as i32, fh as i32) } else { buffer });
        index = index.wrapping_add(1);
        next += interval;
        wait_until(next, stop);
    }
    Ok(())
}

#[cfg(windows)]
mod imp {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use windows::Foundation::TypedEventHandler;
    use windows::Graphics::Capture::{Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
    use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
    use windows::Graphics::DirectX::DirectXPixelFormat;
    use windows::Graphics::SizeInt32;
    use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, RECT};
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
    use windows::Win32::Graphics::Dxgi::IDXGIDevice;
    use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW};
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoIncrementMTAUsage, CoInitializeEx, CoUninitialize};
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
    use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{BOOL, IInspectable, Interface};
    use libwebrtc::prelude::*;

    use super::{
        REPEAT_AFTER, ScreenFrameCallback, ShareSource, ShareTarget, SourceKind, WindowFacts, bgra_to_i420, clean_label,
        copy_i420, wait_until, window_eligible,
    };

    /// windows-rs caches WinRT activation factories process-wide. If the last thread of the
    /// multithreaded apartment called CoUninitialize, the MTA (and those factories) would be
    /// torn down under the cache: keep the MTA alive for the life of the process.
    fn keep_mta() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| unsafe {
            let _ = CoIncrementMTAUsage();
        });
    }

    pub fn supported() -> bool {
        keep_mta();
        GraphicsCaptureSession::IsSupported().unwrap_or(false)
    }

    unsafe extern "system" fn collect_monitor(monitor: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        unsafe { (*(data.0 as *mut Vec<HMONITOR>)).push(monitor) };
        BOOL(1)
    }

    pub fn monitors() -> Vec<ShareSource> {
        let mut handles: Vec<HMONITOR> = Vec::new();
        unsafe {
            let _ = EnumDisplayMonitors(None, None, Some(collect_monitor), LPARAM(&mut handles as *mut _ as isize));
        }
        let mut found: Vec<(bool, i32, i32, HMONITOR, i32, i32)> = handles
            .into_iter()
            .filter_map(|h| {
                let mut info = MONITORINFOEXW::default();
                info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
                let ok = unsafe { GetMonitorInfoW(h, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO) }.as_bool();
                ok.then(|| {
                    let r = info.monitorInfo.rcMonitor;
                    (info.monitorInfo.dwFlags & 1 == 1, r.left, r.top, h, r.right - r.left, r.bottom - r.top)
                })
            })
            .collect();
        found.sort_by_key(|(primary, left, top, ..)| (!*primary, *left, *top));
        found
            .into_iter()
            .enumerate()
            .map(|(i, (primary, _, _, h, w, hh))| ShareSource {
                kind: SourceKind::Monitor,
                target: ShareTarget::Monitor(h.0 as isize),
                label: format!("Bildschirm {}", i + 1),
                detail: format!("{w} × {hh}{}", if primary { ", Hauptbildschirm" } else { "" }),
            })
            .collect()
    }

    unsafe extern "system" fn collect_window(window: HWND, data: LPARAM) -> BOOL {
        unsafe { (*(data.0 as *mut Vec<HWND>)).push(window) };
        BOOL(1)
    }

    fn text(window: HWND) -> String {
        let mut buffer = [0u16; 512];
        let n = unsafe { GetWindowTextW(window, &mut buffer) };
        String::from_utf16_lossy(&buffer[..n.max(0) as usize])
    }

    fn class(window: HWND) -> String {
        let mut buffer = [0u16; 256];
        let n = unsafe { GetClassNameW(window, &mut buffer) };
        String::from_utf16_lossy(&buffer[..n.max(0) as usize])
    }

    fn facts(window: HWND, own: u32) -> WindowFacts {
        unsafe {
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(window, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4);
            let ex = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32;
            let mut pid = 0u32;
            GetWindowThreadProcessId(window, Some(&mut pid));
            // The visible frame, without the invisible resize borders.
            let mut rect = RECT::default();
            let visible = DwmGetWindowAttribute(
                window,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut rect as *mut RECT as *mut _,
                std::mem::size_of::<RECT>() as u32,
            );
            if visible.is_err() {
                let _ = GetWindowRect(window, &mut rect);
            }
            WindowFacts {
                title: text(window),
                class: class(window),
                visible: IsWindowVisible(window).as_bool(),
                minimized: IsIconic(window).as_bool(),
                cloaked: cloaked != 0,
                tool_window: ex & WS_EX_TOOLWINDOW.0 != 0,
                app_window: ex & WS_EX_APPWINDOW.0 != 0,
                has_owner: GetWindow(window, GW_OWNER).is_ok_and(|o| !o.is_invalid()),
                own_process: pid == own,
                width: rect.right - rect.left,
                height: rect.bottom - rect.top,
            }
        }
    }

    pub fn windows() -> Vec<ShareSource> {
        let mut handles: Vec<HWND> = Vec::new();
        unsafe {
            let _ = EnumWindows(Some(collect_window), LPARAM(&mut handles as *mut _ as isize));
        }
        let own = unsafe { GetCurrentProcessId() };
        handles
            .into_iter()
            .filter_map(|h| {
                let f = facts(h, own);
                window_eligible(&f).then(|| ShareSource {
                    kind: SourceKind::Window,
                    target: ShareTarget::Window(h.0 as isize),
                    label: clean_label(&f.title),
                    detail: format!("{} × {}", f.width, f.height),
                })
            })
            .collect()
    }

    /// COM (multithreaded apartment) for the capture thread.
    struct ComGuard;

    impl ComGuard {
        fn new() -> Result<ComGuard, String> {
            keep_mta();
            unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok().map_err(|e| e.message())? };
            Ok(ComGuard)
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }

    fn create_device() -> windows::core::Result<(ID3D11Device, ID3D11DeviceContext)> {
        let attempt = |driver: D3D_DRIVER_TYPE| unsafe {
            let mut device = None;
            let mut context = None;
            D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .map(|_| (device.unwrap(), context.unwrap()))
        };
        attempt(D3D_DRIVER_TYPE_HARDWARE).or_else(|_| attempt(D3D_DRIVER_TYPE_WARP))
    }

    const START_FAILED: &str = "Die Freigabe konnte nicht gestartet werden";

    pub fn capture(target: ShareTarget, interval: Duration, stop: &AtomicBool, on_frame: ScreenFrameCallback) -> Result<(), String> {
        let _com = ComGuard::new()?;
        let failed = |e: windows::core::Error| format!("{START_FAILED}: {}", e.message());
        if !supported() {
            return Err("Diese Windows-Version bietet keine Bildschirmaufnahme (Windows Graphics Capture).".into());
        }
        let (device, context) = create_device().map_err(failed)?;
        let dxgi: IDXGIDevice = device.cast().map_err(failed)?;
        let inspectable: IInspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }.map_err(failed)?;
        let d3d: IDirect3DDevice = inspectable.cast().map_err(failed)?;
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().map_err(failed)?;
        let window = match target {
            ShareTarget::Window(h) => Some(HWND(h as *mut _)),
            _ => None,
        };
        let item: GraphicsCaptureItem = unsafe {
            match target {
                ShareTarget::Monitor(h) => interop.CreateForMonitor(HMONITOR(h as *mut _)),
                ShareTarget::Window(h) => interop.CreateForWindow(HWND(h as *mut _)),
                ShareTarget::Synthetic(..) => unreachable!(),
            }
        }
        .map_err(failed)?;
        let format = DirectXPixelFormat::B8G8R8A8UIntNormalized;
        let mut pool_size = item.Size().map_err(failed)?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&d3d, format, 2, pool_size).map_err(failed)?;
        let session = pool.CreateCaptureSession(&item).map_err(failed)?;
        // Best effort: no yellow border (Windows 11; refused or unsupported elsewhere).
        let _ = session.SetIsBorderRequired(false);
        let _ = session.SetIsCursorCaptureEnabled(true);
        let closed = Arc::new(AtomicBool::new(false));
        let flag = closed.clone();
        let token = item
            .Closed(&TypedEventHandler::new(move |_, _| {
                flag.store(true, Ordering::Relaxed);
                Ok(())
            }))
            .map_err(failed)?;
        session.StartCapture().map_err(failed)?;
        let mut reader = Reader { device, context, staging: None, on_frame, last: None, last_sent: Instant::now() };
        let mut next = Instant::now();
        let result = loop {
            if stop.load(Ordering::Relaxed) {
                break Ok(());
            }
            if closed.load(Ordering::Relaxed) || window.is_some_and(|w| unsafe { !IsWindow(Some(w)).as_bool() }) {
                break Err(match window {
                    Some(_) => "Das freigegebene Fenster wurde geschlossen.".to_owned(),
                    None => "Der freigegebene Bildschirm ist nicht mehr verfügbar.".to_owned(),
                });
            }
            // The newest frame wins; older ones go back to the pool.
            let mut latest: Option<Direct3D11CaptureFrame> = None;
            while let Ok(frame) = pool.TryGetNextFrame() {
                if let Some(old) = latest.replace(frame) {
                    let _ = old.Close();
                }
            }
            match latest {
                Some(frame) => {
                    let content = frame.ContentSize().unwrap_or(pool_size);
                    reader.deliver(&frame, content);
                    let _ = frame.Close();
                    if content.Width > 0 && content.Height > 0 && (content.Width != pool_size.Width || content.Height != pool_size.Height) {
                        pool_size = SizeInt32 { Width: content.Width, Height: content.Height };
                        let _ = pool.Recreate(&d3d, format, 2, pool_size);
                    }
                }
                None => reader.repeat(),
            }
            next += interval;
            if next < Instant::now() {
                next = Instant::now();
            }
            wait_until(next, stop);
        };
        let _ = item.RemoveClosed(token);
        let _ = session.Close();
        let _ = pool.Close();
        result
    }

    struct Reader {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        staging: Option<(ID3D11Texture2D, u32, u32)>,
        on_frame: ScreenFrameCallback,
        last: Option<I420Buffer>,
        last_sent: Instant,
    }

    impl Reader {
        fn repeat(&mut self) {
            if self.last_sent.elapsed() >= REPEAT_AFTER {
                if let Some(last) = &self.last {
                    let copy = copy_i420(last);
                    (self.on_frame)(copy);
                    self.last_sent = Instant::now();
                }
            }
        }

        fn deliver(&mut self, frame: &Direct3D11CaptureFrame, content: SizeInt32) {
            let Some(buffer) = self.read(frame, content) else { return };
            self.last = Some(copy_i420(&buffer));
            (self.on_frame)(buffer);
            self.last_sent = Instant::now();
        }

        fn read(&mut self, frame: &Direct3D11CaptureFrame, content: SizeInt32) -> Option<I420Buffer> {
            unsafe {
                let surface = frame.Surface().ok()?;
                let access: IDirect3DDxgiInterfaceAccess = surface.cast().ok()?;
                let texture: ID3D11Texture2D = access.GetInterface().ok()?;
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                texture.GetDesc(&mut desc);
                if self.staging.as_ref().is_none_or(|(_, w, h)| (*w, *h) != (desc.Width, desc.Height)) {
                    let staging_desc = D3D11_TEXTURE2D_DESC {
                        Width: desc.Width,
                        Height: desc.Height,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: desc.Format,
                        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_STAGING,
                        BindFlags: 0,
                        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                        MiscFlags: 0,
                    };
                    let mut staging = None;
                    self.device.CreateTexture2D(&staging_desc, None, Some(&mut staging)).ok()?;
                    self.staging = Some((staging?, desc.Width, desc.Height));
                }
                let (staging, _, _) = self.staging.as_ref()?;
                self.context.CopyResource(staging, &texture);
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                self.context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).ok()?;
                let width = (content.Width.max(0) as u32).min(desc.Width);
                let height = (content.Height.max(0) as u32).min(desc.Height);
                let result = if mapped.pData.is_null() || height == 0 {
                    None
                } else {
                    let data = std::slice::from_raw_parts(mapped.pData as *const u8, (mapped.RowPitch * height) as usize);
                    bgra_to_i420(data, mapped.RowPitch, width, height)
                };
                self.context.Unmap(staging, 0);
                result
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    use super::{ScreenFrameCallback, ShareSource, ShareTarget};

    pub fn supported() -> bool {
        false
    }
    pub fn monitors() -> Vec<ShareSource> {
        Vec::new()
    }
    pub fn windows() -> Vec<ShareSource> {
        Vec::new()
    }
    pub fn capture(_: ShareTarget, _: Duration, _: &AtomicBool, _: ScreenFrameCallback) -> Result<(), String> {
        Err("Bildschirmfreigabe wird nur unter Windows unterstützt.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_cleaned_and_cut() {
        assert_eq!(clean_label("  Bericht\t– Word \u{202e}\n"), "Bericht – Word");
        assert_eq!(clean_label("\u{7}\u{200b}  "), "");
        let long = "Ä".repeat(80);
        let cut = clean_label(&long);
        assert_eq!(cut.encode_utf16().count(), MAX_LABEL);
        assert!(cut.ends_with('…'));
        // Surrogate pairs are never split.
        let emoji = "😀".repeat(40);
        let cut = clean_label(&emoji);
        assert!(cut.encode_utf16().count() <= MAX_LABEL && cut.ends_with('…'));
        assert_eq!(clean_label(&"x".repeat(60)), "x".repeat(60));
    }

    fn window() -> WindowFacts {
        WindowFacts { title: "Editor".into(), class: "Notepad".into(), visible: true, width: 800, height: 600, ..Default::default() }
    }

    #[test]
    fn windows_are_filtered_like_alt_tab() {
        assert!(window_eligible(&window()));
        assert!(!window_eligible(&WindowFacts { visible: false, ..window() }));
        assert!(!window_eligible(&WindowFacts { cloaked: true, ..window() }));
        assert!(!window_eligible(&WindowFacts { minimized: true, ..window() }));
        assert!(!window_eligible(&WindowFacts { own_process: true, ..window() }));
        assert!(!window_eligible(&WindowFacts { tool_window: true, ..window() }));
        assert!(window_eligible(&WindowFacts { tool_window: true, app_window: true, ..window() }));
        assert!(!window_eligible(&WindowFacts { has_owner: true, ..window() }));
        assert!(!window_eligible(&WindowFacts { title: " \u{200b} ".into(), ..window() }));
        assert!(!window_eligible(&WindowFacts { class: "Progman".into(), ..window() }));
        assert!(!window_eligible(&WindowFacts { width: 30, ..window() }));
    }

    #[test]
    fn screen_size_fits_full_hd() {
        assert_eq!(fit_screen(3840, 2160), (1920, 1080));
        assert_eq!(fit_screen(2560, 1440), (1920, 1080));
        assert_eq!(fit_screen(3440, 1440), (1920, 804));
        assert_eq!(fit_screen(1080, 1920), (608, 1080));
        assert_eq!(fit_screen(1281, 721), (1280, 720));
        assert_eq!(fit_screen(800, 600), (800, 600));
    }

    #[test]
    fn bgra_is_converted_and_scaled() {
        // Pure red, 64 × 37 with padded rows: odd height is cut to even.
        let (w, h, stride) = (64u32, 37u32, 64 * 4 + 32);
        let mut data = vec![0u8; (stride * h) as usize];
        for row in 0..h as usize {
            for x in 0..w as usize {
                data[row * stride as usize + x * 4..][..4].copy_from_slice(&[0, 0, 255, 255]);
            }
        }
        let i420 = bgra_to_i420(&data, stride, w, h).unwrap();
        assert_eq!((i420.width(), i420.height()), (64, 36));
        let (y, u, v) = i420.data();
        // BT.601 limited range red: Y 82, U 90, V 240 (libyuv rounding ±2).
        assert!((y[0] as i32 - 82).abs() <= 2 && (u[0] as i32 - 90).abs() <= 2 && (v[0] as i32 - 240).abs() <= 2, "{} {} {}", y[0], u[0], v[0]);
        // A 4K picture is scaled to 1920 × 1080; a short last row is accepted.
        let big_stride = 3840 * 4 + 64;
        let big = vec![128u8; (big_stride * 2160 - 64) as usize];
        let scaled = bgra_to_i420(&big, big_stride, 3840, 2160).unwrap();
        assert_eq!((scaled.width(), scaled.height()), (1920, 1080));
        assert!(bgra_to_i420(&data, stride, 1, 1).is_none());
        assert!(bgra_to_i420(&data[..100], stride, w, h).is_none());
        let copy = copy_i420(&i420);
        assert_eq!(copy.data().0[..64], i420.data().0[..64]);
    }

    #[test]
    fn synthetic_capture_delivers_moving_pictures() {
        let frames = Arc::new(std::sync::Mutex::new(Vec::<u64>::new()));
        let sink = frames.clone();
        let capture = ScreenCapture::start(
            ShareTarget::Synthetic(1280, 720),
            20,
            Box::new(move |b| {
                assert_eq!((b.width(), b.height()), (1280, 720));
                sink.lock().unwrap().push(crate::video::YuvFrame::from_i420(&b).fingerprint());
            }),
            Box::new(|reason| panic!("ended: {reason}")),
        );
        std::thread::sleep(Duration::from_millis(400));
        drop(capture);
        let seen = frames.lock().unwrap().clone();
        assert!(seen.len() >= 4, "{} frames", seen.len());
        assert!(seen.windows(2).all(|p| p[0] != p[1]), "pattern must move");
    }
}
