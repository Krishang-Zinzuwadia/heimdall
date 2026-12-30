//! Offline calibration fit: builds a stored profile from a captured
//! calibration-samples CSV (frame-wise features) plus the run's validation
//! dot errors, without re-running the live calibration session. Used when a
//! session collected good training data but the operator wants to fit from
//! disk (e.g. after a gate policy change).

use std::path::PathBuf;

use anyhow::{bail, Context};
use heimdall_config::{Config, Paths, REFERENCE_PIXELS_PER_DEGREE};
use heimdall_core::calibration::{
    compute_layout_fingerprint, CalibrationProfile, CalibrationSample, CameraRef,
    DisplayCalibration, FeatureVector, FingerprintDisplay, FingerprintInputs, GeometryAssumption,
    GridSpec, MappingProfile, ModelRef, ProfileStatus, ScreenMapping, ValidationStatus,
    FEATURE_VERSION, PROFILE_SCHEMA_VERSION,
};
use heimdall_core::calibration::{compute_validation_metrics, ValidationMetrics};

use crate::calibration_flow::{fit_live_calibration, live_point_samples, robust_validation_errors};
use crate::profile_store::{now_rfc3339, ProfileStore};

/// Options for [`fit_offline`].
#[derive(Debug, Clone)]
pub struct OfflineFitOptions {
    /// Calibration samples CSV (`HEIMDALL_CALIBRATION_DUMP` base file).
    pub samples_csv: PathBuf,
}

/// Outcome of a successful offline fit.
#[derive(Debug, Clone)]
pub struct OfflineFitReport {
    pub samples: usize,
    pub training_points: usize,
    pub validation: ValidationMetrics,
    pub profile_id: String,
    pub status: ProfileStatus,
}

/// Parses the calibration-samples CSV written by the calibration flow
/// (`point,target_u,target_v,weight,f0..f18`).
pub fn parse_samples_csv(text: &str) -> anyhow::Result<Vec<CalibrationSample>> {
    let mut lines = text.lines();
    let header: Vec<String> = lines
        .next()
        .ok_or_else(|| anyhow::anyhow!("samples CSV is empty"))?
        .split(',')
        .map(|s| s.trim().to_string())
        .collect();
    if !header.iter().any(|h| h.starts_with("f0")) {
        bail!("not a calibration-samples CSV (missing f0 feature column)");
    }
    let feature_cols: Vec<usize> = (0..heimdall_core::calibration::FEATURE_DIM)
        .filter_map(|i| header.iter().position(|h| h == &format!("f{i}")))
        .collect();
    if feature_cols.len() != heimdall_core::calibration::FEATURE_DIM {
        bail!(
            "samples CSV has {}/{} feature columns",
            feature_cols.len(),
            heimdall_core::calibration::FEATURE_DIM
        );
    }
    let col = |name: &str| -> anyhow::Result<usize> {
        header
            .iter()
            .position(|h| h == name)
            .ok_or_else(|| anyhow::anyhow!("samples CSV missing column '{name}'"))
    };
    let (i_point, i_tu, i_tv, i_weight) =
        (col("point")?, col("target_u")?, col("target_v")?, col("weight")?);
    let mut samples = Vec::new();
    for line in lines {
        let cols: Vec<&str> = line.split(',').map(str::trim).collect();
        if cols.len() < header.len() {
            continue;
        }
        let parse = |v: &str| -> anyhow::Result<f32> {
            v.parse::<f32>()
                .map_err(|_| anyhow::anyhow!("non-numeric value '{v}'"))
                .map(|x| x)
                .and_then(|x| {
                    if x.is_finite() {
                        Ok(x)
                    } else {
                        Err(anyhow::anyhow!("non-finite value"))
                    }
                })
        };
        let mut values = [0.0_f32; heimdall_core::calibration::FEATURE_DIM];
        for (slot, &index) in values.iter_mut().zip(&feature_cols) {
            *slot = parse(cols[index])?;
        }
        samples.push(CalibrationSample {
            features: FeatureVector::new(values),
            target_u: parse(cols[i_tu])?,
            target_v: parse(cols[i_tv])?,
            weight: parse(cols[i_weight])?,
            point_index: cols[i_point].parse::<usize>().unwrap_or(0),
        });
    }
    Ok(samples)
}

