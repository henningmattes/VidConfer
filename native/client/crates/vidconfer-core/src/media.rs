//! Local media: the camera pipeline, the microphone and the speaker.
//!
//! Camera chain: capture (Media Foundation, or a synthetic test pattern) → I420 → scale to the
//! sending profile → [`FrameProcessor`] → WebRTC video source and self view. Only the
//! processor's output reaches WebRTC and the preview, so a later background replacement
//! slots in as a processor without touching capture or signalling. This milestone ships the
//! [`PassThrough`] processor: the camera is sent without background replacement, and the
//! interface says so.
//!
//! Audio uses libwebrtc's platform audio device module (WASAPI): microphone capture with
//! WebRTC's echo cancellation, noise suppression and gain control, and playout of all remote
//! participants mixed by WebRTC. Tests use synthetic sources instead (a tone), without any
//! audio device.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use libwebrtc::audio_source::native::NativeAudioSource;
use libwebrtc::peer_connection_factory::native::PeerConnectionFactoryExt;
use libwebrtc::prelude::*;
use libwebrtc::video_source::native::NativeVideoSource;
use tokio::sync::watch;
use vidconfer_protocol::{StreamInfo, StreamKind};

use crate::camera::{self, CameraCapture, CameraDevice, Nv12Frame};
use crate::quality::{self, Profile, Room};
use crate::video::{VideoSlot, YuvFrame};
use crate::Repaint;

mod share;
pub use share::LocalShare;

pub const SAMPLE_RATE: u32 = 48_000;

/// Processes every camera frame before it is sent or shown. Returning `None` drops the
/// frame: there is never a fallback to the unprocessed picture.
pub trait FrameProcessor: Send {
    fn process(&mut self, frame: I420Buffer) -> Option<I420Buffer>;
}

/// This milestone's processor: the picture is sent as captured (no background replacement).
pub struct PassThrough;

impl FrameProcessor for PassThrough {
    fn process(&mut self, frame: I420Buffer) -> Option<I420Buffer> {
        Some(frame)
    }
}

pub type ProcessorFactory = Arc<dyn Fn() -> Box<dyn FrameProcessor> + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Devices {
    pub cameras: Vec<CameraDevice>,
    pub microphones: Vec<AudioDevice>,
    pub speakers: Vec<AudioDevice>,
}

#[derive(Debug, Clone, Default)]
pub struct MediaState {
    pub camera_on: bool,
    pub microphone_on: bool,
    pub camera_device: Option<String>,
    pub microphone_device: Option<String>,
    pub speaker_device: Option<String>,
    /// Shown instead of the camera, e.g. "Die Kamera ist belegt oder nicht verfügbar."
    pub camera_error: String,
    /// Whether the platform audio device module could be started.
    pub audio_available: bool,
}

#[derive(Debug, Clone)]
pub struct MediaOptions {
    /// Synthetic test pattern and tone instead of camera, microphone and speakers.
    pub synthetic: bool,
    pub synthetic_size: (u32, u32),
    pub synthetic_fps: u32,
}

impl Default for MediaOptions {
    fn default() -> Self {
        MediaOptions { synthetic: false, synthetic_size: (640, 360), synthetic_fps: 15 }
    }
}

struct LocalAudio {
    track: RtcAudioTrack,
    stream: String,
    tone: Option<tokio::task::JoinHandle<()>>,
}

#[derive(Default)]
pub struct Counters {
    pub video_frames_sent: AtomicU64,
    pub audio_frames_sent: AtomicU64,
}

/// Shared between the capture thread (or synthetic task) and the media owner.
struct Pipeline {
    source: NativeVideoSource,
    preview: Arc<VideoSlot>,
    profile: Arc<Mutex<Profile>>,
    processor: Box<dyn FrameProcessor>,
    last_sent: Option<Instant>,
    repaint: Repaint,
    counters: Arc<Counters>,
}

