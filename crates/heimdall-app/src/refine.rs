//! Diagnostic-driven calibration refinement.
//!
//! Fits a per-axis affine correction ([`AffineRefinement`]) for the stored
//! calibration profile from a guided gaze diagnostic run: the launcher writes
//! dot onset timestamps to an events CSV while the tracking dump CSV carries
//! per-frame predictions. The two clocks differ by an unknown constant offset
//! (the events writer's epoch is unreliable), so the refinement first scans
//! candidate alignments and keeps the one whose settled per-dot predictions
//! best correlate with the true dot positions.

use std::path::PathBuf;

use anyhow::{bail, Context};
use heimdall_core::{fit_affine_refinement, AffineRefinement};

use crate::profile_store::ProfileStore;

/// Options for [`refine_calibration`].
#[derive(Debug, Clone)]
pub struct RefineOptions {
    /// Diagnostic runs to fit from; every run's predictions must have been
    /// recorded with the same stored refinement state.
    pub runs: Vec<RefineRun>,
    /// Treat the supplied runs as recorded without any refinement (skip
    /// composition with the stored refinement).
    pub reset_refinement: bool,
    /// Display to refine; defaults to the first calibrated display.
    pub display_id: Option<String>,
}

/// One diagnostic run: tracking dump + dot events, by path.
#[derive(Debug, Clone)]
pub struct RefineRun {
    /// Tracking dump CSV (`<base>.tracking.csv`).
    pub tracking_csv: PathBuf,
    /// Dot timestamp CSV (`<base>.events.csv`), rows `ts_ms,seq,u,v,phase`.
    pub events_csv: PathBuf,
}

/// Outcome of a successful refinement fit.
#[derive(Debug, Clone)]
pub struct RefineReport {
    /// Per-run alignment results (delta ms beyond nominal, correlation).
    pub alignments: Vec<(f64, (f32, f32))>,
    /// Number of dots with enough settled frames to contribute.
    pub dots_used: usize,
    /// Fitted (and composed) refinement now stored in the profile.
    pub refinement: AffineRefinement,
    /// Median per-dot error in pixels before / after the refinement.
    pub err_before_px: f32,
    pub err_after_px: f32,
}

/// One dot onset from the events CSV.
#[derive(Debug, Clone, Copy)]
struct DotEvent {
    ts_ms: f64,
    seq: usize,
    u: f32,
    v: f32,
}

/// One usable tracking frame.
#[derive(Debug, Clone, Copy)]
struct FramePoint {
    ts_ms: f64,
    u: f32,
    v: f32,
}

/// Settled-gaze window inside a dot, in ms after dot onset.
const SETTLE_START_MS: f64 = 1400.0;
const SETTLE_END_MS: f64 = 2500.0;
/// Minimum frames inside a dot's settled window for it to contribute.
const MIN_FRAMES_PER_DOT: usize = 5;
/// Alignment scan range/step around the nominal offset (ms).
const SCAN_MIN_MS: f64 = -15_000.0;
const SCAN_MAX_MS: f64 = 5_000.0;
const SCAN_STEP_MS: f64 = 100.0;
/// Minimum correlation score (u + v) to accept an alignment.
const MIN_ALIGNMENT_SCORE: f32 = 0.9;

fn parse_f64(s: &str) -> Option<f64> {
    s.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

fn parse_f32(s: &str) -> Option<f32> {
    s.trim().parse::<f32>().ok().filter(|v| v.is_finite())
}

/// Parses the headerless events CSV: `ts_ms,seq,u,v,phase` rows; returns the
/// dot onsets (skipping the seq-0 ready dot and non-start phases).
pub fn parse_events_csv(text: &str) -> Vec<DotEvent> {
    let mut dots = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let cols: Vec<&str> = line.split(',').map(str::trim).collect();
        if cols.len() < 5 {
            continue;
        }
        let (Some(ts), Some(seq), Some(u), Some(v)) = (
            parse_f64(cols[0]),
            cols[1].parse::<usize>().ok(),
            parse_f32(cols[2]),
            parse_f32(cols[3]),
        ) else {
            continue; // header or malformed row
        };
        if seq == 0 || cols[4] != "start" {
            continue;
        }
        dots.push(DotEvent { ts_ms: ts, seq, u, v });
    }
    dots.sort_by_key(|d| d.seq);
    dots
}

