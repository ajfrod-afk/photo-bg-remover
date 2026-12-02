use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    process::Command,
};

use eframe::egui::{self, Color32, ColorImage, CornerRadius, Pos2, Rect, Sense, Stroke, TextureHandle, TextureOptions, Vec2, pos2, vec2};
use image::RgbaImage;
use walkdir::WalkDir;

use crate::{
    imaging::{OutputFormat, apply_cutout, is_supported_image, save_cutout, unique_output_path},
    model::{ActiveProvider, ComputePreference, InferenceEngine},
    worker::{WorkerCommand, WorkerEvent, WorkerHandle},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppMode {
    Single,
    Batch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreviewBackdrop {
    Checkerboard,
    Dark,
    Light,
}

impl PreviewBackdrop {
    fn label(self) -> &'static str {
        match self {
            Self::Checkerboard => "Checkerboard",
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ModelStatus {
    Missing,
    Loading(PathBuf),
    Ready {
        path: PathBuf,
        provider: ActiveProvider,
        fallback_note: Option<String>,
        input_size: (u32, u32),
    },
    Error(String),
}

struct SinglePhotoState {
    path: PathBuf,
    original: RgbaImage,
    cutout: RgbaImage,
    matte: Vec<f32>,
    orig_tex: TextureHandle,
    cutout_tex: TextureHandle,
    elapsed_secs: f64,
    last_saved_path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BatchItemStatus {
    Queued,
    Processing,
    Done {
        output_path: PathBuf,
        elapsed_ms: u64,
    },
    Failed(String),
}

struct BatchItem {
    input_path: PathBuf,
    status: BatchItemStatus,
}

pub struct BgRemoverApp {
    worker: WorkerHandle,
    mode: AppMode,
    compute_pref: ComputePreference,
    model_path: Option<PathBuf>,
    model_status: ModelStatus,

    // Shared processing/export preferences
    decontaminate: bool,
    output_format: OutputFormat,

    // Single-photo state
    single_busy: bool,
    single_pending_path: Option<PathBuf>,
    single_result: Option<SinglePhotoState>,
    single_error: Option<String>,
    backdrop: PreviewBackdrop,
    split_ratio: f32,
    zoom: Option<f32>,
    pan: Vec2,

    // Batch state
    batch_items: Vec<BatchItem>,
    batch_output_dir: Option<PathBuf>,
    batch_include_subfolders: bool,
    batch_running: bool,
    batch_summary: Option<String>,

    status_banner: String,
}

impl BgRemoverApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        configure_visuals(&cc.egui_ctx);
        let worker = WorkerHandle::spawn(cc.egui_ctx.clone());
        let default_model = InferenceEngine::discover_default_model();
        let compute_pref = ComputePreference::AutoAccel;

        let (model_status, status_banner) = if let Some(ref path) = default_model {
            worker.send(WorkerCommand::LoadModel {
                path: path.clone(),
                preference: compute_pref,
            });
            (
                ModelStatus::Loading(path.clone()),
                format!("Loading offline model '{}'...", path.display()),
            )
        } else {
            (
                ModelStatus::Missing,
                "No .onnx model found in models/. Click 'Model...' to select birefnet.onnx."
                    .to_string(),
            )
        };

        Self {
            worker,
            mode: AppMode::Single,
            compute_pref,
            model_path: default_model,
            model_status,
            decontaminate: true,
            output_format: OutputFormat::Png,
            single_busy: false,
            single_pending_path: None,
            single_result: None,
            single_error: None,
            backdrop: PreviewBackdrop::Checkerboard,
            split_ratio: 0.5,
            zoom: None,
            pan: Vec2::ZERO,
            batch_items: Vec::new(),
            batch_output_dir: None,
            batch_include_subfolders: true,
            batch_running: false,
            batch_summary: None,
            status_banner,
        }
    }

    fn drain_worker_events(&mut self, ctx: &egui::Context) {
        for event in self.worker.poll_events() {
            match event {
                WorkerEvent::ModelLoading { path } => {
                    self.model_status = ModelStatus::Loading(path.clone());
                    self.status_banner = format!("Loading model '{}'...", path.display());
                }
                WorkerEvent::ModelReady {
                    path,
                    active_provider,
                    fallback_note,
                    input_size,
                } => {
                    self.model_status = ModelStatus::Ready {
                        path: path.clone(),
                        provider: active_provider,
                        fallback_note: fallback_note.clone(),
                        input_size,
                    };
                    self.status_banner = if let Some(ref note) = fallback_note {
                        note.clone()
                    } else {
                        format!(
                            "Ready ({}, {}x{}): {}",
                            active_provider.badge(),
                            input_size.0,
                            input_size.1,
                            path.file_name().and_then(|s| s.to_str()).unwrap_or("model")
                        )
                    };

                    if !self.single_busy
                        && let Some(pending) = self.single_pending_path.clone()
                        && self.single_result.as_ref().is_none_or(|r| r.path != pending)
                    {
                        self.trigger_single_process(pending);
                    }
                }
                WorkerEvent::ModelError { path, message } => {
                    self.model_status = ModelStatus::Error(message.clone());
                    self.status_banner = format!("Failed to load '{}': {message}", path.display());
                }
                WorkerEvent::SingleStarted { path } => {
                    self.single_busy = true;
                    self.single_error = None;
                    self.status_banner = format!("Removing background: {}...", file_name_str(&path));
                }
                WorkerEvent::SingleCompleted {
                    path,
                    original,
                    cutout,
                    matte,
                    elapsed_secs,
                    active_provider,
                    fallback_note,
                } => {
                    self.single_busy = false;
                    self.single_pending_path = None;
                    self.single_error = None;
                    self.update_provider_state(active_provider, fallback_note.clone());

                    let orig_tex = rgba_to_texture(ctx, "orig_photo", &original);
                    let cutout_tex = rgba_to_texture(ctx, "cutout_photo", &cutout);

                    self.single_result = Some(SinglePhotoState {
                        path: path.clone(),
                        original,
                        cutout,
                        matte,
                        orig_tex,
                        cutout_tex,
                        elapsed_secs,
                        last_saved_path: None,
                    });
                    self.zoom = None;
                    self.pan = Vec2::ZERO;
                    self.status_banner = format!(
                        "Done in {:.2}s on {} — {}",
                        elapsed_secs,
                        active_provider.badge(),
                        file_name_str(&path)
                    );
                }
                WorkerEvent::SingleError {
                    path,
                    message,
                    canceled,
                } => {
                    self.single_busy = false;
                    self.single_pending_path = None;
                    if !canceled {
                        self.single_error = Some(message.clone());
                    }
                    self.status_banner = format!("{}: {message}", file_name_str(&path));
                }
                WorkerEvent::BatchStarted { total } => {
                    self.batch_running = true;
                    self.batch_summary = None;
                    self.status_banner = format!("Batch started: {total} photos queued...");
                }
                WorkerEvent::BatchItemStarted { index } => {
                    let total = self.batch_items.len();
                    if let Some(item) = self.batch_items.get_mut(index) {
                        item.status = BatchItemStatus::Processing;
                        self.status_banner = format!(
                            "Batch [{}/{}]: {}",
                            index + 1,
                            total,
                            file_name_str(&item.input_path)
                        );
                    }
                }
                WorkerEvent::BatchItemDone {
                    index,
                    output_path,
                    elapsed_secs,
                    active_provider,
                    fallback_note,
                } => {
                    self.update_provider_state(active_provider, fallback_note);
                    if let Some(item) = self.batch_items.get_mut(index) {
                        item.status = BatchItemStatus::Done {
                            output_path,
                            elapsed_ms: (elapsed_secs * 1000.0).round() as u64,
                        };
                    }
                }
                WorkerEvent::BatchItemFailed { index, message } => {
                    if let Some(item) = self.batch_items.get_mut(index) {
                        item.status = BatchItemStatus::Failed(message);
                    }
                }
                WorkerEvent::BatchFinished {
                    succeeded,
                    failed,
                    canceled,
                } => {
                    self.batch_running = false;
                    let summary = if canceled {
                        format!("Batch canceled — {succeeded} saved, {failed} skipped/failed.")
                    } else if failed > 0 {
                        format!("Batch complete — {succeeded} saved, {failed} skipped/failed.")
                    } else {
                        format!("Batch complete — all {succeeded} photos saved.")
                    };
                    self.batch_summary = Some(summary.clone());
                    self.status_banner = summary;
                }
            }
        }
    }

    fn update_provider_state(&mut self, provider: ActiveProvider, fallback_note: Option<String>) {
        if let ModelStatus::Ready {
            provider: ref mut p,
            fallback_note: ref mut note,
            ..
        } = self.model_status
        {
            *p = provider;
            if fallback_note.is_some() {
                *note = fallback_note;
            }
        }
    }

    fn trigger_single_process(&mut self, path: PathBuf) {
        self.single_pending_path = Some(path.clone());
        self.single_error = None;
        if matches!(self.model_status, ModelStatus::Ready { .. }) {
            self.worker.send(WorkerCommand::ProcessSingle {
                path,
                decontaminate: self.decontaminate,
            });
        } else if matches!(self.model_status, ModelStatus::Missing | ModelStatus::Error(_)) {
            self.status_banner =
                "Select a local BiRefNet .onnx model first to process this photo.".to_string();
        }
    }

    fn reapply_decontamination(&mut self, ctx: &egui::Context) {
        if let Some(ref mut state) = self.single_result {
            state.cutout = apply_cutout(&state.original, &state.matte, self.decontaminate);
            state.cutout_tex = rgba_to_texture(ctx, "cutout_photo", &state.cutout);
            state.last_saved_path = None;
        }
    }

    fn reload_model(&mut self, path: PathBuf) {
        self.model_path = Some(path.clone());
        self.worker.send(WorkerCommand::LoadModel {
            path,
            preference: self.compute_pref,
        });
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if dropped.is_empty() {
            return;
        }

        let paths: Vec<PathBuf> = dropped
            .into_iter()
            .map(|d| d.path().to_path_buf())
            .filter(|p| !p.as_os_str().is_empty())
            .collect();
        if paths.is_empty() {
            return;
        }

        let any_dir = paths.iter().any(|p| p.is_dir());
        if self.mode == AppMode::Single && paths.len() == 1 && !any_dir {
            let file = &paths[0];
            if is_supported_image(file) {
                self.trigger_single_process(file.clone());
            } else {
                self.single_error = Some(format!(
                    "Unsupported file type '{}'. Supported: JPG, PNG, WebP, BMP, TIFF.",
                    file.display()
                ));
            }
            return;
        }

        self.mode = AppMode::Batch;
        self.enqueue_paths(&paths);
    }

    fn enqueue_paths(&mut self, inputs: &[PathBuf]) {
        if self.batch_running {
            return;
        }
        let mut seen: HashSet<PathBuf> =
            self.batch_items.iter().map(|it| it.input_path.clone()).collect();
        let mut added = 0_usize;

        for input in inputs {
            if input.is_dir() {
                let mut walker = WalkDir::new(input);
                if !self.batch_include_subfolders {
                    walker = walker.max_depth(1);
                }
                for entry in walker.into_iter().filter_map(|e| e.ok()) {
                    let p = entry.path().to_path_buf();
                    if p.is_file() && is_supported_image(&p) && seen.insert(p.clone()) {
                        self.batch_items.push(BatchItem {
                            input_path: p,
                            status: BatchItemStatus::Queued,
                        });
                        added += 1;
                    }
                }
            } else if input.is_file() && is_supported_image(input) && seen.insert(input.clone()) {
                self.batch_items.push(BatchItem {
                    input_path: input.clone(),
                    status: BatchItemStatus::Queued,
                });
                added += 1;
            }
        }

        if self.batch_output_dir.is_none()
            && let Some(first) = self.batch_items.first()
            && let Some(parent) = first.input_path.parent()
        {
            self.batch_output_dir = Some(parent.join("nobg_output"));
        }

        if added > 0 {
            self.status_banner = format!("Added {added} image(s) to batch queue.");
        }
    }

    fn save_single_quick(&mut self) {
        let Some(ref mut state) = self.single_result else {
            return;
        };
        let parent = state
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let stem = state
            .path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("photo");
        let target = unique_output_path(parent, stem, self.output_format);
        match save_cutout(&state.cutout, &target, self.output_format) {
            Ok(()) => {
                state.last_saved_path = Some(target.clone());
                self.status_banner = format!("Saved cutout: {}", target.display());
            }
            Err(err) => {
                self.single_error = Some(format!("{err:#}"));
                self.status_banner = format!("Save failed: {err:#}");
            }
        }
    }

    fn save_single_as(&mut self) {
        let Some(ref mut state) = self.single_result else {
            return;
        };
        let parent = state.path.parent().unwrap_or_else(|| Path::new("."));
        let stem = state
            .path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("photo");
        let default_name = format!("{stem}_nobg.{}", self.output_format.extension());

        if let Some(chosen) = rfd::FileDialog::new()
            .set_directory(parent)
            .set_file_name(&default_name)
            .add_filter("PNG Transparent Image", &["png"])
            .add_filter("WebP Transparent Image", &["webp"])
            .save_file()
        {
            let fmt = if chosen
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("webp"))
            {
                OutputFormat::WebP
            } else {
                OutputFormat::Png
            };
            match save_cutout(&state.cutout, &chosen, fmt) {
                Ok(()) => {
                    state.last_saved_path = Some(chosen.clone());
                    self.status_banner = format!("Saved cutout: {}", chosen.display());
                }
                Err(err) => {
                    self.single_error = Some(format!("{err:#}"));
                    self.status_banner = format!("Save failed: {err:#}");
                }
            }
        }
    }

    fn render_top_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("top_bar")
            .frame(
                egui::Frame::NONE
                    .fill(Color32::from_rgb(20, 22, 27))
                    .inner_margin(egui::Margin::symmetric(14, 10)),
            )
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.strong(
                        egui::RichText::new("Photo Background Remover")
                            .size(17.0)
                            .color(Color32::WHITE),
                    );
                    ui.label(
                        egui::RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                            .small()
                            .color(Color32::from_rgb(148, 163, 184)),
                    );
                    ui.add_space(10.0);

                    let busy = self.single_busy || self.batch_running;
                    ui.add_enabled_ui(!busy, |ui| {
                        ui.selectable_value(&mut self.mode, AppMode::Single, "Single Photo");
                        ui.selectable_value(&mut self.mode, AppMode::Batch, "Batch Queue");
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(!busy, egui::Button::new("Model..."))
                            .on_hover_text("Select a local BiRefNet .onnx model file")
                            .clicked()
                            && let Some(picked) = rfd::FileDialog::new()
                                .add_filter("ONNX Model", &["onnx"])
                                .pick_file()
                        {
                            self.reload_model(picked);
                        }

                        let mut next_pref = self.compute_pref;
                        ui.add_enabled_ui(!busy, |ui| {
                            egui::ComboBox::from_id_salt("compute_pref_combo")
                                .selected_text(self.compute_pref.label())
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut next_pref,
                                        ComputePreference::AutoAccel,
                                        ComputePreference::AutoAccel.label(),
                                    );
                                    ui.selectable_value(
                                        &mut next_pref,
                                        ComputePreference::CpuOnly,
                                        ComputePreference::CpuOnly.label(),
                                    );
                                });
                        });
                        if next_pref != self.compute_pref {
                            self.compute_pref = next_pref;
                            if let Some(path) = self.model_path.clone() {
                                self.reload_model(path);
                            }
                        }

                        ui.add_space(6.0);
                        match &self.model_status {
                            ModelStatus::Ready {
                                provider,
                                fallback_note,
                                ..
                            } => {
                                let color = match provider {
                                    ActiveProvider::DirectMl | ActiveProvider::CoreMl => {
                                        Color32::from_rgb(74, 222, 128)
                                    }
                                    ActiveProvider::Cpu => Color32::from_rgb(96, 165, 250),
                                };
                                let label = ui.label(
                                    egui::RichText::new(format!("● {}", provider.badge()))
                                        .color(color),
                                );
                                if let Some(note) = fallback_note {
                                    label.on_hover_text(note);
                                }
                            }
                            ModelStatus::Loading(_) => {
                                ui.spinner();
                                ui.label("Loading model...");
                            }
                            ModelStatus::Missing => {
                                ui.label(
                                    egui::RichText::new("● No Model")
                                        .color(Color32::from_rgb(250, 204, 21)),
                                );
                            }
                            ModelStatus::Error(msg) => {
                                ui.label(
                                    egui::RichText::new("● Model Error")
                                        .color(Color32::from_rgb(248, 113, 113)),
                                )
                                .on_hover_text(msg);
                            }
                        }
                    });
                });
            });
    }

    fn render_bottom_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("status_bar")
            .frame(
                egui::Frame::NONE
                    .fill(Color32::from_rgb(18, 20, 24))
                    .inner_margin(egui::Margin::symmetric(14, 7)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(&self.status_banner)
                            .small()
                            .color(Color32::from_rgb(203, 213, 225)),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new("100% Offline • EXIF stripped on export")
                                .small()
                                .color(Color32::from_rgb(148, 163, 184)),
                        );
                    });
                });
            });
    }

    fn render_single_mode(&mut self, ui: &mut egui::Ui) {
        let model_ready = matches!(self.model_status, ModelStatus::Ready { .. });

        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!self.single_busy, egui::Button::new("Open Photo..."))
                .clicked()
                && let Some(picked) = rfd::FileDialog::new()
                    .add_filter(
                        "Photos",
                        &["jpg", "jpeg", "png", "webp", "bmp", "tif", "tiff"],
                    )
                    .pick_file()
            {
                self.trigger_single_process(picked);
            }

            if let Some(ref state) = self.single_result {
                let path_clone = state.path.clone();
                if ui
                    .add_enabled(
                        model_ready && !self.single_busy,
                        egui::Button::new("Re-process"),
                    )
                    .clicked()
                {
                    self.trigger_single_process(path_clone);
                }
            }

            ui.separator();

            let mut decontam = self.decontaminate;
            if ui
                .checkbox(&mut decontam, "Edge Color Cleanup")
                .on_hover_text(
                    "Removes background color halo along fine hair and translucent edges",
                )
                .changed()
            {
                self.decontaminate = decontam;
                let ctx = ui.ctx().clone();
                self.reapply_decontamination(&ctx);
            }

            egui::ComboBox::from_id_salt("backdrop_combo")
                .selected_text(format!("Preview: {}", self.backdrop.label()))
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut self.backdrop,
                        PreviewBackdrop::Checkerboard,
                        PreviewBackdrop::Checkerboard.label(),
                    );
                    ui.selectable_value(
                        &mut self.backdrop,
                        PreviewBackdrop::Dark,
                        PreviewBackdrop::Dark.label(),
                    );
                    ui.selectable_value(
                        &mut self.backdrop,
                        PreviewBackdrop::Light,
                        PreviewBackdrop::Light.label(),
                    );
                });

            if self.single_result.is_some() {
                ui.separator();
                if ui.button("Fit").clicked() {
                    self.zoom = None;
                    self.pan = Vec2::ZERO;
                }
                if ui.button("100%").clicked() {
                    self.zoom = Some(1.0);
                    self.pan = Vec2::ZERO;
                }
                if ui.button("−").clicked() {
                    let cur = self.zoom.unwrap_or(1.0);
                    self.zoom = Some((cur * 0.8).clamp(0.1, 12.0));
                }
                if ui.button("+").clicked() {
                    let cur = self.zoom.unwrap_or(1.0);
                    self.zoom = Some((cur * 1.25).clamp(0.1, 12.0));
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let has_result = self.single_result.is_some() && !self.single_busy;
                if ui
                    .add_enabled(has_result, egui::Button::new("Save As..."))
                    .clicked()
                {
                    self.save_single_as();
                }

                let save_btn = egui::Button::new(
                    egui::RichText::new("Save Cutout").color(Color32::WHITE),
                )
                .fill(Color32::from_rgb(37, 99, 235));
                if ui.add_enabled(has_result, save_btn).clicked() {
                    self.save_single_quick();
                }

                egui::ComboBox::from_id_salt("single_fmt_combo")
                    .selected_text(self.output_format.extension().to_uppercase())
                    .width(72.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.output_format,
                            OutputFormat::Png,
                            OutputFormat::Png.label(),
                        );
                        ui.selectable_value(
                            &mut self.output_format,
                            OutputFormat::WebP,
                            OutputFormat::WebP.label(),
                        );
                    });

                if let Some(ref saved) = self
                    .single_result
                    .as_ref()
                    .and_then(|s| s.last_saved_path.clone())
                    && ui.button("Reveal File").clicked()
                {
                    reveal_in_explorer(saved);
                }
            });
        });

        ui.add_space(6.0);

        if let Some(ref err) = self.single_error {
            egui::Frame::NONE
                .fill(Color32::from_rgb(69, 26, 26))
                .stroke(Stroke::new(1.0, Color32::from_rgb(220, 38, 38)))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.colored_label(Color32::from_rgb(254, 202, 202), err);
                });
            ui.add_space(6.0);
        }

        let canvas_rect = ui.available_rect_before_wrap();
        if self.single_result.is_none() && !self.single_busy {
            self.render_single_dropzone(ui, canvas_rect);
        } else {
            self.render_split_inspector(ui, canvas_rect);
        }
    }

    fn render_single_dropzone(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let is_hovering_drop = ui.ctx().input(|i| !i.raw.hovered_files.is_empty());
        let border_color = if is_hovering_drop {
            Color32::from_rgb(59, 130, 246)
        } else {
            Color32::from_rgb(55, 65, 81)
        };
        let fill_color = if is_hovering_drop {
            Color32::from_rgb(24, 34, 52)
        } else {
            Color32::from_rgb(22, 25, 31)
        };

        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::same(10), fill_color);
        painter.rect_stroke(
            rect.shrink(1.0),
            CornerRadius::same(10),
            Stroke::new(1.5, border_color),
            egui::StrokeKind::Inside,
        );

        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::centered_and_justified(egui::Direction::TopDown)),
        );
        child.vertical_centered(|ui| {
            ui.add_space((rect.height() * 0.34).max(20.0));
            ui.label(
                egui::RichText::new("Drop a photo here to remove its background")
                    .size(20.0)
                    .color(Color32::WHITE),
            );
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new("Supports JPG, PNG, WebP, BMP, TIFF — 100% on-device & offline")
                    .color(Color32::from_rgb(148, 163, 184)),
            );
            ui.add_space(16.0);
            if ui
                .button(egui::RichText::new("Choose Photo...").size(15.0))
                .clicked()
                && let Some(picked) = rfd::FileDialog::new()
                    .add_filter(
                        "Photos",
                        &["jpg", "jpeg", "png", "webp", "bmp", "tif", "tiff"],
                    )
                    .pick_file()
            {
                self.trigger_single_process(picked);
            }
        });
    }

    fn render_split_inspector(&mut self, ui: &mut egui::Ui, canvas_rect: Rect) {
        let response = ui.interact(
            canvas_rect,
            ui.scope_id().with("split_canvas"),
            Sense::click_and_drag(),
        );

        let painter = ui.painter_at(canvas_rect);
        painter.rect_filled(canvas_rect, CornerRadius::same(8), Color32::from_rgb(15, 17, 21));

        if let Some(ref state) = self.single_result {
            let (iw, ih) = state.original.dimensions();
            let img_size = vec2(iw as f32, ih as f32);
            let padding = 24.0;
            let fit_scale = ((canvas_rect.width() - padding) / img_size.x)
                .min((canvas_rect.height() - padding) / img_size.y)
                .clamp(0.05, 8.0);
            let active_zoom = self.zoom.unwrap_or(fit_scale);

            // Handle mouse wheel zoom toward pointer
            if response.hovered() {
                let scroll_y = ui.input(|i| i.smooth_scroll_delta.y);
                if scroll_y.abs() > 0.1 {
                    let factor = (1.0 + scroll_y * 0.002).clamp(0.8, 1.25);
                    let new_zoom = (active_zoom * factor).clamp(0.05, 16.0);
                    if let Some(pointer) = ui.input(|i| i.pointer.hover_pos()) {
                        let center = canvas_rect.center() + self.pan;
                        let rel = (pointer - center) / active_zoom;
                        self.pan = pointer - canvas_rect.center() - rel * new_zoom;
                    }
                    self.zoom = Some(new_zoom);
                }
            }

            if response.double_clicked() {
                self.zoom = None;
                self.pan = Vec2::ZERO;
            }

            let final_zoom = self.zoom.unwrap_or(fit_scale);
            let drawn_size = img_size * final_zoom;
            let img_center = canvas_rect.center() + self.pan;
            let img_rect = Rect::from_center_size(img_center, drawn_size);

            let split_x = canvas_rect.min.x + self.split_ratio * canvas_rect.width();
            let near_divider = response
                .hover_pos()
                .is_some_and(|p| (p.x - split_x).abs() <= 14.0);

            let dragging_divider_id = ui.scope_id().with("dragging_divider");
            let mut dragging_divider: bool = ui
                .data(|d| d.get_temp::<bool>(dragging_divider_id))
                .unwrap_or(false);

            if response.drag_started() {
                dragging_divider = near_divider;
                ui.data_mut(|d| d.insert_temp(dragging_divider_id, dragging_divider));
            }
            if response.drag_stopped() {
                dragging_divider = false;
                ui.data_mut(|d| d.insert_temp(dragging_divider_id, false));
            }

            if response.dragged() {
                if dragging_divider {
                    if let Some(pos) = response.interact_pointer_pos() {
                        self.split_ratio = ((pos.x - canvas_rect.min.x) / canvas_rect.width())
                            .clamp(0.02, 0.98);
                    }
                } else {
                    self.pan += response.drag_delta();
                }
            }

            if near_divider || dragging_divider {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            } else if response.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            }

            let split_x = canvas_rect.min.x + self.split_ratio * canvas_rect.width();
            let left_clip = Rect::from_min_max(canvas_rect.min, pos2(split_x, canvas_rect.max.y));
            let right_clip = Rect::from_min_max(pos2(split_x, canvas_rect.min.y), canvas_rect.max);
            let full_uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));

            // Left: Original photo
            painter.with_clip_rect(left_clip).image(
                state.orig_tex.id(),
                img_rect,
                full_uv,
                Color32::WHITE,
            );

            // Right: Backdrop + Cutout
            let visible_right_img = right_clip.intersect(img_rect);
            if visible_right_img.is_positive() {
                draw_backdrop(&painter.with_clip_rect(visible_right_img), visible_right_img, self.backdrop);
            }
            painter.with_clip_rect(right_clip).image(
                state.cutout_tex.id(),
                img_rect,
                full_uv,
                Color32::WHITE,
            );

            // Crisp frame around image and vertical split handle
            painter.rect_stroke(
                img_rect,
                CornerRadius::ZERO,
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 45)),
                egui::StrokeKind::Outside,
            );

            painter.line_segment(
                [
                    pos2(split_x, canvas_rect.min.y),
                    pos2(split_x, canvas_rect.max.y),
                ],
                Stroke::new(2.0, Color32::from_rgba_unmultiplied(255, 255, 255, 220)),
            );
            let handle_center = pos2(split_x, canvas_rect.center().y);
            painter.circle_filled(handle_center, 13.0, Color32::from_rgb(37, 99, 235));
            painter.circle_stroke(handle_center, 13.0, Stroke::new(2.0, Color32::WHITE));
            painter.text(
                handle_center,
                egui::Align2::CENTER_CENTER,
                "↔",
                egui::FontId::proportional(13.0),
                Color32::WHITE,
            );

            // Corner badges
            draw_pill(&painter, pos2(canvas_rect.min.x + 12.0, canvas_rect.min.y + 12.0), "Before");
            draw_pill_wide(
                &painter,
                pos2(canvas_rect.max.x - 168.0, canvas_rect.min.y + 12.0),
                &format!("After ({iw}×{ih} • {:.2}s)", state.elapsed_secs),
            );
        }

        if self.single_busy {
            painter.rect_filled(
                canvas_rect,
                CornerRadius::same(8),
                Color32::from_rgba_unmultiplied(10, 12, 16, 175),
            );
            let overlay_rect = Rect::from_center_size(canvas_rect.center(), vec2(300.0, 120.0));
            let mut overlay_ui = ui.new_child(egui::UiBuilder::new().max_rect(overlay_rect));
            overlay_ui.vertical_centered(|ui| {
                ui.add_space(16.0);
                ui.spinner();
                ui.add_space(10.0);
                ui.label(
                    egui::RichText::new("Removing background on-device...")
                        .size(15.0)
                        .color(Color32::WHITE),
                );
                ui.add_space(10.0);
                if ui.button("Cancel").clicked() {
                    self.worker.request_cancel();
                }
            });
        }
    }

    fn render_batch_mode(&mut self, ui: &mut egui::Ui) {
        let model_ready = matches!(self.model_status, ModelStatus::Ready { .. });

        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(!self.batch_running, |ui| {
                if ui.button("Add Files...").clicked()
                    && let Some(files) = rfd::FileDialog::new()
                        .add_filter(
                            "Photos",
                            &["jpg", "jpeg", "png", "webp", "bmp", "tif", "tiff"],
                        )
                        .pick_files()
                {
                    self.enqueue_paths(&files);
                }

                if ui.button("Add Folder...").clicked()
                    && let Some(folder) = rfd::FileDialog::new().pick_folder()
                {
                    self.enqueue_paths(&[folder]);
                }

                ui.checkbox(&mut self.batch_include_subfolders, "Include subfolders");

                if ui.button("Clear Queue").clicked() {
                    self.batch_items.clear();
                    self.batch_summary = None;
                }
            });
        });

        ui.add_space(6.0);

        ui.horizontal_wrapped(|ui| {
            let out_label = self
                .batch_output_dir
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "Not selected".to_string());
            ui.label("Output folder:");
            ui.label(
                egui::RichText::new(out_label).color(Color32::from_rgb(147, 197, 253)),
            );

            if ui
                .add_enabled(!self.batch_running, egui::Button::new("Choose Folder..."))
                .clicked()
                && let Some(folder) = rfd::FileDialog::new().pick_folder()
            {
                self.batch_output_dir = Some(folder);
            }

            if let Some(ref out_dir) = self.batch_output_dir
                && out_dir.exists()
                && ui.button("Open Output Folder").clicked()
            {
                open_folder(out_dir);
            }
        });

        ui.add_space(6.0);

        ui.horizontal(|ui| {
            ui.add_enabled_ui(!self.batch_running, |ui| {
                egui::ComboBox::from_id_salt("batch_fmt_combo")
                    .selected_text(self.output_format.label())
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.output_format,
                            OutputFormat::Png,
                            OutputFormat::Png.label(),
                        );
                        ui.selectable_value(
                            &mut self.output_format,
                            OutputFormat::WebP,
                            OutputFormat::WebP.label(),
                        );
                    });

                ui.checkbox(&mut self.decontaminate, "Edge Color Cleanup");
            });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.batch_running {
                    let cancel_btn = egui::Button::new(
                        egui::RichText::new("Cancel Batch").color(Color32::WHITE),
                    )
                    .fill(Color32::from_rgb(185, 28, 28));
                    if ui.add(cancel_btn).clicked() {
                        self.worker.request_cancel();
                    }
                } else {
                    let can_start = model_ready
                        && !self.batch_items.is_empty()
                        && self.batch_output_dir.is_some();
                    let start_btn = egui::Button::new(
                        egui::RichText::new(format!("Start Batch ({})", self.batch_items.len()))
                            .color(Color32::WHITE),
                    )
                    .fill(Color32::from_rgb(37, 99, 235));
                    if ui.add_enabled(can_start, start_btn).clicked()
                        && let Some(out_dir) = self.batch_output_dir.clone()
                    {
                        for item in &mut self.batch_items {
                            item.status = BatchItemStatus::Queued;
                        }
                        let jobs: Vec<PathBuf> = self
                            .batch_items
                            .iter()
                            .map(|it| it.input_path.clone())
                            .collect();
                        self.worker.send(WorkerCommand::RunBatch {
                            jobs,
                            output_dir: out_dir,
                            format: self.output_format,
                            decontaminate: self.decontaminate,
                        });
                    }
                }
            });
        });

        ui.add_space(8.0);

        let total = self.batch_items.len();
        if total > 0 {
            let done_count = self
                .batch_items
                .iter()
                .filter(|it| matches!(it.status, BatchItemStatus::Done { .. }))
                .count();
            let failed_count = self
                .batch_items
                .iter()
                .filter(|it| matches!(it.status, BatchItemStatus::Failed(_)))
                .count();
            let completed = done_count + failed_count;
            let progress = completed as f32 / total as f32;
            ui.add(
                egui::ProgressBar::new(progress)
                    .text(format!("{completed} / {total} processed ({done_count} saved, {failed_count} failed)")),
            );
            ui.add_space(6.0);
        }

        if let Some(ref summary) = self.batch_summary {
            ui.label(egui::RichText::new(summary).color(Color32::from_rgb(134, 239, 172)));
            ui.add_space(4.0);
        }

        let mut remove_idx: Option<usize> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.batch_items.is_empty() {
                    ui.add_space(40.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            egui::RichText::new("Drop multiple photos or folders here")
                                .size(17.0)
                                .color(Color32::WHITE),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new(
                                "Collisions auto-number (_nobg_1.png); unreadable files are skipped with a summary.",
                            )
                            .color(Color32::from_rgb(148, 163, 184)),
                        );
                    });
                    return;
                }

                for (idx, item) in self.batch_items.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let name = file_name_str(&item.input_path);
                        ui.label(egui::RichText::new(name).strong());
                        match &item.status {
                            BatchItemStatus::Queued => {
                                ui.label(
                                    egui::RichText::new("Queued")
                                        .color(Color32::from_rgb(148, 163, 184)),
                                );
                            }
                            BatchItemStatus::Processing => {
                                ui.spinner();
                                ui.label(
                                    egui::RichText::new("Processing...")
                                        .color(Color32::from_rgb(96, 165, 250)),
                                );
                            }
                            BatchItemStatus::Done {
                                output_path,
                                elapsed_ms,
                            } => {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "Saved ({elapsed_ms} ms) -> {}",
                                        file_name_str(output_path)
                                    ))
                                    .color(Color32::from_rgb(74, 222, 128)),
                                );
                            }
                            BatchItemStatus::Failed(reason) => {
                                ui.label(
                                    egui::RichText::new(format!("Failed: {reason}"))
                                        .color(Color32::from_rgb(248, 113, 113)),
                                );
                            }
                        }

                        if !self.batch_running {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.small_button("✕").clicked() {
                                        remove_idx = Some(idx);
                                    }
                                },
                            );
                        }
                    });
                    ui.separator();
                }
            });

        if let Some(idx) = remove_idx {
            self.batch_items.remove(idx);
        }
    }
}

