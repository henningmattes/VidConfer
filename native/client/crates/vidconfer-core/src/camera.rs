//! Camera capture with Windows Media Foundation (source reader, NV12 output).
//!
//! A dedicated thread opens the device, picks the native format closest to the wanted size
//! and frame rate, lets the source reader decode/convert to NV12 and hands every frame to a
//! callback. Dropping [`CameraCapture`] stops the thread and releases the device.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

/// A camera as Media Foundation lists it. `id` is the symbolic link, stable across restarts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraDevice {
    pub id: String,
    pub name: String,
}

/// One NV12 frame borrowed from the capture thread.
pub struct Nv12Frame<'a> {
    pub width: u32,
    pub height: u32,
    pub y: &'a [u8],
    pub stride_y: u32,
    pub uv: &'a [u8],
    pub stride_uv: u32,
}

pub type FrameCallback = Box<dyn FnMut(&Nv12Frame<'_>) + Send>;
pub type ErrorCallback = Box<dyn FnOnce(String) + Send>;

pub struct CameraCapture {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl CameraCapture {
    /// Starts capturing from `device` (or the first camera). Errors after the start, such as
    /// a missing or busy device, are reported once through `on_error`.
    pub fn start(
        device: Option<String>,
        want: (u32, u32, u32),
        on_frame: FrameCallback,
        on_error: ErrorCallback,
    ) -> CameraCapture {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::Builder::new()
            .name("vidconfer-camera".into())
            .spawn(move || {
                if let Err(error) = imp::run(device.as_deref(), want, &flag, on_frame) {
                    if !flag.load(Ordering::Relaxed) {
                        on_error(error);
                    }
                }
            })
            .ok();
        CameraCapture { stop, thread }
    }
}

impl Drop for CameraCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The cameras of this computer, in Media Foundation order.
pub fn list_cameras() -> Vec<CameraDevice> {
    imp::list().unwrap_or_default()
}

#[cfg(windows)]
mod imp {
    use std::sync::atomic::{AtomicBool, Ordering};

    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize};
    use windows::core::{GUID, Interface, PWSTR};

    use super::{CameraDevice, FrameCallback, Nv12Frame};

    const FIRST_VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    // MF_SOURCE_READERF_ENDOFSTREAM | MF_SOURCE_READERF_ERROR
    const END_OF_STREAM: u32 = 0x2;
    const STREAM_ERROR: u32 = 0x1;

    /// COM and Media Foundation for the lifetime of the guard (per thread).
    struct MfGuard;

    impl MfGuard {
        fn new() -> Result<MfGuard, String> {
            unsafe {
                CoInitializeEx(None, COINIT_MULTITHREADED).ok().map_err(|e| e.message())?;
                if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) {
                    CoUninitialize();
                    return Err(e.message());
                }
            }
            Ok(MfGuard)
        }
    }

    impl Drop for MfGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = MFShutdown();
                CoUninitialize();
            }
        }
    }

    fn string(activate: &IMFActivate, key: &GUID) -> String {
        unsafe {
            let mut value = PWSTR::null();
            let mut length = 0u32;
            if activate.GetAllocatedString(key, &mut value, &mut length).is_err() || value.is_null() {
                return String::new();
            }
            let text = value.to_string().unwrap_or_default();
            CoTaskMemFree(Some(value.0 as *const _));
            text
        }
    }

    fn devices() -> Result<Vec<IMFActivate>, String> {
        unsafe {
            let mut attributes: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attributes, 1).map_err(|e| e.message())?;
            let attributes = attributes.ok_or("MFCreateAttributes")?;
            attributes
                .SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)
                .map_err(|e| e.message())?;
            let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut count = 0u32;
            MFEnumDeviceSources(&attributes, &mut list, &mut count).map_err(|e| e.message())?;
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                if let Some(activate) = (*list.add(i)).take() {
                    out.push(activate);
                }
            }
            if !list.is_null() {
                CoTaskMemFree(Some(list as *const _));
            }
            Ok(out)
        }
    }

    pub fn list() -> Result<Vec<CameraDevice>, String> {
        let _mf = MfGuard::new()?;
        Ok(devices()?
            .iter()
            .map(|a| CameraDevice {
                id: string(a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK),
                name: string(a, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME),
            })
            .collect())
    }

    /// Picks the native type closest to `want` (size first, then frame rate >= wanted).
    fn choose_native(reader: &IMFSourceReader, want: (u32, u32, u32)) -> Option<IMFMediaType> {
        let mut best: Option<(u64, IMFMediaType)> = None;
        for index in 0..512 {
            let Ok(media) = (unsafe { reader.GetNativeMediaType(FIRST_VIDEO, index) }) else { break };
            let Ok(size) = (unsafe { media.GetUINT64(&MF_MT_FRAME_SIZE) }) else { continue };
            let (w, h) = ((size >> 32) as u32, size as u32);
            let rate = unsafe { media.GetUINT64(&MF_MT_FRAME_RATE) }.unwrap_or(30u64 << 32 | 1);
            let fps = (rate >> 32) as f64 / (rate as u32).max(1) as f64;
            if w == 0 || h == 0 {
                continue;
            }
            // Prefer sizes at least as large as wanted (smallest such), then the closest.
            let area = (w * h) as i64;
            let target = (want.0 * want.1) as i64;
            let size_cost = if area >= target { (area - target) as u64 } else { 10_000_000 + (target - area) as u64 };
            let fps_cost = if fps + 0.5 >= want.2 as f64 { 0 } else { 5_000_000 };
            // Uncompressed formats need no decoder; prefer them slightly.
            let subtype = unsafe { media.GetGUID(&MF_MT_SUBTYPE) }.unwrap_or_default();
            let format_cost = if subtype == MFVideoFormat_MJPG { 1000 } else { 0 };
            let cost = size_cost + fps_cost + format_cost;
            if best.as_ref().is_none_or(|(c, _)| cost < *c) {
                best = Some((cost, media));
            }
        }
        best.map(|(_, m)| m)
    }

    pub fn run(
        device: Option<&str>,
        want: (u32, u32, u32),
        stop: &AtomicBool,
        mut on_frame: FrameCallback,
    ) -> Result<(), String> {
        let _mf = MfGuard::new()?;
        let all = devices()?;
        let activate = match device {
            Some(id) => all
                .iter()
                .find(|a| string(a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK) == id)
                .or(all.first()),
            None => all.first(),
        }
        .ok_or("Es wurde keine Kamera gefunden.")?;
        let source: IMFMediaSource =
            unsafe { activate.ActivateObject() }.map_err(|_| "Die Kamera ist belegt oder nicht verfügbar.".to_owned())?;
        let result = read(&source, want, stop, &mut on_frame);
        unsafe {
            let _ = source.Shutdown();
            let _ = activate.ShutdownObject();
        }
        result
    }

    fn read(
        source: &IMFMediaSource,
        want: (u32, u32, u32),
        stop: &AtomicBool,
        on_frame: &mut FrameCallback,
    ) -> Result<(), String> {
        let unavailable = |_| "Die Kamera ist belegt oder nicht verfügbar.".to_owned();
        let reader = unsafe {
            let mut attributes: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attributes, 2).map_err(|e| e.message())?;
            let attributes = attributes.ok_or("MFCreateAttributes")?;
            // Decoding (MJPG) and colour conversion to NV12 inside the source reader.
            attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1).map_err(|e| e.message())?;
            attributes.SetUINT32(&MF_READWRITE_DISABLE_CONVERTERS, 0).map_err(|e| e.message())?;
            MFCreateSourceReaderFromMediaSource(source, &attributes).map_err(unavailable)?
        };
        unsafe {
            let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
            reader.SetStreamSelection(FIRST_VIDEO, true).map_err(unavailable)?;
            if let Some(native) = choose_native(&reader, want) {
                let _ = reader.SetCurrentMediaType(FIRST_VIDEO, None, &native);
            }
            let output = MFCreateMediaType().map_err(|e| e.message())?;
            output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| e.message())?;
            output.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12).map_err(|e| e.message())?;
            reader
                .SetCurrentMediaType(FIRST_VIDEO, None, &output)
                .map_err(|_| "Das Kameraformat wird nicht unterstützt.".to_owned())?;
        }
        let current = unsafe { reader.GetCurrentMediaType(FIRST_VIDEO) }.map_err(|e| e.message())?;
        let size = unsafe { current.GetUINT64(&MF_MT_FRAME_SIZE) }.map_err(|e| e.message())?;
        let (width, height) = ((size >> 32) as u32, size as u32);
        // NV12 rows may be padded; the default stride describes contiguous buffers.
        let default_stride =
            unsafe { current.GetUINT32(&MF_MT_DEFAULT_STRIDE) }.map(|s| s as i32).unwrap_or(width as i32);
        let mut failures = 0;
        while !stop.load(Ordering::Relaxed) {
            let mut flags = 0u32;
            let mut sample: Option<IMFSample> = None;
            let read = unsafe {
                reader.ReadSample(FIRST_VIDEO, 0, None, Some(&mut flags), None, Some(&mut sample))
            };
            if read.is_err() || flags & STREAM_ERROR != 0 {
                failures += 1;
                if failures > 20 {
                    return Err("Die Kamera liefert keine Bilder mehr.".into());
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
                continue;
            }
            if flags & END_OF_STREAM != 0 {
                return Err("Die Kamera wurde getrennt.".into());
            }
            let Some(sample) = sample else { continue };
            failures = 0;
            let Ok(buffer) = (unsafe { sample.ConvertToContiguousBuffer() }) else { continue };
            deliver(&buffer, width, height, default_stride, on_frame);
        }
        Ok(())
    }

    fn deliver(buffer: &IMFMediaBuffer, width: u32, height: u32, default_stride: i32, on_frame: &mut FrameCallback) {
        let (w, h) = (width as usize, height as usize);
        unsafe {
            if let Ok(two_d) = buffer.cast::<IMF2DBuffer>() {
                let mut scan0: *mut u8 = std::ptr::null_mut();
                let mut pitch = 0i32;
                if two_d.Lock2D(&mut scan0, &mut pitch).is_ok() {
                    if pitch > 0 && !scan0.is_null() {
                        let stride = pitch as usize;
                        let y = std::slice::from_raw_parts(scan0, stride * h);
                        let uv = std::slice::from_raw_parts(scan0.add(stride * h), stride * h.div_ceil(2));
                        on_frame(&Nv12Frame { width, height, y, stride_y: pitch as u32, uv, stride_uv: pitch as u32 });
                    }
                    let _ = two_d.Unlock2D();
                    return;
                }
            }
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut length = 0u32;
            if buffer.Lock(&mut data, None, Some(&mut length)).is_ok() {
                let stride = default_stride.unsigned_abs() as usize;
                let stride = if stride >= w { stride } else { w };
                let needed = stride * h + stride * h.div_ceil(2);
                if !data.is_null() && length as usize >= needed {
                    let y = std::slice::from_raw_parts(data, stride * h);
                    let uv = std::slice::from_raw_parts(data.add(stride * h), stride * h.div_ceil(2));
                    on_frame(&Nv12Frame { width, height, y, stride_y: stride as u32, uv, stride_uv: stride as u32 });
                }
                let _ = buffer.Unlock();
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::sync::atomic::AtomicBool;

    use super::{CameraDevice, FrameCallback};

    pub fn list() -> Result<Vec<CameraDevice>, String> {
        Ok(Vec::new())
    }

    pub fn run(_: Option<&str>, _: (u32, u32, u32), _: &AtomicBool, _: FrameCallback) -> Result<(), String> {
        Err("Kameras werden nur unter Windows unterstützt.".into())
    }
}
