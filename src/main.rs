#![cfg_attr(
    all(windows, not(debug_assertions), feature = "gui"),
    windows_subsystem = "windows"
)]

#[cfg(feature = "gui")]
mod gui;

#[cfg(not(feature = "gui"))]
use clap::CommandFactory;
use clap::{Parser, ValueEnum};
use datamosh::{
    default_output_path, process_video, resolve_ffmpeg, resolve_ffprobe, EffectMode, MoshConfig,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, ValueEnum)]
enum ModeArg {
    CutsAndKeyframes,
    CutsOnly,
    KeyframesOnly,
    EveryFrame,
}

impl From<ModeArg> for EffectMode {
    fn from(value: ModeArg) -> Self {
        match value {
            ModeArg::CutsAndKeyframes => EffectMode::CutsAndKeyframes,
            ModeArg::CutsOnly => EffectMode::CutsOnly,
            ModeArg::KeyframesOnly => EffectMode::KeyframesOnly,
            ModeArg::EveryFrame => EffectMode::EveryFrame,
        }
    }
}

#[derive(Parser, Debug)]
#[command(
    name = "datamosh",
    version,
    about = "Data Mosh Studio — smear cuts and keyframes in a video",
    long_about = "Data Mosh Studio applies a motion-dragged ghost smear at scene cuts, codec keyframes \
                  or continuously. Run without arguments to open the desktop app, or pass an input \
                  video to process it from the command line."
)]
struct Cli {
    /// Input video. Omit to open the desktop app.
    input: Option<PathBuf>,
    /// Output video (default: <input>_moshed.mp4 next to the input).
    output: Option<PathBuf>,

    /// Preset: subtle, classic, freeze or chaos.
    #[arg(long)]
    preset: Option<String>,

    /// What triggers a mosh.
    #[arg(long, value_enum)]
    mode: Option<ModeArg>,

    /// Scene-cut threshold (0.0 - 1.0, lower is more sensitive).
    #[arg(long)]
    sensitivity: Option<f32>,

    /// Constant ghost trail blend (0.0 - 0.95).
    #[arg(long)]
    smear: Option<f32>,

    /// Number of frames each cut/keyframe smear lasts.
    #[arg(long = "mosh-frames")]
    mosh_frames: Option<u32>,

    /// Fraction of blocks refreshed from the new frame during a mosh (0.0 - 1.0).
    #[arg(long = "block-update")]
    block_update: Option<f32>,

    /// Mosh block size in pixels (8, 16 or 32).
    #[arg(long = "block-size")]
    block_size: Option<u32>,

    /// Motion vector strength multiplier (0.0 - 3.0).
    #[arg(long = "motion")]
    motion: Option<f32>,

    /// RGB channel glitch inside held blocks (0.0 - 1.0).
    #[arg(long)]
    glitch: Option<f32>,

    /// Do not carry the source audio track into the output.
    #[arg(long = "no-audio")]
    no_audio: bool,

    /// Suppress progress output on stderr.
    #[arg(long, short)]
    quiet: bool,

    /// Force opening the desktop app even when an input path is given.
    #[arg(long)]
    gui: bool,
}

fn main() {
    let cli = Cli::parse();

    let wants_gui = cli.gui || (cli.input.is_none() && cli.output.is_none());
    if wants_gui {
        #[cfg(feature = "gui")]
        {
            if let Err(err) = gui::run_gui(cli.input) {
                eprintln!("failed to start GUI: {err}");
                std::process::exit(1);
            }
            return;
        }
        #[cfg(not(feature = "gui"))]
        {
            eprintln!(
                "this build has no GUI support; pass an input video to use the command line\n\n{}",
                Cli::command().render_help()
            );
            std::process::exit(2);
        }
    }

    let Some(input) = cli.input.clone() else {
        eprintln!("no input video given");
        std::process::exit(2);
    };
    if let Err(err) = run_cli(&cli, &input) {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

fn run_cli(cli: &Cli, input: &std::path::Path) -> Result<(), String> {
    let mut config = if let Some(name) = &cli.preset {
        MoshConfig::preset(name).ok_or_else(|| {
            format!("unknown preset '{name}' (use subtle, classic, freeze or chaos)")
        })?
    } else {
        MoshConfig::default()
    };
    if let Some(mode) = cli.mode {
        config.mode = mode.into();
    }
    if let Some(v) = cli.sensitivity {
        config.cut_sensitivity = v;
    }
    if let Some(v) = cli.smear {
        config.smear = v;
    }
    if let Some(v) = cli.mosh_frames {
        config.mosh_frames = v;
    }
    if let Some(v) = cli.block_update {
        config.block_update = v;
    }
    if let Some(v) = cli.block_size {
        config.block_size = v;
    }
    if let Some(v) = cli.motion {
        config.motion_strength = v;
    }
    if let Some(v) = cli.glitch {
        config.glitch = v;
    }
    if cli.no_audio {
        config.keep_audio = false;
    }
    config.validate()?;

    // Fail early with a clear message when the tools are missing.
    resolve_ffmpeg().map_err(|e| e.to_string())?;
    resolve_ffprobe().map_err(|e| e.to_string())?;

    let output = cli
        .output
        .clone()
        .unwrap_or_else(|| default_output_path(input));

    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_flag = cancel.clone();
    // Ctrl+C cancels the pipeline and cleans up the temporary encoder output.
    if let Err(err) = ctrlc::set_handler(move || {
        cancel_flag.store(true, Ordering::Relaxed);
    }) {
        if !cli.quiet {
            eprintln!("warning: could not install Ctrl+C handler: {err}");
        }
    }

    let mut last_print = Instant::now() - Duration::from_secs(1);
    let mut last_frames = 0u64;
    let mut last_time = Instant::now();
    let summary = process_video(input, &output, &config, Some(cancel.as_ref()), |p| {
        if cli.quiet {
            return;
        }
        let now = Instant::now();
        if now.duration_since(last_print) < Duration::from_millis(120) {
            return;
        }
        last_print = now;
        let elapsed = now.duration_since(last_time).as_secs_f64().max(0.001);
        let speed = (p.frames_done.saturating_sub(last_frames)) as f64 / elapsed;
        last_frames = p.frames_done;
        last_time = now;
        let percent = p
            .fraction()
            .map(|f| format!("{:>5.1}%", f * 100.0))
            .unwrap_or_else(|| "  ?  ".to_string());
        eprint!(
            "\r  {percent}  frame {:>6}  cuts: {}  moshed: {}  ({:.1} fps enc)",
            p.frames_done, p.cuts_detected, p.moshed_frames, speed
        );
        use std::io::Write;
        let _ = std::io::stderr().flush();
    })
    .map_err(|e| e.to_string())?;
    if !cli.quiet {
        eprintln!();
    }

    println!("Saved {}", summary.output.display());
    println!(
        "  {} frames ({}x{} @ {:.3} fps) in {:.1}s{}",
        summary.frames,
        summary.width,
        summary.height,
        summary.fps,
        summary.elapsed.as_secs_f32(),
        if summary.mosh_events > 0 {
            format!(
                " — {} mosh events across {} frames ({} cuts, {} keyframes seen)",
                summary.mosh_events,
                summary.moshed_frames,
                summary.cuts_detected,
                summary.keyframes_seen
            )
        } else {
            String::new()
        }
    );
    Ok(())
}
