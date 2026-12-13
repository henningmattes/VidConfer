//! Background replacement on this device, like the web app (`camera.ts`, `compositor.ts`,
//! `matte.ts`, `segmentation.worker.ts`): "Nicht ersetzen", a blurred background, a colour or
//! an own picture.
//!
//! [`Background`] holds the user's choice and the segmentation model; its
//! [`processor_factory`](Background::processor_factory) plugs a [`BackgroundProcessor`] into
//! the camera pipeline (`media.rs`), where only the processor's output reaches WebRTC and the
//! self view. The privacy rules of the web app:
//!
//! - Only the explicit choice "Nicht ersetzen" passes the camera picture through.
//! - With any replacement, a frame is either composed (person over the chosen background) or
//!   a neutral placeholder. While the model loads, after it failed, or right after switching
//!   to a replacement before the first composed frame, the placeholder is sent ("never show
//!   the room while the model is loading").
//! - The choice is read for every frame and composed frames carry the generation of the
//!   choice they were made for, so switching (also between two replacements) never lets a
//!   single raw or stale frame through.
//! - Errors never turn replacement off; the interface offers "Nicht ersetzen" instead.
//!
//! Composition runs on a worker thread per camera (one frame in flight), so the capture
//! thread is never blocked; frames that arrive while the worker is busy are dropped.

pub mod compositor;
pub mod matte;
pub mod model;
pub mod picture;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use libwebrtc::prelude::{I420Buffer, VideoBuffer};

use crate::media::{FrameProcessor, ProcessorFactory};
use picture::{Rgb, Yuv};

/// The background colours of the web app (App.vue), Salbei is its default.
pub const COLORS: [(&str, [u8; 3]); 5] = [
    ("Salbei", [0xd9, 0xe4, 0xd9]),
    ("Sand", [0xe6, 0xd9, 0xc5]),
    ("Himmel", [0xb9, 0xcf, 0xdf]),
    ("Nacht", [0x26, 0x3e, 0x47]),
    ("Lavendel", [0xd9, 0xcb, 0xdc]),
];
/// The placeholder of `camera.ts` ("Geschützte Kamera" on #183735).
pub const PLACEHOLDER: [u8; 3] = [0x18, 0x37, 0x35];

pub const TEXT_NONE: &str = "Hintergrund wird nicht ersetzt: Andere sehen deinen echten Hintergrund.";
pub const TEXT_LOADING: &str = "Hintergrundschutz wird vorbereitet …";
pub const TEXT_REPLACED: &str = "Hintergrund wird auf diesem Gerät ersetzt.";
pub const TEXT_BLURRED: &str = "Hintergrund wird auf diesem Gerät weichgezeichnet.";
pub const TEXT_FAILED: &str =
    "Der Hintergrundschutz konnte nicht gestartet werden. Andere sehen nur einen Platzhalter, bis du „Nicht ersetzen“ wählst.";
pub const TEXT_STOPPED: &str =
    "Der Hintergrundschutz wurde angehalten. Die Kamera bleibt geschützt: Andere sehen nur einen Platzhalter.";

/// What the user chose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackgroundChoice {
    /// The explicit choice to send the real background.
    None,
    Blur,
    Color([u8; 3]),
    Image(PathBuf),
}

impl Default for BackgroundChoice {
    /// The web app's default for a new camera: replacement with "Salbei".
    fn default() -> Self {
        BackgroundChoice::Color(COLORS[0].1)
    }
}

impl BackgroundChoice {
    /// `none`, `blur`, `color:#rrggbb` (or `#rrggbb`) or `image:PATH`.
    pub fn parse(spec: &str) -> Result<BackgroundChoice, String> {
        let spec = spec.trim();
        let hex = |s: &str| -> Option<[u8; 3]> {
            let s = s.strip_prefix('#')?;
            if s.len() != 6 || !s.chars().all(|c| c.is_ascii_hexdigit()) {
                return None;
            }
            let v = u32::from_str_radix(s, 16).ok()?;
            Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
        };
        match spec {
            "none" => Ok(BackgroundChoice::None),
            "blur" => Ok(BackgroundChoice::Blur),
            _ => {
                if let Some(path) = spec.strip_prefix("image:").filter(|p| !p.is_empty()) {
                    return Ok(BackgroundChoice::Image(PathBuf::from(path)));
                }
                let colour = spec.strip_prefix("color:").unwrap_or(spec);
                hex(colour).map(BackgroundChoice::Color).ok_or_else(|| {
                    format!("unknown background {spec:?} (none | blur | color:#rrggbb | image:PATH)")
                })
            }
        }
    }

