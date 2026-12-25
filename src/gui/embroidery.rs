//! Interactive top-thread preview, independent of the 2D inspection camera,
//! plus headless/GUI high-resolution 3D PNG mockup rendering.
mod renderer;
mod scene;

use super::{CanvasViewParams, Design, HoopPreset};
use crate::color::Rgb;
use crate::shv::{ShvOptions, build_shv_with_threads, decode_stitch_path, validate_generated_shv};
use anyhow::{Context, Result};
use eframe::egui_wgpu::RenderState;
use eframe::wgpu;
use egui::{Color32, PointerButton, Pos2, Rect, Response, Stroke, Ui, Vec2, vec2};
use renderer::Renderer;
use scene::Scene;
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::str::FromStr;
use std::sync::Arc;
use std::task::{Context as TaskContext, Poll, Wake, Waker};

pub const LINEN: Rgb = Rgb::new(222, 211, 189);
const MAX_TILT: f32 = 72.0;
const DEFAULT_LIGHT: f32 = 130.0;
const DEFAULT_WIDTH: f32 = 0.36;

/// Procedural normal-mapped fabric preset for the 3D embroidery preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FabricMaterial {
    #[default]
    Linen,
    Denim,
    Terry,
    Velvet,
    Canvas,
}

impl FabricMaterial {
    pub const ALL: [Self; 5] = [
        Self::Linen,
        Self::Denim,
        Self::Terry,
        Self::Velvet,
        Self::Canvas,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Linen => "Linen Weave",
            Self::Denim => "Denim Twill",
            Self::Terry => "Terry Towel",
            Self::Velvet => "Velvet / Felt",
            Self::Canvas => "Heavy Canvas",
        }
    }

    pub const fn shader_id(self) -> u32 {
        match self {
            Self::Linen => 0,
            Self::Denim => 1,
            Self::Terry => 2,
            Self::Velvet => 3,
            Self::Canvas => 4,
        }
    }
}

impl FromStr for FabricMaterial {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "linen" => Ok(Self::Linen),
            "denim" | "twill" => Ok(Self::Denim),
            "terry" | "towel" => Ok(Self::Terry),
            "velvet" | "felt" => Ok(Self::Velvet),
            "canvas" | "duck" => Ok(Self::Canvas),
            other => Err(format!(
                "unknown fabric {other:?}; use linen, denim, terry, velvet, or canvas"
            )),
        }
    }
}

/// Thread fiber specular finish preset for the 3D embroidery preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadFinish {
    #[default]
    Rayon,
    Polyester,
    Cotton,
    Metallic,
}

impl ThreadFinish {
    pub const ALL: [Self; 4] = [Self::Rayon, Self::Polyester, Self::Cotton, Self::Metallic];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Rayon => "Rayon (Silky)",
            Self::Polyester => "Polyester (Crisp)",
            Self::Cotton => "Matte Cotton",
            Self::Metallic => "Metallic",
        }
    }

    pub const fn shader_id(self) -> u32 {
        match self {
            Self::Rayon => 0,
            Self::Polyester => 1,
            Self::Cotton => 2,
            Self::Metallic => 3,
        }
    }
}

impl FromStr for ThreadFinish {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "rayon" | "silk" => Ok(Self::Rayon),
            "poly" | "polyester" => Ok(Self::Polyester),
            "cotton" | "matte" => Ok(Self::Cotton),
            "metallic" | "metal" => Ok(Self::Metallic),
            other => Err(format!(
                "unknown thread finish {other:?}; use rayon, polyester, cotton, or metallic"
            )),
        }
    }
}

/// Options for standalone offscreen 3D PNG mockup rendering (`designer1 render-3d`).
#[derive(Debug, Clone)]
pub struct Render3dOptions {
    pub width: u32,
    pub height: u32,
    pub cloth: Rgb,
    pub fabric: FabricMaterial,
    pub finish: ThreadFinish,
    pub tilt_deg: f32,
    pub turn_deg: f32,
    pub light_deg: f32,
    pub thread_width_mm: f32,
    pub show_travel: bool,
}

