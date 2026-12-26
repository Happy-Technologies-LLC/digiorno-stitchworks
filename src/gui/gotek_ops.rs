//! Gotek device discovery, debounced slot inspection, empty-slot scanning,
//! background slot writes/verification, and slot preview/extraction.

use super::{Designer1App, LcdView, StashedFolderWorkspace, design_count};
use crate::disk::{DiskDesignInput, build_menu_assets, export_disk_from_designs};
use crate::gotek::{
    SLOT_COUNT, SlotDesignFile, SlotInspection, create_designer_disk_image,
    create_updated_designer_menu_image, discover_gotek_devices, extract_slot_files,
    gotek_device_paths_match, gotek_slot_count_for_size, inspect_slot, read_slot, read_slot_file,
    verify_slot, write_slot,
};
use crate::shv::{decode_stitch_path, parse_generated_shv};
use crate::transform::DesignTransform;
use eframe::egui;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

pub(super) const GOTEK_INSPECTION_DEBOUNCE: Duration = Duration::from_millis(250);
pub(super) const GOTEK_INSPECTION_POLL: Duration = Duration::from_millis(40);

pub(super) struct GotekInspectionMessage {
    pub(super) generation: u64,
    pub(super) device: PathBuf,
    pub(super) slot: u16,
    pub(super) result: Result<SlotInspection, String>,
}

#[derive(Debug, Clone)]
pub(super) struct GotekEmptyScan {
    pub(super) device: PathBuf,
    pub(super) next_slot: u16,
    pub(super) slot_limit: u16,
    pub(super) remaining: u16,
    pub(super) checked: u16,
    pub(super) generation: u64,
}

pub(super) enum GotekWriteUpdate {
    Progress { fraction: f32, message: String },
    Finished(Result<String, String>),
}

pub(super) struct GotekWriteJob {
    pub(super) slot: u16,
    pub(super) rx: Receiver<GotekWriteUpdate>,
    pub(super) fraction: f32,
    pub(super) message: String,
}

#[derive(Debug, Clone)]
pub(super) struct PendingGotekConfirm {
    pub(super) device: PathBuf,
    pub(super) slot: u16,
    pub(super) mode: GotekExportMode,
    pub(super) warning: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GotekExportMode {
    SingleMenu,
    Menu1,
    Menu2,
    Menu3,
    Menu4,
}

impl GotekExportMode {
    pub(super) const ALL: [Self; 5] = [
        Self::SingleMenu,
        Self::Menu1,
        Self::Menu2,
        Self::Menu3,
        Self::Menu4,
    ];

    pub(super) fn short_label(self) -> &'static str {
        match self {
            Self::SingleMenu => "Whole",
            Self::Menu1 => "M1",
            Self::Menu2 => "M2",
            Self::Menu3 => "M3",
            Self::Menu4 => "M4",
        }
    }

    pub(super) fn menu_index(self) -> Option<u8> {
        match self {
            Self::SingleMenu => None,
            Self::Menu1 => Some(1),
            Self::Menu2 => Some(2),
            Self::Menu3 => Some(3),
            Self::Menu4 => Some(4),
        }
    }
}

impl Designer1App {

