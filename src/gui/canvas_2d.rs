//! Central canvas host, 2D stitch path renderer, interactive routing handles, guides,
//! hoop/grid overlays, stitch-length & density heatmaps, and playback transport bar.

use super::{
    COMPACT_ICON_SIZE, CanvasBackdrop, CanvasColorMode, Designer1App, HoopPreset, InspectorTab,
    PlaybackSpeed, TOOLBAR_ICON_SIZE, density_view, embroidery, format_duration, icon_text,
    mhv_preview_color, mm, paint_color_dot, recent_path_label, truncate_ui_label,
};
use crate::density::DensityMap;
use crate::gui_theme::{StudioTheme, accent_badge_frame, card_frame, hud_frame, segmented_pill};
use crate::model::{Design, DesignStats, StitchCommand};
use crate::preview::quantized_thread_index;
use crate::shv::{ColorStopBoundary, ShvStep};
use crate::svg::{Guide, StitchKindChoice, SvgCompileReport, SvgElementSummary};
use eframe::egui;
use egui::{Color32, CursorIcon, Margin, Pos2, Rect, Sense, Stroke, Vec2};
use egui_phosphor::regular as icons;
use std::time::Instant;

impl Designer1App {

    pub(super) fn show_central_canvas(&mut self, ui: &mut egui::Ui, theme: &StudioTheme) {
        let slot_tag = self.active_slot_badge();
        if let Some(canvas) = &mut self.canvas {
            let svg_elements = self
                .svg_report
                .as_ref()
                .map(|r| r.elements.as_slice())
                .unwrap_or(&[]);
            let canvas_state = CanvasViewParams {
                resizing: canvas.resize.active(ui),
                theme,
                slot_tag: &slot_tag,
                stats: &canvas.stats,
                density: &canvas.density,
                boundaries: &canvas.boundaries,
                estimated_seconds: canvas.metrics.total_seconds,
                playback_speed: self.playback_speed,
                pause_on_stop: self.pause_on_stop,
                solo_thread: self.solo_thread,
                thread_indices: &self.canvas_thread_indices,
                stitch_steps: &self.stitch_steps,
                svg_elements,
                guides: self
                    .svg_report
                    .as_ref()
                    .filter(|_| self.path_view.show_guides)
                    .map_or(&[], |r| &r.guides),
                has_guides: self
                    .svg_report
                    .as_ref()
                    .is_some_and(|r| !r.guides.is_empty()),
                selected_svg_element: self.selected_svg_element.as_deref(),
                hovered_svg_element: self.hovered_svg_element.as_deref(),
                routing_report: self
                    .svg_report
                    .as_ref()
                    .filter(|_| self.inspector_tab == InspectorTab::Stitcher),
            };
            let prev_backdrop = self.path_view.backdrop;
            let prev_visible = self.visible_stitches;
            let action = draw_canvas(
                ui,
                &mut self.embroidery,
                &canvas.design,
                &canvas_state,
                &mut self.path_view,
                &mut self.visible_stitches,
                &mut self.stitch_playing,
            );
            self.canvas_hover_mm = action.hover_mm;
            if let Some(override_edit) = action.route_target
                && let Some(report) = &self.svg_report
                && let Some(id) = &self.selected_svg_element
            {
                let mut recipe = report.recipe.clone();
                recipe.elements.insert(id.clone(), override_edit);
                self.apply_svg_recipe_edit(recipe);
            }
            if let Some(clicked_id) = action.clicked_svg_element {
                self.selected_svg_element = Some(clicked_id);
            }
            if self.path_view.backdrop != prev_backdrop || self.embroidery.take_cloth_change(ui) {
                self.save_settings();
            }
            if let Some(speed) = action.set_speed {
                self.playback_speed = speed;
                self.save_settings();
            }
            if action.toggle_pause_on_stop {
                self.pause_on_stop = !self.pause_on_stop;
                self.save_settings();
            }
            if let Some(dir) = action.jump_stop {
                self.jump_to_adjacent_stop(dir);
            } else if self.visible_stitches != prev_visible {
                self.set_visible_stitches_manual(self.visible_stitches);
            }
            if action.toggle_play {
                self.toggle_stitch_playback();
            }
            return;
        }
        self.canvas_hover_mm = None;

        // Empty-state dropzone + recent workspaces
        let available = ui.available_rect_before_wrap();
        ui.scope_builder(egui::UiBuilder::new().max_rect(available), |ui| {
            ui.centered_and_justified(|ui| {
                card_frame(theme)
                    .inner_margin(Margin::same(24))
                    .show(ui, |ui| {
                        ui.set_max_width(480.0_f32.min(ui.available_width()));
                        ui.vertical_centered(|ui| {
                            ui.label(icon_text(icons::SPARKLE, 26.0).color(theme.accent_text));
                            ui.add_space(6.0);
                            ui.heading("Drop a design or disk folder here");
                            ui.add_space(12.0);
                            ui.horizontal_wrapped(|ui| {
                                if ui.button("Open SVG…").clicked() {
                                    self.pick_and_load_svg();
                                }
                                if ui.button("New Text SVG…").clicked() {
                                    self.create_starter_text_svg();
                                }
                                if ui.button("Open Disk Folder…").clicked() {
                                    self.pick_and_load_folder();
                                }
                                if ui.button("Open Any File…").clicked() {
                                    self.pick_and_load_design_file();
                                }
                                if ui
                                    .button(format!("Browse Gotek Slots {}", icons::ARROW_RIGHT))
                                    .clicked()
                                {
                                    self.inspector_tab = InspectorTab::Gotek;
                                }
                            });
                            if !self.recent_paths.is_empty() {
                                ui.add_space(14.0);
                                ui.separator();
                                ui.add_space(6.0);
                                ui.label(egui::RichText::new("Recent Workspaces").strong());
                                ui.add_space(4.0);
                                let recents = self
                                    .recent_paths
                                    .iter()
                                    .take(5)
                                    .cloned()
                                    .collect::<Vec<_>>();
                                for path in recents {
                                    let label = recent_path_label(&path);
                                    if ui
                                        .button(format!("{} {label}", icons::FOLDER_OPEN))
                                        .on_hover_text(path.display().to_string())
                                        .clicked()
                                    {
                                        self.open_path(path);
                                    }
                                }
                            }
                        });
                    });
            });
        });
    }
}

