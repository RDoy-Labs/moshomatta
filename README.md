# Data Mosh Studio

A basic, cross-platform data moshing desktop app written in Rust. Pick a video, choose
what triggers the mosh (scene cuts, codec keyframes, or every frame), and let the old
image smear, drag and block-refresh into the new scene — complete with the original
audio track.

![Rust](https://img.shields.io/badge/Rust-2021-orange) ![UI](https://img.shields.io/badge/UI-egui-ff4f8b)

## Features

- **Native desktop GUI** built with Rust + `egui`/`eframe` (Windows, Linux and macOS).
- **Data mosh at cuts and keyframes** — scene cuts are detected from frame-to-frame
  luma changes; keyframes are read from the codec via `ffprobe`.
- **Four trigger modes**
  - Cuts + keyframes (default)
  - Scene cuts only
  - Keyframes only
  - Every frame (continuous melt/bloom)
- **Pixel-domain P-frame simulation** in pure Rust:
  - block motion estimation (SAD block matching on a 1/4-scale luma image),
  - block-wise motion drag of the previous output frame,
  - macroblock-style refresh from the incoming frame,
  - constant ghost trail,
  - optional RGB channel-split glitch.
- **Presets**: Subtle, Classic, Deep freeze, Chaos.
- **Video preview thumbnail**, metadata readout, drag-and-drop, progress bar and cancel.
- **Audio preserved** by remuxing the original track (falls back to AAC if the container
  cannot copy it).
- **CLI mode** for scripting and batch processing.
- **Source audio/frame count stays in sync** because the output has the same number of
  frames as the input.

## Download / run (Windows)

A prebuilt 64-bit Windows executable is included at:

```text
dist/datamosh-windows-x86_64.exe
```

1. Make sure `ffmpeg` and `ffprobe` are available. Either:
   - install ffmpeg and add its `bin` folder to `PATH`, or
   - put `ffmpeg.exe` and `ffprobe.exe` next to the app executable, or
   - set `DATAMOSH_FFMPEG` / `DATAMOSH_FFPROBE` to their full paths.
2. Double-click `datamosh-windows-x86_64.exe`.
3. Pick an input video, tweak the mosh controls, and press **▶ Mosh video**.

The app is a GUI-subsystem Windows executable (no console window). `ffmpeg` is not
bundled because of its size and licensing; ffmpeg is a separate project.

## Using the app

1. **Source** — choose a video, type a path and press **Load**, or drag a file onto the
   window. The first frame and basic metadata (resolution, fps, duration, audio, codec)
   are shown.
2. **Mosh engine** — start with a preset or tune the controls:
   - **Trigger** — what starts a mosh.
   - **Cut sensitivity** — lower detects more scene cuts (default `0.12`).
   - **Mosh duration (frames)** — how long a cut/keyframe smear drags on.
   - **Block refresh** — fraction of blocks updated from the new scene each frame during
     a mosh. Lower values freeze the old image for longer.
   - **Global ghost trail** — constant frame-to-frame persistence between cuts.
   - **Motion drag** — multiplier on estimated motion vectors.
   - **Glitch / RGB split** — optional digital RGB tear inside held blocks.
   - **Block size** — 8, 16 or 32 px refresh blocks.
3. **Mosh video** — encoding runs in the background with live progress and a **Cancel**
   button. When it finishes, use **Open folder** to reveal the output.

### How the mosh works

Real datamoshing works by deleting I-frames and letting P-frames apply motion and
residuals to the previous picture. Data Mosh Studio reproduces that look in the pixel
domain so it works with any input codec that ffmpeg can decode:

1. Decode frames to RGB24 through an ffmpeg pipe (streamed, never all in memory).
2. Estimate block motion between downscaled frames.
3. When a cut/keyframe fires, warp the previous **output** frame along the motion field
   and keep it as a ghost.
4. Refresh a random subset of blocks from the new frame per frame, ramping the refresh
   rate over the mosh duration. Unrefreshed blocks hold the dragged ghost.
5. Pipe the RGB24 result to ffmpeg/libx264 (or MPEG-4 Part 2 fallback for codecs not
   built with x264), then remux the original audio.

This is a visual approximation rather than H.264 bitstream surgery, which is what makes
it codec-agnostic and portable.

## Command line

The same executable can process videos without opening the window:

```bash
# no arguments opens the GUI
datamosh

# basic use; output defaults to <input>_moshed.mp4
datamosh clip.mp4

# full example
datamosh clip.mp4 out.mp4 \
  --mode cuts-and-keyframes \
  --preset classic \
  --sensitivity 0.12 \
  --mosh-frames 12 \
  --block-update 0.30 \
  --smear 0.35 \
  --motion 1.2 \
  --block-size 16 \
  --glitch 0.0

# presets: subtle, classic, freeze, chaos
datamosh clip.mp4 --preset chaos
datamosh clip.mp4 --preset subtle --no-audio
```

`datamosh --help` lists every option. Modes are `cuts-and-keyframes`, `cuts-only`,
`keyframes-only` and `every-frame`. Set `--quiet` to suppress progress output. Press
Ctrl+C to cancel; temporary files are removed.

## Build from source

Requirements: Rust stable (developed with 1.101), and ffmpeg at
runtime. The GUI feature is enabled by default; `--no-default-features` builds a
headless CLI-only binary.

### Windows (native, PowerShell)

```powershell
cargo build --release
.\scripts\build-windows.ps1
# result: dist\datamosh-windows-x86_64.exe
```

### Cross-compile Windows .exe from Linux

```bash
rustup target add x86_64-pc-windows-gnu
# Debian/Ubuntu: sudo apt install gcc-mingw-w64-x86-64
./scripts/build-windows.sh
# result: dist/datamosh-windows-x86_64.exe
```

### Linux / macOS

```bash
cargo build --release
./target/release/datamosh
```

Linux GUI builds need the usual X11/Wayland windowing libraries used by `winit`/`eframe`
(for example `libxkbcommon`, `libwayland-client`, `libx11` on many distros). The headless
CLI needs no GUI libraries:

```bash
cargo build --release --no-default-features
```

## Tests

```bash
# Core engine, config, and ffmpeg pipeline tests (no GUI libraries needed)
cargo test --lib --no-default-features

# Full crate compile/tests
cargo test
```

The ffmpeg end-to-end and cancellation tests create a tiny video with `lavfi`; they are
skipped automatically when ffmpeg/ffprobe cannot be found. Point the tests at a specific
ffmpeg install with `DATAMOSH_FFMPEG` and `DATAMOSH_FFPROBE`.

## Project layout

```text
src/
  lib.rs      library exports and error type
  config.rs   settings, presets, modes, validation, default output naming
  mosh.rs     pure-Rust frame engine: cut detection, motion estimation, warp, block refresh
  ffmpeg.rs   tool discovery, probing, keyframe scan, streaming decode/encode/mux pipeline
  main.rs     CLI parser and entry point
  gui.rs      egui desktop interface (feature = "gui")
scripts/
  build-windows.sh   cross-compile Windows exe from Linux
  build-windows.ps1  native Windows release build
dist/
  datamosh-windows-x86_64.exe
```

## Limitations

- **ffmpeg/ffprobe are required** and are not embedded in the binary. If they are
  missing, the app shows a clear dependency banner and explains where to put them.
- The mosh is a pixel-domain approximation of datamoshing; it does not rewrite H.264
  bitstreams or produce codec-level P-frame corruption.
- Keyframe scanning (`ffprobe -show_frames`) decodes the whole clip before processing, so
  very long videos take longer to start in cut/keyframe modes. `every-frame` and
  `cuts-only` modes skip the keyframe scan.
- Output is encoded to a constant average frame rate using the input's average fps.
  Variable-frame-rate sources are normalised; audio is remuxed/copied and not time-stretched.
- Odd input dimensions are padded up to even dimensions by the H.264 encoder.
- Only the Windows executable is built and included in this environment. The same Rust
  code compiles for Linux and macOS via `cargo build --release` (Linux host `cargo check`
  of the GUI was verified).