    pub(super) fn preview_gotek_slot_design(&mut self, device: &Path, slot: u16, entry: &SlotDesignFile) {
        self.error = None;
        let bytes = match read_slot_file(device, slot, &entry.path) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.error = Some(format!(
                    "Failed to read {} from slot {slot:03}: {err:#}",
                    entry.path
                ));
                return;
            }
        };
        let report = match parse_generated_shv(&bytes) {
            Ok(report) => report,
            Err(err) => {
                self.error = Some(format!(
                    "Failed to parse {} from slot {slot:03}: {err:#}",
                    entry.path
                ));
                return;
            }
        };
        if self.stashed_folder.is_none()
            && let Some(disk_root) = self.disk_root.clone()
        {
            self.stashed_folder = Some(StashedFolderWorkspace {
                disk_root,
                disk_designs: self.disk_designs.clone(),
                selected_disk_index: self.selected_disk_index,
                lcd_view: self.lcd_view,
                folder_snapshot: self.folder_snapshot.clone(),
                folder_changed_on_disk: self.folder_changed_on_disk,
            });
        }

        let (design, steps) = decode_stitch_path(&bytes, &report);
        let preview =
            bytes[report.preview_offset..report.preview_offset + report.preview_length].to_vec();
        self.input_path = None;
        self.source_snapshot.clear();
        self.source_changed_on_disk = false;
        self.svg_report = None;
        self.selected_svg_element = None;
        self.hovered_svg_element = None;
        self.loaded_shv_path = None;
        self.disk_root = None;
        self.disk_designs.clear();
        self.selected_disk_index = None;
        self.folder_snapshot.clear();
        self.folder_changed_on_disk = false;
        self.gotek_preview_source = Some((slot, entry.path.clone()));
        self.recipe_undo.clear();
        self.transform = DesignTransform::default();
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
        self.path_view.fit();
        self.auto_select_hoop_for_current_design();
        self.status = format!(
            "Previewing {} from Gotek slot {slot:03} ({})",
            entry.file_name, entry.design_name
        );
    }

    pub(super) fn save_gotek_slot_image(&mut self, device: &Path, slot: u16) {
        let default_name = format!("slot_{slot:03}.img");
        let Some(mut path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .add_filter("Floppy Image", &["img"])
            .set_file_name(&default_name)
            .save_file()
        else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("img");
        }
        match read_slot(device, slot, &path) {
            Ok(_) => {
                if let Some(parent) = path.parent() {
                    self.remember_open_dir(parent);
                }
                self.status = format!("Saved slot {slot:03} to {}", path.display());
                self.error = None;
            }
            Err(err) => {
                self.error = Some(format!("Failed to save slot {slot:03}: {err:#}"));
            }
        }
    }

    pub(super) fn extract_gotek_slot_to_folder(&mut self, device: &Path, slot: u16) {
        let Some(output_dir) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .pick_folder()
        else {
            return;
        };
        match extract_slot_files(device, slot, &output_dir) {
            Ok(_) => {
                self.remember_open_dir(&output_dir);
                self.status = format!("Extracted slot {slot:03} to {}", output_dir.display());
                self.error = None;
            }
            Err(err) => {
                self.error = Some(format!("Failed to extract slot {slot:03}: {err:#}"));
            }
        }
    }

    pub(super) fn pick_gotek_device_file(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .pick_file()
        {
            if let Some(parent) = path.parent() {
                self.remember_open_dir(parent);
            }
            self.gotek_device_path = path.display().to_string();
            self.gotek_pending_confirm = None;
            self.schedule_gotek_slot_inspection(GOTEK_INSPECTION_DEBOUNCE);
        }
    }

    pub(super) fn refresh_gotek_devices(&mut self) {
        match discover_gotek_devices() {
            Ok((devices, warning)) => {
                self.gotek_devices = devices;
                self.gotek_discovery_warning = warning;
            }
            Err(err) => {
                self.gotek_devices.clear();
                self.gotek_discovery_warning =
                    Some(format!("Gotek device discovery failed: {err:#}"));
            }
        }
        if self.gotek_device_path.trim().is_empty()
            && let Some(candidate) = self.gotek_devices.first()
        {
            self.gotek_device_path = candidate.path.display().to_string();
        }
        self.schedule_gotek_slot_inspection(GOTEK_INSPECTION_DEBOUNCE);
    }

    pub(super) fn current_gotek_device(&self) -> Option<PathBuf> {
        let path = self.gotek_device_path.trim();
        (!path.is_empty()).then(|| PathBuf::from(path))
    }

    pub(super) fn gotek_slot_limit(&self) -> u16 {
        let selected = Path::new(self.gotek_device_path.trim());
        let detected = self
            .gotek_devices
            .iter()
            .find(|candidate| gotek_device_paths_match(&candidate.path, selected))
            .and_then(|candidate| candidate.check.slot_count)
            .or_else(|| {
                fs::metadata(selected)
                    .ok()
                    .filter(|metadata| metadata.is_file())
                    .map(|metadata| gotek_slot_count_for_size(metadata.len()))
            })
            .unwrap_or(SLOT_COUNT as u64);
        detected.clamp(1, SLOT_COUNT as u64) as u16
    }

    pub(super) fn select_gotek_slot(&mut self, slot: u16, delay: Duration) {
        let limit = self.gotek_slot_limit();
        self.gotek_slot = slot.min(limit.saturating_sub(1));
        self.schedule_gotek_slot_inspection(delay);
    }

    pub(super) fn schedule_gotek_slot_inspection(&mut self, delay: Duration) {
        self.schedule_selected_gotek_slot(delay, false);
    }

    pub(super) fn force_gotek_slot_inspection(&mut self) {
        self.schedule_selected_gotek_slot(Duration::ZERO, true);
    }

    pub(super) fn schedule_selected_gotek_slot(&mut self, delay: Duration, force: bool) {
        self.gotek_empty_scan = None;
        self.gotek_inspection_generation = self.gotek_inspection_generation.wrapping_add(1);
        self.gotek_inspection_target = None;
        self.gotek_inspection_due = None;
        self.gotek_slot_inspection_error = None;

        let Some(device) = self.current_gotek_device() else {
            self.gotek_slot_inspection = None;
            return;
        };
        let limit = self.gotek_slot_limit();
        self.gotek_slot = self.gotek_slot.min(limit.saturating_sub(1));
        let key = (device.clone(), self.gotek_slot);
        if force {
            self.gotek_slot_cache.remove(&key);
        }
        if let Some(cached) = self.gotek_slot_cache.get(&key).cloned() {
            self.gotek_slot_inspection = Some(cached);
            return;
        }

        self.gotek_slot_inspection = None;
        self.gotek_inspection_target = Some(key);
        self.gotek_inspection_due = Some(Instant::now() + delay);
    }

    pub(super) fn start_gotek_empty_scan(&mut self) {
        self.error = None;
        let Some(device) = self.current_gotek_device() else {
            self.error =
                Some("Select a Gotek device before scanning for an empty slot.".to_owned());
            return;
        };
        let slot_limit = self.gotek_slot_limit();
        if slot_limit <= 1 {
            self.status = "There are no other slots to scan.".to_owned();
            return;
        }

        self.gotek_inspection_generation = self.gotek_inspection_generation.wrapping_add(1);
        let generation = self.gotek_inspection_generation;
        self.gotek_inspection_target = None;
        self.gotek_inspection_due = None;
        self.gotek_slot_inspection_error = None;
        self.gotek_empty_scan = Some(GotekEmptyScan {
            device,
            next_slot: advance_slot_number(self.gotek_slot, slot_limit),
            slot_limit,
            remaining: slot_limit - 1,
            checked: 0,
            generation,
        });
        self.status = "Scanning for the next empty Gotek slot…".to_owned();
        self.advance_gotek_empty_scan();
    }

    pub(super) fn cancel_gotek_empty_scan(&mut self) {
        if self.gotek_empty_scan.take().is_some() {
            self.gotek_inspection_generation = self.gotek_inspection_generation.wrapping_add(1);
            self.gotek_inspection_target = None;
            self.gotek_inspection_due = None;
            self.status = "Empty-slot scan canceled.".to_owned();
        }
    }

    pub(super) fn advance_gotek_empty_scan(&mut self) {
        loop {
            let next = {
                let Some(scan) = self.gotek_empty_scan.as_mut() else {
                    return;
                };
                if scan.remaining == 0 {
                    None
                } else {
                    let slot = scan.next_slot;
                    scan.next_slot = advance_slot_number(slot, scan.slot_limit);
                    scan.remaining -= 1;
                    scan.checked += 1;
                    Some((scan.device.clone(), slot, scan.generation, scan.checked))
                }
            };

            let Some((device, slot, generation, _checked)) = next else {
                let checked = self
                    .gotek_empty_scan
                    .as_ref()
                    .map_or(0, |scan| scan.checked);
                self.gotek_empty_scan = None;
                self.gotek_inspection_target = None;
                self.gotek_inspection_due = None;
                self.status = format!("No empty slot found · {checked} checked");
                return;
            };

            let key = (device.clone(), slot);
            if let Some(cached) = self.gotek_slot_cache.get(&key).cloned() {
                if slot_is_available(&cached) {
                    self.finish_gotek_empty_scan(cached);
                    return;
                }
                continue;
            }

            self.gotek_inspection_target = Some((device, slot));
            self.gotek_inspection_due = Some(Instant::now());
            self.gotek_inspection_generation = generation;
            return;
        }
    }

    pub(super) fn finish_gotek_empty_scan(&mut self, inspection: SlotInspection) {
        let checked = self
            .gotek_empty_scan
            .as_ref()
            .map_or(0, |scan| scan.checked);
        self.gotek_slot = inspection.slot;
        self.gotek_slot_inspection = Some(inspection);
        self.gotek_slot_inspection_error = None;
        self.gotek_empty_scan = None;
        self.gotek_inspection_target = None;
        self.gotek_inspection_due = None;
        self.status = format!(
            "Empty slot {:03} selected · {checked} checked",
            self.gotek_slot
        );
    }

    pub(super) fn update_gotek_slot_inspection(&mut self, ctx: &egui::Context) {
        while let Ok(message) = self.gotek_inspection_rx.try_recv() {
            self.gotek_inspection_loading = false;
            if message.generation != self.gotek_inspection_generation {
                continue;
            }
            if self.gotek_inspection_target.as_ref()
                == Some(&(message.device.clone(), message.slot))
            {
                self.gotek_inspection_target = None;
            }

            match message.result {
                Ok(inspection) => {
                    self.gotek_slot_cache.insert(
                        (inspection.device.clone(), inspection.slot),
                        inspection.clone(),
                    );
                    let scanning = self.gotek_empty_scan.as_ref().is_some_and(|scan| {
                        scan.generation == message.generation && scan.device == message.device
                    });
                    if scanning {
                        if slot_is_available(&inspection) {
                            self.finish_gotek_empty_scan(inspection);
                        } else {
                            self.advance_gotek_empty_scan();
                        }
                    } else if self.current_gotek_device().as_deref()
                        == Some(message.device.as_path())
                        && self.gotek_slot == message.slot
                    {
                        self.gotek_slot_inspection = Some(inspection);
                    }
                }
                Err(err) => {
                    if self.gotek_empty_scan.as_ref().is_some_and(|scan| {
                        scan.generation == message.generation && scan.device == message.device
                    }) {
                        self.gotek_empty_scan = None;
                        self.error = Some(format!(
                            "Empty-slot scan failed while reading slot {}: {err}",
                            message.slot
                        ));
                        self.status = "Empty-slot scan failed.".to_owned();
                    } else {
                        self.gotek_slot_inspection_error = Some(err);
                    }
                }
            }
        }

        if self.gotek_inspection_loading {
            ctx.request_repaint_after(GOTEK_INSPECTION_POLL);
            return;
        }
        let Some(due) = self.gotek_inspection_due else {
            return;
        };
        let now = Instant::now();
        if due > now {
            ctx.request_repaint_after(due - now);
            return;
        }

        self.gotek_inspection_due = None;
        let Some((device, slot)) = self.gotek_inspection_target.clone() else {
            return;
        };
        let generation = self.gotek_inspection_generation;
        let tx = self.gotek_inspection_tx.clone();
        self.gotek_inspection_loading = true;
        std::thread::spawn(move || {
            let result = inspect_slot(&device, slot).map_err(|err| format!("{err:#}"));
            let _ = tx.send(GotekInspectionMessage {
                generation,
                device,
                slot,
                result,
            });
        });
        ctx.request_repaint_after(GOTEK_INSPECTION_POLL);
    }

    pub(super) fn can_write_gotek_slot(&self) -> bool {
        if self.current_gotek_device().is_none() || self.gotek_write_job.is_some() {
            return false;
        }
        if self.disk_root.is_some() {
            !self.gotek_scope_designs().is_empty()
                && (self.gotek_export_mode.menu_index().is_none()
                    || self
                        .gotek_slot_inspection
                        .as_ref()
                        .is_some_and(|inspection| {
                            inspection.designer1_disk
                                && inspection.slot == self.gotek_slot
                                && self.current_gotek_device().as_deref()
                                    == Some(inspection.device.as_path())
                        }))
        } else {
            self.design.is_some()
        }
    }

    pub(super) fn gotek_expected_labels(&self) -> Vec<String> {
        if self.disk_root.is_some() {
            self.gotek_scope_designs()
                .iter()
                .map(|design| design.label.clone())
                .collect()
        } else if let Some(design) = &self.design {
            vec![self.effective_export_base_name(design)]
        } else {
            Vec::new()
        }
    }

    pub(super) fn gotek_write_warning(&self) -> Option<String> {
        let inspection = self.gotek_slot_inspection.as_ref()?;
        if self.current_gotek_device().as_deref() != Some(inspection.device.as_path())
            || inspection.slot != self.gotek_slot
        {
            return None;
        }
        if !inspection.valid_fat12_1440 {
            return None;
        }
        if !inspection.designer1_disk {
            return Some(format!(
                "Slot {:03} contains a non-Designer 1 FAT12 disk that will be overwritten.",
                self.gotek_slot
            ));
        }
        let expected = self.gotek_expected_labels();
        let target_menu = if self.disk_root.is_some() {
            self.gotek_export_mode.menu_index()
        } else {
            None
        };
        let existing = if let Some(menu_index) = target_menu {
            inspection
                .menu(menu_index)
                .map(|menu| menu.design_names.as_slice())
                .unwrap_or(&[])
        } else {
            inspection.design_names.as_slice()
        };
        let comparison = compare_design_names(existing, &expected);
        if !comparison.removed.is_empty() {
            return Some(format!(
                "This write will remove {}: {}.",
                design_count(comparison.removed.len()),
                comparison.removed.join(", ")
            ));
        }
        None
    }

    pub(super) fn request_gotek_write(&mut self) {
        self.error = None;
        if self.disk_root.is_none() && self.design.is_none() {
            self.error = Some("Load a design or open a disk folder first.".to_owned());
            return;
        }
        let Some(device) = self.current_gotek_device() else {
            self.error = Some("Enter a Gotek device path or bank file.".to_owned());
            return;
        };
        let effective_mode = if self.disk_root.is_some() {
            self.gotek_export_mode
        } else {
            GotekExportMode::SingleMenu
        };
        if self.disk_root.is_some()
            && let Some(menu) = effective_mode.menu_index()
            && self.gotek_scope_designs().is_empty()
        {
            self.error = Some(format!("This folder has no designs for Menu {menu}."));
            return;
        }
        if !self.can_write_gotek_slot() {
            self.error = Some(
                "Wait for a complete Designer 1 slot inspection, or switch scope to Whole."
                    .to_owned(),
            );
            return;
        }
        if let Some(warning) = self.gotek_write_warning() {
            self.gotek_pending_confirm = Some(PendingGotekConfirm {
                device,
                slot: self.gotek_slot,
                mode: effective_mode,
                warning,
            });
            self.status = "Confirm overwrite in the Gotek inspector.".to_owned();
            return;
        }
        self.start_gotek_write_job_for(device, self.gotek_slot, effective_mode);
    }

    pub(super) fn start_gotek_write_job_for(&mut self, device: PathBuf, slot: u16, mode: GotekExportMode) {
        self.error = None;
        let options = self.disk_options();
        let (root, temp_stage_dir, disk_designs) = if let Some(root) = self.disk_root.clone() {
            (root, None, self.gotek_scope_designs().to_vec())
        } else if let Some(design) = self.design.clone() {
            let label = self.effective_export_base_name(&design);
            let source = self
                .input_path
                .clone()
                .or_else(|| self.loaded_shv_path.clone())
                .unwrap_or_else(|| PathBuf::from(format!("{label}.shv")));
            let stage_dir = temp_gotek_stage_dir(slot);
            let single = DiskDesignInput {
                slot: 1,
                source,
                label,
                design,
            };
            (stage_dir.clone(), Some(stage_dir), vec![single])
        } else {
            self.error = Some("Load a design or open a disk folder first.".to_owned());
            return;
        };
        let inspection = self.gotek_slot_inspection.clone();
        let image = temp_gotek_image_path(slot);
        let (tx, rx) = mpsc::channel();

        self.gotek_write_job = Some(GotekWriteJob {
            slot,
            rx,
            fraction: 0.1,
            message: "Preparing disk image…".to_owned(),
        });
        self.status = format!("Writing Gotek slot {slot:03}…");

        std::thread::spawn(move || {
            let run_write = || -> anyhow::Result<String> {
                let _ = tx.send(GotekWriteUpdate::Progress {
                    fraction: 0.25,
                    message: "Building SHV/MHV image…".to_owned(),
                });
                if let Some(stage) = &temp_stage_dir {
                    fs::create_dir_all(stage)?;
                }
                match mode.menu_index() {
                    None => {
                        let export = export_disk_from_designs(&root, &disk_designs, &options)?;
                        create_designer_disk_image(&root, &export.written_files, &image, None)?;
                        write_and_verify_slot(&device, slot, &image, &tx)?;
                        Ok(format!("Slot {slot:03} written and verified"))
                    }
                    Some(menu_index) => {
                        let current = inspection
                            .as_ref()
                            .filter(|ins| {
                                ins.device == device && ins.slot == slot && ins.designer1_disk
                            })
                            .ok_or_else(|| {
                                anyhow::anyhow!(
                                    "Inspect the selected complete Designer 1 slot before using targeted menu mode"
                                )
                            })?;
                        let menu_label = current
                            .menu(menu_index)
                            .and_then(|menu| menu.label.clone())
                            .ok_or_else(|| {
                                anyhow::anyhow!(
                                    "Could not read the existing Menu {menu_index} label; refusing to update it without changing MENU_SEL.PHV"
                                )
                            })?;
                        let assets =
                            build_menu_assets(menu_index, &disk_designs, &options, &menu_label)?;
                        let replacements = assets
                            .into_iter()
                            .map(|asset| {
                                (
                                    asset.relative_path.to_string_lossy().replace('\\', "/"),
                                    asset.bytes,
                                )
                            })
                            .collect::<Vec<_>>();
                        create_updated_designer_menu_image(
                            &device,
                            slot,
                            menu_index,
                            &replacements,
                            &image,
                        )?;
                        write_and_verify_slot(&device, slot, &image, &tx)?;
                        Ok(format!(
                            "Slot {slot:03} · Menu {menu_index} written and verified"
                        ))
                    }
                }
            };

            let outcome = run_write().map_err(|err| format!("{err:#}"));
            let _ = fs::remove_file(&image);
            if let Some(stage) = &temp_stage_dir {
                let _ = fs::remove_dir_all(stage);
            }
            let _ = tx.send(GotekWriteUpdate::Finished(outcome));
        });
    }

    pub(super) fn update_gotek_write_job(&mut self, ctx: &egui::Context) {
        let mut finished: Option<Result<String, String>> = None;
        if let Some(job) = &mut self.gotek_write_job {
            while let Ok(msg) = job.rx.try_recv() {
                match msg {
                    GotekWriteUpdate::Progress { fraction, message } => {
                        job.fraction = fraction;
                        job.message = message;
                    }
                    GotekWriteUpdate::Finished(res) => {
                        finished = Some(res);
                    }
                }
            }
        }
        if let Some(result) = finished {
            self.gotek_write_job = None;
            match result {
                Ok(status) => {
                    self.status = status;
                    self.error = None;
                    self.force_gotek_slot_inspection();
                }
                Err(err) => {
                    self.error = Some(err);
                    self.status = "Gotek export failed.".to_owned();
                }
            }
        } else if self.gotek_write_job.is_some() {
            ctx.request_repaint_after(GOTEK_INSPECTION_POLL);
        }
    }
}