impl Default for Render3dOptions {
    fn default() -> Self {
        Self {
            width: 1600,
            height: 1200,
            cloth: LINEN,
            fabric: FabricMaterial::Linen,
            finish: ThreadFinish::Rayon,
            tilt_deg: 25.0,
            turn_deg: 0.0,
            light_deg: DEFAULT_LIGHT,
            thread_width_mm: DEFAULT_WIDTH,
            show_travel: false,
        }
    }
}

/// Render a high-resolution photorealistic 3D PNG mockup of `design` using a headless `wgpu` device.
pub fn render_design_3d_png(design: &Design, opts: &Render3dOptions) -> Result<Vec<u8>> {
    let (shv, thread_indices) = build_shv_with_threads(design, &ShvOptions::default())?;
    let report = validate_generated_shv(&shv)?;
    let (mut decoded, steps) = decode_stitch_path(&shv, &report);
    for (thread, src_idx) in decoded.threads.iter_mut().zip(thread_indices.iter().copied()) {
        if let Some(src) = design.threads.get(src_idx) {
            *thread = src.clone();
        }
    }

    let instance = wgpu::Instance::default();
    let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .or_else(|_| {
        block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: true,
        }))
    })
    .context("finding a wgpu adapter for 3D rendering")?;
    let (device, queue) = block_on(adapter.request_device(&Default::default()))
        .context("creating headless wgpu device")?;

    let mut renderer = Renderer::from_device(&device);
    let radius = opts.thread_width_mm.clamp(0.18, 0.65) * 0.5;
    let bounds = renderer.prepare_on_device(&device, radius, || {
        Scene::build(&decoded, &steps, &thread_indices, opts.show_travel)
    });

    let view = build_fit_view(bounds, opts.width, opts.height, opts);
    let rgba =
        renderer.render_offscreen_rgba(&device, &queue, opts.width, opts.height, view, steps.len())?;
    crate::png::encode_rgba_png(opts.width, opts.height, &rgba)
}

fn build_fit_view(bounds: Rect, width: u32, height: u32, opts: &Render3dOptions) -> View {
    let tilt = opts.tilt_deg.clamp(0.0, MAX_TILT);
    let (sin, cos) = tilt.to_radians().sin_cos();
    let right = Vec2::angled(opts.turn_deg.to_radians());
    let up = vec2(-right.y, right.x);
    // Project bounding corners under turn+tilt so the fitted mockup always has crisp margin.
    let corners = [
        bounds.left_top(),
        bounds.right_top(),
        bounds.left_bottom(),
        bounds.right_bottom(),
    ];
    let center = bounds.center();
    let mut max_px = 2.0_f32;
    let mut max_py = 2.0_f32;
    for corner in corners {
        let d = corner - center;
        max_px = max_px.max(d.dot(right).abs());
        max_py = max_py.max((d.dot(up) * cos).abs());
    }
    let aspect = (width as f32 / height.max(1) as f32).max(0.1);
    let pad = 1.16;
    let half_w = (max_px * pad).max(max_py * pad * aspect);
    let half_h = half_w / aspect;
    let light = Vec2::angled(opts.light_deg.to_radians());
    View {
        focus: center.into(),
        half_extent: [half_w, half_h],
        right: right.into(),
        tilt: [sin, cos],
        cloth: opts.cloth.to_array().map(|c| c as f32 / 255.0),
        radius: opts.thread_width_mm.clamp(0.18, 0.65) * 0.5,
        light: [light.x * 0.8, light.y * 0.8, 0.6],
        solo: u32::MAX,
        fabric: opts.fabric.shader_id(),
        finish: opts.finish.shader_id(),
        _pad: [0; 2],
    }
}

fn block_on<F: Future>(future: F) -> F::Output {
    struct ThreadWaker(std::thread::Thread);
    impl Wake for ThreadWaker {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
        fn wake_by_ref(self: &Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(ThreadWaker(std::thread::current())));
    let mut cx = TaskContext::from_waker(&waker);
    let mut fut = std::pin::pin!(future);
    loop {
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(val) => return val,
            Poll::Pending => std::thread::park(),
        }
    }
}

