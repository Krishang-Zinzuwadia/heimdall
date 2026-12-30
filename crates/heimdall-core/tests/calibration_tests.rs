//! Calibration model tests: polynomial expansion, ridge fit/predict, outlier
//! rejection, validation metrics, fingerprints, profile mapping, selector.

use heimdall_core::calibration::{
    classify_validation, compute_layout_fingerprint, compute_validation_metrics, expand_polynomial,
    fit_ridge, pixels_to_degrees, CalibrationError, CalibrationProfile, CalibrationSample,
    CameraRef, DisplayCalibration, DisplayCandidate, DisplaySelector, FeatureStats, FeatureVector,
    FingerprintDisplay, FingerprintInputs, FitOptions, GeometryAssumption, GridSpec,
    MappingProfile, ModelRef, ProfileStatus, RidgeFit, ScreenMapping, ValidationMetrics,
    ValidationStatus, FEATURE_DIM, FEATURE_VERSION, POLY_TERMS, PROFILE_SCHEMA_VERSION,
};
use heimdall_core::tracker::{DisplayRect, Point};

fn features_for(yaw: f32, pitch: f32, tick: usize) -> FeatureVector {
    let mut v = [0.0_f32; FEATURE_DIM];
    v[0] = 1.0;
    v[1] = yaw;
    v[2] = pitch;
    v[3] = yaw.to_radians().sin();
    v[4] = pitch.to_radians().sin();
    v[5] = 0.9;
    v[6] = 0.1;
    v[7] = 0.5 + yaw * 0.001;
    v[8] = 0.5 + pitch * 0.001;
    v[9] = 0.3;
    v[10] = yaw * 0.1;
    v[11] = pitch * 0.1;
    v[12] = 0.0;
    v[13] = ((tick % 5) as f32 - 2.0) * 0.01;
    v[14] = ((tick % 3) as f32 - 1.0) * 0.01;
    v[15] = ((tick % 7) as f32 - 3.0) * 0.01;
    v[16] = ((tick % 4) as f32 - 1.5) * 0.01;
    v[17] = 0.35;
    v[18] = 1.2;
    FeatureVector::new(v)
}

fn target_uv(yaw: f32, pitch: f32) -> (f32, f32) {
    (0.5 + yaw / 80.0, 0.5 + pitch / 60.0)
}

fn synthetic_samples() -> Vec<CalibrationSample> {
    let mut samples = Vec::new();
    let mut point_index = 0usize;
    for &pitch in &[-20.0_f32, 0.0, 20.0] {
        for &yaw in &[-30.0_f32, 0.0, 30.0] {
            for tick in 0..16usize {
                let noisy_yaw = yaw + ((tick % 3) as f32 - 1.0) * 0.25;
                let noisy_pitch = pitch + ((tick % 5) as f32 - 2.0) * 0.2;
                let (u, v) = target_uv(yaw, pitch);
                samples.push(CalibrationSample {
                    features: features_for(noisy_yaw, noisy_pitch, tick + point_index),
                    target_u: u,
                    target_v: v,
                    weight: 0.9,
                    point_index,
                });
            }
            point_index += 1;
        }
    }
    samples
}

fn fit_default(samples: &[CalibrationSample]) -> RidgeFit {
    fit_ridge(samples, &FitOptions::default()).expect("fit should succeed")
}

#[test]
fn polynomial_expansion_has_expected_layout() {
    assert_eq!(FEATURE_DIM, 19);
    assert_eq!(POLY_TERMS, 210);
    let mut z = [0.0_f64; FEATURE_DIM];
    for (i, value) in z.iter_mut().enumerate() {
        *value = (i + 1) as f64;
    }
    let phi = expand_polynomial(&z);
    assert_eq!(phi.len(), POLY_TERMS);
    assert_eq!(phi[0], 1.0);
    for i in 0..FEATURE_DIM {
        assert_eq!(phi[1 + i], z[i]);
    }
    // First quadratic term is z[0]*z[0] = 1.
    assert_eq!(phi[1 + FEATURE_DIM], 1.0);
    // Second quadratic term is z[0]*z[1] = 2.
    assert_eq!(phi[1 + FEATURE_DIM + 1], 2.0);
    // Last quadratic term is z[18]*z[18] = 19^2.
    assert_eq!(*phi.last().unwrap(), 361.0);
}

