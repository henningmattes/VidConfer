//! Video frames handed from WebRTC (remote tracks) or the camera pipeline (self view) to the
//! user interface. Each stream has one [`VideoSlot`]: a one-place mailbox where the newest
//! frame wins. Frames stay YUV (I420) until the GPU converts them (gui-spike path B).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use libwebrtc::prelude::*;

/// A tightly packed I420 frame (limited range, BT.601 like WebRTC's software paths).
pub struct YuvFrame {
    pub width: u32,
    pub height: u32,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
}

impl YuvFrame {
    pub fn chroma_width(&self) -> u32 {
        self.width.div_ceil(2)
    }
    pub fn chroma_height(&self) -> u32 {
        self.height.div_ceil(2)
    }

    /// Copies an I420 buffer row by row (removes stride padding).
    pub fn from_i420(buffer: &I420Buffer) -> YuvFrame {
        let (w, h) = (buffer.width(), buffer.height());
        let (cw, ch) = (w.div_ceil(2) as usize, h.div_ceil(2) as usize);
        let (sy, su, sv) = buffer.strides();
        let (y, u, v) = buffer.data();
        let pack = |plane: &[u8], stride: u32, width: usize, rows: usize| {
            let mut out = Vec::with_capacity(width * rows);
            for row in 0..rows {
                let start = row * stride as usize;
                out.extend_from_slice(&plane[start..start + width]);
            }
            out
        };
        YuvFrame {
            width: w,
            height: h,
            y: pack(y, sy, w as usize, h as usize),
            u: pack(u, su, cw, ch),
            v: pack(v, sv, cw, ch),
        }
    }

    /// RGBA bytes (row-major, 4 bytes per pixel) for the CPU fallback path.
    pub fn to_rgba(&self) -> Vec<u8> {
        let mut out = vec![0u8; (self.width * self.height * 4) as usize];
        // libyuv's "ABGR" is R, G, B, A in memory order.
        libwebrtc::native::yuv_helper::i420_to_abgr(
            &self.y,
            self.width,
            &self.u,
            self.chroma_width(),
            &self.v,
            self.chroma_width(),
            &mut out,
            self.width * 4,
            self.width as i32,
            self.height as i32,
        );
        out
    }

    /// A cheap fingerprint of the luma plane, to tell a moving picture from a frozen one.
    pub fn fingerprint(&self) -> u64 {
        self.y
            .iter()
            .step_by(97)
            .fold(1469598103934665603u64, |h, &b| (h ^ b as u64).wrapping_mul(1099511628211))
    }
}

/// Newest frame of one stream plus counters for diagnostics and tests.
#[derive(Default)]
pub struct VideoSlot {
    frame: Mutex<Option<(u64, Arc<YuvFrame>)>>,
    sequence: AtomicU64,
    /// Frames received or produced in total.
    pub frames: AtomicU64,
    /// Frames whose picture differs from the previous one.
    pub changes: AtomicU64,
    last_fingerprint: AtomicU64,
    pub width: AtomicU64,
    pub height: AtomicU64,
}

impl VideoSlot {
    pub fn new() -> Arc<VideoSlot> {
        Arc::new(VideoSlot::default())
    }

    pub fn publish(&self, frame: YuvFrame) {
        let fingerprint = frame.fingerprint();
        if self.last_fingerprint.swap(fingerprint, Ordering::Relaxed) != fingerprint {
            self.changes.fetch_add(1, Ordering::Relaxed);
        }
        self.frames.fetch_add(1, Ordering::Relaxed);
        self.width.store(frame.width as u64, Ordering::Relaxed);
        self.height.store(frame.height as u64, Ordering::Relaxed);
        let sequence = self.sequence.fetch_add(1, Ordering::Relaxed) + 1;
        *self.frame.lock().unwrap() = Some((sequence, Arc::new(frame)));
    }

    /// The newest frame and its sequence number (increases with every frame).
    pub fn latest(&self) -> Option<(u64, Arc<YuvFrame>)> {
        self.frame.lock().unwrap().clone()
    }

    pub fn clear(&self) {
        *self.frame.lock().unwrap() = None;
    }

    pub fn has_frame(&self) -> bool {
        self.frame.lock().unwrap().is_some()
    }

    /// Width / height of the newest frame, 16:9 before the first one.
    pub fn aspect(&self) -> f32 {
        let (w, h) = (self.width.load(Ordering::Relaxed), self.height.load(Ordering::Relaxed));
        if w == 0 || h == 0 { 16.0 / 9.0 } else { w as f32 / h as f32 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_planes_and_converts_to_rgba() {
        let mut buffer = I420Buffer::new(5, 3);
        {
            let (y, u, v) = buffer.data_mut();
            y.fill(235);
            u.fill(128);
            v.fill(128);
        }
        let frame = YuvFrame::from_i420(&buffer);
        assert_eq!((frame.width, frame.height), (5, 3));
        assert_eq!(frame.y.len(), 15);
        assert_eq!(frame.u.len(), 6);
        let rgba = frame.to_rgba();
        assert_eq!(rgba.len(), 60);
        // Limited-range white.
        assert!(rgba[0] > 250 && rgba[1] > 250 && rgba[2] > 250 && rgba[3] == 255, "{:?}", &rgba[..4]);
        let slot = VideoSlot::new();
        slot.publish(frame);
        assert_eq!(slot.frames.load(Ordering::Relaxed), 1);
        assert_eq!(slot.latest().unwrap().0, 1);
        assert!((slot.aspect() - 5.0 / 3.0).abs() < 1e-6);
    }
}