/// Parses the tracking dump CSV, keeping frames with finite predictions that
/// were not dropped.
pub fn parse_tracking_csv(text: &str) -> anyhow::Result<Vec<FramePoint>> {
    let mut lines = text.lines();
    let header: Vec<String> = lines
        .next()
        .ok_or_else(|| anyhow::anyhow!("tracking CSV is empty"))?
        .split(',')
        .map(|s| s.trim().to_string())
        .collect();
    let idx = |name: &str| -> anyhow::Result<usize> {
        header
            .iter()
            .position(|h| h == name)
            .ok_or_else(|| anyhow::anyhow!("tracking CSV missing column '{name}'"))
    };
    let (i_ts, i_drop, i_u, i_v) = (idx("ts_ms")?, idx("drop")?, idx("u_pred")?, idx("v_pred")?);
    let mut frames = Vec::new();
    for line in lines {
        let cols: Vec<&str> = line.split(',').collect();
        if cols.len() <= i_v {
            continue;
        }
        let (Some(ts), Some(u), Some(v)) =
            (parse_f64(cols[i_ts]), parse_f32(cols[i_u]), parse_f32(cols[i_v]))
        else {
            continue;
        };
        if cols[i_drop].trim() != "none" {
            continue; // dropped frame (drop reason string)
        }
        frames.push(FramePoint { ts_ms: ts, u, v });
    }
    Ok(frames)
}

/// Pearson correlation; 0.0 for degenerate input.
fn correlation(x: &[f32], y: &[f32]) -> f32 {
    if x.len() != y.len() || x.len() < 3 {
        return 0.0;
    }
    let n = x.len() as f64;
    let mx = x.iter().map(|&a| a as f64).sum::<f64>() / n;
    let my = y.iter().map(|&a| a as f64).sum::<f64>() / n;
    let mut num = 0.0;
    let mut dx = 0.0;
    let mut dy = 0.0;
    for (&a, &b) in x.iter().zip(y) {
        num += (a as f64 - mx) * (b as f64 - my);
        dx += (a as f64 - mx).powi(2);
        dy += (b as f64 - my).powi(2);
    }
    if dx <= 0.0 || dy <= 0.0 {
        return 0.0;
    }
    (num / (dx * dy).sqrt()) as f32
}

/// Per-dot settled means at a given event→frame offset.
fn settled_pairs(
    dots: &[DotEvent],
    frames: &[FramePoint],
    offset_ms: f64,
) -> Vec<((f32, f32), (f32, f32))> {
    let mut pairs = Vec::new();
    for dot in dots {
        let t0 = dot.ts_ms - offset_ms + SETTLE_START_MS;
        let t1 = dot.ts_ms - offset_ms + SETTLE_END_MS;
        let win: Vec<&FramePoint> =
            frames.iter().filter(|f| f.ts_ms >= t0 && f.ts_ms <= t1).collect();
        if win.len() < MIN_FRAMES_PER_DOT {
            continue;
        }
        let mean = |get: fn(&FramePoint) -> f32| {
            win.iter().map(|f| get(f)).sum::<f32>() / win.len() as f32
        };
        let (pu, pv) = (mean(|f| f.u), mean(|f| f.v));
        pairs.push(((pu, pv), (dot.u, dot.v)));
    }
    pairs
}

/// Scans alignment offsets and returns the best (delta, correlation, pairs).
fn align(
    dots: &[DotEvent],
    frames: &[FramePoint],
    nominal_offset_ms: f64,
) -> anyhow::Result<(f64, (f32, f32), Vec<((f32, f32), (f32, f32))>)> {
    let mut best: Option<(f32, f64, (f32, f32), Vec<_>)> = None;
    let mut delta = SCAN_MIN_MS;
    while delta <= SCAN_MAX_MS {
        let offset = nominal_offset_ms + delta;
        let pairs = settled_pairs(dots, frames, offset);
        if pairs.len() >= 4 {
            let pred_u: Vec<f32> = pairs.iter().map(|p| p.0 .0).collect();
            let pred_v: Vec<f32> = pairs.iter().map(|p| p.0 .1).collect();
            let true_u: Vec<f32> = pairs.iter().map(|p| p.1 .0).collect();
            let true_v: Vec<f32> = pairs.iter().map(|p| p.1 .1).collect();
            let (ru, rv) = (correlation(&true_u, &pred_u), correlation(&true_v, &pred_v));
            let score = ru + rv;
            if best.as_ref().is_none_or(|b| score > b.0) {
                best = Some((score, delta, (ru, rv), pairs));
            }
        }
        delta += SCAN_STEP_MS;
    }
    let Some((score, delta, corr, pairs)) = best else {
        bail!("no alignment produced at least 4 usable dots; check the diagnostic run");
    };
    if score < MIN_ALIGNMENT_SCORE {
        bail!(
            "best alignment correlation too low (u={:.2}, v={:.2}); the run does not track the dots",
            corr.0,
            corr.1
        );
    }
    Ok((delta, corr, pairs))
}

