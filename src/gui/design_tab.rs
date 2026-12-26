//! Right-side inspector router and Design tab (identity, threads, preflight, format options, SHV readback).

use super::{
    CanvasColorMode, Designer1App, InspectorTab, SHV_NAME_MAX_BYTES, format_duration,
    meters_to_yards, mhv_preview_color, mm, paint_color_dot, transform_ui,
};
use crate::color::SHV_PALETTE;
use crate::density::DENSITY_WARNING_PER_MM2;
use crate::gui_theme::{StudioTheme, accent_badge_frame, card_frame, segmented_control};
use crate::model::{InputYAxis, PreflightSeverity, SignatureMode, Thread};
use crate::preview::quantized_thread_index;
use crate::threads::{ThreadBrand, match_thread};
use eframe::egui;
use egui::{Color32, CursorIcon, Sense, Stroke};
use egui_phosphor::regular as icons;
use std::time::Instant;

impl Designer1App {

    pub(super) fn show_inspector(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, theme: &StudioTheme) {
        let compact = ui.available_width() < 21.0 * egui::TextStyle::Body.resolve(ui.style()).size;
        let gotek_tab_label = if compact {
            "Gotek".to_owned()
        } else {
            format!("Gotek {:03}", self.gotek_slot)
        };
        let stitcher_tab_label = match &self.svg_report {
            Some(rep) if !compact => format!("Stitcher ({})", rep.elements.len()),
            _ => "Stitcher".to_owned(),
        };
        let tabs = [
            (InspectorTab::Design, "Design".to_owned()),
            (InspectorTab::Stitcher, stitcher_tab_label),
            (InspectorTab::Gotek, gotek_tab_label),
        ];
        segmented_control(ui, theme, "inspector_tabs", &mut self.inspector_tab, &tabs);
        ui.add_space(6.0);

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| match self.inspector_tab {
                InspectorTab::Design => self.show_design_tab(ui, ctx, theme),
                InspectorTab::Stitcher => self.show_stitcher_tab(ui, theme),
                InspectorTab::Gotek => self.show_gotek_tab(ui, theme),
            });
    }

    pub(super) fn show_design_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, theme: &StudioTheme) {
        if self.design.is_none() {
            card_frame(theme).show(ui, |ui| {
                ui.strong("No Design Loaded");
            });
            return;
        }

        self.show_machine_lcd_card(ui, ctx, theme);
        ui.add_space(6.0);
        self.show_design_identity_and_threads_card(ui, theme);
        ui.add_space(6.0);
        self.show_preflight_card(ui, theme);
        ui.add_space(6.0);
        self.show_adjust_and_format_disclosure(ui);
        ui.add_space(4.0);
        self.show_shv_readback_disclosure(ui);
    }

    pub(super) fn show_design_identity_and_threads_card(&mut self, ui: &mut egui::Ui, theme: &StudioTheme) {
        let (Some(design), Some(canvas)) = (&self.design, &self.canvas) else {
            return;
        };
        let stats = &canvas.stats;
        let slot_badge = self.active_slot_badge();
        let boundaries = &canvas.boundaries;
        let mut name_changed = false;
        let mut brand_changed = false;

        let mut pending_remap: Option<(usize, Option<u8>)> = None;
        let mut pending_reset_all = false;
        let mut pending_jump_step: Option<usize> = None;

        card_frame(theme).show(ui, |ui| {
            ui.horizontal(|ui| {
                accent_badge_frame(theme).show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(slot_badge)
                            .monospace()
                            .strong()
                            .color(theme.accent_text),
                    );
                });
                let name_resp = ui.add(
                    egui::TextEdit::singleline(&mut self.name_override)
                        .desired_width(f32::INFINITY)
                        .char_limit(SHV_NAME_MAX_BYTES)
                        .hint_text("Design name"),
                );
                name_changed = name_resp.changed();
            });

            ui.add_space(5.0);
            let metrics = &canvas.metrics;
            ui.label(
                egui::RichText::new(format!(
                    "{} × {} mm · {} stitches · {} jumps",
                    mm(stats.width),
                    mm(stats.height),
                    stats.stitches,
                    stats.jumps
                )),
            );
            let est_summary = format!(
                "{} ~{} · {} {:.1} m top ({:.1} m bob) · avg {:.1} mm",
                icons::CLOCK,
                format_duration(metrics.total_seconds),
                icons::YARN,
                metrics.top_thread_m,
                metrics.bobbin_thread_m,
                metrics.avg_stitch_mm,
            );
            ui.label(est_summary)
                .on_hover_text(format!(
                    "Estimated sew time: ~{} (~600 SPM) + ~{} ({} thread change(s) @ 45s)\n\
                     Top thread: {:.1} m ({:.1} yd) · Bobbin thread: {:.1} m ({:.1} yd)\n\
                     Stitch length: avg {:.2} mm · max {:.2} mm",
                    format_duration(metrics.sew_seconds),
                    format_duration(metrics.color_change_seconds),
                    metrics.color_changes,
                    metrics.top_thread_m,
                    meters_to_yards(metrics.top_thread_m),
                    metrics.bobbin_thread_m,
                    meters_to_yards(metrics.bobbin_thread_m),
                    metrics.avg_stitch_mm,
                    metrics.max_stitch_mm,
                ));

            ui.add_space(6.0);
            let any_override = design.threads.iter().any(Thread::has_shv_override);
            ui.horizontal(|ui| {
                ui.strong("Thread Stops")
                    .on_hover_text("Click a thread to show it alone. Click again to show all.");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    egui::ComboBox::from_id_salt("thread_brand_combo")
                        .width(64.0)
                        .selected_text(self.thread_brand.short_label())
                        .show_ui(ui, |ui| {
                            for brand in ThreadBrand::ALL {
                                if ui
                                    .selectable_value(&mut self.thread_brand, brand, brand.label())
                                    .changed()
                                {
                                    brand_changed = true;
                                }
                            }
                        })
                        .response
                        .on_hover_text("Match thread colors to a commercial 40wt spool catalog");
                    if self.solo_thread.is_some() && ui.small_button("Show all").clicked() {
                        self.solo_thread = None;
                    }
                    if any_override
                        && ui
                            .small_button("Reset")
                            .on_hover_text("Revert all manual SHV color overrides to automatic")
                            .clicked()
                    {
                        pending_reset_all = true;
                    }
                });
            });
            ui.add_space(3.0);

            if design.threads.is_empty() {
                ui.label("No threads.");
                return;
            }
            let swatch_stroke =
                Stroke::new(1.0_f32, ui.visuals().widgets.noninteractive.fg_stroke.color);

            for (idx, thread) in design.threads.iter().enumerate() {
                let shv_color = thread.shv_color();
                let auto_color = thread.default_shv_color();
                let is_overridden = thread.has_shv_override();
                let rgb = thread.effective_rgb();
                let source_color = Color32::from_rgb(rgb.r, rgb.g, rgb.b);
                let q_color = mhv_preview_color(quantized_thread_index(design, idx));
                let stop = metrics.stops.get(idx);
                let count = stop.map_or(0, |s| s.stitches);
                let is_solo = self.solo_thread == Some(idx);

                let boundary = boundaries.iter().find(|b| {
                    self.canvas_thread_indices
                        .get(b.stop_index)
                        .copied()
                        .unwrap_or(b.stop_index)
                        == idx
                });

                let row_frame = if is_solo {
                    egui::Frame::NONE
                        .fill(Color32::from_rgba_unmultiplied(230, 168, 40, 36))
                        .stroke(Stroke::new(1.2_f32, theme.accent_fill))
                        .corner_radius(6.0)
                        .inner_margin(egui::Margin::symmetric(6, 4))
                } else {
                    egui::Frame::NONE
                        .fill(theme.recessed_fill)
                        .stroke(Stroke::new(1.0_f32, theme.card_stroke))
                        .corner_radius(6.0)
                        .inner_margin(egui::Margin::symmetric(6, 4))
                };

                row_frame.show(ui, |ui| {
                    let spool_match = match_thread(rgb, self.thread_brand);
                    let source_hex = thread
                        .resolved_rgb()
                        .map(|c| c.to_hex())
                        .or_else(|| thread.color.clone())
                        .unwrap_or_else(|| shv_color.rgb.to_hex());
                    let stop_sew = stop.map_or(0.0, |s| s.sew_seconds);
                    let stop_top_m = stop.map_or(0.0, |s| s.top_thread_m);
                    let spool_line = if let Some(m) = spool_match {
                        format!(
                            "\nSpool match: {} ({}) · ΔE {:.1} ({})",
                            m.short_code(),
                            m.name,
                            m.delta_e,
                            m.quality_label()
                        )
                    } else {
                        String::new()
                    };
                    let tooltip = format!(
                        "Stop #{}: {} · Source {} · SHV #{} ({}){spool_line}\n\
                         {} stitches · ~{} sew · {:.2} m ({:.1} yd) top thread\nClick to solo/unsolo",
                        idx + 1,
                        thread.display_name(),
                        source_hex,
                        shv_color.index,
                        shv_color.name,
                        count,
                        format_duration(stop_sew),
                        stop_top_m,
                        meters_to_yards(stop_top_m),
                    );

                    egui::Sides::new().shrink_left().show(
                        ui,
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            paint_color_dot(ui, source_color, swatch_stroke);
                            let display_title = if let Some(m) = spool_match {
                                format!("{} · #{}", thread.display_name(), m.catalog_number)
                            } else {
                                thread.display_name().to_owned()
                            };
                            let mut name_text = egui::RichText::new(display_title);
                            if is_solo {
                                name_text = name_text.strong();
                            }
                            let solo_resp = ui
                                .add(
                                    egui::Label::new(name_text)
                                        .truncate()
                                        .sense(Sense::click()),
                                )
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text(tooltip);
                            if solo_resp.clicked() {
                                self.solo_thread = if is_solo { None } else { Some(idx) };
                            }
                        },
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let shv_btn_label = if is_overridden {
                                format!("{} #{}*", shv_color.name, shv_color.index)
                            } else {
                                format!("#{}", shv_color.index)
                            };
                            let picker_btn = egui::Button::new(
                                egui::RichText::new(format!("{shv_btn_label} {}", icons::CARET_DOWN))
                                    .monospace(),
                            )
                            .fill(Color32::from_rgba_unmultiplied(
                                q_color.r(),
                                q_color.g(),
                                q_color.b(),
                                if theme.dark_mode { 48 } else { 42 },
                            ))
                            .stroke(Stroke::new(
                                1.0,
                                if is_overridden {
                                    theme.accent_fill
                                } else {
                                    theme.card_stroke
                                },
                            ));
                            let picker_resp = ui
                                .add(picker_btn)
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text(format!(
                                    "SHV #{} ({}) · Choose thread color",
                                    shv_color.index, shv_color.name
                                ));
                            egui::Popup::menu(&picker_resp).show(|ui| {
                                ui.set_min_width(210.0);
                                ui.label(
                                    egui::RichText::new(format!(
                                        "Stop #{} Designer 1 SHV Color",
                                        idx + 1
                                    ))
                                    .strong(),
                                );
                                if is_overridden
                                    && ui
                                        .button(format!(
                                            "Reset to auto (#{} {})",
                                            auto_color.index, auto_color.name
                                        ))
                                        .clicked()
                                {
                                    pending_remap = Some((idx, None));
                                    ui.close();
                                }
                                ui.separator();
                                egui::ScrollArea::vertical()
                                    .max_height(260.0)
                                    .show(ui, |ui| {
                                        for entry in SHV_PALETTE {
                                            let selected = entry.index == shv_color.index;
                                            let row_resp = ui
                                                .horizontal(|ui| {
                                                    let swatch = Color32::from_rgb(
                                                        entry.rgb.r,
                                                        entry.rgb.g,
                                                        entry.rgb.b,
                                                    );
                                                    paint_color_dot(ui, swatch, swatch_stroke);
                                                    let label = format!(
                                                        "#{:02} {}",
                                                        entry.index, entry.name
                                                    );
                                                    ui.selectable_label(selected, label)
                                                })
                                                .inner;
                                            if row_resp.clicked() {
                                                pending_remap = Some((idx, Some(entry.index)));
                                                ui.close();
                                            }
                                        }
                                    });
                            });

                            if let Some(b) = boundary {
                                if ui
                                    .small_button(
                                        egui::RichText::new(format!("@{}", b.start_record))
                                            .monospace()
                                            .color(theme.accent_text),
                                    )
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .on_hover_text(format!(
                                        "Jump to stop {} (stitch {})",
                                        idx + 1,
                                        b.start_record
                                    ))
                                    .clicked()
                                {
                                    pending_jump_step = Some(b.start_step);
                                }
                            }

                            ui.monospace(count.to_string());
                        },
                    );
                });
                ui.add_space(3.0);
            }
        });

        if name_changed {
            self.apply_name_override_change();
        }
        if brand_changed {
            self.save_settings();
        }
        if pending_reset_all {
            self.reset_all_thread_overrides();
        } else if let Some((idx, shv_idx)) = pending_remap {
            self.remap_thread_shv_color(idx, shv_idx);
        }
        if let Some(step) = pending_jump_step {
            self.set_visible_stitches_manual(step);
        }
    }

    pub(super) fn show_preflight_card(&mut self, ui: &mut egui::Ui, theme: &StudioTheme) {
        let Some(canvas) = &self.canvas else {
            return;
        };
        let preflight = canvas.preflight.clone();
        let metrics = canvas.metrics.clone();

        let err_count = preflight
            .issues
            .iter()
            .filter(|i| i.severity == PreflightSeverity::Error)
            .count();
        let warn_count = preflight
            .issues
            .iter()
            .filter(|i| i.severity == PreflightSeverity::Warning)
            .count();

        let mut locate_target: Option<(f64, f64, String)> = None;
        let mut quick_rotate_90 = false;
        let mut quick_merge_stops = false;
        let mut quick_split_long = false;

        card_frame(theme).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Preflight");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (label, color) = if err_count > 0 {
                        (
                            format!("{} Errors: {err_count}", icons::X_CIRCLE),
                            theme.error_fg,
                        )
                    } else if warn_count > 0 {
                        (
                            format!("{} Warnings: {warn_count}", icons::WARNING),
                            theme.warn_fg,
                        )
                    } else {
                        (format!("{} Ready", icons::CHECK_CIRCLE), theme.success_fg)
                    };
                    ui.colored_label(color, egui::RichText::new(label).strong());
                });
            });

            ui.add_space(4.0);
            let hoop_text = preflight
                .recommended_hoop
                .as_deref()
                .map(|h| format!("Fits {h} mm"))
                .unwrap_or_else(|| "Exceeds 150×360 mm".to_owned());
            let density_suffix = if preflight.peak_density_per_mm2 > 0 {
                format!(" · peak {}/mm²", preflight.peak_density_per_mm2)
            } else {
                String::new()
            };
            ui.label(egui::RichText::new(format!(
                "{hoop_text} · max {:.1} mm · avg {:.1} mm{density_suffix}",
                preflight.max_stitch_mm, metrics.avg_stitch_mm
            )));

            for issue in &preflight.issues {
                ui.add_space(3.0);
                let (icon, color) = match issue.severity {
                    PreflightSeverity::Error => (icons::X_CIRCLE, theme.error_fg),
                    PreflightSeverity::Warning => (icons::WARNING, theme.warn_fg),
                    PreflightSeverity::Info => (icons::INFO, theme.info_fg),
                };
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(color, icon);
                    if let Some((x, y)) = issue.at_mm {
                        if ui
                            .small_button(icons::CROSSHAIR)
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text(format!("Locate at ({x:+.1}, {y:+.1}) mm on canvas"))
                            .clicked()
                        {
                            locate_target = Some((x, y, issue.code.clone()));
                        }
                    }
                    ui.add(
                        egui::Label::new(egui::RichText::new(&issue.message).color(color))
                            .selectable(true),
                    );
                });
            }

            let show_length_btn = (preflight.long_stitch_count_7mm > 0
                || preflight.split_stitch_count_12_7mm > 0
                || preflight.dense_knot_clusters > 0)
                && (self.embroidery.enabled
                    || self.path_view.color_mode != CanvasColorMode::LengthHeatmap);
            let show_density_btn = preflight.peak_density_per_mm2 >= DENSITY_WARNING_PER_MM2
                && (self.embroidery.enabled
                    || self.path_view.color_mode != CanvasColorMode::DensityHeatmap);
            let show_rotate_btn = preflight.fits_rotated_90_hoop.is_some();
            let show_merge_btn = !preflight.duplicate_adjacent_shv_stops.is_empty()
                && !self.transform.merge_adjacent_shv_stops;
            let show_split_btn =
                preflight.long_stitch_count_7mm > 0 && self.transform.split_long_stitches_mm.is_none();

            if show_rotate_btn
                || show_merge_btn
                || show_split_btn
                || show_density_btn
                || show_length_btn
            {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if show_rotate_btn
                        && let Some(hoop) = &preflight.fits_rotated_90_hoop
                        && ui
                            .small_button(format!("↻ Rotate 90° ({hoop})"))
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .clicked()
                    {
                        quick_rotate_90 = true;
                    }
                    if show_merge_btn
                        && ui
                            .small_button("Merge Duplicate Stops")
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .clicked()
                    {
                        quick_merge_stops = true;
                    }
                    if show_split_btn
                        && ui
                            .small_button("Split >7 mm")
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .clicked()
                    {
                        quick_split_long = true;
                    }
                    if show_density_btn
                        && ui
                            .small_button(format!("{} Density Map", icons::GAUGE))
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .clicked()
                    {
                        self.embroidery.enabled = false;
                        self.path_view.color_mode = CanvasColorMode::DensityHeatmap;
                    }
                    if show_length_btn
                        && ui
                            .small_button(format!("{} Length Map", icons::GAUGE))
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .clicked()
                    {
                        self.embroidery.enabled = false;
                        self.path_view.color_mode = CanvasColorMode::LengthHeatmap;
                    }
                });
            }
        });

        if let Some((x, y, code)) = locate_target {
            self.embroidery.enabled = false;
            if code.contains("density") {
                self.path_view.color_mode = CanvasColorMode::DensityHeatmap;
            } else if code.contains("stitch") || code.contains("knot") {
                self.path_view.color_mode = CanvasColorMode::LengthHeatmap;
            }
            self.path_view.pending_focus_mm = Some((x as f32, y as f32));
            self.path_view.focus_marker = Some((x as f32, y as f32, Instant::now()));
            self.status = format!("Focused preflight marker at ({x:+.1}, {y:+.1}) mm");
        }
        if quick_rotate_90 {
            self.transform.rotate_deg = (self.transform.rotate_deg + 90.0).rem_euclid(360.0);
            self.reapply_transform();
            self.auto_select_hoop_for_current_design();
            self.status = "Rotated design 90° to fit a smaller hoop".to_owned();
        } else if quick_merge_stops {
            self.transform.merge_adjacent_shv_stops = true;
            self.reapply_transform();
            self.status = "Merged consecutive duplicate SHV color stops".to_owned();
        } else if quick_split_long {
            self.transform.split_long_stitches_mm = Some(7.0);
            self.reapply_transform();
            self.status = "Split stitches longer than 7.0 mm".to_owned();
        }
    }

    pub(super) fn show_adjust_and_format_disclosure(&mut self, ui: &mut egui::Ui) {
        let summary = if self.transform.is_identity() {
            format!("Transform & Format ({:.2}×)", self.scale)
        } else {
            "Transform & Format • Active".to_owned()
        };
        egui::CollapsingHeader::new(summary)
            .id_salt("adjust_and_format_disclosure")
            .default_open(false)
            .show(ui, |ui| {
                let transform_changed =
                    transform_ui::show_transform_controls(ui, &mut self.transform);
                if transform_changed {
                    self.reapply_transform();
                    return;
                }

                ui.add_space(4.0);
                ui.separator();
                ui.label(egui::RichText::new("Source & SHV Options").small().weak());

                let mut changed = false;
                ui.horizontal(|ui| {
                    ui.label("Input Scale");
                    if ui
                        .add(
                            egui::DragValue::new(&mut self.scale)
                                .speed(0.05)
                                .range(0.01..=100.0),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                });

                if ui
                    .checkbox(&mut self.center, "Center design at SHV origin")
                    .changed()
                {
                    changed = true;
                }

                egui::ComboBox::from_label("Input Y axis")
                    .selected_text(self.input_y_axis.to_string())
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_value(
                                &mut self.input_y_axis,
                                InputYAxis::Down,
                                "down / Ink-Stitch SVG",
                            )
                            .changed()
                        {
                            changed = true;
                        }
                        if ui
                            .selectable_value(
                                &mut self.input_y_axis,
                                InputYAxis::Up,
                                "up / Cartesian",
                            )
                            .changed()
                        {
                            changed = true;
                        }
                    });

                egui::ComboBox::from_label("SHV signature")
                    .selected_text(self.signature.to_string())
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_value(
                                &mut self.signature,
                                SignatureMode::Official,
                                "official Viking notice",
                            )
                            .changed()
                        {
                            changed = true;
                        }
                        if ui
                            .selectable_value(
                                &mut self.signature,
                                SignatureMode::Zero,
                                "zero-filled Embird-style",
                            )
                            .changed()
                        {
                            changed = true;
                        }
                    });

                if changed {
                    self.rebuild_current();
                }
            });
    }

    pub(super) fn show_shv_readback_disclosure(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new("SHV Diagnostics")
            .id_salt("shv_readback_disclosure")
            .show(ui, |ui| {
                if self.disk_root.is_some()
                    && ui
                        .checkbox(
                            &mut self.show_color_debug,
                            "Show color swatch in MHV slot 6",
                        )
                        .changed()
                {
                    self.mhv_texture_dirty = true;
                }
                ui.style_mut().interaction.selectable_labels = true;
                let Some(report) = &self.report else {
                    ui.label("No SHV report generated.");
                    return;
                };
                egui::Grid::new("shv_readback_grid")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        ui.label("Preview");
                        ui.monospace(format!(
                            "{}×{} px ({} B)",
                            report.preview_width, report.preview_height, report.preview_length
                        ));
                        ui.end_row();

                        ui.label("Summary Offset");
                        ui.monospace(format!("{:#06x}", report.summary_offset));
                        ui.end_row();

                        ui.label("Records / Bytes");
                        ui.monospace(format!(
                            "{} ({} B)",
                            report.total_records, report.stitch_bytes
                        ));
                        ui.end_row();

                        ui.label("Extents");
                        ui.monospace(format!(
                            "L{} R{} B{} T{} mm",
                            mm(report.summary_extents.left as i32),
                            mm(report.summary_extents.right as i32),
                            mm(report.summary_extents.bottom as i32),
                            mm(report.summary_extents.top as i32),
                        ));
                        ui.end_row();

                        ui.label("Return Origin");
                        ui.monospace(format!(
                            "({}, {}) {}",
                            report.final_position.x,
                            report.final_position.y,
                            icons::CHECK
                        ));
                        ui.end_row();
                    });

                if !report.color_rows.is_empty() {
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new("Color Segments").strong());
                    for (idx, row) in report.color_rows.iter().enumerate() {
                        ui.monospace(format!(
                            "#{}: SHV {} ({}) · {} rec",
                            idx + 1,
                            row.color_index,
                            row.color_name,
                            row.records
                        ));
                    }
                }
            });
    }
}
