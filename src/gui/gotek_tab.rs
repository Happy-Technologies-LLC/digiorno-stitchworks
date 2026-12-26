//! Gotek inspector tab UI: device/slot controls, write confirmation, and slot inspection card.

use super::gotek_ops::{GOTEK_INSPECTION_DEBOUNCE, GotekExportMode, compare_design_names};
use super::{COMPACT_ICON_SIZE, Designer1App, design_count, icon_text};
use crate::disk::MAX_MENU_DESIGNS;
use crate::gotek::{SlotDesignFile, gotek_device_paths_match};
use crate::gui_theme::{StudioTheme, card_frame, segmented_control};
use eframe::egui;
use egui::{Color32, CursorIcon, Margin, Pos2, Rect, Sense, Stroke, Vec2};
use egui_phosphor::regular as icons;
use std::path::{Path, PathBuf};
use std::time::Duration;

impl Designer1App {

    pub(super) fn show_gotek_tab(&mut self, ui: &mut egui::Ui, theme: &StudioTheme) {
        if let Some(warning) = &self.gotek_discovery_warning {
            ui.add(
                egui::Label::new(egui::RichText::new(warning).color(theme.warn_fg))
                    .selectable(true),
            );
        }
        let mut inspect_delay = None;
        let mut selected_slot = None;
        let mut force_inspect = false;
        let mut start_empty_scan = false;
        let mut cancel_empty_scan = false;

        card_frame(theme).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Device / Bank");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Browse…").clicked() {
                        self.pick_gotek_device_file();
                    }
                    if ui
                        .small_button(icon_text(icons::ARROWS_CLOCKWISE, COMPACT_ICON_SIZE))
                        .on_hover_text("Refresh Gotek devices")
                        .clicked()
                    {
                        self.refresh_gotek_devices();
                    }
                });
            });
            ui.add_space(4.0);

            if self.gotek_devices.is_empty() {
                ui.label(egui::RichText::new("No initialized Gotek USB devices detected.").weak());
            } else {
                let selected = self
                    .gotek_devices
                    .iter()
                    .find(|candidate| {
                        gotek_device_paths_match(
                            &candidate.path,
                            Path::new(self.gotek_device_path.trim()),
                        )
                    })
                    .map(|candidate| candidate.label.clone())
                    .unwrap_or_else(|| "Select device…".to_owned());
                egui::ComboBox::from_id_salt("gotek_device")
                    .width(ui.available_width())
                    .selected_text(selected)
                    .show_ui(ui, |ui| {
                        for candidate in self.gotek_devices.clone() {
                            if ui
                                .selectable_label(
                                    gotek_device_paths_match(
                                        &candidate.path,
                                        Path::new(self.gotek_device_path.trim()),
                                    ),
                                    &candidate.label,
                                )
                                .clicked()
                            {
                                self.gotek_device_path = candidate.path.display().to_string();
                                inspect_delay = Some(GOTEK_INSPECTION_DEBOUNCE);
                            }
                        }
                    });
            }

            let response = ui.add(
                egui::TextEdit::singleline(&mut self.gotek_device_path)
                    .desired_width(f32::INFINITY)
                    .hint_text("/dev/sdX, \\\\.\\PhysicalDriveN, or bank.img"),
            );
            if response.changed() {
                inspect_delay = Some(GOTEK_INSPECTION_DEBOUNCE);
            } else if response.lost_focus() {
                inspect_delay = Some(Duration::ZERO);
            }
        });

        ui.add_space(6.0);
        let slot_limit = self.gotek_slot_limit();
        card_frame(theme).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong("Slot");
                if ui
                    .add_enabled(
                        self.gotek_slot > 0,
                        egui::Button::new(icon_text(icons::CARET_LEFT, COMPACT_ICON_SIZE)),
                    )
                    .on_hover_text("Previous slot")
                    .clicked()
                {
                    selected_slot = Some(self.gotek_slot - 1);
                }
                if ui
                    .add(
                        egui::DragValue::new(&mut self.gotek_slot)
                            .range(0..=slot_limit.saturating_sub(1)),
                    )
                    .changed()
                {
                    inspect_delay = Some(GOTEK_INSPECTION_DEBOUNCE);
                }
                if ui
                    .add_enabled(
                        self.gotek_slot + 1 < slot_limit,
                        egui::Button::new(icon_text(icons::CARET_RIGHT, COMPACT_ICON_SIZE)),
                    )
                    .on_hover_text("Next slot")
                    .clicked()
                {
                    selected_slot = Some(self.gotek_slot + 1);
                }
                if ui
                    .small_button(icon_text(icons::ARROWS_CLOCKWISE, COMPACT_ICON_SIZE))
                    .on_hover_text("Refresh slot")
                    .clicked()
                {
                    force_inspect = true;
                }
                if let Some(scan) = &self.gotek_empty_scan {
                    if ui.small_button("Stop").clicked() {
                        cancel_empty_scan = true;
                    }
                    ui.label(egui::RichText::new(format!("{}…", scan.checked)).weak());
                } else if ui
                    .small_button(format!("Next Empty {}", icons::SKIP_FORWARD))
                    .on_hover_text("Find the next unformatted, non-Designer, or design-free slot.")
                    .clicked()
                {
                    start_empty_scan = true;
                }
            });

            // Hardware-style 8-slot page minimap (4 x 2 mini-cards)
            if let Some(device) = self.current_gotek_device() {
                ui.add_space(6.0);
                let page_start = (self.gotek_slot / 8) * 8;
                let page_end = (page_start + 8).min(slot_limit);
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "Slots {:03}–{:03}",
                            page_start,
                            page_end.saturating_sub(1)
                        ))
                        .monospace()
                        .weak(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let has_next_page = page_start + 8 < slot_limit;
                        if ui
                            .add_enabled(
                                has_next_page,
                                egui::Button::new(icon_text(
                                    icons::CARET_DOUBLE_RIGHT,
                                    COMPACT_ICON_SIZE,
                                )),
                            )
                            .on_hover_text("Next 8 slots")
                            .clicked()
                        {
                            selected_slot =
                                Some((page_start + 8).min(slot_limit.saturating_sub(1)));
                        }
                        if ui
                            .add_enabled(
                                page_start >= 8,
                                egui::Button::new(icon_text(
                                    icons::CARET_DOUBLE_LEFT,
                                    COMPACT_ICON_SIZE,
                                )),
                            )
                            .on_hover_text("Previous 8 slots")
                            .clicked()
                        {
                            selected_slot = Some(page_start.saturating_sub(8));
                        }
                    });
                });
                ui.add_space(4.0);

                for row in 0..2u16 {
                    let row_start = page_start + row * 4;
                    if row_start >= page_end {
                        break;
                    }
                    ui.columns(4, |cols| {
                        for col in 0..4usize {
                            let slot = row_start + col as u16;
                            if slot >= page_end {
                                continue;
                            }
                            let is_sel = slot == self.gotek_slot;
                            let cached = self.gotek_slot_cache.get(&(device.clone(), slot));
                            let status_color = match cached {
                                Some(ins) if ins.designer1_disk && !ins.design_names.is_empty() => {
                                    Some(theme.success_fg)
                                }
                                Some(ins) if ins.valid_fat12_1440 => Some(theme.warn_fg),
                                Some(_) => Some(Color32::from_gray(120)),
                                None => None,
                            };
                            let fill = if is_sel {
                                theme.elevated_segment_fill
                            } else {
                                theme.recessed_fill
                            };
                            let stroke = if is_sel {
                                Stroke::new(1.5, theme.accent_fill)
                            } else {
                                Stroke::new(1.0, theme.card_stroke)
                            };
                            let card_resp = cols[col]
                                .vertical_centered(|ui| {
                                    egui::Frame::NONE
                                        .fill(fill)
                                        .stroke(stroke)
                                        .corner_radius(5.0)
                                        .inner_margin(Margin::symmetric(4, 4))
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.vertical_centered(|ui| {
                                                let mut txt =
                                                    egui::RichText::new(format!("{slot:03}"))
                                                        .monospace();
                                                if is_sel {
                                                    txt = txt.strong().color(theme.accent_text);
                                                }
                                                ui.label(txt);
                                            });
                                        })
                                        .response
                                })
                                .inner
                                .interact(Sense::click())
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text(match cached {
                                    Some(ins) if ins.designer1_disk => format!(
                                        "Slot {slot:03}: {}",
                                        design_count(ins.design_names.len())
                                    ),
                                    Some(ins) if ins.valid_fat12_1440 => {
                                        format!("Slot {slot:03}: FAT12 (non-Designer 1)")
                                    }
                                    Some(_) => format!("Slot {slot:03}: Empty / unformatted"),
                                    None => format!("Slot {slot:03}: Not inspected"),
                                });
                            if let Some(col_bar) = status_color {
                                let bar = Rect::from_min_max(
                                    Pos2::new(
                                        card_resp.rect.left() + 4.0,
                                        card_resp.rect.bottom() - 3.5,
                                    ),
                                    Pos2::new(
                                        card_resp.rect.right() - 4.0,
                                        card_resp.rect.bottom() - 1.0,
                                    ),
                                );
                                cols[col].painter().rect_filled(bar, 1.5, col_bar);
                            }
                            if card_resp.clicked() {
                                selected_slot = Some(slot);
                            }
                        }
                    });
                    if row == 0 {
                        ui.add_space(4.0);
                    }
                }
            }
        });

        if let Some(slot) = selected_slot {
            self.gotek_pending_confirm = None;
            self.select_gotek_slot(slot, GOTEK_INSPECTION_DEBOUNCE);
        } else if force_inspect {
            self.gotek_pending_confirm = None;
            self.force_gotek_slot_inspection();
        } else if let Some(delay) = inspect_delay {
            self.gotek_pending_confirm = None;
            self.schedule_gotek_slot_inspection(delay);
        }
        if cancel_empty_scan {
            self.cancel_gotek_empty_scan();
        } else if start_empty_scan {
            self.gotek_pending_confirm = None;
            self.start_gotek_empty_scan();
        }

        if self.disk_root.is_some() {
            ui.add_space(6.0);
            card_frame(theme).show(ui, |ui| {
                ui.strong("Upload Scope");
                ui.add_space(4.0);
                let scopes = GotekExportMode::ALL
                    .into_iter()
                    .map(|mode| (mode, mode.short_label()))
                    .collect::<Vec<_>>();
                if segmented_control(
                    ui,
                    theme,
                    "gotek_upload_scope",
                    &mut self.gotek_export_mode,
                    &scopes,
                ) {
                    self.gotek_pending_confirm = None;
                }
                ui.add_space(4.0);
                if let Some(menu_index) = self.gotek_export_mode.menu_index() {
                    if self.disk_designs.len() <= MAX_MENU_DESIGNS {
                        ui.label(format!("Replace Menu {menu_index} only"));
                    } else if self.gotek_scope_designs().is_empty() {
                        ui.label(format!("This folder has no designs for Menu {menu_index}"));
                    } else {
                        ui.label(format!(
                            "Replace Menu {menu_index} only, with this folder's Menu {menu_index} designs"
                        ));
                    }
                } else {
                    ui.label("Replace all menus and files in this slot");
                }
            });
        } else if self.design.is_some() {
            ui.add_space(6.0);
            card_frame(theme).show(ui, |ui| {
                ui.strong("Single-Design Upload");
                ui.add_space(3.0);
                ui.label(
                    egui::RichText::new(
                        "Writes the active design into Menu 1, Slot 1 of the selected Gotek slot.",
                    )
                    .small()
                    .weak(),
                );
            });
        }

        ui.add_space(6.0);
        self.show_gotek_slot_info(ui, theme);

        if self.disk_root.is_some() || self.design.is_some() {
            ui.add_space(6.0);
            self.show_gotek_write_controls(ui);
        }
    }

    pub(super) fn show_gotek_write_controls(&mut self, ui: &mut egui::Ui) {
        if let Some(job) = &self.gotek_write_job {
            egui::Frame::group(ui.style())
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "Writing Slot {:03}: {}",
                            job.slot, job.message
                        ))
                        .strong(),
                    );
                    ui.add(egui::ProgressBar::new(job.fraction).show_percentage());
                });
            return;
        }

        if let Some(confirm) = self.gotek_pending_confirm.clone() {
            egui::Frame::NONE
                .fill(Color32::from_rgba_unmultiplied(234, 179, 8, 28))
                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(234, 179, 8)))
                .corner_radius(6.0)
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        format!(
                            "Slot {:03} ({}) on {}: {}",
                            confirm.slot,
                            confirm.mode.short_label(),
                            confirm.device.display(),
                            confirm.warning
                        ),
                    );
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let btn = egui::Button::new(
                            egui::RichText::new("Confirm Overwrite")
                                .strong()
                                .color(Color32::from_rgb(20, 20, 20)),
                        )
                        .fill(Color32::from_rgb(230, 168, 40));
                        if ui.add(btn).clicked() {
                            self.gotek_pending_confirm = None;
                            self.start_gotek_write_job_for(
                                confirm.device,
                                confirm.slot,
                                confirm.mode,
                            );
                        }
                        if ui.button("Cancel").clicked() {
                            self.gotek_pending_confirm = None;
                            self.status = "Gotek slot write canceled.".to_owned();
                        }
                    });
                });
            return;
        }

        let ready = self.can_write_gotek_slot();
        let label = format!("Write & Verify Slot {:03}", self.gotek_slot);
        let btn = egui::Button::new(
            egui::RichText::new(label)
                .strong()
                .color(Color32::from_rgb(20, 20, 20)),
        )
        .fill(Color32::from_rgb(230, 168, 40))
        .min_size(Vec2::new(ui.available_width(), 28.0));
        let resp = ui.add_enabled(ready, btn).on_hover_text(if ready {
            "Write and verify the selected slot"
        } else {
            "Select a device and wait for the slot to load"
        });
        if resp.clicked() {
            self.request_gotek_write();
        }
    }

    pub(super) fn show_gotek_slot_info(&mut self, ui: &mut egui::Ui, theme: &StudioTheme) {
        let expected = self.gotek_expected_labels();
        let target_menu = if self.disk_root.is_some() {
            self.gotek_export_mode.menu_index()
        } else {
            None
        };
        let selected_device = self.current_gotek_device();
        let mut return_to_folder = false;
        let mut preview_request: Option<(PathBuf, u16, SlotDesignFile)> = None;
        let mut save_img_req: Option<(PathBuf, u16)> = None;
        let mut extract_req: Option<(PathBuf, u16)> = None;

        card_frame(theme).show(ui, |ui| {
            let scope = target_menu
                .map(|index| format!("Menu {index}"))
                .unwrap_or_else(|| "Whole slot".to_owned());
            ui.horizontal(|ui| {
                ui.strong(format!("Slot {:03} — {scope}", self.gotek_slot));
                if self.stashed_folder.is_some() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .button(format!("{} Return to Folder", icons::ARROW_LEFT))
                            .on_hover_text("Restore the previously open local disk folder")
                            .clicked()
                        {
                            return_to_folder = true;
                        }
                    });
                }
            });

            if let Some(scan) = &self.gotek_empty_scan {
                let target = self
                    .gotek_inspection_target
                    .as_ref()
                    .map(|(_, slot)| *slot)
                    .unwrap_or(scan.next_slot);
                ui.label(
                    egui::RichText::new(format!(
                        "Scanning slot {target} for availability ({} checked)…",
                        scan.checked
                    ))
                    .weak(),
                );
            }
            if let Some(err) = &self.gotek_slot_inspection_error {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(format!("Could not inspect slot: {err}"))
                            .color(theme.warn_fg),
                    )
                    .selectable(true),
                );
                return;
            }
            let Some(inspection) = &self.gotek_slot_inspection else {
                if self.gotek_inspection_loading || self.gotek_inspection_due.is_some() {
                    ui.label("Loading slot…");
                } else {
                    ui.label(egui::RichText::new("Select a device and slot").weak());
                }
                return;
            };

            if !inspection.valid_fat12_1440 {
                ui.label(
                    egui::RichText::new(
                        "Unformatted or incompatible disk. Choose Whole to replace it.",
                    )
                    .weak(),
                );
                return;
            } else if !inspection.designer1_disk {
                ui.label(egui::RichText::new("This disk has no complete Designer 1 menu.").weak());
            } else {
                let label = inspection.label.as_deref().unwrap_or("unlabeled");
                ui.label(format!("Designer 1 disk: {label}"));
                if let Some(title) = inspection
                    .disk_title
                    .as_deref()
                    .filter(|t| !t.trim().is_empty())
                {
                    ui.label(title);
                }
            }

            if let Some(device) = selected_device.as_ref() {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .button(format!("{} Save Slot .img…", icons::FLOPPY_DISK))
                        .on_hover_text("Export this 1.44 MB floppy slot to a standalone .img file")
                        .clicked()
                    {
                        save_img_req = Some((device.clone(), self.gotek_slot));
                    }
                    if ui
                        .button(format!("{} Extract to Folder…", icons::DOWNLOAD_SIMPLE))
                        .on_hover_text("Extract all files from this Gotek slot into a directory")
                        .clicked()
                    {
                        extract_req = Some((device.clone(), self.gotek_slot));
                    }
                });
            }

            let mut show_slot_design_browser = |ui: &mut egui::Ui| {
                for menu in &inspection.menus {
                    if menu.designs.is_empty() && menu.design_names.is_empty() {
                        continue;
                    }
                    let label = menu.label.as_deref().unwrap_or("");
                    let heading = if label.is_empty() {
                        format!("Menu {}", menu.index)
                    } else {
                        format!("Menu {} ({label})", menu.index)
                    };
                    ui.add_space(4.0);
                    ui.strong(heading);
                    if !menu.designs.is_empty() {
                        for (design_idx, entry) in menu.designs.iter().enumerate() {
                            let is_active = self.gotek_preview_source.as_ref().is_some_and(
                                |(src_slot, src_path)| {
                                    *src_slot == inspection.slot && src_path == &entry.path
                                },
                            );
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "M{}:{}",
                                        menu.index,
                                        design_idx + 1
                                    ))
                                    .small()
                                    .color(theme.accent_text),
                                );
                                let display = if entry.design_name.trim().is_empty() {
                                    entry.file_name.as_str()
                                } else {
                                    entry.design_name.as_str()
                                };
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let preview_btn =
                                            egui::Button::new(format!("{} Preview", icons::EYE))
                                                .selected(is_active);
                                        if ui
                                            .add(preview_btn)
                                            .on_hover_text(format!(
                                                "Load {} ({} bytes) into the canvas",
                                                entry.path, entry.size_bytes
                                            ))
                                            .clicked()
                                        {
                                            preview_request = Some((
                                                inspection.device.clone(),
                                                inspection.slot,
                                                entry.clone(),
                                            ));
                                        }
                                        ui.with_layout(
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.add(egui::Label::new(display).truncate())
                                                    .on_hover_text(display);
                                            },
                                        );
                                    },
                                );
                            });
                        }
                    } else {
                        ui.label(menu.design_names.join(", "));
                    }
                }
                if inspection.design_names.is_empty()
                    && inspection.menus.iter().all(|m| m.designs.is_empty())
                {
                    ui.label(egui::RichText::new("No designs found on this slot.").weak());
                }
            };

            // Read-only slot breakdown when no local folder is active
            if self.disk_root.is_none() {
                if inspection.designer1_disk {
                    ui.add_space(4.0);
                    show_slot_design_browser(ui);
                } else if !inspection.files.is_empty() {
                    ui.label(
                        egui::RichText::new(format!("Files on slot: {}", inspection.files.len()))
                            .weak(),
                    );
                }
                return;
            }

            ui.add_space(4.0);
            let existing_names = if let Some(menu_index) = target_menu {
                let menu = inspection.menu(menu_index);
                if let Some(label) = menu.and_then(|menu| menu.label.as_deref()) {
                    ui.label(format!("Menu {menu_index} label: {label}"));
                }
                let names = menu.map(|menu| menu.design_names.as_slice()).unwrap_or(&[]);
                ui.label(format!("Menu {menu_index} · {}", design_count(names.len())));
                if !inspection.designer1_disk {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        "A complete Designer 1 disk is required to replace one menu.",
                    );
                }
                names
            } else {
                ui.label(format!(
                    "{} on this slot",
                    design_count(inspection.design_names.len())
                ));
                inspection.design_names.as_slice()
            };

            let comparison = compare_design_names(existing_names, &expected);
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new(format!(
                        "{} {} replaced",
                        icons::ARROWS_CLOCKWISE,
                        comparison.replaced.len()
                    ))
                    .monospace(),
                );
                ui.label(
                    egui::RichText::new(format!(
                        "{} {} added",
                        icons::PLUS,
                        comparison.added.len()
                    ))
                    .monospace()
                    .color(theme.success_fg),
                );
                let rem_color = if comparison.removed.is_empty() {
                    ui.visuals().weak_text_color()
                } else {
                    ui.visuals().warn_fg_color
                };
                ui.label(
                    egui::RichText::new(format!(
                        "{} {} removed",
                        icons::MINUS,
                        comparison.removed.len()
                    ))
                    .monospace()
                    .color(rem_color),
                );
            });

            show_slot_design_group(ui, "Will be replaced", &comparison.replaced, None);
            show_slot_design_group(ui, "Will be added", &comparison.added, None);
            let removed_heading = target_menu
                .map(|index| format!("Only in Menu {index} — will be removed"))
                .unwrap_or_else(|| "Only on current slot — will be removed".to_owned());
            show_slot_design_group(
                ui,
                &removed_heading,
                &comparison.removed,
                Some(ui.visuals().warn_fg_color),
            );

            if inspection.designer1_disk && !inspection.design_names.is_empty() {
                ui.add_space(4.0);
                egui::CollapsingHeader::new(format!(
                    "Browse slot files ({})",
                    design_count(inspection.design_names.len())
                ))
                .id_salt("gotek_browse_slot_files")
                .show(ui, |ui| {
                    show_slot_design_browser(ui);
                });
            }
        });

        if return_to_folder {
            self.restore_stashed_folder();
        }
        if let Some((device, slot, entry)) = preview_request {
            self.preview_gotek_slot_design(&device, slot, &entry);
        }
        if let Some((device, slot)) = save_img_req {
            self.save_gotek_slot_image(&device, slot);
        }
        if let Some((device, slot)) = extract_req {
            self.extract_gotek_slot_to_folder(&device, slot);
        }
    }
}

pub(super) fn show_slot_design_group(
    ui: &mut egui::Ui,
    heading: &str,
    designs: &[String],
    color: Option<Color32>,
) {
    if designs.is_empty() {
        return;
    }
    ui.add_space(4.0);
    let heading = egui::RichText::new(format!("{heading} ({})", designs.len())).strong();
    if let Some(color) = color {
        ui.label(heading.color(color));
        for design in designs {
            ui.label(egui::RichText::new(format!("• {design}")).color(color));
        }
    } else {
        ui.label(heading);
        for design in designs {
            ui.label(format!("• {design}"));
        }
    }
}
