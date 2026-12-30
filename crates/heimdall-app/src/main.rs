//! `heimdall` CLI: simulated end-to-end session, profile management, and
//! configuration helpers. The live desktop runtime is wired in later phases.

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
#[cfg(feature = "live")]
use heimdall_app::camera_check::{run_camera_check, CameraCheckOptions};
#[cfg(feature = "live")]
use heimdall_app::controller::ControllerEvent;
#[cfg(feature = "live")]
use heimdall_app::live::{build_live_controller, start_chord_listener, LiveOptions, LiveRuntime};
use heimdall_app::models::models_status_in;
use heimdall_app::profile_store::ProfileStore;
use heimdall_app::sim::{run_simulation, SimOptions};
use heimdall_config::{Config, Paths};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
#[cfg(feature = "live")]
use std::sync::atomic::AtomicBool;

#[derive(Debug, Parser)]
#[command(
    name = "heimdall",
    version,
    about = "Heimdall: webcam gaze control with blink-to-click for the desktop"
)]
struct Cli {
    /// Optional config file path (overrides the default location)
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// Override the data directory (defaults to the platform data dir or HEIMDALL_DATA_DIR)
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run a deterministic end-to-end simulated session (no camera/hardware needed)
    Sim {
        /// Frame rate in frames per second
        #[arg(long, default_value_t = 30)]
        fps: u32,
        /// PRNG seed for future stochastic scripts
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Print the report as JSON
        #[arg(long)]
        json: bool,
        /// Do not auto-accept a degraded (Warn) calibration
        #[arg(long)]
        strict_calibration: bool,
        /// Print a compact per-event trace
        #[arg(long)]
        verbose: bool,
        /// Keep the temporary simulation data directory
        #[arg(long)]
        keep_data: bool,
    },
    /// Start the live camera runtime
    Run {
        /// Camera device index
        #[arg(long, default_value_t = 0)]
        camera: u32,
        /// Override capture width (default from config)
        #[arg(long)]
        width: Option<u32>,
        /// Override capture height (default from config)
        #[arg(long)]
        height: Option<u32>,
        /// Override capture fps (default from config)
        #[arg(long)]
        fps: Option<u32>,
        /// Automatically accept a degraded (Warn) calibration
        #[arg(long)]
        accept_warn: bool,
        /// Arm immediately without waiting for the activation chord
        #[arg(long)]
        arm: bool,
        /// Do not start the global hotkey listener
        #[arg(long)]
        no_hotkey: bool,
        /// Exit after the first armed session disarms
        #[arg(long)]
        once: bool,
        /// Exit as soon as calibration finishes and Tracking is entered
        #[arg(long)]
        calibrate_only: bool,
        /// Stop after this many seconds
        #[arg(long)]
        duration: Option<u64>,
    },
    /// Inspect or manage calibration and blink profiles
    Profile {
        #[command(subcommand)]
        command: ProfileCommand,
    },
    /// Inspect or validate configuration
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Verify bundled model artifacts
    Models {
        #[command(subcommand)]
        command: ModelsCommand,
    },
    /// Camera diagnostics (requires the `live` feature)
    Camera {
        #[command(subcommand)]
        command: CameraCommand,
    },
    /// Print local profile/config status
    Status,
}