#[test]
fn feature_stats_fit_and_standardize() {
    let samples = synthetic_samples();
    let stats = FeatureStats::fit(&samples);
    assert_eq!(stats.mean.len(), FEATURE_DIM);
    assert_eq!(stats.std.len(), FEATURE_DIM);
    // Constant bias feature has zero variance -> std falls back to 1 (never zero).
    assert!(stats.std[0] > 0.0);
    assert!(stats.std.iter().all(|s| *s > 0.0));
    let z = stats.standardize(&samples[0].features);
    assert!(z.iter().all(|v| v.is_finite()));
    // Constant feature standardises to zero.
    assert_eq!(z[0], 0.0);

    let empty = FeatureStats::fit(&[]);
    assert_eq!(empty.mean, vec![0.0; FEATURE_DIM]);
    assert_eq!(empty.std, vec![1.0; FEATURE_DIM]);
}

#[test]
fn ridge_fit_recovers_linear_screen_mapping() {
    let samples = synthetic_samples();
    let fit = fit_default(&samples);
    assert_eq!(fit.weights_u.len(), POLY_TERMS);
    assert_eq!(fit.weights_v.len(), POLY_TERMS);
    assert!(fit.lambda > 0.0);
    assert!(
        FitOptions::default().lambda_candidates.contains(&fit.lambda)
            || fit.lambda == FitOptions::default().lambda_candidates[2]
    );

    for &(yaw, pitch) in &[(12.0_f32, -8.0_f32), (-22.0, 15.0), (5.0, 5.0), (0.0, 0.0)] {
        let (u, v) = fit.predict_uv(&features_for(yaw, pitch, 3));
        let (tu, tv) = target_uv(yaw, pitch);
        assert!((u - tu).abs() < 0.02, "u {u} vs {tu} for yaw {yaw}");
        assert!((v - tv).abs() < 0.02, "v {v} vs {tv} for pitch {pitch}");
    }
}

#[test]
fn ridge_fit_tolerates_corrupted_outliers() {
    let mut samples = synthetic_samples();
    // Corrupt a handful of samples with extreme targets.
    for idx in [0usize, 17, 40, 88, 121] {
        samples[idx].target_u = 0.99;
        samples[idx].target_v = 0.01;
    }
    let fit = fit_default(&samples);
    let (u, v) = fit.predict_uv(&features_for(10.0, -5.0, 2));
    let (tu, tv) = target_uv(10.0, -5.0);
    assert!((u - tu).abs() < 0.05, "u {u} vs {tu} after outlier rejection");
    assert!((v - tv).abs() < 0.05, "v {v} vs {tv} after outlier rejection");
}

#[test]
fn ridge_fit_handles_single_point_group() {
    let mut samples = Vec::new();
    for tick in 0..20usize {
        samples.push(CalibrationSample {
            features: features_for(tick as f32, -(tick as f32), tick),
            target_u: 0.5,
            target_v: 0.5,
            weight: 1.0,
            point_index: 0,
        });
    }
    let fit = fit_ridge(&samples, &FitOptions::default()).expect("single group should still fit");
    let (u, v) = fit.predict_uv(&features_for(1.0, -1.0, 1));
    assert!(u.is_finite() && v.is_finite());
}

#[test]
fn ridge_fit_validation_errors() {
    assert_eq!(fit_ridge(&[], &FitOptions::default()).unwrap_err(), CalibrationError::NoSamples);
    let zero_weight = CalibrationSample {
        features: features_for(0.0, 0.0, 0),
        target_u: 0.5,
        target_v: 0.5,
        weight: 0.0,
        point_index: 0,
    };
    let mut bad = zero_weight.clone();
    bad.weight = 1.0;
    bad.features.values[3] = f32::NAN;
    assert_eq!(
        fit_ridge(std::slice::from_ref(&zero_weight), &FitOptions::default()).unwrap_err(),
        CalibrationError::NoUsableSamples
    );
    assert!(matches!(
        fit_ridge(&[bad], &FitOptions::default()).unwrap_err(),
        CalibrationError::InvalidSample(_)
    ));
}