fn stitch_scrubber(
    ui: &mut egui::Ui,
    theme: &StudioTheme,
    stop_color: impl Fn(usize) -> Color32,
    steps: &[ShvStep],
    boundaries: &[ColorStopBoundary],
    visible: &mut usize,
) {
    let total = steps.len();
    if total == 0 {
        return;
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        if ui
            .add_enabled(*visible > 0, egui::Button::new("Start"))
            .on_hover_text("Jump to stitch 0 (Home / Start)")
            .clicked()
        {
            *visible = 0;
        }
        if ui
            .add_enabled(*visible > 0, egui::Button::new("-1"))
            .on_hover_text("Step back one stitch (Left arrow)")
            .clicked()
        {
            *visible -= 1;
        }
        let last_record = steps[total - 1].record_number;
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let resp = ui.add(
                egui::Slider::new(visible, 0..=total)
                    .smart_aim(false)
                    .custom_formatter(|value, _| {
                        (value as usize)
                            .checked_sub(1)
                            .map_or(0, |i| steps[i].record_number)
                            .to_string()
                    })
                    .custom_parser(|value| {
                        let record = value.trim().parse::<usize>().ok()?;
                        Some(steps.partition_point(|step| step.record_number <= record) as f64)
                    }),
            );
            let bar_w = resp.rect.width().max(40.0);
            let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(bar_w, 5.0), Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(bar_rect, 2.5, theme.card_stroke);
            for boundary in boundaries {
                let start_t = boundary.start_step as f32 / total as f32;
                let end_t = (boundary.end_step + 1) as f32 / total as f32;
                let x0 = egui::lerp(bar_rect.left()..=bar_rect.right(), start_t);
                let x1 = egui::lerp(bar_rect.left()..=bar_rect.right(), end_t);
                if x1 > x0 {
                    let seg = Rect::from_min_max(
                        Pos2::new(x0, bar_rect.top()),
                        Pos2::new(x1, bar_rect.bottom()),
                    );
                    painter.rect_filled(seg, 0.0, stop_color(boundary.stop_index));
                }
            }
            if *visible > 0 {
                let pos_x = egui::lerp(
                    bar_rect.left()..=bar_rect.right(),
                    (*visible as f32 / total as f32).clamp(0.0, 1.0),
                );
                painter.line_segment(
                    [
                        Pos2::new(pos_x, bar_rect.top() - 1.0),
                        Pos2::new(pos_x, bar_rect.bottom() + 1.0),
                    ],
                    Stroke::new(2.0, theme.accent_fill),
                );
            }
        });
        ui.label(egui::RichText::new(format!("/ {last_record}")).small());
        if ui
            .add_enabled(*visible < total, egui::Button::new("+1"))
            .on_hover_text("Step forward one stitch (Right arrow)")
            .clicked()
        {
            *visible += 1;
        }
        if ui
            .add_enabled(*visible < total, egui::Button::new("End"))
            .on_hover_text("Jump to final stitch")
            .clicked()
        {
            *visible = total;
        }
    });
}

pub(super) struct PathView {
    pub(super) show_cm_grid: bool,
    pub(super) show_jumps: bool,
    /// Shared with the 3D view.
    pub(super) show_guides: bool,
    pub(super) color_mode: CanvasColorMode,
    pub(super) backdrop: CanvasBackdrop,
    pub(super) hoop_preset: HoopPreset,
    pub(super) zoom: f32,
    pub(super) pan: Vec2,
    pub(super) pending_focus_mm: Option<(f32, f32)>,
    pub(super) focus_marker: Option<(f32, f32, Instant)>,
}

impl Default for PathView {
    fn default() -> Self {
        Self {
            show_cm_grid: true,
            show_jumps: true,
            show_guides: true,
            color_mode: CanvasColorMode::ThreadRgb,
            backdrop: CanvasBackdrop::LinenLight,
            hoop_preset: HoopPreset::Standard100,
            zoom: 1.0,
            pan: Vec2::ZERO,
            pending_focus_mm: None,
            focus_marker: None,
        }
    }
}

impl PathView {
    pub(super) fn fit(&mut self) {
        self.zoom = 1.0;
        self.pan = Vec2::ZERO;
    }

    pub(super) fn controls(&mut self, ui: &mut egui::Ui, params: &CanvasViewParams<'_>, narrow: bool) {
        let fits_hoop = self.hoop_preset.fits_design(params.stats);
        let hoop_text = if self.hoop_preset == HoopPreset::Off {
            "Hoop Off".to_owned()
        } else if fits_hoop {
            format!("{} {}", icons::CHECK, self.hoop_preset.short_label())
        } else {
            format!("{} >{}", icons::WARNING, self.hoop_preset.short_label())
        };
        let hoop_color = if self.hoop_preset == HoopPreset::Off {
            ui.visuals().text_color()
        } else if fits_hoop {
            params.theme.success_fg
        } else {
            params.theme.error_fg
        };
        ui.menu_button(egui::RichText::new(hoop_text).color(hoop_color), |ui| {
            for preset in HoopPreset::ALL {
                if ui
                    .selectable_label(self.hoop_preset == preset, preset.menu_label())
                    .clicked()
                {
                    self.hoop_preset = preset;
                    ui.close();
                }
            }
        });

        if narrow {
            ui.menu_button("View", |ui| {
                ui.checkbox(&mut self.show_jumps, "Jumps");
                ui.checkbox(&mut self.show_cm_grid, "Grid");
                ui.separator();
                for mode in CanvasColorMode::ALL {
                    ui.selectable_value(&mut self.color_mode, mode, mode.short_label());
                }
                ui.separator();
                for option in CanvasBackdrop::ALL {
                    ui.selectable_value(&mut self.backdrop, option, option.label());
                }
            });
        } else {
            ui.separator();
            if ui
                .selectable_label(self.show_jumps, "Jumps")
                .on_hover_text("Toggle jump/trim path overlay (J)")
                .clicked()
            {
                self.show_jumps = !self.show_jumps;
            }
            if ui
                .selectable_label(self.show_cm_grid, "Grid")
                .on_hover_text("Toggle 1 cm grid (G)")
                .clicked()
            {
                self.show_cm_grid = !self.show_cm_grid;
            }
            let color_mode_options = CanvasColorMode::ALL.map(|mode| (mode, mode.short_label()));
            segmented_pill(
                ui,
                params.theme,
                "canvas_color_mode",
                &mut self.color_mode,
                &color_mode_options,
            );

            ui.separator();
            for option in CanvasBackdrop::ALL {
                let (dot_rect, dot_resp) =
                    ui.allocate_exact_size(Vec2::splat(16.0), Sense::click());
                if dot_resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                let border = if self.backdrop == option {
                    Stroke::new(2.0_f32, params.theme.accent_fill)
                } else {
                    Stroke::new(1.0_f32, Color32::from_gray(130))
                };
                ui.painter()
                    .circle(dot_rect.center(), 6.0, option.bg_color(), border);
                if dot_resp.on_hover_text(option.label()).clicked() {
                    self.backdrop = option;
                }
            }
        }
    }
}