/// Median of an unsorted f32 slice.
fn median(values: &mut [f32]) -> f32 {
    if values.is_empty() {
        return f32::NAN;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = values.len();
    if n % 2 == 1 {
        values[n / 2]
    } else {
        (values[n / 2 - 1] + values[n / 2]) / 2.0
    }
}

fn error_px(
    pairs: &[((f32, f32), (f32, f32))],
    refinement: AffineRefinement,
    w: f32,
    h: f32,
) -> f32 {
    let mut errs: Vec<f32> = pairs
        .iter()
        .map(|&(pred, truth)| {
            let (u, v) = refinement.apply(pred.0 as f64, pred.1 as f64);
            let du = (u as f32 - truth.0) * w;
            let dv = (v as f32 - truth.1) * h;
            (du * du + dv * dv).sqrt()
        })
        .collect();
    median(&mut errs)
}

/// Fits and stores an affine refinement from one or more diagnostic runs.
///
/// Every supplied run must have been recorded with the same stored
/// refinement state. The fitted correction maps current predictions to the
/// ground-truth dots and is composed with the stored refinement; pass
/// `reset_refinement` when the runs predate any refinement (the fit then
/// replaces the stored value outright).
pub fn refine_calibration(
    store: &ProfileStore,
    options: &RefineOptions,
) -> anyhow::Result<RefineReport> {
    if options.runs.is_empty() {
        bail!("no diagnostic runs supplied");
    }
    let mut all_pairs: Vec<((f32, f32), (f32, f32))> = Vec::new();
    let mut alignments: Vec<(f64, (f32, f32))> = Vec::new();
    for run in &options.runs {
        let events_text = std::fs::read_to_string(&run.events_csv)
            .with_context(|| format!("reading {}", run.events_csv.display()))?;
        let tracking_text = std::fs::read_to_string(&run.tracking_csv)
            .with_context(|| format!("reading {}", run.tracking_csv.display()))?;
        let dots = parse_events_csv(&events_text);
        let frames = parse_tracking_csv(&tracking_text)?;
        if dots.len() < 4 {
            bail!("{} has {} usable dots; need at least 4", run.events_csv.display(), dots.len());
        }
        if frames.is_empty() {
            bail!("{} has no usable prediction frames", run.tracking_csv.display());
        }
        let first_event = dots.iter().map(|d| d.ts_ms).fold(f64::INFINITY, f64::min);
        let first_frame = frames.iter().map(|f| f.ts_ms).fold(f64::INFINITY, f64::min);
        let (delta, corr, pairs) = align(&dots, &frames, first_event - first_frame)?;
        alignments.push((delta, corr));
        all_pairs.extend(pairs);
    }

    let pred: Vec<(f32, f32)> = all_pairs.iter().map(|p| p.0).collect();
    let truth: Vec<(f32, f32)> = all_pairs.iter().map(|p| p.1).collect();
    let correction = fit_affine_refinement(&pred, &truth)
        .map_err(|err| anyhow::anyhow!("fitting refinement: {err}"))?;

    let mut profile = store
        .load_calibration()?
        .ok_or_else(|| anyhow::anyhow!("no calibration stored; run a calibration first"))?;
    let display = match &options.display_id {
        Some(id) => profile
            .mapping
            .displays
            .iter_mut()
            .find(|d| &d.display_id == id)
            .ok_or_else(|| anyhow::anyhow!("display '{id}' not found in profile"))?,
        None => profile
            .mapping
            .displays
            .first_mut()
            .ok_or_else(|| anyhow::anyhow!("calibration has no displays"))?,
    };
    let (w, h) = (display.rect.w, display.rect.h);
    let composed = if options.reset_refinement {
        correction
    } else {
        match display.refinement {
            Some(existing) => correction.compose_after(existing),
            None => correction,
        }
    };
    display.refinement = Some(composed);
    store.save_calibration(&profile)?;

    Ok(RefineReport {
        alignments,
        dots_used: all_pairs.len(),
        refinement: composed,
        err_before_px: error_px(&all_pairs, AffineRefinement::IDENTITY, w, h),
        err_after_px: error_px(&all_pairs, composed, w, h),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(ts: f64, u: f32, v: f32) -> FramePoint {
        FramePoint { ts_ms: ts, u, v }
    }

    fn dot(seq: usize, ts: f64, u: f32, v: f32) -> DotEvent {
        DotEvent { ts_ms: ts, seq, u, v }
    }

    #[test]
    fn parses_events_csv_skipping_header_and_non_starts() {
        let text = "1798666489671,0,.500,.500,start\n1798666492276,1,.120,.120,start\n1798666492270,0,.500,.500,end\nbad,line\n";
        let dots = parse_events_csv(text);
        assert_eq!(dots.len(), 1);
        assert_eq!(dots[0].seq, 1);
        assert!((dots[0].u - 0.12).abs() < 1e-6);
    }

    #[test]
    fn parses_tracking_csv_dropped_and_nan_frames() {
        let text = "ts_ms,epoch,face,quality_ok,eyes_closed,drop,confidence,u_pred,v_pred\n\
                    100,2,1,1,0,none,0.9,0.2,0.3\n\
                    200,2,1,1,0,glare,0.9,0.2,0.3\n\
                    300,2,1,1,0,none,0.9,NaN,NaN\n";
        let frames = parse_tracking_csv(text).unwrap();
        assert_eq!(frames.len(), 1);
        assert!((frames[0].ts_ms - 100.0).abs() < 1e-6);
    }

    #[test]
    fn alignment_recovers_known_offset() {
        // 4 dots on a grid; predictions lag each dot onset by ARMS ms
        // (arming delay before the first tracking frame is written).
        const ARMS: f64 = 6000.0;
        let dots = vec![
            dot(1, 10_000.0, 0.1, 0.1),
            dot(2, 12_600.0, 0.9, 0.1),
            dot(3, 15_200.0, 0.1, 0.9),
            dot(4, 17_800.0, 0.9, 0.9),
        ];
        let mut frames = Vec::new();
        for d in &dots {
            for k in 0..12 {
                let t = d.ts_ms
                    + ARMS
                    + SETTLE_START_MS
                    + k as f64 * ((SETTLE_END_MS - SETTLE_START_MS) / 12.0);
                frames.push(frame(t, 0.5 + 0.5 * (d.u - 0.5), 0.5 + 0.5 * (d.v - 0.5)));
            }
        }
        // settled windows match the frame bursts when dot.ts - offset +
        // SETTLE_START_MS == dot.ts + ARMS + SETTLE_START_MS, i.e. the true
        // offset is -ARMS; the scan must find delta = true - nominal.
        let nominal = 10_000.0 - (10_000.0 + ARMS + SETTLE_START_MS);
        let (delta, corr, pairs) = align(&dots, &frames, nominal).unwrap();
        assert!(corr.0 > 0.99 && corr.1 > 0.99, "corr={corr:?} delta={delta}");
        assert_eq!(pairs.len(), 4);
        // whatever delta wins, each dot must map to its own frames
        for (pred, truth) in &pairs {
            let want_u = 0.5 + 0.5 * (truth.0 - 0.5);
            let want_v = 0.5 + 0.5 * (truth.1 - 0.5);
            assert!((pred.0 - want_u).abs() < 0.02, "pred={pred:?} truth={truth:?}");
            assert!((pred.1 - want_v).abs() < 0.02, "pred={pred:?} truth={truth:?}");
        }
    }

    #[test]
    fn correlation_detects_linear_relation() {
        let x = vec![0.1_f32, 0.3, 0.5, 0.9];
        let y: Vec<f32> = x.iter().map(|v| 0.8 * v + 0.1).collect();
        assert!(correlation(&x, &y) > 0.99);
        assert!(correlation(&x, &x.iter().rev().cloned().collect::<Vec<_>>()) < -0.9);
    }

    #[test]
    fn refine_fits_and_composes_correction() {
        // Realistic calibration under-gain: predictions reach only 85% of the
        // true excursion around center 0.5, plus a small offset.
        let truth = vec![(0.1, 0.1), (0.9, 0.1), (0.1, 0.9), (0.9, 0.9), (0.5, 0.5), (0.3, 0.7)];
        let pred: Vec<(f32, f32)> = truth
            .iter()
            .map(|&(u, v)| (0.5 + 0.85 * (u - 0.5) + 0.02, 0.5 + 0.85 * (v - 0.5) - 0.01))
            .collect();
        let fit = fit_affine_refinement(&pred, &truth).unwrap();
        for (p, t) in pred.iter().zip(&truth) {
            let (u, v) = fit.apply(p.0 as f64, p.1 as f64);
            assert!((u as f32 - t.0).abs() < 1e-4, "u={u} want {}", t.0);
            assert!((v as f32 - t.1).abs() < 1e-4, "v={v} want {}", t.1);
        }
        // compose: applying correction after identity equals correction
        assert_eq!(fit.compose_after(AffineRefinement::IDENTITY), fit);
    }

    #[test]
    fn refine_rejects_degenerate_or_short_input() {
        let good = vec![(0.2f32, 0.2f32), (0.8, 0.2), (0.2, 0.8), (0.8, 0.8)];
        assert!(fit_affine_refinement(&good[..3], &good[..3]).is_err());
        // no spread on one axis
        let flat_v: Vec<(f32, f32)> = good.iter().map(|&(u, _)| (u, 0.5)).collect();
        assert!(fit_affine_refinement(&flat_v, &good).is_err());
    }
}
