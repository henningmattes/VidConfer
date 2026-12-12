//! YUV -> RGBA conversion for rendering path A (CPU) and the reference coefficients that the
//! WGSL shader of path B uses. Both paths use limited ("TV") range.

use eframe::egui::ColorImage;
use yuv::{
    YuvBiPlanarImage, YuvConversionMode, YuvPlanarImage, YuvRange, YuvStandardMatrix,
    yuv_nv12_to_rgba, yuv420_to_rgba,
};

use crate::synth::{Matrix, PixelFormat, YuvFrame};

/// Converts a frame into an existing RGBA image of the same size (no allocation).
pub fn yuv_to_rgba(frame: &YuvFrame, out: &mut ColorImage) {
    assert_eq!(out.resolution(), [frame.width as usize, frame.height as usize]);
    let matrix = match frame.matrix {
        Matrix::Bt601 => YuvStandardMatrix::Bt601,
        Matrix::Bt709 => YuvStandardMatrix::Bt709,
    };
    let (w, h) = (frame.width, frame.height);
    let rgba = out.as_raw_mut();
    let result = match frame.format {
        PixelFormat::I420 => yuv420_to_rgba(
            &YuvPlanarImage {
                y_plane: &frame.y,
                y_stride: w,
                u_plane: &frame.u,
                u_stride: w / 2,
                v_plane: &frame.v,
                v_stride: w / 2,
                width: w,
                height: h,
            },
            rgba,
            w * 4,
            YuvRange::Limited,
            matrix,
        ),
        PixelFormat::Nv12 => yuv_nv12_to_rgba(
            &YuvBiPlanarImage {
                y_plane: &frame.y,
                y_stride: w,
                uv_plane: &frame.u,
                uv_stride: w,
                width: w,
                height: h,
            },
            rgba,
            w * 4,
            YuvRange::Limited,
            matrix,
            YuvConversionMode::Balanced,
        ),
    };
    result.expect("yuv conversion");
}

/// Coefficients (Cr->R, Cb->G, Cr->G, Cb->B) for limited-range YUV.
pub fn coefficients(matrix: Matrix) -> [f32; 4] {
    let (kr, kb) = match matrix {
        Matrix::Bt601 => (0.299f32, 0.114f32),
        Matrix::Bt709 => (0.2126, 0.0722),
    };
    let kg = 1.0 - kr - kb;
    [
        2.0 * (1.0 - kr),
        2.0 * (1.0 - kb) * kb / kg,
        2.0 * (1.0 - kr) * kr / kg,
        2.0 * (1.0 - kb),
    ]
}

/// Scalar reference of the shader maths for one pixel (inputs 0..=255).
pub fn reference_pixel(y: u8, u: u8, v: u8, matrix: Matrix) -> [u8; 3] {
    let [rv, gu, gv, bu] = coefficients(matrix);
    let yy = (y as f32 - 16.0) / 219.0;
    let cb = (u as f32 - 128.0) / 224.0;
    let cr = (v as f32 - 128.0) / 224.0;
    let to8 = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
    [to8(yy + rv * cr), to8(yy - gu * cb - gv * cr), to8(yy + bu * cb)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simd_conversion_matches_shader_reference() {
        for (format, matrix) in [(PixelFormat::I420, Matrix::Bt601), (PixelFormat::Nv12, Matrix::Bt709)] {
            let mut f = YuvFrame::new(format, matrix, 64, 32);
            for (i, y) in f.y.iter_mut().enumerate() {
                *y = 16 + (i % 219) as u8;
            }
            match format {
                PixelFormat::I420 => {
                    f.u.fill(90);
                    f.v.fill(170);
                }
                PixelFormat::Nv12 => {
                    for px in f.u.chunks_exact_mut(2) {
                        px[0] = 90;
                        px[1] = 170;
                    }
                }
            }
            let mut out = ColorImage::filled([64, 32], eframe::egui::Color32::BLACK);
            yuv_to_rgba(&f, &mut out);
            let mut max_err = 0i32;
            for (i, px) in out.pixels().iter().enumerate() {
                let r = reference_pixel(f.y[i], 90, 170, matrix);
                for c in 0..3 {
                    let got = [px.r(), px.g(), px.b()][c] as i32;
                    max_err = max_err.max((got - r[c] as i32).abs());
                }
                assert_eq!(px.a(), 255);
            }
            assert!(max_err <= 3, "{format:?}: max channel error {max_err}");
        }
    }
}