pub(super) struct CanvasViewParams<'a> {
    pub(super) resizing: bool,
    pub(super) theme: &'a StudioTheme,
    pub(super) slot_tag: &'a str,
    pub(super) stats: &'a DesignStats,
    pub(super) density: &'a DensityMap,
    pub(super) boundaries: &'a [ColorStopBoundary],
    pub(super) estimated_seconds: f64,
    pub(super) playback_speed: PlaybackSpeed,
    pub(super) pause_on_stop: bool,
    pub(super) solo_thread: Option<usize>,
    pub(super) thread_indices: &'a [usize],
    pub(super) stitch_steps: &'a [ShvStep],
    pub(super) svg_elements: &'a [SvgElementSummary],
    /// Empty while guides are switched off.
    pub(super) guides: &'a [Guide],
    pub(super) has_guides: bool,
    pub(super) selected_svg_element: Option<&'a str>,
    pub(super) hovered_svg_element: Option<&'a str>,
    pub(super) routing_report: Option<&'a SvgCompileReport>,
}

#[derive(Default)]
pub(super) struct CanvasAction {
    pub(super) toggle_play: bool,
    pub(super) hover_mm: Option<(f32, f32)>,
    pub(super) jump_stop: Option<isize>,
    pub(super) set_speed: Option<PlaybackSpeed>,
    pub(super) toggle_pause_on_stop: bool,
    pub(super) clicked_svg_element: Option<String>,
    pub(super) route_target: Option<crate::svg::ElementOverride>,
}

/// Trace guide shapes over the stitches. Only convex shapes get their fill,
/// because the painter cannot fill others correctly.
pub(super) fn draw_guides(painter: &egui::Painter, guides: &[Guide], map: impl Fn(f32, f32) -> Pos2) {
    let color32 = |c: crate::color::Rgb| Color32::from_rgb(c.r, c.g, c.b);
    for guide in guides {
        let mut points: Vec<_> = guide.points.iter().map(|&[x, y]| map(x, y)).collect();
        if guide.closed {
            if let Some((rgb, opacity)) = guide.fill
                && is_convex(&guide.points)
            {
                painter.add(egui::Shape::convex_polygon(
                    points.clone(),
                    color32(rgb).gamma_multiply(opacity),
                    Stroke::NONE,
                ));
            }
            points.extend(points.first().copied());
        }
        painter.extend(egui::Shape::dashed_line(
            &points,
            Stroke::new(1.5_f32, color32(guide.color)),
            6.0,
            3.0,
        ));
    }
}

pub(super) fn is_convex(points: &[[f32; 2]]) -> bool {
    let n = points.len();
    let mut turns = [false; 2];
    let mut winding = 0.0;
    for i in 0..n {
        let [a, b, c] = [0, 1, 2].map(|k| Pos2::from(points[(i + k) % n]));
        let (u, v) = (b - a, c - b);
        let cross = u.x * v.y - u.y * v.x;
        // Ignore rounding on straight runs and at a repeated closing point.
        if cross.abs() > 1e-3 * u.length() * v.length() {
            turns[usize::from(cross > 0.0)] = true;
        }
        winding += cross.atan2(u.dot(v));
    }
    n >= 3 && turns[0] != turns[1] && winding.abs() < 1.5 * std::f32::consts::TAU
}

pub(super) fn editable_route(el: &SvgElementSummary) -> bool {
    el.satin_ends.is_some()
        || matches!(
            el.effective_kind,
            StitchKindChoice::Running | StitchKindChoice::Bean | StitchKindChoice::Tatami
        )
}

pub(super) fn draw_route_handles(
    ui: &egui::Ui,
    response: &egui::Response,
    params: &CanvasViewParams<'_>,
    action: &mut CanvasAction,
    map: impl Fn(i32, i32) -> Pos2,
    unmap: impl Fn(Pos2) -> [f32; 2],
) {
    let rect = response.rect;
    if !params.svg_elements.is_empty()
        && response.clicked()
        && let Some(pos) = response.interact_pointer_pos()
        && rect.contains(pos)
    {
        let [x_u, y_u] = unmap(pos).map(|v| v.round() as i32);
        let picked = params
            .svg_elements
            .iter()
            .enumerate()
            .filter_map(|(idx, el)| {
                let [left, bottom, right, top] = el.bounds_units?;
                if x_u >= left - 15 && x_u <= right + 15 && y_u >= bottom - 15 && y_u <= top + 15 {
                    let area = ((right - left).max(1) as i64) * ((top - bottom).max(1) as i64);
                    Some((area, std::cmp::Reverse(idx), el.id.as_str()))
                } else {
                    None
                }
            })
            .min();
        if let Some((_, _, id)) = picked {
            action.clicked_svg_element = Some(id.to_owned());
        }
    }

    let Some(report) = params.routing_report else {
        return;
    };

    let Some((index, el)) = report
        .elements
        .iter()
        .enumerate()
        .find(|(_, e)| Some(e.id.as_str()) == params.selected_svg_element && editable_route(e))
    else {
        return;
    };
    let Some([a, b]) = el.endpoints else { return };
    let fill = el.effective_kind == StitchKindChoice::Tatami;
    let independent = fill || el.compound || el.satin_ends.is_some();
    let single = !independent && a == b;
    let start = map(a.0, a.1);
    let end = map(b.0, b.1);
    let painter = ui.painter_at(rect);
    for (exit, anchor) in [(false, start), (true, end)] {
        if exit && single {
            continue;
        }
        let offset = if !single && start.distance(end) < 26.0 {
            Vec2::new(
                if exit == (end.x >= start.x) {
                    14.0
                } else {
                    -14.0
                },
                0.0,
            )
        } else {
            Vec2::ZERO
        };
        let handle = anchor + offset;
        let hit = Rect::from_center_size(handle, Vec2::splat(24.0)).intersect(rect);
        let label = match (single, exit, fill) {
            (_, true, _) if el.satin_ends.is_some() => "Drag to pin the satin exit",
            (_, false, _) if el.satin_ends.is_some() => "Drag to pin the satin entry",
            (_, true, false) if el.compound => "Drag to set the last path’s exit",
            (_, false, false) if el.compound => "Drag to set the first path’s entry",
            (true, _, _) => "Drag to move the loop start and end",
            (_, true, true) => "Drag to choose the nearest feasible fill exit",
            (_, false, true) => "Drag to set the fill entry",
            (_, true, false) => "Drag the end to reverse the path",
            _ => "Drag the start to reverse the path",
        };
        let drag = ui
            .interact(
                hit,
                response.id.with((&el.id, exit)),
                Sense::click_and_drag(),
            )
            .on_hover_and_drag_cursor(CursorIcon::Grab)
            .on_hover_text(label);
        let mut landing = None;
        let dragging = drag.dragged() || drag.drag_stopped();
        let key = drag.id.with("route_preview");
        type Prediction = ([f32; 2], (i32, i32));
        let pos = if dragging && let Some(pos) = drag.interact_pointer_pos() {
            if let Some(ends) = el.satin_ends {
                for (x, y) in ends {
                    painter.circle_stroke(
                        map(x, y),
                        12.0,
                        Stroke::new(2.0, params.theme.accent_fill),
                    );
                }
            }
            if rect.contains(pos) {
                let mut target = unmap(pos);
                if let Some(ends) = el.satin_ends {
                    let [x, y] = target;
                    let dist = |(u, v): (i32, i32)| (x - u as f32).hypot(y - v as f32);
                    let p = if dist(ends[0]) <= dist(ends[1]) {
                        ends[0]
                    } else {
                        ends[1]
                    };
                    target = [p.0 as f32, p.1 as f32];
                } else if !independent && !single {
                    // Open paths have exactly two possible orientations.
                    let reverse =
                        pos.distance(anchor) > pos.distance(if exit { start } else { end });
                    let p = if reverse { b } else { a };
                    target = [p.0 as f32, p.1 as f32];
                }
                let mut ov = report
                    .recipe
                    .elements
                    .get(&el.id)
                    .cloned()
                    .unwrap_or_default();
                let pin = Some(report.page_mm(target));
                if exit && independent {
                    ov.end_mm = pin;
                } else {
                    ov.start_mm = pin;
                }
                // Reuse the prediction while the pointer rests or stays on
                // the same discrete target. Only release changes the recipe.
                let cached = ui.data(|data| data.get_temp::<Prediction>(key));
                let snapped = cached
                    .filter(|(last, _)| !drag.drag_started() && *last == target)
                    .map(|(_, p)| p)
                    .or_else(|| {
                        let point = report.preview_endpoint(index, &ov, exit)?;
                        ui.data_mut(|data| data.insert_temp(key, (target, point)));
                        Some(point)
                    });
                if let Some((x, y)) = snapped {
                    landing = Some(map(x, y));
                }
                if drag.drag_stopped() {
                    action.route_target = Some(ov);
                }
            }
            pos
        } else {
            handle
        };
        let color = if exit {
            Color32::from_rgb(191, 47, 58)
        } else {
            Color32::from_rgb(0, 121, 82)
        };
        if drag.drag_stopped() {
            ui.data_mut(|data| data.remove::<Prediction>(key));
        }
        if let Some(point) = landing {
            painter.line_segment([point, pos], Stroke::new(2.0, color));
            painter.circle(point, 4.0, color, Stroke::new(1.5, Color32::WHITE));
        } else if !dragging {
            painter.line_segment([anchor, pos], Stroke::new(2.0, color));
        }
        painter.circle(
            pos,
            if drag.hovered() { 11.0 } else { 9.5 },
            color,
            Stroke::new(2.0, Color32::WHITE),
        );
        painter.text(
            pos,
            egui::Align2::CENTER_CENTER,
            if exit { "E" } else { "S" },
            egui::FontId::proportional(12.0),
            Color32::WHITE,
        );
    }
}

