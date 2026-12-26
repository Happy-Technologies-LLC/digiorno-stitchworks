//! Built-in SVG Stitcher tab: recipe edits, undo/redo, element ordering, parameters, and lettering.

use super::canvas_2d::editable_route;
use super::workspace::{snapshot_folder_design_files, snapshot_single_source_files};
use super::{Designer1App, paint_color_dot};
use crate::gui_theme::{StudioTheme, card_frame};
use crate::shv::ShvStepKind;
use crate::svg::{
    EmbroideryFontId, LetterTrimMode, RailReverseMode, StandaloneLettering, StitchKindChoice,
    SvgCompileReport, SvgElementSummary, SvgStitchRecipe, UnderlayMode, compile_svg_file,
    is_svg_path, optimize_sewing_order, save_sidecar_recipe, sidecar_recipe_path,
};
use eframe::egui;
use egui::{Color32, Sense, Stroke, Vec2};
use egui_phosphor::regular as icons;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

impl Designer1App {

    pub(super) fn active_svg_path(&self) -> Option<PathBuf> {
        if let Some(idx) = self.selected_disk_index
            && let Some(item) = self.disk_designs.get(idx)
            && is_svg_path(&item.source)
        {
            return Some(item.source.clone());
        }
        self.input_path.clone().filter(|p| is_svg_path(p))
    }

    pub(super) fn apply_svg_recipe_edit(&mut self, next_recipe: SvgStitchRecipe) {
        self.apply_svg_recipe_edit_inner(next_recipe, true);
    }

    pub(super) fn undo_svg_recipe(&mut self) {
        let Some(current) = self.svg_report.as_ref().map(|r| r.recipe.clone()) else {
            return;
        };
        if let Some(prev) = self.recipe_undo.undo(current) {
            self.apply_svg_recipe_edit_inner(prev, false);
            self.status = "Undid last stitcher edit".to_owned();
        }
    }

    pub(super) fn redo_svg_recipe(&mut self) {
        let Some(current) = self.svg_report.as_ref().map(|r| r.recipe.clone()) else {
            return;
        };
        if let Some(next) = self.recipe_undo.redo(current) {
            self.apply_svg_recipe_edit_inner(next, false);
            self.status = "Redid stitcher edit".to_owned();
        }
    }

    pub(super) fn apply_svg_recipe_edit_inner(&mut self, mut next_recipe: SvgStitchRecipe, record_undo: bool) {
        let Some(svg_path) = self.active_svg_path() else {
            return;
        };
        if record_undo
            && let Some(prev) = self.svg_report.as_ref().map(|r| r.recipe.clone())
        {
            self.recipe_undo.push(prev);
        }
        next_recipe.prune_empty_overrides();
        let mut report = match compile_svg_file(&svg_path, &self.load_options(), Some(&next_recipe))
        {
            Ok(rep) => rep,
            Err(err) => {
                self.error = Some(format!("{err:#}"));
                return;
            }
        };

        if let Err(err) = save_sidecar_recipe(&svg_path, &next_recipe) {
            self.error = Some(format!("{err:#}"));
            return;
        }
        // Stops may move, merge or split. Carry palette edits with the
        // originating element instead of applying them to the same slot.
        if let (Some(prev), Some(design)) = (&self.svg_report, self.raw_design.as_ref().or(self.design.as_ref())) {
            let overrides: HashMap<_, _> = prev
                .elements
                .iter()
                .filter_map(|el| {
                    let thread = design.threads.get(el.thread_stop?)?;
                    thread
                        .has_shv_override()
                        .then(|| (&el.id, thread.shv_color().index))
                })
                .collect();
            for el in &report.elements {
                if let Some(stop) = el.thread_stop
                    && let Some(&idx) = overrides.get(&el.id)
                    && let Some(thread) = report.design.threads.get_mut(stop)
                    && let Some(updated) = thread.with_shv_override(idx)
                {
                    *thread = updated;
                }
            }
        }
        if !self.name_override.trim().is_empty() {
            report.design.name = self.name_override.trim().to_owned();
        }

        let saved_visible = self.visible_stitches;
        let was_end = saved_visible >= self.stitch_steps.len();

        self.raw_design = Some(report.design.clone());
        let transformed = match self.apply_active_transform(&report.design) {
            Ok(d) => d,
            Err(err) => {
                self.error = Some(format!("{err:#}"));
                return;
            }
        };
        if let Err(err) = self.rebuild_from_design(transformed.clone()) {
            self.error = Some(format!("{err:#}"));
            return;
        }
        if !was_end {
            self.set_visible_stitches_manual(saved_visible.min(self.stitch_steps.len()));
        }

        if let Some(idx) = self.selected_disk_index
            && let Some(item) = self.disk_designs.get_mut(idx)
        {
            item.design = transformed;
            self.mhv_texture_dirty = true;
        }
        if let Some(root) = &self.disk_root {
            self.folder_snapshot = snapshot_folder_design_files(root);
            self.folder_changed_on_disk = false;
        } else if let Some(path) = &self.input_path {
            self.source_snapshot = snapshot_single_source_files(path);
            self.source_changed_on_disk = false;
        }
        self.last_folder_poll = Instant::now();
        self.shv_texture_dirty = true;
        self.error = None;
        self.status = format!(
            "Updated {} · {} stitches",
            svg_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("SVG"),
            report.design.stats().stitches
        );
        if let Some(sel) = &self.selected_svg_element
            && !report.elements.iter().any(|e| &e.id == sel)
        {
            self.selected_svg_element = report.elements.first().map(|e| e.id.clone());
        }
        self.svg_report = Some(report);
    }

