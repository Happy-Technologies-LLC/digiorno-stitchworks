//! Designer 1 machine LCD preview (interactive 3×2 MHV grid, PHV root menu, SHV 4bpp thumbnail).

use super::{DISK_TITLE_MAX_BYTES, Designer1App, LcdView, MENU_LABEL_MAX_BYTES};
use crate::disk::{
    MAX_MENU_DESIGNS, MENU_COUNT, MHV_PREVIEW_HEIGHT, MHV_PREVIEW_WIDTH,
    render_mhv_preview_pixels,
};
use crate::gui_theme::{StudioTheme, card_frame, segmented_control, segmented_pill};
use crate::preview::DESIGNER1_PALETTE;
use eframe::egui;
use egui::{
    Color32, ColorImage, CursorIcon, Pos2, Rect, Sense, Stroke, StrokeKind, TextureOptions, Vec2,
};
use egui_phosphor::regular as icons;

impl Designer1App {

    pub(super) fn show_machine_lcd_card(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        theme: &StudioTheme,
    ) {
        let folder_mode = self.disk_root.is_some() && !self.disk_designs.is_empty();
        if !folder_mode && self.lcd_view != LcdView::ShvThumb {
            self.lcd_view = LcdView::ShvThumb;
        }

        card_frame(theme).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong("LCD");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if folder_mode {
                        let views = [
                            (LcdView::MhvGrid, "Grid"),
                            (LcdView::PhvRoot, "Menus"),
                            (LcdView::ShvThumb, "Design"),
                        ];
                        segmented_pill(ui, theme, "lcd_view_toggle", &mut self.lcd_view, &views);
                    } else if let Some(report) = &self.report {
                        ui.label(
                            egui::RichText::new(format!(
                                "{}×{} px · 4bpp",
                                report.preview_width, report.preview_height
                            ))
                            .monospace()
                            .weak(),
                        );
                    }
                });
            });

            ui.add_space(6.0);
            let bezel_fill = Color32::from_rgb(16, 20, 28);
            egui::Frame::NONE
                .fill(bezel_fill)
                .stroke(Stroke::new(1.5_f32, Color32::from_gray(72)))
                .corner_radius(7.0)
                .inner_margin(egui::Margin::same(6))
                .show(ui, |ui| {
                    ui.vertical_centered(|ui| match self.lcd_view {
                        LcdView::MhvGrid => self.draw_interactive_mhv_lcd(ui, ctx),
                        LcdView::PhvRoot => self.draw_interactive_phv_lcd(ui),
                        LcdView::ShvThumb => self.draw_shv_thumb_lcd(ui, ctx),
                    });
                });

            if folder_mode && self.lcd_view == LcdView::MhvGrid {
                ui.add_space(6.0);
                let total = self.disk_designs.len();
                if total > MAX_MENU_DESIGNS {
                    let menus = (1..=total.div_ceil(MAX_MENU_DESIGNS) as u8)
                        .map(|menu| {
                            (
                                menu,
                                ["Menu 1", "Menu 2", "Menu 3", "Menu 4"][usize::from(menu) - 1],
                            )
                        })
                        .collect::<Vec<_>>();
                    let current = self.viewed_menu();
                    let mut menu = current;
                    segmented_control(ui, theme, "lcd_menu_page", &mut menu, &menus);
                    if menu != current {
                        self.select_disk_design(self.menu_range(menu).start);
                    }
                    ui.add_space(4.0);
                }
                let active_pos = self.selected_disk_index.map_or(0, |i| i + 1);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(format!("{active_pos} / {total}")));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let can_next = self
                            .selected_disk_index
                            .is_some_and(|i| i + 1 < self.disk_designs.len());
                        let can_prev = self.selected_disk_index.is_some_and(|i| i > 0);
                        if ui
                            .add_enabled(
                                can_next,
                                egui::Button::new(format!("Move {}", icons::CARET_RIGHT)),
                            )
                            .on_hover_text("Move design later, into the next menu after slot 6")
                            .clicked()
                        {
                            self.move_selected_disk_design(1);
                        }
                        if ui
                            .add_enabled(
                                can_prev,
                                egui::Button::new(format!("{} Move", icons::CARET_LEFT)),
                            )
                            .on_hover_text(
                                "Move design earlier, into the previous menu before slot 1",
                            )
                            .clicked()
                        {
                            self.move_selected_disk_design(-1);
                        }
                    });
                });
            } else if folder_mode && self.lcd_view == LcdView::PhvRoot {
                ui.add_space(6.0);
                ui.columns(2, |cols| {
                    let title_len = self.disk_title.trim().len().min(DISK_TITLE_MAX_BYTES);
                    cols[0].horizontal(|ui| {
                        ui.label("Disk Title");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                egui::RichText::new(format!("{title_len}/{DISK_TITLE_MAX_BYTES}"))
                                    .monospace()
                                    .weak(),
                            );
                        });
                    });
                    cols[0].add(
                        egui::TextEdit::singleline(&mut self.disk_title)
                            .char_limit(DISK_TITLE_MAX_BYTES),
                    );

                    let menu_len = self.menu_label.trim().len().min(MENU_LABEL_MAX_BYTES);
                    cols[1].horizontal(|ui| {
                        ui.label("Menu 1 Label");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                egui::RichText::new(format!("{menu_len}/{MENU_LABEL_MAX_BYTES}"))
                                    .monospace()
                                    .weak(),
                            );
                        });
                    });
                    cols[1].add(
                        egui::TextEdit::singleline(&mut self.menu_label)
                            .char_limit(MENU_LABEL_MAX_BYTES),
                    );
                });
            }
        });
    }

    pub(super) fn draw_interactive_mhv_lcd(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let page = self.viewed_menu_range();
        if self.mhv_texture_dirty || self.mhv_texture.is_none() {
            match render_mhv_preview_pixels(&self.disk_designs[page.clone()], self.show_color_debug)
            {
                Ok(pixels) => {
                    let image = build_rotated_4bpp_color_image(
                        &pixels,
                        MHV_PREVIEW_WIDTH,
                        MHV_PREVIEW_HEIGHT,
                    );
                    self.mhv_texture =
                        Some(ctx.load_texture("mhv_lcd_texture", image, TextureOptions::NEAREST));
                    self.mhv_texture_dirty = false;
                }
                Err(err) => {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(format!("MHV preview failed: {err}"))
                                .color(ui.visuals().error_fg_color),
                        )
                        .selectable(true),
                    );
                    return;
                }
            }
        }

        let Some(texture) = &self.mhv_texture else {
            return;
        };
        let ppp = ui.ctx().pixels_per_point();
        let (size, _) = pixel_perfect_lcd_size(
            MHV_PREVIEW_HEIGHT as f32,
            MHV_PREVIEW_WIDTH as f32,
            ui.available_width(),
            None,
            ppp,
            1.0,
        );
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        let draw_rect = snap_rect_to_pixels(rect, ppp);
        let painter = ui.painter_at(draw_rect);
        painter.image(
            texture.id(),
            draw_rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );

        let tile_w = draw_rect.width() / 3.0;
        let tile_h = draw_rect.height() / 2.0;
        let hover_pos = if response.hovered() {
            ui.input(|i| i.pointer.hover_pos())
                .filter(|pos| draw_rect.contains(*pos))
        } else {
            None
        };
        if let Some(pos) = hover_pos {
            let col = ((pos.x - draw_rect.left()) / tile_w).clamp(0.0, 2.0) as usize;
            let row = ((pos.y - draw_rect.top()) / tile_h).clamp(0.0, 1.0) as usize;
            let idx = page.start + row * 3 + col;
            if page.contains(&idx) {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                if Some(idx) != self.selected_disk_index {
                    let hover_rect = Rect::from_min_size(
                        Pos2::new(
                            draw_rect.left() + col as f32 * tile_w,
                            draw_rect.top() + row as f32 * tile_h,
                        ),
                        Vec2::new(tile_w, tile_h),
                    )
                    .shrink(2.0);
                    painter.rect_stroke(
                        hover_rect,
                        2.0,
                        Stroke::new(1.5_f32, Color32::from_rgba_unmultiplied(242, 186, 68, 185)),
                        StrokeKind::Inside,
                    );
                }
            }
        }
        if let Some(selected) = self.selected_disk_index {
            let cell = selected - page.start.min(selected);
            let col = (cell % 3) as f32;
            let row = (cell / 3) as f32;
            let tile_rect = Rect::from_min_size(
                Pos2::new(
                    draw_rect.left() + col * tile_w,
                    draw_rect.top() + row * tile_h,
                ),
                Vec2::new(tile_w, tile_h),
            )
            .shrink(2.0);
            painter.rect_stroke(
                tile_rect,
                2.0,
                Stroke::new(2.0_f32, mhv_preview_color(5)),
                StrokeKind::Inside,
            );
        }

        if response.clicked()
            && let Some(pos) = response.interact_pointer_pos()
        {
            let col = ((pos.x - draw_rect.left()) / tile_w).clamp(0.0, 2.0) as usize;
            let row = ((pos.y - draw_rect.top()) / tile_h).clamp(0.0, 1.0) as usize;
            let idx = page.start + row * 3 + col;
            if page.contains(&idx) {
                self.select_disk_design(idx);
            }
        }
    }

    pub(super) fn draw_interactive_phv_lcd(&mut self, ui: &mut egui::Ui) {
        let ppp = ui.ctx().pixels_per_point();
        let (size, _) = pixel_perfect_lcd_size(
            MHV_PREVIEW_HEIGHT as f32,
            MHV_PREVIEW_WIDTH as f32,
            ui.available_width(),
            None,
            ppp,
            1.0,
        );
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        let painter = ui.painter_at(rect);

        painter.rect_filled(rect, 2.0, mhv_preview_color(0));
        let title = if self.disk_title.trim().is_empty() {
            "DESIGNER 1 DISK".to_owned()
        } else {
            self.disk_title.trim().to_ascii_uppercase()
        };
        painter.text(
            Pos2::new(rect.left() + 12.0, rect.top() + 18.0),
            egui::Align2::LEFT_CENTER,
            title,
            egui::FontId::monospace(13.0),
            mhv_preview_color(1),
        );
        let div_y = rect.top() + 32.0;
        painter.line_segment(
            [
                Pos2::new(rect.left() + 10.0, div_y),
                Pos2::new(rect.right() - 10.0, div_y),
            ],
            Stroke::new(1.5_f32, mhv_preview_color(5)),
        );

        let top_start = div_y + 12.0;
        let row_h = ((rect.bottom() - top_start - 10.0) / 4.0).max(24.0);
        let hover_pos = if response.hovered() {
            ui.input(|i| i.pointer.hover_pos())
        } else {
            None
        };
        let mut clicked_menu = None;
        for idx in 1..=MENU_COUNT as u8 {
            let y0 = top_start + (idx - 1) as f32 * row_h;
            let btn_rect = Rect::from_min_size(
                Pos2::new(rect.left() + 14.0, y0),
                Vec2::new(rect.width() - 28.0, (row_h - 8.0).max(18.0)),
            );
            let count = self.menu_range(idx).len();
            let is_active = self.viewed_menu() == idx;
            let is_hovered = count > 0 && hover_pos.is_some_and(|pos| btn_rect.contains(pos));
            if is_hovered {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            let fill = if is_active {
                mhv_preview_color(9)
            } else {
                mhv_preview_color(0)
            };
            let stroke = if is_hovered && !is_active {
                Stroke::new(1.8_f32, Color32::WHITE)
            } else {
                Stroke::new(1.5_f32, mhv_preview_color(5))
            };
            painter.rect(btn_rect, 2.0, fill, stroke, StrokeKind::Inside);
            let menu_name = if idx == 1 {
                if self.menu_label.trim().is_empty() {
                    "MENU 1".to_owned()
                } else {
                    self.menu_label.trim().to_ascii_uppercase()
                }
            } else {
                format!("MENU {idx}")
            };
            painter.text(
                Pos2::new(btn_rect.left() + 10.0, btn_rect.center().y),
                egui::Align2::LEFT_CENTER,
                format!("{idx}. {menu_name}"),
                egui::FontId::monospace(12.0),
                mhv_preview_color(1),
            );
            painter.text(
                Pos2::new(btn_rect.right() - 10.0, btn_rect.center().y),
                egui::Align2::RIGHT_CENTER,
                format!("[{count}/{MAX_MENU_DESIGNS}]"),
                egui::FontId::monospace(11.0),
                mhv_preview_color(1),
            );
            if count > 0
                && !is_active
                && response.clicked()
                && let Some(pos) = response.interact_pointer_pos()
                && btn_rect.contains(pos)
            {
                clicked_menu = Some(idx);
            }
        }
        if let Some(menu) = clicked_menu {
            self.select_disk_design(self.menu_range(menu).start);
        }
    }

    pub(super) fn draw_shv_thumb_lcd(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let (Some(preview), Some(report)) = (&self.preview_bytes, &self.report) else {
            ui.label("No SHV preview built.");
            return;
        };
        let w = report.preview_width as usize;
        let h = report.preview_height as usize;
        if w == 0 || h == 0 {
            return;
        }

        if self.shv_texture_dirty || self.shv_texture.is_none() {
            let pixels = decode_4bpp_preview(preview, w, h);
            let image = build_rotated_4bpp_color_image(&pixels, w, h);
            self.shv_texture =
                Some(ctx.load_texture("shv_lcd_texture", image, TextureOptions::NEAREST));
            self.shv_texture_dirty = false;
        }

        let Some(texture) = &self.shv_texture else {
            return;
        };
        // Rotated dimensions are h x w.
        let ppp = ui.ctx().pixels_per_point();
        let (size, _) = pixel_perfect_lcd_size(
            h as f32,
            w as f32,
            ui.available_width().min(238.0),
            Some(210.0),
            ppp,
            5.0,
        );
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let draw_rect = snap_rect_to_pixels(rect, ppp);
        ui.painter_at(draw_rect).image(
            texture.id(),
            draw_rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
    }
}

pub(super) fn build_rotated_4bpp_color_image(pixels: &[u8], width: usize, height: usize) -> ColorImage {
    // Source scanlines are rotated 90° clockwise; display rotated counter-clockwise.
    let out_w = height;
    let out_h = width;
    let mut rgba = vec![0u8; out_w * out_h * 4];
    for y in 0..height {
        for x in 0..width {
            let value = pixels.get(y * width + x).copied().unwrap_or(0);
            let [r, g, b] = DESIGNER1_PALETTE
                .get(value as usize)
                .copied()
                .unwrap_or([30, 30, 30]);
            let px = y;
            let py = width - 1 - x;
            let off = (py * out_w + px) * 4;
            rgba[off] = r;
            rgba[off + 1] = g;
            rgba[off + 2] = b;
            rgba[off + 3] = 255;
        }
    }
    ColorImage::from_rgba_unmultiplied([out_w, out_h], &rgba)
}

pub(super) fn pixel_perfect_lcd_size(
    native_w: f32,
    native_h: f32,
    available_w: f32,
    max_h: Option<f32>,
    ppp: f32,
    max_logical_scale: f32,
) -> (Vec2, f32) {
    let ppp = ppp.max(0.5);
    let avail_px_w = (available_w * ppp).max(1.0);
    let max_scale_w = (avail_px_w / native_w).floor();
    let max_scale_h = max_h
        .map(|h| ((h * ppp) / native_h).floor())
        .unwrap_or(f32::INFINITY);
    let max_int_scale = max_scale_w.min(max_scale_h);
    if max_int_scale >= 1.0 {
        let target_scale = (max_logical_scale * ppp).round().max(1.0);
        let int_scale = target_scale.clamp(1.0, max_int_scale);
        (
            Vec2::new(native_w * int_scale / ppp, native_h * int_scale / ppp),
            int_scale,
        )
    } else {
        let scale_w = available_w / native_w;
        let scale_h = max_h.map(|h| h / native_h).unwrap_or(f32::INFINITY);
        let scale = scale_w.min(scale_h).max(0.1);
        (Vec2::new(native_w * scale, native_h * scale), scale * ppp)
    }
}

pub(super) fn snap_rect_to_pixels(rect: Rect, ppp: f32) -> Rect {
    let x = (rect.left() * ppp).round() / ppp;
    let y = (rect.top() * ppp).round() / ppp;
    Rect::from_min_size(Pos2::new(x, y), rect.size())
}

pub(super) fn mhv_preview_color(value: u8) -> Color32 {
    let [r, g, b] = DESIGNER1_PALETTE
        .get(value as usize)
        .copied()
        .unwrap_or([30, 30, 30]);
    Color32::from_rgb(r, g, b)
}

pub(super) fn decode_4bpp_preview(preview_bytes: &[u8], width: usize, height: usize) -> Vec<u8> {
    let stride = width.div_ceil(2);
    let mut pixels = vec![0u8; width * height];
    for y in 0..height {
        for x in 0..stride {
            let byte = preview_bytes.get(y * stride + x).copied().unwrap_or(0);
            let px = x * 2;
            if px < width {
                pixels[y * width + px] = (byte >> 4) & 0x0f;
            }
            if px + 1 < width {
                pixels[y * width + px + 1] = byte & 0x0f;
            }
        }
    }
    pixels
}