pub(super) fn draw_design_path(
    ui: &egui::Ui,
    response: &egui::Response,
    design: &Design,
    params: &CanvasViewParams<'_>,
    path: &mut PathView,
    visible_stitches: usize,
    action: &mut CanvasAction,
) {
    let rect = response.rect;
    let zoom = &mut path.zoom;
    let pan = &mut path.pan;
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 8.0, path.backdrop.bg_color());

    let stats = params.stats;
    let (span_x, span_y) = if let Some((hw_mm, hh_mm)) = path.hoop_preset.dimensions_mm() {
        let hoop_units_x = hw_mm * 10.0;
        let hoop_units_y = hh_mm * 10.0;
        (
            (stats.width.max(1) as f32).max(hoop_units_x),
            (stats.height.max(1) as f32).max(hoop_units_y),
        )
    } else {
        (stats.width.max(1) as f32, stats.height.max(1) as f32)
    };

    let pad = 42.0_f32;
    let fit_scale = ((rect.width() - 2.0 * pad) / span_x)
        .min((rect.height() - 2.0 * pad) / span_y)
        .max(0.01);
    let design_center_x = if path.hoop_preset.dimensions_mm().is_some() {
        0.0
    } else {
        (stats.left + stats.right) as f32 / 2.0
    };
    let design_center_y = if path.hoop_preset.dimensions_mm().is_some() {
        0.0
    } else {
        (stats.bottom + stats.top) as f32 / 2.0
    };
    if let Some((fx_mm, fy_mm)) = path.pending_focus_mm.take() {
        let target_zoom = (*zoom).max(4.0).clamp(1.0, 12.0);
        *zoom = target_zoom;
        let target_scale = fit_scale * target_zoom;
        let fx_u = fx_mm * 10.0;
        let fy_u = fy_mm * 10.0;
        *pan = Vec2::new(
            -(fx_u - design_center_x) * target_scale,
            (fy_u - design_center_y) * target_scale,
        );
    }
    let scale = fit_scale * *zoom;
    let center = rect.center() + *pan;

    let map = |x: i32, y: i32| -> Pos2 {
        Pos2::new(
            center.x + (x as f32 - design_center_x) * scale,
            center.y - (y as f32 - design_center_y) * scale,
        )
    };

    if response.dragged() {
        *pan += ui.input(|i| i.pointer.delta());
    }
    if response.hovered() {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll != 0.0 {
            let old_zoom = *zoom;
            let next_zoom = (old_zoom * (1.0 + scroll * 0.0015)).clamp(0.1, 20.0);
            if old_zoom != 0.0 {
                let factor = next_zoom / old_zoom;
                if let Some(pointer_pos) = ui.input(|i| i.pointer.hover_pos()) {
                    let offset = pointer_pos - rect.center();
                    *pan = offset * (1.0 - factor) + *pan * factor;
                } else {
                    *pan *= factor;
                }
            }
            *zoom = next_zoom;
        }
    }

    if path.show_cm_grid {
        let (gl, gr, gb, gt) = if let Some((hw_mm, hh_mm)) = path.hoop_preset.dimensions_mm() {
            let half_w = (hw_mm * 5.0).round() as i32;
            let half_h = (hh_mm * 5.0).round() as i32;
            (
                stats.left.min(-half_w),
                stats.right.max(half_w),
                stats.bottom.min(-half_h),
                stats.top.max(half_h),
            )
        } else {
            (stats.left, stats.right, stats.bottom, stats.top)
        };
        draw_cm_grid(&painter, rect, [gl, gr, gb, gt], path.backdrop, &map);
    }

    if let Some((hw_mm, hh_mm)) = path.hoop_preset.dimensions_mm() {
        let half_w = (hw_mm * 5.0).round() as i32;
        let half_h = (hh_mm * 5.0).round() as i32;
        let tl = map(-half_w, half_h);
        let br = map(half_w, -half_h);
        let hoop_rect = Rect::from_min_max(tl, br);
        let fits = path.hoop_preset.fits_design(stats);

        // Subtle outer dimming veil so the active hoop region reads crisply
        let veil = if path.backdrop == CanvasBackdrop::LinenLight {
            Color32::from_rgba_unmultiplied(15, 23, 42, 24)
        } else {
            Color32::from_rgba_unmultiplied(6, 9, 14, 68)
        };
        let visible_hoop = hoop_rect.intersect(rect);
        if visible_hoop.is_positive() {
            if visible_hoop.top() > rect.top() {
                painter.rect_filled(
                    Rect::from_min_max(
                        rect.left_top(),
                        Pos2::new(rect.right(), visible_hoop.top()),
                    ),
                    0.0,
                    veil,
                );
            }
            if visible_hoop.bottom() < rect.bottom() {
                painter.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(rect.left(), visible_hoop.bottom()),
                        rect.right_bottom(),
                    ),
                    0.0,
                    veil,
                );
            }
            if visible_hoop.left() > rect.left() {
                painter.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(rect.left(), visible_hoop.top()),
                        Pos2::new(visible_hoop.left(), visible_hoop.bottom()),
                    ),
                    0.0,
                    veil,
                );
            }
            if visible_hoop.right() < rect.right() {
                painter.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(visible_hoop.right(), visible_hoop.top()),
                        Pos2::new(rect.right(), visible_hoop.bottom()),
                    ),
                    0.0,
                    veil,
                );
            }
        }

        let hoop_color = if fits {
            Color32::from_rgba_unmultiplied(16, 185, 129, 210)
        } else {
            Color32::from_rgba_unmultiplied(239, 68, 68, 225)
        };
        draw_dashed_rect(&painter, hoop_rect, Stroke::new(1.75_f32, hoop_color));
        painter.text(
            hoop_rect.left_top() + Vec2::new(6.0, 4.0),
            egui::Align2::LEFT_TOP,
            format!("{} mm", path.hoop_preset.short_label()),
            egui::TextStyle::Small.resolve(ui.style()),
            hoop_color,
        );
    }

    let stitch_steps = params.stitch_steps;
    let visible_points = if visible_stitches == stitch_steps.len() {
        usize::MAX
    } else {
        visible_stitches
            .checked_sub(1)
            .map_or(0, |index| stitch_steps[index].point_end)
    };
    let mut needle_pos: Option<Pos2> = None;

    let mut prev: Option<Pos2> = None;
    let mut prev_logic: Option<(i32, i32)> = None;
    let mut thread_index = 0usize;
    let thread_dimmed = |thread_index| {
        params
            .solo_thread
            .is_some_and(|solo| params.thread_indices.get(thread_index) != Some(&solo))
    };
    let use_4bpp = path.color_mode == CanvasColorMode::Machine4Bpp;
    let length_heatmap = path.color_mode == CanvasColorMode::LengthHeatmap;
    let density_heatmap = path.color_mode == CanvasColorMode::DensityHeatmap;
    let stitch_width = (scale * 0.45).clamp(1.15, 3.6);
    let draw_needle_dots = scale >= 2.2 && !density_heatmap;
    let depth_alpha = if path.backdrop == CanvasBackdrop::LinenLight {
        26
    } else {
        42
    };
    let cull_rect = rect.expand(12.0);
    let mut current_color = effective_canvas_thread_color(
        design,
        thread_index,
        use_4bpp,
        density_heatmap || thread_dimmed(thread_index),
    );

    // During resize, batch flat stitches into one mesh. The settled frame
    // restores antialiasing, shadows and needle dots.
    let mut batch = params.resizing.then(|| {
        let count = visible_points.min(design.points.len());
        let mut mesh = egui::Mesh::default();
        mesh.reserve_vertices(4 * count);
        mesh.reserve_triangles(2 * count);
        mesh
    });
    for p in design.points.iter().take(visible_points) {
        match &p.command {
            StitchCommand::End => break,
            StitchCommand::Jump | StitchCommand::Trim => {
                let pos = map(p.x, p.y);
                needle_pos = Some(pos);
                if path.show_jumps && !density_heatmap {
                    let jump_alpha = if thread_dimmed(thread_index) { 70 } else { 220 };
                    let jump_col = Color32::from_rgba_unmultiplied(210, 42, 42, jump_alpha);
                    if let Some(prev_pos) = prev
                        && (cull_rect.contains(prev_pos) || cull_rect.contains(pos))
                    {
                        draw_dotted_line(&painter, prev_pos, pos, Stroke::new(1.0_f32, jump_col));
                    }
                    if cull_rect.contains(pos) {
                        painter.circle_filled(pos, 1.5, jump_col);
                    }
                }
                prev = Some(pos);
                prev_logic = Some((p.x, p.y));
            }
            StitchCommand::Stitch => {
                let pos = map(p.x, p.y);
                needle_pos = Some(pos);
                let dimmed = density_heatmap || thread_dimmed(thread_index);
                let visible_seg = prev
                    .map(|s| {
                        let min_x = s.x.min(pos.x);
                        let max_x = s.x.max(pos.x);
                        let min_y = s.y.min(pos.y);
                        let max_y = s.y.max(pos.y);
                        max_x >= cull_rect.left()
                            && min_x <= cull_rect.right()
                            && max_y >= cull_rect.top()
                            && min_y <= cull_rect.bottom()
                    })
                    .unwrap_or_else(|| cull_rect.contains(pos));
                if visible_seg {
                    let seg_color = if length_heatmap {
                        let len_mm = prev_logic.map_or(0.0, |(px, py)| {
                            ((p.x - px) as f32).hypot((p.y - py) as f32) * 0.1
                        });
                        heatmap_color(len_mm, dimmed)
                    } else {
                        current_color
                    };
                    if let (Some(mesh), Some(start)) = (&mut batch, prev) {
                        let normal = (pos - start).normalized().rot90() * (0.5 * stitch_width);
                        let base = mesh.vertices.len() as u32;
                        for corner in [start - normal, start + normal, pos + normal, pos - normal] {
                            mesh.colored_vertex(corner, seg_color);
                        }
                        mesh.add_triangle(base, base + 1, base + 2);
                        mesh.add_triangle(base, base + 2, base + 3);
                    } else if let Some(prev_pos) = prev {
                        if !dimmed && stitch_width >= 1.5 {
                            painter.line_segment(
                                [prev_pos + Vec2::new(0.0, 0.7), pos + Vec2::new(0.0, 0.7)],
                                Stroke::new(
                                    stitch_width,
                                    Color32::from_rgba_unmultiplied(0, 0, 0, depth_alpha),
                                ),
                            );
                        }
                        painter.line_segment([prev_pos, pos], Stroke::new(stitch_width, seg_color));
                    } else {
                        painter.circle_filled(pos, (stitch_width * 0.9).max(1.5), seg_color);
                    }
                    if batch.is_none() && draw_needle_dots && !dimmed {
                        let dot_alpha = 180;
                        painter.circle_filled(
                            pos,
                            (stitch_width * 0.42).clamp(1.1, 2.0),
                            Color32::from_rgba_unmultiplied(
                                seg_color.r(),
                                seg_color.g(),
                                seg_color.b(),
                                dot_alpha,
                            ),
                        );
                    }
                }
                prev = Some(pos);
                prev_logic = Some((p.x, p.y));
            }
            StitchCommand::ColorChange | StitchCommand::Stop => {
                thread_index = (thread_index + 1).min(design.threads.len().saturating_sub(1));
                current_color = effective_canvas_thread_color(
                    design,
                    thread_index,
                    use_4bpp,
                    density_heatmap || thread_dimmed(thread_index),
                );
                prev = None;
                prev_logic = None;
            }
            StitchCommand::Other(_) => {
                prev = None;
                prev_logic = None;
            }
        }
    }

    if let Some(mesh) = batch {
        painter.add(mesh);
    }

    if density_heatmap {
        let dark_bg = path.backdrop == CanvasBackdrop::DarkSlate;
        density_view::draw_density_heatmap(&painter, rect, params.density, dark_bg, &|x_mm, y_mm| {
            Pos2::new(
                center.x + (x_mm * 10.0 - design_center_x) * scale,
                center.y - (y_mm * 10.0 - design_center_y) * scale,
            )
        });
    }

    // Pulsing crosshair when locating a preflight issue
    if let Some((fx_mm, fy_mm, started)) = path.focus_marker {
        let elapsed = started.elapsed().as_secs_f32();
        if elapsed < 2.6 {
            let pulse = 1.0 - (elapsed / 2.6);
            let ring_r = 10.0 + (elapsed * 18.0) % 16.0;
            let fpos = Pos2::new(
                center.x + (fx_mm * 10.0 - design_center_x) * scale,
                center.y - (fy_mm * 10.0 - design_center_y) * scale,
            );
            let col = params.theme.accent_fill.gamma_multiply(pulse.clamp(0.25, 1.0));
            painter.circle_stroke(fpos, ring_r, Stroke::new(2.2, col));
            painter.circle_stroke(fpos, 5.0, Stroke::new(2.0, Color32::WHITE));
            ui.ctx().request_repaint();
        } else {
            path.focus_marker = None;
        }
    }

    if visible_stitches < stitch_steps.len()
        && let Some(pos) = needle_pos
    {
        let needle_color = params.theme.accent_fill;
        let cross_stroke = Stroke::new(1.8_f32, needle_color);
        painter.circle_stroke(pos, 6.0, cross_stroke);
        painter.line_segment(
            [
                Pos2::new(pos.x - 10.0, pos.y),
                Pos2::new(pos.x + 10.0, pos.y),
            ],
            cross_stroke,
        );
        painter.line_segment(
            [
                Pos2::new(pos.x, pos.y - 10.0),
                Pos2::new(pos.x, pos.y + 10.0),
            ],
            cross_stroke,
        );
    }

    if params.hovered_svg_element != params.selected_svg_element
        && let Some(id) = params.hovered_svg_element
        && let Some(el) = params.svg_elements.iter().find(|e| e.id == id)
        && let Some([left, bottom, right, top]) = el.bounds_units
    {
        let box_rect = Rect::from_min_max(map(left, top), map(right, bottom)).expand(3.0);
        draw_dashed_rect(
            &painter,
            box_rect,
            Stroke::new(1.5_f32, params.theme.info_fg),
        );
        let label = el.label.as_deref().unwrap_or(&el.id);
        painter.text(
            box_rect.left_top() + Vec2::new(2.0, -2.0),
            egui::Align2::LEFT_BOTTOM,
            truncate_ui_label(label, 28),
            egui::TextStyle::Small.resolve(ui.style()),
            params.theme.info_fg,
        );
    }
    if let Some(id) = params.selected_svg_element
        && let Some(el) = params.svg_elements.iter().find(|e| e.id == id)
        && let Some([left, bottom, right, top]) = el.bounds_units
    {
        let box_rect = Rect::from_min_max(map(left, top), map(right, bottom)).expand(3.0);
        draw_dashed_rect(
            &painter,
            box_rect,
            Stroke::new(2.0_f32, params.theme.accent_fill),
        );
        let label = el.label.as_deref().unwrap_or(&el.id);
        painter.text(
            box_rect.left_top() + Vec2::new(2.0, -2.0),
            egui::Align2::LEFT_BOTTOM,
            truncate_ui_label(label, 28),
            egui::TextStyle::Small.resolve(ui.style()),
            params.theme.accent_fill,
        );
    }

    draw_guides(&painter, params.guides, |x, y| {
        Pos2::new(
            center.x + (x - design_center_x) * scale,
            center.y - (y - design_center_y) * scale,
        )
    });
    draw_route_handles(ui, response, params, action, map, |pos| {
        [
            (pos.x - center.x) / scale + design_center_x,
            (center.y - pos.y) / scale + design_center_y,
        ]
    });

    action.hover_mm = ui
        .input(|i| i.pointer.hover_pos())
        .filter(|pos| rect.contains(*pos))
        .map(|pos| {
            let x_mm = ((pos.x - center.x) / scale + design_center_x) * 0.1;
            let y_mm = ((center.y - pos.y) / scale + design_center_y) * 0.1;
            (x_mm, y_mm)
        });
}

