//! Metrics definitions from `docs/09-evaluation-and-testing.md` §2.

use heimdall_core::calibration::pixels_to_degrees;
use heimdall_core::tracker::Point;
use serde::{Deserialize, Serialize};

/// Nearest-rank percentile over an ascending-sorted slice.
pub fn percentile_sorted(sorted: &[f32], percentile: f32) -> f32 {
    if sorted.is_empty() {
        return 0.0;
    }
    let p = percentile.clamp(0.0, 1.0) as f64;
    let idx = (((p * sorted.len() as f64).ceil()) as usize).saturating_sub(1);
    sorted[idx.min(sorted.len() - 1)]
}

/// Median over an ascending-sorted slice.
pub fn median_sorted(sorted: &[f32]) -> f32 {
    if sorted.is_empty() {
        return 0.0;
    }
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 0 {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    } else {
        sorted[mid]
    }
}

/// Angular/pixel error summary.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ErrorMetrics {
    pub sample_count: usize,
    pub median_px: f32,
    pub p90_px: f32,
    pub max_px: f32,
    pub median_deg: f32,
    pub p90_deg: f32,
    pub max_deg: f32,
}

/// Computes error metrics from pixel errors.
pub fn error_metrics(errors_px: &[f32], pixels_per_degree: f32) -> ErrorMetrics {
    if errors_px.is_empty() {
        return ErrorMetrics {
            sample_count: 0,
            median_px: 0.0,
            p90_px: 0.0,
            max_px: 0.0,
            median_deg: 0.0,
            p90_deg: 0.0,
            max_deg: 0.0,
        };
    }
    let mut sorted: Vec<f32> =
        errors_px.iter().copied().filter(|v| v.is_finite()).map(f32::abs).collect();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = sorted.len();
    let median_px = median_sorted(&sorted);
    let p90_px = percentile_sorted(&sorted, 0.9);
    let max_px = *sorted.last().unwrap_or(&0.0);
    ErrorMetrics {
        sample_count: n,
        median_px,
        p90_px,
        max_px,
        median_deg: pixels_to_degrees(median_px, pixels_per_degree),
        p90_deg: pixels_to_degrees(p90_px, pixels_per_degree),
        max_deg: pixels_to_degrees(max_px, pixels_per_degree),
    }
}

/// Latency percentiles in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LatencyStats {
    pub sample_count: usize,
    pub p50_ms: f32,
    pub p90_ms: f32,
    pub p95_ms: f32,
    pub p99_ms: f32,
    pub max_ms: f32,
}

/// Computes latency percentiles from millisecond samples.
pub fn latency_stats(samples_ms: &[f32]) -> LatencyStats {
    let mut sorted: Vec<f32> = samples_ms.iter().copied().filter(|v| v.is_finite()).collect();
    if sorted.is_empty() {
        return LatencyStats {
            sample_count: 0,
            p50_ms: 0.0,
            p90_ms: 0.0,
            p95_ms: 0.0,
            p99_ms: 0.0,
            max_ms: 0.0,
        };
    }
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    LatencyStats {
        sample_count: sorted.len(),
        p50_ms: percentile_sorted(&sorted, 0.50),
        p90_ms: percentile_sorted(&sorted, 0.90),
        p95_ms: percentile_sorted(&sorted, 0.95),
        p99_ms: percentile_sorted(&sorted, 0.99),
        max_ms: *sorted.last().unwrap_or(&0.0),
    }
}

/// RMS displacement of pointer samples around their mean (docs/09 jitter metric).
pub fn jitter_rms_px(points: &[Point]) -> f32 {
    if points.is_empty() {
        return 0.0;
    }
    let n = points.len() as f32;
    let mean_x = points.iter().map(|p| p.x).sum::<f32>() / n;
    let mean_y = points.iter().map(|p| p.y).sum::<f32>() / n;
    let mean = Point::new(mean_x, mean_y);
    let sum_sq: f32 = points.iter().map(|p| p.distance(mean).powi(2)).sum();
    (sum_sq / n).sqrt()
}

/// Fraction of attempts whose click lands inside an `S x S` target centred on
/// the intended point (`target_half_size_px = S / 2`).
pub fn hit_rate(attempts: &[(Point, Point)], target_half_size_px: f32) -> f32 {
    if attempts.is_empty() {
        return 0.0;
    }
    let hits = attempts
        .iter()
        .filter(|(target, click)| {
            (click.x - target.x).abs() <= target_half_size_px
                && (click.y - target.y).abs() <= target_half_size_px
        })
        .count();
    hits as f32 / attempts.len() as f32
}

/// Blink/click intent metrics.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BlinkMetrics {
    pub attempts: u32,
    pub detected: u32,
    pub recall: f32,
    pub blink_triggered_clicks: u32,
    pub false_clicks: u32,
    pub precision: f32,
    pub tracking_ms: u64,
    pub false_clicks_per_min: f32,
}

/// Computes blink recall/precision and false clicks per minute.
pub fn blink_metrics(
    attempts: u32,
    detected: u32,
    blink_triggered_clicks: u32,
    false_clicks: u32,
    tracking_ms: u64,
) -> BlinkMetrics {
    let recall = if attempts == 0 { 0.0 } else { detected as f32 / attempts as f32 };
    let precision = if blink_triggered_clicks == 0 {
        0.0
    } else {
        (1.0 - (false_clicks.min(blink_triggered_clicks) as f32 / blink_triggered_clicks as f32))
            .clamp(0.0, 1.0)
    };
    let minutes = tracking_ms as f32 / 60_000.0;
    let false_clicks_per_min = if minutes > 0.0 { false_clicks as f32 / minutes } else { 0.0 };
    BlinkMetrics {
        attempts,
        detected,
        recall,
        blink_triggered_clicks,
        false_clicks,
        precision,
        tracking_ms,
        false_clicks_per_min,
    }
}