impl Pipeline {
    fn push(&mut self, buffer: I420Buffer) {
        let profile = *self.profile.lock().unwrap();
        let now = Instant::now();
        let interval = Duration::from_secs_f64(1.0 / profile.frame_rate.max(1) as f64);
        if self.last_sent.is_some_and(|t| now.duration_since(t) + Duration::from_millis(4) < interval) {
            return;
        }
        self.last_sent = Some(now);
        let (w, h) = quality::fit(buffer.width(), buffer.height(), profile);
        let mut buffer = buffer;
        let scaled = if (w, h) != (buffer.width(), buffer.height()) {
            buffer.scale(w as i32, h as i32)
        } else {
            buffer
        };
        let Some(processed) = self.processor.process(scaled) else { return };
        let preview = YuvFrame::from_i420(&processed);
        let frame = VideoFrame {
            rotation: VideoRotation::VideoRotation0,
            timestamp_us: now_us(),
            frame_metadata: None,
            buffer: processed,
        };
        self.source.capture_frame(&frame);
        self.counters.video_frames_sent.fetch_add(1, Ordering::Relaxed);
        self.preview.publish(preview);
        (self.repaint)();
    }

    fn push_nv12(&mut self, frame: &Nv12Frame<'_>) {
        let (w, h) = (frame.width & !1, frame.height & !1);
        if w == 0 || h == 0 {
            return;
        }
        let mut buffer = I420Buffer::new(w, h);
        let (sy, su, sv) = buffer.strides();
        let (y, u, v) = buffer.data_mut();
        libwebrtc::native::yuv_helper::nv12_to_i420(
            frame.y, frame.stride_y, frame.uv, frame.stride_uv, y, sy, u, su, v, sv, w as i32, h as i32,
        );
        self.push(buffer);
    }
}

pub struct LocalMedia {
    factory: PeerConnectionFactory,
    options: MediaOptions,
    runtime: tokio::runtime::Handle,
    video_source: NativeVideoSource,
    video_track: RtcVideoTrack,
    camera_stream: String,
    audio: Mutex<Option<LocalAudio>>,
    state: Mutex<MediaState>,
    capture: Mutex<Option<CameraCapture>>,
    synthetic_video: Mutex<Option<tokio::task::JoinHandle<()>>>,
    camera_generation: AtomicU64,
    profile: Arc<Mutex<Profile>>,
    processor: ProcessorFactory,
    pub preview: Arc<VideoSlot>,
    pub counters: Arc<Counters>,
    changes: watch::Sender<u64>,
    repaint: Repaint,
    shares: share::Shares,
}

impl LocalMedia {
    pub fn new(
        factory: PeerConnectionFactory,
        options: MediaOptions,
        runtime: tokio::runtime::Handle,
        repaint: Repaint,
        processor: ProcessorFactory,
    ) -> Arc<LocalMedia> {
        // libwebrtc's native sources start tokio tasks.
        let _runtime = runtime.enter();
        let video_source = NativeVideoSource::new(VideoResolution { width: 960, height: 540 }, false);
        let video_track = factory.create_video_track(&uuid::Uuid::new_v4().to_string(), video_source.clone());
        let audio_available = !options.synthetic && factory.acquire_platform_adm();
        if audio_available {
            factory.set_adm_recording_enabled(true);
            factory.set_adm_playout_enabled(true);
        }
        let (changes, _) = watch::channel(0);
        Arc::new(LocalMedia {
            factory,
            options,
            runtime,
            video_source,
            video_track,
            camera_stream: uuid::Uuid::new_v4().to_string(),
            audio: Mutex::new(None),
            state: Mutex::new(MediaState { audio_available, ..Default::default() }),
            capture: Mutex::new(None),
            synthetic_video: Mutex::new(None),
            camera_generation: AtomicU64::new(0),
            profile: Arc::new(Mutex::new(quality::LADDER[quality::DEFAULT_LEVEL])),
            processor,
            preview: VideoSlot::new(),
            counters: Arc::new(Counters::default()),
            changes,
            repaint,
            shares: Default::default(),
        })
    }

    pub fn synthetic(&self) -> bool {
        self.options.synthetic
    }

    pub fn state(&self) -> MediaState {
        self.state.lock().unwrap().clone()
    }

    /// Receives a new value whenever tracks or their muted flags change.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }

    fn changed(&self) {
        self.changes.send_modify(|v| *v += 1);
        (self.repaint)();
    }