pub(super) fn draw_canvas(
    ui: &mut egui::Ui,
    embroidery: &mut embroidery::Preview,
    design: &Design,
    params: &CanvasViewParams<'_>,
    path: &mut PathView,
    visible_stitches: &mut usize,
    stitch_playing: &mut bool,
) -> CanvasAction {
    let mut action = CanvasAction::default();
    let stitch_steps = params.stitch_steps;
    let desired = ui.available_size().max(Vec2::new(240.0, 240.0));
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click_and_drag());
    // Size the overlays in ems so larger density settings switch layouts sooner.
    let body_size = egui::TextStyle::Body.resolve(ui.style()).size;
    let width_ems = rect.width() / body_size;
    let narrow = width_ems < 51.0;
    let stacked = width_ems < 55.0;
    if embroidery.enabled {
        embroidery.paint(
            ui,
            &response,
            design,
            path.hoop_preset,
            stacked,
            *visible_stitches,
            params,
            &mut action,
        );
    } else {
        draw_design_path(
            ui,
            &response,
            design,
            params,
            path,
            *visible_stitches,
            &mut action,
        );
    }
    let visuals = ui.visuals().clone();
    let stats = params.stats;

    // Top-right HUD toolbar pill
    let toolbar = egui::Area::new(ui.id().with("path_view_toolbar"))
        .order(egui::Order::Middle)
        .fixed_pos(rect.right_top() + Vec2::new(-10.0, 10.0))
        .pivot(egui::Align2::RIGHT_TOP)
        .show(ui.ctx(), |ui| {
            hud_frame(params.theme, 14, Margin::symmetric(10, 5)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    if rect.width() < 455.0 {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        ui.spacing_mut().button_padding.x = 5.0;
                    }
                    if embroidery.enabled {
                        embroidery.controls(ui);
                    } else {
                        path.controls(ui, params, narrow);
                    }
                    if params.has_guides
                        && ui
                            .selectable_label(path.show_guides, "Guides")
                            .on_hover_text("Show placement guides, which are never sewn (U)")
                            .clicked()
                    {
                        path.show_guides = !path.show_guides;
                    }
                    ui.separator();
                    if ui
                        .button("Fit")
                        .on_hover_text("Fit design from above (F)")
                        .clicked()
                    {
                        if embroidery.enabled {
                            embroidery.fit();
                        } else {
                            path.fit();
                        }
                    }
                    ui.separator();
                    if segmented_pill(
                        ui,
                        params.theme,
                        "canvas_dimension",
                        &mut embroidery.enabled,
                        &[(false, "2D"), (true, "3D")],
                    ) {
                        ui.ctx().request_repaint();
                    }
                });
            });
        });

    // Top-left floating badge (non-interactable so canvas drag/zoom passes right through)
    let badge_width = toolbar.response.rect.left() - rect.left() - 20.0;
    if badge_width >= 11.0 * body_size {
        egui::Area::new(ui.id().with("canvas_top_left_badge"))
            .order(egui::Order::Middle)
            .interactable(false)
            .fixed_pos(rect.left_top() + Vec2::new(10.0, 10.0))
            .pivot(egui::Align2::LEFT_TOP)
            .show(ui.ctx(), |ui| {
                ui.set_max_width(badge_width);
                hud_frame(params.theme, 14, Margin::symmetric(10, 5)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        accent_badge_frame(params.theme).show(ui, |ui| {
                            ui.label(
                                egui::RichText::new(params.slot_tag)
                                    .strong()
                                    .small()
                                    .color(params.theme.accent_text),
                            );
                        });
                        ui.add(
                            egui::Label::new(egui::RichText::new(&design.name).strong()).truncate(),
                        );
                    });
                });
            });
    }

    let legend_bottom = {
        let stop_color = |idx| thread_color(design, idx, embroidery.enabled);
        let total_stops = params.boundaries.len().max(1);
        let active_step = (*visible_stitches)
            .checked_sub(1)
            .and_then(|idx| stitch_steps.get(idx))
            .or_else(|| stitch_steps.first());
        let active_stop_idx = active_step.map_or(0, |s| s.stop_index);
        let active_kind_label = active_step.map_or("Ready", |s| s.kind.label());

        let scrubber = egui::Area::new(ui.id().with("canvas_scrubber_pill"))
            .order(egui::Order::Middle)
            .fixed_pos(Pos2::new(rect.center().x, rect.bottom() - 12.0))
            .pivot(egui::Align2::CENTER_BOTTOM)
            .show(ui.ctx(), |ui| {
                hud_frame(params.theme, 16, Margin::symmetric(12, 6)).show(ui, |ui| {
                    let scrub = |ui: &mut egui::Ui,
                                 visible_stitches: &mut usize,
                                 stitch_playing: &mut bool| {
                        if rect.width() < 500.0 {
                            ui.spacing_mut().slider_width = 70.0;
                            ui.spacing_mut().button_padding.x = 5.0;
                        }
                        let before = *visible_stitches;
                        stitch_scrubber(
                            ui,
                            params.theme,
                            stop_color,
                            stitch_steps,
                            params.boundaries,
                            visible_stitches,
                        );
                        if *visible_stitches != before {
                            *stitch_playing = false;
                            ui.ctx().request_repaint();
                        }
                    };
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let play_icon = if *stitch_playing {
                            icons::PAUSE
                        } else {
                            icons::PLAY
                        };
                        if ui
                            .button(icon_text(play_icon, TOOLBAR_ICON_SIZE))
                            .on_hover_text("Play / pause stitch order (Space)")
                            .clicked()
                        {
                            action.toggle_play = true;
                        }
                        ui.menu_button(
                            egui::RichText::new(params.playback_speed.label()).small(),
                            |ui| {
                                for speed in PlaybackSpeed::ALL {
                                    if ui
                                        .selectable_label(
                                            params.playback_speed == speed,
                                            speed.label(),
                                        )
                                        .clicked()
                                    {
                                        action.set_speed = Some(speed);
                                        ui.close();
                                    }
                                }
                                ui.separator();
                                let mut pause_stop = params.pause_on_stop;
                                if ui
                                    .checkbox(&mut pause_stop, "Pause at color stops")
                                    .changed()
                                {
                                    action.toggle_pause_on_stop = true;
                                }
                            },
                        )
                        .response
                        .on_hover_text("Stitch animation speed & stop behavior");

                        if ui
                            .add_enabled(
                                *visible_stitches > 0,
                                egui::Button::new(icon_text(icons::SKIP_BACK, COMPACT_ICON_SIZE)),
                            )
                            .on_hover_text("Jump to previous color stop ([)")
                            .clicked()
                        {
                            action.jump_stop = Some(-1);
                        }

                        if !stacked {
                            scrub(ui, visible_stitches, stitch_playing);
                        }

                        if ui
                            .add_enabled(
                                *visible_stitches < stitch_steps.len(),
                                egui::Button::new(icon_text(
                                    icons::SKIP_FORWARD,
                                    COMPACT_ICON_SIZE,
                                )),
                            )
                            .on_hover_text("Jump to next color stop (])")
                            .clicked()
                        {
                            action.jump_stop = Some(1);
                        }

                        ui.separator();
                        paint_color_dot(
                            ui,
                            stop_color(active_stop_idx),
                            Stroke::new(1.0, visuals.weak_text_color()),
                        );
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(format!(
                                    "Stop {}/{} · {}",
                                    active_stop_idx + 1,
                                    total_stops,
                                    active_kind_label
                                ))
                                .small(),
                            )
                            .wrap_mode(if stacked {
                                egui::TextWrapMode::Truncate
                            } else {
                                egui::TextWrapMode::Extend
                            }),
                        );
                        if width_ems >= 66.0 {
                            ui.label(
                                egui::RichText::new(format!(
                                    "· {}×{} mm · ~{}",
                                    mm(stats.width),
                                    mm(stats.height),
                                    format_duration(params.estimated_seconds)
                                ))
                                .small(),
                            );
                        }
                    });
                    if stacked {
                        scrub(ui, visible_stitches, stitch_playing);
                    }
                });
            });
        scrubber.response.rect.top() - 6.0
    };

    // Bottom-left heatmap legend when length or density heatmap is active
    if !embroidery.enabled && path.color_mode == CanvasColorMode::LengthHeatmap {
        egui::Area::new(ui.id().with("canvas_heatmap_legend"))
            .order(egui::Order::Middle)
            .interactable(false)
            .fixed_pos(Pos2::new(rect.left() + 10.0, legend_bottom))
            .pivot(egui::Align2::LEFT_BOTTOM)
            .show(ui.ctx(), |ui| {
                hud_frame(params.theme, 14, Margin::symmetric(10, 5)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.label(egui::RichText::new("Stitch length").small().weak());
                        for (sample_mm, label) in
                            [(0.6, "<1mm"), (2.2, "1–3.5"), (5.2, "3.5–7"), (8.0, ">7mm")]
                        {
                            paint_color_dot(
                                ui,
                                heatmap_color(sample_mm, false),
                                Stroke::new(0.8, visuals.weak_text_color()),
                            );
                            ui.label(egui::RichText::new(label).small());
                        }
                    });
                });
            });
    } else if !embroidery.enabled && path.color_mode == CanvasColorMode::DensityHeatmap {
        density_view::draw_density_legend(
            ui,
            params.theme,
            rect,
            legend_bottom,
            params.density,
            path.backdrop == CanvasBackdrop::DarkSlate,
        );
    }
    action
}

