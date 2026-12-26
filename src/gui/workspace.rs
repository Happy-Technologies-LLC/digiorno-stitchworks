//! Workspace lifecycle: opening files/folders, file-change watching, transforms, and color overrides.

use super::{
    Canvas, CanvasResize, Designer1App, HoopPreset, InspectorTab, LcdView, design_count,
};
use crate::density::DensityMap;
use crate::disk::{DiskDesignInput, DiskExportOptions, MAX_MENU_DESIGNS, load_disk_designs};
use crate::formats::{ALL_SUPPORTED_EXTENSIONS, is_supported_design_path};
use crate::inkstitch::LoadOptions;
use crate::model::Design;
use crate::shv::{
    ShvOptions, ShvStep, build_shv_with_threads, color_stop_boundaries, decode_stitch_path,
    parse_generated_shv, validate_generated_shv,
};
use crate::svg::{compile_svg_file, is_svg_path, sidecar_recipe_path};
use crate::transform::{DesignTransform, apply_design_transform};
use eframe::egui;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

pub(super) const FOLDER_POLL_INTERVAL: Duration = Duration::from_millis(1500);
pub(super) const SVG_WATCH_POLL_INTERVAL: Duration = Duration::from_millis(350);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FolderFileSnapshot {
    pub(super) path: PathBuf,
    pub(super) modified_ns: Option<u128>,
    pub(super) len: u64,
}

pub(super) struct StashedFolderWorkspace {
    pub(super) disk_root: PathBuf,
    pub(super) disk_designs: Vec<DiskDesignInput>,
    pub(super) selected_disk_index: Option<usize>,
    pub(super) lcd_view: LcdView,
    pub(super) folder_snapshot: Vec<FolderFileSnapshot>,
    pub(super) folder_changed_on_disk: bool,
}

impl Designer1App {

    pub(super) fn load_folder_on_startup(&mut self, path: PathBuf) {
        if load_disk_designs(&path, &self.disk_options()).is_ok() {
            self.load_folder(path);
        }
    }

