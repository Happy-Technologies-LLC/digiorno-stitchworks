//! Application chrome: top bar, status bar, drag-and-drop overlay, keyboard shortcuts,
//! stitch playback simulation, and in-app update checks.

use super::{
    Designer1App, InspectorTab, TOOLBAR_ICON_SIZE, icon_text, recent_path_label,
};
use crate::density::DENSITY_WARNING_PER_MM2;
use crate::disk::MAX_DISK_DESIGNS;
use crate::formats::EmbroideryFormat;
use crate::gui_theme::{Density, StudioTheme, hud_frame};
use crate::shv::color_stop_boundaries;
use crate::svg::is_svg_path;
use crate::updater::{self, PreparedUpdate, UpdateInfo};
use eframe::egui;
use egui::{Color32, CornerRadius, Key, Margin, Stroke, StrokeKind};
use egui_phosphor::regular as icons;
use std::path::Path;
use std::sync::mpsc;
use std::time::Instant;

pub(super) enum UpdateMessage {
    Checked(Result<Option<UpdateInfo>, String>),
    Prepared(Result<PreparedUpdate, String>),
}

#[derive(Default)]
pub(super) enum UpdateState {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(UpdateInfo),
    Downloading,
    Error(String),
}

impl Designer1App {

    pub(super) fn show_update_section(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new("App updates")
            .default_open(true)
            .show(ui, |ui| {
                ui.label(format!("Installed version: {}", env!("CARGO_PKG_VERSION")));
                let busy = matches!(
                    self.update_state,
                    UpdateState::Checking | UpdateState::Downloading
                );
                if ui
                    .add_enabled(!busy, egui::Button::new("Check for Updates"))
                    .clicked()
                {
                    self.start_update_check(ui.ctx());
                }
                match &self.update_state {
                    UpdateState::Idle => {}
                    UpdateState::Checking => {
                        ui.label("Checking for updates…");
                    }
                    UpdateState::UpToDate => {
                        ui.label("Up to date");
                    }
                    UpdateState::Downloading => {
                        ui.label("Downloading and verifying update…");
                    }
                    UpdateState::Error(error) => {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(error).color(ui.visuals().error_fg_color),
                            )
                            .selectable(true),
                        );
                    }
                    UpdateState::Available(info) => {
                        ui.label(format!("Version {} is available.", info.version));
                        if !info.notes.trim().is_empty() {
                            egui::CollapsingHeader::new("Release notes").show(ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .max_height(150.0)
                                    .show(ui, |ui| {
                                        ui.add(egui::Label::new(&info.notes).selectable(true));
                                    });
                            });
                        }
                        ui.label("Installing will close and restart the app.");
                        let update = info.clone();
                        if ui.button("Download and Install").clicked() {
                            self.start_update_download(update, ui.ctx());
                        }
                    }
                }
            });
    }

    pub(super) fn start_update_check(&mut self, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        self.update_rx = Some(rx);
        self.update_state = UpdateState::Checking;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = updater::check().map_err(|err| format!("{err:#}"));
            let _ = tx.send(UpdateMessage::Checked(result));
            ctx.request_repaint();
        });
    }

    pub(super) fn start_update_download(&mut self, info: UpdateInfo, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        self.update_rx = Some(rx);
        self.update_state = UpdateState::Downloading;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = updater::prepare(&info).map_err(|err| format!("{err:#}"));
            let _ = tx.send(UpdateMessage::Prepared(result));
            ctx.request_repaint();
        });
    }

    pub(super) fn poll_app_update(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.update_rx.as_ref() else {
            return;
        };
        let message = match rx.try_recv() {
            Ok(message) => message,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.update_rx = None;
                self.update_state =
                    UpdateState::Error("The update task stopped unexpectedly.".to_owned());
                return;
            }
        };
        self.update_rx = None;
        match message {
            UpdateMessage::Checked(Ok(Some(info))) => {
                self.update_state = UpdateState::Available(info)
            }
            UpdateMessage::Checked(Ok(None)) => self.update_state = UpdateState::UpToDate,
            UpdateMessage::Checked(Err(error)) | UpdateMessage::Prepared(Err(error)) => {
                self.update_state = UpdateState::Error(error)
            }
            UpdateMessage::Prepared(Ok(update)) => match updater::launch_helper(update) {
                Ok(child) => {
                    self.update_helper = Some(child);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Err(err) => self.update_state = UpdateState::Error(format!("{err:#}")),
            },
        }
    }

    pub(super) fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        let Some(path) = dropped.into_iter().find_map(|file| file.path) else {
            return;
        };
        self.open_path(path);
    }

    pub(super) fn show_drop_overlay(&self, ctx: &egui::Context, theme: &StudioTheme) {
        let hovered = ctx.input(|i| i.raw.hovered_files.clone());
        if hovered.is_empty() {
            return;
        }
        let screen = ctx.content_rect();
        egui::Area::new(egui::Id::new("drop_overlay"))
            .order(egui::Order::Foreground)
            .interactable(false)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                ui.set_min_size(screen.size());
                let painter = ui.painter();
                painter.rect_filled(
                    screen,
                    0.0,
                    Color32::from_black_alpha(if theme.dark_mode { 140 } else { 100 }),
                );
                painter.rect_stroke(
                    screen.shrink(14.0),
                    CornerRadius::same(12),
                    Stroke::new(2.5, theme.accent_fill),
                    StrokeKind::Inside,
                );
                ui.centered_and_justified(|ui| {
                    hud_frame(theme, 12, Margin::same(20)).show(ui, |ui| {
                        ui.vertical_centered(|ui| {
                            ui.label(icon_text(icons::FOLDER_OPEN, 28.0).color(theme.accent_text));
                            ui.add_space(6.0);
                            ui.heading("Drop to open");
                            ui.label(
                                egui::RichText::new(
                                    "Supports .svg, .json, .shv, .pes, .dst, .vp3, .jef, .exp, .img, or a disk folder",
                                )
                                .weak(),
                            );
                            let names = hovered
                                .iter()
                                .filter_map(|f| f.path.as_ref())
                                .filter_map(|p| p.file_name())
                                .map(|n| n.to_string_lossy().to_string())
                                .take(3)
                                .collect::<Vec<_>>();
                            if !names.is_empty() {
                                ui.add_space(4.0);
                                ui.label(
                                    egui::RichText::new(names.join(", "))
                                        .monospace()
                                        .color(theme.accent_text),
                                );
                            }
                        });
                    });
                });
            });
    }

    pub(super) fn handle_keyboard_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            if self.show_shortcuts_window {
                self.show_shortcuts_window = false;
            } else if self.solo_thread.is_some() {
                self.solo_thread = None;
            } else if self.selected_svg_element.is_some() {
                self.selected_svg_element = None;
            }
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Questionmark) || (i.modifiers.shift && i.key_pressed(Key::Slash))) {
            self.show_shortcuts_window = !self.show_shortcuts_window;
            return;
        }
        // Stitcher Undo / Redo (Ctrl+Z / Ctrl+Shift+Z / Ctrl+Y)
        if self.svg_report.is_some() {
            let redo = ctx.input(|i| {
                i.modifiers.command
                    && if i.modifiers.shift {
                        i.key_pressed(Key::Z)
                    } else {
                        i.key_pressed(Key::Y)
                    }
            });
            let undo = ctx.input(|i| {
                i.modifiers.command && !i.modifiers.shift && i.key_pressed(Key::Z)
            });
            if redo {
                self.redo_svg_recipe();
                return;
            }
            if undo {
                self.undo_svg_recipe();
                return;
            }
        }
        let refresh_pressed = (self.disk_root.is_some() || self.input_path.is_some())
            && ctx.input(|i| {
                i.key_pressed(Key::F5) || (i.modifiers.command && i.key_pressed(Key::R))
            });
        if refresh_pressed {
            self.rebuild_current();
            return;
        }
        if !self.disk_designs.is_empty() {
            let slot_keys = [
                Key::Num1,
                Key::Num2,
                Key::Num3,
                Key::Num4,
                Key::Num5,
                Key::Num6,
            ];
            let first = self.viewed_menu_range().start;
            for (offset, key) in slot_keys.into_iter().enumerate() {
                let idx = first + offset;
                if idx < self.disk_designs.len()
                    && ctx.input(|i| i.key_pressed(key) && i.modifiers.is_none())
                {
                    self.select_disk_design(idx);
                    return;
                }
            }
        }
        if self.design.is_some() {
            if ctx.input(|i| i.key_pressed(Key::Space) && i.modifiers.is_none()) {
                self.toggle_stitch_playback();
            }
            if ctx.input(|i| i.key_pressed(Key::Home)) {
                self.set_visible_stitches_manual(0);
            }
            if ctx.input(|i| i.key_pressed(Key::End)) {
                self.set_visible_stitches_manual(self.stitch_steps.len());
            }
            if ctx.input(|i| i.key_pressed(Key::V) && i.modifiers.is_none()) {
                self.embroidery.enabled = !self.embroidery.enabled;
            }
            if ctx.input(|i| i.key_pressed(Key::G) && i.modifiers.is_none()) {
                self.embroidery.enabled = false;
                self.path_view.show_cm_grid = !self.path_view.show_cm_grid;
            }
            if ctx.input(|i| i.key_pressed(Key::J) && i.modifiers.is_none()) {
                if self.embroidery.enabled {
                    self.embroidery.toggle_travel();
                } else {
                    self.path_view.show_jumps = !self.path_view.show_jumps;
                }
            }
            if ctx.input(|i| i.key_pressed(Key::U) && i.modifiers.is_none()) {
                self.path_view.show_guides = !self.path_view.show_guides;
            }
            if ctx.input(|i| i.key_pressed(Key::H) && i.modifiers.is_none()) {
                self.embroidery.enabled = false;
                self.path_view.color_mode = self.path_view.color_mode.next();
            }
            if ctx.input(|i| i.key_pressed(Key::F) && i.modifiers.is_none()) {
                if self.embroidery.enabled {
                    self.embroidery.fit();
                } else {
                    self.path_view.fit();
                }
            }
            if !self.embroidery.enabled {
                if ctx.input(|i| i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals)) {
                    self.path_view.zoom = (self.path_view.zoom * 1.25).clamp(0.1, 20.0);
                }
                if ctx.input(|i| i.key_pressed(Key::Minus)) {
                    self.path_view.zoom = (self.path_view.zoom / 1.25).clamp(0.1, 20.0);
                }
            }
            let step_mag = if ctx.input(|i| i.modifiers.shift) {
                10isize
            } else {
                1isize
            };
            if ctx.input(|i| i.key_pressed(Key::ArrowLeft)) {
                self.step_visible_stitches(-step_mag);
            }
            if ctx.input(|i| i.key_pressed(Key::ArrowRight)) {
                self.step_visible_stitches(step_mag);
            }
            if ctx.input(|i| i.key_pressed(Key::OpenBracket) && i.modifiers.is_none()) {
                self.jump_to_adjacent_stop(-1);
            }
            if ctx.input(|i| i.key_pressed(Key::CloseBracket) && i.modifiers.is_none()) {
                self.jump_to_adjacent_stop(1);
            }
        }
    }

    pub(super) fn set_visible_stitches_manual(&mut self, target: usize) {
        let total = self.stitch_steps.len();
        self.visible_stitches = target.min(total);
        self.play_stitch_cursor = self.visible_stitches as f64;
        self.stitch_scrub_pct = if total > 0 {
            100.0 * self.visible_stitches as f64 / total as f64
        } else {
            100.0
        };
        self.stitch_playing = false;
        self.last_play_tick = None;
    }

    pub(super) fn step_visible_stitches(&mut self, delta: isize) {
        let total = self.stitch_steps.len() as isize;
        let next = (self.visible_stitches as isize + delta).clamp(0, total) as usize;
        self.set_visible_stitches_manual(next);
    }

    pub(super) fn jump_to_adjacent_stop(&mut self, dir: isize) {
        let boundaries = color_stop_boundaries(&self.stitch_steps);
        if boundaries.is_empty() {
            return;
        }
        let target = if dir < 0 {
            boundaries
                .iter()
                .rev()
                .find(|b| b.start_step < self.visible_stitches)
                .map_or(0, |b| b.start_step)
        } else {
            boundaries
                .iter()
                .find(|b| b.start_step > self.visible_stitches)
                .map_or(self.stitch_steps.len(), |b| b.start_step)
        };
        self.set_visible_stitches_manual(target);
    }

    pub(super) fn toggle_stitch_playback(&mut self) {
        if self.stitch_playing {
            self.stitch_playing = false;
            self.last_play_tick = None;
        } else {
            let total = self.stitch_steps.len();
            if total == 0 {
                return;
            }
            if self.visible_stitches >= total {
                self.visible_stitches = 0;
            }
            self.play_stitch_cursor = self.visible_stitches as f64;
            self.stitch_scrub_pct = 100.0 * self.visible_stitches as f64 / total as f64;
            self.stitch_playing = true;
            self.last_play_tick = Some(Instant::now());
        }
    }

    pub(super) fn advance_stitch_playback(&mut self, ctx: &egui::Context) {
        if !self.stitch_playing || self.design.is_none() {
            return;
        }
        let total = self.stitch_steps.len();
        if total == 0 {
            self.stitch_playing = false;
            return;
        }
        let now = Instant::now();
        let dt = self
            .last_play_tick
            .map(|prev| now.duration_since(prev).as_secs_f64())
            .unwrap_or(0.016)
            .min(0.1);
        self.last_play_tick = Some(now);
        let prev_visible = self.visible_stitches;
        let rate = self.playback_speed.stitches_per_second(total);
        self.play_stitch_cursor = (self.play_stitch_cursor + dt * rate).min(total as f64);
        let mut next_visible = (self.play_stitch_cursor.round() as usize).min(total);

        if self.pause_on_stop && next_visible > prev_visible && let Some(canvas) = &self.canvas {
            if let Some(boundary) = canvas
                .boundaries
                .iter()
                .find(|b| b.start_step > prev_visible && b.start_step <= next_visible)
            {
                next_visible = boundary.start_step;
                self.play_stitch_cursor = next_visible as f64;
                self.visible_stitches = next_visible;
                self.stitch_scrub_pct = 100.0 * next_visible as f64 / total as f64;
                self.stitch_playing = false;
                self.last_play_tick = None;
                self.status = format!("Paused at Color Stop #{}", boundary.stop_index + 1);
                return;
            }
        }

        self.visible_stitches = next_visible;
        self.stitch_scrub_pct = 100.0 * self.visible_stitches as f64 / total as f64;
        if self.visible_stitches >= total {
            self.stitch_playing = false;
            self.last_play_tick = None;
        } else {
            ctx.request_repaint();
        }
    }

    pub(super) fn show_top_bar(&mut self, ui: &mut egui::Ui, theme: &StudioTheme) {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("Designer 1")
                    .strong()
                    .color(theme.accent_text),
            );
            ui.separator();

            ui.menu_button("Open…", |ui| {
                if ui.button("Open SVG Design…").clicked() {
                    ui.close();
                    self.pick_and_load_svg();
                }
                if ui.button("New Embroidery Text SVG…").clicked() {
                    ui.close();
                    self.create_starter_text_svg();
                }
                ui.separator();
                if ui.button("Open Disk Folder…").clicked() {
                    ui.close();
                    self.pick_and_load_folder();
                }
                if ui
                    .button("Open Embroidery File (PES/DST/VP3/JEF/EXP)…")
                    .clicked()
                {
                    ui.close();
                    self.pick_and_load_design_file();
                }
                if ui.button("Open JSON File…").clicked() {
                    ui.close();
                    self.pick_and_load_json();
                }
                if ui.button("Open SHV File…").clicked() {
                    ui.close();
                    self.pick_and_load_shv();
                }
                ui.separator();
                if ui.button("Open Gotek Bank Image…").clicked() {
                    ui.close();
                    self.pick_gotek_device_file();
                    self.inspector_tab = InspectorTab::Gotek;
                }
                if !self.recent_paths.is_empty() {
                    ui.separator();
                    ui.menu_button("Open Recent", |ui| {
                        let recent = self.recent_paths.clone();
                        for path in recent {
                            let label = recent_path_label(&path);
                            if ui
                                .button(label)
                                .on_hover_text(path.display().to_string())
                                .clicked()
                            {
                                ui.close();
                                self.open_path(path);
                            }
                        }
                        ui.separator();
                        if ui.button("Clear Recent").clicked() {
                            self.recent_paths.clear();
                            self.save_settings();
                            ui.close();
                        }
                    });
                }
                if self.design.is_some() || self.disk_root.is_some() {
                    ui.separator();
                    if ui.button("Close Workspace").clicked() {
                        ui.close();
                        self.close_workspace();
                    }
                }
            });

            if self.stashed_folder.is_some() {
                let back_btn = egui::Button::new(
                    egui::RichText::new(format!("{} Return to Folder", icons::ARROW_LEFT))
                        .strong()
                        .color(theme.accent_text),
                )
                .stroke(Stroke::new(1.0, theme.accent_fill));
                if ui
                    .add(back_btn)
                    .on_hover_text("Return to your stashed local disk folder")
                    .clicked()
                {
                    self.restore_stashed_folder();
                }
            }

            let any_changed = self.folder_changed_on_disk || self.source_changed_on_disk;
            let reload_label = if self.disk_root.is_some() {
                "Reload Folder"
            } else {
                "Reload"
            };
            let reload_btn = if any_changed {
                egui::Button::new(
                    egui::RichText::new(format!("{} Reload • Changed", icons::ARROWS_CLOCKWISE))
                        .strong()
                        .color(theme.accent_text),
                )
                .stroke(Stroke::new(1.0, theme.accent_fill))
            } else {
                egui::Button::new(reload_label)
            };
            if ui
                .add_enabled(
                    self.disk_root.is_some() || self.input_path.is_some(),
                    reload_btn,
                )
                .on_hover_text("Reload the active SVG/JSON file or disk folder (F5 / Ctrl+R)")
                .clicked()
            {
                self.rebuild_current();
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .button(icon_text(icons::QUESTION, TOOLBAR_ICON_SIZE))
                    .on_hover_text("Keyboard shortcuts")
                    .clicked()
                {
                    self.show_shortcuts_window = !self.show_shortcuts_window;
                }

                ui.menu_button("Settings", |ui| {
                    ui.label("Interface density");
                    for density in Density::ALL {
                        if ui
                            .selectable_value(&mut self.density, density, density.label())
                            .changed()
                        {
                            self.apply_visuals(ui.ctx());
                            self.save_settings();
                            ui.close();
                        }
                    }
                    ui.separator();
                    if ui
                        .checkbox(&mut self.live_watch, "Auto-reload SVG")
                        .on_hover_text("Update stitches when the SVG or its settings change")
                        .changed()
                    {
                        self.save_settings();
                    }
                    if ui
                        .checkbox(&mut self.auto_reload_folder, "Auto-reload folder")
                        .on_hover_text("Automatically rebuild when files in the open folder change")
                        .changed()
                    {
                        self.save_settings();
                    }
                    if ui.checkbox(&mut self.dark_mode, "Dark mode").changed() {
                        self.apply_visuals(ui.ctx());
                        self.save_settings();
                    }
                    ui.separator();
                    self.show_update_section(ui);
                });

                let write_label =
                    format!("Write Slot {:03} {}", self.gotek_slot, icons::ARROW_RIGHT);
                let write_ready = if self.inspector_tab == InspectorTab::Gotek {
                    self.can_write_gotek_slot()
                } else {
                    self.gotek_write_job.is_none()
                };
                let write_btn = egui::Button::new(
                    egui::RichText::new(write_label)
                        .strong()
                        .color(theme.cta_text),
                )
                .fill(theme.accent_fill);
                let write_resp = ui.add_enabled(write_ready, write_btn).on_hover_text(
                    if self.inspector_tab == InspectorTab::Gotek {
                        "Write and verify the selected Gotek slot"
                    } else {
                        "Open the Gotek inspector tab for this slot"
                    },
                );
                if write_resp.clicked() {
                    if self.inspector_tab != InspectorTab::Gotek {
                        self.inspector_tab = InspectorTab::Gotek;
                    } else {
                        self.request_gotek_write();
                    }
                }

                ui.menu_button(format!("Export {}", icons::CARET_DOWN), |ui| {
                    if ui
                        .add_enabled(
                            self.disk_root.is_some() && !self.disk_designs.is_empty(),
                            egui::Button::new("Export Disk Folder (PHV/MHV)"),
                        )
                        .clicked()
                    {
                        ui.close();
                        self.export_disk();
                    }
                    if ui
                        .add_enabled(
                            self.shv_bytes.is_some(),
                            egui::Button::new(format!(
                                "Export Single .SHV ({})…",
                                self.default_shv_export_filename()
                            )),
                        )
                        .clicked()
                    {
                        ui.close();
                        self.export_shv();
                    }
                    ui.separator();
                    if ui
                        .add_enabled(
                            self.design.is_some(),
                            egui::Button::new("Export Tajima .DST…"),
                        )
                        .clicked()
                    {
                        ui.close();
                        self.export_external_format(EmbroideryFormat::Dst);
                    }
                    if ui
                        .add_enabled(
                            self.design.is_some(),
                            egui::Button::new("Export Brother .PES…"),
                        )
                        .clicked()
                    {
                        ui.close();
                        self.export_external_format(EmbroideryFormat::Pes);
                    }
                    if ui
                        .add_enabled(
                            self.design.is_some(),
                            egui::Button::new("Export Ink/Stitch .JSON…"),
                        )
                        .clicked()
                    {
                        ui.close();
                        self.export_external_format(EmbroideryFormat::Json);
                    }
                    ui.separator();
                    if ui
                        .add_enabled(
                            self.design.is_some(),
                            egui::Button::new("Export 3D Studio Render (.png)…"),
                        )
                        .clicked()
                    {
                        ui.close();
                        self.export_3d_png();
                    }
                    if ui
                        .add_enabled(
                            self.design.is_some(),
                            egui::Button::new("Export Multi-Color SVG Preview…"),
                        )
                        .clicked()
                    {
                        ui.close();
                        self.export_svg();
                    }
                    if ui
                        .add_enabled(
                            self.design.is_some(),
                            egui::Button::new("Export Operator Sew-Out Sheet (.svg)…"),
                        )
                        .clicked()
                    {
                        ui.close();
                        self.export_sew_sheet();
                    }
                });
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let source = self.source_breadcrumb();
                    if !source.is_empty() {
                        ui.add(egui::Label::new(source).selectable(true).truncate());
                    }
                });
            });
        });
    }

    pub(super) fn source_breadcrumb(&self) -> String {
        if let Some((slot, path)) = &self.gotek_preview_source {
            let file = Path::new(path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(path);
            return format!("Slot {slot:03} · {file}");
        }
        if let Some(root) = &self.disk_root {
            let folder = root
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_owned)
                .unwrap_or_else(|| root.display().to_string());
            return format!("{folder} · {}/{MAX_DISK_DESIGNS}", self.disk_designs.len());
        }
        if let Some(path) = &self.input_path {
            let file = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("design");
            return if is_svg_path(path) {
                if self.live_watch {
                    format!("{file} · SVG Live")
                } else {
                    format!("{file} · SVG")
                }
            } else {
                let tag = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_uppercase())
                    .unwrap_or_else(|| "JSON".to_owned());
                format!("{file} · {tag}")
            };
        }
        if let Some(path) = &self.loaded_shv_path {
            let file = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("design.shv");
            return format!("{file} · SHV");
        }
        String::new()
    }

    pub(super) fn show_status_bar(&mut self, ui: &mut egui::Ui, theme: &StudioTheme) {
        egui::Sides::new().shrink_left().show(
            ui,
            |ui| {
                let (badge_icon, badge_label, badge_color) = if self.error.is_some() {
                    (icons::X_CIRCLE, "Error", theme.error_fg)
                } else if self.gotek_write_job.is_some() {
                    (icons::ARROWS_CLOCKWISE, "Writing", theme.info_fg)
                } else if self.gotek_pending_confirm.is_some() {
                    (icons::WARNING, "Confirm", theme.warn_fg)
                } else if self.report.is_some() {
                    (icons::CHECK_CIRCLE, "Validated", theme.success_fg)
                } else {
                    (icons::CIRCLE, "Ready", ui.visuals().weak_text_color())
                };
                ui.colored_label(
                    badge_color,
                    egui::RichText::new(format!("{badge_icon} {badge_label}")).strong(),
                );
                if self.error.is_some() || !self.status.is_empty() {
                    ui.separator();
                }

                if let Some(err) = self.error.clone() {
                    if ui.small_button("Dismiss").clicked() {
                        self.error = None;
                    }
                    ui.add(
                        egui::Label::new(egui::RichText::new(&err).color(theme.error_fg))
                            .selectable(true)
                            .truncate(),
                    )
                    .on_hover_ui(|ui| {
                        ui.add(egui::Label::new(err).selectable(true));
                    });
                } else if !self.status.is_empty() {
                    ui.add(egui::Label::new(&self.status).truncate())
                        .on_hover_ui(|ui| {
                            ui.add(egui::Label::new(&self.status).selectable(true));
                        });
                }
            },
            |ui| {
                if let Some((x, y)) = self.canvas_hover_mm {
                    let density_val = self
                        .canvas
                        .as_ref()
                        .map(|c| c.density.density_at_mm(x as f64, y as f64))
                        .unwrap_or(0);
                    if density_val > 0 {
                        let color = if density_val >= DENSITY_WARNING_PER_MM2 {
                            theme.warn_fg
                        } else {
                            ui.visuals().text_color()
                        };
                        ui.colored_label(
                            color,
                            egui::RichText::new(format!(
                                "X {x:+6.1}, Y {y:+6.1} mm · {density_val}/mm²"
                            ))
                            .monospace(),
                        );
                    } else {
                        ui.monospace(format!("X {x:+6.1}, Y {y:+6.1} mm"));
                    }
                }
            },
        );
    }

    pub(super) fn show_shortcuts_popup(&mut self, ctx: &egui::Context) {
        if !self.show_shortcuts_window {
            return;
        }
        egui::Window::new("Keyboard & Mouse Shortcuts")
            .open(&mut self.show_shortcuts_window)
            .order(egui::Order::Foreground)
            .resizable(false)
            .collapsible(false)
            .show(ctx, |ui| {
                egui::Grid::new("shortcuts_grid")
                    .num_columns(2)
                    .spacing([16.0, 6.0])
                    .show(ui, |ui| {
                        let rows = [
                            ("1 – 6", "Select slot 1–6 in the current menu (Folder mode)"),
                            ("Space", "Play / pause stitch simulation"),
                            ("Home / End", "Jump to stitch 0 / final stitch"),
                            ("← / →", "Step -1 / +1 machine stitch (Shift: ±10)"),
                            ("[ / ]", "Jump to previous / next color stop"),
                            ("V", "Switch between 2D and 3D"),
                            ("G", "Toggle 1 cm grid in 2D"),
                            ("J", "Toggle jump lines in 2D or loose jump thread in 3D"),
                            ("U", "Toggle placement guides"),
                            ("H", "Cycle color mode (RGB / 4bpp / Length / Density)"),
                            ("F / + / -", "Fit design or zoom in/out in 2D"),
                            ("Ctrl+Z / Shift+Z", "Undo / redo SVG stitcher recipe edits"),
                            ("Esc", "Clear solo stop, element selection, or close popup"),
                            ("?", "Toggle this shortcuts window"),
                            ("F5 / Ctrl+R", "Reload active design or disk folder"),
                            ("Drag", "Pan in 2D or rotate and tilt in 3D"),
                            ("Right / Shift drag", "Pan in 3D"),
                            ("Click canvas", "Select SVG element on canvas"),
                            ("Scroll", "Cursor-centered zoom"),
                            ("Drop file", "Load .svg, .json, .shv, .pes, .dst, .vp3, .jef, .exp, .img, or folder"),
                        ];
                        for (key, desc) in rows {
                            ui.monospace(key);
                            ui.label(desc);
                            ui.end_row();
                        }
                    });
            });
    }
}
