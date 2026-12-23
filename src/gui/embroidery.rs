//! Interactive top-thread preview, independent of the 2D inspection camera.
mod renderer;
mod scene;

use super::{CanvasViewParams, Design};
use crate::color::Rgb;
use eframe::egui_wgpu::RenderState;
use egui::{PointerButton, Rect, Response, Ui, Vec2, vec2};
use renderer::Renderer;
use scene::Scene;

pub(super) const LINEN: Rgb = Rgb::new(222, 211, 189);
const MAX_TILT: f32 = 72.0;
const DEFAULT_LIGHT: f32 = 130.0;
const DEFAULT_WIDTH: f32 = 0.36;

pub(super) struct Preview {
    pub enabled: bool,
    pub cloth: Rgb,
    travel: bool,
    pub gpu: Option<RenderState>,
    renderer: Option<Renderer>,
    camera: Camera,
    light: f32,
    width: f32,
    cloth_changed: bool,
}

impl Default for Preview {
    fn default() -> Self {
        Self {
            enabled: false,
            cloth: LINEN,
            travel: false,
            gpu: None,
            renderer: None,
            camera: Camera::default(),
            light: DEFAULT_LIGHT,
            width: DEFAULT_WIDTH,
            cloth_changed: false,
        }
    }
}

impl Preview {
    pub fn invalidate(&mut self) {
        if let Some(renderer) = &mut self.renderer {
            renderer.invalidate();
        }
    }

    pub fn toggle_travel(&mut self) {
        self.travel = !self.travel;
        self.invalidate();
    }

    pub fn fit(&mut self) {
        self.camera = Camera {
            tilt: 0.0,
            ..Default::default()
        };
    }

    pub fn new_design(&mut self) {
        self.camera = Camera::default();
    }

    pub fn take_cloth_change(&mut self, ui: &Ui) -> bool {
        !ui.input(|i| i.pointer.any_down()) && std::mem::take(&mut self.cloth_changed)
    }

    pub fn controls(&mut self, ui: &mut Ui) {
        ui.label("Cloth");
        let mut color = self.cloth.to_array();
        if ui
            .color_edit_button_srgb(&mut color)
            .on_hover_text("Choose fabric color")
            .changed()
        {
            self.cloth = Rgb::new(color[0], color[1], color[2]);
            self.cloth_changed = true;
        }
        if ui
            .selectable_label(self.travel, "Jumps")
            .on_hover_text("Show the loose thread left by jumps before trimming (J)")
            .clicked()
        {
            self.toggle_travel();
        }
        ui.menu_button("View", |ui| {
            ui.set_min_width(240.0);
            ui.strong("Camera");
            ui.add(
                egui::Slider::new(&mut self.camera.turn, -180.0..=180.0)
                    .suffix("°")
                    .text("Turn"),
            );
            ui.add(
                egui::Slider::new(&mut self.camera.tilt, 0.0..=MAX_TILT)
                    .suffix("°")
                    .text("Tilt"),
            );
            ui.separator();
            ui.strong("Materials & lighting");
            ui.add(
                egui::Slider::new(&mut self.light, 0.0..=360.0)
                    .suffix("°")
                    .text("Light"),
            );
            ui.add(
                egui::Slider::new(&mut self.width, 0.2..=0.55)
                    .fixed_decimals(2)
                    .suffix(" mm")
                    .text("Thread"),
            );
            if ui.button("Reset materials & lighting").clicked() {
                self.cloth = LINEN;
                self.cloth_changed = true;
                self.width = DEFAULT_WIDTH;
                self.light = DEFAULT_LIGHT;
            }
            ui.separator();
            ui.label("Drag to rotate and tilt. Scroll to zoom.");
            ui.label("Right-drag or Shift-drag to pan.");
        });
    }

