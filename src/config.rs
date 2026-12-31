use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

/// Which events trigger a data-mosh smear.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EffectMode {
    /// Mosh on detected scene cuts and on codec keyframes.
    CutsAndKeyframes,
    /// Mosh only on detected scene cuts.
    CutsOnly,
    /// Mosh only on codec keyframes reported by ffprobe.
    KeyframesOnly,
    /// Continuously mosh every frame (a rolling bloom/melt).
    EveryFrame,
}

impl EffectMode {
    pub const ALL: [EffectMode; 4] = [
        EffectMode::CutsAndKeyframes,
        EffectMode::CutsOnly,
        EffectMode::KeyframesOnly,
        EffectMode::EveryFrame,
    ];

    pub fn label(self) -> &'static str {
        match self {
            EffectMode::CutsAndKeyframes => "Cuts + keyframes",
            EffectMode::CutsOnly => "Scene cuts only",
            EffectMode::KeyframesOnly => "Keyframes only",
            EffectMode::EveryFrame => "Every frame (continuous)",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            EffectMode::CutsAndKeyframes => {
                "Detect hard scene changes and I-frames, then smear across them."
            }
            EffectMode::CutsOnly => "Only react to sudden scene changes detected in the pixels.",
            EffectMode::KeyframesOnly => "Only react to keyframes reported by the video codec.",
            EffectMode::EveryFrame => "Keep the image constantly melting and trailing.",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            EffectMode::CutsAndKeyframes => "cuts-and-keyframes",
            EffectMode::CutsOnly => "cuts-only",
            EffectMode::KeyframesOnly => "keyframes-only",
            EffectMode::EveryFrame => "every-frame",
        }
    }
}

impl fmt::Display for EffectMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for EffectMode {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().replace('_', "-").as_str() {
            "cuts-and-keyframes" | "cuts+keyframes" | "all" | "default" => {
                Ok(EffectMode::CutsAndKeyframes)
            }
            "cuts-only" | "cuts" | "cut" => Ok(EffectMode::CutsOnly),
            "keyframes-only" | "keyframes" | "keyframe" => Ok(EffectMode::KeyframesOnly),
            "every-frame" | "continuous" | "all-frames" | "bloom" => Ok(EffectMode::EveryFrame),
            other => Err(format!(
                "unknown mode '{other}' (expected cuts-and-keyframes, cuts-only, keyframes-only or every-frame)"
            )),
        }
    }
}

/// User-tunable parameters for the data mosh engine.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MoshConfig {
    pub mode: EffectMode,
    /// Scene-cut threshold: mean luma difference in 0..=1. Lower = more sensitive.
    pub cut_sensitivity: f32,
    /// Frame-to-frame ghost trail blend, 0..=0.95. Applied even without a cut.
    pub smear: f32,
    /// How many frames a cut/keyframe smear lasts (including the trigger frame).
    pub mosh_frames: u32,
    /// Fraction of blocks refreshed from the incoming frame during a mosh, 0..=1.
    pub block_update: f32,
    /// Block size in pixels used for refresh/mosh compositing (8, 16 or 32).
    pub block_size: u32,
    /// Multiplier for the estimated motion vectors used to drag the ghost frame.
    pub motion_strength: f32,
    /// Optional RGB glitch/channel split inside unrefreshed blocks, 0..=1.
    pub glitch: f32,
    /// Keep the source audio track when remuxing the output.
    pub keep_audio: bool,
}

impl Default for MoshConfig {
    fn default() -> Self {
        Self {
            mode: EffectMode::CutsAndKeyframes,
            cut_sensitivity: 0.12,
            smear: 0.35,
            mosh_frames: 10,
            block_update: 0.30,
            block_size: 16,
            motion_strength: 1.2,
            glitch: 0.0,
            keep_audio: true,
        }
    }
}