#[test]
fn validation_thresholds_and_metrics() {
    assert_eq!(classify_validation(1.5, 2.5), ValidationStatus::Pass);
    assert_eq!(classify_validation(2.0, 3.0), ValidationStatus::Pass);
    assert_eq!(classify_validation(2.01, 2.5), ValidationStatus::Warn);
    assert_eq!(classify_validation(2.5, 3.51), ValidationStatus::Warn);
    assert_eq!(classify_validation(3.0, 4.0), ValidationStatus::Warn);
    assert_eq!(classify_validation(3.01, 3.0), ValidationStatus::Fail);
    assert_eq!(classify_validation(2.0, 4.01), ValidationStatus::Fail);
    assert_eq!(classify_validation(4.0, 5.0), ValidationStatus::Fail);

    let empty = compute_validation_metrics(&[], 38.0);
    assert_eq!(empty.status, ValidationStatus::Unvalidated);
    assert_eq!(empty.sample_count, 0);

    let metrics = compute_validation_metrics(&[10.0, 20.0, 30.0, 40.0, 50.0], 38.0);
    assert_eq!(metrics.sample_count, 5);
    assert_eq!(metrics.median_px, 30.0);
    assert_eq!(metrics.p90_px, 50.0);
    assert_eq!(metrics.max_px, 50.0);
    assert!((metrics.median_deg - pixels_to_degrees(30.0, 38.0)).abs() < 1e-5);
    assert_eq!(metrics.status, ValidationStatus::Pass);

    // 38 px/deg reference: 38 px error is ~1 degree.
    let one_degree = pixels_to_degrees(38.0, 38.0);
    assert!((one_degree - 1.0).abs() < 0.01, "got {one_degree}");

    // Huge errors fail.
    let failing = compute_validation_metrics(&[300.0; 5], 38.0);
    assert_eq!(failing.status, ValidationStatus::Fail);
    assert!(failing.median_deg > 3.0);

    // Moderate errors warn.
    let warning = compute_validation_metrics(&[100.0; 5], 38.0);
    assert_eq!(warning.status, ValidationStatus::Warn);
}

#[test]
fn layout_fingerprint_is_order_independent_and_sensitive() {
    let display_a = FingerprintDisplay {
        id: "1".into(),
        name: "Left".into(),
        width: 1920,
        height: 1080,
        scale_millis: 1000,
        x: 0,
        y: 0,
    };
    let display_b = FingerprintDisplay {
        id: "2".into(),
        name: "Right".into(),
        width: 2560,
        height: 1440,
        scale_millis: 1500,
        x: 1920,
        y: 0,
    };
    let inputs = FingerprintInputs {
        displays: vec![display_a.clone(), display_b.clone()],
        camera_id: "cam-1".into(),
        model_id: "l2cs".into(),
        model_version: "1.0".into(),
        feature_version: FEATURE_VERSION,
        schema_version: PROFILE_SCHEMA_VERSION,
    };
    let fp = compute_layout_fingerprint(&inputs);
    assert!(fp.starts_with("sha256:"));
    assert_eq!(fp.len(), "sha256:".len() + 64);

    let mut reversed = inputs.clone();
    reversed.displays.reverse();
    assert_eq!(compute_layout_fingerprint(&reversed), fp);

    let mut scale_changed = inputs.clone();
    scale_changed.displays[1].scale_millis = 1000;
    assert_ne!(compute_layout_fingerprint(&scale_changed), fp);

    let mut position_changed = inputs.clone();
    position_changed.displays[1].x = 2000;
    assert_ne!(compute_layout_fingerprint(&position_changed), fp);

    let mut camera_changed = inputs.clone();
    camera_changed.camera_id = "cam-2".into();
    assert_ne!(compute_layout_fingerprint(&camera_changed), fp);

    let mut model_changed = inputs.clone();
    model_changed.model_version = "2.0".into();
    assert_ne!(compute_layout_fingerprint(&model_changed), fp);
}

