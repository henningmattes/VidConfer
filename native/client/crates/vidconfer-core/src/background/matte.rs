//! Port of `apps/web/src/media/matte.ts`: turns the person probabilities of the 256 × 256
//! segmentation model into a sharp and stable alpha matte at output resolution, with the
//! same parameters as the browser: temporal smoothing that follows movement at once, removal
//! of small islands, a guided filter (He, Sun, Tang) at mask resolution whose coefficients
//! are interpolated to output resolution (fast guided filter), a bounded deviation from the
//! model and a smoothstep to alpha. Pure computation on slices.

pub const MODEL_SIZE: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

/// Half-open bounding box (x1, y1 exclusive).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    pub x0: usize,
    pub y0: usize,
    pub x1: usize,
    pub y1: usize,
}

/// JavaScript's `Math.round` for the non-negative values used here.
fn round(v: f64) -> f64 {
    (v + 0.5).floor()
}

/// Aspect-preserving placement of a frame region inside the square model input.
pub fn model_rect(width: usize, height: usize) -> Rect {
    let size = MODEL_SIZE;
    let scale = size as f64 / width.max(height).max(1) as f64;
    let w = (round(width as f64 * scale) as usize).clamp(1, size);
    let h = (round(height as f64 * scale) as usize).clamp(1, size);
    Rect { x: (size - w) >> 1, y: (size - h) >> 1, width: w, height: h }
}

/// The region of a width × height frame that the model should see next: a square around
/// the person with head room, like the selfie framing the model was trained on.
pub fn choose_region(bounds: Bounds, width: usize, height: usize) -> Rect {
    let (wf, hf) = (width as f64, height as f64);
    let bw = (bounds.x1 - bounds.x0) as f64;
    let bh = (bounds.y1 - bounds.y0) as f64;
    let x0 = bounds.x0 as f64 - bw * 0.2;
    let x1 = bounds.x1 as f64 + bw * 0.2;
    let y0 = bounds.y0 as f64 - bh * 0.25;
    let y1 = if bounds.y1 + 1 >= height { hf } else { bounds.y1 as f64 + bh * 0.15 };
    let side = (x1 - x0).max(y1 - y0).max(0.4 * wf.min(hf));
    let w = wf.min(round(side));
    let h = hf.min(round(side));
    if w >= wf * 0.9 && h >= hf * 0.9 {
        return Rect { x: 0, y: 0, width, height };
    }
    let x = (wf - w).min(round((x0 + x1 - w) / 2.0).max(0.0));
    let y = (hf - h).min(round((y0 + y1 - h) / 2.0).max(0.0));
    Rect { x: x as usize, y: y as usize, width: w as usize, height: h as usize }
}

/// Whether the current region still suits the person (see matte.ts).
pub fn region_fits(bounds: Bounds, region: Rect, width: usize, height: usize, tight: bool) -> bool {
    let tolerance = 0.03 * region.width.max(region.height) as f64;
    let right = region.x + region.width;
    let bottom = region.y + region.height;
    if region.x > 0 && (bounds.x0 as f64) < region.x as f64 + tolerance {
        return false;
    }
    if region.y > 0 && (bounds.y0 as f64) < region.y as f64 + tolerance {
        return false;
    }
    if right < width && bounds.x1 as f64 > right as f64 - tolerance {
        return false;
    }
    if bottom < height && bounds.y1 as f64 > bottom as f64 - tolerance {
        return false;
    }
    if !tight {
        return true;
    }
    let ideal = choose_region(bounds, width, height);
    (region.width * region.height) as f64 <= 1.8 * (ideal.width * ideal.height) as f64
}

/// Converts grid bounds of a model rect back to frame pixels of the region it shows.
pub fn bounds_in_frame(bounds: Bounds, grid: Rect, region: Rect) -> Bounds {
    let sx = region.width as f64 / grid.width as f64;
    let sy = region.height as f64 / grid.height as f64;
    Bounds {
        x0: region.x + (bounds.x0 as f64 * sx).floor() as usize,
        y0: region.y + (bounds.y0 as f64 * sy).floor() as usize,
        x1: region.x + (bounds.x1 as f64 * sx).ceil() as usize,
        y1: region.y + (bounds.y1 as f64 * sy).ceil() as usize,
    }
}

