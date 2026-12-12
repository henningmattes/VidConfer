//! Pixel work for the background replacement: I420 ⇄ RGB (BT.601, limited range like
//! libyuv), resampling with a tent filter (area-like when shrinking, bilinear when
//! enlarging), cover-fit of own pictures, the background blur, compositing and loading of
//! own background pictures with the limits of the web app.

use std::path::Path;

/// An 8-bit RGB picture, 3 bytes per pixel, rows without padding.
#[derive(Clone, PartialEq, Eq)]
pub struct Rgb {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

impl std::fmt::Debug for Rgb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Rgb({} × {})", self.width, self.height)
    }
}

impl Rgb {
    pub fn new(width: usize, height: usize) -> Rgb {
        Rgb { width, height, data: vec![0; width * height * 3] }
    }

    pub fn filled(width: usize, height: usize, color: [u8; 3]) -> Rgb {
        let mut data = Vec::with_capacity(width * height * 3);
        for _ in 0..width * height {
            data.extend_from_slice(&color);
        }
        Rgb { width, height, data }
    }

    pub fn pixel(&self, x: usize, y: usize) -> [u8; 3] {
        let o = (y * self.width + x) * 3;
        [self.data[o], self.data[o + 1], self.data[o + 2]]
    }

    /// A copy of a rectangle.
    pub fn crop(&self, x: usize, y: usize, width: usize, height: usize) -> Rgb {
        let mut data = Vec::with_capacity(width * height * 3);
        for row in y..y + height {
            let start = (row * self.width + x) * 3;
            data.extend_from_slice(&self.data[start..start + width * 3]);
        }
        Rgb { width, height, data }
    }
}

/// A planar I420 picture without row padding (chroma planes of (w+1)/2 × (h+1)/2).
#[derive(Clone, PartialEq, Eq)]
pub struct Yuv {
    pub width: usize,
    pub height: usize,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
}

impl std::fmt::Debug for Yuv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Yuv({} × {})", self.width, self.height)
    }
}

impl Yuv {
    pub fn chroma_width(&self) -> usize {
        self.width.div_ceil(2)
    }

    /// Copies planes with arbitrary strides.
    #[allow(clippy::too_many_arguments)]
    pub fn from_planes(width: usize, height: usize, y: &[u8], sy: usize, u: &[u8], su: usize, v: &[u8], sv: usize) -> Yuv {
        let (cw, ch) = (width.div_ceil(2), height.div_ceil(2));
        let pack = |plane: &[u8], stride: usize, w: usize, h: usize| {
            let mut out = Vec::with_capacity(w * h);
            for row in 0..h {
                out.extend_from_slice(&plane[row * stride..row * stride + w]);
            }
            out
        };
        Yuv { width, height, y: pack(y, sy, width, height), u: pack(u, su, cw, ch), v: pack(v, sv, cw, ch) }
    }

    pub fn to_rgb(&self) -> Rgb {
        let (w, h) = (self.width, self.height);
        let cw = self.chroma_width();
        let mut out = Rgb::new(w, h);
        for row in 0..h {
            let yr = &self.y[row * w..(row + 1) * w];
            let ur = &self.u[(row / 2) * cw..(row / 2) * cw + cw];
            let vr = &self.v[(row / 2) * cw..(row / 2) * cw + cw];
            let o = &mut out.data[row * w * 3..(row + 1) * w * 3];
            for x in 0..w {
                let [r, g, b] = yuv_to_rgb(yr[x], ur[x / 2], vr[x / 2]);
                o[x * 3] = r;
                o[x * 3 + 1] = g;
                o[x * 3 + 2] = b;
            }
        }
        out
    }

