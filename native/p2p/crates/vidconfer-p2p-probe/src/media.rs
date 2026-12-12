//! Synthetic local media: a moving test pattern pushed into a native video source and a
//! quiet 440 Hz tone pushed into a native audio source.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use libwebrtc::audio_source::native::NativeAudioSource;
use libwebrtc::peer_connection_factory::native::PeerConnectionFactoryExt;
use libwebrtc::prelude::*;
use libwebrtc::video_source::native::NativeVideoSource;
use vidconfer_protocol::{StreamInfo, StreamKind};

pub const SAMPLE_RATE: u32 = 48_000;

#[derive(Default)]
pub struct SendCounters {
    pub video_frames: AtomicU64,
    pub audio_frames: AtomicU64,
}

/// The tracks this client publishes, with the MediaStream ids announced in signals and in
/// the `media` data channel message (the browser maps remote streams by these ids).
pub struct LocalMedia {
    pub video: RtcVideoTrack,
    pub audio: RtcAudioTrack,
    pub camera_stream: String,
    pub audio_stream: String,
    pub counters: Arc<SendCounters>,
}

impl LocalMedia {
    pub fn infos(&self) -> Vec<StreamInfo> {
        vec![
            StreamInfo {
                id: self.camera_stream.clone(),
                kind: StreamKind::Camera,
                label: "Testbild".into(),
                muted: false,
            },
            StreamInfo {
                id: self.audio_stream.clone(),
                kind: StreamKind::Audio,
                label: "Testton".into(),
                muted: false,
            },
        ]
    }

    pub fn tracks(&self) -> [(MediaStreamTrack, &str); 2] {
        [
            (MediaStreamTrack::Video(self.video.clone()), self.camera_stream.as_str()),
            (MediaStreamTrack::Audio(self.audio.clone()), self.audio_stream.as_str()),
        ]
    }
}

pub fn start(factory: &PeerConnectionFactory, width: u32, height: u32, fps: u32) -> LocalMedia {
    let counters = Arc::new(SendCounters::default());
    let video_source = NativeVideoSource::new(VideoResolution { width, height }, false);
    let audio_source = NativeAudioSource::new(AudioSourceOptions::default(), SAMPLE_RATE, 1, 100);
    let video = factory.create_video_track(&uuid::Uuid::new_v4().to_string(), video_source.clone());
    let audio = factory.create_audio_track(&uuid::Uuid::new_v4().to_string(), audio_source.clone());

    let video_counters = counters.clone();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs_f64(1.0 / fps.max(1) as f64));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut index: u32 = 0;
        loop {
            ticker.tick().await;
            let mut buffer = I420Buffer::new(width, height);
            draw_pattern(&mut buffer, width, height, index);
            let frame = VideoFrame {
                rotation: VideoRotation::VideoRotation0,
                timestamp_us: now_us(),
                frame_metadata: None,
                buffer,
            };
            video_source.capture_frame(&frame);
            video_counters.video_frames.fetch_add(1, Ordering::Relaxed);
            index = index.wrapping_add(1);
        }
    });

    let audio_counters = counters.clone();
    tokio::spawn(async move {
        let samples = (SAMPLE_RATE / 100) as usize;
        let mut phase = 0f64;
        let step = 2.0 * std::f64::consts::PI * 440.0 / SAMPLE_RATE as f64;
        loop {
            let mut frame = AudioFrame::new(SAMPLE_RATE, 1, samples as u32);
            let data = frame.data.to_mut();
            for sample in data.iter_mut() {
                *sample = (phase.sin() * 3000.0) as i16;
                phase = (phase + step) % (2.0 * std::f64::consts::PI);
            }
            // Blocks while the 100 ms queue is full, so this loop runs in real time.
            if audio_source.capture_frame(&frame).await.is_err() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            audio_counters.audio_frames.fetch_add(1, Ordering::Relaxed);
        }
    });

    LocalMedia {
        video,
        audio,
        camera_stream: uuid::Uuid::new_v4().to_string(),
        audio_stream: uuid::Uuid::new_v4().to_string(),
        counters,
    }
}

fn now_us() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_micros() as i64).unwrap_or(0)
}

/// Colour bars that scroll, a white square that moves across the picture and a binary frame
/// counter in the top row, so that a receiver can see progress and distinct frames.
fn draw_pattern(buffer: &mut I420Buffer, width: u32, height: u32, index: u32) {
    const BARS: [(u8, u8, u8); 8] = [
        (235, 128, 128),
        (210, 16, 146),
        (170, 166, 16),
        (145, 54, 34),
        (106, 202, 222),
        (81, 90, 240),
        (41, 240, 110),
        (16, 128, 128),
    ];
    let (stride_y, stride_u, stride_v) = buffer.strides();
    let (y_plane, u_plane, v_plane) = buffer.data_mut();
    let (w, h) = (width as usize, height as usize);
    let shift = (index as usize * 4) % w.max(1);
    let bar = |x: usize| BARS[((x + shift) * BARS.len() / w.max(1)) % BARS.len()];
    for row in 0..h {
        for x in 0..w {
            y_plane[row * stride_y as usize + x] = bar(x).0;
        }
    }
    for row in 0..h / 2 {
        for x in 0..w / 2 {
            let (_, u, v) = bar(x * 2);
            u_plane[row * stride_u as usize + x] = u;
            v_plane[row * stride_v as usize + x] = v;
        }
    }
    // Moving white square.
    let size = (h / 4).max(8);
    let span_x = w.saturating_sub(size).max(1);
    let span_y = h.saturating_sub(size).max(1);
    let x0 = (index as usize * 7) % span_x;
    let y0 = (index as usize * 3) % span_y;
    for row in y0..(y0 + size).min(h) {
        for x in x0..(x0 + size).min(w) {
            y_plane[row * stride_y as usize + x] = 235;
        }
    }
    for row in y0 / 2..((y0 + size) / 2).min(h / 2) {
        for x in x0 / 2..((x0 + size) / 2).min(w / 2) {
            u_plane[row * stride_u as usize + x] = 128;
            v_plane[row * stride_v as usize + x] = 128;
        }
    }
    // Frame counter: 16 black/white blocks.
    let block = (w / 16).max(1);
    for bit in 0..16usize {
        let value = if index >> (15 - bit) & 1 == 1 { 235 } else { 16 };
        for row in 0..block.min(h) {
            for x in bit * block..((bit + 1) * block).min(w) {
                y_plane[row * stride_y as usize + x] = value;
            }
        }
    }
}
