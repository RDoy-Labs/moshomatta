use crate::config::{EffectMode, MoshConfig};
use crate::mosh::MoshEngine;
use crate::MoshError;
use serde_json::Value;
use std::ffi::OsStr;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Metadata probed from the input video.
#[derive(Clone, Debug)]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    /// Effective frame rate.
    pub fps: f64,
    pub duration: Option<f64>,
    pub nb_frames: Option<u64>,
    pub codec: String,
    pub has_audio: bool,
    pub rotation: i32,
}

impl VideoInfo {
    pub fn total_frames_estimate(&self) -> Option<u64> {
        self.nb_frames.or_else(|| {
            self.duration
                .filter(|d| d.is_finite() && *d > 0.0)
                .map(|d| (d * self.fps).round().max(1.0) as u64)
        })
    }

    pub fn duration_label(&self) -> String {
        match self.duration {
            Some(secs) if secs.is_finite() && secs >= 0.0 => {
                let total = secs.round() as u64;
                let h = total / 3600;
                let m = (total % 3600) / 60;
                let s = total % 60;
                if h > 0 {
                    format!("{h}:{m:02}:{s:02}")
                } else {
                    format!("{m}:{s:02}")
                }
            }
            _ => "unknown".to_string(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Progress {
    pub frames_done: u64,
    pub total_frames: Option<u64>,
    pub cuts_detected: u64,
    pub keyframes_seen: u64,
    pub moshed_frames: u64,
}

impl Progress {
    pub fn fraction(&self) -> Option<f32> {
        self.total_frames
            .filter(|t| *t > 0)
            .map(|t| (self.frames_done as f32 / t as f32).clamp(0.0, 1.0))
    }
}

#[derive(Clone, Debug)]
pub struct ProcessSummary {
    pub output: PathBuf,
    pub frames: u64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub cuts_detected: u64,
    pub keyframes_seen: u64,
    pub mosh_events: u64,
    pub moshed_frames: u64,
    pub elapsed: Duration,
}

pub fn resolve_ffmpeg() -> Result<PathBuf, MoshError> {
    resolve_tool("DATAMOSH_FFMPEG", "ffmpeg")
}

pub fn resolve_ffprobe() -> Result<PathBuf, MoshError> {
    resolve_tool("DATAMOSH_FFPROBE", "ffprobe")
}

fn resolve_tool(env_key: &str, name: &str) -> Result<PathBuf, MoshError> {
    if let Some(path) = std::env::var_os(env_key).filter(|v| !v.is_empty()) {
        let path = PathBuf::from(path);
        if path.exists() || path.components().count() == 1 {
            return Ok(path);
        }
        return Err(MoshError::ToolNotFound(format!(
            "{env_key} points to '{}', which does not exist",
            path.display()
        )));
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let exe_name = if cfg!(windows) {
                format!("{name}.exe")
            } else {
                name.to_string()
            };
            let candidates = [
                dir.join(&exe_name),
                dir.join("bin").join(&exe_name),
                dir.join("ffmpeg").join("bin").join(&exe_name),
                dir.join(name).join(&exe_name),
            ];
            for candidate in candidates {
                if candidate.is_file() {
                    return Ok(candidate);
                }
            }
        }
    }

    let status = hidden_command(OsStr::new(name))
        .arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if status.is_ok() {
        return Ok(PathBuf::from(name));
    }

    Err(MoshError::ToolNotFound(format!(
        "could not find {name}. Install ffmpeg (which includes ffprobe) and add it to PATH, \
         place {name}(.exe) next to the datamosh executable, or set {env_key}."
    )))
}

/// Human readable version line for the dependency banner in the GUI.
pub fn ffmpeg_version() -> Result<(String, String), String> {
    let ffmpeg = resolve_ffmpeg().map_err(|e| e.to_string())?;
    let _ffprobe = resolve_ffprobe().map_err(|e| e.to_string())?;
    let out = hidden_command(&ffmpeg)
        .arg("-version")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err("ffmpeg -version failed".to_string());
    }
    let first = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .unwrap_or("ffmpeg")
        .trim()
        .to_string();
    let version = first.split_whitespace().nth(2).unwrap_or("").to_string();
    Ok((ffmpeg.display().to_string(), version))
}

fn hidden_command<S: AsRef<OsStr>>(program: S) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

pub fn probe_video(input: &Path) -> Result<VideoInfo, MoshError> {
    let ffprobe = resolve_ffprobe()?;
    let output = hidden_command(&ffprobe)
        .args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_streams",
            "-show_format",
        ])
        .arg(input)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            MoshError::Ffmpeg(format!(
                "failed to run ffprobe ({}): {e}",
                ffprobe.display()
            ))
        })?;
    if !output.status.success() {
        return Err(MoshError::Video(format!(
            "ffprobe could not read '{}': {}",
            input.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    parse_probe_json(&output.stdout)
}

fn parse_probe_json(bytes: &[u8]) -> Result<VideoInfo, MoshError> {
    let json: Value = serde_json::from_slice(bytes)
        .map_err(|e| MoshError::Video(format!("invalid ffprobe output: {e}")))?;
    let streams = json["streams"]
        .as_array()
        .ok_or_else(|| MoshError::Video("ffprobe returned no streams".into()))?;

    let is_attached_pic =
        |s: &Value| -> bool { s["disposition"]["attached_pic"].as_i64().unwrap_or(0) == 1 };
    let video = streams
        .iter()
        .find(|s| s["codec_type"].as_str() == Some("video") && !is_attached_pic(s))
        .or_else(|| {
            streams
                .iter()
                .find(|s| s["codec_type"].as_str() == Some("video"))
        })
        .ok_or_else(|| MoshError::Video("the file has no video stream".into()))?;

    let mut width = video["width"]
        .as_u64()
        .ok_or_else(|| MoshError::Video("video stream has no width".into()))?
        as u32;
    let mut height = video["height"]
        .as_u64()
        .ok_or_else(|| MoshError::Video("video stream has no height".into()))?
        as u32;
    if width == 0 || height == 0 {
        return Err(MoshError::Video("video has zero dimensions".into()));
    }

    let fps = parse_fps(video["avg_frame_rate"].as_str())
        .or_else(|| parse_fps(video["r_frame_rate"].as_str()))
        .filter(|f| *f > 0.0 && f.is_finite())
        .unwrap_or(30.0);

    let duration = video["duration"]
        .as_str()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|d| d.is_finite() && *d > 0.0)
        .or_else(|| {
            json["format"]["duration"]
                .as_str()
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|d| d.is_finite() && *d > 0.0)
        });
    let nb_frames = video["nb_frames"]
        .as_str()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|n| *n > 0);

    let rotation = video["side_data_list"]
        .as_array()
        .and_then(|list| {
            list.iter().find_map(|entry| {
                entry["rotation"]
                    .as_i64()
                    .or_else(|| entry["rotation"].as_f64().map(|v| v.round() as i64))
            })
        })
        .or_else(|| {
            video["tags"]["rotate"]
                .as_str()
                .and_then(|s| s.trim().parse::<i64>().ok())
        })
        .unwrap_or(0) as i32;
    // ffmpeg auto-rotates on decode; swap the working dimensions for 90/270 degrees.
    if rotation.rem_euclid(180) == 90 {
        std::mem::swap(&mut width, &mut height);
    }

    let has_audio = streams
        .iter()
        .any(|s| s["codec_type"].as_str() == Some("audio"));
    let codec = video["codec_name"]
        .as_str()
        .unwrap_or("unknown")
        .to_string();

    Ok(VideoInfo {
        width,
        height,
        fps,
        duration,
        nb_frames,
        codec,
        has_audio,
        rotation,
    })
}