    pub fn devices(&self) -> Devices {
        if self.options.synthetic {
            return Devices {
                cameras: vec![CameraDevice { id: "synthetic".into(), name: "Testbild".into() }],
                microphones: vec![AudioDevice { id: "synthetic".into(), name: "Testton".into() }],
                speakers: Vec::new(),
            };
        }
        let mut devices = Devices { cameras: camera::list_cameras(), ..Default::default() };
        if self.state.lock().unwrap().audio_available {
            for i in 0..self.factory.recording_devices().max(0) as u16 {
                devices.microphones.push(AudioDevice {
                    id: self.factory.recording_device_guid(i),
                    name: self.factory.recording_device_name(i),
                });
            }
            for i in 0..self.factory.playout_devices().max(0) as u16 {
                devices.speakers.push(AudioDevice {
                    id: self.factory.playout_device_guid(i),
                    name: self.factory.playout_device_name(i),
                });
            }
        }
        devices
    }

    // ------------------------------------------------------------------ camera

    pub fn set_camera(self: &Arc<Self>, on: bool, device: Option<Option<String>>) {
        let _runtime = self.runtime.enter();
        let generation = self.camera_generation.fetch_add(1, Ordering::Relaxed) + 1;
        {
            let mut state = self.state.lock().unwrap();
            if let Some(device) = device {
                state.camera_device = device;
            }
            state.camera_on = on;
            state.camera_error.clear();
        }
        // Stop the previous capture first, so a device switch releases the old camera.
        self.capture.lock().unwrap().take();
        if let Some(task) = self.synthetic_video.lock().unwrap().take() {
            task.abort();
        }
        self.preview.clear();
        if on {
            let mut pipeline = Pipeline {
                source: self.video_source.clone(),
                preview: self.preview.clone(),
                profile: self.profile.clone(),
                processor: (self.processor)(),
                last_sent: None,
                repaint: self.repaint.clone(),
                counters: self.counters.clone(),
            };
            if self.options.synthetic {
                let (w, h) = self.options.synthetic_size;
                let fps = self.options.synthetic_fps.max(1);
                *self.synthetic_video.lock().unwrap() = Some(self.runtime.spawn(async move {
                    let mut ticker = tokio::time::interval(Duration::from_secs_f64(1.0 / fps as f64));
                    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                    let mut index = 0u32;
                    loop {
                        ticker.tick().await;
                        let mut buffer = I420Buffer::new(w, h);
                        crate::synthetic::draw_pattern(&mut buffer, w, h, index);
                        pipeline.push(buffer);
                        index = index.wrapping_add(1);
                    }
                }));
            } else {
                let device = self.state.lock().unwrap().camera_device.clone();
                let profile = *self.profile.lock().unwrap();
                let weak = Arc::downgrade(self);
                let capture = CameraCapture::start(
                    device,
                    (profile.width, profile.height, 15),
                    Box::new(move |frame| pipeline.push_nv12(frame)),
                    Box::new(move |error| {
                        if let Some(media) = weak.upgrade() {
                            media.camera_failed(generation, error);
                        }
                    }),
                );
                *self.capture.lock().unwrap() = Some(capture);
            }
        }
        self.changed();
    }

    fn camera_failed(self: &Arc<Self>, generation: u64, error: String) {
        if self.camera_generation.load(Ordering::Relaxed) != generation {
            return;
        }
        {
            let mut state = self.state.lock().unwrap();
            state.camera_on = false;
            state.camera_error = error;
        }
        // The capture thread reports its own end; release the handle from elsewhere.
        let media = self.clone();
        self.runtime.spawn_blocking(move || {
            if media.camera_generation.load(Ordering::Relaxed) == generation {
                media.capture.lock().unwrap().take();
            }
        });
        self.preview.clear();
        self.changed();
    }

    // ------------------------------------------------------------------ audio

    /// Switches the microphone on or off. The audio track is created the first time it is
    /// switched on, like the browser, and only disabled afterwards.
    pub fn set_microphone(&self, on: bool, device: Option<Option<String>>) {
        let _runtime = self.runtime.enter();
        let mut state = self.state.lock().unwrap();
        if let Some(device) = device {
            if device != state.microphone_device {
                state.microphone_device = device.clone();
                if state.audio_available {
                    self.switch_recording(device.as_deref());
                }
            }
        }
        let mut audio = self.audio.lock().unwrap();
        if on && audio.is_none() {
            if self.options.synthetic {
                let source = NativeAudioSource::new(AudioSourceOptions::default(), SAMPLE_RATE, 1, 100);
                let track = self.factory.create_audio_track(&uuid::Uuid::new_v4().to_string(), source.clone());
                let counters = self.counters.clone();
                let tone = self.runtime.spawn(async move {
                    crate::synthetic::tone(source, counters).await;
                });
                *audio = Some(LocalAudio { track, stream: uuid::Uuid::new_v4().to_string(), tone: Some(tone) });
            } else if state.audio_available {
                if let Some(device) = &state.microphone_device {
                    self.factory.set_recording_device_by_guid(device);
                }
                let track = self.factory.create_device_audio_track(&uuid::Uuid::new_v4().to_string());
                *audio = Some(LocalAudio { track, stream: uuid::Uuid::new_v4().to_string(), tone: None });
            }
        }
        state.microphone_on = on && audio.is_some();
        if let Some(audio) = audio.as_ref() {
            audio.track.set_enabled(state.microphone_on);
        }
        drop(audio);
        drop(state);
        self.changed();
    }