    pub fn from_rgb(rgb: &Rgb) -> Yuv {
        let (w, h) = (rgb.width, rgb.height);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let mut y = vec![0u8; w * h];
        let mut u = vec![0u8; cw * ch];
        let mut v = vec![0u8; cw * ch];
        for (i, p) in rgb.data.chunks_exact(3).enumerate() {
            let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
            y[i] = (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8;
        }
        for cy in 0..ch {
            for cx in 0..cw {
                let (mut r, mut g, mut b, mut n) = (0i32, 0i32, 0i32, 0i32);
                for yy in cy * 2..(cy * 2 + 2).min(h) {
                    for xx in cx * 2..(cx * 2 + 2).min(w) {
                        let o = (yy * w + xx) * 3;
                        r += rgb.data[o] as i32;
                        g += rgb.data[o + 1] as i32;
                        b += rgb.data[o + 2] as i32;
                        n += 1;
                    }
                }
                let (r, g, b) = ((r + n / 2) / n, (g + n / 2) / n, (b + n / 2) / n);
                u[cy * cw + cx] = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128).clamp(0, 255) as u8;
                v[cy * cw + cx] = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128).clamp(0, 255) as u8;
            }
        }
        Yuv { width: w, height: h, y, u, v }
    }

    /// A picture of one colour.
    pub fn filled(width: usize, height: usize, color: [u8; 3]) -> Yuv {
        let one = Yuv::from_rgb(&Rgb::filled(2, 2, color));
        let (cw, ch) = (width.div_ceil(2), height.div_ceil(2));
        Yuv { width, height, y: vec![one.y[0]; width * height], u: vec![one.u[0]; cw * ch], v: vec![one.v[0]; cw * ch] }
    }
}

pub fn yuv_to_rgb(y: u8, u: u8, v: u8) -> [u8; 3] {
    let c = y as i32 - 16;
    let d = u as i32 - 128;
    let e = v as i32 - 128;
    let r = (298 * c + 409 * e + 128) >> 8;
    let g = (298 * c - 100 * d - 208 * e + 128) >> 8;
    let b = (298 * c + 516 * d + 128) >> 8;
    [r.clamp(0, 255) as u8, g.clamp(0, 255) as u8, b.clamp(0, 255) as u8]
}

/// Taps of a tent filter along one axis: for each output sample the first source index and
/// normalised weights. Source indices outside the picture repeat the edge pixels.
fn axis_taps(start: f64, len: f64, size: usize, out: usize) -> Vec<(usize, Vec<f32>)> {
    let scale = len / out as f64;
    let support = scale.max(1.0);
    (0..out)
        .map(|i| {
            let center = start + (i as f64 + 0.5) * scale - 0.5;
            let lo = (center - support).floor() as i64 + 1;
            let hi = ((center + support).ceil() as i64 - 1).max(lo);
            let clamp = |j: i64| j.clamp(0, size as i64 - 1) as usize;
            // Clamped indices are monotonic, so the taps stay one contiguous range.
            let first = clamp(lo);
            let mut weights = vec![0f32; clamp(hi) - first + 1];
            for j in lo..=hi {
                let w = (1.0 - ((j as f64 - center).abs() / support)).max(0.0) as f32;
                weights[clamp(j) - first] += w;
            }
            let sum: f32 = weights.iter().sum();
            if sum > 0.0 {
                weights.iter_mut().for_each(|w| *w /= sum);
            } else {
                weights = vec![1.0];
            }
            (first, weights)
        })
        .collect()
}

/// Resamples the rectangle (x, y, w, h) of `src` (fractional pixels) to `out_w` × `out_h`.
pub fn resample(src: &Rgb, x: f64, y: f64, w: f64, h: f64, out_w: usize, out_h: usize) -> Rgb {
    let mut out = Rgb::new(out_w, out_h);
    if out_w == 0 || out_h == 0 || src.width == 0 || src.height == 0 {
        return out;
    }
    let xs = axis_taps(x, w, src.width, out_w);
    let ys = axis_taps(y, h, src.height, out_h);
    let row_lo = ys.iter().map(|(f, _)| *f).min().unwrap_or(0);
    let row_hi = ys.iter().map(|(f, w)| f + w.len()).max().unwrap_or(0).min(src.height);
    // Horizontal pass for the rows needed.
    let mut rows = vec![0f32; (row_hi - row_lo) * out_w * 3];
    for (r, row) in (row_lo..row_hi).enumerate() {
        let s = &src.data[row * src.width * 3..(row + 1) * src.width * 3];
        let o = &mut rows[r * out_w * 3..(r + 1) * out_w * 3];
        for (i, (first, weights)) in xs.iter().enumerate() {
            let (mut a, mut b, mut c) = (0f32, 0f32, 0f32);
            for (k, wgt) in weights.iter().enumerate() {
                let p = (first + k) * 3;
                a += s[p] as f32 * wgt;
                b += s[p + 1] as f32 * wgt;
                c += s[p + 2] as f32 * wgt;
            }
            o[i * 3] = a;
            o[i * 3 + 1] = b;
            o[i * 3 + 2] = c;
        }
    }
    let mut acc = vec![0f32; out_w * 3];
    for (j, (first, weights)) in ys.iter().enumerate() {
        let o = &mut out.data[j * out_w * 3..(j + 1) * out_w * 3];
        acc.fill(0.0);
        for (k, wgt) in weights.iter().enumerate() {
            let r = first + k - row_lo;
            let s = &rows[r * out_w * 3..(r + 1) * out_w * 3];
            for (a, v) in acc.iter_mut().zip(s) {
                *a += v * wgt;
            }
        }
        for (d, a) in o.iter_mut().zip(&acc) {
            *d = (a + 0.5).clamp(0.0, 255.0) as u8;
        }
    }
    out
}