fn profile_from_fit(fit: &RidgeFit, bias: [f32; 2]) -> CalibrationProfile {
    CalibrationProfile {
        schema_version: PROFILE_SCHEMA_VERSION,
        profile_id: "profile-test".into(),
        created_at: "2026-01-01T00:00:00Z".into(),
        app_version: "0.1.0".into(),
        model: ModelRef { id: "l2cs".into(), version: "1.0".into() },
        feature_version: FEATURE_VERSION,
        layout_fingerprint: "sha256:test".into(),
        camera: CameraRef { name: "synthetic".into(), id: "cam".into() },
        geometry_assumption: GeometryAssumption::default(),
        feature_stats: fit.standardizer.clone(),
        mapping: MappingProfile {
            kind: "ridge_v1".into(),
            poly_degree: 2,
            lambda: fit.lambda,
            displays: vec![DisplayCalibration {
                display_id: "0".into(),
                rect: DisplayRect { id: 0, x: 0.0, y: 0.0, w: 1920.0, h: 1080.0 },
                scale: 1.0,
                grid: GridSpec::default(),
                weights_u: fit.weights_u.clone(),
                weights_v: fit.weights_v.clone(),
                bias_recentre_px: bias,
                validation: ValidationMetrics::unvalidated(),
                refinement: None,
            }],
            selection: "single_display".into(),
        },
        blink_profile_ref: None,
        status: ProfileStatus::Valid,
    }
}

#[test]
fn profile_predicts_screen_mapping_and_reports_missing_display() {
    let fit = fit_default(&synthetic_samples());
    let profile = profile_from_fit(&fit, [0.0, 0.0]);
    let (u, v) = profile.predict_uv("0", &features_for(10.0, -5.0, 2)).unwrap();
    let (tu, tv) = target_uv(10.0, -5.0);
    assert!((u - tu).abs() < 0.02);
    assert!((v - tv).abs() < 0.02);
    assert!(profile.predict_uv("missing", &features_for(0.0, 0.0, 0)).is_none());

    let rect = DisplayRect { id: 0, x: 0.0, y: 0.0, w: 1920.0, h: 1080.0 };
    let point = profile.predict_in_rect("0", &rect, &features_for(10.0, -5.0, 2)).unwrap();
    assert!((point.x - tu * 1920.0).abs() < 40.0);
    assert!((point.y - tv * 1080.0).abs() < 25.0);

    // Recentre bias shifts the prediction in pixels and clamps to [-0.02, 1.02].
    let biased = profile_from_fit(&fit, [192.0, -108.0]);
    let (bu, bv) = biased.predict_uv("0", &features_for(10.0, -5.0, 2)).unwrap();
    assert!((bu - (u + 0.1)).abs() < 0.02);
    assert!((bv - (v - 0.1)).abs() < 0.02);
    let extreme = biased.predict_uv("0", &features_for(30.0, -20.0, 1)).unwrap();
    assert!(extreme.0 <= 1.02 && extreme.0 >= -0.02);
    assert!(extreme.1 <= 1.02 && extreme.1 >= -0.02);
}

#[test]
fn display_selector_prefers_interior_with_hysteresis() {
    let mut selector = DisplaySelector::new(300);
    assert!(selector.current().is_none());
    let candidates = vec![
        DisplayCandidate { display_id: "a".into(), u: 0.5, v: 0.5, median_error_deg: 2.0 },
        DisplayCandidate { display_id: "b".into(), u: 0.02, v: 0.5, median_error_deg: 0.5 },
    ];
    // Edge candidate has lower error but is not interior -> "a" wins.
    assert_eq!(selector.update(0, &candidates), None);
    assert_eq!(selector.update(150, &candidates), None);
    assert_eq!(selector.update(300, &candidates), Some("a".to_string()));
    assert_eq!(selector.current(), Some("a"));

    // Now "b" becomes interior with lower error; switch only after hysteresis.
    let switched = vec![
        DisplayCandidate { display_id: "a".into(), u: 0.5, v: 0.5, median_error_deg: 2.0 },
        DisplayCandidate { display_id: "b".into(), u: 0.5, v: 0.6, median_error_deg: 0.5 },
    ];
    assert_eq!(selector.update(400, &switched), Some("a".to_string()));
    assert_eq!(selector.update(699, &switched), Some("a".to_string()));
    assert_eq!(selector.update(706, &switched), Some("b".to_string()));

    // Empty candidates keep the current selection.
    assert_eq!(selector.update(800, &[]), Some("b".to_string()));
    selector.reset();
    assert!(selector.current().is_none());
}
