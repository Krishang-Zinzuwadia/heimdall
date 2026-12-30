//! ONNX input preprocessing scaffolding: face crop expansion, letterboxing,
//! RGB normalisation, and CHW tensor layout (`docs/02` §3.5).

use crate::manifest::ModelInputSpec;
use crate::observation::FaceBox;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PreprocessError {
    #[error("frame pixel buffer is missing or has the wrong size")]
    InvalidFrame,
    #[error("crop box is invalid")]
    InvalidCrop,
    #[error("model input spec is invalid: {0}")]
    InvalidSpec(String),
}

/// Pixel-space crop rectangle `[x0, x1) x [y0, y1)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CropBox {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl CropBox {
    pub fn width(&self) -> f32 {
        (self.x1 - self.x0).max(0.0)
    }

    pub fn height(&self) -> f32 {
        (self.y1 - self.y0).max(0.0)
    }

    pub fn is_valid(&self) -> bool {
        self.width() > 0.5 && self.height() > 0.5
    }

    /// Clamps the crop to `[0, max_w] x [0, max_h]`.
    pub fn clamp_to(&self, max_w: f32, max_h: f32) -> CropBox {
        CropBox {
            x0: self.x0.clamp(0.0, max_w),
            y0: self.y0.clamp(0.0, max_h),
            x1: self.x1.clamp(0.0, max_w),
            y1: self.y1.clamp(0.0, max_h),
        }
    }
}

/// Expands a normalised face box by `expand` (e.g. 0.25 → 25% larger on each
/// dimension) and returns a pixel-space crop clamped to the frame.
pub fn expand_face_crop(face: &FaceBox, frame_w: u32, frame_h: u32, expand: f32) -> CropBox {
    let fw = frame_w as f32;
    let fh = frame_h as f32;
    let (cx, cy) = face.center();
    let half_w = face.w * fw * (1.0 + expand) * 0.5;
    let half_h = face.h * fh * (1.0 + expand) * 0.5;
    let cx_px = cx * fw;
    let cy_px = cy * fh;
    CropBox { x0: cx_px - half_w, y0: cy_px - half_h, x1: cx_px + half_w, y1: cy_px + half_h }
        .clamp_to(fw, fh)
}

/// Letterbox placement of a source image inside the model input.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Letterbox {
    pub src_w: u32,
    pub src_h: u32,
    pub dst_w: u32,
    pub dst_h: u32,
    pub scale: f32,
    pub resize_w: u32,
    pub resize_h: u32,
    pub pad_x: u32,
    pub pad_y: u32,
}

