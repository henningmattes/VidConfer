//! Port of `apps/web/src/media/compositor.ts`: model input, person tracking, matte and the
//! composed picture. The camera frame already has the sending size, so the matte is refined
//! at frame resolution (the browser refines at output size up to 1280 × 720 as well).
//!
//! Model input: a region around the person (the whole frame until a person is found),
//! scaled undistorted into the 256 × 256 input and centred, edges repeated into the
//! padding, planar RGB in 0..1. A whole-frame check once a second finds people outside the
//! tracked region and lets it shrink again.

use super::matte::{self, Bounds, MODEL_SIZE, MatteRefiner, Rect};
use super::picture::{self, Rgb};

/// Runs the model: planar RGB in 0..1 (3 × 256 × 256) to 256 × 256 person probabilities.
pub trait Segmenter {
    fn infer(&mut self, values: &[f32], probabilities: &mut [f32]) -> Result<(), String>;
}

impl<F: FnMut(&[f32], &mut [f32]) -> Result<(), String>> Segmenter for F {
    fn infer(&mut self, values: &[f32], probabilities: &mut [f32]) -> Result<(), String> {
        self(values, probabilities)
    }
}

fn union(a: Bounds, b: Option<Bounds>) -> Bounds {
    match b {
        Some(b) => Bounds { x0: a.x0.min(b.x0), y0: a.y0.min(b.y0), x1: a.x1.max(b.x1), y1: a.y1.max(b.y1) },
        None => a,
    }
}

/// The smallest rectangle containing both.
fn cover(a: Rect, b: Rect) -> Rect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    Rect { x, y, width: (a.x + a.width).max(b.x + b.width) - x, height: (a.y + a.height).max(b.y + b.height) - y }
}

pub struct Compositor {
    refiner: MatteRefiner,
    probe_interval_ms: f64,
    values: Vec<f32>,
    pixels: Vec<u8>,
    probabilities: Vec<f32>,
    generation: Option<u64>,
    width: usize,
    height: usize,
    region: Option<Rect>,
    previous_region: Option<Rect>,
    person: Option<Bounds>,
    last_frame: f64,
    last_probe: f64,
    /// Model runs of the last frame (1, or 2 with a whole-frame check), for diagnostics.
    pub runs: u32,
    /// Time spent in the model during the last frame, in milliseconds.
    pub inference_ms: f64,
}

impl Default for Compositor {
    fn default() -> Self {
        Compositor {
            refiner: MatteRefiner::default(),
            probe_interval_ms: 1000.0,
            values: vec![0.0; 3 * MODEL_SIZE * MODEL_SIZE],
            pixels: vec![0; 3 * MODEL_SIZE * MODEL_SIZE],
            probabilities: vec![0.0; MODEL_SIZE * MODEL_SIZE],
            generation: None,
            width: 0,
            height: 0,
            region: None,
            previous_region: None,
            person: None,
            last_frame: 0.0,
            last_probe: f64::NEG_INFINITY,
            runs: 0,
            inference_ms: 0.0,
        }
    }
}

impl Compositor {
    /// The person region of the next frame, for tests and diagnostics.
    pub fn tracked_region(&self) -> Option<Rect> {
        self.region
    }