    pub(super) fn scrub_to_svg_element(&mut self, el: &SvgElementSummary) {
        let Some((_, end_drawn)) = el.stitch_range else {
            return;
        };
        let mut drawn_seen = 0usize;
        let mut target_step = self.stitch_steps.len();
        for (idx, step) in self.stitch_steps.iter().enumerate() {
            if step.kind == ShvStepKind::Stitch {
                drawn_seen += 1;
                if drawn_seen >= end_drawn {
                    target_step = idx + 1;
                    break;
                }
            }
        }
        self.set_visible_stitches_manual(target_step);
    }

    pub(super) fn add_standalone_lettering_block(&mut self) {
        let Some(rep) = &self.svg_report else {
            return;
        };
        let mut next_recipe = rep.recipe.clone();
        let mut idx = next_recipe.extra_lettering.len() + 1;
        let new_id = loop {
            let candidate = format!("studio_text_{idx}");
            let exists = next_recipe
                .extra_lettering
                .iter()
                .any(|t| t.id == candidate)
                || rep.elements.iter().any(|e| e.id == candidate);
            if !exists {
                break candidate;
            }
            idx += 1;
        };
        let y_offset = if next_recipe.extra_lettering.is_empty() {
            -25.0
        } else {
            -25.0 - 14.0 * (next_recipe.extra_lettering.len() as f64)
        };
        next_recipe.extra_lettering.push(StandaloneLettering {
            id: new_id.clone(),
            text: "DESIGNER 1".to_owned(),
            y_mm: y_offset.clamp(-65.0, 65.0),
            ..Default::default()
        });
        self.selected_svg_element = Some(new_id);
        self.apply_svg_recipe_edit(next_recipe);
    }