/// CSS `object-fit: cover`: scales `src` to fill width × height and crops the overflow
/// evenly (the compositor of the web app draws own pictures like this).
pub fn cover(src: &Rgb, width: usize, height: usize) -> Rgb {
    let scale = (width as f64 / src.width as f64).max(height as f64 / src.height as f64);
    let (w, h) = (width as f64 / scale, height as f64 / scale);
    resample(src, (src.width as f64 - w) / 2.0, (src.height as f64 - h) / 2.0, w, h, width, height)
}

/// Blurs the background of `frame`. Pixels are weighted by how much they belong to the
/// background (255 - alpha), so the person does not bleed into the blurred surroundings.
/// Works at a quarter of the resolution with three box passes (close to a Gaussian with
/// σ ≈ 4.5 % of the picture height).
pub fn blur_background(frame: &Rgb, alpha: &[u8]) -> Rgb {
    let (w, h) = (frame.width, frame.height);
    let f = 4;
    let (sw, sh) = (w.div_ceil(f), h.div_ceil(f));
    // Weighted colour sums (premultiplied) and weights at quarter resolution.
    let mut small = vec![0f32; sw * sh * 4];
    for y in 0..h {
        let sy = y / f;
        for x in 0..w {
            let i = y * w + x;
            let weight = (255 - alpha[i]) as f32 + 1.0;
            let o = (sy * sw + x / f) * 4;
            small[o] += frame.data[i * 3] as f32 * weight;
            small[o + 1] += frame.data[i * 3 + 1] as f32 * weight;
            small[o + 2] += frame.data[i * 3 + 2] as f32 * weight;
            small[o + 3] += weight;
        }
    }
    let radius = ((sh as f32 / 30.0).round() as usize).max(2);
    let mut scratch = vec![0f32; small.len()];
    for _ in 0..3 {
        box_pass(&small, &mut scratch, sw, sh, radius, true);
        box_pass(&scratch, &mut small, sw, sh, radius, false);
    }
    let mut colours = Rgb::new(sw, sh);
    for (i, p) in small.chunks_exact(4).enumerate() {
        let weight = p[3].max(1e-3);
        for c in 0..3 {
            colours.data[i * 3 + c] = (p[c] / weight + 0.5).clamp(0.0, 255.0) as u8;
        }
    }
    resample(&colours, 0.0, 0.0, sw as f64, sh as f64, w, h)
}

/// One box blur pass with edge repetition over 4-channel float pixels.
fn box_pass(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize, horizontal: bool) {
    let (n, m) = if horizontal { (h, w) } else { (w, h) };
    let at = |line: usize, k: usize| if horizontal { (line * w + k) * 4 } else { (k * w + line) * 4 };
    let norm = 1.0 / (2 * r + 1) as f32;
    for line in 0..n {
        // The window [k - r, k + r] for k = 0, edges repeated.
        let mut sum = [0f32; 4];
        for d in 0..=2 * r {
            let k = (d as isize - r as isize).clamp(0, m as isize - 1) as usize;
            let idx = at(line, k);
            for c in 0..4 {
                sum[c] += src[idx + c];
            }
        }
        for k in 0..m {
            let o = at(line, k);
            for c in 0..4 {
                dst[o + c] = sum[c] * norm;
            }
            let add = at(line, (k + r + 1).min(m - 1));
            let remove = at(line, (k as isize - r as isize).max(0) as usize);
            for c in 0..4 {
                sum[c] += src[add + c] - src[remove + c];
            }
        }
    }
}

/// out = foreground · α + background · (1 − α), per pixel.
pub fn composite(foreground: &Rgb, background: &Rgb, alpha: &[u8]) -> Rgb {
    let mut out = Rgb::new(foreground.width, foreground.height);
    for (i, &a) in alpha.iter().enumerate() {
        let a = a as u32;
        for c in 0..3 {
            let o = i * 3 + c;
            out.data[o] = ((foreground.data[o] as u32 * a + background.data[o] as u32 * (255 - a) + 127) / 255) as u8;
        }
    }
    out
}