impl MoshConfig {
    pub fn preset(name: &str) -> Option<Self> {
        let base = Self::default();
        match name.trim().to_ascii_lowercase().as_str() {
            "subtle" => Some(Self {
                cut_sensitivity: 0.20,
                smear: 0.20,
                mosh_frames: 4,
                block_update: 0.65,
                motion_strength: 1.0,
                ..base
            }),
            "classic" => Some(base),
            "freeze" | "deep-freeze" => Some(Self {
                smear: 0.25,
                mosh_frames: 24,
                block_update: 0.12,
                motion_strength: 1.0,
                ..base
            }),
            "chaos" => Some(Self {
                cut_sensitivity: 0.08,
                smear: 0.55,
                mosh_frames: 18,
                block_update: 0.18,
                block_size: 8,
                motion_strength: 1.8,
                glitch: 0.5,
                ..base
            }),
            _ => None,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if !self.cut_sensitivity.is_finite() || !(0.0..=1.0).contains(&self.cut_sensitivity) {
            return Err("cut sensitivity must be between 0.0 and 1.0".into());
        }
        if !self.smear.is_finite() || !(0.0..=0.95).contains(&self.smear) {
            return Err("smear must be between 0.0 and 0.95".into());
        }
        if !(1..=240).contains(&self.mosh_frames) {
            return Err("mosh frames must be between 1 and 240".into());
        }
        if !self.block_update.is_finite() || !(0.0..=1.0).contains(&self.block_update) {
            return Err("block update must be between 0.0 and 1.0".into());
        }
        if !matches!(self.block_size, 8 | 16 | 32) {
            return Err("block size must be 8, 16 or 32".into());
        }
        if !self.motion_strength.is_finite() || !(0.0..=3.0).contains(&self.motion_strength) {
            return Err("motion strength must be between 0.0 and 3.0".into());
        }
        if !self.glitch.is_finite() || !(0.0..=1.0).contains(&self.glitch) {
            return Err("glitch must be between 0.0 and 1.0".into());
        }
        Ok(())
    }

    /// Clamp values into their supported ranges (used by the GUI).
    pub fn clamp(&mut self) {
        self.cut_sensitivity = self.cut_sensitivity.clamp(0.0, 1.0);
        self.smear = self.smear.clamp(0.0, 0.95);
        self.mosh_frames = self.mosh_frames.clamp(1, 240);
        self.block_update = self.block_update.clamp(0.0, 1.0);
        if !matches!(self.block_size, 8 | 16 | 32) {
            self.block_size = 16;
        }
        self.motion_strength = self.motion_strength.clamp(0.0, 3.0);
        self.glitch = self.glitch.clamp(0.0, 1.0);
    }
}

/// Derive a default output path next to the input file.
pub fn default_output_path(input: &Path) -> PathBuf {
    let stem = input
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "video".to_string());
    let mut name = format!("{stem}_moshed.mp4");
    let parent = input.parent().unwrap_or_else(|| Path::new(""));
    let mut candidate = parent.join(&name);
    let mut counter = 2;
    while candidate == input || candidate.exists() {
        name = format!("{stem}_moshed_{counter}.mp4");
        candidate = parent.join(&name);
        counter += 1;
    }
    candidate
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_valid() {
        MoshConfig::default().validate().unwrap();
    }

    #[test]
    fn validation_rejects_bad_values() {
        let mut cfg = MoshConfig::default();
        cfg.block_size = 12;
        assert!(cfg.validate().is_err());
        cfg = MoshConfig::default();
        cfg.smear = 0.99;
        assert!(cfg.validate().is_err());
        cfg = MoshConfig::default();
        cfg.mosh_frames = 0;
        assert!(cfg.validate().is_err());
        cfg = MoshConfig::default();
        cfg.cut_sensitivity = -0.1;
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn mode_parsing_round_trips() {
        for mode in EffectMode::ALL {
            assert_eq!(mode.as_str().parse::<EffectMode>().unwrap(), mode);
        }
        assert!("cuts".parse::<EffectMode>().unwrap() == EffectMode::CutsOnly);
        assert!("nonsense".parse::<EffectMode>().is_err());
    }

    #[test]
    fn presets_are_valid() {
        for name in ["subtle", "classic", "freeze", "chaos"] {
            let mut cfg = MoshConfig::preset(name).unwrap();
            cfg.validate().unwrap();
        }
    }

    #[test]
    fn default_output_avoids_collisions() {
        let out = default_output_path(Path::new("/tmp/clip.mov"));
        assert_eq!(out, PathBuf::from("/tmp/clip_moshed.mp4"));
    }
}