impl eframe::App for BgRemoverApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.drain_worker_events(&ctx);
        self.handle_dropped_files(&ctx);

        self.render_top_bar(ui);
        self.render_bottom_bar(ui);

        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(Color32::from_rgb(14, 16, 20))
                    .inner_margin(egui::Margin::same(12)),
            )
            .show(ui, |ui| match self.mode {
                AppMode::Single => self.render_single_mode(ui),
                AppMode::Batch => self.render_batch_mode(ui),
            });
    }
}

fn configure_visuals(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = Color32::from_rgb(14, 16, 20);
    visuals.window_fill = Color32::from_rgb(20, 22, 27);
    ctx.set_visuals_of(egui::Theme::Dark, visuals);
}

fn rgba_to_texture(ctx: &egui::Context, name: &str, rgba: &RgbaImage) -> TextureHandle {
    let size = [rgba.width() as usize, rgba.height() as usize];
    let color_image = ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
    ctx.load_texture(name, color_image, TextureOptions::LINEAR)
}

fn draw_backdrop(painter: &egui::Painter, rect: Rect, backdrop: PreviewBackdrop) {
    match backdrop {
        PreviewBackdrop::Dark => {
            painter.rect_filled(rect, CornerRadius::ZERO, Color32::from_rgb(24, 24, 27));
        }
        PreviewBackdrop::Light => {
            painter.rect_filled(rect, CornerRadius::ZERO, Color32::from_rgb(244, 244, 245));
        }
        PreviewBackdrop::Checkerboard => {
            let light = Color32::from_rgb(205, 209, 216);
            let dark = Color32::from_rgb(154, 160, 170);
            painter.rect_filled(rect, CornerRadius::ZERO, light);
            let tile = 14.0_f32;
            let cols = (rect.width() / tile).ceil() as i32;
            let rows = (rect.height() / tile).ceil() as i32;
            for r in 0..rows {
                for c in 0..cols {
                    if (r + c) % 2 == 1 {
                        let min = pos2(rect.min.x + c as f32 * tile, rect.min.y + r as f32 * tile);
                        let cell = Rect::from_min_size(min, Vec2::splat(tile));
                        painter.rect_filled(cell, CornerRadius::ZERO, dark);
                    }
                }
            }
        }
    }
}

