//! `heimdall` CLI: simulated end-to-end session, profile management, and
//! configuration helpers. The live desktop runtime is wired in later phases.

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use heimdall_app::profile_store::ProfileStore;
use heimdall_app::sim::{run_simulation, SimOptions};
use heimdall_config::{Config, Paths};
use std::path::PathBuf;
use std::process::ExitCode;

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
    /// Start the live desktop runtime (requires camera capture from Phase 4)
    Run,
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
        Command::Run => {
            eprintln!(
                "Live camera capture and OS hooks are not wired into the desktop runtime in this build."
            );
            eprintln!("This phase delivers the headless simulation; try `heimdall sim`.");
            bail!("live runtime unavailable in this build");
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