pub(super) struct Preview {
    pub enabled: bool,
    pub cloth: Rgb,
    pub fabric: FabricMaterial,
    pub finish: ThreadFinish,
    travel: bool,
    show_hoop: bool,
    pub gpu: Option<RenderState>,
    renderer: Option<Renderer>,
    camera: Camera,
    light: f32,
    width: f32,
    settings_changed: bool,
}

impl Default for Preview {
    fn default() -> Self {
        Self {
            enabled: false,
            cloth: LINEN,
            fabric: FabricMaterial::Linen,
            finish: ThreadFinish::Rayon,
            travel: false,
            show_hoop: true,
            gpu: None,
            renderer: None,
            camera: Camera::default(),
            light: DEFAULT_LIGHT,
            width: DEFAULT_WIDTH,
            settings_changed: false,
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
        !ui.input(|i| i.pointer.any_down()) && std::mem::take(&mut self.settings_changed)
    }

    /// Export the current 3D view at high resolution as PNG bytes using the live GUI GPU.
    pub fn export_png(
        &mut self,
        design: &Design,
        steps: &[crate::shv::ShvStep],
        thread_indices: &[usize],
        visible: usize,
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>> {
        let Some(gpu) = self.gpu.clone() else {
            return render_design_3d_png(
                design,
                &Render3dOptions {
                    width,
                    height,
                    cloth: self.cloth,
                    fabric: self.fabric,
                    finish: self.finish,
                    tilt_deg: self.camera.tilt,
                    turn_deg: self.camera.turn,
                    light_deg: self.light,
                    thread_width_mm: self.width,
                    show_travel: self.travel,
                },
            );
        };
        let renderer = self.renderer.get_or_insert_with(|| Renderer::new(&gpu));
        let radius = self.width * 0.5;
        let bounds = renderer.prepare(&gpu, radius, || {
            Scene::build(design, steps, thread_indices, self.travel)
        });
        let view = build_fit_view(
            bounds,
            width,
            height,
            &Render3dOptions {
                width,
                height,
                cloth: self.cloth,
                fabric: self.fabric,
                finish: self.finish,
                tilt_deg: self.camera.tilt,
                turn_deg: self.camera.turn,
                light_deg: self.light,
                thread_width_mm: self.width,
                show_travel: self.travel,
            },
        );
        let rgba = renderer.render_offscreen_rgba(
            &gpu.device,
            &gpu.queue,
            width,
            height,
            view,
            visible,
        )?;
        crate::png::encode_rgba_png(width, height, &rgba)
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
            self.settings_changed = true;
        }
        if ui
            .selectable_label(self.travel, "Jumps")
            .on_hover_text("Show the loose thread left by jumps before trimming (J)")
            .clicked()
        {
            self.toggle_travel();
        }
        if ui
            .selectable_label(self.show_hoop, "Hoop")
            .on_hover_text("Project the active hoop boundary onto the fabric")
            .clicked()
        {
            self.show_hoop = !self.show_hoop;
        }
        ui.menu_button("View", |ui| {
            ui.set_min_width(250.0);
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
            egui::ComboBox::from_label("Fabric")
                .selected_text(self.fabric.label())
                .show_ui(ui, |ui| {
                    for mat in FabricMaterial::ALL {
                        if ui
                            .selectable_value(&mut self.fabric, mat, mat.label())
                            .changed()
                        {
                            self.settings_changed = true;
                        }
                    }
                });
            egui::ComboBox::from_label("Finish")
                .selected_text(self.finish.label())
                .show_ui(ui, |ui| {
                    for fin in ThreadFinish::ALL {
                        if ui
                            .selectable_value(&mut self.finish, fin, fin.label())
                            .changed()
                        {
                            self.settings_changed = true;
                        }
                    }
                });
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
                self.fabric = FabricMaterial::Linen;
                self.finish = ThreadFinish::Rayon;
                self.settings_changed = true;
                self.width = DEFAULT_WIDTH;
                self.light = DEFAULT_LIGHT;
            }
            ui.separator();
            ui.label("Drag to rotate and tilt. Scroll to zoom.");
            ui.label("Right-drag or Shift-drag to pan.");
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        &mut self,
        ui: &Ui,
        response: &Response,
        design: &Design,
        hoop: HoopPreset,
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
            fabric: self.fabric.shader_id(),
            finish: self.finish.shader_id(),
            _pad: [0; 2],
        };
        let right = self.camera.right();
        let up = vec2(-right.y, right.x);
        let scale = fit * self.camera.zoom;
        let map_mm = |x_mm: f32, y_mm: f32| -> Pos2 {
            let v = egui::pos2(x_mm, y_mm) - focus;
            rect.center() + vec2(v.dot(right), -v.dot(up) * cos) * scale
        };

        if params.resizing
            && let Some((id, old)) = renderer.cached_frame(view, visible)
        {
            // Keep the cached image aligned with the live route handles, even
            // when the playback controls switch between one and two rows.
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

        let painter = ui.painter_at(rect);

        // Project active Designer 1 hoop perimeter onto the 3D cloth plane.
        if self.show_hoop
            && let Some((hw_mm, hh_mm)) = hoop.dimensions_mm()
        {
            let half_w = hw_mm * 0.5;
            let half_h = hh_mm * 0.5;
            let fits = hoop.fits_design(params.stats);
            let hoop_col = if fits {
                Color32::from_rgba_unmultiplied(16, 185, 129, 200)
            } else {
                Color32::from_rgba_unmultiplied(239, 68, 68, 220)
            };
            let pts = [
                map_mm(-half_w, half_h),
                map_mm(half_w, half_h),
                map_mm(half_w, -half_h),
                map_mm(-half_w, -half_h),
                map_mm(-half_w, half_h),
            ];
            painter.extend(egui::Shape::dashed_line(
                &pts,
                Stroke::new(1.75, hoop_col),
                7.0,
                4.0,
            ));
            painter.text(
                pts[0] + vec2(6.0, 4.0),
                egui::Align2::LEFT_TOP,
                format!("{} mm", hoop.short_label()),
                egui::TextStyle::Small.resolve(ui.style()),
                hoop_col,
            );
        }

        // Show live playback needle position in 3D when scrubbing/playing.
        if visible > 0
            && visible < params.stitch_steps.len()
            && let Some(step) = params.stitch_steps.get(visible - 1)
            && let Some(pt) = design.points.get(step.point_end.saturating_sub(1))
        {
            let pos = map_mm(pt.x as f32 * 0.1, pt.y as f32 * 0.1);
            let needle_color = params.theme.accent_fill;
            let stroke = Stroke::new(1.8, needle_color);
            painter.circle_stroke(pos, 6.5, stroke);
            painter.line_segment([pos - vec2(10.0, 0.0), pos + vec2(10.0, 0.0)], stroke);
            painter.line_segment([pos - vec2(0.0, 10.0), pos + vec2(0.0, 10.0)], stroke);
        }

        super::draw_guides(&painter, params.guides, |x, y| map_mm(x * 0.1, y * 0.1));
        super::draw_route_handles(
            ui,
            response,
            params,
            action,
            |x, y| map_mm(x as f32 * 0.1, y as f32 * 0.1),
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
    fabric: u32,
    finish: u32,
    _pad: [u32; 2],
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

    #[test]
    fn headless_3d_png_render_produces_valid_png_when_wgpu_is_available() {
        if super::super::tests::preview_gpu().is_none() {
            return;
        }
        let design = super::super::tests::sample_design("Render3D", 120);
        let png = render_design_3d_png(
            &design,
            &Render3dOptions {
                width: 128,
                height: 96,
                fabric: FabricMaterial::Denim,
                finish: ThreadFinish::Metallic,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(&png[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        assert!(png.len() > 200);
    }
}