/// Parses the companion validation CSV (`<base>.validation.csv`, rows of
/// `point,target_u,target_v,mean_u,mean_v,err_px,err_deg`) and returns the
/// per-dot mean errors in pixels.
pub fn parse_validation_errors_csv(text: &str) -> Vec<f32> {
    let mut errors = Vec::new();
    for line in text.lines() {
        let cols: Vec<&str> = line.split(',').map(str::trim).collect();
        if cols.len() < 6 {
            continue;
        }
        if let Ok(err_px) = cols[5].parse::<f32>() {
            if err_px.is_finite() {
                errors.push(err_px);
            }
        }
    }
    errors
}

/// Fits and stores a calibration profile from captured calibration data.
///
/// Uses the same ridge fit as the live flow (degree 2, lambda 0.01) and the
/// robust validation gate (best 7 of 9 dot errors).
pub fn fit_offline(
    config: &Config,
    paths: &Paths,
    store: &ProfileStore,
    options: &OfflineFitOptions,
) -> anyhow::Result<OfflineFitReport> {
    let samples_text = std::fs::read_to_string(&options.samples_csv)
        .with_context(|| format!("reading {}", options.samples_csv.display()))?;
    let samples = parse_samples_csv(&samples_text)?;
    if samples.len() < 8 {
        bail!("{} samples is too few to fit", samples.len());
    }

    let validation_path = {
        let mut name = options.samples_csv.clone().into_os_string();
        name.push(".validation.csv");
        PathBuf::from(name)
    };
    let validation_text = std::fs::read_to_string(&validation_path)
        .with_context(|| format!("reading {}", validation_path.display()))?;
    let dot_errors = parse_validation_errors_csv(&validation_text);
    if dot_errors.len() < 4 {
        bail!("validation CSV has {} dots; need at least 4", dot_errors.len());
    }

    // Fit exactly as the live flow does.
    let training_points = live_point_samples(&samples);
    let fit = fit_live_calibration(&training_points, 2, 0.01)
        .map_err(|err| anyhow::anyhow!("fitting calibration: {err}"))?;

    // Robust validation gate over the run's recorded per-dot errors.
    let validation = compute_validation_metrics(
        &robust_validation_errors(&dot_errors),
        REFERENCE_PIXELS_PER_DEGREE,
    );
    let status = match validation.status {
        ValidationStatus::Pass => ProfileStatus::Valid,
        ValidationStatus::Warn => ProfileStatus::Degraded,
        _ => bail!(
            "offline validation failed (median {:.2} deg, p90 {:.2} deg)",
            validation.median_deg,
            validation.p90_deg
        ),
    };

    // Rebuild the live identity for the fingerprint/profile envelope.
    let displays = heimdall_platform::default_display_provider()
        .displays()
        .map_err(|err| anyhow::anyhow!("enumerating displays: {err}"))?;
    let primary = displays.first().ok_or_else(|| anyhow::anyhow!("no displays connected"))?;
    let fingerprint = compute_layout_fingerprint(&FingerprintInputs {
        displays: displays
            .iter()
            .map(|d| FingerprintDisplay {
                id: d.id.to_string(),
                name: d.name.clone(),
                width: d.rect.w.round().max(1.0) as u32,
                height: d.rect.h.round().max(1.0) as u32,
                scale_millis: (d.scale * 1000.0).round() as u32,
                x: d.rect.x.round() as i32,
                y: d.rect.y.round() as i32,
            })
            .collect(),
        camera_id: format!("camera-{}", config.camera.index),
        model_id: "yunet-2023mar+mobileone-s0-gaze".into(),
        model_version: "2023mar".into(),
        feature_version: FEATURE_VERSION,
        schema_version: PROFILE_SCHEMA_VERSION,
    });

    let ts_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let profile_id = format!("profile-{}-{}", primary.id, ts_ms);
    let profile = CalibrationProfile {
        schema_version: PROFILE_SCHEMA_VERSION,
        profile_id: profile_id.clone(),
        created_at: now_rfc3339(),
        app_version: crate::VERSION.to_string(),
        model: ModelRef { id: "yunet-2023mar+mobileone-s0-gaze".into(), version: "2023mar".into() },
        feature_version: FEATURE_VERSION,
        layout_fingerprint: fingerprint,
        camera: CameraRef {
            name: "Integrated Webcam".into(),
            id: format!("camera-{}", config.camera.index),
        },
        geometry_assumption: GeometryAssumption::default(),
        feature_stats: fit.standardizer.clone(),
        mapping: MappingProfile {
            kind: "ridge_v1".into(),
            poly_degree: 2,
            lambda: fit.lambda,
            displays: vec![DisplayCalibration {
                display_id: primary.id.to_string(),
                rect: primary.rect,
                scale: primary.scale,
                grid: GridSpec::default(),
                weights_u: fit.weights_u.clone(),
                weights_v: fit.weights_v.clone(),
                bias_recentre_px: [0.0, 0.0],
                validation,
                refinement: None,
            }],
            selection: "single_display".into(),
        },
        blink_profile_ref: None,
        status,
    };
    store.save_calibration(&profile)?;
    let _ = paths; // reserved for future use
    Ok(OfflineFitReport {
        samples: samples.len(),
        training_points: training_points.len(),
        validation,
        profile_id,
        status,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_samples_csv_rows() {
        // Header + two rows with FEATURE_DIM feature columns.
        let mut text = String::from("point,target_u,target_v,weight");
        for i in 0..heimdall_core::calibration::FEATURE_DIM {
            text.push_str(&format!(",f{i}"));
        }
        text.push('\n');
        let row = |p: usize, tu: f32, tv: f32| {
            let mut line = format!("{p},{tu:.3},{tv:.3},0.950");
            for i in 0..heimdall_core::calibration::FEATURE_DIM {
                line.push_str(&format!(",{:.3}", i as f32 * 0.1));
            }
            line
        };
        text.push_str(&row(0, 0.5, 0.5));
        text.push('\n');
        text.push_str(&row(1, 0.1, 0.1));
        let samples = parse_samples_csv(&text).unwrap();
        assert_eq!(samples.len(), 2);
        assert!((samples[1].target_u - 0.1).abs() < 1e-4);
        assert!((samples[1].features.values[3] - 0.3).abs() < 1e-4);
    }

    #[test]
    fn parses_validation_error_column() {
        let text = "0,0.1850,0.1850,0.0796,0.1873,202.29,5.32\n\
                    1,0.5000,0.1850,0.3926,0.1992,206.98,5.45\n";
        let errors = parse_validation_errors_csv(text);
        assert_eq!(errors.len(), 2);
        assert!((errors[0] - 202.29).abs() < 0.01);
    }

    #[test]
    fn robust_gate_accepts_one_weak_region() {
        // 9 dots: 7 good, 2 bad (a weak region) -> gate sees the best 7.
        let errors = [64.0, 67.0, 74.0, 86.0, 172.0, 192.0, 202.0, 207.0, 290.0];
        let robust = robust_validation_errors(&errors);
        assert_eq!(robust.len(), 7);
        let metrics = compute_validation_metrics(&robust, 38.0);
        assert!(matches!(metrics.status, ValidationStatus::Pass | ValidationStatus::Warn));
        // Globally bad mapping still fails.
        let bad = [300.0, 320.0, 340.0, 360.0, 380.0, 400.0, 420.0, 440.0, 460.0];
        let metrics = compute_validation_metrics(&robust_validation_errors(&bad), 38.0);
        assert_eq!(metrics.status, ValidationStatus::Fail);
    }
}