    pub(super) fn open_path(&mut self, path: PathBuf) {
        if path.is_dir() {
            self.load_folder(path);
            return;
        }
        let ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase());
        match ext.as_deref() {
            Some("shv") => self.load_shv_file(path),
            Some("img") => {
                if let Some(parent) = path.parent() {
                    self.remember_open_dir(parent);
                }
                self.record_recent_path(&path);
                self.gotek_device_path = path.display().to_string();
                self.gotek_pending_confirm = None;
                self.inspector_tab = InspectorTab::Gotek;
                self.schedule_gotek_slot_inspection(Duration::ZERO);
                self.status = format!("Selected Gotek bank image {}", path.display());
            }
            _ if is_supported_design_path(&path) => self.load_source_file(path),
            _ => {
                self.error = Some(format!(
                    "Unsupported file: {} (expected folder, .svg, .json, .shv, .pes, .dst, .vp3, .jef, .exp, or .img)",
                    path.display()
                ));
            }
        }
    }

    pub(super) fn poll_workspace_changes(&mut self, ctx: &egui::Context) {
        let has_svg = self.input_path.as_deref().is_some_and(is_svg_path)
            || self.disk_designs.iter().any(|d| is_svg_path(&d.source));
        let poll_interval = if has_svg {
            SVG_WATCH_POLL_INTERVAL
        } else {
            FOLDER_POLL_INTERVAL
        };

        if let Some(root) = self.disk_root.clone() {
            let now = Instant::now();
            if now.duration_since(self.last_folder_poll) < poll_interval {
                ctx.request_repaint_after(
                    poll_interval.saturating_sub(now.duration_since(self.last_folder_poll)),
                );
                return;
            }
            self.last_folder_poll = now;
            ctx.request_repaint_after(poll_interval);

            let auto_reload = self.auto_reload_folder || (has_svg && self.live_watch);
            if self.folder_changed_on_disk && !auto_reload {
                return;
            }
            let current = snapshot_folder_design_files(&root);
            if current != self.folder_snapshot {
                if auto_reload {
                    self.rebuild_current();
                    if self.error.is_none() {
                        self.status = "Folder reloaded".to_owned();
                    }
                } else {
                    self.folder_changed_on_disk = true;
                }
            }
            return;
        }

        if let Some(path) = self.input_path.clone() {
            let now = Instant::now();
            if now.duration_since(self.last_folder_poll) < poll_interval {
                ctx.request_repaint_after(
                    poll_interval.saturating_sub(now.duration_since(self.last_folder_poll)),
                );
                return;
            }
            self.last_folder_poll = now;
            ctx.request_repaint_after(poll_interval);

            let auto_reload = (is_svg_path(&path) && self.live_watch) || self.auto_reload_folder;
            if self.source_changed_on_disk && !auto_reload {
                return;
            }
            let current = snapshot_single_source_files(&path);
            if current != self.source_snapshot {
                if auto_reload {
                    let prev_design = self.design.clone();
                    self.source_snapshot = current;
                    match self.rebuild_from_path(&path) {
                        Ok(()) => {
                            self.error = None;
                            self.source_changed_on_disk = false;
                            self.shv_texture_dirty = true;
                            if let Some(rep) = &self.svg_report {
                                let name = path
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("design.svg");
                                self.status = format!(
                                    "Reloaded {name} · {} stitches",
                                    rep.design.stats().stitches
                                );
                            } else {
                                self.status = "File reloaded".to_owned();
                            }
                        }
                        Err(err) => {
                            // Keep previous preview intact if Inkscape is mid-save or XML has a typo.
                            self.error = Some(err.to_string());
                            if self.design.is_none() {
                                self.design = prev_design;
                            }
                        }
                    }
                } else {
                    self.source_changed_on_disk = true;
                }
            }
        }
    }

    /// Menu (`1..=4`) holding the selected design; the LCD grid shows this menu.
    pub(super) fn viewed_menu(&self) -> u8 {
        (self.selected_disk_index.unwrap_or(0) / MAX_MENU_DESIGNS) as u8 + 1
    }

    /// Indices into `disk_designs` shown by [`Self::viewed_menu`].
    pub(super) fn viewed_menu_range(&self) -> std::ops::Range<usize> {
        self.menu_range(self.viewed_menu())
    }

    pub(super) fn menu_range(&self, menu: u8) -> std::ops::Range<usize> {
        let len = self.disk_designs.len();
        let start = (usize::from(menu) - 1) * MAX_MENU_DESIGNS;
        start.min(len)..(start + MAX_MENU_DESIGNS).min(len)
    }

    /// Designs the current Gotek scope writes. A folder that fits one menu can go to any menu;
    /// a larger folder sends each menu its own six designs.
    pub(super) fn gotek_scope_designs(&self) -> &[DiskDesignInput] {
        match self.gotek_export_mode.menu_index() {
            Some(menu) if self.disk_designs.len() > MAX_MENU_DESIGNS => {
                &self.disk_designs[self.menu_range(menu)]
            }
            _ => &self.disk_designs,
        }
    }

    /// On-disk name of a design, following the Gotek scope when the folder fits one menu.
    pub(super) fn disk_design_code(&self, item: &DiskDesignInput) -> String {
        let menu = self
            .gotek_export_mode
            .menu_index()
            .filter(|_| self.disk_designs.len() <= MAX_MENU_DESIGNS)
            .unwrap_or_else(|| item.menu_index());
        format!("DES{menu:02}_{:02}", item.menu_slot())
    }

    pub(super) fn active_slot_badge(&self) -> String {
        if let Some((slot, _)) = &self.gotek_preview_source {
            return format!("SLOT {slot:03}");
        }
        if let Some(idx) = self.selected_disk_index
            && let Some(item) = self.disk_designs.get(idx)
        {
            return self.disk_design_code(item);
        }
        if self.loaded_shv_path.is_some() {
            return "SHV".to_owned();
        }
        if let Some(path) = &self.input_path
            && let Some(ext) = path.extension().and_then(|e| e.to_str())
        {
            return ext.to_ascii_uppercase();
        }
        "JSON".to_owned()
    }

    pub(super) fn pick_and_load_design_file(&mut self) {
        let mut exts: Vec<String> = Vec::with_capacity(ALL_SUPPORTED_EXTENSIONS.len() * 2);
        for ext in ALL_SUPPORTED_EXTENSIONS {
            exts.push((*ext).to_owned());
            exts.push(ext.to_ascii_uppercase());
        }
        let ext_refs: Vec<&str> = exts.iter().map(String::as_str).collect();
        if let Some(path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .add_filter("Embroidery Designs", &ext_refs)
            .pick_file()
        {
            self.open_path(path);
        }
    }

    pub(super) fn pick_and_load_svg(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .add_filter("Inkscape / SVG", &["svg", "SVG"])
            .pick_file()
        {
            self.load_source_file(path);
        }
    }

    pub(super) fn create_starter_text_svg(&mut self) {
        let Some(mut path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .add_filter("SVG Design", &["svg"])
            .set_file_name("lettering.svg")
            .save_file()
        else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("svg");
        }
        self.create_starter_text_svg_at(path);
    }

    pub(super) fn create_starter_text_svg_at(&mut self, path: PathBuf) {
        let starter_svg = r##"<?xml version="1.0" encoding="UTF-8" standalone="no"?>
<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="100mm" viewBox="0 0 100 100">
  <text id="title_1" x="50" y="54" font-size="16" text-anchor="middle" fill="#0e5fbb">DESIGNER 1</text>
</svg>
"##;
        if let Err(err) = fs::write(&path, starter_svg) {
            self.error = Some(format!("Failed to write {}: {err}", path.display()));
            return;
        }
        self.load_source_file(path);
        if self.svg_report.is_some() {
            self.selected_svg_element = Some("title_1".to_owned());
            self.inspector_tab = InspectorTab::Stitcher;
        }
    }

    pub(super) fn pick_and_load_json(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .add_filter("Ink/Stitch JSON", &["json"])
            .pick_file()
        {
            self.load_source_file(path);
        }
    }

    pub(super) fn pick_and_load_shv(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .add_filter("Husqvarna SHV", &["shv", "SHV"])
            .pick_file()
        {
            self.load_shv_file(path);
        }
    }

    pub(super) fn load_source_file(&mut self, path: PathBuf) {
        self.remember_open_dir(path.parent().unwrap_or(&path));
        self.stashed_folder = None;
        self.gotek_preview_source = None;
        self.folder_snapshot.clear();
        self.folder_changed_on_disk = false;
        self.source_changed_on_disk = false;
        self.input_path = Some(path.clone());
        self.source_snapshot = snapshot_single_source_files(&path);
        self.last_folder_poll = Instant::now();
        self.loaded_shv_path = None;
        self.disk_root = None;
        self.disk_designs.clear();
        self.selected_disk_index = None;
        self.svg_report = None;
        self.recipe_undo.clear();
        self.transform = DesignTransform::default();
        self.selected_svg_element = None;
        self.hovered_svg_element = None;
        self.name_override.clear();
        self.solo_thread = None;
        self.stitch_scrub_pct = 100.0;
        self.stitch_playing = false;
        self.lcd_view = LcdView::ShvThumb;
        self.gotek_pending_confirm = None;
        self.path_view.fit();
        self.embroidery.new_design();
        self.rebuild_current();
        if self.design.is_some() {
            self.record_recent_path(&path);
        }
        self.auto_select_hoop_for_current_design();
    }

    pub(super) fn load_shv_file(&mut self, path: PathBuf) {
        self.error = None;
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.error = Some(format!("Failed to read {}: {err}", path.display()));
                self.status = "SHV load failed.".to_owned();
                return;
            }
        };
        match parse_generated_shv(&bytes) {
            Ok(report) => {
                let (design, steps) = decode_stitch_path(&bytes, &report);
                self.remember_open_dir(path.parent().unwrap_or(&path));
                self.stashed_folder = None;
                self.gotek_preview_source = None;
                self.folder_snapshot.clear();
                self.folder_changed_on_disk = false;
                let preview = bytes
                    [report.preview_offset..report.preview_offset + report.preview_length]
                    .to_vec();
                self.input_path = None;
                self.source_snapshot.clear();
                self.source_changed_on_disk = false;
                self.svg_report = None;
                self.recipe_undo.clear();
                self.transform = DesignTransform::default();
                self.selected_svg_element = None;
                self.hovered_svg_element = None;
                self.loaded_shv_path = Some(path.clone());
                self.disk_root = None;
                self.disk_designs.clear();
                self.selected_disk_index = None;
                self.name_override = design.name.clone();
                self.raw_design = Some(design.clone());
                self.set_canvas(
                    &design,
                    design.clone(),
                    steps,
                    (0..design.threads.len()).collect(),
                );
                self.embroidery.new_design();
                self.design = Some(design);
                self.shv_bytes = Some(bytes);
                self.report = Some(report);
                self.preview_bytes = Some(preview);
                self.shv_texture_dirty = true;
                self.solo_thread = None;
                self.stitch_scrub_pct = 100.0;
                self.stitch_playing = false;
                self.lcd_view = LcdView::ShvThumb;
                self.gotek_pending_confirm = None;
                self.path_view.fit();
                self.auto_select_hoop_for_current_design();
                self.record_recent_path(&path);
                self.status = format!("Loaded SHV {}", path.display());
            }
            Err(err) => {
                self.error = Some(format!("{err:#}"));
                self.status = "SHV load failed.".to_owned();
            }
        }
    }

    pub(super) fn restore_stashed_folder(&mut self) {
        let Some(stashed) = self.stashed_folder.take() else {
            return;
        };
        self.gotek_preview_source = None;
        self.input_path = None;
        self.source_snapshot.clear();
        self.source_changed_on_disk = false;
        self.svg_report = None;
        self.selected_svg_element = None;
        self.hovered_svg_element = None;
        self.loaded_shv_path = None;
        self.disk_root = Some(stashed.disk_root);
        self.disk_designs = stashed.disk_designs;
        self.selected_disk_index = None;
        self.lcd_view = stashed.lcd_view;
        self.folder_snapshot = stashed.folder_snapshot;
        self.folder_changed_on_disk = stashed.folder_changed_on_disk;
        self.mhv_texture_dirty = true;
        self.shv_texture_dirty = true;
        self.path_view.fit();
        if !self.disk_designs.is_empty() {
            let target = stashed
                .selected_disk_index
                .unwrap_or(0)
                .min(self.disk_designs.len().saturating_sub(1));
            self.select_disk_design(target);
        }
        self.status = "Restored local disk folder workspace.".to_owned();
    }

    pub(super) fn close_workspace(&mut self) {
        self.stashed_folder = None;
        self.gotek_preview_source = None;
        self.folder_snapshot.clear();
        self.folder_changed_on_disk = false;
        self.source_snapshot.clear();
        self.source_changed_on_disk = false;
        self.svg_report = None;
        self.recipe_undo.clear();
        self.transform = DesignTransform::default();
        self.selected_svg_element = None;
        self.hovered_svg_element = None;
        self.input_path = None;
        self.loaded_shv_path = None;
        self.disk_root = None;
        self.disk_designs.clear();
        self.selected_disk_index = None;
        self.raw_design = None;
        self.design = None;
        self.canvas = None;
        self.embroidery.invalidate();
        self.shv_bytes = None;
        self.report = None;
        self.preview_bytes = None;
        self.name_override.clear();
        self.solo_thread = None;
        self.stitch_scrub_pct = 100.0;
        self.stitch_playing = false;
        self.gotek_pending_confirm = None;
        self.error = None;
        self.status = "Workspace closed".to_owned();
    }

    pub(super) fn pick_and_load_folder(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .pick_folder()
        {
            self.load_folder(path);
        }
    }

    pub(super) fn load_options(&self) -> LoadOptions {
        LoadOptions {
            scale: self.scale,
            center: self.center,
            input_y_axis: self.input_y_axis,
        }
    }

    pub(super) fn disk_options(&self) -> DiskExportOptions {
        let disk_title = if self.disk_title.trim().is_empty() {
            "Designer 1 Disk".to_owned()
        } else {
            self.disk_title.trim().to_owned()
        };
        let menu_label = if self.menu_label.trim().is_empty() {
            "Menu 1".to_owned()
        } else {
            self.menu_label.trim().to_owned()
        };
        DiskExportOptions {
            signature: self.signature,
            scale: self.scale,
            center: self.center,
            input_y_axis: self.input_y_axis,
            disk_title,
            menu_label,
            show_color_debug: self.show_color_debug,
        }
    }

    pub(super) fn rebuild_current(&mut self) {
        self.error = None;
        if let Some(root) = self.disk_root.clone() {
            let previous_items = self.disk_designs.clone();
            let previous_selected_source = self
                .selected_disk_index
                .and_then(|idx| self.disk_designs.get(idx))
                .map(|item| item.source.clone());

            match load_disk_designs(&root, &self.disk_options()) {
                Ok(reloaded) => {
                    self.disk_designs = merge_reloaded_disk_designs(reloaded, &previous_items);
                    self.folder_snapshot = snapshot_folder_design_files(&root);
                    self.folder_changed_on_disk = false;
                    self.last_folder_poll = Instant::now();
                    self.mhv_texture_dirty = true;
                    self.shv_texture_dirty = true;
                    let target_idx = previous_selected_source
                        .and_then(|source| {
                            self.disk_designs
                                .iter()
                                .position(|item| item.source == source)
                        })
                        .or(self.selected_disk_index)
                        .unwrap_or(0)
                        .min(self.disk_designs.len().saturating_sub(1));
                    self.select_disk_design(target_idx);
                }
                Err(err) => {
                    self.error = Some(err.to_string());
                    self.status = "Folder rebuild failed.".to_owned();
                }
            }
            return;
        }
        if let Some(path) = self.input_path.clone() {
            match self.rebuild_from_path(&path) {
                Ok(()) => {
                    self.source_snapshot = snapshot_single_source_files(&path);
                    self.source_changed_on_disk = false;
                    self.shv_texture_dirty = true;
                    self.status = if let Some(rep) = &self.svg_report {
                        format!(
                            "Loaded {} · {} stitches",
                            rep.design.name,
                            rep.design.stats().stitches
                        )
                    } else {
                        "Design loaded".to_owned()
                    };
                }
                Err(err) => {
                    self.error = Some(err.to_string());
                    self.status = "Rebuild failed.".to_owned();
                    self.design = None;
                    self.canvas = None;
                    self.embroidery.invalidate();
                    self.shv_bytes = None;
                    self.report = None;
                    self.preview_bytes = None;
                }
            }
            return;
        }
        if let Some(mut base) = self.raw_design.clone().or_else(|| self.design.clone()) {
            if !self.name_override.trim().is_empty() {
                base.name = self.name_override.trim().to_owned();
            }
            self.raw_design = Some(base.clone());
            match self
                .apply_active_transform(&base)
                .and_then(|transformed| self.rebuild_from_design(transformed))
            {
                Ok(()) => {
                    self.shv_texture_dirty = true;
                    self.status = "Preview updated".to_owned();
                }
                Err(err) => {
                    self.error = Some(err.to_string());
                    self.status = "Rebuild failed.".to_owned();
                }
            }
        }
    }

    pub(super) fn apply_active_transform(&self, base: &Design) -> anyhow::Result<Design> {
        if self.transform.is_identity() {
            Ok(base.clone())
        } else {
            apply_design_transform(base, &self.transform).map(|(design, _)| design)
        }
    }

    pub(super) fn reapply_transform(&mut self) {
        let Some(base) = self.raw_design.clone().or_else(|| self.design.clone()) else {
            return;
        };
        let transformed = match self.apply_active_transform(&base) {
            Ok(d) => d,
            Err(err) => {
                self.error = Some(format!("{err:#}"));
                return;
            }
        };
        let saved_visible = self.visible_stitches;
        let was_end = saved_visible >= self.stitch_steps.len();
        match self.rebuild_from_design(transformed.clone()) {
            Ok(()) => {
                if let Some(disk_idx) = self.selected_disk_index
                    && let Some(item) = self.disk_designs.get_mut(disk_idx)
                {
                    item.design = transformed;
                    self.mhv_texture_dirty = true;
                }
                self.shv_texture_dirty = true;
                if !was_end {
                    self.set_visible_stitches_manual(saved_visible.min(self.stitch_steps.len()));
                }
                self.error = None;
            }
            Err(err) => {
                self.error = Some(format!("{err:#}"));
            }
        }
    }

    pub(super) fn remap_thread_shv_color(&mut self, thread_idx: usize, shv_index: Option<u8>) {
        let Some(mut design) = self.design.clone() else {
            return;
        };
        let Some(thread) = design.threads.get_mut(thread_idx) else {
            return;
        };
        let action_desc = match shv_index {
            Some(idx) => {
                let Some(updated) = thread.with_shv_override(idx) else {
                    return;
                };
                *thread = updated;
                let color = thread.shv_color();
                format!("SHV #{} ({})", color.index, color.name)
            }
            None => {
                thread.reset_shv_override();
                let color = thread.shv_color();
                format!("auto SHV #{} ({})", color.index, color.name)
            }
        };
        if let Some(raw) = &mut self.raw_design {
            let basting_shift = usize::from(self.transform.basting_box.is_some());
            if let Some(raw_idx) = thread_idx.checked_sub(basting_shift)
                && let Some(raw_thread) = raw.threads.get_mut(raw_idx)
            {
                *raw_thread = thread.clone();
            }
        }
        if let Some(disk_idx) = self.selected_disk_index
            && let Some(item) = self.disk_designs.get_mut(disk_idx)
            && let Some(slot_thread) = item.design.threads.get_mut(thread_idx)
        {
            *slot_thread = thread.clone();
            self.mhv_texture_dirty = true;
        }
        let saved_visible = self.visible_stitches;
        let was_end = saved_visible >= self.stitch_steps.len();
        match self.rebuild_from_design(design) {
            Ok(()) => {
                self.shv_texture_dirty = true;
                if !was_end {
                    self.set_visible_stitches_manual(saved_visible.min(self.stitch_steps.len()));
                }
                self.status = format!("Stop #{} mapped to {action_desc}.", thread_idx + 1);
            }
            Err(err) => {
                self.error = Some(err.to_string());
            }
        }
    }

    pub(super) fn reset_all_thread_overrides(&mut self) {
        let Some(mut design) = self.design.clone() else {
            return;
        };
        for thread in &mut design.threads {
            thread.reset_shv_override();
        }
        if let Some(raw) = &mut self.raw_design {
            for thread in &mut raw.threads {
                thread.reset_shv_override();
            }
        }
        if let Some(disk_idx) = self.selected_disk_index
            && let Some(item) = self.disk_designs.get_mut(disk_idx)
        {
            for (slot_thread, updated) in item.design.threads.iter_mut().zip(design.threads.iter())
            {
                *slot_thread = updated.clone();
            }
            self.mhv_texture_dirty = true;
        }
        let saved_visible = self.visible_stitches;
        let was_end = saved_visible >= self.stitch_steps.len();
        match self.rebuild_from_design(design) {
            Ok(()) => {
                self.shv_texture_dirty = true;
                if !was_end {
                    self.set_visible_stitches_manual(saved_visible.min(self.stitch_steps.len()));
                }
                self.status = "Reset all thread stops to automatic SHV palette colors.".to_owned();
            }
            Err(err) => {
                self.error = Some(err.to_string());
            }
        }
    }

    pub(super) fn apply_name_override_change(&mut self) {
        self.error = None;
        let trimmed = self.name_override.trim();
        let effective = if trimmed.is_empty() {
            "DESIGN".to_owned()
        } else {
            trimmed.to_owned()
        };

        if let Some(idx) = self.selected_disk_index
            && let Some(item) = self.disk_designs.get_mut(idx)
        {
            item.label = effective.clone();
            item.design.name = effective;
            let design = item.design.clone();
            let label = item.label.clone();
            match self.rebuild_from_design(design) {
                Ok(()) => {
                    self.mhv_texture_dirty = true;
                    self.shv_texture_dirty = true;
                    let code = self.disk_design_code(&self.disk_designs[idx]);
                    self.status = format!("Updated {code} label: {label}");
                }
                Err(err) => {
                    self.error = Some(err.to_string());
                }
            }
            return;
        }

        if let Some(mut design) = self.design.clone() {
            design.name = effective.clone();
            if let Some(raw) = &mut self.raw_design {
                raw.name = effective;
            }
            match self.rebuild_from_design(design) {
                Ok(()) => {
                    self.shv_texture_dirty = true;
                    self.status = "Updated SHV design name.".to_owned();
                }
                Err(err) => {
                    self.error = Some(err.to_string());
                }
            }
        }
    }

    pub(super) fn move_selected_disk_design(&mut self, delta: isize) {
        let Some(idx) = self.selected_disk_index else {
            return;
        };
        let target = idx as isize + delta;
        if target < 0 || (target as usize) >= self.disk_designs.len() {
            return;
        }
        let target = target as usize;
        self.disk_designs.swap(idx, target);
        for (i, item) in self.disk_designs.iter_mut().enumerate() {
            item.slot = (i + 1) as u8;
        }
        self.selected_disk_index = Some(target);
        self.mhv_texture_dirty = true;
        self.gotek_pending_confirm = None;
        let item = &self.disk_designs[target];
        self.status = format!("Moved {} to {}.", item.label, self.disk_design_code(item));
    }

    pub(super) fn load_folder(&mut self, path: PathBuf) {
        self.error = None;
        match load_disk_designs(&path, &self.disk_options()) {
            Ok(designs) => {
                self.remember_open_dir(&path);
                self.stashed_folder = None;
                self.gotek_preview_source = None;
                self.folder_snapshot = snapshot_folder_design_files(&path);
                self.folder_changed_on_disk = false;
                self.source_snapshot.clear();
                self.source_changed_on_disk = false;
                self.svg_report = None;
                self.selected_svg_element = None;
                self.hovered_svg_element = None;
                self.last_folder_poll = Instant::now();
                self.input_path = None;
                self.loaded_shv_path = None;
                self.disk_root = Some(path.clone());
                self.disk_designs = designs;
                self.selected_disk_index = None;
                self.gotek_pending_confirm = None;
                self.lcd_view = LcdView::MhvGrid;
                self.mhv_texture_dirty = true;
                self.path_view.fit();
                if !self.disk_designs.is_empty() {
                    self.select_disk_design(0);
                    self.auto_select_hoop_for_current_design();
                }
                self.record_recent_path(&path);
                self.status = format!("Loaded {}", design_count(self.disk_designs.len()));
            }
            Err(err) => {
                self.error = Some(err.to_string());
                self.status = "Folder load failed.".to_owned();
                self.disk_root = None;
                self.disk_designs.clear();
                self.selected_disk_index = None;
            }
        }
    }

    pub(super) fn auto_select_hoop_for_current_design(&mut self) {
        if let Some(design) = &self.design {
            self.path_view.hoop_preset = HoopPreset::smallest_fitting(&design.stats());
        }
    }

    pub(super) fn select_disk_design(&mut self, idx: usize) {
        self.error = None;
        let Some(item) = self.disk_designs.get(idx).cloned() else {
            self.error = Some("Selected disk design is out of range.".to_owned());
            return;
        };
        let switching_design = self.selected_disk_index != Some(idx);
        if switching_design {
            self.transform = DesignTransform::default();
            self.recipe_undo.clear();
        }
        let mut design = item.design.clone();
        design.name = item.label.clone();
        let label = item.label.clone();
        let previous_menu = self.viewed_menu();
        let svg_rep = if is_svg_path(&item.source) {
            compile_svg_file(&item.source, &self.load_options(), None).ok()
        } else {
            None
        };
        match self
            .apply_active_transform(&design)
            .and_then(|transformed| self.rebuild_from_design(transformed))
        {
            Ok(()) => {
                self.raw_design = Some(design);
                self.selected_disk_index = Some(idx);
                self.mhv_texture_dirty |= self.viewed_menu() != previous_menu;
                self.svg_report = svg_rep;
                if switching_design {
                    self.embroidery.new_design();
                    self.selected_svg_element = self
                        .svg_report
                        .as_ref()
                        .and_then(|r| r.elements.first().map(|e| e.id.clone()));
                    self.hovered_svg_element = None;
                } else if let Some(rep) = &self.svg_report {
                    let still_exists = self
                        .selected_svg_element
                        .as_ref()
                        .is_some_and(|id| rep.elements.iter().any(|e| &e.id == id));
                    if !still_exists {
                        self.selected_svg_element = rep.elements.first().map(|e| e.id.clone());
                    }
                } else {
                    self.selected_svg_element = None;
                }
                if switching_design && self.path_view.hoop_preset != HoopPreset::Off {
                    self.auto_select_hoop_for_current_design();
                }
                self.name_override = label.clone();
                self.solo_thread = None;
                self.stitch_scrub_pct = 100.0;
                self.stitch_playing = false;
                self.shv_texture_dirty = true;
                self.status = format!("Selected {}: {label}", self.disk_design_code(&item));
            }
            Err(err) => {
                self.error = Some(err.to_string());
                self.status = "Preview build failed.".to_owned();
            }
        }
    }

    pub(super) fn rebuild_from_path(&mut self, path: &Path) -> anyhow::Result<()> {
        let prev_design = self.raw_design.as_ref().or(self.design.as_ref());
        let prev_overrides: Vec<Option<u8>> = prev_design
            .map(|d| {
                d.threads
                    .iter()
                    .map(|t| t.has_shv_override().then(|| t.shv_color().index))
                    .collect()
            })
            .unwrap_or_default();
        let (mut design, maybe_svg_report) = if is_svg_path(path) {
            let mut report = compile_svg_file(path, &self.load_options(), None)?;
            // Preserve manual SHV overrides by originating element ID when live-reloading SVG.
            if let (Some(prev), Some(prev_d)) = (&self.svg_report, prev_design) {
                let by_id: HashMap<_, _> = prev
                    .elements
                    .iter()
                    .filter_map(|el| {
                        let thread = prev_d.threads.get(el.thread_stop?)?;
                        thread
                            .has_shv_override()
                            .then(|| (el.id.as_str(), thread.shv_color().index))
                    })
                    .collect();
                for el in &report.elements {
                    if let Some(stop) = el.thread_stop
                        && let Some(&idx) = by_id.get(el.id.as_str())
                        && let Some(thread) = report.design.threads.get_mut(stop)
                        && let Some(updated) = thread.with_shv_override(idx)
                    {
                        *thread = updated;
                    }
                }
            }
            (report.design.clone(), Some(report))
        } else {
            let mut d = crate::svg::load_design_source_file(path, &self.load_options())?;
            for (thread, maybe_override) in d.threads.iter_mut().zip(prev_overrides.into_iter()) {
                if let Some(shv_idx) = maybe_override
                    && let Some(updated) = thread.with_shv_override(shv_idx)
                {
                    *thread = updated;
                }
            }
            (d, None)
        };
        if self.name_override.trim().is_empty() {
            self.name_override = design.name.clone();
        } else {
            design.name = self.name_override.trim().to_owned();
        }

        self.raw_design = Some(design.clone());
        let transformed = self.apply_active_transform(&design)?;
        self.rebuild_from_design(transformed)?;
        self.svg_report = maybe_svg_report;
        if let Some(rep) = &self.svg_report {
            let still_exists = self
                .selected_svg_element
                .as_ref()
                .is_some_and(|id| rep.elements.iter().any(|e| &e.id == id));
            if !still_exists {
                self.selected_svg_element = rep.elements.first().map(|e| e.id.clone());
            }
        } else {
            self.selected_svg_element = None;
            self.hovered_svg_element = None;
        }
        Ok(())
    }

    pub(super) fn set_canvas(
        &mut self,
        source: &Design,
        design: Design,
        steps: Vec<ShvStep>,
        thread_indices: Vec<usize>,
    ) {
        self.embroidery.invalidate();
        // The inspector describes the source, while playback follows the encoded path.
        self.canvas = Some(Canvas {
            resize: CanvasResize::default(),
            design,
            stats: source.stats(),
            metrics: source.stitch_metrics(),
            preflight: source.preflight(),
            density: DensityMap::from_design(source),
            boundaries: color_stop_boundaries(&steps),
        });
        self.canvas_thread_indices = thread_indices;
        self.visible_stitches = steps.len();
        self.play_stitch_cursor = steps.len() as f64;
        self.stitch_steps = steps;
    }

    pub(super) fn rebuild_from_design(&mut self, design: Design) -> anyhow::Result<()> {
        let options = ShvOptions {
            name: None,
            signature: self.signature,
        };
        let (shv, thread_indices) = build_shv_with_threads(&design, &options)?;
        let report = validate_generated_shv(&shv)?;
        let preview =
            shv[report.preview_offset..report.preview_offset + report.preview_length].to_vec();

        let (mut canvas_design, steps) = decode_stitch_path(&shv, &report);
        for (thread, source_index) in canvas_design
            .threads
            .iter_mut()
            .zip(thread_indices.iter().copied())
        {
            if let Some(source) = design.threads.get(source_index) {
                *thread = source.clone();
            }
        }
        self.set_canvas(&design, canvas_design, steps, thread_indices);
        self.design = Some(design);
        self.shv_bytes = Some(shv);
        self.report = Some(report);
        self.preview_bytes = Some(preview);
        Ok(())
    }
}

