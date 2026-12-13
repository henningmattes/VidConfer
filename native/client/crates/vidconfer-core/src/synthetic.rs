//! Synthetic sources for tests and the headless client: a moving test pattern and a quiet
//! 440 Hz tone (taken over from the p2p prototype).

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use libwebrtc::audio_source::native::NativeAudioSource;
use libwebrtc::prelude::*;

use crate::background::picture::{self, Rgb, Yuv};
use crate::media::{Counters, SAMPLE_RATE};

/// Diagnostics: a picture (e.g. a person) drawn into the test pattern, bottom centre, at
/// 85 % of the pattern's height, and its I420 version for the last pattern size.
static OVERLAY: Mutex<Option<(Arc<Rgb>, Option<Yuv>)>> = Mutex::new(None);

/// Draws `picture` into every following test pattern (`None`: the plain pattern).
pub fn set_overlay(picture: Option<Rgb>) {
    *OVERLAY.lock().unwrap() = picture.map(|p| (Arc::new(p), None));
}

fn draw_overlay(buffer: &mut I420Buffer, width: u32, height: u32) {
    let mut overlay = OVERLAY.lock().unwrap();
    let Some((source, cached)) = overlay.as_mut() else { return };
    let (w, h) = (width as usize, height as usize);
    let oh = ((h as f64 * 0.85) as usize) & !1;
    let ow = (((source.width as f64 * oh as f64 / source.height.max(1) as f64) as usize).min(w)) & !1;
    if oh == 0 || ow == 0 {
        return;
    }
    if cached.as_ref().is_none_or(|c| c.width != ow || c.height != oh) {
        let scaled = picture::resample(source, 0.0, 0.0, source.width as f64, source.height as f64, ow, oh);
        *cached = Some(Yuv::from_rgb(&scaled));
    }
    let yuv = cached.as_ref().unwrap();
    let (x0, y0) = (((w - ow) / 2) & !1, (h - oh) & !1);
    let (stride_y, stride_u, stride_v) = buffer.strides();
    let (y_plane, u_plane, v_plane) = buffer.data_mut();
    for row in 0..oh {
        let o = (y0 + row) * stride_y as usize + x0;
        y_plane[o..o + ow].copy_from_slice(&yuv.y[row * ow..(row + 1) * ow]);
    }
    let cw = ow / 2;
    for row in 0..oh / 2 {
        let ou = (y0 / 2 + row) * stride_u as usize + x0 / 2;
        let ov = (y0 / 2 + row) * stride_v as usize + x0 / 2;
        u_plane[ou..ou + cw].copy_from_slice(&yuv.u[row * cw..(row + 1) * cw]);
        v_plane[ov..ov + cw].copy_from_slice(&yuv.v[row * cw..(row + 1) * cw]);
    }
}

/// Feeds 10 ms frames of a 440 Hz tone in real time until the task is aborted.
pub async fn tone(source: NativeAudioSource, counters: Arc<Counters>) {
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
        if source.capture_frame(&frame).await.is_err() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        counters.audio_frames_sent.fetch_add(1, Ordering::Relaxed);
    }
}

/// Colour bars that scroll, a white square that moves across the picture and a binary frame
/// counter in the top row, so that a receiver can see progress and distinct frames.
pub fn draw_pattern(buffer: &mut I420Buffer, width: u32, height: u32, index: u32) {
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
    let block = (w / 16).max(1);
    for bit in 0..16usize {
        let value = if index >> (15 - bit) & 1 == 1 { 235 } else { 16 };
        for row in 0..block.min(h) {
            for x in bit * block..((bit + 1) * block).min(w) {
                y_plane[row * stride_y as usize + x] = value;
            }
        }
    }
    draw_overlay(buffer, width, height);
}