pub(super) fn write_and_verify_slot(
    device: &Path,
    slot: u16,
    image: &Path,
    tx: &Sender<GotekWriteUpdate>,
) -> anyhow::Result<()> {
    let _ = tx.send(GotekWriteUpdate::Progress {
        fraction: 0.55,
        message: "Writing disk…".to_owned(),
    });
    write_slot(device, slot, image)?;
    let _ = tx.send(GotekWriteUpdate::Progress {
        fraction: 0.85,
        message: "Verifying…".to_owned(),
    });
    let verify = verify_slot(device, slot, image)?;
    if !verify.ok {
        anyhow::bail!(
            "Gotek slot verification failed: local {} device {}",
            verify.local_sha256,
            verify.device_sha256
        );
    }
    Ok(())
}

pub(super) fn advance_slot_number(slot: u16, slot_limit: u16) -> u16 {
    if slot + 1 < slot_limit { slot + 1 } else { 0 }
}

pub(super) fn slot_is_available(inspection: &SlotInspection) -> bool {
    !inspection.valid_fat12_1440 || !inspection.designer1_disk || inspection.design_names.is_empty()
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct GotekSlotComparison {
    pub(super) replaced: Vec<String>,
    pub(super) added: Vec<String>,
    pub(super) removed: Vec<String>,
}

pub(super) fn compare_design_names(existing: &[String], expected: &[String]) -> GotekSlotComparison {
    let existing = design_name_map(existing);
    let expected = design_name_map(expected);
    let mut comparison = GotekSlotComparison::default();

    for (key, expected_names) in &expected {
        let existing_count = existing.get(key).map_or(0, Vec::len);
        let replaced_count = existing_count.min(expected_names.len());
        comparison
            .replaced
            .extend(expected_names[..replaced_count].iter().cloned());
        comparison
            .added
            .extend(expected_names[replaced_count..].iter().cloned());
    }
    for (key, existing_names) in &existing {
        let expected_count = expected.get(key).map_or(0, Vec::len);
        let replaced_count = expected_count.min(existing_names.len());
        comparison
            .removed
            .extend(existing_names[replaced_count..].iter().cloned());
    }

    comparison
        .replaced
        .sort_by_key(|name| name.to_ascii_uppercase());
    comparison
        .added
        .sort_by_key(|name| name.to_ascii_uppercase());
    comparison
        .removed
        .sort_by_key(|name| name.to_ascii_uppercase());
    comparison
}

pub(super) fn design_name_map(names: &[String]) -> BTreeMap<String, Vec<String>> {
    let mut grouped = BTreeMap::<String, Vec<String>>::new();
    for name in names {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        grouped
            .entry(name.to_ascii_uppercase())
            .or_default()
            .push(name.to_owned());
    }
    grouped
}

pub(super) fn temp_gotek_image_path(slot: u16) -> PathBuf {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    std::env::temp_dir().join(format!(
        "designer1-gotek-slot-{slot:03}-{}-{nonce}.img",
        std::process::id()
    ))
}

pub(super) fn temp_gotek_stage_dir(slot: u16) -> PathBuf {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    std::env::temp_dir().join(format!(
        "designer1-gotek-stage-{slot:03}-{}-{nonce}",
        std::process::id()
    ))
}