/// The web app's limits for own pictures (conference.ts `background()`).
pub const MAX_IMAGE_BYTES: u64 = 10_000_000;
pub const IMAGE_LIMIT_TEXT: &str = "Bitte ein PNG-, JPEG- oder WebP-Bild mit höchstens 10 MB auswählen.";
pub const IMAGE_FAILED_TEXT: &str = "Das Hintergrundbild konnte nicht geladen werden.";
/// Larger pictures are reduced once after loading; the sent picture is at most 1280 × 720.
const KEEP_LONG_SIDE: usize = 1920;

/// Loads an own background picture: PNG, JPEG or WebP (by content, not by name), at most
/// 10 MB, decoded with size limits, reduced to at most 1920 pixels on the long side.
pub fn load_image(path: &Path) -> Result<Rgb, String> {
    let size = std::fs::metadata(path).map_err(|_| IMAGE_FAILED_TEXT.to_owned())?.len();
    if size > MAX_IMAGE_BYTES {
        return Err(IMAGE_LIMIT_TEXT.into());
    }
    let bytes = std::fs::read(path).map_err(|_| IMAGE_FAILED_TEXT.to_owned())?;
    decode_image(&bytes)
}

pub fn decode_image(bytes: &[u8]) -> Result<Rgb, String> {
    use image::ImageFormat;
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return Err(IMAGE_LIMIT_TEXT.into());
    }
    let format = image::guess_format(bytes).map_err(|_| IMAGE_LIMIT_TEXT.to_owned())?;
    if !matches!(format, ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP) {
        return Err(IMAGE_LIMIT_TEXT.into());
    }
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().map_err(|_| IMAGE_FAILED_TEXT.to_owned())?.to_rgb8();
    let (w, h) = (decoded.width() as usize, decoded.height() as usize);
    if w == 0 || h == 0 {
        return Err(IMAGE_FAILED_TEXT.into());
    }
    let rgb = Rgb { width: w, height: h, data: decoded.into_raw() };
    let long = w.max(h);
    if long <= KEEP_LONG_SIDE {
        return Ok(rgb);
    }
    let scale = KEEP_LONG_SIDE as f64 / long as f64;
    let (nw, nh) = (((w as f64 * scale).round() as usize).max(1), ((h as f64 * scale).round() as usize).max(1));
    Ok(resample(&rgb, 0.0, 0.0, w as f64, h as f64, nw, nh))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yuv_round_trip_keeps_colours() {
        for colour in [[0u8, 0, 0], [255, 255, 255], [0x18, 0x37, 0x35], [0xd9, 0xe4, 0xd9], [200, 30, 60]] {
            let yuv = Yuv::filled(6, 4, colour);
            let back = yuv.to_rgb();
            for c in 0..3 {
                assert!((back.data[c] as i32 - colour[c] as i32).abs() <= 3, "{colour:?} -> {:?}", back.pixel(0, 0));
            }
        }
        // Odd sizes have rounded-up chroma planes.
        let yuv = Yuv::from_rgb(&Rgb::filled(5, 3, [10, 20, 30]));
        assert_eq!((yuv.u.len(), yuv.v.len()), (6, 6));
    }

    #[test]
    fn resampling_averages_when_shrinking_and_keeps_flat_colours() {
        let mut src = Rgb::new(8, 2);
        for x in 0..8 {
            let v = if x % 2 == 0 { 0 } else { 200 };
            for y in 0..2 {
                src.data[(y * 8 + x) * 3..(y * 8 + x) * 3 + 3].fill(v);
            }
        }
        // A 2:1 reduction of alternating columns gives (nearly) their mean, not aliasing.
        let small = resample(&src, 0.0, 0.0, 8.0, 2.0, 4, 1);
        for x in 0..4 {
            let v = small.pixel(x, 0)[0] as i32;
            assert!((v - 100).abs() <= 30, "{v}");
        }
        let flat = Rgb::filled(7, 5, [9, 99, 199]);
        assert_eq!(resample(&flat, 1.5, 0.5, 4.0, 3.0, 13, 11), Rgb::filled(13, 11, [9, 99, 199]));
    }

    #[test]
    fn cover_fills_and_crops_evenly() {
        // A 4:3 picture, left half red, right half blue, into 16:9: the top and bottom are
        // cropped, the halves stay halves.
        let mut src = Rgb::new(400, 300);
        for y in 0..300 {
            for x in 0..400 {
                let c = if x < 200 { [255, 0, 0] } else { [0, 0, 255] };
                src.data[(y * 400 + x) * 3..(y * 400 + x) * 3 + 3].copy_from_slice(&c);
            }
        }
        let out = cover(&src, 160, 90);
        assert_eq!((out.width, out.height), (160, 90));
        assert_eq!(out.pixel(10, 0), [255, 0, 0]);
        assert_eq!(out.pixel(150, 89), [0, 0, 255]);
        // A tall picture keeps its centre: rows of distinct colour, only the middle remains.
        let mut tall = Rgb::new(100, 300);
        for y in 0..300 {
            let c = if y < 100 { [0, 255, 0] } else if y < 200 { [9, 9, 9] } else { [0, 0, 255] };
            for x in 0..100 {
                tall.data[(y * 100 + x) * 3..(y * 100 + x) * 3 + 3].copy_from_slice(&c);
            }
        }
        let out = cover(&tall, 160, 90);
        assert_eq!(out.pixel(80, 0), [9, 9, 9]);
        assert_eq!(out.pixel(80, 89), [9, 9, 9]);
    }

    #[test]
    fn blur_removes_detail_and_ignores_the_person() {
        // Fine stripes in the background, a solid "person" block in the middle.
        let (w, h) = (320, 180);
        let mut frame = Rgb::new(w, h);
        let mut alpha = vec![0u8; w * h];
        for y in 0..h {
            for x in 0..w {
                let person = (130..190).contains(&x);
                let c = if person { [250, 0, 0] } else if (x / 4) % 2 == 0 { [255, 255, 255] } else { [0, 0, 0] };
                frame.data[(y * w + x) * 3..(y * w + x) * 3 + 3].copy_from_slice(&c);
                if person {
                    alpha[y * w + x] = 255;
                }
            }
        }
        let blurred = blur_background(&frame, &alpha);
        // The stripes become an even grey.
        for x in 30..100 {
            let [r, g, b] = blurred.pixel(x, 90);
            assert!((r as i32 - 128).abs() < 20 && (g as i32 - b as i32).abs() < 4, "{x}: {r} {g} {b}");
        }
        // The person's red does not bleed into the background next to it.
        let [r, g, _] = blurred.pixel(125, 90);
        assert!((r as i32 - g as i32).abs() < 25, "red halo: {r} {g}");
    }

    #[test]
    fn composite_mixes_by_alpha() {
        let fg = Rgb::filled(2, 1, [200, 100, 0]);
        let bg = Rgb::filled(2, 1, [0, 100, 200]);
        let out = composite(&fg, &bg, &[255, 0]);
        assert_eq!(out.pixel(0, 0), [200, 100, 0]);
        assert_eq!(out.pixel(1, 0), [0, 100, 200]);
        assert_eq!(composite(&fg, &bg, &[128, 128]).pixel(0, 0), [100, 100, 100]);
    }

    #[test]
    fn own_pictures_follow_the_web_limits() {
        let dir = std::env::temp_dir().join(format!("vidconfer-bg-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A real PNG decodes (written with the image crate).
        let png = dir.join("bild.png");
        image::RgbImage::from_pixel(64, 48, image::Rgb([1, 2, 3])).save(&png).unwrap();
        let rgb = load_image(&png).unwrap();
        assert_eq!((rgb.width, rgb.height, rgb.pixel(5, 5)), (64, 48, [1, 2, 3]));
        // Text named .png is rejected by content.
        let fake = dir.join("fake.png");
        std::fs::write(&fake, b"not a picture at all").unwrap();
        assert_eq!(load_image(&fake).unwrap_err(), IMAGE_LIMIT_TEXT);
        // Over 10 MB is rejected before reading.
        let big = dir.join("big.jpg");
        let file = std::fs::File::create(&big).unwrap();
        file.set_len(MAX_IMAGE_BYTES + 1).unwrap();
        drop(file);
        assert_eq!(load_image(&big).unwrap_err(), IMAGE_LIMIT_TEXT);
        // A truncated PNG fails cleanly.
        let bytes = std::fs::read(&png).unwrap();
        assert_eq!(decode_image(&bytes[..40]).unwrap_err(), IMAGE_FAILED_TEXT);
        assert!(load_image(&dir.join("missing.png")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