fn parse_fps(value: Option<&str>) -> Option<f64> {
    let value = value?.trim();
    if value.is_empty() {
        return None;
    }
    if let Some((num, den)) = value.split_once('/') {
        let num: f64 = num.parse().ok()?;
        let den: f64 = den.parse().ok()?;
        if den == 0.0 {
            return None;
        }
        Some(num / den)
    } else {
        value.parse().ok()
    }
}

/// Returns one bool per frame in presentation order marking codec keyframes.
pub fn probe_keyframes(input: &Path) -> Result<Vec<bool>, MoshError> {
    let ffprobe = resolve_ffprobe()?;
    let output = hidden_command(&ffprobe)
        .args([
            "-v",
            "error",
            "-select_streams",
            "V:0",
            "-show_frames",
            "-show_entries",
            "frame=key_frame",
            "-of",
            "csv=p=0",
        ])
        .arg(input)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            MoshError::Ffmpeg(format!(
                "failed to run ffprobe keyframe scan ({}): {e}",
                ffprobe.display()
            ))
        })?;
    if !output.status.success() {
        return Err(MoshError::Video(format!(
            "could not scan keyframes: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let mut flags = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let first = line.split(',').next().unwrap_or("").trim();
        flags.push(first == "1" || first.eq_ignore_ascii_case("true"));
    }
    Ok(flags)
}

/// Run the full decode -> mosh -> encode -> mux pipeline.
pub fn process_video<F>(
    input: &Path,
    output: &Path,
    config: &MoshConfig,
    cancel: Option<&AtomicBool>,
    mut on_progress: F,
) -> Result<ProcessSummary, MoshError>
where
    F: FnMut(Progress),
{
    config.validate().map_err(MoshError::Config)?;
    if !input.is_file() {
        return Err(MoshError::Video(format!(
            "input file does not exist: {}",
            input.display()
        )));
    }
    if output.as_os_str().is_empty() {
        return Err(MoshError::Video("output path is empty".into()));
    }
    if output.extension().is_none() {
        return Err(MoshError::Video(
            "output path needs a video extension, for example .mp4".into(),
        ));
    }
    if output.exists() {
        if let (Ok(a), Ok(b)) = (input.canonicalize(), output.canonicalize()) {
            if a == b {
                return Err(MoshError::Video(
                    "output path must be different from the input file".into(),
                ));
            }
        }
    }
    if is_cancelled(cancel) {
        return Err(MoshError::Cancelled);
    }

    let start = Instant::now();
    let ffmpeg = resolve_ffmpeg()?;
    let info = probe_video(input)?;
    if is_cancelled(cancel) {
        return Err(MoshError::Cancelled);
    }

    let needs_keyframes = matches!(
        config.mode,
        EffectMode::CutsAndKeyframes | EffectMode::KeyframesOnly
    );
    let keyframes = if needs_keyframes {
        probe_keyframes(input)?
    } else {
        Vec::new()
    };
    if is_cancelled(cancel) {
        return Err(MoshError::Cancelled);
    }

    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let temp_path = temp_video_path(output);
    let _temp_guard = TempFile(temp_path.clone());

    let width = info.width as usize;
    let height = info.height as usize;
    let frame_bytes = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(3))
        .ok_or_else(|| MoshError::Video("video dimensions are too large".into()))?;

    let decoder = hidden_command(&ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-i"])
        .arg(input)
        .args([
            "-map", "0:V:0", "-an", "-sn", "-dn", "-f", "rawvideo", "-pix_fmt", "rgb24", "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            MoshError::Ffmpeg(format!(
                "failed to start decoder ({}): {e}",
                ffmpeg.display()
            ))
        })?;
    let mut decoder_guard = ChildGuard::new(decoder);

    let encoder_name = choose_encoder(&ffmpeg);
    let mut encoder_cmd = hidden_command(&ffmpeg);
    encoder_cmd.args([
        "-y",
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgb24",
        "-s",
        &format!("{width}x{height}"),
        "-framerate",
        &format_fps(info.fps),
        "-i",
        "pipe:0",
        "-an",
    ]);
    if encoder_name == "libx264" {
        encoder_cmd.args([
            "-c:v", "libx264", "-preset", "medium", "-crf", "18", "-pix_fmt", "yuv420p",
        ]);
    } else {
        encoder_cmd.args(["-c:v", "mpeg4", "-q:v", "2", "-pix_fmt", "yuv420p"]);
    }
    if width % 2 != 0 || height % 2 != 0 {
        encoder_cmd.args(["-vf", "pad=ceil(iw/2)*2:ceil(ih/2)*2"]);
    }
    encoder_cmd
        .arg(&temp_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let encoder = encoder_cmd.spawn().map_err(|e| {
        MoshError::Ffmpeg(format!(
            "failed to start encoder ({}): {e}",
            ffmpeg.display()
        ))
    })?;
    let mut encoder_guard = ChildGuard::new(encoder);

    let dec_stdout = decoder_guard
        .child_mut()
        .stdout
        .take()
        .ok_or_else(|| MoshError::Ffmpeg("decoder stdout unavailable".into()))?;
    let dec_stderr = decoder_guard
        .child_mut()
        .stderr
        .take()
        .ok_or_else(|| MoshError::Ffmpeg("decoder stderr unavailable".into()))?;
    let enc_stdin = encoder_guard
        .child_mut()
        .stdin
        .take()
        .ok_or_else(|| MoshError::Ffmpeg("encoder stdin unavailable".into()))?;
    let enc_stderr = encoder_guard
        .child_mut()
        .stderr
        .take()
        .ok_or_else(|| MoshError::Ffmpeg("encoder stderr unavailable".into()))?;

    let dec_err_thread = drain_stderr(dec_stderr);
    let enc_err_thread = drain_stderr(enc_stderr);

    let mut reader = BufReader::with_capacity(1 << 20, dec_stdout);
    let mut writer = BufWriter::with_capacity(1 << 20, enc_stdin);
    let mut engine = MoshEngine::new(width, height, config.clone(), keyframes)?;
    let mut frame = vec![0u8; frame_bytes];
    let mut frames = 0u64;
    let total_frames = info.total_frames_estimate();
    let mut cancelled = false;
    let mut read_error: Option<String> = None;
    let mut write_error: Option<String> = None;

    loop {
        if is_cancelled(cancel) {
            cancelled = true;
            break;
        }
        match read_frame(&mut reader, &mut frame) {
            Ok(true) => {}
            Ok(false) => break,
            Err(e) => {
                read_error = Some(e.to_string());
                break;
            }
        }
        if let Err(e) = engine.process_frame(&frame) {
            decoder_guard.kill();
            encoder_guard.kill();
            return Err(e);
        }
        if let Err(e) = writer.write_all(engine.last_output()) {
            write_error = Some(e.to_string());
            break;
        }
        frames += 1;
        on_progress(Progress {
            frames_done: frames,
            total_frames,
            cuts_detected: engine.cuts_detected(),
            keyframes_seen: engine.keyframes_seen(),
            moshed_frames: engine.moshed_frames(),
        });
    }

    let flush_result = writer.flush();
    drop(writer);

    if cancelled {
        decoder_guard.kill();
        encoder_guard.kill();
        let _ = dec_err_thread.join();
        let _ = enc_err_thread.join();
        let _ = std::fs::remove_file(&temp_path);
        return Err(MoshError::Cancelled);
    }

    if let Some(message) = read_error {
        decoder_guard.kill();
        encoder_guard.kill();
        let dec_msg = dec_err_thread.join().unwrap_or_default();
        let _ = enc_err_thread.join();
        return Err(MoshError::Video(format!(
            "failed while decoding video: {message}{}",
            if dec_msg.trim().is_empty() {
                String::new()
            } else {
                format!(" ({})", dec_msg.trim())
            }
        )));
    }

    if let Some(message) = write_error {
        decoder_guard.kill();
        encoder_guard.kill();
        let enc_msg = enc_err_thread.join().unwrap_or_default();
        let _ = dec_err_thread.join();
        return Err(MoshError::Ffmpeg(format!(
            "encoder stopped accepting frames: {message}{}",
            if enc_msg.trim().is_empty() {
                String::new()
            } else {
                format!(" ({})", enc_msg.trim())
            }
        )));
    }

    if let Err(e) = flush_result {
        decoder_guard.kill();
        encoder_guard.kill();
        let _ = dec_err_thread.join();
        let _ = enc_err_thread.join();
        return Err(MoshError::Ffmpeg(format!(
            "failed to flush encoder input: {e}"
        )));
    }

    let dec_status = decoder_guard.wait()?;
    let dec_msg = dec_err_thread.join().unwrap_or_default();
    if !dec_status.success() {
        encoder_guard.kill();
        let _ = enc_err_thread.join();
        return Err(MoshError::Ffmpeg(format!(
            "decoder failed: {}",
            dec_msg.trim()
        )));
    }

    let enc_status = encoder_guard.wait()?;
    let enc_msg = enc_err_thread.join().unwrap_or_default();
    if !enc_status.success() {
        return Err(MoshError::Ffmpeg(format!(
            "encoder failed: {}",
            enc_msg.trim()
        )));
    }

    if frames == 0 {
        return Err(MoshError::Video(
            "no video frames were decoded from the input".into(),
        ));
    }
    if !temp_path.is_file() {
        return Err(MoshError::Ffmpeg(
            "encoder finished without producing a video file".into(),
        ));
    }

    let keep_audio = config.keep_audio && info.has_audio;
    mux_output(&ffmpeg, &temp_path, input, output, keep_audio)?;

    let summary = ProcessSummary {
        output: output.to_path_buf(),
        frames,
        width: info.width,
        height: info.height,
        fps: info.fps,
        cuts_detected: engine.cuts_detected(),
        keyframes_seen: engine.keyframes_seen(),
        mosh_events: engine.mosh_events(),
        moshed_frames: engine.moshed_frames(),
        elapsed: start.elapsed(),
    };
    Ok(summary)
}

fn mux_output(
    ffmpeg: &Path,
    temp_video: &Path,
    input: &Path,
    output: &Path,
    keep_audio: bool,
) -> Result<(), MoshError> {
    match run_mux(ffmpeg, temp_video, input, output, keep_audio, true) {
        Ok(()) => Ok(()),
        Err(first_error) => {
            let _ = std::fs::remove_file(output);
            match run_mux(ffmpeg, temp_video, input, output, keep_audio, false) {
                Ok(()) => Ok(()),
                Err(second_error) => {
                    let _ = std::fs::remove_file(output);
                    Err(MoshError::Ffmpeg(format!(
                        "could not write output ({}). Audio-copy attempt failed: {}",
                        second_error.trim(),
                        first_error.trim()
                    )))
                }
            }
        }
    }
}

fn run_mux(
    ffmpeg: &Path,
    temp_video: &Path,
    input: &Path,
    output: &Path,
    keep_audio: bool,
    copy_audio: bool,
) -> Result<(), String> {
    let mut cmd = hidden_command(ffmpeg);
    cmd.args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(temp_video)
        .arg("-i")
        .arg(input)
        .args(["-map", "0:v:0", "-c:v", "copy"]);
    if keep_audio {
        cmd.args(["-map", "1:a:0?"]);
        if copy_audio {
            cmd.args(["-c:a", "copy"]);
        } else {
            cmd.args(["-c:a", "aac", "-b:a", "192k"]);
        }
    } else {
        cmd.arg("-an");
    }
    let mp4_like = output
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            matches!(
                e.to_ascii_lowercase().as_str(),
                "mp4" | "mov" | "m4v" | "3gp" | "3g2"
            )
        })
        .unwrap_or(false);
    if mp4_like {
        cmd.args(["-movflags", "+faststart"]);
    }
    cmd.arg(output)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let result = cmd
        .output()
        .map_err(|e| format!("failed to run ffmpeg mux: {e}"))?;
    if result.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&result.stderr).trim().to_string())
    }
}