pub(super) fn merge_reloaded_disk_designs(
    reloaded: Vec<DiskDesignInput>,
    previous_items: &[DiskDesignInput],
) -> Vec<DiskDesignInput> {
    let mut by_source: HashMap<PathBuf, DiskDesignInput> = reloaded
        .into_iter()
        .map(|item| (item.source.clone(), item))
        .collect();
    let mut ordered = Vec::with_capacity(by_source.len());
    for prev in previous_items {
        if let Some(mut item) = by_source.remove(&prev.source) {
            if !prev.label.trim().is_empty() {
                item.label = prev.label.clone();
                item.design.name = prev.label.clone();
            }
            for (idx, prev_thread) in prev.design.threads.iter().enumerate() {
                if prev_thread.has_shv_override()
                    && let Some(new_thread) = item.design.threads.get_mut(idx)
                    && let Some(updated) =
                        new_thread.with_shv_override(prev_thread.shv_color().index)
                {
                    *new_thread = updated;
                }
            }
            ordered.push(item);
        }
    }
    let mut leftovers: Vec<DiskDesignInput> = by_source.into_values().collect();
    leftovers.sort_by_key(|item| item.slot);
    ordered.extend(leftovers);
    for (idx, item) in ordered.iter_mut().enumerate() {
        item.slot = (idx + 1) as u8;
    }
    ordered
}