    fn switch_recording(&self, guid: Option<&str>) {
        let running = self.factory.recording_is_initialized();
        if running {
            self.factory.stop_recording();
        }
        match guid {
            Some(guid) => self.factory.set_recording_device_by_guid(guid),
            None => self.factory.set_recording_device(0),
        };
        if running {
            self.factory.init_recording();
            self.factory.start_recording();
        }
    }

    pub fn set_speaker(&self, device: Option<String>) {
        let mut state = self.state.lock().unwrap();
        if !state.audio_available || device == state.speaker_device {
            return;
        }
        state.speaker_device = device.clone();
        let running = self.factory.playout_is_initialized();
        if running {
            self.factory.stop_playout();
        }
        match &device {
            Some(guid) => self.factory.set_playout_device_by_guid(guid),
            None => self.factory.set_playout_device(0),
        };
        if running {
            self.factory.init_playout();
            self.factory.start_playout();
        }
        drop(state);
        self.changed();
    }

    // ------------------------------------------------------------------ tracks

    /// `LocalMedia.infos()`: the camera stream always, the microphone once it exists.
    pub fn infos(&self) -> Vec<StreamInfo> {
        let state = self.state.lock().unwrap();
        let mut infos = vec![StreamInfo {
            id: self.camera_stream.clone(),
            kind: StreamKind::Camera,
            label: "Kamera".into(),
            muted: !state.camera_on,
        }];
        if let Some(audio) = self.audio.lock().unwrap().as_ref() {
            infos.push(StreamInfo {
                id: audio.stream.clone(),
                kind: StreamKind::Audio,
                label: "Mikrofon".into(),
                muted: !state.microphone_on,
            });
        }
        infos.extend(self.share_infos());
        infos
    }

    /// The tracks to send, with the MediaStream ids announced in signals and `media`.
    pub fn tracks(&self) -> Vec<(MediaStreamTrack, String)> {
        let mut tracks = vec![(MediaStreamTrack::Video(self.video_track.clone()), self.camera_stream.clone())];
        if let Some(audio) = self.audio.lock().unwrap().as_ref() {
            tracks.push((MediaStreamTrack::Audio(audio.track.clone()), audio.stream.clone()));
        }
        tracks.extend(self.share_tracks());
        tracks
    }

    pub fn camera_track_id(&self) -> String {
        self.video_track.id()
    }

    /// Applies the room size to the sending profile. Returns true if it changed.
    pub fn update_room(&self, room: Room) -> bool {
        let next = quality::profile(room);
        let mut profile = self.profile.lock().unwrap();
        let changed = *profile != next;
        *profile = next;
        changed
    }

    pub fn profile(&self) -> Profile {
        *self.profile.lock().unwrap()
    }

    /// Stops camera and tone, releases devices. Called when the client closes.
    pub fn shutdown(&self) {
        self.stop_all_shares();
        self.camera_generation.fetch_add(1, Ordering::Relaxed);
        self.capture.lock().unwrap().take();
        if let Some(task) = self.synthetic_video.lock().unwrap().take() {
            task.abort();
        }
        if let Some(audio) = self.audio.lock().unwrap().take() {
            audio.track.set_enabled(false);
            if let Some(tone) = audio.tone {
                tone.abort();
            }
        }
        let mut state = self.state.lock().unwrap();
        state.camera_on = false;
        state.microphone_on = false;
    }
}

impl Drop for LocalMedia {
    fn drop(&mut self) {
        self.capture.lock().unwrap().take();
        if self.state.lock().unwrap().audio_available {
            self.factory.release_platform_adm();
        }
    }
}

pub fn now_us() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_micros() as i64).unwrap_or(0)
}