    pub fn paint(
        &mut self,
        ui: &Ui,
        response: &Response,
        design: &Design,
        stacked: bool,
        visible: usize,
        params: &CanvasViewParams<'_>,
        action: &mut super::CanvasAction,
    ) {
        let rect = response.rect;
        let Some(gpu) = &self.gpu else {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "3D preview requires wgpu",
                egui::TextStyle::Body.resolve(ui.style()),
                ui.visuals().text_color(),
            );
            return;
        };
        let renderer = self.renderer.get_or_insert_with(|| Renderer::new(gpu));
        let radius = self.width * 0.5;
        let bounds = renderer.prepare(gpu, radius, || {
            Scene::build(
                design,
                params.stitch_steps,
                params.thread_indices,
                self.travel,
            )
        });
        // Leave extra space at the bottom for the two-row playback controls.
        let mut area = rect.shrink2(vec2(38.0, 78.0));
        if stacked {
            area.max.y -= 38.0;
        }
        let fit = fit_scale(area, bounds);
        let center = area.center();
        self.camera.interact(ui, response, center, fit);
        let focus =
            bounds.center() + self.camera.pan + self.camera.on_cloth(rect.center() - center, fit);
        let (sin, cos) = self.camera.tilt.to_radians().sin_cos();
        let light = Vec2::angled(self.light.to_radians());
        let view = View {
            focus: focus.into(),
            half_extent: (rect.size() * (0.5 / (fit * self.camera.zoom))).into(),
            right: self.camera.right().into(),
            tilt: [sin, cos],
            cloth: self.cloth.to_array().map(|c| c as f32 / 255.0),
            radius,
            light: [light.x * 0.8, light.y * 0.8, 0.6],
            solo: params.solo_thread.map_or(u32::MAX, |i| i as u32),
        };
        let right = self.camera.right();
        let up = vec2(-right.y, right.x);
        if params.resizing
            && let Some((id, old)) = renderer.cached_frame(view, visible)
        {
            // Keep the cached image aligned with the live route handles, even
            // when the playback controls switch between one and two rows.
            let scale = fit * self.camera.zoom;
            let delta = egui::Pos2::from(old.focus) - focus;
            let offset = vec2(delta.dot(right), -delta.dot(up) * cos) * scale;
            let size = Vec2::from(old.half_extent) * (2.0 * scale);
            let painter = ui.painter_at(rect);
            painter.rect_filled(
                rect,
                8.0,
                egui::Color32::from_rgb(self.cloth.r, self.cloth.g, self.cloth.b),
            );
            painter.image(
                id,
                Rect::from_center_size(rect.center() + offset, size),
                Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                egui::Color32::WHITE,
            );
        } else {
            let size = rect.size() * ui.ctx().pixels_per_point();
            let id = renderer.draw(gpu, size, view, visible);
            egui::Image::new((id, rect.size()))
                .corner_radius(8)
                .paint_at(ui, rect);
        }
        super::draw_guides(&ui.painter_at(rect), params.guides, |x, y| {
            let v = egui::pos2(x, y) * 0.1 - focus;
            rect.center() + vec2(v.dot(right), -v.dot(up) * cos) * (fit * self.camera.zoom)
        });
        super::draw_route_handles(
            ui,
            response,
            params,
            action,
            |x, y| {
                let v = egui::pos2(x as f32, y as f32) * 0.1 - focus;
                rect.center() + vec2(v.dot(right), -v.dot(up) * cos) * (fit * self.camera.zoom)
            },
            |p| {
                let point = focus + self.camera.on_cloth(p - rect.center(), fit);
                [point.x * 10.0, point.y * 10.0]
            },
        );
        action.hover_mm = response.hover_pos().map(|p| {
            let point = focus + self.camera.on_cloth(p - rect.center(), fit);
            (point.x, point.y)
        });
    }
}

fn fit_scale(rect: Rect, bounds: Rect) -> f32 {
    let inner = rect.size();
    let size = bounds.size().max(Vec2::splat(4.0));
    (inner.x / size.x).min(inner.y / size.y)
}

