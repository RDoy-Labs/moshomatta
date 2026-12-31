use datamosh::{
    default_output_path, extract_thumbnail, ffmpeg_version, probe_video, process_video, EffectMode,
    MoshConfig, ProcessSummary, Progress, VideoInfo,
};
use eframe::egui;
use egui::{Color32, RichText};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const BG: Color32 = Color32::from_rgb(13, 14, 20);
const CARD: Color32 = Color32::from_rgb(23, 25, 35);
const CARD_BORDER: Color32 = Color32::from_rgb(45, 49, 68);
const ACCENT: Color32 = Color32::from_rgb(255, 79, 139);
const ACCENT_2: Color32 = Color32::from_rgb(56, 232, 198);
const MUTED: Color32 = Color32::from_rgb(150, 156, 178);
const GOOD: Color32 = Color32::from_rgb(86, 220, 150);
const BAD: Color32 = Color32::from_rgb(255, 105, 105);

enum WorkerMsg {
    Progress(Progress),
    Done(ProcessSummary),
    Failed(String),
}

enum AppStatus {
    Idle,
    Running,
    Done(ProcessSummary),
    Failed(String),
}

pub fn run_gui(initial_input: Option<PathBuf>) -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([880.0, 920.0])
            .with_min_inner_size([680.0, 720.0])
            .with_title("Data Mosh Studio"),
        ..Default::default()
    };
    eframe::run_native(
        "Data Mosh Studio",
        options,
        Box::new(move |cc| Ok(Box::new(MoshApp::new(cc, initial_input)))),
    )
}

struct MoshApp {
    input_path: String,
    output_path: String,
    config: MoshConfig,
    status: AppStatus,
    progress: Progress,
    rx: Option<Receiver<WorkerMsg>>,
    cancel: Option<Arc<AtomicBool>>,
    info: Option<VideoInfo>,
    preview: Option<egui::TextureHandle>,
    ffmpeg_status: Result<String, String>,
    started_at: Option<Instant>,
    elapsed_done: Option<Duration>,
}

impl MoshApp {
    fn new(cc: &eframe::CreationContext<'_>, initial_input: Option<PathBuf>) -> Self {
        configure_style(&cc.egui_ctx);
        let ffmpeg_status = match ffmpeg_version() {
            Ok((path, version)) => {
                if version.is_empty() {
                    Ok(format!("ffmpeg found at {path}"))
                } else {
                    Ok(format!("ffmpeg {version} ready — {path}"))
                }
            }
            Err(err) => Err(err),
        };
        let mut app = Self {
            input_path: String::new(),
            output_path: String::new(),
            config: MoshConfig::default(),
            status: AppStatus::Idle,
            progress: Progress::default(),
            rx: None,
            cancel: None,
            info: None,
            preview: None,
            ffmpeg_status,
            started_at: None,
            elapsed_done: None,
        };
        if let Some(path) = initial_input {
            app.load_input(&cc.egui_ctx, path);
        }
        app
    }

    fn is_running(&self) -> bool {
        matches!(self.status, AppStatus::Running)
    }

    fn load_input(&mut self, ctx: &egui::Context, path: PathBuf) {
        if self.is_running() {
            return;
        }
        self.input_path = path.display().to_string();
        self.output_path = default_output_path(&path).display().to_string();
        self.preview = None;
        self.elapsed_done = None;
        self.progress = Progress::default();
        match probe_video(&path) {
            Ok(info) => {
                self.info = Some(info);
                self.status = AppStatus::Idle;
                if let Ok(rgb) = extract_thumbnail(&path, 288, 162) {
                    let image = egui::ColorImage::from_rgb([288, 162], &rgb);
                    self.preview = Some(ctx.load_texture(
                        "input-preview",
                        image,
                        egui::TextureOptions::LINEAR,
                    ));
                }
            }
            Err(err) => {
                self.info = None;
                self.status = AppStatus::Failed(err.to_string());
            }
        }
    }