fn draw_pill(painter: &egui::Painter, pos: Pos2, label: &str) {
    draw_pill_sized(painter, pos, label, 96.0);
}

fn draw_pill_wide(painter: &egui::Painter, pos: Pos2, label: &str) {
    draw_pill_sized(painter, pos, label, 156.0);
}

fn draw_pill_sized(painter: &egui::Painter, pos: Pos2, label: &str, width: f32) {
    let pill = Rect::from_min_size(pos, vec2(width, 22.0));
    painter.rect_filled(
        pill,
        CornerRadius::same(11),
        Color32::from_rgba_unmultiplied(15, 17, 21, 195),
    );
    painter.text(
        pill.center(),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(12.0),
        Color32::WHITE,
    );
}

fn file_name_str(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| path.display().to_string())
}

fn reveal_in_explorer(file: &Path) {
    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("explorer")
            .arg(format!("/select,{}", file.display()))
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg("-R").arg(file).spawn();
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Some(parent) = file.parent() {
            let _ = Command::new("xdg-open").arg(parent).spawn();
        }
    }
}

fn open_folder(dir: &Path) {
    #[cfg(target_os = "windows")]
    let _ = Command::new("explorer").arg(dir).spawn();
    #[cfg(target_os = "macos")]
    let _ = Command::new("open").arg(dir).spawn();
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let _ = Command::new("xdg-open").arg(dir).spawn();
}
