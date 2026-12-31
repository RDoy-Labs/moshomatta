use crate::config::{EffectMode, MoshConfig};
use crate::MoshError;

/// Frames are downscaled by this factor for scene detection and motion estimation.
const DOWNSCALE: usize = 4;
/// Motion block edge length in downscaled (luma) pixels.
const MOTION_BLOCK_GRAY: usize = 4;
/// Search radius for block matching in downscaled pixels.
const SEARCH_RADIUS: i16 = 4;

#[derive(Clone, Debug)]
struct Gray {
    w: usize,
    h: usize,
    data: Vec<u8>,
}

#[derive(Clone, Debug)]
struct MotionField {
    gw: usize,
    gh: usize,
    vecs: Vec<(i16, i16)>,
}

impl MotionField {
    fn zero(gw: usize, gh: usize) -> Self {
        Self {
            gw,
            gh,
            vecs: vec![(0, 0); gw * gh],
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FrameStats {
    pub frame: u64,
    pub cut: bool,
    pub keyframe: bool,
    /// A cut/keyframe event started a new mosh on this frame.
    pub triggered: bool,
    /// This frame was rendered through the mosh compositor.
    pub moshed: bool,
    pub scene_diff: f32,
}

/// Per-frame data mosh engine. It works in RGB24 and keeps only the previous
/// output frame, so processing stays fast and memory use is bounded.
pub struct MoshEngine {
    width: usize,
    height: usize,
    config: MoshConfig,
    keyframes: Vec<bool>,
    frame_index: u64,
    prev_gray: Option<Gray>,
    prev_output: Vec<u8>,
    work: Vec<u8>,
    ghost: Vec<u8>,
    last_motion: Option<MotionField>,
    zero_motion: MotionField,
    mosh_remaining: u32,
    mosh_total: u32,
    mosh_elapsed: u32,
    cuts_detected: u64,
    keyframes_seen: u64,
    mosh_events: u64,
    moshed_frames: u64,
}

impl MoshEngine {
    pub fn new(
        width: usize,
        height: usize,
        config: MoshConfig,
        keyframes: Vec<bool>,
    ) -> Result<Self, MoshError> {
        if width == 0 || height == 0 {
            return Err(MoshError::Video("video has zero dimensions".into()));
        }
        config.validate().map_err(MoshError::Config)?;
        let expected = width
            .checked_mul(height)
            .and_then(|n| n.checked_mul(3))
            .ok_or_else(|| MoshError::Video("video dimensions are too large".into()))?;
        let gw = width.div_ceil(DOWNSCALE).div_ceil(MOTION_BLOCK_GRAY);
        let gh = height.div_ceil(DOWNSCALE).div_ceil(MOTION_BLOCK_GRAY);
        Ok(Self {
            width,
            height,
            config,
            keyframes,
            frame_index: 0,
            prev_gray: None,
            prev_output: vec![0; expected],
            work: vec![0; expected],
            ghost: vec![0; expected],
            last_motion: None,
            zero_motion: MotionField::zero(gw, gh),
            mosh_remaining: 0,
            mosh_total: 0,
            mosh_elapsed: 0,
            cuts_detected: 0,
            keyframes_seen: 0,
            mosh_events: 0,
            moshed_frames: 0,
        })
    }

    pub fn config(&self) -> &MoshConfig {
        &self.config
    }

    pub fn frame_count(&self) -> u64 {
        self.frame_index
    }

    pub fn cuts_detected(&self) -> u64 {
        self.cuts_detected
    }

    pub fn keyframes_seen(&self) -> u64 {
        self.keyframes_seen
    }

    pub fn mosh_events(&self) -> u64 {
        self.mosh_events
    }

    pub fn moshed_frames(&self) -> u64 {
        self.moshed_frames
    }

    /// Process one RGB24 frame. The rendered frame is available from
    /// [`MoshEngine::last_output`] until the next call.
    pub fn process_frame(&mut self, frame: &[u8]) -> Result<FrameStats, MoshError> {
        let expected = self.width * self.height * 3;
        if frame.len() != expected {
            return Err(MoshError::Video(format!(
                "frame has {} bytes, expected {expected}",
                frame.len()
            )));
        }

        let idx = self.frame_index;
        let gray = downsample_luma(frame, self.width, self.height);

        // The first frame always passes through untouched.
        if self.prev_gray.is_none() {
            self.work.copy_from_slice(frame);
            std::mem::swap(&mut self.prev_output, &mut self.work);
            self.prev_gray = Some(gray);
            self.frame_index = 1;
            return Ok(FrameStats {
                frame: idx,
                ..Default::default()
            });
        }

        let prev_gray = self.prev_gray.as_ref().expect("checked above");
        let diff = scene_diff(prev_gray, &gray);
        let cut = diff > self.config.cut_sensitivity;
        let keyframe = self.keyframes.get(idx as usize).copied().unwrap_or(false);
        let continuous = matches!(self.config.mode, EffectMode::EveryFrame);
        let hard_trigger = match self.config.mode {
            EffectMode::CutsAndKeyframes => cut || keyframe,
            EffectMode::CutsOnly => cut,
            EffectMode::KeyframesOnly => keyframe,
            EffectMode::EveryFrame => false,
        };

        // Motion of the incoming video, estimated from the previous input frame.
        // On a hard cut the transition itself is meaningless, so reuse the last
        // good pre-cut motion field instead and leave it untouched for the next cut.
        let cur_motion = if hard_trigger {
            None
        } else {
            Some(estimate_motion(prev_gray, &gray))
        };

        if cut {
            self.cuts_detected += 1;
        }
        if keyframe {
            self.keyframes_seen += 1;
        }
        if hard_trigger {
            self.mosh_remaining = self.config.mosh_frames.max(1);
            self.mosh_total = self.mosh_remaining;
            self.mosh_elapsed = 0;
            self.mosh_events += 1;
        }

        let mosh_active = continuous || hard_trigger || self.mosh_remaining > 0;
        let warp_field: &MotionField = if hard_trigger {
            self.last_motion.as_ref().unwrap_or(&self.zero_motion)
        } else {
            cur_motion
                .as_ref()
                .expect("motion computed for non-trigger")
        };

        if mosh_active {
            warp_into(
                &self.prev_output,
                self.width,
                self.height,
                warp_field,
                self.config.motion_strength,
                &mut self.ghost,
            );
            let progress = if hard_trigger {
                0.0
            } else if continuous {
                0.0
            } else {
                (self.mosh_elapsed as f32 / self.mosh_total.max(1) as f32).clamp(0.0, 1.0)
            };
            let refresh_prob = if continuous {
                self.config.block_update
            } else {
                let ramp = progress.powf(1.3) * 0.9;
                self.config.block_update + (1.0 - self.config.block_update) * ramp
            };
            let residual = 0.035 * (1.0 - self.config.block_update);
            composite_mosh(
                frame,
                &self.ghost,
                &mut self.work,
                self.width,
                self.height,
                self.config.block_size as usize,
                refresh_prob,
                residual,
                self.config.glitch,
                idx,
            );
        } else if self.config.smear > 0.0 {
            warp_into(
                &self.prev_output,
                self.width,
                self.height,
                warp_field,
                self.config.motion_strength,
                &mut self.ghost,
            );
            blend_into(frame, &self.ghost, &mut self.work, self.config.smear);
        } else {
            self.work.copy_from_slice(frame);
        }

        std::mem::swap(&mut self.prev_output, &mut self.work);
        self.prev_gray = Some(gray);
        if let Some(motion) = cur_motion {
            self.last_motion = Some(motion);
        }
        if mosh_active && !continuous {
            self.mosh_remaining = self.mosh_remaining.saturating_sub(1);
            self.mosh_elapsed = self.mosh_elapsed.saturating_add(1);
        }
        if mosh_active {
            self.moshed_frames += 1;
        }
        self.frame_index += 1;

        Ok(FrameStats {
            frame: idx,
            cut,
            keyframe,
            triggered: hard_trigger,
            moshed: mosh_active,
            scene_diff: diff,
        })
    }

    pub fn last_output(&self) -> &[u8] {
        &self.prev_output
    }
}

fn downsample_luma(frame: &[u8], width: usize, height: usize) -> Gray {
    let w = width.div_ceil(DOWNSCALE);
    let h = height.div_ceil(DOWNSCALE);
    let mut data = vec![0u8; w * h];
    for gy in 0..h {
        let y0 = gy * DOWNSCALE;
        let y1 = (y0 + DOWNSCALE).min(height);
        for gx in 0..w {
            let x0 = gx * DOWNSCALE;
            let x1 = (x0 + DOWNSCALE).min(width);
            let mut sum = 0u32;
            let mut count = 0u32;
            for y in y0..y1 {
                let row = y * width * 3;
                for x in x0..x1 {
                    let i = row + x * 3;
                    let luma =
                        77 * frame[i] as u32 + 150 * frame[i + 1] as u32 + 29 * frame[i + 2] as u32;
                    sum += luma >> 8;
                    count += 1;
                }
            }
            data[gy * w + gx] = (sum / count.max(1)) as u8;
        }
    }
    Gray { w, h, data }
}

fn scene_diff(a: &Gray, b: &Gray) -> f32 {
    if a.w != b.w || a.h != b.h || a.data.is_empty() {
        return 1.0;
    }
    let mut sum = 0u64;
    for (x, y) in a.data.iter().zip(b.data.iter()) {
        sum += x.abs_diff(*y) as u64;
    }
    (sum as f32 / a.data.len() as f32) / 255.0
}

fn estimate_motion(prev: &Gray, cur: &Gray) -> MotionField {
    let bw = MOTION_BLOCK_GRAY;
    let gw = prev.w.div_ceil(bw);
    let gh = prev.h.div_ceil(bw);
    let mut vecs = Vec::with_capacity(gw * gh);
    if prev.w != cur.w || prev.h != cur.h {
        return MotionField::zero(gw, gh);
    }
    let max_x = cur.w as isize - 1;
    let max_y = cur.h as isize - 1;
    let radius = SEARCH_RADIUS;
    for by in 0..gh {
        let y0 = by * bw;
        let y1 = (y0 + bw).min(prev.h);
        for bx in 0..gw {
            let x0 = bx * bw;
            let x1 = (x0 + bw).min(prev.w);
            let area = ((x1 - x0) * (y1 - y0)).max(1) as u32;
            let mut best_cost = u32::MAX;
            let mut best = (0i16, 0i16);
            for dy in -radius..=radius {
                for dx in -radius..=radius {
                    let mut sad = 0u32;
                    for y in y0..y1 {
                        let cy = (y as isize + dy as isize).clamp(0, max_y) as usize;
                        let prev_row = y * prev.w;
                        let cur_row = cy * cur.w;
                        for x in x0..x1 {
                            let cx = (x as isize + dx as isize).clamp(0, max_x) as usize;
                            sad += prev.data[prev_row + x].abs_diff(cur.data[cur_row + cx]) as u32;
                        }
                    }
                    // Mild preference for small vectors keeps flat regions stable.
                    let cost = sad + (dx.abs() + dy.abs()) as u32 * area / 8 + 1;
                    if cost < best_cost {
                        best_cost = cost;
                        best = (dx, dy);
                    }
                }
            }
            vecs.push(best);
        }
    }
    MotionField { gw, gh, vecs }
}

/// Copy `prev_output` into `dst`, shifting each motion block forward along the
/// estimated motion vectors. Moves are block based, which gives the chunky
/// macroblock drag typical of a datamosh.
fn warp_into(
    src: &[u8],
    width: usize,
    height: usize,
    motion: &MotionField,
    strength: f32,
    dst: &mut [u8],
) {
    let block = MOTION_BLOCK_GRAY * DOWNSCALE;
    let max_x = width as isize - 1;
    let max_y = height as isize - 1;
    for my in 0..motion.gh {
        let y0 = my * block;
        if y0 >= height {
            break;
        }
        let y1 = (y0 + block).min(height);
        for mx in 0..motion.gw {
            let x0 = mx * block;
            if x0 >= width {
                break;
            }
            let x1 = (x0 + block).min(width);
            let (vx, vy) = motion.vecs[my * motion.gw + mx];
            let shift_x = (vx as f32 * DOWNSCALE as f32 * strength).round() as isize;
            let shift_y = (vy as f32 * DOWNSCALE as f32 * strength).round() as isize;
            for y in y0..y1 {
                let sy = (y as isize - shift_y).clamp(0, max_y) as usize;
                let src_row = sy * width;
                let dst_row = y * width;
                for x in x0..x1 {
                    let sx = (x as isize - shift_x).clamp(0, max_x) as usize;
                    let si = (src_row + sx) * 3;
                    let di = (dst_row + x) * 3;
                    dst[di] = src[si];
                    dst[di + 1] = src[si + 1];
                    dst[di + 2] = src[si + 2];
                }
            }
        }
    }
}

fn blend_into(cur: &[u8], ghost: &[u8], out: &mut [u8], smear: f32) {
    let s = smear.clamp(0.0, 1.0);
    let inv = 1.0 - s;
    for i in 0..out.len() {
        out[i] = (cur[i] as f32 * inv + ghost[i] as f32 * s).round() as u8;
    }
}

#[allow(clippy::too_many_arguments)]
fn composite_mosh(
    cur: &[u8],
    ghost: &[u8],
    out: &mut [u8],
    width: usize,
    height: usize,
    block_size: usize,
    refresh_prob: f32,
    residual: f32,
    glitch: f32,
    frame_index: u64,
) {
    let block_size = match block_size {
        8 | 16 | 32 => block_size,
        _ => 16,
    };
    let blocks_x = width.div_ceil(block_size);
    let blocks_y = height.div_ceil(block_size);
    let refresh = refresh_prob.clamp(0.0, 1.0);
    let glitch = glitch.clamp(0.0, 1.0);
    let residual = residual.clamp(0.0, 1.0);
    let inv_res = 1.0 - residual;

    for by in 0..blocks_y {
        let y0 = by * block_size;
        let y1 = (y0 + block_size).min(height);
        for bx in 0..blocks_x {
            let x0 = bx * block_size;
            let x1 = (x0 + block_size).min(width);
            let id = ((by as u64) << 32) | bx as u64;
            if hash01(frame_index, id, 0x1111) < refresh {
                // P-frame style block refresh: take the new picture verbatim.
                for y in y0..y1 {
                    let row = y * width * 3;
                    let a = row + x0 * 3;
                    let b = row + x1 * 3;
                    out[a..b].copy_from_slice(&cur[a..b]);
                }
                continue;
            }

            let glitch_here = glitch > 0.0 && hash01(frame_index, id, 0x2222) < glitch * 0.35;
            if glitch_here {
                let random = hash01(frame_index, id, 0x3333) * 2.0 - 1.0;
                let shift = (random * block_size as f32 * 0.35 * glitch).round() as isize;
                let max_x = width as isize - 1;
                for y in y0..y1 {
                    let row = y * width * 3;
                    for x in x0..x1 {
                        let xr = (x as isize + shift).clamp(0, max_x) as usize;
                        let xb = (x as isize - shift).clamp(0, max_x) as usize;
                        let di = row + x * 3;
                        let ir = row + xr * 3;
                        let ib = row + xb * 3;
                        out[di] = blend_channel(ghost[ir], cur[ir], residual, inv_res);
                        out[di + 1] = blend_channel(ghost[di + 1], cur[di + 1], residual, inv_res);
                        out[di + 2] = blend_channel(ghost[ib + 2], cur[ib + 2], residual, inv_res);
                    }
                }
            } else {
                for y in y0..y1 {
                    let row = y * width * 3;
                    let a = row + x0 * 3;
                    let b = row + x1 * 3;
                    for i in a..b {
                        out[i] = blend_channel(ghost[i], cur[i], residual, inv_res);
                    }
                }
            }
        }
    }
}

#[inline]
fn blend_channel(ghost: u8, cur: u8, residual: f32, inv_res: f32) -> u8 {
    (ghost as f32 * inv_res + cur as f32 * residual).round() as u8
}

#[inline]
fn hash01(a: u64, b: u64, c: u64) -> f32 {
    let mut x = a.wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ b.wrapping_mul(0xBF58_476D_1CE4_E5B9)
        ^ c.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    ((x >> 40) as f32) / 16_777_216.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: usize, h: usize, rgb: [u8; 3]) -> Vec<u8> {
        let mut frame = Vec::with_capacity(w * h * 3);
        for _ in 0..w * h {
            frame.extend_from_slice(&rgb);
        }
        frame
    }

    fn config(mode: EffectMode) -> MoshConfig {
        MoshConfig {
            mode,
            smear: 0.0,
            ..MoshConfig::default()
        }
    }

    #[test]
    fn first_frame_is_untouched() {
        let w = 32;
        let h = 24;
        let frame = solid(w, h, [12, 34, 56]);
        let mut engine = MoshEngine::new(w, h, config(EffectMode::EveryFrame), vec![]).unwrap();
        let stats = engine.process_frame(&frame).unwrap();
        assert!(!stats.moshed);
        assert_eq!(engine.last_output(), frame.as_slice());
    }

    #[test]
    fn rejects_wrong_frame_size() {
        let mut engine =
            MoshEngine::new(16, 16, config(EffectMode::CutsAndKeyframes), vec![]).unwrap();
        assert!(engine.process_frame(&[0; 10]).is_err());
    }

    #[test]
    fn static_video_with_no_effect_passes_through() {
        let w = 32;
        let h = 24;
        let frame = solid(w, h, [100, 120, 140]);
        let mut engine =
            MoshEngine::new(w, h, config(EffectMode::CutsOnly), vec![false; 5]).unwrap();
        for _ in 0..5 {
            let stats = engine.process_frame(&frame).unwrap();
            assert!(!stats.cut);
            assert!(!stats.moshed);
            assert_eq!(engine.last_output(), frame.as_slice());
        }
        assert_eq!(engine.cuts_detected(), 0);
    }

    #[test]
    fn cut_triggers_mosh_and_holds_old_frame() {
        let w = 32;
        let h = 32;
        let black = solid(w, h, [0, 0, 0]);
        let white = solid(w, h, [255, 255, 255]);
        let mut cfg = config(EffectMode::CutsOnly);
        cfg.mosh_frames = 4;
        cfg.block_update = 0.0;
        cfg.motion_strength = 0.0;
        let mut engine = MoshEngine::new(w, h, cfg, vec![]).unwrap();
        engine.process_frame(&black).unwrap();
        let stats = engine.process_frame(&white).unwrap();
        assert!(stats.cut);
        assert!(stats.triggered);
        assert!(stats.moshed);
        // With no block refresh, the cut frame is still almost entirely old content.
        let out = engine.last_output();
        let avg: u32 = out.iter().map(|&v| v as u32).sum::<u32>() / out.len() as u32;
        assert!(avg < 20, "expected dark pre-cut ghost, got avg {avg}");
        assert_eq!(engine.cuts_detected(), 1);
        assert_eq!(engine.mosh_events(), 1);
    }

    #[test]
    fn mosh_ends_after_configured_frames() {
        let w = 16;
        let h = 16;
        let black = solid(w, h, [0, 0, 0]);
        let white = solid(w, h, [255, 255, 255]);
        let mut cfg = config(EffectMode::CutsOnly);
        cfg.mosh_frames = 3;
        cfg.block_update = 0.0;
        cfg.motion_strength = 0.0;
        let mut engine = MoshEngine::new(w, h, cfg, vec![]).unwrap();
        engine.process_frame(&black).unwrap();
        let s1 = engine.process_frame(&white).unwrap();
        assert!(s1.moshed);
        let s2 = engine.process_frame(&white).unwrap();
        assert!(s2.moshed);
        let s3 = engine.process_frame(&white).unwrap();
        assert!(s3.moshed);
        let s4 = engine.process_frame(&white).unwrap();
        assert!(!s4.moshed);
        assert_eq!(engine.last_output(), white.as_slice());
    }

    #[test]
    fn full_block_refresh_matches_current_frame() {
        let w = 16;
        let h = 16;
        let red = solid(w, h, [255, 0, 0]);
        let blue = solid(w, h, [0, 0, 255]);
        let mut cfg = config(EffectMode::CutsOnly);
        cfg.block_update = 1.0;
        cfg.motion_strength = 0.0;
        let mut engine = MoshEngine::new(w, h, cfg, vec![]).unwrap();
        engine.process_frame(&red).unwrap();
        let stats = engine.process_frame(&blue).unwrap();
        assert!(stats.triggered);
        assert_eq!(engine.last_output(), blue.as_slice());
    }

    #[test]
    fn keyframes_only_uses_keyframe_flags() {
        let w = 16;
        let h = 16;
        let red = solid(w, h, [255, 0, 0]);
        let green = solid(w, h, [0, 255, 0]);
        let mut cfg = config(EffectMode::KeyframesOnly);
        cfg.cut_sensitivity = 1.0;
        cfg.block_update = 0.0;
        cfg.motion_strength = 0.0;
        cfg.mosh_frames = 1;
        let mut engine = MoshEngine::new(w, h, cfg, vec![true, true, false, true]).unwrap();
        engine.process_frame(&red).unwrap();
        let s = engine.process_frame(&green).unwrap();
        assert!(s.keyframe);
        assert!(s.triggered);
        assert!(s.moshed);
        let out = engine.last_output();
        assert!(
            out[0] > 200 && out[1] < 60,
            "expected red ghost, got {:?}",
            &out[..3]
        );
        // Next frame is no longer flagged: normal output returns.
        let s2 = engine.process_frame(&green).unwrap();
        assert!(!s2.moshed);
        assert_eq!(engine.last_output(), green.as_slice());
    }

    #[test]
    fn smear_blends_previous_frame() {
        let w = 16;
        let h = 16;
        let red = solid(w, h, [255, 0, 0]);
        let blue = solid(w, h, [0, 0, 255]);
        let mut cfg = config(EffectMode::CutsOnly);
        cfg.cut_sensitivity = 1.0;
        cfg.smear = 0.5;
        cfg.motion_strength = 0.0;
        let mut engine = MoshEngine::new(w, h, cfg, vec![]).unwrap();
        engine.process_frame(&red).unwrap();
        let stats = engine.process_frame(&blue).unwrap();
        assert!(!stats.triggered);
        let out = engine.last_output();
        assert!((out[0] as i32 - 128).abs() <= 2, "red={}", out[0]);
        assert!((out[2] as i32 - 128).abs() <= 2, "blue={}", out[2]);
    }

    #[test]
    fn continuous_mode_never_leaves_mosh() {
        let w = 16;
        let h = 16;
        let red = solid(w, h, [255, 0, 0]);
        let blue = solid(w, h, [0, 0, 255]);
        let mut cfg = config(EffectMode::EveryFrame);
        cfg.block_update = 0.0;
        cfg.motion_strength = 0.0;
        let mut engine = MoshEngine::new(w, h, cfg, vec![]).unwrap();
        engine.process_frame(&red).unwrap();
        let stats = engine.process_frame(&blue).unwrap();
        assert!(stats.moshed);
        assert!(!stats.triggered);
        assert!(engine.last_output()[0] > 200);
    }

    #[test]
    fn scene_diff_detects_large_changes() {
        let w = 8;
        let h = 8;
        let a = downsample_luma(&solid(w, h, [0, 0, 0]), w, h);
        let b = downsample_luma(&solid(w, h, [255, 255, 255]), w, h);
        assert!(scene_diff(&a, &b) > 0.9);
        assert_eq!(scene_diff(&a, &a), 0.0);
    }

    #[test]
    fn motion_estimation_finds_shift() {
        // 64x64 gray image with a textured pattern translated by (4, 0) gray px.
        let w = 64usize;
        let h = 32usize;
        let mut a = Gray {
            w,
            h,
            data: vec![0; w * h],
        };
        for y in 0..h {
            for x in 0..w {
                a.data[y * w + x] = ((x * 37 + y * 91 + (x * y) % 53) % 255) as u8;
            }
        }
        let mut b = Gray {
            w,
            h,
            data: vec![0; w * h],
        };
        // shift right by 4 in downscaled pixels (16px at full res)
        for y in 0..h {
            for x in 0..w {
                let sx = x.saturating_sub(4);
                b.data[y * w + x] = a.data[y * w + sx];
            }
        }
        let field = estimate_motion(&a, &b);
        // Inspect an interior block unaffected by the left edge.
        let bx = 6usize;
        let by = 4usize;
        let v = field.vecs[by * field.gw + bx];
        assert_eq!(v, (4, 0), "expected shift (4,0), got {v:?}");
    }

    #[test]
    fn warp_shifts_blocks() {
        let w = 16;
        let h = 16;
        let src = solid(w, h, [200, 0, 0]);
        let mut field = MotionField::zero(1, 1);
        field.vecs[0] = (1, 0); // 4 full-res pixels to the right
        let mut dst = vec![0u8; w * h * 3];
        warp_into(&src, w, h, &field, 1.0, &mut dst);
        assert_eq!(&dst[..3], &[200, 0, 0]);
    }
}
