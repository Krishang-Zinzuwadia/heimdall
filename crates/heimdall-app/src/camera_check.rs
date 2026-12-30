//! Live camera diagnostics: `heimdall camera check` runs the composed webcam
//! vision pipeline against a real camera and optionally writes an annotated BMP.

use crate::models::{ensure_bundled_models, BUNDLED_MANIFEST_JSON};
use anyhow::{anyhow, Context, Result};
use heimdall_config::Paths;
use heimdall_core::calibration::feature_index as fi;
use heimdall_core::session::SessionEpoch;
use heimdall_vision::{
    DetectedFace, EyeDiagnostics, Frame, FrameSource, GazeEstimator, GazeVector,
    GeometryObservation, KeypointFaceDetector, ModelKind, ModelManifest, NokhwaFrameSource,
    OnnxGazeEstimator, OrtRuntime, VisionProcessor, WebcamVision, YunetDetector,
};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::time::Instant;

/// Options for a single camera diagnostic run.
#[derive(Debug, Clone)]
pub struct CameraCheckOptions {
    pub camera: u32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub frames: u32,
    pub dump: Option<PathBuf>,
    pub dump_all: Option<PathBuf>,
    pub dump_closure_threshold: Option<f32>,
    pub score_threshold: f32,
    pub nms_iou: f32,
    pub eye_debug: bool,
}

impl Default for CameraCheckOptions {
    fn default() -> Self {
        Self {
            camera: 0,
            width: 640,
            height: 480,
            fps: 30,
            frames: 30,
            dump: None,
            dump_all: None,
            dump_closure_threshold: None,
            score_threshold: 0.6,
            nms_iou: 0.3,
            eye_debug: false,
        }
    }
}

