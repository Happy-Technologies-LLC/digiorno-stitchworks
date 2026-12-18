use eframe::egui;
use egui::{Color32, CornerRadius, CursorIcon, Margin, Stroke, Vec2};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Density {
    Compact,
    #[default]
    Comfortable,
    Spacious,
}

impl Density {
    pub const ALL: [Self; 3] = [Self::Compact, Self::Comfortable, Self::Spacious];

    pub fn label(self) -> &'static str {
        match self {
            Self::Compact => "Compact",
            Self::Comfortable => "Comfortable",
            Self::Spacious => "Spacious",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        let normalized = value.trim().to_ascii_lowercase();
        Self::ALL
            .into_iter()
            .find(|d| d.label().to_ascii_lowercase() == normalized)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct StudioTheme {
    pub dark_mode: bool,
    pub accent_fill: Color32,
    pub accent_text: Color32,
    pub cta_text: Color32,
    pub topbar_fill: Color32,
    pub inspector_fill: Color32,
    pub card_fill: Color32,
    pub card_stroke: Color32,
    pub recessed_fill: Color32,
    pub elevated_segment_fill: Color32,
    pub elevated_segment_stroke: Color32,
    pub hud_fill: Color32,
    pub hud_stroke: Color32,
    pub hud_shadow: egui::Shadow,
    pub success_fg: Color32,
    pub warn_fg: Color32,
    pub error_fg: Color32,
    pub info_fg: Color32,
}

impl StudioTheme {
    pub fn for_mode(dark_mode: bool) -> Self {
        if dark_mode {
            Self {
                dark_mode: true,
                accent_fill: Color32::from_rgb(230, 168, 40),
                accent_text: Color32::from_rgb(242, 186, 68),
                cta_text: Color32::from_rgb(20, 20, 20),
                topbar_fill: Color32::from_rgb(22, 26, 34),
                inspector_fill: Color32::from_rgb(25, 29, 38),
                card_fill: Color32::from_rgb(33, 38, 49),
                card_stroke: Color32::from_rgb(54, 62, 78),
                recessed_fill: Color32::from_rgb(18, 21, 28),
                elevated_segment_fill: Color32::from_rgb(50, 58, 74),
                elevated_segment_stroke: Color32::from_rgb(88, 100, 124),
                hud_fill: Color32::from_rgba_unmultiplied(24, 28, 36, 238),
                hud_stroke: Color32::from_rgb(66, 74, 92),
                hud_shadow: egui::Shadow {
                    offset: [0, 3],
                    blur: 10,
                    spread: 0,
                    color: Color32::from_black_alpha(96),
                },
                success_fg: Color32::from_rgb(52, 211, 153),
                warn_fg: Color32::from_rgb(251, 191, 36),
                error_fg: Color32::from_rgb(248, 113, 113),
                info_fg: Color32::from_rgb(96, 165, 250),
            }
        } else {
            Self {
                dark_mode: false,
                accent_fill: Color32::from_rgb(230, 168, 40),
                accent_text: Color32::from_rgb(156, 92, 6),
                cta_text: Color32::from_rgb(20, 20, 20),
                topbar_fill: Color32::from_rgb(240, 243, 248),
                inspector_fill: Color32::from_rgb(244, 246, 250),
                card_fill: Color32::from_rgb(255, 255, 255),
                card_stroke: Color32::from_rgb(214, 220, 230),
                recessed_fill: Color32::from_rgb(228, 233, 242),
                elevated_segment_fill: Color32::from_rgb(255, 255, 255),
                elevated_segment_stroke: Color32::from_rgb(182, 192, 208),
                hud_fill: Color32::from_rgba_unmultiplied(255, 255, 255, 244),
                hud_stroke: Color32::from_rgb(198, 206, 220),
                hud_shadow: egui::Shadow {
                    offset: [0, 3],
                    blur: 10,
                    spread: 0,
                    color: Color32::from_black_alpha(34),
                },
                success_fg: Color32::from_rgb(21, 128, 61),
                warn_fg: Color32::from_rgb(180, 83, 9),
                error_fg: Color32::from_rgb(185, 28, 28),
                info_fg: Color32::from_rgb(29, 78, 216),
            }
        }
    }
}

pub fn apply_studio_visuals(ctx: &egui::Context, dark_mode: bool, density: Density) {
    let theme = StudioTheme::for_mode(dark_mode);
    let (font_size, height, padding, spacing) = match density {
        Density::Compact => (13.0, 20.0, Vec2::new(6.0, 2.0), Vec2::new(7.0, 4.0)),
        Density::Comfortable => (15.0, 26.0, Vec2::new(9.0, 4.5), Vec2::new(9.0, 6.0)),
        Density::Spacious => (17.0, 32.0, Vec2::new(11.0, 6.0), Vec2::new(11.0, 7.5)),
    };

    let mut visuals = if dark_mode {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };

    visuals.panel_fill = theme.inspector_fill;
    visuals.window_fill = theme.card_fill;
    visuals.window_stroke = Stroke::new(1.0, theme.card_stroke);
    visuals.window_corner_radius = CornerRadius::same(8);
    visuals.menu_corner_radius = CornerRadius::same(8);
    visuals.window_shadow = theme.hud_shadow;
    visuals.popup_shadow = theme.hud_shadow;
    visuals.faint_bg_color = theme.recessed_fill;
    visuals.extreme_bg_color = if dark_mode {
        Color32::from_rgb(16, 19, 25)
    } else {
        Color32::from_rgb(235, 239, 246)
    };
    visuals.code_bg_color = theme.recessed_fill;
    visuals.warn_fg_color = theme.warn_fg;
    visuals.error_fg_color = theme.error_fg;
    visuals.slider_trailing_fill = true;
    visuals.interact_cursor = Some(CursorIcon::PointingHand);

    visuals.selection = egui::style::Selection {
        bg_fill: Color32::from_rgba_unmultiplied(
            theme.accent_fill.r(),
            theme.accent_fill.g(),
            theme.accent_fill.b(),
            if dark_mode { 84 } else { 70 },
        ),
        stroke: Stroke::new(1.2, theme.accent_text),
    };

    let widget_radius = CornerRadius::same(6);
    visuals.widgets.noninteractive.corner_radius = widget_radius;
    visuals.widgets.noninteractive.bg_fill = theme.card_fill;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, theme.card_stroke);
    visuals.widgets.inactive.corner_radius = widget_radius;
    visuals.widgets.inactive.bg_fill = if dark_mode {
        Color32::from_rgb(44, 51, 66)
    } else {
        Color32::from_rgb(233, 238, 246)
    };
    visuals.widgets.inactive.weak_bg_fill = if dark_mode {
        Color32::from_rgb(40, 46, 59)
    } else {
        Color32::from_rgb(237, 241, 248)
    };
    visuals.widgets.hovered.corner_radius = widget_radius;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, theme.accent_fill);
    visuals.widgets.active.corner_radius = widget_radius;
    visuals.widgets.active.bg_stroke = Stroke::new(1.2, theme.accent_text);
    visuals.widgets.open.corner_radius = widget_radius;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, theme.accent_fill);

    ctx.set_visuals(visuals);
    ctx.global_style_mut(|style| {
        style.interaction.selectable_labels = false;
        for text_style in [
            egui::TextStyle::Body,
            egui::TextStyle::Button,
            egui::TextStyle::Monospace,
        ] {
            if let Some(font) = style.text_styles.get_mut(&text_style) {
                font.size = font_size;
            }
        }
        if let Some(font) = style.text_styles.get_mut(&egui::TextStyle::Small) {
            font.size = (font_size - 2.0).max(12.0);
        }
        style.spacing.interact_size.y = height;
        style.spacing.button_padding = padding;
        style.spacing.item_spacing = spacing;
        style.spacing.window_margin = Margin::same(10);
    });
}

