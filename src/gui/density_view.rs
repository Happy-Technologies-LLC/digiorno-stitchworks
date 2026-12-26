//! 2D spatial needle-density heatmap rendering for Designer 1 Studio.

use crate::density::{DENSITY_CRITICAL_PER_MM2, DENSITY_WARNING_PER_MM2, DensityMap};
use crate::gui_theme::{StudioTheme, hud_frame};
use eframe::egui::{self, Color32, Margin, Pos2, Rect, Stroke, Vec2};

/// Map stitches/mm² to a perceptual translucent heat color.
pub fn density_heat_color(stitches_per_mm2: u32, dark_backdrop: bool) -> Color32 {
    if stitches_per_mm2 == 0 {
        return Color32::TRANSPARENT;
    }
    let lerp = |a: [u8; 3], b: [u8; 3], t: f32| -> [u8; 3] {
        let t = t.clamp(0.0, 1.0);
        [
            (a[0] as f32 + (b[0] as f32 - a[0] as f32) * t).round() as u8,
            (a[1] as f32 + (b[1] as f32 - a[1] as f32) * t).round() as u8,
            (a[2] as f32 + (b[2] as f32 - a[2] as f32) * t).round() as u8,
        ]
    };
    let v = stitches_per_mm2 as f32;
    let (blue, emerald, gold, orange, crimson) = if dark_backdrop {
        (
            [59, 130, 246],
            [16, 185, 129],
            [245, 158, 11],
            [249, 115, 22],
            [220, 38, 38],
        )
    } else {
        // Deeper, higher-contrast ramp so low-to-mid density reads crisply on Linen Light and Amber LCD.
        (
            [29, 78, 216],
            [4, 120, 87],
            [217, 119, 6],
            [234, 88, 12],
            [185, 28, 28],
        )
    };

    let [r, g, b] = if v <= 6.0 {
        lerp(blue, emerald, (v - 1.0) / 5.0)
    } else if v <= 12.0 {
        lerp(emerald, gold, (v - 6.0) / 6.0)
    } else if v <= DENSITY_WARNING_PER_MM2 as f32 {
        lerp(gold, orange, (v - 12.0) / (DENSITY_WARNING_PER_MM2 as f32 - 12.0))
    } else if v <= DENSITY_CRITICAL_PER_MM2 as f32 {
        lerp(
            orange,
            crimson,
            (v - DENSITY_WARNING_PER_MM2 as f32)
                / (DENSITY_CRITICAL_PER_MM2 as f32 - DENSITY_WARNING_PER_MM2 as f32),
        )
    } else {
        crimson
    };

    let t = (v / DENSITY_CRITICAL_PER_MM2 as f32).clamp(0.0, 1.0);
    let alpha = if dark_backdrop {
        ((0.30 + 0.70 * t) * 208.0).round() as u8
    } else {
        ((0.48 + 0.52 * t) * 224.0).round() as u8
    };
    Color32::from_rgba_unmultiplied(r, g, b, alpha)
}

/// Paint spatial needle-density heatmap cells and hotspot warning markers inside `rect`.
pub fn draw_density_heatmap(
    painter: &egui::Painter,
    rect: Rect,
    density: &DensityMap,
    dark_backdrop: bool,
    map_mm: &impl Fn(f32, f32) -> Pos2,
) {
    if density.cols == 0 || density.rows == 0 || density.window_counts.is_empty() {
        return;
    }

    let step = density.cell_mm as f32;
    let min_x = density.origin_mm.0 as f32;
    let min_y = density.origin_mm.1 as f32;
    let mut mesh = egui::Mesh::default();
    let max_cells = (density.cols * density.rows).min(16_384);
    mesh.reserve_vertices(max_cells * 4);
    mesh.reserve_triangles(max_cells * 2);

    for gy in 0..density.rows {
        let y0 = min_y + gy as f32 * step;
        let y1 = y0 + step;
        let py_top = map_mm(min_x, y1).y;
        let py_bot = map_mm(min_x, y0).y;
        if py_bot < rect.top() || py_top > rect.bottom() {
            continue;
        }
        let row_offset = gy * density.cols;
        for gx in 0..density.cols {
            let v = u32::from(density.window_counts[row_offset + gx]);
            if v == 0 {
                continue;
            }
            let x0 = min_x + gx as f32 * step;
            let x1 = x0 + step;
            let tl = map_mm(x0, y1);
            let br = map_mm(x1, y0);
            if br.x < rect.left() || tl.x > rect.right() {
                continue;
            }
            let color = density_heat_color(v, dark_backdrop);
            let base = mesh.vertices.len() as u32;
            mesh.colored_vertex(tl, color);
            mesh.colored_vertex(Pos2::new(br.x, tl.y), color);
            mesh.colored_vertex(br, color);
            mesh.colored_vertex(Pos2::new(tl.x, br.y), color);
            mesh.add_triangle(base, base + 1, base + 2);
            mesh.add_triangle(base, base + 2, base + 3);
        }
    }

    if !mesh.is_empty() {
        painter.add(mesh);
    }

    // Highlight top hotspots with crisp rings so dense thread-break zones stand out immediately.
    for hotspot in density.hotspots.iter().take(12) {
        let center = map_mm(hotspot.x_mm as f32, hotspot.y_mm as f32);
        if !rect.expand(24.0).contains(center) {
            continue;
        }
        let ring_color = if hotspot.penetrations_per_mm2 >= DENSITY_CRITICAL_PER_MM2 {
            Color32::from_rgb(239, 68, 68)
        } else {
            Color32::from_rgb(245, 158, 11)
        };
        painter.circle_stroke(center, 9.0, Stroke::new(2.0, Color32::WHITE));
        painter.circle_stroke(center, 9.0, Stroke::new(1.5, ring_color));
        painter.text(
            center + Vec2::new(0.0, -13.0),
            egui::Align2::CENTER_BOTTOM,
            format!("{}/mm²", hotspot.penetrations_per_mm2),
            egui::FontId::proportional(10.5),
            ring_color,
        );
    }
}

/// Draw the floating bottom-left legend for the density heatmap.
pub fn draw_density_legend(
    ui: &egui::Ui,
    theme: &StudioTheme,
    rect: Rect,
    legend_bottom: f32,
    density: &DensityMap,
    dark_backdrop: bool,
) {
    let visuals = ui.visuals().clone();
    egui::Area::new(ui.id().with("canvas_density_legend"))
        .order(egui::Order::Middle)
        .interactable(false)
        .fixed_pos(Pos2::new(rect.left() + 10.0, legend_bottom))
        .pivot(egui::Align2::LEFT_BOTTOM)
        .show(ui.ctx(), |ui| {
            hud_frame(theme, 14, Margin::symmetric(10, 5)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(
                        egui::RichText::new(format!("Density (peak {}/mm²)", density.peak_per_mm2))
                            .small()
                            .weak(),
                    );
                    for (val, label) in [
                        (4u32, "1–6"),
                        (10u32, "6–12"),
                        (DENSITY_WARNING_PER_MM2, "18+"),
                        (DENSITY_CRITICAL_PER_MM2, "28+"),
                    ] {
                        let (dot_rect, _) =
                            ui.allocate_exact_size(Vec2::splat(10.0), egui::Sense::hover());
                        ui.painter().circle(
                            dot_rect.center(),
                            4.5,
                            density_heat_color(val, dark_backdrop),
                            Stroke::new(0.8, visuals.weak_text_color()),
                        );
                        ui.label(egui::RichText::new(label).small());
                    }
                });
            });
        });
}