    pub(super) fn show_stitcher_tab(&mut self, ui: &mut egui::Ui, theme: &StudioTheme) {
        let Some(svg_path) = self.active_svg_path() else {
            card_frame(theme).show(ui, |ui| {
                ui.strong("SVG Stitcher");
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Open SVG Design…").clicked() {
                        self.pick_and_load_svg();
                    }
                    if ui.button("New Embroidery Text SVG…").clicked() {
                        self.create_starter_text_svg();
                    }
                });
            });
            return;
        };

        let Some(report) = self.svg_report.clone() else {
            card_frame(theme).show(ui, |ui| {
                ui.strong("SVG Stitcher");
                if ui.button("Compile Active SVG").clicked() {
                    self.rebuild_current();
                }
            });
            return;
        };

        // Leave room for the parameter label and numeric field in a narrow inspector.
        ui.spacing_mut().slider_width = ui.spacing().slider_width.min(ui.available_width() * 0.22);
        if let Some(edited) = self.show_stitcher_live_card(ui, theme, &svg_path, &report) {
            self.apply_svg_recipe_edit(edited);
            return;
        }
        ui.add_space(6.0);
        self.show_stitcher_elements_card(ui, theme, &report);
        ui.add_space(6.0);
        self.show_stitcher_params_card(ui, theme, &report);
    }

    pub(super) fn show_stitcher_live_card(
        &mut self,
        ui: &mut egui::Ui,
        theme: &StudioTheme,
        svg_path: &Path,
        report: &SvgCompileReport,
    ) -> Option<SvgStitchRecipe> {
        let mut next_recipe = report.recipe.clone();
        let mut recipe_changed = false;

        let mut do_undo = false;
        let mut do_redo = false;
        card_frame(theme).show(ui, |ui| {
            let file_name = svg_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("design.svg");
            ui.horizontal(|ui| {
                ui.add(
                    egui::Label::new(egui::RichText::new(file_name).strong())
                        .selectable(true)
                        .truncate(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    if ui
                        .add_enabled(
                            self.recipe_undo.can_redo(),
                            egui::Button::new("Redo").small(),
                        )
                        .on_hover_text(format!(
                            "Redo stitcher edit (Ctrl+Shift+Z · {} available)",
                            self.recipe_undo.redo_len()
                        ))
                        .clicked()
                    {
                        do_redo = true;
                    }
                    if ui
                        .add_enabled(
                            self.recipe_undo.can_undo(),
                            egui::Button::new("Undo").small(),
                        )
                        .on_hover_text(format!(
                            "Undo stitcher edit (Ctrl+Z · {} available)",
                            self.recipe_undo.undo_len()
                        ))
                        .clicked()
                    {
                        do_undo = true;
                    }
                });
            });
            ui.label(format!("{} elements · {} stitches", report.elements.len(), report.design.stats().stitches));
            ui.collapsing("File details", |ui| {
                ui.style_mut().interaction.selectable_labels = true;
                ui.label(svg_path.display().to_string());
                ui.label(format!("Recipe file: {}", sidecar_recipe_path(svg_path).display()));
                ui.label(format!("Compile time: {:.1} ms", report.elapsed_ms));
            });
            ui.add_space(4.0);

            ui.horizontal_wrapped(|ui| {
                if ui
                    .checkbox(&mut self.live_watch, "Auto-reload SVG")
                    .on_hover_text("Update stitches when the SVG or its settings change")
                    .changed()
                {
                    self.save_settings();
                }
                if ui.small_button("Reload").clicked() {
                    self.rebuild_current();
                }
                if ui
                    .small_button("Edit in Inkscape")
                    .on_hover_text("Launch Inkscape on this SVG file")
                    .clicked()
                {
                    if let Err(err) = std::process::Command::new("inkscape").arg(svg_path).spawn() {
                        self.error = Some(format!("Failed to launch Inkscape: {err}"));
                    } else {
                        self.status = format!("Launched Inkscape for {file_name}");
                    }
                }
                if !report.recipe.is_default()
                    && ui
                        .small_button("Reset Recipe")
                        .on_hover_text("Restore automatic stitch settings")
                        .clicked()
                {
                    next_recipe = SvgStitchRecipe::default();
                    recipe_changed = true;
                }
            });

            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(next_recipe.sewing_order.is_empty(),
                        egui::Checkbox::new(&mut next_recipe.color_sort, "Color Sort"))
                    .on_disabled_hover_text("Reset sewing order to enable Color Sort")
                    .on_hover_text("Group matching SHV thread colors to minimize thread changes")
                    .changed()
                {
                    recipe_changed = true;
                }
                if ui
                    .checkbox(&mut next_recipe.tie_off_locks, "Tie-Off Locks")
                    .on_hover_text("Emit small hidden lock stitches at trims and color changes")
                    .changed()
                {
                    recipe_changed = true;
                }
                if ui
                    .checkbox(&mut next_recipe.underpath_routing, "Underpath Route")
                    .on_hover_text("Hide travel stitches underneath unsewn tatami fills and touching satin columns")
                    .changed()
                {
                    recipe_changed = true;
                }
                if ui
                    .checkbox(&mut next_recipe.remove_overlaps, "Remove Overlaps")
                    .on_hover_text("Knock out lower tatami fills where later shapes sew on top to prevent dense bulletproof buildup")
                    .changed()
                {
                    recipe_changed = true;
                }
            });
            if next_recipe.remove_overlaps {
                ui.horizontal(|ui| {
                    ui.label("Overlap margin");
                    if ui
                        .add(
                            egui::Slider::new(&mut next_recipe.overlap_margin_mm, 0.0..=1.2)
                                .suffix(" mm")
                                .fixed_decimals(2),
                        )
                        .on_hover_text("Pull-compensation safety margin kept inside overlying shapes")
                        .changed()
                    {
                        recipe_changed = true;
                    }
                });
            }
            ui.horizontal(|ui| {
                ui.label("Trim at");
                if ui
                    .add(
                        egui::Slider::new(&mut next_recipe.trim_distance_mm, 0.5..=15.0)
                            .suffix(" mm")
                            .fixed_decimals(1),
                    )
                    .changed()
                {
                    recipe_changed = true;
                }
            });

            if !report.warnings.is_empty() {
                egui::CollapsingHeader::new(
                    egui::RichText::new(format!(
                        "{} Warnings ({})",
                        icons::WARNING,
                        report.warnings.len()
                    ))
                    .color(theme.warn_fg),
                )
                .id_salt("svg_warnings_disclosure")
                .default_open(false)
                .show(ui, |ui| {
                    for w in &report.warnings {
                        ui.add(egui::Label::new(w).selectable(true));
                    }
                });
            }
        });

        if do_undo {
            self.undo_svg_recipe();
            return None;
        }
        if do_redo {
            self.redo_svg_recipe();
            return None;
        }

        recipe_changed.then_some(next_recipe)
    }

    pub(super) fn show_stitcher_elements_card(
        &mut self,
        ui: &mut egui::Ui,
        theme: &StudioTheme,
        report: &SvgCompileReport,
    ) {
        self.hovered_svg_element = None;
        let mut scrub_target: Option<SvgElementSummary> = None;
        let mut add_text_clicked = false;
        struct MovingElement(usize);
        let mut reorder = None;
        let mut reset = false;
        let mut optimize_order = false;

        card_frame(theme).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Sewing Order");
                if !report.recipe.sewing_order.is_empty() {
                    reset = ui
                        .small_button("Reset")
                        .on_hover_text("Restore automatic order")
                        .clicked();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button(format!("{} Text", icons::PLUS))
                        .on_hover_text("Add standalone embroidery text")
                        .clicked()
                    {
                        add_text_clicked = true;
                    }
                    if report.elements.len() > 2
                        && ui
                            .small_button("Optimize")
                            .on_hover_text(
                                "Reorder objects within color groups (nearest-neighbor + 2-opt) to minimize jump threads",
                            )
                            .clicked()
                    {
                        optimize_order = true;
                    }
                });
            });
            ui.add_space(4.0);

            egui::ScrollArea::vertical()
                .id_salt("svg_elements_list")
                .max_height(210.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (index, el) in report.elements.iter().enumerate() {
                        let is_selected =
                            self.selected_svg_element.as_deref() == Some(el.id.as_str());
                        let swatch = crate::color::Rgb::parse(&el.color_hex)
                            .map(|c| Color32::from_rgb(c.r, c.g, c.b))
                            .unwrap_or(Color32::GRAY);
                        let raw_name = el.label.as_deref().unwrap_or(&el.id);
                        let row = ui
                            .scope(|ui| {
                                egui::Sides::new().shrink_left().show(
                                    ui,
                                    |ui| {
                                        let grip = ui
                                            .add(
                                                egui::Label::new(format!(
                                                    "{} {}",
                                                    icons::DOTS_SIX_VERTICAL,
                                                    index + 1
                                                ))
                                                .sense(Sense::drag()),
                                            )
                                            .on_hover_text("Drag to change sewing order");
                                        grip.dnd_set_drag_payload(MovingElement(index));
                                        paint_color_dot(
                                            ui,
                                            swatch,
                                            Stroke::new(1.0, ui.visuals().weak_text_color()),
                                        );
                                        let sel_resp = ui.add(
                                            egui::Button::selectable(is_selected, raw_name)
                                                .truncate(),
                                        );
                                        if sel_resp.clicked() {
                                            self.selected_svg_element = Some(el.id.clone());
                                        }
                                        if sel_resp.hovered() {
                                            self.hovered_svg_element = Some(el.id.clone());
                                        }
                                        sel_resp.on_hover_text(format!(
                                            "#{} <{}> · {} · {} stitches",
                                            el.id,
                                            el.tag,
                                            el.effective_kind.label(),
                                            el.stitch_count
                                        ))
                                    },
                                    |ui| {
                                        if el.stitch_range.is_some()
                                            && ui
                                                .small_button(icons::CROSSHAIR)
                                                .on_hover_text("Scrub stitch view to this element")
                                                .clicked()
                                        {
                                            scrub_target = Some(el.clone());
                                        }
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "{} · {}",
                                                el.effective_kind.short_label(),
                                                el.stitch_count
                                            ))
                                            .small(),
                                        );
                                    },
                                )
                            })
                            .response;
                        if let Some(src) = row.dnd_hover_payload::<MovingElement>()
                            && src.0 < report.elements.len()
                            && src.0 != index
                        {
                            let y = if src.0 < index {
                                row.rect.bottom()
                            } else {
                                row.rect.top()
                            };
                            ui.painter().hline(
                                row.rect.x_range(),
                                y,
                                Stroke::new(2.0, theme.accent_fill),
                            );
                            if row.dnd_release_payload::<MovingElement>().is_some() {
                                reorder = Some((src.0, index));
                            }
                        }
                    }
                });
        });

        if reset {
            let mut recipe = report.recipe.clone();
            recipe.sewing_order.clear();
            self.apply_svg_recipe_edit(recipe);
        } else if optimize_order {
            let optimized = optimize_sewing_order(report);
            if !optimized.is_empty() {
                let mut recipe = report.recipe.clone();
                recipe.sewing_order = optimized;
                self.apply_svg_recipe_edit(recipe);
                self.status = "Optimized sewing order to minimize jump travel".to_owned();
            }
        } else if let Some((from, to)) = reorder {
            let mut recipe = report.recipe.clone();
            let mut ids: Vec<_> = report.elements.iter().map(|e| e.id.clone()).collect();
            let moved = ids.remove(from);
            self.selected_svg_element = Some(moved.clone());
            ids.insert(to, moved);
            recipe.sewing_order = ids;
            self.apply_svg_recipe_edit(recipe);
        }

        if let Some(el) = scrub_target {
            self.selected_svg_element = Some(el.id.clone());
            self.scrub_to_svg_element(&el);
        }
        if add_text_clicked {
            self.add_standalone_lettering_block();
        }
    }

    pub(super) fn show_stitcher_params_card(
        &mut self,
        ui: &mut egui::Ui,
        theme: &StudioTheme,
        report: &SvgCompileReport,
    ) {
        let Some(selected_id) = self.selected_svg_element.clone() else {
            return;
        };
        let Some(el) = report.elements.iter().find(|e| e.id == selected_id) else {
            return;
        };

        let mut next_recipe = report.recipe.clone();
        let mut changed = false;
        let mut delete_standalone = false;

        card_frame(theme).show(ui, |ui| {
            let title = el.label.as_deref().unwrap_or(&el.id);
            ui.add(egui::Label::new(egui::RichText::new(title).strong()).truncate());
            ui.collapsing("Element details", |ui| {
                ui.style_mut().interaction.selectable_labels = true;
                ui.monospace(format!("<{}> #{}", el.tag, el.id));
                ui.label(format!("Detected stitch: {}", el.detected_kind.label()));
            });
            ui.add_space(4.0);

            if self.stitcher_color_draft.0 != el.id {
                self.stitcher_color_draft = (el.id.clone(), el.color_hex.clone());
            }

            let standalone_idx = next_recipe
                .extra_lettering
                .iter()
                .position(|s| s.id == el.id);

            let ov = next_recipe.elements.entry(el.id.clone()).or_default();
            let mut mode_choice = ov.kind.unwrap_or(StitchKindChoice::Auto);
            ui.horizontal(|ui| {
                ui.label("Stitch Mode");
                egui::ComboBox::from_id_salt("stitcher_mode_combo")
                    .selected_text(mode_choice.label())
                    .show_ui(ui, |ui| {
                        for opt in StitchKindChoice::ALL {
                            // Guides are drawn from outlines, which text lacks.
                            if opt == StitchKindChoice::Guide
                                && matches!(el.tag.as_str(), "text" | "studio-text")
                            {
                                continue;
                            }
                            if ui
                                .selectable_value(&mut mode_choice, opt, opt.label())
                                .changed()
                            {
                                ov.start_mm = None;
                                ov.end_mm = None;
                                ov.kind =
                                    (mode_choice != StitchKindChoice::Auto).then_some(mode_choice);
                                changed = true;
                            }
                        }
                    });
            });

            if let Some([start, end]) = el.endpoints
                && editable_route(el)
            {
                ui.horizontal_wrapped(|ui| {
                    if el.satin_ends.is_some() {
                        ui.small("Drag S and E to either end of the satin.");
                        if ov.start_mm.is_some() && ui.small_button("Auto start").clicked() {
                            ov.start_mm = None;
                            changed = true;
                        }
                        if ov.end_mm.is_some() && ui.small_button("Auto end").clicked() {
                            ov.end_mm = None;
                            changed = true;
                        }
                    } else if el.effective_kind == StitchKindChoice::Tatami {
                        ui.small("Drag start and end to guide fill routing.");
                    } else if el.compound {
                        ui.small("Drag the first and last path endpoints.");
                    } else if start == end {
                        ui.small("Drag the loop start on the canvas.");
                    } else if ui.small_button("Reverse direction").clicked() {
                        ov.start_mm = Some(report.page_mm([end.0 as f32, end.1 as f32]));
                        changed = true;
                    }
                    if (ov.start_mm.is_some() || ov.end_mm.is_some())
                        && ui.small_button("Reset routing").clicked()
                    {
                        ov.start_mm = None;
                        ov.end_mm = None;
                        changed = true;
                    }
                });
            }
            if let Some([_, end]) = el.endpoints
                && let Some([next, _]) = report
                    .elements
                    .iter()
                    .skip_while(|e| e.id != el.id)
                    .skip(1)
                    .find(|e| e.stitch_count > 0)
                    .and_then(|e| e.endpoints)
            {
                let gap =
                    Vec2::new((next.0 - end.0) as f32, (next.1 - end.1) as f32).length() / 10.0;
                ui.small(format!("{gap:.1} mm to next object"));
            }

            // Thread color swatch + hex editor
            ui.horizontal(|ui| {
                ui.label("Color");
                let mut rgb_arr = crate::color::Rgb::parse(&self.stitcher_color_draft.1)
                    .map(|c| [c.r, c.g, c.b])
                    .unwrap_or([32, 32, 32]);
                if ui.color_edit_button_srgb(&mut rgb_arr).changed() {
                    let hex = crate::color::Rgb::new(rgb_arr[0], rgb_arr[1], rgb_arr[2]).to_hex();
                    self.stitcher_color_draft.1 = hex.clone();
                    if let Some(s_idx) = standalone_idx {
                        next_recipe.extra_lettering[s_idx].color = hex;
                    } else {
                        ov.color = Some(hex);
                    }
                    changed = true;
                }
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.stitcher_color_draft.1)
                        .desired_width(78.0)
                        .hint_text("#rrggbb"),
                );
                if resp.changed()
                    && let Some(parsed) = crate::color::Rgb::parse(&self.stitcher_color_draft.1)
                {
                    let hex = parsed.to_hex();
                    if let Some(s_idx) = standalone_idx {
                        next_recipe.extra_lettering[s_idx].color = hex;
                    } else {
                        ov.color = Some(hex);
                    }
                    changed = true;
                }
                if ov.color.is_some() && ui.small_button("Reset").clicked() {
                    ov.color = None;
                    self.stitcher_color_draft.0.clear();
                    changed = true;
                }
            });

            let eff = if mode_choice == StitchKindChoice::Auto {
                el.detected_kind
            } else {
                mode_choice
            };

            ui.add_space(4.0);
            match eff {
                StitchKindChoice::Tatami => {
                    let mut angle = ov.angle_deg.unwrap_or(0.0);
                    let mut spacing = ov.row_spacing_mm.unwrap_or(0.38);
                    let mut stitch_len = ov.stitch_length_mm.unwrap_or(3.2);
                    let mut pull = ov.pull_compensation_mm.unwrap_or(0.10);
                    let mut underlay = ov.underlay.unwrap_or(UnderlayMode::Auto);

                    ui.horizontal(|ui| {
                        ui.label("Fill Angle");
                        if ui
                            .add(egui::Slider::new(&mut angle, 0.0..=180.0).suffix("°"))
                            .changed()
                        {
                            ov.angle_deg = Some(angle);
                            changed = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Spacing");
                        if ui
                            .add(
                                egui::Slider::new(&mut spacing, 0.20..=1.50)
                                    .suffix(" mm")
                                    .fixed_decimals(2),
                            )
                            .changed()
                        {
                            ov.row_spacing_mm = Some(spacing);
                            changed = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Length");
                        if ui
                            .add(
                                egui::Slider::new(&mut stitch_len, 1.2..=6.5)
                                    .suffix(" mm")
                                    .fixed_decimals(1),
                            )
                            .changed()
                        {
                            ov.stitch_length_mm = Some(stitch_len);
                            changed = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Pull Comp");
                        if ui
                            .add(
                                egui::Slider::new(&mut pull, 0.0..=0.60)
                                    .suffix(" mm")
                                    .fixed_decimals(2),
                            )
                            .changed()
                        {
                            ov.pull_compensation_mm = Some(pull);
                            changed = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Underlay");
                        egui::ComboBox::from_id_salt("tatami_underlay_combo")
                            .selected_text(underlay.label())
                            .show_ui(ui, |ui| {
                                for u in UnderlayMode::ALL {
                                    if ui.selectable_value(&mut underlay, u, u.label()).changed() {
                                        ov.underlay =
                                            (underlay != UnderlayMode::Auto).then_some(underlay);
                                        changed = true;
                                    }
                                }
                            });
                    });
                }
                StitchKindChoice::SatinColumn | StitchKindChoice::SatinLine => {
                    let mut spacing = ov.row_spacing_mm.unwrap_or(0.40);
                    let mut pull = ov.pull_compensation_mm.unwrap_or(0.15);
                    let mut max_split = ov.max_stitch_length_mm.unwrap_or(7.0);
                    let mut line_w = ov.satin_width_mm.unwrap_or(2.2);
                    let mut underlay = ov.underlay.unwrap_or(UnderlayMode::Auto);
                    let mut rev = ov.reverse_rails.unwrap_or(RailReverseMode::Auto);

                    if eff == StitchKindChoice::SatinLine {
                        ui.horizontal(|ui| {
                            ui.label("Column Width");
                            if ui
                                .add(
                                    egui::Slider::new(&mut line_w, 0.8..=10.0)
                                        .suffix(" mm")
                                        .fixed_decimals(1),
                                )
                                .changed()
                            {
                                ov.satin_width_mm = Some(line_w);
                                changed = true;
                            }
                        });
                    }
                    ui.horizontal(|ui| {
                        ui.label("Spacing");
                        if ui
                            .add(
                                egui::Slider::new(&mut spacing, 0.20..=1.20)
                                    .suffix(" mm")
                                    .fixed_decimals(2),
                            )
                            .changed()
                        {
                            ov.row_spacing_mm = Some(spacing);
                            changed = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Pull Comp");
                        if ui
                            .add(
                                egui::Slider::new(&mut pull, 0.0..=0.60)
                                    .suffix(" mm")
                                    .fixed_decimals(2),
                            )
                            .changed()
                        {
                            ov.pull_compensation_mm = Some(pull);
                            changed = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Split Above");
                        if ui
                            .add(
                                egui::Slider::new(&mut max_split, 3.5..=11.0)
                                    .suffix(" mm")
                                    .fixed_decimals(1),
                            )
                            .changed()
                        {
                            ov.max_stitch_length_mm = Some(max_split);
                            changed = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Underlay");
                        egui::ComboBox::from_id_salt("satin_underlay_combo")
                            .selected_text(underlay.label())
                            .show_ui(ui, |ui| {
                                for u in UnderlayMode::ALL {
                                    if ui.selectable_value(&mut underlay, u, u.label()).changed() {
                                        ov.underlay =
                                            (underlay != UnderlayMode::Auto).then_some(underlay);
                                        changed = true;
                                    }
                                }
                            });
                    });
                    if eff == StitchKindChoice::SatinColumn {
                        ui.horizontal(|ui| {
                            ui.label("Rails");
                            egui::ComboBox::from_id_salt("satin_rev_combo")
                                .selected_text(rev.label())
                                .show_ui(ui, |ui| {
                                    for r in RailReverseMode::ALL {
                                        if ui.selectable_value(&mut rev, r, r.label()).changed() {
                                            ov.reverse_rails =
                                                (rev != RailReverseMode::Auto).then_some(rev);
                                            changed = true;
                                        }
                                    }
                                });
                        });
                    }
                }
                StitchKindChoice::Running | StitchKindChoice::Bean => {
                    let mut stitch_len = ov.stitch_length_mm.unwrap_or(2.0);
                    ui.horizontal(|ui| {
                        ui.label("Length");
                        if ui
                            .add(
                                egui::Slider::new(&mut stitch_len, 0.6..=5.0)
                                    .suffix(" mm")
                                    .fixed_decimals(1),
                            )
                            .changed()
                        {
                            ov.stitch_length_mm = Some(stitch_len);
                            changed = true;
                        }
                    });
                    if eff == StitchKindChoice::Bean {
                        let mut passes = ov.bean_passes.unwrap_or(3) as u32;
                        ui.horizontal(|ui| {
                            ui.label("Bean Passes");
                            if ui.add(egui::Slider::new(&mut passes, 2..=7)).changed() {
                                ov.bean_passes = Some(passes as u8);
                                changed = true;
                            }
                        });
                    }
                }
                StitchKindChoice::Lettering => {
                    let mut font = ov
                        .font
                        .or_else(|| standalone_idx.map(|i| next_recipe.extra_lettering[i].font))
                        .or(el.inline_font)
                        .unwrap_or_default();
                    ui.horizontal(|ui| {
                        ui.label("Font");
                        egui::ComboBox::from_id_salt("letter_font_combo")
                            .selected_text(font.label())
                            .show_ui(ui, |ui| {
                                for f in EmbroideryFontId::ALL {
                                    if ui.selectable_value(&mut font, f, f.label()).changed() {
                                        if let Some(s_idx) = standalone_idx {
                                            next_recipe.extra_lettering[s_idx].font = font;
                                        } else {
                                            ov.font = Some(font);
                                        }
                                        changed = true;
                                    }
                                }
                            });
                    });

                    let mut text_buf = if let Some(s_idx) = standalone_idx {
                        next_recipe.extra_lettering[s_idx].text.clone()
                    } else {
                        ov.text_override.clone().unwrap_or_else(|| {
                            el.label
                                .as_deref()
                                .and_then(|l| l.strip_prefix("Text: "))
                                .unwrap_or("")
                                .to_owned()
                        })
                    };
                    ui.label("Text");
                    if ui
                        .add(
                            egui::TextEdit::multiline(&mut text_buf)
                                .desired_rows(2)
                                .desired_width(f32::INFINITY),
                        )
                        .changed()
                    {
                        if let Some(s_idx) = standalone_idx {
                            next_recipe.extra_lettering[s_idx].text = text_buf;
                        } else {
                            ov.text_override = Some(text_buf);
                        }
                        changed = true;
                    }

                    let mut cap_h = ov
                        .cap_height_mm
                        .or_else(|| {
                            standalone_idx.map(|i| next_recipe.extra_lettering[i].cap_height_mm)
                        })
                        .unwrap_or(12.0);
                    ui.horizontal(|ui| {
                        ui.label("Cap Height");
                        if ui
                            .add(
                                egui::Slider::new(&mut cap_h, 3.0..=50.0)
                                    .suffix(" mm")
                                    .fixed_decimals(1),
                            )
                            .changed()
                        {
                            if let Some(s_idx) = standalone_idx {
                                next_recipe.extra_lettering[s_idx].cap_height_mm = cap_h;
                            } else {
                                ov.cap_height_mm = Some(cap_h);
                            }
                            changed = true;
                        }
                    });

                    let mut spacing_pct = ov
                        .letter_spacing_pct
                        .or_else(|| {
                            standalone_idx
                                .map(|i| next_recipe.extra_lettering[i].letter_spacing_pct)
                        })
                        .unwrap_or(100.0);
                    ui.horizontal(|ui| {
                        ui.label("Tracking");
                        if ui
                            .add(
                                egui::Slider::new(&mut spacing_pct, 60.0..=180.0)
                                    .suffix("%")
                                    .fixed_decimals(0),
                            )
                            .changed()
                        {
                            if let Some(s_idx) = standalone_idx {
                                next_recipe.extra_lettering[s_idx].letter_spacing_pct = spacing_pct;
                            } else {
                                ov.letter_spacing_pct = Some(spacing_pct);
                            }
                            changed = true;
                        }
                    });

                    let mut arch_deg = ov
                        .arch_deg
                        .or_else(|| standalone_idx.map(|i| next_recipe.extra_lettering[i].arch_deg))
                        .unwrap_or(0.0);
                    ui.horizontal(|ui| {
                        ui.label("Arch Bend");
                        if ui
                            .add(
                                egui::Slider::new(&mut arch_deg, -180.0..=180.0)
                                    .suffix("°")
                                    .fixed_decimals(0),
                            )
                            .changed()
                        {
                            if let Some(s_idx) = standalone_idx {
                                next_recipe.extra_lettering[s_idx].arch_deg = arch_deg;
                            } else {
                                ov.arch_deg = Some(arch_deg);
                            }
                            changed = true;
                        }
                    });

                    let mut trim_mode = ov
                        .letter_trim
                        .or_else(|| {
                            standalone_idx.map(|i| next_recipe.extra_lettering[i].letter_trim)
                        })
                        .unwrap_or(LetterTrimMode::Auto);
                    ui.horizontal(|ui| {
                        ui.label("Letter Trims");
                        egui::ComboBox::from_id_salt("letter_trim_combo")
                            .selected_text(trim_mode.label())
                            .show_ui(ui, |ui| {
                                for m in LetterTrimMode::ALL {
                                    if ui.selectable_value(&mut trim_mode, m, m.label()).changed() {
                                        if let Some(s_idx) = standalone_idx {
                                            next_recipe.extra_lettering[s_idx].letter_trim =
                                                trim_mode;
                                        } else {
                                            ov.letter_trim = Some(trim_mode);
                                        }
                                        changed = true;
                                    }
                                }
                            });
                    });

                    if let Some(s_idx) = standalone_idx {
                        let mut x_mm = next_recipe.extra_lettering[s_idx].x_mm;
                        let mut y_mm = next_recipe.extra_lettering[s_idx].y_mm;
                        ui.horizontal(|ui| {
                            ui.label("Position X");
                            if ui
                                .add(
                                    egui::Slider::new(&mut x_mm, -180.0..=180.0)
                                        .suffix(" mm")
                                        .fixed_decimals(1),
                                )
                                .changed()
                            {
                                next_recipe.extra_lettering[s_idx].x_mm = x_mm;
                                changed = true;
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label("Position Y");
                            if ui
                                .add(
                                    egui::Slider::new(&mut y_mm, -180.0..=180.0)
                                        .suffix(" mm")
                                        .fixed_decimals(1),
                                )
                                .changed()
                            {
                                next_recipe.extra_lettering[s_idx].y_mm = y_mm;
                                changed = true;
                            }
                        });
                        if ui
                            .button(
                                egui::RichText::new(format!("{} Delete Text Block", icons::TRASH))
                                    .color(theme.error_fg),
                            )
                            .clicked()
                        {
                            delete_standalone = true;
                        }
                    }
                }
                StitchKindChoice::Guide => {
                    ui.label(
                        egui::RichText::new("Shown for placement, never sewn")
                            .small()
                            .weak(),
                    );
                }
                StitchKindChoice::Ignore | StitchKindChoice::Auto => {
                    ui.label(
                        egui::RichText::new("Excluded from stitching")
                            .small()
                            .weak(),
                    );
                }
            }
        });

        if delete_standalone {
            next_recipe.extra_lettering.retain(|s| s.id != selected_id);
            next_recipe.sewing_order.retain(|id| id != &selected_id);
            next_recipe.elements.remove(&selected_id);
            self.selected_svg_element = None;
            self.apply_svg_recipe_edit(next_recipe);
        } else if changed {
            self.apply_svg_recipe_edit(next_recipe);
        }
    }
}
