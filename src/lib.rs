//! Core library for the Data Mosh Studio desktop app.
//!
//! The crate is split into a UI-independent core so the mosh engine and the
//! ffmpeg pipeline can be built and tested without any GUI dependencies:
//!
//! * [`config`] – user-facing settings, presets and effect modes.
//! * [`mosh`] – pure-Rust RGB frame engine (cut detection, motion estimation,
//!   ghost warping and P-frame style block refresh).
//! * [`ffmpeg`] – ffmpeg/ffprobe discovery, probing and the streaming pipeline.

pub mod config;
pub mod ffmpeg;
pub mod mosh;

pub use config::{default_output_path, EffectMode, MoshConfig};
pub use ffmpeg::{
    extract_thumbnail, ffmpeg_version, probe_keyframes, probe_video, process_video, resolve_ffmpeg,
    resolve_ffprobe, ProcessSummary, Progress, VideoInfo,
};
pub use mosh::{FrameStats, MoshEngine};

/// Errors returned by the pipeline.
#[derive(Debug, thiserror::Error)]
pub enum MoshError {
    #[error("invalid settings: {0}")]
    Config(String),
    #[error("invalid video: {0}")]
    Video(String),
    #[error("required tool not found: {0}")]
    ToolNotFound(String),
    #[error("ffmpeg error: {0}")]
    Ffmpeg(String),
    #[error("processing cancelled")]
    Cancelled,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