    pub fn spec(&self) -> String {
        match self {
            BackgroundChoice::None => "none".into(),
            BackgroundChoice::Blur => "blur".into(),
            BackgroundChoice::Color([r, g, b]) => format!("color:#{r:02x}{g:02x}{b:02x}"),
            BackgroundChoice::Image(path) => format!("image:{}", path.display()),
        }
    }

    pub fn replaces(&self) -> bool {
        *self != BackgroundChoice::None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundState {
    /// "Nicht ersetzen": the camera is sent as captured.
    Off,
    Loading,
    Ready,
    Error,
}

/// For the interface.
#[derive(Debug, Clone)]
pub struct BackgroundStatus {
    pub choice: BackgroundChoice,
    pub state: BackgroundState,
    pub message: String,
    /// An own picture is being loaded.
    pub loading_image: bool,
}

/// Counters for diagnostics and the interop checks (milliseconds since the `Background`
/// was created; 0 = not yet).
#[derive(Default)]
pub struct BackgroundStats {
    pub raw_frames: AtomicU64,
    pub placeholder_frames: AtomicU64,
    pub composed_frames: AtomicU64,
    pub dropped_frames: AtomicU64,
    pub model_ready_ms: AtomicU64,
    pub first_composed_ms: AtomicU64,
    pub model_load_ms: AtomicU64,
    /// Sums in microseconds, divided by `composed_frames` / `model_runs` for averages.
    pub inference_us: AtomicU64,
    pub model_runs: AtomicU64,
    pub compose_us: AtomicU64,
}

/// The segmentation model as the processor sees it (the real one or a test double).
pub trait Infer: Send + Sync {
    fn infer(&self, values: &[f32], probabilities: &mut [f32]) -> Result<(), String>;
}

impl Infer for model::Model {
    fn infer(&self, values: &[f32], probabilities: &mut [f32]) -> Result<(), String> {
        model::Model::infer(self, values, probabilities)
    }
}

pub type Loader = Arc<dyn Fn() -> Result<Arc<dyn Infer>, String> + Send + Sync>;

#[derive(Clone)]
pub struct BackgroundOptions {
    /// Loads (and verifies) the model; the embedded model by default.
    pub loader: Loader,
    /// Diagnostics: hold the model back this long, to make the loading phase observable.
    pub model_delay: Duration,
}

impl Default for BackgroundOptions {
    fn default() -> Self {
        BackgroundOptions {
            loader: Arc::new(|| model::Model::load().map(|m| Arc::new(m) as Arc<dyn Infer>)),
            model_delay: Duration::ZERO,
        }
    }
}

enum ModelSlot {
    Idle,
    Loading,
    Ready(Arc<dyn Infer>),
    Failed,
}

/// What the background is replaced with, captured for one frame.
#[derive(Clone)]
enum Backdrop {
    Blur,
    Color([u8; 3]),
    Image(Arc<Rgb>),
}

struct Inner {
    choice: BackgroundChoice,
    /// The decoded picture of `BackgroundChoice::Image`.
    image: Option<Arc<Rgb>>,
    /// Changes with every choice; composed frames of an older generation are discarded.
    generation: u64,
    model: ModelSlot,
    /// The worker failed on a frame (the browser's "fault"); cleared by a new choice.
    fault: bool,
    /// One-shot message for the interface, e.g. a picture that could not be loaded.
    notice: Option<String>,
    /// Own pictures being loaded (the newest request wins).
    image_request: u64,
    loading_image: bool,
}

pub struct Background {
    inner: Mutex<Inner>,
    options: BackgroundOptions,
    started: Instant,
    /// Wall clock at creation (milliseconds since 1970), to relate the stats to other clocks.
    created_epoch_ms: u64,
    pub stats: BackgroundStats,
    /// Called when the status changes (the interface repaints).
    on_change: Mutex<Option<crate::Repaint>>,
}

impl Background {
    pub fn new(choice: BackgroundChoice) -> Arc<Background> {
        Self::with_options(choice, BackgroundOptions::default())
    }

    /// An own picture in `choice` is loaded in the background; until it is there, the
    /// default colour is used.
    pub fn with_options(choice: BackgroundChoice, options: BackgroundOptions) -> Arc<Background> {
        let background = Arc::new(Background {
            inner: Mutex::new(Inner {
                choice: BackgroundChoice::default(),
                image: None,
                generation: 1,
                model: ModelSlot::Idle,
                fault: false,
                notice: None,
                image_request: 0,
                loading_image: false,
            }),
            options,
            started: Instant::now(),
            created_epoch_ms: (crate::media::now_us() / 1000) as u64,
            stats: BackgroundStats::default(),
            on_change: Mutex::new(None),
        });
        background.set_choice(choice);
        background
    }

    pub fn set_on_change(&self, callback: crate::Repaint) {
        *self.on_change.lock().unwrap() = Some(callback);
    }

    fn changed(&self) {
        if let Some(callback) = self.on_change.lock().unwrap().clone() {
            callback();
        }
    }

    fn elapsed_ms(&self) -> u64 {
        (self.started.elapsed().as_millis() as u64).max(1)
    }

    /// The user's choice. Replacements take effect at once (the next frame is composed or a
    /// placeholder); an own picture takes effect once it is loaded, a picture that cannot be
    /// loaded leaves the previous choice and sets a notice.
    pub fn set_choice(self: &Arc<Self>, choice: BackgroundChoice) {
        if let BackgroundChoice::Image(path) = &choice {
            let request = {
                let mut inner = self.inner.lock().unwrap();
                inner.image_request += 1;
                inner.loading_image = true;
                inner.image_request
            };
            let (background, path) = (self.clone(), path.clone());
            std::thread::Builder::new()
                .name("vidconfer-background-image".into())
                .spawn(move || {
                    let result = picture::load_image(&path);
                    background.image_loaded(request, path, result);
                })
                .expect("thread");
            self.changed();
            return;
        }
        {
            let mut inner = self.inner.lock().unwrap();
            // A newer plain choice wins over a picture still being loaded.
            inner.image_request += 1;
            inner.loading_image = false;
            inner.choice = choice.clone();
            inner.image = None;
            inner.generation += 1;
            inner.fault = false;
        }
        if choice.replaces() {
            self.ensure_model();
        }
        self.changed();
    }

    /// Takes a decoded picture directly (tests, diagnostics).
    pub fn set_image(self: &Arc<Self>, path: &Path, image: Rgb) {
        let request = {
            let mut inner = self.inner.lock().unwrap();
            inner.image_request += 1;
            inner.image_request
        };
        self.image_loaded(request, path.to_owned(), Ok(image));
    }

    fn image_loaded(self: &Arc<Self>, request: u64, path: PathBuf, result: Result<Rgb, String>) {
        {
            let mut inner = self.inner.lock().unwrap();
            if inner.image_request != request {
                return;
            }
            inner.loading_image = false;
            match result {
                Ok(image) => {
                    inner.choice = BackgroundChoice::Image(path);
                    inner.image = Some(Arc::new(image));
                    inner.generation += 1;
                    inner.fault = false;
                }
                Err(error) => inner.notice = Some(error),
            }
        }
        self.ensure_model();
        self.changed();
    }

    /// Starts loading the model once (again after a failure).
    fn ensure_model(self: &Arc<Self>) {
        {
            let mut inner = self.inner.lock().unwrap();
            if !inner.choice.replaces() || matches!(inner.model, ModelSlot::Loading | ModelSlot::Ready(_)) {
                return;
            }
            inner.model = ModelSlot::Loading;
        }
        let background = self.clone();
        std::thread::Builder::new()
            .name("vidconfer-background-model".into())
            .spawn(move || {
                let started = Instant::now();
                if !background.options.model_delay.is_zero() {
                    std::thread::sleep(background.options.model_delay);
                }
                let result = (background.options.loader)();
                background.stats.model_load_ms.store(started.elapsed().as_millis() as u64, Ordering::Relaxed);
                {
                    let mut inner = background.inner.lock().unwrap();
                    inner.model = match result {
                        Ok(model) => {
                            background.stats.model_ready_ms.store(background.elapsed_ms(), Ordering::Relaxed);
                            ModelSlot::Ready(model)
                        }
                        Err(_) => ModelSlot::Failed,
                    };
                }
                background.changed();
            })
            .expect("thread");
    }

    pub fn choice(&self) -> BackgroundChoice {
        self.inner.lock().unwrap().choice.clone()
    }

    pub fn model_ready(&self) -> bool {
        matches!(self.inner.lock().unwrap().model, ModelSlot::Ready(_))
    }

    pub fn status(&self) -> BackgroundStatus {
        let inner = self.inner.lock().unwrap();
        let (state, message) = if !inner.choice.replaces() {
            (BackgroundState::Off, TEXT_NONE)
        } else if inner.fault {
            (BackgroundState::Error, TEXT_STOPPED)
        } else {
            match inner.model {
                ModelSlot::Failed => (BackgroundState::Error, TEXT_FAILED),
                ModelSlot::Idle | ModelSlot::Loading => (BackgroundState::Loading, TEXT_LOADING),
                ModelSlot::Ready(_) if inner.choice == BackgroundChoice::Blur => (BackgroundState::Ready, TEXT_BLURRED),
                ModelSlot::Ready(_) => (BackgroundState::Ready, TEXT_REPLACED),
            }
        };
        BackgroundStatus { choice: inner.choice.clone(), state, message: message.into(), loading_image: inner.loading_image }
    }

    /// A one-shot message for the interface (e.g. "Das Hintergrundbild konnte nicht
    /// geladen werden.").
    pub fn take_notice(&self) -> Option<String> {
        self.inner.lock().unwrap().notice.take()
    }

    fn fault(&self, generation: u64) {
        let mut inner = self.inner.lock().unwrap();
        if inner.generation == generation {
            inner.fault = true;
        }
        drop(inner);
        self.changed();
    }

    /// The current generation and what to do with a frame.
    fn snapshot(&self) -> Snapshot {
        let inner = self.inner.lock().unwrap();
        let backdrop = match &inner.choice {
            BackgroundChoice::None => None,
            BackgroundChoice::Blur => Some(Backdrop::Blur),
            BackgroundChoice::Color(c) => Some(Backdrop::Color(*c)),
            // Never without the picture: the choice only becomes Image once it is loaded.
            BackgroundChoice::Image(_) => Some(inner.image.clone().map(Backdrop::Image).unwrap_or(Backdrop::Color(PLACEHOLDER))),
        };
        let model = match &inner.model {
            ModelSlot::Ready(model) if !inner.fault => Some(model.clone()),
            _ => None,
        };
        Snapshot { generation: inner.generation, backdrop, model }
    }

    /// Creates a processor per camera start (see `LocalMedia::set_camera`).
    pub fn processor_factory(self: &Arc<Self>) -> ProcessorFactory {
        let background = self.clone();
        Arc::new(move || Box::new(BackgroundProcessor::new(background.clone())) as Box<dyn FrameProcessor>)
    }

    /// Average model time per run and composition time per frame, in milliseconds.
    pub fn timings(&self) -> (f64, f64) {
        let runs = self.stats.model_runs.load(Ordering::Relaxed).max(1) as f64;
        let frames = self.stats.composed_frames.load(Ordering::Relaxed).max(1) as f64;
        (
            self.stats.inference_us.load(Ordering::Relaxed) as f64 / runs / 1000.0,
            self.stats.compose_us.load(Ordering::Relaxed) as f64 / frames / 1000.0,
        )
    }

    pub fn report(&self) -> serde_json::Value {
        let s = &self.stats;
        let (inference, compose) = self.timings();
        let status = self.status();
        serde_json::json!({
            "choice": status.choice.spec(),
            "state": format!("{:?}", status.state),
            "message": status.message,
            "createdEpochMs": self.created_epoch_ms,
            "rawFrames": s.raw_frames.load(Ordering::Relaxed),
            "placeholderFrames": s.placeholder_frames.load(Ordering::Relaxed),
            "composedFrames": s.composed_frames.load(Ordering::Relaxed),
            "droppedFrames": s.dropped_frames.load(Ordering::Relaxed),
            "modelReadyMs": s.model_ready_ms.load(Ordering::Relaxed),
            "modelLoadMs": s.model_load_ms.load(Ordering::Relaxed),
            "firstComposedMs": s.first_composed_ms.load(Ordering::Relaxed),
            "modelRuns": s.model_runs.load(Ordering::Relaxed),
            "inferenceMs": (inference * 100.0).round() / 100.0,
            "composeMs": (compose * 100.0).round() / 100.0,
        })
    }
}

struct Snapshot {
    generation: u64,
    backdrop: Option<Backdrop>,
    model: Option<Arc<dyn Infer>>,
}

struct Job {
    frame: Yuv,
    generation: u64,
    backdrop: Backdrop,
    model: Arc<dyn Infer>,
}

struct Done {
    generation: u64,
    frame: Yuv,
}

/// The decision for one frame.
#[derive(Debug, PartialEq, Eq)]
pub enum Output {
    /// "Nicht ersetzen": the captured frame as it is.
    Raw,
    /// A composed frame or the placeholder.
    Picture(Yuv),
    /// Nothing new (the worker is busy); the receiver keeps the last picture.
    Drop,
}

/// The camera processor. See the module documentation for the rules.
pub struct BackgroundProcessor {
    background: Arc<Background>,
    jobs: Option<mpsc::SyncSender<Job>>,
    results: mpsc::Receiver<Done>,
    busy: Arc<AtomicBool>,
    /// The generation for which a composed frame was already output.
    shown: Option<u64>,
    placeholder: Option<Yuv>,
}

impl BackgroundProcessor {
    pub fn new(background: Arc<Background>) -> BackgroundProcessor {
        let (jobs, job_rx) = mpsc::sync_channel::<Job>(1);
        let (done_tx, results) = mpsc::channel::<Done>();
        let busy = Arc::new(AtomicBool::new(false));
        let (worker_busy, worker_background) = (busy.clone(), Arc::downgrade(&background));
        std::thread::Builder::new()
            .name("vidconfer-background".into())
            .spawn(move || {
                let mut compositor = compositor::Compositor::default();
                let mut cover: Option<(usize, usize, usize, Rgb)> = None;
                let clock = Instant::now();
                while let Ok(job) = job_rx.recv() {
                    let started = Instant::now();
                    let result = compose(&mut compositor, &mut cover, &job, clock.elapsed().as_secs_f64() * 1000.0);
                    let Some(background) = worker_background.upgrade() else { break };
                    match result {
                        Ok(frame) => {
                            let stats = &background.stats;
                            stats.compose_us.fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
                            stats.inference_us.fetch_add((compositor.inference_ms * 1000.0) as u64, Ordering::Relaxed);
                            stats.model_runs.fetch_add(compositor.runs as u64, Ordering::Relaxed);
                            let _ = done_tx.send(Done { generation: job.generation, frame });
                        }
                        Err(_) => background.fault(job.generation),
                    }
                    worker_busy.store(false, Ordering::Release);
                }
            })
            .expect("thread");
        BackgroundProcessor { background, jobs: Some(jobs), results, busy, shown: None, placeholder: None }
    }

    /// Decides what to send for a `width` × `height` frame; `capture` copies the frame (only
    /// called when it goes to the worker).
    pub fn step(&mut self, width: usize, height: usize, capture: impl FnOnce() -> Yuv) -> Output {
        let snapshot = self.background.snapshot();
        let stats = &self.background.stats;
        let Some(backdrop) = snapshot.backdrop else {
            stats.raw_frames.fetch_add(1, Ordering::Relaxed);
            return Output::Raw;
        };
        // Composed frames of an older choice are discarded.
        let mut newest = None;
        while let Ok(done) = self.results.try_recv() {
            if done.generation == snapshot.generation && done.frame.width == width && done.frame.height == height {
                newest = Some(done.frame);
            }
        }
        if let Some(model) = snapshot.model.clone() {
            if !self.busy.load(Ordering::Acquire) {
                if let Some(jobs) = &self.jobs {
                    self.busy.store(true, Ordering::Release);
                    let job = Job { frame: capture(), generation: snapshot.generation, backdrop, model };
                    if jobs.try_send(job).is_err() {
                        self.busy.store(false, Ordering::Release);
                    }
                }
            }
        }
        if let (Some(frame), Some(_)) = (newest, snapshot.model.as_ref()) {
            self.shown = Some(snapshot.generation);
            stats.composed_frames.fetch_add(1, Ordering::Relaxed);
            let _ = stats.first_composed_ms.compare_exchange(0, self.background.elapsed_ms(), Ordering::Relaxed, Ordering::Relaxed);
            return Output::Picture(frame);
        }
        // Without a model (loading, failed, stopped) or before the first composed frame of
        // this choice: the placeholder, never the camera.
        if snapshot.model.is_none() || self.shown != Some(snapshot.generation) {
            stats.placeholder_frames.fetch_add(1, Ordering::Relaxed);
            let placeholder = match self.placeholder.take() {
                Some(p) if p.width == width && p.height == height => p,
                _ => Yuv::filled(width, height, PLACEHOLDER),
            };
            self.placeholder = Some(placeholder.clone());
            return Output::Picture(placeholder);
        }
        stats.dropped_frames.fetch_add(1, Ordering::Relaxed);
        Output::Drop
    }
}

impl Drop for BackgroundProcessor {
    fn drop(&mut self) {
        // Closing the channel ends the worker after its current frame.
        self.jobs.take();
    }
}

fn compose(compositor: &mut compositor::Compositor, cover: &mut Option<(usize, usize, usize, Rgb)>, job: &Job, now_ms: f64) -> Result<Yuv, String> {
    let frame = job.frame.to_rgb();
    let model = job.model.clone();
    let mut segmenter = |values: &[f32], out: &mut [f32]| model.infer(values, out);
    // One history per camera start: switching between replacements keeps the matte.
    let alpha = compositor.matte(&frame, 0, now_ms, &mut segmenter)?;
    let (w, h) = (frame.width, frame.height);
    let background = match &job.backdrop {
        Backdrop::Color(c) => Rgb::filled(w, h, *c),
        Backdrop::Blur => picture::blur_background(&frame, &alpha),
        Backdrop::Image(image) => {
            let key = Arc::as_ptr(image) as usize;
            match cover {
                Some((k, cw, ch, fitted)) if *k == key && *cw == w && *ch == h => fitted.clone(),
                _ => {
                    let fitted = picture::cover(image, w, h);
                    *cover = Some((key, w, h, fitted.clone()));
                    fitted
                }
            }
        }
    };
    Ok(Yuv::from_rgb(&picture::composite(&frame, &background, &alpha)))
}

fn yuv_from_buffer(buffer: &I420Buffer) -> Yuv {
    let (sy, su, sv) = buffer.strides();
    let (y, u, v) = buffer.data();
    Yuv::from_planes(buffer.width() as usize, buffer.height() as usize, y, sy as usize, u, su as usize, v, sv as usize)
}

fn buffer_from_yuv(yuv: &Yuv) -> I420Buffer {
    let mut buffer = I420Buffer::new(yuv.width as u32, yuv.height as u32);
    let (sy, su, sv) = buffer.strides();
    let (y, u, v) = buffer.data_mut();
    let cw = yuv.chroma_width();
    for row in 0..yuv.height {
        y[row * sy as usize..row * sy as usize + yuv.width].copy_from_slice(&yuv.y[row * yuv.width..(row + 1) * yuv.width]);
    }
    for row in 0..yuv.height.div_ceil(2) {
        u[row * su as usize..row * su as usize + cw].copy_from_slice(&yuv.u[row * cw..(row + 1) * cw]);
        v[row * sv as usize..row * sv as usize + cw].copy_from_slice(&yuv.v[row * cw..(row + 1) * cw]);
    }
    buffer
}

impl FrameProcessor for BackgroundProcessor {
    fn process(&mut self, frame: I420Buffer) -> Option<I420Buffer> {
        let (w, h) = (frame.width() as usize, frame.height() as usize);
        match self.step(w, h, || yuv_from_buffer(&frame)) {
            Output::Raw => Some(frame),
            Output::Picture(yuv) => Some(buffer_from_yuv(&yuv)),
            Output::Drop => None,
        }
    }
}

#[cfg(test)]
mod tests;