/// Opens the camera, runs the full `WebcamVision` pipeline per frame, prints
/// per-frame and summary diagnostics, then closes the camera.
pub fn run_camera_check(paths: &Paths, opts: &CameraCheckOptions) -> Result<()> {
    let provision =
        ensure_bundled_models(paths).map_err(|e| anyhow!("provisioning failed: {e}"))?;
    println!(
        "models: {} installed, {} repaired, {} verified ({})",
        provision.installed.len(),
        provision.repaired.len(),
        provision.verified.len(),
        provision.manifest_path.display()
    );

    let models_dir = paths.models_dir();
    let manifest = ModelManifest::parse(BUNDLED_MANIFEST_JSON)
        .map_err(|e| anyhow!("manifest parse failed: {e}"))?;
    let face_entry = manifest
        .entry_of_kind(ModelKind::FaceDetector)
        .ok_or_else(|| anyhow!("manifest has no face_detector entry"))?;
    let gaze_entry = manifest
        .entry_of_kind(ModelKind::GazeEstimator)
        .ok_or_else(|| anyhow!("manifest has no gaze_estimator entry"))?;
    let runtime = OrtRuntime::new().map_err(|e| anyhow!("ONNX Runtime init failed: {e}"))?;
    let face_size = face_entry.input.as_ref().map(|i| i.width).unwrap_or(0);
    let detector: Box<dyn KeypointFaceDetector> = Box::new(
        YunetDetector::new(&runtime, &manifest, &models_dir, face_entry, face_size)
            .map_err(|e| anyhow!("loading face detector failed: {e}"))?
            .with_thresholds(opts.score_threshold, opts.nms_iou),
    );
    let gaze: Box<dyn GazeEstimator> = Box::new(
        OnnxGazeEstimator::new(&runtime, &manifest, &models_dir, gaze_entry)
            .map_err(|e| anyhow!("loading gaze estimator failed: {e}"))?,
    );
    let mut vision = WebcamVision::new(detector, Some(gaze));

    let mut camera = NokhwaFrameSource::new(opts.camera, opts.width, opts.height, opts.fps);
    camera.open(SessionEpoch::initial()).map_err(|e| anyhow!("opening camera failed: {e}"))?;
    println!("camera: {} | vision: {}", camera.description(), vision.name());

    let started = Instant::now();
    let mut processed = 0_u32;
    let mut face_frames = 0_u32;
    let mut sample_count = 0_u32;
    let mut yaw_sum = 0.0_f32;
    let mut pitch_sum = 0.0_f32;
    let mut latest_frame: Option<Frame> = None;
    type DumpState = (Frame, Option<DetectedFace>, Option<GeometryObservation>, Option<GazeVector>);
    let mut dump_state: Option<DumpState> = None;

    let loop_result = (|| -> Result<()> {
        for i in 0..opts.frames {
            let frame = match camera.next_frame() {
                Ok(Some(frame)) => frame,
                Ok(None) => return Err(anyhow!("camera returned no frame at frame {i}")),
                Err(e) => return Err(anyhow!("camera capture failed at frame {i}: {e}")),
            };
            processed += 1;
            let output = vision
                .process(&frame)
                .map_err(|e| anyhow!("vision pipeline failed at frame {i}: {e}"))?;
            let stats = vision.last_stats();
            let face = vision.last_face();
            let observation = vision.last_observation();
            let gaze_vector = vision.last_gaze();
            if output.face_present {
                face_frames += 1;
                let closure_text = match (output.blink.left, output.blink.right) {
                    (Some(l), Some(r)) => format!("L={l:.2},R={r:.2}"),
                    (Some(l), None) => format!("L={l:.2},R=-"),
                    (None, Some(r)) => format!("L=-,R={r:.2}"),
                    (None, None) => "L=-,R=-".to_string(),
                };
                let iris_text = observation
                    .map(|obs| {
                        format!(
                            "L=({:+.2},{:+.2}) R=({:+.2},{:+.2})",
                            obs.iris.left[0],
                            obs.iris.left[1],
                            obs.iris.right[0],
                            obs.iris.right[1]
                        )
                    })
                    .unwrap_or_else(|| "-".to_string());
                let face_text = face
                    .map(|f| {
                        format!(
                            "box=({:.3},{:.3},{:.3},{:.3}) det_conf={:.3}",
                            f.face.x, f.face.y, f.face.w, f.face.h, f.confidence
                        )
                    })
                    .unwrap_or_else(|| "-".to_string());
                let gaze_text = match gaze_vector {
                    Some(g) => format!(
                        "yaw={:+.2} pitch={:+.2} conf={:.3} entropy={:.3}",
                        g.yaw_deg, g.pitch_deg, g.confidence, g.entropy
                    ),
                    None => "none".to_string(),
                };
                let hint = output.quality.hint().unwrap_or("ok");
                let reason = output.drop_reason.map(|r| r.as_str()).unwrap_or("none");
                if let Some(sample) = &output.sample {
                    sample_count += 1;
                    yaw_sum += sample.features.values[fi::GAZE_YAW];
                    pitch_sum += sample.features.values[fi::GAZE_PITCH];
                }
                println!(
                    "frame {:02}: {face_text} luma={:.0} clip={:.3} blur={:.0} closure=({closure_text}) iris=[{iris_text}] quality={hint} drop={reason} gaze=({gaze_text})",
                    i,
                    stats.luma_mean,
                    stats.clipped_fraction,
                    stats.blur_variance,
                );
                if opts.eye_debug {
                    if let Some(obs) = observation {
                        println!(
                            "          eye {} | {}",
                            eye_diag_text("left", &obs.left_eye),
                            eye_diag_text("right", &obs.right_eye)
                        );
                    }
                }
                dump_state = Some((frame.clone(), face, observation, gaze_vector));
            } else {
                println!(
                    "frame {i:02}: no face (luma={:.0} clip={:.3} blur={:.0} drop=no_face)",
                    stats.luma_mean, stats.clipped_fraction, stats.blur_variance
                );
            }
            if let Some(dir) = &opts.dump_all {
                let should_dump = match opts.dump_closure_threshold {
                    Some(threshold) => {
                        output.blink.max_score().map(|score| score >= threshold).unwrap_or(false)
                    }
                    None => true,
                };
                if should_dump {
                    fs::create_dir_all(dir).with_context(|| {
                        format!("creating dump-all directory {}", dir.display())
                    })?;
                    let path = dir.join(format!("frame-{i:03}.bmp"));
                    let bmp =
                        encode_frame_bmp(&frame, face.as_ref(), observation.as_ref(), gaze_vector)?;
                    fs::write(&path, &bmp)
                        .with_context(|| format!("writing dump {}", path.display()))?;
                }
            }
            latest_frame = Some(frame);
            let _ = std::io::stdout().flush();
        }
        Ok(())
    })();

    let elapsed = started.elapsed();
    camera.close();
    loop_result?;

    let fps = processed as f32 / elapsed.as_secs_f32().max(1e-6);
    println!(
        "summary: {processed}/{} frames in {} ms ({fps:.1} fps), face found on {face_frames}, usable samples {sample_count}",
        opts.frames,
        elapsed.as_millis()
    );
    if sample_count > 0 {
        println!(
            "gaze mean: yaw {:+.2} deg, pitch {:+.2} deg over {sample_count} samples",
            yaw_sum / sample_count as f32,
            pitch_sum / sample_count as f32
        );
    }

    if let Some(path) = &opts.dump {
        let (frame, face, observation, gaze_vector) = match dump_state {
            Some(state) => state,
            None => match latest_frame {
                Some(frame) => (frame, None, None, None),
                None => return Err(anyhow!("no frames captured to dump")),
            },
        };
        let bmp = encode_frame_bmp(&frame, face.as_ref(), observation.as_ref(), gaze_vector)?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .with_context(|| format!("creating dump directory {}", parent.display()))?;
            }
        }
        fs::write(path, &bmp).with_context(|| format!("writing dump {}", path.display()))?;
        println!(
            "dump: {} ({}x{}, {} bytes)",
            path.display(),
            frame.width,
            frame.height,
            bmp.len()
        );
    }
    Ok(())
}

