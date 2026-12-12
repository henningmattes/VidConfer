//! Synthetic video sources: one worker thread per stream renders a moving pattern plus the
//! participant name directly into I420 (cameras) or NV12 (screen shares), like a decoder would
//! deliver them. Frames are handed to the UI through a single-slot mailbox ("latest frame
//! wins") and recycled through small per-worker pools, so steady state allocates nothing.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use eframe::egui::{self, ColorImage};

use crate::convert;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    /// Three planes, chroma subsampled 2x2 (typical software decoder / WebRTC output).
    I420,
    /// Y plane + interleaved UV plane (typical hardware decoder / D3D11 output).
    Nv12,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamKind {
    Camera,
    Screen,
}

/// Colour matrix of the stream (limited range in both cases).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Matrix {
    Bt601,
    Bt709,
}

#[derive(Clone, Debug)]
pub struct StreamSpec {
    pub index: usize,
    pub kind: StreamKind,
    pub label: String,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub format: PixelFormat,
    pub matrix: Matrix,
    /// Initial chroma (U, V) of the background, so tiles are distinguishable.
    pub tint: (u8, u8),
}

/// A decoded frame in YUV.
pub struct YuvFrame {
    pub format: PixelFormat,
    pub matrix: Matrix,
    pub width: u32,
    pub height: u32,
    pub y: Vec<u8>,
    /// I420: U plane (w/2 x h/2). NV12: interleaved UV plane (w x h/2 bytes).
    pub u: Vec<u8>,
    /// I420: V plane. NV12: empty.
    pub v: Vec<u8>,
    pub seq: u64,
}

impl YuvFrame {
    pub fn new(format: PixelFormat, matrix: Matrix, width: u32, height: u32) -> Self {
        let (w, h) = (width as usize, height as usize);
        let (cw, ch) = (w / 2, h / 2);
        let (u, v) = match format {
            PixelFormat::I420 => (vec![128; cw * ch], vec![128; cw * ch]),
            PixelFormat::Nv12 => (vec![128; cw * 2 * ch], Vec::new()),
        };
        Self { format, matrix, width, height, y: vec![16; w * h], u, v, seq: 0 }
    }

    pub fn byte_len(&self) -> usize {
        self.y.len() + self.u.len() + self.v.len()
    }
}

/// What the workers deliver to the UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Produce {
    Yuv = 0,
    Rgba = 1,
}

#[derive(Default)]
struct Slot {
    yuv: Option<Arc<YuvFrame>>,
    rgba: Option<Arc<ColorImage>>,
}

/// State shared between one worker and the UI.
pub struct StreamShared {
    pub spec: StreamSpec,
    slot: Mutex<Slot>,
    pub enabled: AtomicBool,
    pub produced: AtomicU64,
    /// Frames replaced in the mailbox before the UI picked them up.
    pub overwritten: AtomicU64,
    /// Frames that started more than one period late (worker could not keep up).
    pub late: AtomicU64,
    pub gen_ns: AtomicU64,
    pub convert_ns: AtomicU64,
}