    /// The alpha matte (one byte per pixel, 255 = person) of `frame`. `generation` changes
    /// with the camera or the background choice and resets the history; `now_ms` is a
    /// monotonic clock in milliseconds.
    pub fn matte(&mut self, frame: &Rgb, generation: u64, now_ms: f64, model: &mut dyn Segmenter) -> Result<Vec<u8>, String> {
        let (w, h) = (frame.width, frame.height);
        if w == 0 || h == 0 {
            return Err("frame-size".into());
        }
        if self.generation != Some(generation) || w != self.width || h != self.height {
            self.generation = Some(generation);
            self.width = w;
            self.height = h;
            self.region = None;
            self.previous_region = None;
            self.person = None;
            self.last_probe = f64::NEG_INFINITY;
            self.last_frame = now_ms;
            self.refiner.reset();
        }
        let elapsed = now_ms - self.last_frame;
        self.last_frame = now_ms;
        let full = Rect { x: 0, y: 0, width: w, height: h };
        let mut region = self.region.unwrap_or(full);
        self.runs = 0;
        self.inference_ms = 0.0;
        let probe = now_ms - self.last_probe >= self.probe_interval_ms;
        if probe {
            self.last_probe = now_ms;
        }
        // Look at the whole frame now and then, so that a person entering outside the
        // tracked region is found, and the region can shrink again.
        if probe && region != full {
            let grid = self.run(frame, full, model)?;
            if let Some(found) = self.refiner.locate(&self.probabilities, grid)? {
                let bounds = union(matte::bounds_in_frame(found, grid, full), self.person);
                if !matte::region_fits(bounds, region, w, h, true) {
                    region = matte::choose_region(bounds, w, h);
                }
            }
        }
        let grid = self.run(frame, region, model)?;
        if self.previous_region != Some(region) {
            self.refiner.reset();
        }
        self.previous_region = Some(region);
        self.refiner.update(&self.probabilities, &self.pixels, grid, elapsed.max(0.0) as f32)?;
        // Edge-aware upsampling uses the camera picture of the region.
        let guide = frame.crop(region.x, region.y, region.width, region.height);
        let mut alpha = vec![0u8; w * h];
        self.refiner.render(&guide.data, region.width, region.height, &mut alpha, w, h, region.x, region.y)?;
        // Track the person. The whole-frame view places the region; between whole-frame
        // checks the region only grows when the person reaches its edge.
        if region == full {
            let found = self.refiner.locate(&self.probabilities, grid)?;
            self.person = found.map(|f| matte::bounds_in_frame(f, grid, full));
            self.region = self.person.map(|p| matte::choose_region(p, w, h));
        } else {
            self.person = self.refiner.bounds().map(|f| matte::bounds_in_frame(f, grid, region));
            self.region = match self.person {
                None => None,
                Some(person) if !matte::region_fits(person, region, w, h, false) => {
                    Some(cover(region, matte::choose_region(person, w, h)))
                }
                Some(_) => Some(region),
            };
        }
        Ok(alpha)
    }