fn eye_diag_text(label: &str, d: &EyeDiagnostics) -> String {
    format!(
        "{label}: mean={:.0} min={:.0} thr={:.0} p10={:.0} p50={:.0} p90={:.0} spread={:.2} cmean={:.0} ccon={:+.2} grad={:.3} ratio={:.3} contrast={:.2} open={:.3} base={:.3} raw={:.2}",
        d.mean_luma,
        d.min_luma,
        d.threshold,
        d.p10_luma,
        d.p50_luma,
        d.p90_luma,
        d.spread,
        d.center_mean,
        d.center_contrast,
        d.grad_norm,
        d.dark_ratio,
        d.contrast,
        d.openness,
        d.baseline,
        d.raw_closure,
    )
}

fn encode_frame_bmp(
    frame: &Frame,
    face: Option<&DetectedFace>,
    observation: Option<&GeometryObservation>,
    gaze: Option<GazeVector>,
) -> Result<Vec<u8>> {
    if !frame.has_valid_pixels() {
        return Err(anyhow!("frame has no valid RGB pixels"));
    }
    let w = frame.width as usize;
    let h = frame.height as usize;
    let wf = w as f32;
    let hf = h as f32;
    let mut rgb = frame.rgb.to_vec();
    if let Some(face) = face {
        let x0 = (face.face.x * wf).round() as i32;
        let y0 = (face.face.y * hf).round() as i32;
        let x1 = ((face.face.x + face.face.w) * wf).round() as i32;
        let y1 = ((face.face.y + face.face.h) * hf).round() as i32;
        draw_rect(&mut rgb, w, h, x0, y0, x1, y1, [0, 255, 0]);
        for point in [
            face.keypoints.right_eye,
            face.keypoints.left_eye,
            face.keypoints.nose,
            face.keypoints.right_mouth,
            face.keypoints.left_mouth,
        ] {
            draw_marker(&mut rgb, w, h, point[0] * wf, point[1] * hf, 2, [255, 255, 0]);
        }
        if let Some(obs) = observation {
            let mut left_kp = face.keypoints.right_eye;
            let mut right_kp = face.keypoints.left_eye;
            if left_kp[0] > right_kp[0] {
                std::mem::swap(&mut left_kp, &mut right_kp);
            }
            let left_x = left_kp[0] * wf;
            let left_y = left_kp[1] * hf;
            let right_x = right_kp[0] * wf;
            let right_y = right_kp[1] * hf;
            let iod = ((right_x - left_x).powi(2) + (right_y - left_y).powi(2)).sqrt();
            let half_w = 0.26 * iod;
            let half_h = 0.17 * iod;
            for (ex, ey, offset) in
                [(left_x, left_y, obs.iris.left), (right_x, right_y, obs.iris.right)]
            {
                draw_rect(
                    &mut rgb,
                    w,
                    h,
                    (ex - half_w).round() as i32,
                    (ey - half_h).round() as i32,
                    (ex + half_w).round() as i32,
                    (ey + half_h).round() as i32,
                    [0, 160, 255],
                );
                let pupil_x = ex + offset[0] * half_w;
                let pupil_y = ey + offset[1] * half_h;
                draw_marker(&mut rgb, w, h, pupil_x, pupil_y, 2, [255, 0, 0]);
            }
        }
        if let Some(g) = gaze {
            let (cx, cy) = face.face.center();
            let len = (face.face.w * wf * 0.8).max(24.0);
            let dx = g.yaw_deg.to_radians().sin() * len;
            let dy = -g.pitch_deg.to_radians().sin() * len;
            draw_line(&mut rgb, w, h, cx * wf, cy * hf, cx * wf + dx, cy * hf + dy, [255, 0, 0]);
        }
    }
    Ok(encode_bmp_rgb(&rgb, w, h))
}

fn put_pixel(rgb: &mut [u8], w: usize, h: usize, x: i32, y: i32, color: [u8; 3]) {
    if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 {
        return;
    }
    let index = (y as usize * w + x as usize) * 3;
    if index + 2 < rgb.len() {
        rgb[index] = color[0];
        rgb[index + 1] = color[1];
        rgb[index + 2] = color[2];
    }
}