    fn browse_input(&mut self, ctx: &egui::Context) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Choose a video to mosh")
            .add_filter(
                "Video files",
                &[
                    "mp4", "mov", "mkv", "avi", "webm", "m4v", "ts", "flv", "wmv",
                ],
            )
            .pick_file()
        {
            self.load_input(ctx, path);
        }
    }

    fn browse_output(&mut self) {
        let default_name = Path::new(self.input_path.trim())
            .file_stem()
            .map(|s| format!("{}_moshed.mp4", s.to_string_lossy()))
            .unwrap_or_else(|| "moshed.mp4".to_string());
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Save moshed video as")
            .add_filter("MP4 video", &["mp4"])
            .add_filter("Matroska video", &["mkv"])
            .add_filter("QuickTime video", &["mov"])
            .set_file_name(&default_name)
            .save_file()
        {
            self.output_path = path.display().to_string();
        }
    }

    fn start(&mut self, ctx: &egui::Context) {
        if self.is_running() {
            return;
        }
        let input_text = self.input_path.trim().to_string();
        if input_text.is_empty() {
            self.status = AppStatus::Failed("Choose an input video first.".into());
            return;
        }
        let input = PathBuf::from(&input_text);
        let output = if self.output_path.trim().is_empty() {
            default_output_path(&input)
        } else {
            PathBuf::from(self.output_path.trim())
        };
        self.output_path = output.display().to_string();

        self.config.clamp();
        if let Err(err) = self.config.validate() {
            self.status = AppStatus::Failed(err);
            return;
        }

        let config = self.config.clone();
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.rx = Some(rx);
        self.cancel = Some(cancel.clone());
        self.progress = Progress::default();
        self.started_at = Some(Instant::now());
        self.elapsed_done = None;
        self.status = AppStatus::Running;

        let ctx_bg = ctx.clone();
        let ctx_progress = ctx.clone();
        let tx_progress = tx.clone();
        thread::spawn(move || {
            let result = process_video(&input, &output, &config, Some(cancel.as_ref()), move |p| {
                let _ = tx_progress.send(WorkerMsg::Progress(p));
                ctx_progress.request_repaint();
            });
            match result {
                Ok(summary) => {
                    let _ = tx.send(WorkerMsg::Done(summary));
                }
                Err(err) => {
                    let _ = tx.send(WorkerMsg::Failed(err.to_string()));
                }
            }
            ctx_bg.request_repaint();
        });
    }

    fn cancel(&mut self) {
        if let Some(flag) = &self.cancel {
            flag.store(true, Ordering::Relaxed);
        }
    }

    fn poll_worker(&mut self) {
        let mut messages = Vec::new();
        let mut disconnected = false;
        if let Some(rx) = &self.rx {
            loop {
                match rx.try_recv() {
                    Ok(msg) => messages.push(msg),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        let mut finished = false;
        for msg in messages {
            match msg {
                WorkerMsg::Progress(p) => self.progress = p,
                WorkerMsg::Done(summary) => {
                    self.elapsed_done = self.started_at.map(|t| t.elapsed());
                    self.status = AppStatus::Done(summary);
                    finished = true;
                }
                WorkerMsg::Failed(err) => {
                    self.status = AppStatus::Failed(err);
                    finished = true;
                }
            }
        }
        if finished {
            self.rx = None;
            self.cancel = None;
        } else if disconnected && self.rx.is_some() && matches!(self.status, AppStatus::Running) {
            self.status = AppStatus::Failed("Processing stopped unexpectedly.".into());
            self.rx = None;
            self.cancel = None;
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if let Some(path) = dropped.into_iter().next() {
            self.load_input(ctx, path);
        }
    }

    fn draw_header(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("DATA MOSH").size(30.0).strong().color(ACCENT));
            ui.label(RichText::new("STUDIO").size(30.0).strong().color(ACCENT_2));
        });
        ui.label(
            RichText::new("Smear cuts, keyframes and motion into blocky, dripping P-frame ghosts.")
                .size(14.0)
                .color(MUTED),
        );
        ui.add_space(10.0);
    }

    fn draw_source_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, enabled: bool) {
        card(ui, |ui| {
            ui.label(RichText::new("SOURCE").size(12.0).strong().color(MUTED));
            ui.add_space(4.0);

            ui.add_enabled_ui(enabled, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Video").color(MUTED));
                    let width = (ui.available_width() - 150.0).max(160.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.input_path)
                            .desired_width(width)
                            .hint_text("Path to an input video…"),
                    );
                    if ui.button("Browse…").clicked() {
                        self.browse_input(ctx);
                    }
                    if ui.button("Load").clicked() {
                        let path = PathBuf::from(self.input_path.trim());
                        if !path.as_os_str().is_empty() {
                            self.load_input(ctx, path);
                        }
                    }
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Output").color(MUTED));
                    let width = (ui.available_width() - 130.0).max(160.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.output_path)
                            .desired_width(width)
                            .hint_text("Output video path (.mp4)"),
                    );
                    if ui.button("Save as…").clicked() {
                        self.browse_output();
                    }
                });
            });

            ui.add_space(12.0);
            ui.separator();
            ui.add_space(10.0);

            ui.horizontal(|ui| {
                if let Some(texture) = &self.preview {
                    ui.add(
                        egui::Image::new((texture.id(), egui::vec2(240.0, 135.0)))
                            .maintain_aspect_ratio(true),
                    );
                    ui.add_space(8.0);
                } else {
                    let (rect, _) = ui.allocate_exact_size(
                        egui::vec2(240.0, 135.0),
                        egui::Sense::hover(),
                    );
                    ui.painter().rect_filled(rect, 8.0, Color32::from_rgb(16, 18, 26));
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        "Drop a video here",
                        egui::FontId::proportional(14.0),
                        MUTED,
                    );
                    ui.add_space(8.0);
                }

                ui.vertical(|ui| {
                    if let Some(info) = &self.info {
                        ui.label(
                            RichText::new(format!(
                                "{} × {}  ·  {:.3} fps",
                                info.width, info.height, info.fps
                            ))
                            .size(16.0)
                            .strong(),
                        );
                        ui.label(
                            RichText::new(format!(
                                "{}  ·  {}  ·  codec {}",
                                info.duration_label(),
                                if info.has_audio { "audio track" } else { "no audio" },
                                info.codec.to_ascii_uppercase()
                            ))
                            .color(MUTED),
                        );
                        if info.rotation != 0 {
                            ui.label(
                                RichText::new(format!("Rotation metadata: {}°", info.rotation))
                                    .color(MUTED)
                                    .size(12.0),
                            );
                        }
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(
                                "The source audio is copied through when the container allows it.",
                            )
                            .color(MUTED)
                            .size(12.0),
                        );
                    } else {
                        ui.label(RichText::new("No video loaded").size(16.0).strong());
                        ui.label(
                            RichText::new(
                                "Pick a file, type a path and press Load, or drag a video onto this window.",
                            )
                            .color(MUTED),
                        );
                    }
                });
            });
        });
    }

    fn draw_controls_card(&mut self, ui: &mut egui::Ui, enabled: bool) {
        card(ui, |ui| {
            ui.label(
                RichText::new("MOSH ENGINE")
                    .size(12.0)
                    .strong()
                    .color(MUTED),
            );
            ui.add_space(6.0);

            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Presets:").color(MUTED));
                for (label, key) in [
                    ("Subtle", "subtle"),
                    ("Classic", "classic"),
                    ("Deep freeze", "freeze"),
                    ("Chaos", "chaos"),
                ] {
                    if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                        if let Some(preset) = MoshConfig::preset(key) {
                            let keep_audio = self.config.keep_audio;
                            self.config = preset;
                            self.config.keep_audio = keep_audio;
                        }
                    }
                }
            });
            ui.add_space(10.0);

            ui.add_enabled_ui(enabled, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Trigger").color(MUTED));
                    egui::ComboBox::from_id_salt("effect-mode")
                        .selected_text(self.config.mode.label())
                        .width(260.0)
                        .show_ui(ui, |ui| {
                            for mode in EffectMode::ALL {
                                ui.selectable_value(
                                    &mut self.config.mode,
                                    mode,
                                    mode.label(),
                                );
                            }
                        });
                });
                ui.label(
                    RichText::new(self.config.mode.description())
                        .color(MUTED)
                        .size(12.0),
                );
                ui.add_space(10.0);

                ui.add(
                    egui::Slider::new(&mut self.config.cut_sensitivity, 0.02..=0.80)
                        .text("Cut sensitivity")
                        .fixed_decimals(2)
                        .custom_formatter(|v, _| format!("{v:.2}")),
                )
                .on_hover_text(
                    "Lower values detect more scene cuts. Cuts are found by comparing downscaled luminance between frames.",
                );
                ui.add(
                    egui::Slider::new(&mut self.config.mosh_frames, 1..=60)
                        .text("Mosh duration (frames)"),
                )
                .on_hover_text("How long a cut/keyframe smear keeps dragging the old image.");
                ui.add(
                    egui::Slider::new(&mut self.config.block_update, 0.0..=1.0)
                        .text("Block refresh")
                        .fixed_decimals(2),
                )
                .on_hover_text(
                    "How many blocks are refreshed from the new scene during a mosh. Lower = deeper freeze.",
                );
                ui.add(
                    egui::Slider::new(&mut self.config.smear, 0.0..=0.95)
                        .text("Global ghost trail")
                        .fixed_decimals(2),
                )
                .on_hover_text("Constant frame-to-frame persistence, applied even between cuts.");
                ui.add(
                    egui::Slider::new(&mut self.config.motion_strength, 0.0..=3.0)
                        .text("Motion drag")
                        .fixed_decimals(2),
                )
                .on_hover_text("Scales estimated motion vectors used to drag the ghost image.");
                ui.add(
                    egui::Slider::new(&mut self.config.glitch, 0.0..=1.0)
                        .text("Glitch / RGB split")
                        .fixed_decimals(2),
                )
                .on_hover_text("Adds an RGB channel split in some unrefreshed blocks.");

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Block size").color(MUTED));
                    for size in [8u32, 16, 32] {
                        ui.selectable_value(
                            &mut self.config.block_size,
                            size,
                            format!("{size} px"),
                        );
                    }
                    ui.separator();
                    ui.checkbox(&mut self.config.keep_audio, "Keep audio");
                });
            });
        });
    }

    fn draw_action_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        card(ui, |ui| {
            let running = self.is_running();
            if running {
                let fraction = self.progress.fraction().unwrap_or(0.0);
                ui.add(
                    egui::ProgressBar::new(fraction)
                        .show_percentage()
                        .animate(true)
                        .desired_height(22.0),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "Frame {}  ·  {} cuts  ·  {} moshed frames",
                            self.progress.frames_done,
                            self.progress.cuts_detected,
                            self.progress.moshed_frames
                        ))
                        .color(MUTED),
                    );
                    if let Some(start) = self.started_at {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("{:.1}s", start.elapsed().as_secs_f32()))
                                    .color(MUTED),
                            );
                        });
                    }
                });
                ui.add_space(10.0);
                let cancel_btn =
                    egui::Button::new(RichText::new("Cancel").strong().color(Color32::WHITE))
                        .fill(Color32::from_rgb(90, 36, 46))
                        .min_size(egui::vec2(ui.available_width(), 42.0));
                if ui.add(cancel_btn).clicked() {
                    self.cancel();
                }
            } else {
                let label = match &self.status {
                    AppStatus::Done(_) => "▶  Mosh again",
                    _ => "▶  Mosh video",
                };
                let start_btn = egui::Button::new(
                    RichText::new(label)
                        .strong()
                        .size(18.0)
                        .color(Color32::from_rgb(16, 17, 24)),
                )
                .fill(ACCENT)
                .min_size(egui::vec2(ui.available_width(), 46.0));
                if ui.add(start_btn).clicked() {
                    self.start(ctx);
                }
            }

            ui.add_space(10.0);
            match &self.status {
                AppStatus::Idle => {
                    ui.label(RichText::new("Ready when you are.").color(MUTED));
                }
                AppStatus::Running => {}
                AppStatus::Done(summary) => {
                    ui.label(
                        RichText::new(format!(
                            "Saved {} frames ({}×{}) in {:.1}s · {} mosh events · {} cuts · {} keyframes",
                            summary.frames,
                            summary.width,
                            summary.height,
                            self.elapsed_done
                                .unwrap_or(summary.elapsed)
                                .as_secs_f32(),
                            summary.mosh_events,
                            summary.cuts_detected,
                            summary.keyframes_seen
                        ))
                        .color(GOOD)
                        .strong(),
                    );
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(summary.output.display().to_string()).color(MUTED));
                        if ui.button("Open folder").clicked() {
                            reveal_in_file_manager(&summary.output);
                        }
                    });
                }
                AppStatus::Failed(err) => {
                    ui.label(
                        RichText::new(format!("Could not mosh: {err}"))
                            .color(BAD)
                            .strong(),
                    );
                }
            }
        });
    }

    fn draw_footer(&self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        match &self.ffmpeg_status {
            Ok(message) => {
                ui.label(RichText::new(format!("● {message}")).color(GOOD).size(12.0));
            }
            Err(message) => {
                ui.label(RichText::new(format!("● {message}")).color(BAD).size(12.0));
            }
        }
        ui.label(
            RichText::new(
                "Rust + egui desktop app · ffmpeg handles decode/encode · output keeps the original frame count so audio stays in sync.",
            )
            .color(MUTED)
            .size(11.0),
        );
    }
}