/// Computes aspect-preserving letterbox dimensions and padding.
pub fn letterbox_params(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Letterbox {
    let sw = src_w.max(1) as f32;
    let sh = src_h.max(1) as f32;
    let dw = dst_w.max(1);
    let dh = dst_h.max(1);
    let scale = (dw as f32 / sw).min(dh as f32 / sh);
    let resize_w = ((sw * scale).round() as u32).clamp(1, dw);
    let resize_h = ((sh * scale).round() as u32).clamp(1, dh);
    Letterbox {
        src_w: src_w.max(1),
        src_h: src_h.max(1),
        dst_w: dw,
        dst_h: dh,
        scale,
        resize_w,
        resize_h,
        pad_x: (dw - resize_w) / 2,
        pad_y: (dh - resize_h) / 2,
    }
}

/// Crops, resizes (letterboxed or stretched), normalises
/// (`pixel * scale - mean` over `std`), and lays out the result in CHW order
/// `[C, H, W]` (batch dimension added by the runtime).
pub fn preprocess_crop_to_chw(
    rgb: &[u8],
    frame_w: u32,
    frame_h: u32,
    crop: CropBox,
    spec: &ModelInputSpec,
) -> Result<Vec<f32>, PreprocessError> {
    if spec.width == 0 || spec.height == 0 || spec.channels != 3 {
        return Err(PreprocessError::InvalidSpec("only 3-channel RGB inputs are supported".into()));
    }
    if frame_w == 0 || frame_h == 0 {
        return Err(PreprocessError::InvalidFrame);
    }
    if !crop.is_valid() {
        return Err(PreprocessError::InvalidCrop);
    }
    let expected = (frame_w as usize) * (frame_h as usize) * 3;
    if rgb.len() < expected {
        return Err(PreprocessError::InvalidFrame);
    }
    if spec.letterbox {
        letterbox_crop_to_chw(rgb, frame_w, frame_h, crop, spec)
    } else {
        Ok(stretch_crop_to_chw(rgb, frame_w, frame_h, crop, spec))
    }
}

fn letterbox_crop_to_chw(
    rgb: &[u8],
    frame_w: u32,
    frame_h: u32,
    crop: CropBox,
    spec: &ModelInputSpec,
) -> Result<Vec<f32>, PreprocessError> {
    let crop_w = crop.width().ceil().max(1.0) as u32;
    let crop_h = crop.height().ceil().max(1.0) as u32;
    let lb = letterbox_params(crop_w, crop_h, spec.width, spec.height);
    let dst_w = spec.width as usize;
    let dst_h = spec.height as usize;
    let plane = dst_w * dst_h;
    let mut out = vec![0.0_f32; plane * 3];

    let mean = |i: usize| spec.mean.get(i).copied().unwrap_or(0.0);
    let std = |i: usize| spec.std.get(i).copied().unwrap_or(1.0).max(1e-6);
    let scale = spec.scale;

    for dy in 0..dst_h {
        let ry_u = dy as i64 - lb.pad_y as i64;
        if ry_u < 0 || ry_u >= lb.resize_h as i64 {
            continue;
        }
        let src_ry = (ry_u as f32 + 0.5) / lb.resize_h as f32 * crop_h as f32;
        let sy = (crop.y0 + src_ry).floor().clamp(0.0, (frame_h as f32 - 1.0).max(0.0)) as u32;
        for dx in 0..dst_w {
            let rx_u = dx as i64 - lb.pad_x as i64;
            if rx_u < 0 || rx_u >= lb.resize_w as i64 {
                continue;
            }
            let src_rx = (rx_u as f32 + 0.5) / lb.resize_w as f32 * crop_w as f32;
            let sx = (crop.x0 + src_rx).floor().clamp(0.0, (frame_w as f32 - 1.0).max(0.0)) as u32;
            let src_idx = ((sy as usize) * (frame_w as usize) + sx as usize) * 3;
            if src_idx + 2 >= rgb.len() {
                continue;
            }
            let dst_idx = dy * dst_w + dx;
            for c in 0..3 {
                out[c * plane + dst_idx] = (rgb[src_idx + c] as f32 * scale - mean(c)) / std(c);
            }
        }
    }
    Ok(out)
}

fn stretch_crop_to_chw(
    rgb: &[u8],
    frame_w: u32,
    frame_h: u32,
    crop: CropBox,
    spec: &ModelInputSpec,
) -> Vec<f32> {
    let dst_w = spec.width as usize;
    let dst_h = spec.height as usize;
    let plane = dst_w * dst_h;
    let mut out = vec![0.0_f32; plane * 3];
    let mean = |i: usize| spec.mean.get(i).copied().unwrap_or(0.0);
    let std = |i: usize| spec.std.get(i).copied().unwrap_or(1.0).max(1e-6);
    let scale = spec.scale;
    let fw = frame_w as usize;
    let fh = frame_h as usize;
    let max_x = (frame_w as f32 - 1.0).max(0.0);
    let max_y = (frame_h as f32 - 1.0).max(0.0);
    let crop_w = crop.width();
    let crop_h = crop.height();

    for dy in 0..dst_h {
        let src_y = crop.y0 + (dy as f32 + 0.5) * crop_h / dst_h as f32 - 0.5;
        let sy = src_y.clamp(0.0, max_y);
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(fh - 1);
        let fy = sy - y0 as f32;
        for dx in 0..dst_w {
            let src_x = crop.x0 + (dx as f32 + 0.5) * crop_w / dst_w as f32 - 0.5;
            let sx = src_x.clamp(0.0, max_x);
            let x0 = sx.floor() as usize;
            let x1 = (x0 + 1).min(fw - 1);
            let fx = sx - x0 as f32;
            let p00 = (y0 * fw + x0) * 3;
            let p10 = (y0 * fw + x1) * 3;
            let p01 = (y1 * fw + x0) * 3;
            let p11 = (y1 * fw + x1) * 3;
            let di = dy * dst_w + dx;
            for c in 0..3 {
                let top = rgb[p00 + c] as f32 * (1.0 - fx) + rgb[p10 + c] as f32 * fx;
                let bottom = rgb[p01 + c] as f32 * (1.0 - fx) + rgb[p11 + c] as f32 * fx;
                let value = top * (1.0 - fy) + bottom * fy;
                out[c * plane + di] = (value * scale - mean(c)) / std(c);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(letterbox: bool) -> ModelInputSpec {
        ModelInputSpec {
            width: 2,
            height: 2,
            channels: 3,
            rgb: true,
            scale: 0.5,
            mean: vec![10.0, 20.0, 30.0],
            std: vec![2.0, 2.0, 2.0],
            letterbox,
        }
    }

    fn assert_close(actual: f32, expected: f32) {
        assert!((actual - expected).abs() < 1e-4, "actual {actual} != expected {expected}");
    }

    #[test]
    fn stretch_resize_and_normalize_in_chw() {
        let rgb = [100u8, 60, 40, 200, 100, 0];
        let crop = CropBox { x0: 0.0, y0: 0.0, x1: 2.0, y1: 1.0 };
        let out = preprocess_crop_to_chw(&rgb, 2, 1, crop, &spec(false)).expect("stretch");
        assert_eq!(out.len(), 12);
        let expected =
            [[20.0, 45.0, 20.0, 45.0], [5.0, 15.0, 5.0, 15.0], [-5.0, -15.0, -5.0, -15.0]];
        for c in 0..3 {
            for i in 0..4 {
                assert_close(out[c * 4 + i], expected[c][i]);
            }
        }
    }

    #[test]
    fn letterbox_resize_keeps_padding_and_normalizes_pixels() {
        let rgb = [100u8, 60, 40, 200, 100, 0];
        let crop = CropBox { x0: 0.0, y0: 0.0, x1: 2.0, y1: 1.0 };
        let out = preprocess_crop_to_chw(&rgb, 2, 1, crop, &spec(true)).expect("letterbox");
        assert_eq!(out.len(), 12);
        assert_close(out[0], 20.0);
        assert_close(out[1], 45.0);
        assert_close(out[2], 0.0);
        assert_close(out[3], 0.0);
        assert_close(out[4], 5.0);
        assert_close(out[5], 15.0);
        assert_close(out[8], -5.0);
        assert_close(out[9], -15.0);
    }

    #[test]
    fn rejects_empty_frames() {
        let crop = CropBox { x0: 0.0, y0: 0.0, x1: 1.0, y1: 1.0 };
        let err = preprocess_crop_to_chw(&[], 0, 1, crop, &spec(false)).unwrap_err();
        assert_eq!(err, PreprocessError::InvalidFrame);
    }
}