pub(super) fn file_snapshot(path: PathBuf) -> Option<FolderFileSnapshot> {
    let meta = fs::metadata(&path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let modified_ns = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos());
    Some(FolderFileSnapshot {
        path,
        modified_ns,
        len: meta.len(),
    })
}

pub(super) fn is_generated_preview_svg_file(path: &Path) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut buf = [0u8; 1024];
    let Ok(n) = std::io::Read::read(&mut file, &mut buf) else {
        return false;
    };
    let head = String::from_utf8_lossy(&buf[..n]);
    head.contains("data-designer1-generated=")
}

pub(super) fn snapshot_folder_design_files(root: &Path) -> Vec<FolderFileSnapshot> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let is_d1_toml = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.to_ascii_lowercase().ends_with(".d1.toml"));
        let is_svg = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"));
        if !(is_supported_design_path(&path) || is_d1_toml) {
            continue;
        }
        if is_svg && is_generated_preview_svg_file(&path) {
            continue;
        }
        if let Some(snap) = file_snapshot(path) {
            out.push(snap);
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

pub(super) fn snapshot_single_source_files(path: &Path) -> Vec<FolderFileSnapshot> {
    let mut out = Vec::new();
    if let Some(snap) = file_snapshot(path.to_path_buf()) {
        out.push(snap);
    }
    if is_svg_path(path) {
        let sidecar = sidecar_recipe_path(path);
        if let Some(snap) = file_snapshot(sidecar) {
            out.push(snap);
        }
    }
    out
}