fn choose_encoder(ffmpeg: &Path) -> &'static str {
    let output = hidden_command(ffmpeg)
        .args(["-hide_banner", "-encoders"])
        .stdin(Stdio::null())
        .output();
    if let Ok(output) = output {
        let text = String::from_utf8_lossy(&output.stdout);
        for line in text.lines() {
            let mut parts = line.split_whitespace();
            let _flags = parts.next();
            if parts.next() == Some("libx264") {
                return "libx264";
            }
        }
    }
    "mpeg4"
}

fn format_fps(fps: f64) -> String {
    if !fps.is_finite() || fps <= 0.0 {
        "30".to_string()
    } else {
        let rounded = (fps * 1000.0).round() / 1000.0;
        format!("{rounded}")
    }
}

fn read_frame<R: Read>(reader: &mut R, buf: &mut [u8]) -> std::io::Result<bool> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => {
                if filled == 0 {
                    return Ok(false);
                }
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    format!("truncated frame: got {filled} of {} bytes", buf.len()),
                ));
            }
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

fn drain_stderr<R: Read + Send + 'static>(mut reader: R) -> JoinHandle<String> {
    thread::spawn(move || {
        let mut text = String::new();
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if text.len() < 64 * 1024 {
                        text.push_str(&String::from_utf8_lossy(&buf[..n]));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        text
    })
}

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false)
}