pub(super) fn heatmap_color(len_mm: f32, dimmed: bool) -> Color32 {
    let lerp_rgb = |a: [u8; 3], b: [u8; 3], t: f32| -> [u8; 3] {
        let t = t.clamp(0.0, 1.0);
        [
            (a[0] as f32 + (b[0] as f32 - a[0] as f32) * t).round() as u8,
            (a[1] as f32 + (b[1] as f32 - a[1] as f32) * t).round() as u8,
            (a[2] as f32 + (b[2] as f32 - a[2] as f32) * t).round() as u8,
        ]
    };
    let cyan = [56, 189, 248];
    let green = [34, 197, 94];
    let amber = [245, 158, 11];
    let red = [239, 68, 68];

    let [r, g, b] = if len_mm < 1.0 {
        lerp_rgb(cyan, green, len_mm / 1.0)
    } else if len_mm < 3.5 {
        lerp_rgb(green, amber, (len_mm - 1.0) / 2.5)
    } else if len_mm < 7.0 {
        lerp_rgb(amber, red, (len_mm - 3.5) / 3.5)
    } else {
        red
    };
    let alpha = if dimmed { 42 } else { 255 };
    Color32::from_rgba_unmultiplied(r, g, b, alpha)
}

pub(super) fn effective_canvas_thread_color(
    design: &Design,
    thread_index: usize,
    use_4bpp: bool,
    dimmed: bool,
) -> Color32 {
    let base = if use_4bpp {
        mhv_preview_color(quantized_thread_index(design, thread_index))
    } else {
        thread_color(design, thread_index, true)
    };
    if dimmed {
        Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), 38)
    } else {
        base
    }
}