#[derive(Debug, Clone, Copy)]
pub struct MatteSettings {
    /// Guided-filter window radius in mask pixels.
    pub radius: usize,
    /// Guided-filter regularisation; smaller values follow image edges more closely.
    pub epsilon: f32,
    /// The refined probability becomes alpha with a smoothstep between these values.
    pub low: f32,
    pub high: f32,
    /// Largest deviation of the refined value from the model's interpolated probability.
    pub margin: f32,
    /// Time constant of the temporal smoothing in milliseconds.
    pub time_constant: f32,
    /// Local luminance change (0..1) at which the matte follows the model immediately.
    pub motion: f32,
    /// Disconnected person regions smaller than this share of the largest one are removed.
    pub island: f32,
}

pub const MATTE_DEFAULTS: MatteSettings = MatteSettings {
    radius: 2,
    epsilon: 0.001,
    low: 0.4,
    high: 0.7,
    margin: 0.3,
    time_constant: 70.0,
    motion: 0.08,
    island: 0.05,
};

const LUT_SIZE: usize = 1024;
/// A person region must cover at least this share of the model grid.
const MINIMUM_PERSON: f32 = 0.004;
/// Whole-frame detection only places the region (lower threshold, see matte.ts).
const DETECTION: f32 = 0.25;
// ITU-R BT.601 luminance weights for 8-bit channels, scaled to 0..1.
const LR: f32 = 0.299 / 255.0;
const LG: f32 = 0.587 / 255.0;
const LB: f32 = 0.114 / 255.0;

fn check_layout(probabilities: &[f32], rect: Rect) -> Result<(), String> {
    if probabilities.len() != MODEL_SIZE * MODEL_SIZE
        || rect.width < 1
        || rect.height < 1
        || rect.x + rect.width > MODEL_SIZE
        || rect.y + rect.height > MODEL_SIZE
    {
        return Err("mask-layout".into());
    }
    Ok(())
}

/// Two stages per frame: `update` works at mask resolution (the model's content rectangle,
/// for example 256 × 144) and `render` writes alpha at output resolution.
pub struct MatteRefiner {
    pub settings: MatteSettings,
    width: usize,
    height: usize,
    ready: bool,
    state: Vec<f32>,
    work: Vec<f32>,
    probe: Vec<f32>,
    luma: Vec<f32>,
    previous_luma: Vec<f32>,
    mean_i: Vec<f32>,
    mean_p: Vec<f32>,
    corr_ii: Vec<f32>,
    corr_ip: Vec<f32>,
    coef_a: Vec<f32>,
    coef_b: Vec<f32>,
    box_rows: Vec<f32>,
    box_columns: Vec<f64>,
    labels: Vec<i32>,
    sizes: Vec<i32>,
    stack: Vec<i32>,
    lut: [u8; LUT_SIZE],
    columns_for: usize,
    columns_grid: usize,
    columns: Vec<usize>,
    column_weights: Vec<f32>,
}

impl Default for MatteRefiner {
    fn default() -> Self {
        Self::new(MATTE_DEFAULTS)
    }
}

impl MatteRefiner {
    pub fn new(settings: MatteSettings) -> Self {
        let n = MODEL_SIZE * MODEL_SIZE;
        let mut lut = [0u8; LUT_SIZE];
        for (i, v) in lut.iter_mut().enumerate() {
            let t = ((i as f32 / (LUT_SIZE - 1) as f32 - settings.low) / (settings.high - settings.low).max(1e-6)).clamp(0.0, 1.0);
            *v = (t * t * (3.0 - 2.0 * t) * 255.0).round() as u8;
        }
        MatteRefiner {
            settings,
            width: 0,
            height: 0,
            ready: false,
            state: vec![0.0; n],
            work: vec![0.0; n],
            probe: vec![0.0; n],
            luma: vec![0.0; n],
            previous_luma: vec![0.0; n],
            mean_i: vec![0.0; n],
            mean_p: vec![0.0; n],
            corr_ii: vec![0.0; n],
            corr_ip: vec![0.0; n],
            coef_a: vec![0.0; n],
            coef_b: vec![0.0; n],
            box_rows: vec![0.0; n],
            box_columns: vec![0.0; MODEL_SIZE],
            labels: vec![0; n],
            sizes: vec![0; n + 1],
            stack: vec![0; n],
            lut,
            columns_for: 0,
            columns_grid: 0,
            columns: Vec::new(),
            column_weights: Vec::new(),
        }
    }