struct ChildGuard {
    child: Option<Child>,
}

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    fn child_mut(&mut self) -> &mut Child {
        self.child.as_mut().expect("child already finished")
    }

    fn wait(&mut self) -> std::io::Result<ExitStatus> {
        let mut child = self.child.take().expect("child already finished");
        child.wait()
    }

    fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.kill();
    }
}

struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn temp_video_path(output: &Path) -> PathBuf {
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = output
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "datamosh".to_string());
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    parent.join(format!(
        ".{stem}.datamosh-{}-{nanos}.mp4",
        std::process::id()
    ))
}

/// Decode a single video frame as RGB24, used for preview thumbnails in the GUI.
pub fn extract_thumbnail(input: &Path, width: u32, height: u32) -> Result<Vec<u8>, MoshError> {
    let ffmpeg = resolve_ffmpeg()?;
    let frame_bytes = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(3))
        .ok_or_else(|| MoshError::Video("invalid thumbnail dimensions".into()))?;
    let mut child = hidden_command(&ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-i"])
        .arg(input)
        .args([
            "-map",
            "0:V:0",
            "-frames:v",
            "1",
            "-vf",
            &format!("scale={width}:{height}:force_original_aspect_ratio=decrease,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2:color=black"),
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| MoshError::Ffmpeg(format!("failed to start ffmpeg for thumbnail: {e}")))?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let err_thread = drain_stderr(stderr);
    let mut reader = BufReader::new(stdout);
    let mut data = vec![0u8; frame_bytes];
    let mut filled = 0;
    while filled < frame_bytes {
        match reader.read(&mut data[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(MoshError::Ffmpeg(format!("thumbnail read failed: {e}")));
            }
        }
    }
    let status = child.wait()?;
    let err = err_thread.join().unwrap_or_default();
    if filled != frame_bytes {
        return Err(MoshError::Ffmpeg(format!(
            "could not decode a preview frame: {}",
            err.trim()
        )));
    }
    let _ = status;
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::EffectMode;

    fn ffmpeg_available() -> bool {
        resolve_ffmpeg().is_ok() && resolve_ffprobe().is_ok()
    }

    #[test]
    fn parses_probe_json_with_rotation_and_audio() {
        let json = r#"{
            "streams": [
                {"codec_type":"audio","codec_name":"aac"},
                {"codec_type":"video","codec_name":"h264","width":1920,"height":1080,
                 "avg_frame_rate":"30000/1001","duration":"2.5","nb_frames":"75",
                 "side_data_list":[{"rotation":-90}]}
            ],
            "format": {"duration":"2.5"}
        }"#;
        let info = parse_probe_json(json.as_bytes()).unwrap();
        assert_eq!(info.width, 1080);
        assert_eq!(info.height, 1920);
        assert!(info.has_audio);
        assert!((info.fps - 29.97002997).abs() < 0.01);
        assert_eq!(info.nb_frames, Some(75));
        assert_eq!(info.rotation, -90);
    }

    #[test]
    fn rejects_probe_without_video() {
        let json = r#"{"streams":[{"codec_type":"audio","codec_name":"mp3"}],"format":{}}"#;
        assert!(parse_probe_json(json.as_bytes()).is_err());
    }

    #[test]
    fn end_to_end_small_video_with_audio() {
        if !ffmpeg_available() {
            eprintln!("skipping end-to-end ffmpeg test: ffmpeg/ffprobe not found");
            return;
        }
        let ffmpeg = resolve_ffmpeg().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "datamosh-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("input.mp4");
        let output = dir.join("output.mp4");

        let status = hidden_command(&ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=96x64:rate=10:duration=1",
                "-f",
                "lavfi",
                "-i",
                "color=c=red:size=96x64:rate=10:duration=1",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=2",
                "-filter_complex",
                "[0:v][1:v]concat=n=2:v=1:a=0[v]",
                "-map",
                "[v]",
                "-map",
                "2:a",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
                "-g",
                "10",
                "-c:a",
                "aac",
                "-shortest",
            ])
            .arg(&input)
            .status()
            .unwrap();
        assert!(status.success(), "failed to generate test video");

        let config = MoshConfig {
            mode: EffectMode::CutsAndKeyframes,
            mosh_frames: 4,
            ..MoshConfig::default()
        };
        let mut progress_calls = 0usize;
        let summary = process_video(&input, &output, &config, None, |_p| {
            progress_calls += 1;
        })
        .unwrap();
        assert!(summary.frames >= 18, "frames: {}", summary.frames);
        assert!(summary.cuts_detected >= 1, "expected a detected scene cut");
        assert!(progress_calls >= 18);
        assert!(output.is_file());
        assert!(std::fs::metadata(&output).unwrap().len() > 0);

        let info = probe_video(&output).unwrap();
        assert_eq!(info.width, 96);
        assert_eq!(info.height, 64);
        assert!(info.has_audio, "audio track should be preserved");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancellation_stops_processing_and_cleans_temp_files() {
        if !ffmpeg_available() {
            eprintln!("skipping cancel test: ffmpeg/ffprobe not found");
            return;
        }
        let ffmpeg = resolve_ffmpeg().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "datamosh-cancel-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("input.mp4");
        let output = dir.join("output.mp4");
        let status = hidden_command(&ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=64x64:rate=10:duration=2",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&input)
            .status()
            .unwrap();
        assert!(status.success());

        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let result = process_video(
            &input,
            &output,
            &MoshConfig::default(),
            Some(cancel.as_ref()),
            move |_p| {
                flag.store(true, Ordering::Relaxed);
            },
        );
        assert!(matches!(result, Err(MoshError::Cancelled)));
        assert!(!output.exists());
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains("datamosh-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files left behind: {leftovers:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