pub(super) fn draw_dashed_rect(painter: &egui::Painter, rect: Rect, stroke: Stroke) {
    let tl = rect.left_top();
    let tr = rect.right_top();
    let br = rect.right_bottom();
    let bl = rect.left_bottom();
    draw_dotted_line(painter, tl, tr, stroke);
    draw_dotted_line(painter, tr, br, stroke);
    draw_dotted_line(painter, br, bl, stroke);
    draw_dotted_line(painter, bl, tl, stroke);
}

pub(super) fn draw_cm_grid(
    painter: &egui::Painter,
    rect: Rect,
    bounds: [i32; 4],
    backdrop: CanvasBackdrop,
    map: &impl Fn(i32, i32) -> Pos2,
) {
    const CM_IN_SHV_UNITS: i32 = 100;
    let [left, right, bottom, top] = bounds;
    let stroke = backdrop.grid_stroke();
    let axis_stroke = backdrop.axis_stroke();
    let grid_left = (left / CM_IN_SHV_UNITS - 1) * CM_IN_SHV_UNITS;
    let grid_right = (right / CM_IN_SHV_UNITS + 1) * CM_IN_SHV_UNITS;
    let grid_bottom = (bottom / CM_IN_SHV_UNITS - 1) * CM_IN_SHV_UNITS;
    let grid_top = (top / CM_IN_SHV_UNITS + 1) * CM_IN_SHV_UNITS;

    let mut x = grid_left;
    while x <= grid_right {
        let a = map(x, grid_bottom);
        let b = map(x, grid_top);
        let line = clipped_segment(rect, a, b);
        if let Some([a, b]) = line {
            painter.line_segment([a, b], if x == 0 { axis_stroke } else { stroke });
        }
        x += CM_IN_SHV_UNITS;
    }

    let mut y = grid_bottom;
    while y <= grid_top {
        let a = map(grid_left, y);
        let b = map(grid_right, y);
        let line = clipped_segment(rect, a, b);
        if let Some([a, b]) = line {
            painter.line_segment([a, b], if y == 0 { axis_stroke } else { stroke });
        }
        y += CM_IN_SHV_UNITS;
    }
}