pub fn card_frame(theme: &StudioTheme) -> egui::Frame {
    egui::Frame::NONE
        .fill(theme.card_fill)
        .stroke(Stroke::new(1.0, theme.card_stroke))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(10))
}

pub fn accent_badge_frame(theme: &StudioTheme) -> egui::Frame {
    egui::Frame::NONE
        .fill(Color32::from_rgba_unmultiplied(
            theme.accent_fill.r(),
            theme.accent_fill.g(),
            theme.accent_fill.b(),
            if theme.dark_mode { 38 } else { 32 },
        ))
        .stroke(Stroke::new(1.0, theme.accent_fill))
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(6, 3))
}

pub fn hud_frame(theme: &StudioTheme, radius: u8, margin: Margin) -> egui::Frame {
    egui::Frame::NONE
        .fill(theme.hud_fill)
        .stroke(Stroke::new(1.0, theme.hud_stroke))
        .corner_radius(CornerRadius::same(radius))
        .shadow(theme.hud_shadow)
        .inner_margin(margin)
}

pub fn segmented_control<T: Copy + PartialEq, L: AsRef<str>>(
    ui: &mut egui::Ui,
    theme: &StudioTheme,
    id_salt: &str,
    current: &mut T,
    options: &[(T, L)],
) -> bool {
    let mut changed = false;
    egui::Frame::NONE
        .fill(theme.recessed_fill)
        .stroke(Stroke::new(1.0, theme.card_stroke))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            ui.push_id(id_salt, |ui| {
                ui.columns(options.len().max(1), |cols| {
                    for (idx, (value, label)) in options.iter().enumerate() {
                        let active = *current == *value;
                        let resp =
                            segment_button(&mut cols[idx], theme, label.as_ref(), active, true);
                        if resp.clicked() && !active {
                            *current = *value;
                            changed = true;
                        }
                    }
                });
            });
        });
    changed
}

pub fn segmented_pill<T: Copy + PartialEq, L: AsRef<str>>(
    ui: &mut egui::Ui,
    theme: &StudioTheme,
    id_salt: &str,
    current: &mut T,
    options: &[(T, L)],
) -> bool {
    let mut changed = false;
    egui::Frame::NONE
        .fill(theme.recessed_fill)
        .stroke(Stroke::new(1.0, theme.card_stroke))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::same(2))
        .show(ui, |ui| {
            ui.push_id(id_salt, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for (value, label) in options {
                        let active = *current == *value;
                        let resp = segment_button(ui, theme, label.as_ref(), active, false);
                        if resp.clicked() && !active {
                            *current = *value;
                            changed = true;
                        }
                    }
                });
            });
        });
    changed
}

fn segment_button(
    ui: &mut egui::Ui,
    theme: &StudioTheme,
    label: &str,
    active: bool,
    fill_width: bool,
) -> egui::Response {
    let text = if active {
        egui::RichText::new(label)
            .strong()
            .color(ui.visuals().strong_text_color())
    } else {
        egui::RichText::new(label).color(ui.visuals().weak_text_color())
    };
    let mut button = egui::Button::new(text)
        .corner_radius(CornerRadius::same(6))
        .frame(true);
    if active {
        button = button
            .fill(theme.elevated_segment_fill)
            .stroke(Stroke::new(1.0, theme.elevated_segment_stroke));
    } else {
        button = button.fill(Color32::TRANSPARENT).stroke(Stroke::NONE);
    }
    if fill_width {
        button = button.min_size(Vec2::new(
            ui.available_width(),
            ui.spacing().interact_size.y - 2.0,
        ));
    }
    ui.add(button).on_hover_cursor(CursorIcon::PointingHand)
}