fn draw_rect(
    rgb: &mut [u8],
    w: usize,
    h: usize,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    color: [u8; 3],
) {
    let (x0, x1) = (x0.min(x1), x0.max(x1));
    let (y0, y1) = (y0.min(y1), y0.max(y1));
    for x in x0..=x1 {
        put_pixel(rgb, w, h, x, y0, color);
        put_pixel(rgb, w, h, x, y1, color);
    }
    for y in y0..=y1 {
        put_pixel(rgb, w, h, x0, y, color);
        put_pixel(rgb, w, h, x1, y, color);
    }
}

fn draw_marker(rgb: &mut [u8], w: usize, h: usize, cx: f32, cy: f32, radius: i32, color: [u8; 3]) {
    let cx = cx.round() as i32;
    let cy = cy.round() as i32;
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            put_pixel(rgb, w, h, cx + dx, cy + dy, color);
        }
    }
}

fn draw_line(
    rgb: &mut [u8],
    w: usize,
    h: usize,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    color: [u8; 3],
) {
    let mut x0 = x0.round() as i32;
    let mut y0 = y0.round() as i32;
    let x1 = x1.round() as i32;
    let y1 = y1.round() as i32;
    let dx = (x1 - x0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let dy = -(y1 - y0).abs();
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    loop {
        put_pixel(rgb, w, h, x0, y0, color);
        if x0 == x1 && y0 == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x0 += sx;
        }
        if e2 <= dx {
            err += dx;
            y0 += sy;
        }
    }
}

fn encode_bmp_rgb(rgb: &[u8], width: usize, height: usize) -> Vec<u8> {
    let row_stride = (width * 3 + 3) & !3;
    let pixel_size = row_stride * height;
    let file_size = 54 + pixel_size;
    let mut out = Vec::with_capacity(file_size);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(file_size as u32).to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&54_u32.to_le_bytes());
    out.extend_from_slice(&40_u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(height as i32).to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&24_u16.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&(pixel_size as u32).to_le_bytes());
    out.extend_from_slice(&2835_i32.to_le_bytes());
    out.extend_from_slice(&2835_i32.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    for y in (0..height).rev() {
        for x in 0..width {
            let index = (y * width + x) * 3;
            out.push(rgb[index + 2]);
            out.push(rgb[index + 1]);
            out.push(rgb[index]);
        }
        for _ in (width * 3)..row_stride {
            out.push(0);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bmp_encoder_writes_header_and_bottom_up_padded_bgr() {
        let rgb = [255, 0, 0, 0, 0, 255, 1, 2, 3, 4, 5, 6];
        let bmp = encode_bmp_rgb(&rgb, 2, 2);
        assert_eq!(bmp.len(), 54 + 16);
        assert_eq!(&bmp[0..2], b"BM");
        assert_eq!(u32::from_le_bytes(bmp[2..6].try_into().unwrap()), 70);
        assert_eq!(u32::from_le_bytes(bmp[10..14].try_into().unwrap()), 54);
        assert_eq!(i32::from_le_bytes(bmp[18..22].try_into().unwrap()), 2);
        assert_eq!(i32::from_le_bytes(bmp[22..26].try_into().unwrap()), 2);
        assert_eq!(&bmp[54..57], &[3, 2, 1]);
        assert_eq!(&bmp[60..62], &[0, 0]);
        assert_eq!(&bmp[62..65], &[0, 0, 255]);
    }

    #[test]
    fn overlay_helpers_draw_rect_and_line() {
        let mut rgb = vec![0_u8; 5 * 5 * 3];
        draw_rect(&mut rgb, 5, 5, 1, 1, 3, 3, [0, 255, 0]);
        put_pixel_assert(&rgb, 5, 1, 1, [0, 255, 0]);
        put_pixel_assert(&rgb, 5, 3, 3, [0, 255, 0]);
        put_pixel_assert(&rgb, 5, 2, 2, [0, 0, 0]);

        draw_line(&mut rgb, 5, 5, 0.0, 4.0, 4.0, 0.0, [255, 0, 0]);
        put_pixel_assert(&rgb, 5, 0, 4, [255, 0, 0]);
        put_pixel_assert(&rgb, 5, 2, 2, [255, 0, 0]);
        put_pixel_assert(&rgb, 5, 4, 0, [255, 0, 0]);
    }

    fn put_pixel_assert(rgb: &[u8], w: usize, x: usize, y: usize, expected: [u8; 3]) {
        let index = (y * w + x) * 3;
        assert_eq!(&rgb[index..index + 3], &expected, "pixel ({x},{y})");
    }
}