#[derive(Debug, Subcommand)]
enum ProfileCommand {
    /// List stored profiles
    List,
    /// Show calibration validation metrics
    Show,
    /// Delete stored calibration
    DeleteCalibration,
    /// Restore the previous calibration from history
    Rollback,
    /// Delete the blink/intent profile
    DeleteIntent,
    /// Delete all stored Heimdall data
    DeleteAll,
    /// Fit and store a calibration profile from a captured calibration run
    FitFromSamples {
        /// Calibration samples CSV (`HEIMDALL_CALIBRATION_DUMP` file);
        /// a sibling `<file>.validation.csv` supplies the check-dot errors
        #[arg(long = "samples", required = true)]
        samples: std::path::PathBuf,
    },
    /// Fit a diagnostic-driven affine refinement from gaze diagnostic runs
    Refine {
        /// Tracking dump CSV written by the diagnostic (`<base>.tracking.csv`);
        /// repeat with each `--events` pair to refine from multiple runs
        #[arg(long = "tracking", required = true)]
        tracking: Vec<std::path::PathBuf>,
        /// Dot timestamp CSV written by the diagnostic (`<base>.events.csv`),
        /// paired with each `--tracking` in order
        #[arg(long = "events", required = true)]
        events: Vec<std::path::PathBuf>,
        /// Runs predate any stored refinement; replace it instead of composing
        #[arg(long)]
        reset_refinement: bool,
        /// Display id to refine (defaults to the first calibrated display)
        #[arg(long)]
        display: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum ConfigCommand {
    /// Print the effective config as TOML
    Show,
    /// Validate the effective config
    Validate,
    /// Write the default config file if none exists
    Init,
    /// Print resolved data paths
    Path,
}

#[derive(Debug, Subcommand)]
enum ModelsCommand {
    /// Verify bundled model files and manifest against embedded hashes
    Verify {
        /// Models directory to inspect (defaults to the data dir's models folder)
        #[arg(long)]
        dir: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
enum CameraCommand {
    /// List available camera devices
    List,
    /// Open a camera and run real face + gaze diagnostics
    Check {
        /// Camera index
        #[arg(long, default_value_t = 0)]
        camera: u32,
        /// Number of frames to process
        #[arg(long, default_value_t = 30)]
        frames: u32,
        /// Requested frame width
        #[arg(long, default_value_t = 640)]
        width: u32,
        /// Requested frame height
        #[arg(long, default_value_t = 480)]
        height: u32,
        /// Requested frame rate
        #[arg(long, default_value_t = 30)]
        fps: u32,
        /// Write an annotated 24-bit BMP of the last frame with a face
        #[arg(long)]
        dump: Option<PathBuf>,
        /// Write an annotated BMP for every processed frame into this directory
        #[arg(long)]
        dump_all: Option<PathBuf>,
        /// With --dump-all, only dump frames whose max closure reaches this value
        #[arg(long)]
        dump_closure_threshold: Option<f32>,
        /// YuNet detection score threshold
        #[arg(long, default_value_t = 0.6)]
        score_threshold: f32,
        /// YuNet NMS IoU threshold
        #[arg(long, default_value_t = 0.3)]
        nms_iou: f32,
        /// Print per-eye ROI/openness tuning diagnostics
        #[arg(long)]
        eye_debug: bool,
    },
}

#[cfg(feature = "live")]
fn print_live_events(events: &[ControllerEvent]) {
    use heimdall_app::calibration_flow::CalibrationEvent;
    for event in events {
        match event {
            ControllerEvent::StateChanged { state, epoch, reason, ts_ms } => {
                println!(
                    "state -> {state:?} (epoch {}, t={ts_ms}ms{})",
                    epoch.0,
                    reason.as_ref().map(|r| format!(", reason={r}")).unwrap_or_default()
                );
            }
            ControllerEvent::Calibration(CalibrationEvent::FramingProgress {
                stable_ms,
                required_ms,
                hint,
                ..
            }) => {
                if let Some(hint) = hint {
                    println!("framing: {hint} ({stable_ms}/{required_ms} ms)");
                } else if *stable_ms == 0 || *stable_ms >= *required_ms {
                    println!("framing: {stable_ms}/{required_ms} ms");
                }
            }
            ControllerEvent::Calibration(CalibrationEvent::PhaseChanged { phase, .. }) => {
                println!("calibration phase: {phase:?}");
            }
            ControllerEvent::Calibration(CalibrationEvent::PointStarted {
                index,
                total,
                u,
                v,
                ..
            }) => {
                let col = if *u < 0.34 {
                    "left"
                } else if *u > 0.66 {
                    "right"
                } else {
                    "middle"
                };
                let row = if *v < 0.34 {
                    "top"
                } else if *v > 0.66 {
                    "bottom"
                } else {
                    "middle"
                };
                println!(
                    "calibration point {}/{} - look at {row}-{col} ({u:.2},{v:.2})",
                    *index + 1,
                    total
                );
            }
            ControllerEvent::Calibration(CalibrationEvent::PointCompleted {
                index,
                collected,
                ..
            }) => {
                println!("  point {} complete ({} samples)", *index + 1, collected);
            }
            ControllerEvent::Calibration(CalibrationEvent::PointRetry {
                index,
                attempt,
                collected,
                ..
            }) => {
                println!(
                    "  retry point {} attempt {} ({} samples)",
                    *index + 1,
                    attempt,
                    collected
                );
            }
            ControllerEvent::Calibration(CalibrationEvent::PointSkipped {
                index,
                collected,
                ..
            }) => {
                println!("  skipped point {} (only {collected} samples)", *index + 1);
            }
            ControllerEvent::Calibration(CalibrationEvent::FitCompleted { lambda, .. }) => {
                println!("  calibration fit complete (lambda={lambda:.4})");
            }
            ControllerEvent::Calibration(CalibrationEvent::Failed { reason, .. }) => {
                println!("calibration failed: {reason}");
            }
            ControllerEvent::CalibrationCompleted { status, median_deg, p90_deg, .. } => {
                println!(
                    "calibration complete: {status:?} median={median_deg:.2} deg p90={p90_deg:.2} deg"
                );
            }
            ControllerEvent::Click { button, gesture, x, y, .. } => {
                println!("click: {button:?} via {gesture:?} at ({x:.0},{y:.0})");
            }
            ControllerEvent::ClickSuppressed { gesture, reason, .. } => {
                println!("click suppressed: {gesture:?} ({reason:?})");
            }
            ControllerEvent::QualityHint { hint, .. } => println!("quality: {hint}"),
            ControllerEvent::FaceLost { .. } => println!("face lost - paused"),
            ControllerEvent::FaceReacquired { .. } => println!("face reacquired"),
            ControllerEvent::MouseOverride { active, .. } => {
                println!("mouse override active={active}");
            }
            ControllerEvent::Error { message, .. } => eprintln!("error: {message}"),
            ControllerEvent::Log { message, .. } => println!("{message}"),
            ControllerEvent::BlinkSetup(event) => println!("blink setup: {event:?}"),
            ControllerEvent::PointerMoved { .. }
            | ControllerEvent::Intent(_)
            | ControllerEvent::Calibration(_) => {}
        }
    }
    let _ = std::io::stdout().flush();
}

fn resolve_paths(cli: &Cli) -> Paths {
    match &cli.data_dir {
        Some(dir) => Paths::from_root(dir.clone()),
        None => Paths::resolve(),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let paths = resolve_paths(&cli);

    match &cli.command {
        Command::Sim { fps, seed, json, strict_calibration, verbose, keep_data } => {
            let report = run_simulation(SimOptions {
                fps: *fps,
                seed: *seed,
                accept_degraded_calibration: !*strict_calibration,
                data_dir: cli.data_dir.clone(),
                verbose: *verbose,
                keep_data: *keep_data,
            })?;
            if *json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("Heimdall simulated session");
                println!("  final state:       {}", report.final_state);
                println!("  frames processed:  {}", report.frames_processed);
                println!("  simulated time:    {} ms", report.simulated_ms);
                println!("  wall time:         {} ms", report.elapsed_real_ms);
                match &report.calibration {
                    Some(cal) => println!(
                        "  calibration:       {} (median {:.3} deg, p90 {:.3} deg)",
                        cal.status, cal.median_deg, cal.p90_deg
                    ),
                    None => println!("  calibration:       none"),
                }
                println!(
                    "  clicks:            {} injected / {} recorded, {} pointer actions",
                    report.clicks_injected, report.clicks_recorded, report.pointer_actions
                );
                for click in &report.clicks {
                    println!(
                        "    - t={}ms {} {} at ({:.0}, {:.0})",
                        click.ts_ms, click.button, click.gesture, click.x, click.y
                    );
                }
                println!(
                    "  suppressed clicks: {}, ignored blinks: {}",
                    report.suppressed_clicks, report.ignored_blinks
                );
                if !report.errors.is_empty() {
                    println!("  errors:            {}", report.errors.join("; "));
                }
                println!("  states:");
                for state in &report.states {
                    println!("    - t={}ms {:?} (epoch {})", state.ts_ms, state.state, state.epoch);
                }
            }
            if report.final_state != "Disarmed" || !report.errors.is_empty() {
                bail!("simulation did not complete cleanly");
            }
            Ok(())
        }
        Command::Run {
            camera,
            width,
            height,
            fps,
            accept_warn,
            arm,
            no_hotkey,
            once,
            calibrate_only,
            duration,
        } => {
            #[cfg(feature = "live")]
            {
                if *no_hotkey && !*arm {
                    bail!("no arming source: supply --arm or enable the hotkey listener");
                }
                let mut config = Config::load_resolving(cli.config.as_deref(), &paths)?;
                config.camera.index = *camera;
                if let Some(width) = width {
                    config.camera.width = *width;
                }
                if let Some(height) = height {
                    config.camera.height = *height;
                }
                if let Some(fps) = fps {
                    config.camera.fps = *fps;
                }
                if let Err(issues) = config.validate() {
                    let text = issues
                        .iter()
                        .map(|i| format!("  - {}: {}", i.field, i.message))
                        .collect::<Vec<_>>()
                        .join("\n");
                    bail!("invalid config:\n{text}");
                }
                paths.ensure_dirs().context("creating Heimdall data directories")?;
                let store = ProfileStore::new(paths.clone());
                let controller =
                    build_live_controller(config.clone(), paths.clone(), store, *accept_warn)?;
                println!("vision:      {}", controller.vision_name());
                println!("camera:      {}", controller.camera_description());
                let mut listener = None;
                let mut chord_rx = None;
                if !*no_hotkey {
                    match start_chord_listener(controller.config()) {
                        Ok((started, rx)) => {
                            listener = Some(started);
                            chord_rx = Some(rx);
                            println!(
                                "hotkey:      {} ({:?})",
                                controller.config().effective_chord(),
                                controller.config().hotkey.mode
                            );
                        }
                        Err(err) => {
                            eprintln!("warning: hotkey listener unavailable: {err:#}");
                            if !*arm {
                                bail!("hotkey listener failed and --arm was not supplied");
                            }
                        }
                    }
                }
                let options = LiveOptions {
                    arm_on_start: *arm,
                    once: *once,
                    duration_ms: duration.map(|s| s.saturating_mul(1000)),
                    stop_after_tracking: *calibrate_only,
                };
                let abort = AtomicBool::new(false);
                let mut runtime = LiveRuntime::new(controller, listener, chord_rx);
                println!("live runtime ready (Esc disarms; Ctrl+C exits)");
                let mut emit = |events: &[ControllerEvent]| print_live_events(events);
                runtime.run(&options, &abort, &mut emit)?;
                Ok(())
            }
            #[cfg(not(feature = "live"))]
            {
                let _ = (
                    camera,
                    width,
                    height,
                    fps,
                    accept_warn,
                    arm,
                    no_hotkey,
                    once,
                    calibrate_only,
                    duration,
                );
                bail!("live runtime unavailable in this build (enable the `live` feature)")
            }
        }
        Command::Profile { command } => {
            let store = ProfileStore::new(paths.clone());
            match command {
                ProfileCommand::List => {
                    let has_cal = store.has_calibration();
                    println!("calibration: {}", if has_cal { "present" } else { "none" });
                    if let Ok(history) = store.load_history() {
                        println!("calibration history: {}", history.len());
                    }
                    match store.load_intent() {
                        Ok(Some(profile)) => println!(
                            "intent profile: present (wink_passed={}, dwell_only={}, intent_blink_min_ms={})",
                            profile.wink_passed, profile.dwell_only, profile.thresholds.intent_blink_min_ms
                        ),
                        Ok(None) => println!("intent profile: none"),
                        Err(err) => println!("intent profile: unreadable ({err})"),
                    }
                }
                ProfileCommand::Show => match store.load_calibration() {
                    Ok(Some(profile)) => {
                        println!("{}", serde_json::to_string_pretty(&profile)?);
                    }
                    Ok(None) => println!("no calibration stored"),
                    Err(err) => return Err(err).context("loading calibration profile"),
                },
                ProfileCommand::DeleteCalibration => {
                    store.delete_calibration()?;
                    println!("calibration deleted");
                }
                ProfileCommand::Rollback => match store.rollback_last()? {
                    Some(profile) => println!(
                        "rolled back to {} (fingerprint {})",
                        profile.profile_id, profile.layout_fingerprint
                    ),
                    None => println!("no calibration history to roll back to"),
                },
                ProfileCommand::DeleteIntent => {
                    store.delete_intent()?;
                    println!("intent profile deleted");
                }
                ProfileCommand::DeleteAll => {
                    store.delete_all_data()?;
                    println!("all Heimdall data deleted from {}", paths.root().display());
                }
                ProfileCommand::FitFromSamples { samples } => {
                    let config = Config::load_resolving(cli.config.as_deref(), &paths)?;
                    let report = heimdall_app::offline_fit::fit_offline(
                        &config,
                        &paths,
                        &store,
                        &heimdall_app::offline_fit::OfflineFitOptions {
                            samples_csv: samples.clone(),
                        },
                    )?;
                    println!(
                        "fitted {} samples across {} points -> profile {}",
                        report.samples, report.training_points, report.profile_id
                    );
                    println!(
                        "validation: median {:.2} deg, p90 {:.2} deg, status {:?}",
                        report.validation.median_deg, report.validation.p90_deg, report.status
                    );
                    println!("calibration stored; restart any running runtime to load it");
                }
                ProfileCommand::Refine { tracking, events, reset_refinement, display } => {
                    if tracking.len() != events.len() {
                        bail!(
                            "got {} --tracking and {} --events; supply matching pairs",
                            tracking.len(),
                            events.len()
                        );
                    }
                    let options = heimdall_app::refine::RefineOptions {
                        runs: tracking
                            .iter()
                            .zip(events)
                            .map(|(tracking_csv, events_csv)| heimdall_app::refine::RefineRun {
                                tracking_csv: tracking_csv.clone(),
                                events_csv: events_csv.clone(),
                            })
                            .collect(),
                        reset_refinement: *reset_refinement,
                        display_id: display.clone(),
                    };
                    let report = heimdall_app::refine::refine_calibration(&store, &options)?;
                    for (i, (delta, corr)) in report.alignments.iter().enumerate() {
                        println!(
                            "run {}: alignment delta {:+.0} ms (correlation u={:.2} v={:.2})",
                            i + 1,
                            delta,
                            corr.0,
                            corr.1
                        );
                    }
                    println!(
                        "refinement: gain_u={:.3} gain_v={:.3} offset_u={:+.3} offset_v={:+.3} ({} dots)",
                        report.refinement.gain_u,
                        report.refinement.gain_v,
                        report.refinement.offset_u,
                        report.refinement.offset_v,
                        report.dots_used
                    );
                    println!(
                        "median per-dot error: {:.0} px -> {:.0} px",
                        report.err_before_px, report.err_after_px
                    );
                    println!("refinement stored; restart any running runtime to load it");
                }
            }
            Ok(())
        }
        Command::Config { command } => match command {
            ConfigCommand::Show => {
                let config = Config::load_resolving(cli.config.as_deref(), &paths)?;
                println!("{}", toml::to_string_pretty(&config)?);
                Ok(())
            }
            ConfigCommand::Validate => {
                let config = Config::load_resolving(cli.config.as_deref(), &paths)?;
                config.validate().map_err(|issues| {
                    anyhow::anyhow!(
                        "invalid config:\n{}",
                        issues
                            .iter()
                            .map(|i| format!("  - {}: {}", i.field, i.message))
                            .collect::<Vec<_>>()
                            .join("\n")
                    )
                })?;
                println!("config OK");
                Ok(())
            }
            ConfigCommand::Init => {
                let path = paths.config_file();
                if path.exists() {
                    println!("config already exists at {}", path.display());
                } else {
                    Config::default().save(&paths)?;
                    println!("wrote default config to {}", path.display());
                }
                Ok(())
            }
            ConfigCommand::Path => {
                println!("data dir:   {}", paths.root().display());
                println!("config file: {}", paths.config_file().display());
                println!("profiles:   {}", paths.default_profile_dir().display());
                println!("models:     {}", paths.models_dir().display());
                Ok(())
            }
        },
        Command::Models { command } => match command {
            ModelsCommand::Verify { dir } => {
                let models_dir = dir.clone().unwrap_or_else(|| paths.models_dir());
                let status = models_status_in(&models_dir);
                println!("models dir: {}", models_dir.display());
                let manifest_state = if status.manifest_verified {
                    "verified"
                } else if status.manifest_present {
                    "differs from bundled manifest"
                } else {
                    "missing"
                };
                println!("manifest:   {} ({manifest_state})", status.manifest_path.display());
                for entry in &status.models {
                    let state = if entry.verified {
                        "verified".to_string()
                    } else {
                        format!("FAILED ({})", entry.error.as_deref().unwrap_or("unknown"))
                    };
                    println!("  {:<18} {}  {}", entry.id, state, entry.path.display());
                }
                if !status.all_verified {
                    bail!("model verification failed");
                }
                println!("all {} bundled models verified", status.models.len());
                Ok(())
            }
        },
        Command::Camera { command } => match command {
            CameraCommand::List => {
                #[cfg(feature = "live")]
                {
                    let cameras = heimdall_vision::camera_nokhwa::list_cameras()?;
                    if cameras.is_empty() {
                        println!("no cameras found");
                    } else {
                        for camera in cameras {
                            println!("{camera}");
                        }
                    }
                    Ok(())
                }
                #[cfg(not(feature = "live"))]
                {
                    bail!("camera diagnostics require the `live` feature")
                }
            }
            CameraCommand::Check {
                camera,
                frames,
                width,
                height,
                fps,
                dump,
                dump_all,
                dump_closure_threshold,
                score_threshold,
                nms_iou,
                eye_debug,
            } => {
                #[cfg(feature = "live")]
                {
                    let opts = CameraCheckOptions {
                        camera: *camera,
                        width: *width,
                        height: *height,
                        fps: *fps,
                        frames: *frames,
                        dump: dump.clone(),
                        dump_all: dump_all.clone(),
                        dump_closure_threshold: *dump_closure_threshold,
                        score_threshold: *score_threshold,
                        nms_iou: *nms_iou,
                        eye_debug: *eye_debug,
                    };
                    run_camera_check(&paths, &opts)
                }
                #[cfg(not(feature = "live"))]
                {
                    let _ = (
                        camera,
                        frames,
                        width,
                        height,
                        fps,
                        dump,
                        dump_all,
                        dump_closure_threshold,
                        score_threshold,
                        nms_iou,
                        eye_debug,
                    );
                    bail!("camera diagnostics require the `live` feature")
                }
            }
        },
        Command::Status => {
            let config = Config::load_resolving(cli.config.as_deref(), &paths);
            println!("data dir:   {}", paths.root().display());
            match config {
                Ok(config) => {
                    println!("config:     valid");
                    println!("chord:      {}", config.effective_chord());
                    println!("mode:       {:?}", config.hotkey.mode);
                    println!("dwell:      {} ms", config.intent.dwell_ms);
                }
                Err(err) => println!("config:     invalid ({err})"),
            }
            let store = ProfileStore::new(paths.clone());
            match store.load_calibration() {
                Ok(Some(profile)) => println!(
                    "calibration: present ({:?}, fingerprint {})",
                    profile.status, profile.layout_fingerprint
                ),
                Ok(None) => println!("calibration: none"),
                Err(err) => println!("calibration: unreadable ({err})"),
            }
            match store.load_intent() {
                Ok(Some(profile)) => println!(
                    "blink profile: present (min {} ms, wink_passed={})",
                    profile.thresholds.intent_blink_min_ms, profile.wink_passed
                ),
                Ok(None) => println!("blink profile: none"),
                Err(err) => println!("blink profile: unreadable ({err})"),
            }
            Ok(())
        }
    }
}
