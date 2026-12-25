//! Non-destructive geometry transform, basting box, and stitch cleanup UI controls.

use crate::transform::{BastingBoxOptions, DesignTransform};
use eframe::egui;

/// Renders the non-destructive transform & stitch-prep controls inside an inspector collapsing header.
/// Returns `true` if any transform parameter changed and the active design should be re-transformed.
pub fn show_transform_controls(ui: &mut egui::Ui, transform: &mut DesignTransform) -> bool {
    let mut changed = false;

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        if ui
            .small_button("↺ 90°")
            .on_hover_text("Rotate 90° counter-clockwise")
            .clicked()
        {
            transform.rotate_deg = (transform.rotate_deg + 270.0).rem_euclid(360.0);
            changed = true;
        }
        if ui
            .small_button("↻ 90°")
            .on_hover_text("Rotate 90° clockwise")
            .clicked()
        {
            transform.rotate_deg = (transform.rotate_deg + 90.0).rem_euclid(360.0);
            changed = true;
        }
        if ui
            .small_button("180°")
            .on_hover_text("Rotate 180°")
            .clicked()
        {
            transform.rotate_deg = (transform.rotate_deg + 180.0).rem_euclid(360.0);
            changed = true;
        }
        if ui
            .selectable_label(transform.mirror_x, "Flip H")
            .on_hover_text("Mirror horizontally across the Y axis")
            .clicked()
        {
            transform.mirror_x = !transform.mirror_x;
            changed = true;
        }
        if ui
            .selectable_label(transform.mirror_y, "Flip V")
            .on_hover_text("Mirror vertically across the X axis")
            .clicked()
        {
            transform.mirror_y = !transform.mirror_y;
            changed = true;
        }
    });

    ui.add_space(3.0);
    ui.horizontal(|ui| {
        ui.label("Angle");
        if ui
            .add(
                egui::DragValue::new(&mut transform.rotate_deg)
                    .speed(1.0)
                    .range(-360.0..=360.0)
                    .suffix("°")
                    .fixed_decimals(1),
            )
            .changed()
        {
            changed = true;
        }
        ui.label("Scale");
        if ui
            .add(
                egui::DragValue::new(&mut transform.scale)
                    .speed(0.02)
                    .range(0.1..=10.0)
                    .suffix("×")
                    .fixed_decimals(2),
            )
            .changed()
        {
            changed = true;
        }
    });

    ui.horizontal(|ui| {
        ui.label("Shift X");
        if ui
            .add(
                egui::DragValue::new(&mut transform.offset_x_mm)
                    .speed(0.5)
                    .range(-180.0..=180.0)
                    .suffix(" mm")
                    .fixed_decimals(1),
            )
            .changed()
        {
            changed = true;
        }
        ui.label("Y");
        if ui
            .add(
                egui::DragValue::new(&mut transform.offset_y_mm)
                    .speed(0.5)
                    .range(-180.0..=180.0)
                    .suffix(" mm")
                    .fixed_decimals(1),
            )
            .changed()
        {
            changed = true;
        }
    });

    ui.add_space(3.0);
    let mut basting_on = transform.basting_box.is_some();
    ui.horizontal_wrapped(|ui| {
        if ui
            .checkbox(&mut basting_on, "Basting box")
            .on_hover_text(
                "Prepend a removable long-stitch basting perimeter as Stop #1 around the design",
            )
            .changed()
        {
            transform.basting_box = basting_on.then(BastingBoxOptions::default);
            changed = true;
        }
        if let Some(opts) = &mut transform.basting_box {
            ui.label("Margin");
            if ui
                .add(
                    egui::DragValue::new(&mut opts.margin_mm)
                        .speed(0.5)
                        .range(1.0..=25.0)
                        .suffix(" mm")
                        .fixed_decimals(1),
                )
                .changed()
            {
                changed = true;
            }
        }
    });

    ui.add_space(2.0);
    if ui
        .checkbox(&mut transform.merge_adjacent_shv_stops, "Merge duplicate SHV stops")
        .on_hover_text("Combine consecutive color stops that map to the same Designer 1 SHV palette index")
        .changed()
    {
        changed = true;
    }

    let mut filter_short = transform.filter_short_stitches_mm.is_some();
    ui.horizontal(|ui| {
        if ui
            .checkbox(&mut filter_short, "Clean micro-stitches")
            .on_hover_text("Drop consecutive stitches shorter than the threshold to reduce birdnesting")
            .changed()
        {
            transform.filter_short_stitches_mm = filter_short.then_some(0.3);
            changed = true;
        }
        if let Some(min_mm) = &mut transform.filter_short_stitches_mm
            && ui
                .add(
                    egui::DragValue::new(min_mm)
                        .speed(0.05)
                        .range(0.1..=1.5)
                        .suffix(" mm")
                        .fixed_decimals(2),
                )
                .changed()
        {
            changed = true;
        }
    });

    let mut split_long = transform.split_long_stitches_mm.is_some();
    ui.horizontal(|ui| {
        if ui
            .checkbox(&mut split_long, "Split long stitches")
            .on_hover_text("Subdivide stitches longer than the threshold to prevent snagging")
            .changed()
        {
            transform.split_long_stitches_mm = split_long.then_some(7.0);
            changed = true;
        }
        if let Some(max_mm) = &mut transform.split_long_stitches_mm
            && ui
                .add(
                    egui::DragValue::new(max_mm)
                        .speed(0.2)
                        .range(3.0..=12.0)
                        .suffix(" mm")
                        .fixed_decimals(1),
                )
                .changed()
        {
            changed = true;
        }
    });

    if !transform.is_identity() {
        ui.add_space(4.0);
        if ui
            .small_button("Reset Transform & Cleanup")
            .clicked()
        {
            *transform = DesignTransform::default();
            changed = true;
        }
    }

    changed
}
