//! `heimdall-research` CLI: synthetic stream generation and metrics reporting.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use heimdall_research::metrics::{error_metrics, latency_stats};
use heimdall_research::replay::REPLAY_SCHEMA_VERSION;
use heimdall_research::synthetic::{generate, SyntheticConfig};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(
    name = "heimdall-research",
    version,
    about = "Heimdall research/replay/benchmark tooling (synthetic streams and metrics)"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Generate a deterministic synthetic session and print a summary
    Synth {
        /// Frame rate in frames per second
        #[arg(long, default_value_t = 30)]
        fps: u32,
        /// Session duration in milliseconds
        #[arg(long, default_value_t = 12_000)]
        duration_ms: u64,
        /// PRNG seed
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Per-axis Gaussian gaze noise in degrees
        #[arg(long, default_value_t = 0.35)]
        noise_deg: f32,
        /// Write the replay/session JSON description to this path
        #[arg(long)]
        out: Option<PathBuf>,
        /// Write generated frames as JSON to this path
        #[arg(long)]
        frames_out: Option<PathBuf>,
    },
    /// Compute error/latency metrics from comma-separated samples
    Metrics {
        /// Pixel error samples, comma-separated
        #[arg(long, value_delimiter = ',')]
        errors_px: Vec<f32>,
        /// Latency samples in milliseconds, comma-separated
        #[arg(long, value_delimiter = ',')]
        latencies_ms: Vec<f32>,
        /// Pixels per degree for the active display
        #[arg(long, default_value_t = 38.0)]
        pixels_per_degree: f32,
    },
    /// Validate a replay/session JSON file and print a summary
    Replay {
        /// Path to a session.json written by the synthetic generator or recorder
        session: PathBuf,
    },
    /// Print build and schema information
    Info,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Synth { fps, duration_ms, seed, noise_deg, out, frames_out } => {
            let mut config = SyntheticConfig::demo();
            config.fps = fps;
            config.duration_ms = duration_ms;
            config.seed = seed;
            config.gaze_noise_deg = noise_deg;

            let session = generate(&config);
            let replay = session.to_replay(&format!("synthetic-{seed}"));
            replay.validate().map_err(anyhow::Error::msg)?;

            if let Some(path) = &out {
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        fs::create_dir_all(parent)?;
                    }
                }
                fs::write(path, serde_json::to_string_pretty(&replay)?)
                    .with_context(|| format!("writing replay JSON to {}", path.display()))?;
                println!("wrote replay session: {}", path.display());
            }
            if let Some(path) = &frames_out {
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        fs::create_dir_all(parent)?;
                    }
                }
                fs::write(path, serde_json::to_string_pretty(&session.frames)?)
                    .with_context(|| format!("writing frames JSON to {}", path.display()))?;
                println!("wrote frames: {}", path.display());
            }

            let blink_frames = session
                .frames
                .iter()
                .filter(|f| f.left_score >= 0.55 && f.right_score >= 0.55)
                .count();
            let face_lost_frames = session.frames.iter().filter(|f| !f.face_present).count();
            println!("frames: {}", session.frames.len());
            println!("targets: {}", session.targets.len());
            println!("gestures: {}", session.gestures.len());
            println!("both-eyes-closed frames: {blink_frames}");
            println!("face-lost frames: {face_lost_frames}");
            println!("replay schema: {REPLAY_SCHEMA_VERSION}");
        }
        Command::Metrics { errors_px, latencies_ms, pixels_per_degree } => {
            let report = serde_json::json!({
                "error": error_metrics(&errors_px, pixels_per_degree),
                "latency": latency_stats(&latencies_ms),
            });
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        Command::Replay { session } => {
            let raw = fs::read_to_string(&session)
                .with_context(|| format!("reading replay session {}", session.display()))?;
            let replay: heimdall_research::replay::ReplaySession =
                serde_json::from_str(&raw).map_err(anyhow::Error::msg)?;
            replay.validate().map_err(anyhow::Error::msg)?;
            println!("session: {}", replay.session_id);
            println!("schema: {} (valid)", replay.schema_version);
            println!(
                "frames: {} @ {} fps ({}x{})",
                replay.frame_source.frame_count,
                replay.frame_source.fps,
                replay.frame_source.width,
                replay.frame_source.height
            );
            println!(
                "display: {} {}x{} @ {:.2} px/deg",
                replay.display.name,
                replay.display.rect.w,
                replay.display.rect.h,
                replay.display.pixels_per_degree
            );
            println!("targets: {}", replay.targets.len());
            println!("gestures: {}", replay.gestures.len());
        }
        Command::Info => {
            println!("heimdall-research {}", env!("CARGO_PKG_VERSION"));
            println!("replay schema version: {REPLAY_SCHEMA_VERSION}");
            println!("feature dim: {}", heimdall_core::calibration::FEATURE_DIM);
            println!("poly terms: {}", heimdall_core::calibration::POLY_TERMS);
        }
    }
    Ok(())
}