impl StreamShared {
    fn publish_yuv(&self, frame: Arc<YuvFrame>) {
        let old = self.slot.lock().unwrap().yuv.replace(frame);
        if old.is_some() {
            self.overwritten.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn publish_rgba(&self, image: Arc<ColorImage>) {
        let old = self.slot.lock().unwrap().rgba.replace(image);
        if old.is_some() {
            self.overwritten.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn take_yuv(&self) -> Option<Arc<YuvFrame>> {
        self.slot.lock().unwrap().yuv.take()
    }

    pub fn take_rgba(&self) -> Option<Arc<ColorImage>> {
        self.slot.lock().unwrap().rgba.take()
    }

    fn clear(&self) {
        let mut slot = self.slot.lock().unwrap();
        slot.yuv = None;
        slot.rgba = None;
    }
}

/// All synthetic streams and their worker threads.
pub struct VideoHub {
    pub streams: Vec<Arc<StreamShared>>,
    produce: Arc<AtomicU8>,
    /// Whether workers wake the UI after publishing a frame.
    repaint_on_frame: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    handles: Vec<JoinHandle<()>>,
}

impl VideoHub {
    /// Starts one worker thread per stream. `repaint` is poked after every published frame.
    pub fn start(specs: Vec<StreamSpec>, produce: Produce, repaint: Option<egui::Context>) -> Self {
        let produce = Arc::new(AtomicU8::new(produce as u8));
        let repaint_on_frame = Arc::new(AtomicBool::new(true));
        let stop = Arc::new(AtomicBool::new(false));
        let count = specs.len().max(1);
        let mut streams = Vec::new();
        let mut handles = Vec::new();
        for spec in specs {
            let shared = Arc::new(StreamShared {
                slot: Mutex::new(Slot::default()),
                enabled: AtomicBool::new(true),
                produced: AtomicU64::new(0),
                overwritten: AtomicU64::new(0),
                late: AtomicU64::new(0),
                gen_ns: AtomicU64::new(0),
                convert_ns: AtomicU64::new(0),
                spec,
            });
            // Spread the streams over the frame period: remote senders are not synchronised.
            let phase = Duration::from_secs_f64(
                shared.spec.index as f64 / count as f64 / shared.spec.fps.max(1.0),
            );
            let (s, p, st) = (shared.clone(), produce.clone(), stop.clone());
            let r = repaint.clone().map(|ctx| (ctx, repaint_on_frame.clone()));
            let handle = std::thread::Builder::new()
                .name(format!("synth-{}", shared.spec.index))
                .spawn(move || worker(s, p, st, r, phase))
                .expect("spawn synthetic source");
            streams.push(shared);
            handles.push(handle);
        }
        Self { streams, produce, repaint_on_frame, stop, handles }
    }

    pub fn set_repaint(&self, on: bool) {
        self.repaint_on_frame.store(on, Ordering::Relaxed);
    }

    pub fn set_produce(&self, produce: Produce) {
        if self.produce.swap(produce as u8, Ordering::Relaxed) != produce as u8 {
            for s in &self.streams {
                s.clear();
            }
        }
    }

    pub fn totals(&self) -> HubTotals {
        let mut t = HubTotals::default();
        for s in &self.streams {
            t.produced += s.produced.load(Ordering::Relaxed);
            t.overwritten += s.overwritten.load(Ordering::Relaxed);
            t.late += s.late.load(Ordering::Relaxed);
            t.gen_ns += s.gen_ns.load(Ordering::Relaxed);
            t.convert_ns += s.convert_ns.load(Ordering::Relaxed);
        }
        t
    }
}

impl Drop for VideoHub {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for h in self.handles.drain(..) {
            let _ = h.join();
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct HubTotals {
    pub produced: u64,
    pub overwritten: u64,
    pub late: u64,
    pub gen_ns: u64,
    pub convert_ns: u64,
}

/// Takes a buffer that nobody else references any more, or allocates a new one.
fn acquire<T>(pool: &mut Vec<Arc<T>>, make: impl FnOnce() -> T) -> Arc<T> {
    match pool.iter().position(|a| Arc::strong_count(a) == 1) {
        Some(i) => pool.swap_remove(i),
        None => Arc::new(make()),
    }
}

fn recycle<T>(pool: &mut Vec<Arc<T>>, item: &Arc<T>) {
    if pool.len() < 4 {
        pool.push(item.clone());
    }
}

fn worker(
    shared: Arc<StreamShared>,
    produce: Arc<AtomicU8>,
    stop: Arc<AtomicBool>,
    repaint: Option<(egui::Context, Arc<AtomicBool>)>,
    phase: Duration,
) {
    let spec = shared.spec.clone();
    let period = Duration::from_secs_f64(1.0 / spec.fps.max(0.1));
    let mut painter = Painter::new(&spec);
    let mut yuv_pool: Vec<Arc<YuvFrame>> = Vec::new();
    let mut rgba_pool: Vec<Arc<ColorImage>> = Vec::new();
    let mut next = Instant::now() + phase;
    let mut n: u64 = 0;
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if next > now {
            // Sleep in short slices so shutdown stays responsive.
            std::thread::sleep((next - now).min(Duration::from_millis(50)));
            continue;
        }
        if now > next + period {
            shared.late.fetch_add(1, Ordering::Relaxed);
            next = now;
        }
        next += period;
        if !shared.enabled.load(Ordering::Relaxed) {
            continue;
        }

        let t0 = Instant::now();
        let mut frame = acquire(&mut yuv_pool, || {
            YuvFrame::new(spec.format, spec.matrix, spec.width, spec.height)
        });
        {
            let f = Arc::get_mut(&mut frame).expect("pooled frame is unique");
            painter.paint(f, n);
            f.seq = n;
        }
        let t1 = Instant::now();
        shared.gen_ns.fetch_add((t1 - t0).as_nanos() as u64, Ordering::Relaxed);

        // The pool keeps one reference; the buffer becomes reusable once the UI dropped its copy.
        recycle(&mut yuv_pool, &frame);
        if produce.load(Ordering::Relaxed) == Produce::Rgba as u8 {
            let mut image = acquire(&mut rgba_pool, || {
                ColorImage::filled(
                    [spec.width as usize, spec.height as usize],
                    egui::Color32::BLACK,
                )
            });
            convert::yuv_to_rgba(&frame, Arc::get_mut(&mut image).expect("pooled image is unique"));
            shared.convert_ns.fetch_add(t1.elapsed().as_nanos() as u64, Ordering::Relaxed);
            recycle(&mut rgba_pool, &image);
            shared.publish_rgba(image);
        } else {
            shared.publish_yuv(frame);
        }

        shared.produced.fetch_add(1, Ordering::Relaxed);
        n += 1;
        if let Some((ctx, on)) = &repaint
            && on.load(Ordering::Relaxed)
        {
            ctx.request_repaint();
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Pattern rendering

/// Renders the moving test pattern of one stream.
struct Painter {
    spec: StreamSpec,
    /// Pre-rendered name label (1 = ink), `label_w` x `label_h`.
    label: Vec<u8>,
    label_w: usize,
    label_h: usize,
    /// Static "desktop" for screen shares (Y and interleaved UV), copied every frame.
    static_y: Vec<u8>,
    static_uv: Vec<u8>,
}

impl Painter {
    fn new(spec: &StreamSpec) -> Self {
        let scale = if spec.kind == StreamKind::Screen { 3 } else { 2 };
        let (label, label_w, label_h) = render_text(&spec.label, scale);
        let mut p = Self {
            spec: spec.clone(),
            label,
            label_w,
            label_h,
            static_y: Vec::new(),
            static_uv: Vec::new(),
        };
        if spec.kind == StreamKind::Screen {
            p.build_desktop();
        }
        p
    }

    fn paint(&mut self, f: &mut YuvFrame, n: u64) {
        match self.spec.kind {
            StreamKind::Camera => self.paint_camera(f, n),
            StreamKind::Screen => self.paint_screen(f, n),
        }
    }

    fn paint_camera(&self, f: &mut YuvFrame, n: u64) {
        let (w, h) = (f.width as usize, f.height as usize);
        let t = n as usize;
        // Luma: vertical gradient + moving diagonal stripes.
        for (y, row) in f.y.chunks_exact_mut(w).enumerate() {
            let base = 70 + (y * 60 / h) as u8;
            let shift = y + t * 3;
            for (x, px) in row.iter_mut().enumerate() {
                let stripe = (((x + shift) >> 5) & 1) as u8;
                *px = base + stripe * 22;
            }
        }
        // Chroma: per-participant tint with a slow horizontal drift.
        let (tu, tv) = self.spec.tint;
        let (cw, ch) = (w / 2, h / 2);
        let drift = ((t / 2) % 32) as u8;
        match f.format {
            PixelFormat::I420 => {
                for y in 0..ch {
                    let urow = &mut f.u[y * cw..(y + 1) * cw];
                    for (x, px) in urow.iter_mut().enumerate() {
                        *px = tu.wrapping_add(((x * 24 / cw) as u8).wrapping_sub(drift / 2));
                    }
                    f.v[y * cw..(y + 1) * cw].fill(tv);
                }
            }
            PixelFormat::Nv12 => {
                for y in 0..ch {
                    let row = &mut f.u[y * cw * 2..(y + 1) * cw * 2];
                    for (x, px) in row.chunks_exact_mut(2).enumerate() {
                        px[0] = tu.wrapping_add(((x * 24 / cw) as u8).wrapping_sub(drift / 2));
                        px[1] = tv;
                    }
                }
            }
        }
        // A bouncing "head" (bright disc, skin-ish chroma).
        let phase = self.spec.index as f32 * 0.7;
        let tf = n as f32 / self.spec.fps as f32;
        let cx = (w as f32 * (0.5 + 0.28 * (tf * 0.9 + phase).sin())) as i32;
        let cy = (h as f32 * (0.45 + 0.18 * (tf * 1.3 + phase).cos())) as i32;
        let r = (h as i32) / 6;
        fill_disc(f, cx, cy, r, 175, (110, 150));
        // Name label bottom-left on a dark plate, frame counter top-right.
        let margin = 12;
        let plate_h = self.label_h + 8;
        fill_rect_y(f, margin, h - margin - plate_h, self.label_w + 12, plate_h, 28);
        stamp(f, &self.label, self.label_w, self.label_h, margin + 6, h - margin - plate_h + 4, 235);
        let (counter, cw2, ch2) = render_text(&format!("#{:05}", n % 100_000), 1);
        fill_rect_y(f, w - cw2 - 16, 8, cw2 + 8, ch2 + 6, 30);
        stamp(f, &counter, cw2, ch2, w - cw2 - 12, 11, 220);
    }

    fn build_desktop(&mut self) {
        let (w, h) = (self.spec.width as usize, self.spec.height as usize);
        let mut y = vec![0u8; w * h];
        let mut uv = vec![128u8; w * (h / 2)];
        // Desktop background with a soft gradient.
        for (row_i, row) in y.chunks_exact_mut(w).enumerate() {
            row.fill(40 + (row_i * 30 / h) as u8);
        }
        let (tu, tv) = self.spec.tint;
        for px in uv.chunks_exact_mut(2) {
            px[0] = tu;
            px[1] = tv;
        }
        // Taskbar.
        rect_planes(&mut y, &mut uv, w, 0, h - 48, w, 48, 30, (128, 128));
        // Presentation window with title bar and "text" lines.
        let (wx, wy, ww, wh) = (w / 12, h / 12, w * 10 / 12, h * 9 / 12);
        rect_planes(&mut y, &mut uv, w, wx, wy, ww, wh, 225, (128, 128));
        rect_planes(&mut y, &mut uv, w, wx, wy, ww, 40, 90, (150, 110));
        for line in 0..14 {
            let ly = wy + 110 + line * 46;
            let lw = ww * (55 + (line * 37) % 40) / 100 - 80;
            if ly + 14 < wy + wh {
                rect_planes(&mut y, &mut uv, w, wx + 60, ly, lw, 14, 120, (128, 128));
            }
        }
        // Window title text.
        let (title, tw, th) = render_text("VidConfer Prototyp - Bildschirmfreigabe 1920x1080", 2);
        for yy in 0..th {
            for xx in 0..tw {
                if title[yy * tw + xx] != 0 {
                    y[(wy + 12 + yy) * w + wx + 16 + xx] = 240;
                }
            }
        }
        self.static_y = y;
        self.static_uv = uv;
    }

    fn paint_screen(&self, f: &mut YuvFrame, n: u64) {
        let (w, h) = (f.width as usize, f.height as usize);
        f.y.copy_from_slice(&self.static_y);
        f.u.copy_from_slice(&self.static_uv);
        // A chart bar that grows, a moving highlight box and a mouse cursor.
        let (wx, wy, ww) = (w / 12, h / 12, w * 10 / 12);
        let bar = ((n % 150) as usize * (ww - 200)) / 150;
        rect_planes(&mut f.y, &mut f.u, w, wx + 60, wy + 760, bar.max(2), 40, 110, (90, 170));
        let hx = wx + 60 + ((n * 9) as usize % (ww - 400));
        rect_planes(&mut f.y, &mut f.u, w, hx, wy + 300, 300, 160, 160, (60, 120));
        let cx = (w as f32 * (0.5 + 0.35 * (n as f32 * 0.05).sin())) as usize;
        let cy = (h as f32 * (0.5 + 0.3 * (n as f32 * 0.037).cos())) as usize;
        fill_rect_y(f, cx.min(w - 20), cy.min(h - 30), 14, 22, 250);
        // Label with the sharer's name bottom-left above the taskbar.
        let plate_h = self.label_h + 12;
        fill_rect_y(f, 24, h - 60 - plate_h, self.label_w + 16, plate_h, 25);
        stamp(f, &self.label, self.label_w, self.label_h, 32, h - 60 - plate_h + 6, 235);
        let (counter, tw, th) = render_text(&format!("Bild {:05}", n % 100_000), 2);
        fill_rect_y(f, w - tw - 40, 16, tw + 16, th + 12, 25);
        stamp(f, &counter, tw, th, w - tw - 32, 22, 230);
    }
}

/// Writes luma and chroma of a rectangle into separate Y and interleaved UV planes.
#[allow(clippy::too_many_arguments)]
fn rect_planes(
    y: &mut [u8],
    uv: &mut [u8],
    w: usize,
    x0: usize,
    y0: usize,
    rw: usize,
    rh: usize,
    luma: u8,
    (cu, cv): (u8, u8),
) {
    let h = y.len() / w;
    let x1 = (x0 + rw).min(w);
    let y1 = (y0 + rh).min(h);
    for yy in y0..y1 {
        y[yy * w + x0..yy * w + x1].fill(luma);
    }
    for yy in (y0 / 2)..(y1 / 2) {
        let row = &mut uv[yy * w..(yy + 1) * w];
        for x in (x0 / 2)..(x1 / 2) {
            row[x * 2] = cu;
            row[x * 2 + 1] = cv;
        }
    }
}

fn fill_rect_y(f: &mut YuvFrame, x0: usize, y0: usize, rw: usize, rh: usize, luma: u8) {
    let (w, h) = (f.width as usize, f.height as usize);
    let x1 = (x0 + rw).min(w);
    let y1 = (y0 + rh).min(h);
    for yy in y0..y1 {
        f.y[yy * w + x0..yy * w + x1].fill(luma);
    }
}

fn fill_disc(f: &mut YuvFrame, cx: i32, cy: i32, r: i32, luma: u8, (cu, cv): (u8, u8)) {
    let (w, h) = (f.width as i32, f.height as i32);
    for y in (cy - r).max(0)..(cy + r).min(h) {
        let dy = y - cy;
        let half = (((r * r - dy * dy) as f32).sqrt()) as i32;
        let (x0, x1) = ((cx - half).max(0), (cx + half).min(w));
        if x0 < x1 {
            let row = (y * w) as usize;
            f.y[row + x0 as usize..row + x1 as usize].fill(luma);
        }
    }
    let (cw, ch) = (w / 2, h / 2);
    let (ccx, ccy, cr) = (cx / 2, cy / 2, r / 2);
    for y in (ccy - cr).max(0)..(ccy + cr).min(ch) {
        let dy = y - ccy;
        let half = (((cr * cr - dy * dy) as f32).sqrt()) as i32;
        let (x0, x1) = ((ccx - half).max(0), (ccx + half).min(cw));
        for x in x0..x1 {
            match f.format {
                PixelFormat::I420 => {
                    f.u[(y * cw + x) as usize] = cu;
                    f.v[(y * cw + x) as usize] = cv;
                }
                PixelFormat::Nv12 => {
                    f.u[(y * cw * 2 + x * 2) as usize] = cu;
                    f.u[(y * cw * 2 + x * 2 + 1) as usize] = cv;
                }
            }
        }
    }
}

/// Copies an ink mask into the Y plane.
fn stamp(f: &mut YuvFrame, mask: &[u8], mw: usize, mh: usize, x0: usize, y0: usize, luma: u8) {
    let (w, h) = (f.width as usize, f.height as usize);
    for yy in 0..mh.min(h.saturating_sub(y0)) {
        let row = (y0 + yy) * w;
        for xx in 0..mw.min(w.saturating_sub(x0)) {
            if mask[yy * mw + xx] != 0 {
                f.y[row + x0 + xx] = luma;
            }
        }
    }
}

/// Renders `text` with the 8x8 bitmap font at an integer scale. Returns (mask, width, height).
pub fn render_text(text: &str, scale: usize) -> (Vec<u8>, usize, usize) {
    let glyphs: Vec<[u8; 8]> = text.chars().map(glyph).collect();
    let (w, h) = (glyphs.len().max(1) * 8 * scale, 8 * scale);
    let mut mask = vec![0u8; w * h];
    for (i, g) in glyphs.iter().enumerate() {
        for (gy, bits) in g.iter().enumerate() {
            for gx in 0..8 {
                if bits & (1 << gx) != 0 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            let x = i * 8 * scale + gx * scale + sx;
                            let y = gy * scale + sy;
                            mask[y * w + x] = 1;
                        }
                    }
                }
            }
        }
    }
    (mask, w, h)
}

fn glyph(c: char) -> [u8; 8] {
    let code = c as u32;
    if code < 128 {
        font8x8::legacy::BASIC_LEGACY[code as usize]
    } else if (0xA0..=0xFF).contains(&code) {
        font8x8::legacy::LATIN_LEGACY[(code - 0xA0) as usize]
    } else {
        font8x8::legacy::BASIC_LEGACY[b'?' as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pattern_fills_planes_in_both_formats() {
        for (format, kind, w, h) in [
            (PixelFormat::I420, StreamKind::Camera, 640, 360),
            (PixelFormat::Nv12, StreamKind::Screen, 1920, 1080),
        ] {
            let spec = StreamSpec {
                index: 3,
                kind,
                label: "Jürgen Öztürk".into(),
                width: w,
                height: h,
                fps: 15.0,
                format,
                matrix: Matrix::Bt601,
                tint: (100, 160),
            };
            let mut p = Painter::new(&spec);
            let mut f = YuvFrame::new(format, spec.matrix, w, h);
            p.paint(&mut f, 7);
            assert!(f.y.iter().any(|&v| v == 235), "label ink present");
            assert_eq!(f.byte_len(), (w * h * 3 / 2) as usize);
        }
    }

    #[test]
    fn pool_reuses_unreferenced_buffers() {
        let mut pool: Vec<Arc<u32>> = Vec::new();
        let a = acquire(&mut pool, || 1);
        recycle(&mut pool, &a);
        drop(a);
        let b = acquire(&mut pool, || 2);
        assert_eq!(*b, 1, "buffer was reused");
    }
}