impl eframe::App for MoshApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_worker();
        self.handle_dropped_files(ctx);

        ctx.request_repaint_after(Duration::from_millis(if self.is_running() {
            50
        } else {
            250
        }));

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(BG)
                    .inner_margin(egui::Margin::same(22)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_max_width(860.0);
                        self.draw_header(ui);
                        let enabled = !self.is_running();
                        self.draw_source_card(ui, ctx, enabled);
                        ui.add_space(12.0);
                        self.draw_controls_card(ui, enabled);
                        ui.add_space(12.0);
                        self.draw_action_card(ui, ctx);
                        ui.add_space(12.0);
                        self.draw_footer(ui);
                    });
            });
    }
}

fn card<R>(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::group(ui.style())
        .fill(CARD)
        .stroke(egui::Stroke::new(1.0_f32, CARD_BORDER))
        .inner_margin(egui::Margin::same(16))
        .corner_radius(12)
        .show(ui, add_contents)
        .inner
}

fn configure_style(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = CARD;
    visuals.extreme_bg_color = Color32::from_rgb(16, 18, 27);
    visuals.faint_bg_color = Color32::from_rgb(29, 32, 45);
    visuals.selection.bg_fill = Color32::from_rgb(170, 46, 96);
    visuals.selection.stroke = egui::Stroke::new(1.0_f32, Color32::from_rgb(255, 150, 190));
    visuals.widgets.active.bg_fill = Color32::from_rgb(210, 55, 112);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(52, 57, 80);
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(36, 40, 56);
    visuals.hyperlink_color = ACCENT_2;
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(10.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    ctx.set_style(style);
}

fn reveal_in_file_manager(path: &Path) {
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer")
            .arg(format!("/select,{}", path.display()))
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let target = path.parent().unwrap_or(path);
        let _ = std::process::Command::new("xdg-open").arg(target).spawn();
    }
}