    /// Forgets the history, for example after a camera change or a new region.
    pub fn reset(&mut self) {
        self.ready = false;
    }

    /// Smoothed and cleaned probability at mask resolution, for tests and diagnostics.
    pub fn mask(&self) -> (usize, usize, &[f32]) {
        (self.width, self.height, &self.work[..self.width * self.height])
    }

    /// Bounds of the person regions in a model output without changing any state.
    pub fn locate(&mut self, probabilities: &[f32], rect: Rect) -> Result<Option<Bounds>, String> {
        check_layout(probabilities, rect)?;
        let mut i = 0;
        for y in 0..rect.height {
            let source = (rect.y + y) * MODEL_SIZE + rect.x;
            for &p in &probabilities[source..source + rect.width] {
                if !p.is_finite() {
                    return Err("mask-invalid".into());
                }
                self.probe[i] = p;
                i += 1;
            }
        }
        let mut probe = std::mem::take(&mut self.probe);
        let found = self.components(&mut probe, rect.width, rect.height, DETECTION, false);
        self.probe = probe;
        Ok(found)
    }

    /// Bounds of the current cleaned mask in grid pixels, or None without a person.
    pub fn bounds(&mut self) -> Option<Bounds> {
        if !self.ready {
            return None;
        }
        let mut work = std::mem::take(&mut self.work);
        let found = self.components(&mut work, self.width, self.height, self.settings.low, false);
        self.work = work;
        found
    }

    /// Mask-resolution stage. `probabilities` is the model output and `pixels` the RGB model
    /// input, both MODEL_SIZE × MODEL_SIZE; `rect` is the content area.
    pub fn update(&mut self, probabilities: &[f32], pixels: &[u8], rect: Rect, elapsed_ms: f32) -> Result<(), String> {
        let size = MODEL_SIZE;
        check_layout(probabilities, rect)?;
        if pixels.len() != size * size * 3 {
            return Err("mask-layout".into());
        }
        let (w, h) = (rect.width, rect.height);
        if w != self.width || h != self.height {
            self.width = w;
            self.height = h;
            self.ready = false;
        }
        let mut i = 0;
        for y in 0..h {
            let mut source = (rect.y + y) * size + rect.x;
            for _ in 0..w {
                let p = probabilities[source];
                if !p.is_finite() {
                    return Err("mask-invalid".into());
                }
                self.work[i] = p.clamp(0.0, 1.0);
                let o = source * 3;
                self.luma[i] = pixels[o] as f32 * LR + pixels[o + 1] as f32 * LG + pixels[o + 2] as f32 * LB;
                i += 1;
                source += 1;
            }
        }
        let n = w * h;
        if !self.ready {
            self.state[..n].copy_from_slice(&self.work[..n]);
            self.ready = true;
        } else {
            // Exponential smoothing against flicker; local image change (movement) raises
            // the rate to 1 so that the matte never trails a moving person.
            let base = 1.0 - (-elapsed_ms.max(1.0) / self.settings.time_constant).exp();
            let gain = 1.0 / self.settings.motion;
            for j in 0..n {
                let change = (self.luma[j] - self.previous_luma[j]).abs();
                let k = (base + change * gain).min(1.0);
                self.state[j] += k * (self.work[j] - self.state[j]);
            }
        }
        self.previous_luma[..n].copy_from_slice(&self.luma[..n]);
        self.work[..n].copy_from_slice(&self.state[..n]);
        let mut work = std::mem::take(&mut self.work);
        self.components(&mut work, w, h, self.settings.low, true);
        self.work = work;
        self.coefficients();
        Ok(())
    }