    // Model input: the region undistorted, centred, edges repeated into the padding.
    fn run(&mut self, frame: &Rgb, region: Rect, model: &mut dyn Segmenter) -> Result<Rect, String> {
        let rect = matte::model_rect(region.width, region.height);
        let scaled = picture::resample(
            frame,
            region.x as f64,
            region.y as f64,
            region.width as f64,
            region.height as f64,
            rect.width,
            rect.height,
        );
        let size = MODEL_SIZE;
        for y in 0..size {
            let sy = y.clamp(rect.y, rect.y + rect.height - 1) - rect.y;
            for x in 0..size {
                let sx = x.clamp(rect.x, rect.x + rect.width - 1) - rect.x;
                let s = (sy * rect.width + sx) * 3;
                let o = (y * size + x) * 3;
                self.pixels[o..o + 3].copy_from_slice(&scaled.data[s..s + 3]);
            }
        }
        let plane = size * size;
        for p in 0..plane {
            self.values[p] = self.pixels[p * 3] as f32 / 255.0;
            self.values[p + plane] = self.pixels[p * 3 + 1] as f32 / 255.0;
            self.values[p + plane * 2] = self.pixels[p * 3 + 2] as f32 / 255.0;
        }
        let started = std::time::Instant::now();
        model.infer(&self.values, &mut self.probabilities)?;
        self.inference_ms += started.elapsed().as_secs_f64() * 1000.0;
        self.runs += 1;
        Ok(rect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake model that calls everything red a person.
    fn red_is_person(values: &[f32], out: &mut [f32]) -> Result<(), String> {
        let plane = MODEL_SIZE * MODEL_SIZE;
        for p in 0..plane {
            out[p] = if values[p] > 0.7 && values[p + plane] < 0.3 { 0.95 } else { 0.02 };
        }
        Ok(())
    }

    fn scene(w: usize, h: usize, person: (usize, usize, usize, usize)) -> Rgb {
        let mut frame = Rgb::filled(w, h, [40, 120, 200]);
        for y in person.1..person.3 {
            for x in person.0..person.2 {
                frame.data[(y * w + x) * 3..(y * w + x) * 3 + 3].copy_from_slice(&[230, 20, 20]);
            }
        }
        frame
    }

    #[test]
    fn the_matte_follows_the_person_and_the_region_tracks_it() {
        let (w, h) = (640, 360);
        let frame = scene(w, h, (260, 120, 380, 360));
        let mut compositor = Compositor::default();
        let mut model = red_is_person;
        let alpha = compositor.matte(&frame, 1, 0.0, &mut model).unwrap();
        assert_eq!(compositor.runs, 1);
        assert_eq!(alpha[200 * w + 320], 255);
        assert_eq!(alpha[200 * w + 100], 0);
        assert_eq!(alpha[50 * w + 320], 0);
        // The next frame looks only at a region around the person, with head room.
        let region = compositor.tracked_region().expect("a person region");
        assert!(region.x <= 260 && region.x + region.width >= 380 && region.y < 120, "{region:?}");
        assert!(region.width < w);
        let alpha = compositor.matte(&frame, 1, 66.0, &mut model).unwrap();
        assert_eq!(compositor.runs, 1);
        assert_eq!(alpha[200 * w + 320], 255);
        assert_eq!(alpha[200 * w + 20], 0, "outside the region alpha is 0");
        // After a second the whole frame is checked again (two model runs).
        compositor.matte(&frame, 1, 1100.0, &mut model).unwrap();
        assert_eq!(compositor.runs, 2);
    }

    #[test]
    fn nothing_is_kept_without_a_person_and_model_errors_fail_closed() {
        let frame = Rgb::filled(320, 180, [40, 120, 200]);
        let mut compositor = Compositor::default();
        let mut model = red_is_person;
        let alpha = compositor.matte(&frame, 7, 0.0, &mut model).unwrap();
        assert!(alpha.iter().all(|&a| a == 0));
        assert_eq!(compositor.tracked_region(), None);
        let mut broken = |_: &[f32], _: &mut [f32]| Err::<(), String>("model".into());
        assert!(compositor.matte(&frame, 7, 70.0, &mut broken).is_err());
        let mut nan = |_: &[f32], out: &mut [f32]| {
            out.fill(f32::NAN);
            Ok(())
        };
        assert_eq!(compositor.matte(&frame, 7, 140.0, &mut nan).unwrap_err(), "mask-invalid");
    }

    #[test]
    fn the_model_sees_the_region_undistorted_with_repeated_edges() {
        let (w, h) = (640, 360);
        let frame = scene(w, h, (0, 0, 320, 360));
        let mut compositor = Compositor::default();
        let mut seen = Vec::new();
        let mut model = |values: &[f32], out: &mut [f32]| {
            seen = values.to_vec();
            out.fill(0.0);
            Ok(())
        };
        compositor.matte(&frame, 1, 0.0, &mut model).unwrap();
        let plane = MODEL_SIZE * MODEL_SIZE;
        // 640 × 360 → 256 × 144 at y = 56; the left half is red, also in the padding rows.
        for y in [0, 56, 128, 199, 255] {
            assert!((seen[y * MODEL_SIZE + 10] - 230.0 / 255.0).abs() < 0.01, "row {y}");
            assert!((seen[plane * 2 + y * MODEL_SIZE + 250] - 200.0 / 255.0).abs() < 0.01, "row {y}");
        }
    }
}