struct Camera {
    turn: f32,
    tilt: f32,
    zoom: f32,
    pan: Vec2,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            turn: 0.0,
            tilt: 25.0,
            zoom: 1.0,
            pan: Vec2::ZERO,
        }
    }
}

impl Camera {
    fn right(&self) -> Vec2 {
        Vec2::angled(self.turn.to_radians())
    }

    // Invert the orthographic projection at z=0. Store the focal point in
    // cloth space so orbiting a magnified detail keeps it under the camera.
    fn on_cloth(&self, offset: Vec2, fit: f32) -> Vec2 {
        let r = self.right();
        let up = vec2(-r.y, r.x);
        (r * offset.x - up * (offset.y / self.tilt.to_radians().cos())) / (fit * self.zoom)
    }

    fn rotate(&mut self, delta: Vec2) {
        self.turn = (self.turn + delta.x * 0.45 + 180.0).rem_euclid(360.0) - 180.0;
        self.tilt = (self.tilt + delta.y * 0.35).clamp(0.0, MAX_TILT);
    }

    fn zoom_at(&mut self, offset: Vec2, fit: f32, factor: f32) {
        let before = self.on_cloth(offset, fit);
        self.zoom = (self.zoom * factor).clamp(0.2, 64.0);
        self.pan += before - self.on_cloth(offset, fit);
    }

    fn interact(&mut self, ui: &Ui, response: &Response, center: egui::Pos2, fit: f32) {
        if response.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            if response.dragged_by(PointerButton::Primary) && !ui.input(|i| i.modifiers.shift) {
                self.rotate(response.drag_delta());
            } else {
                self.pan -= self.on_cloth(response.drag_delta(), fit);
            }
        } else if let Some(p) = response.hover_pos() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            let factor = ui.input(|i| (i.smooth_scroll_delta.y * 0.003).exp() * i.zoom_delta());
            if factor != 1.0 {
                self.zoom_at(p - center, fit, factor);
            }
        }
    }
}

// Keep in sync with the WGSL View uniform. Distances are in millimetres.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct View {
    focus: [f32; 2],
    half_extent: [f32; 2],
    right: [f32; 2],
    tilt: [f32; 2],
    cloth: [f32; 3],
    radius: f32,
    light: [f32; 3],
    solo: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orbit_stays_above_cloth_and_zoom_keeps_the_point_under_the_cursor() {
        let mut camera = Camera::default();
        camera.rotate(vec2(1300.0, 900.0));
        assert_eq!(camera.tilt, MAX_TILT);
        assert!(camera.tilt < 90.0);
        assert!((-180.0..180.0).contains(&camera.turn));
        let cursor = vec2(-80.0, 130.0);
        let anchor = camera.on_cloth(cursor, 7.0);
        for factor in [2.0, 900.0, 0.0001] {
            camera.zoom_at(cursor, 7.0, factor);
            let after = camera.pan + camera.on_cloth(cursor, 7.0);
            assert!((anchor - after).length() < 0.0001);
        }
        camera.rotate(vec2(-1300.0, -900.0));
        assert_eq!(camera.tilt, 0.0);
    }

    #[test]
    fn fit_is_overhead_and_preserves_the_fabric() {
        let mut preview = Preview {
            cloth: Rgb::new(11, 40, 60),
            ..Default::default()
        };
        preview.camera.rotate(vec2(80.0, 30.0));
        preview.camera.zoom_at(vec2(80.0, 30.0), 2.0, 5.0);
        preview.fit();
        assert_eq!(preview.camera.tilt, 0.0);
        assert_eq!(preview.camera.turn, 0.0);
        assert_eq!(preview.camera.pan, Vec2::ZERO);
        assert_eq!(preview.camera.zoom, 1.0);
        assert_eq!(preview.cloth, Rgb::new(11, 40, 60));
    }
}