    /// Output-resolution stage. `guide` is the RGB camera image of the region
    /// (width × height) that the last `update` saw. Its alpha goes to `target`
    /// (target_width × target_height, one byte per pixel) at left/top; alpha elsewhere
    /// becomes 0.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        guide: &[u8],
        width: usize,
        height: usize,
        target: &mut [u8],
        target_width: usize,
        target_height: usize,
        left: usize,
        top: usize,
    ) -> Result<(), String> {
        if !self.ready {
            return Err("matte-empty".into());
        }
        if width < 1
            || height < 1
            || left + width > target_width
            || top + height > target_height
            || guide.len() != width * height * 3
            || target.len() != target_width * target_height
        {
            return Err("matte-size".into());
        }
        if self.columns_for != width || self.columns_grid != self.width {
            self.prepare_columns(width);
        }
        let gw = self.width;
        let gh = self.height;
        let scale_y = gh as f32 / height as f32;
        let last = (LUT_SIZE - 1) as f32;
        let margin = self.settings.margin;
        target[..top * target_width].fill(0);
        target[(top + height) * target_width..].fill(0);
        let mut a0 = vec![0f32; width];
        let mut a1 = vec![0f32; width];
        let mut b0 = vec![0f32; width];
        let mut b1 = vec![0f32; width];
        let mut p0 = vec![0f32; width];
        let mut p1 = vec![0f32; width];
        let mut cached0 = usize::MAX;
        let mut cached1 = usize::MAX;
        for y in 0..height {
            let fy = ((y as f32 + 0.5) * scale_y - 0.5).max(0.0);
            let y0 = (fy as usize).min(gh - 1);
            let y1 = if y0 < gh - 1 { y0 + 1 } else { y0 };
            let wy = (fy - y0 as f32).min(1.0);
            if y0 != cached0 {
                if y0 == cached1 {
                    std::mem::swap(&mut a0, &mut a1);
                    std::mem::swap(&mut b0, &mut b1);
                    std::mem::swap(&mut p0, &mut p1);
                } else {
                    self.fill_row(y0, &mut a0, &mut b0, &mut p0, width);
                }
                cached0 = y0;
                cached1 = usize::MAX;
            }
            if y1 != cached1 {
                self.fill_row(y1, &mut a1, &mut b1, &mut p1, width);
                cached1 = y1;
            }
            let row = (top + y) * target_width;
            target[row..row + left].fill(0);
            target[row + left + width..row + target_width].fill(0);
            let out = &mut target[row + left..row + left + width];
            let guide_row = &guide[y * width * 3..(y + 1) * width * 3];
            for x in 0..width {
                let a = a0[x] + wy * (a1[x] - a0[x]);
                let b = b0[x] + wy * (b1[x] - b0[x]);
                let p = p0[x] + wy * (p1[x] - p0[x]);
                let g = &guide_row[x * 3..x * 3 + 3];
                let mut q = a * (g[0] as f32 * LR + g[1] as f32 * LG + g[2] as f32 * LB) + b;
                // Image edges may move the boundary only near the model's own boundary.
                q = q.clamp(p - margin, p + margin);
                let k = ((q * last + 0.5) as i32).clamp(0, last as i32);
                out[x] = self.lut[k as usize];
            }
        }
        let _ = gw;
        Ok(())
    }

    // Labels person regions (4-connected, values at or above `threshold`). With `clean`,
    // removes regions smaller than `settings.island` of the largest one from `values`.
    // Returns the bounds of the remaining regions.
    fn components(&mut self, values: &mut [f32], w: usize, h: usize, threshold: f32, clean: bool) -> Option<Bounds> {
        let n = w * h;
        let labels = &mut self.labels;
        let sizes = &mut self.sizes;
        let stack = &mut self.stack;
        labels[..n].fill(0);
        let mut count = 0i32;
        let mut largest = 0i32;
        for start in 0..n {
            if labels[start] != 0 || values[start] < threshold {
                continue;
            }
            count += 1;
            let label = count;
            let mut top = 0usize;
            let mut size = 0i32;
            labels[start] = label;
            stack[top] = start as i32;
            top += 1;
            while top > 0 {
                top -= 1;
                let p = stack[top] as usize;
                size += 1;
                let x = p % w;
                let visit =|q: usize, labels: &mut [i32], stack: &mut [i32], top: &mut usize| {
                    if labels[q] == 0 && values[q] >= threshold {
                        labels[q] = label;
                        stack[*top] = q as i32;
                        *top += 1;
                    }
                };
                if x > 0 {
                    visit(p - 1, labels, stack, &mut top);
                }
                if x < w - 1 {
                    visit(p + 1, labels, stack, &mut top);
                }
                if p >= w {
                    visit(p - w, labels, stack, &mut top);
                }
                if p + w < n {
                    visit(p + w, labels, stack, &mut top);
                }
            }
            sizes[label as usize] = size;
            largest = largest.max(size);
        }
        let limit = (largest as f32 * self.settings.island).max(1.0);
        let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
        for p in 0..n {
            let label = labels[p];
            if label == 0 {
                continue;
            }
            if (sizes[label as usize] as f32) < limit {
                if clean {
                    values[p] = 0.0;
                }
                continue;
            }
            let x = p % w;
            let y = p / w;
            x0 = x0.min(x);
            x1 = x1.max(x + 1);
            y0 = y0.min(y);
            y1 = y1.max(y + 1);
        }
        if (largest as f32) < MINIMUM_PERSON * n as f32 || x1 <= x0 {
            return None;
        }
        Some(Bounds { x0, y0, x1, y1 })
    }

    // Guided filter (He, Sun, Tang) at mask resolution with the luminance as guide. The
    // coefficients are later interpolated to output resolution, as in the fast guided
    // filter (He, Sun 2015), so that edges follow the camera image.
    fn coefficients(&mut self) {
        let n = self.width * self.height;
        let epsilon = self.settings.epsilon;
        let luma = std::mem::take(&mut self.luma);
        let work = std::mem::take(&mut self.work);
        let mut mean_i = std::mem::take(&mut self.mean_i);
        let mut mean_p = std::mem::take(&mut self.mean_p);
        let mut corr_ii = std::mem::take(&mut self.corr_ii);
        let mut corr_ip = std::mem::take(&mut self.corr_ip);
        let mut coef_a = std::mem::take(&mut self.coef_a);
        let mut coef_b = std::mem::take(&mut self.coef_b);
        self.box_mean(&luma, &mut mean_i);
        self.box_mean(&work, &mut mean_p);
        for i in 0..n {
            coef_a[i] = luma[i] * luma[i];
        }
        self.box_mean(&coef_a, &mut corr_ii);
        for i in 0..n {
            coef_a[i] = luma[i] * work[i];
        }
        self.box_mean(&coef_a, &mut corr_ip);
        for i in 0..n {
            let mi = mean_i[i];
            let a = (corr_ip[i] - mi * mean_p[i]) / (corr_ii[i] - mi * mi + epsilon);
            corr_ii[i] = a;
            corr_ip[i] = mean_p[i] - a * mi;
        }
        self.box_mean(&corr_ii, &mut coef_a);
        self.box_mean(&corr_ip, &mut coef_b);
        self.luma = luma;
        self.work = work;
        self.mean_i = mean_i;
        self.mean_p = mean_p;
        self.corr_ii = corr_ii;
        self.corr_ip = corr_ip;
        self.coef_a = coef_a;
        self.coef_b = coef_b;
    }

    // Normalised box mean with radius `settings.radius`, shrinking at the borders.
    fn box_mean(&mut self, source: &[f32], target: &mut [f32]) {
        let (w, h) = (self.width, self.height);
        let r = self.settings.radius;
        let rows = &mut self.box_rows;
        let columns = &mut self.box_columns;
        for y in 0..h {
            let row = y * w;
            let mut sum = 0f32;
            for k in 0..=r.min(w - 1) {
                sum += source[row + k];
            }
            for x in 0..w {
                let count = ((x + r).min(w - 1) - x.saturating_sub(r) + 1) as f32;
                rows[row + x] = sum / count;
                if x + r + 1 < w {
                    sum += source[row + x + r + 1];
                }
                if x >= r {
                    sum -= source[row + x - r];
                }
            }
        }
        columns[..w].fill(0.0);
        for k in 0..=r.min(h - 1) {
            let row = k * w;
            for x in 0..w {
                columns[x] += rows[row + x] as f64;
            }
        }
        for y in 0..h {
            let count = ((y + r).min(h - 1) - y.saturating_sub(r) + 1) as f64;
            let row = y * w;
            for x in 0..w {
                target[row + x] = (columns[x] / count) as f32;
            }
            if y + r + 1 < h {
                let add = (y + r + 1) * w;
                for x in 0..w {
                    columns[x] += rows[add + x] as f64;
                }
            }
            if y >= r {
                let remove = (y - r) * w;
                for x in 0..w {
                    columns[x] -= rows[remove + x] as f64;
                }
            }
        }
    }

    fn prepare_columns(&mut self, width: usize) {
        let gw = self.width;
        self.columns.resize(width, 0);
        self.column_weights.resize(width, 0.0);
        let scale_x = gw as f32 / width as f32;
        for x in 0..width {
            let fx = ((x as f32 + 0.5) * scale_x - 0.5).max(0.0);
            let x0 = (fx as usize).min(gw - 1);
            self.columns[x] = x0;
            self.column_weights[x] = if x0 < gw - 1 { (fx - x0 as f32).min(1.0) } else { 0.0 };
        }
        self.columns_for = width;
        self.columns_grid = gw;
    }

    // Interpolates one grid row of the coefficients and the probability horizontally.
    fn fill_row(&self, grid_row: usize, a: &mut [f32], b: &mut [f32], p: &mut [f32], width: usize) {
        let offset = grid_row * self.width;
        let last = self.width - 1;
        for x in 0..width {
            let column = self.columns[x];
            let c = offset + column;
            let next = if column < last { c + 1 } else { c };
            let t = self.column_weights[x];
            a[x] = self.coef_a[c] + t * (self.coef_a[next] - self.coef_a[c]);
            b[x] = self.coef_b[c] + t * (self.coef_b[next] - self.coef_b[c]);
            p[x] = self.work[c] + t * (self.work[next] - self.work[c]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_rect_keeps_the_aspect_ratio_centred() {
        assert_eq!(model_rect(960, 540), Rect { x: 0, y: 56, width: 256, height: 144 });
        assert_eq!(model_rect(300, 300), Rect { x: 0, y: 0, width: 256, height: 256 });
        assert_eq!(model_rect(100, 400), Rect { x: 96, y: 0, width: 64, height: 256 });
    }

    #[test]
    fn regions_frame_the_person_with_head_room() {
        // A person in the middle of a 960 × 540 frame, touching the lower edge.
        let person = Bounds { x0: 400, y0: 200, x1: 560, y1: 540 };
        let region = choose_region(person, 960, 540);
        assert_eq!(region.y + region.height, 540, "{region:?}");
        assert!(region.y < 200 && region.width == region.height, "{region:?}");
        assert!(region.x <= 400 && region.x + region.width >= 560, "{region:?}");
        assert!(region_fits(person, region, 960, 540, false));
        // A person filling the frame gets the whole frame.
        assert_eq!(choose_region(Bounds { x0: 10, y0: 5, x1: 950, y1: 540 }, 960, 540), Rect { x: 0, y: 0, width: 960, height: 540 });
        // Bounds at the inner region edge do not fit any more.
        let small = Rect { x: 300, y: 100, width: 300, height: 300 };
        assert!(!region_fits(Bounds { x0: 301, y0: 150, x1: 400, y1: 300 }, small, 960, 540, false));
        assert_eq!(
            bounds_in_frame(Bounds { x0: 0, y0: 0, x1: 128, y1: 72 }, Rect { x: 0, y: 56, width: 256, height: 144 }, Rect { x: 0, y: 0, width: 960, height: 540 }),
            Bounds { x0: 0, y0: 0, x1: 480, y1: 270 }
        );
    }

    fn uniform(p: f32) -> Vec<f32> {
        vec![p; MODEL_SIZE * MODEL_SIZE]
    }

    #[test]
    fn smoothing_converges_with_the_time_constant_and_follows_movement() {
        let rect = Rect { x: 0, y: 0, width: 16, height: 16 };
        let pixels = vec![128u8; MODEL_SIZE * MODEL_SIZE * 3];
        let mut refiner = MatteRefiner::default();
        refiner.update(&uniform(1.0), &pixels, rect, 66.0).unwrap();
        assert!(refiner.mask().2.iter().all(|&v| v == 1.0), "the first frame is taken over directly");
        // The model suddenly says "background": after one 70 ms step the value moves by
        // 1 - e^-1 ≈ 0.632, not at once (no flicker on a single bad frame).
        refiner.update(&uniform(0.0), &pixels, rect, 70.0).unwrap();
        let v = refiner.mask().2[0];
        assert!((v - (-1f32).exp()).abs() < 1e-4, "{v}");
        // A local luminance change of 0.08 or more follows the model immediately.
        let moved = vec![160u8; MODEL_SIZE * MODEL_SIZE * 3];
        refiner.update(&uniform(1.0), &moved, rect, 1.0).unwrap();
        // Small islands are removed, so test the value, not the whole mask.
        assert!((refiner.mask().2[0] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn small_islands_are_removed_and_bounds_found() {
        let rect = Rect { x: 0, y: 0, width: 100, height: 100 };
        let mut p = uniform(0.0);
        for y in 20..80 {
            for x in 30..70 {
                p[y * MODEL_SIZE + x] = 0.9;
            }
        }
        // A 2 × 2 island far away (4 < 5 % of 2400).
        for (x, y) in [(90, 5), (91, 5), (90, 6), (91, 6)] {
            p[y * MODEL_SIZE + x] = 0.9;
        }
        let pixels = vec![100u8; MODEL_SIZE * MODEL_SIZE * 3];
        let mut refiner = MatteRefiner::default();
        assert_eq!(refiner.locate(&p, rect).unwrap(), Some(Bounds { x0: 30, y0: 20, x1: 70, y1: 80 }));
        refiner.update(&p, &pixels, rect, 66.0).unwrap();
        let (_, _, mask) = refiner.mask();
        assert_eq!(mask[5 * 100 + 90], 0.0);
        assert_eq!(refiner.bounds(), Some(Bounds { x0: 30, y0: 20, x1: 70, y1: 80 }));
        // Nothing found in an empty output.
        assert_eq!(refiner.locate(&uniform(0.1), rect).unwrap(), None);
        // Malformed outputs fail closed.
        let mut bad = uniform(0.5);
        bad[3] = f32::NAN;
        assert!(refiner.update(&bad, &pixels, rect, 10.0).is_err());
    }

    #[test]
    fn guided_filter_snaps_the_edge_to_the_image_edge() {
        // The image has a sharp edge at x = 50; the model's probability ramps softly from
        // x = 40 to x = 60. The refined matte follows the image edge.
        // The image edge (x = 46) is three pixels left of the point where the model's soft
        // ramp crosses 0.55 (x = 49): the refined matte moves its edge onto the image edge.
        let edge = 46;
        let rect = Rect { x: 0, y: 0, width: 100, height: 20 };
        let mut p = uniform(0.0);
        let mut pixels = vec![0u8; MODEL_SIZE * MODEL_SIZE * 3];
        let ramp = |x: usize| ((60.0 - x as f32) / 20.0).clamp(0.0, 1.0);
        let shade = |x: usize| if x < edge { 220 } else { 30 };
        for y in 0..20 {
            for x in 0..100 {
                p[y * MODEL_SIZE + x] = ramp(x);
                pixels[(y * MODEL_SIZE + x) * 3..(y * MODEL_SIZE + x) * 3 + 3].fill(shade(x));
            }
        }
        let mut refiner = MatteRefiner::default();
        refiner.update(&p, &pixels, rect, 66.0).unwrap();
        let mut guide = vec![0u8; 100 * 20 * 3];
        for y in 0..20 {
            for x in 0..100 {
                guide[(y * 100 + x) * 3..(y * 100 + x) * 3 + 3].fill(shade(x));
            }
        }
        let mut alpha = vec![7u8; 100 * 20];
        refiner.render(&guide, 100, 20, &mut alpha, 100, 20, 0, 0).unwrap();
        let row = &alpha[10 * 100..11 * 100];
        assert_eq!(row[40], 255, "{row:?}");
        assert_eq!(row[56], 0, "{row:?}");
        // Exactly what the browser's MatteRefiner (matte.ts) renders for this input.
        let browser = [236, 211, 172, 122, 67, 19];
        assert!(row[..edge].iter().all(|&a| a == 255), "{row:?}");
        assert_eq!(&row[edge..edge + 6], &browser, "{row:?}");
        assert!(row[edge + 6..].iter().all(|&a| a == 0), "{row:?}");
        // The image edge pulls the matte down on its dark side compared with the bare model.
        let plain: Vec<u8> = (0..100).map(|x| refiner.lut[(ramp(x) * 1023.0 + 0.5) as usize]).collect();
        assert!((edge..edge + 4).all(|x| row[x] < plain[x]), "{plain:?}");
        // Alpha outside the rendered area becomes 0.
        let mut target = vec![9u8; 120 * 30];
        refiner.render(&guide, 100, 20, &mut target, 120, 30, 10, 5).unwrap();
        assert_eq!(target[0], 0);
        assert_eq!(target[29 * 120 + 119], 0);
        assert_eq!(target[15 * 120 + 10 + 44], 255);
    }

    /// Compares the whole pipeline (two frames of smoothing, islands, guided filter, render
    /// at another size with an offset) with the browser's matte.ts. Opt-in: needs the JSON
    /// written by a small Node script that runs matte.ts on the same inputs
    /// (`MATTE_TS_JSON=… cargo test --release -p vidconfer-core matches_matte_ts -- --ignored`).
    #[test]
    #[ignore]
    fn matches_matte_ts() {
        let path = std::env::var("MATTE_TS_JSON").expect("MATTE_TS_JSON");
        let json: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let expected: Vec<i32> = json["blob"].as_array().unwrap().iter().map(|v| v.as_i64().unwrap() as i32).collect();
        let s = MODEL_SIZE;
        let rect = Rect { x: 10, y: 30, width: 120, height: 80 };
        let frame = |shift: usize| {
            let mut p = vec![0f32; s * s];
            let mut pixels = vec![0u8; s * s * 3];
            for y in 0..s {
                for x in 0..s {
                    let dx = (x as f64 - 70.0 - shift as f64) / 30.0;
                    let dy = (y as f64 - 75.0) / 28.0;
                    p[y * s + x] = (1.2 - (dx * dx + dy * dy).sqrt() + 0.15 * (x as f64 * 0.9).sin() * (y as f64 * 0.7).cos()).clamp(0.0, 1.0) as f32;
                    let o = (y * s + x) * 3;
                    pixels[o] = ((x * 7 + y * 3 + shift * 5) % 256) as u8;
                    pixels[o + 1] = ((x * 3 + y * 11) % 256) as u8;
                    pixels[o + 2] = ((x * y + shift) % 256) as u8;
                }
            }
            (p, pixels)
        };
        let mut refiner = MatteRefiner::default();
        let (p, pixels) = frame(0);
        refiner.update(&p, &pixels, rect, 66.0).unwrap();
        let (p, pixels) = frame(3);
        refiner.update(&p, &pixels, rect, 66.0).unwrap();
        let (gw, gh, tw, th) = (300, 200, 320, 240);
        let mut guide = vec![0u8; gw * gh * 3];
        for y in 0..gh {
            for x in 0..gw {
                let o = (y * gw + x) * 3;
                guide[o] = ((x * 5 + y) % 256) as u8;
                guide[o + 1] = ((x + y * 2) % 256) as u8;
                guide[o + 2] = ((x * 3) % 256) as u8;
            }
        }
        let mut target = vec![0u8; tw * th];
        refiner.render(&guide, gw, gh, &mut target, tw, th, 7, 11).unwrap();
        assert_eq!(expected.len(), target.len());
        let diffs: Vec<i32> = target.iter().zip(&expected).map(|(&a, &b)| (a as i32 - b).abs()).collect();
        let max = *diffs.iter().max().unwrap();
        let differing = diffs.iter().filter(|&&d| d > 0).count();
        let sum: i64 = target.iter().map(|&a| a as i64).sum();
        let expected_sum: i64 = expected.iter().map(|&a| a as i64).sum();
        eprintln!("matte.ts comparison: max difference {max}, {differing} of {} values differ, sums {sum} / {expected_sum}", target.len());
        assert!(max <= 2 && differing * 100 < target.len(), "max {max}, {differing} differ");
    }
}