pub(super) fn clipped_segment(rect: Rect, a: Pos2, b: Pos2) -> Option<[Pos2; 2]> {
    let min_x = a.x.min(b.x).max(rect.left());
    let max_x = a.x.max(b.x).min(rect.right());
    let min_y = a.y.min(b.y).max(rect.top());
    let max_y = a.y.max(b.y).min(rect.bottom());
    if (a.x - b.x).abs() < f32::EPSILON && min_y <= max_y {
        Some([Pos2::new(a.x, min_y), Pos2::new(a.x, max_y)])
    } else if (a.y - b.y).abs() < f32::EPSILON && min_x <= max_x {
        Some([Pos2::new(min_x, a.y), Pos2::new(max_x, a.y)])
    } else {
        None
    }
}

pub(super) fn draw_dotted_line(painter: &egui::Painter, start: Pos2, end: Pos2, stroke: Stroke) {
    let delta = end - start;
    let length = delta.length();
    if length <= f32::EPSILON {
        return;
    }

    let direction = delta / length;
    let dash = 5.0;
    let gap = 4.0;
    let mut offset = 0.0;
    while offset < length {
        let dash_end = (offset + dash).min(length);
        painter.line_segment(
            [start + direction * offset, start + direction * dash_end],
            stroke,
        );
        offset += dash + gap;
    }
}

pub(super) fn thread_color(design: &Design, index: usize, apply_override: bool) -> Color32 {
    let Some(thread) = design.threads.get(index).or_else(|| design.threads.first()) else {
        return Color32::BLACK;
    };
    let rgb = if apply_override && thread.has_shv_override() {
        thread.shv_color().rgb
    } else {
        thread.effective_rgb()
    };
    Color32::from_rgb(rgb.r, rgb.g, rgb.b)
}
