mod canvas_2d;
mod chrome;
mod density_view;
mod design_tab;
pub mod embroidery;
mod exports;
mod gotek_ops;
mod gotek_tab;
mod lcd;
#[cfg(target_os = "linux")]
mod resize;
mod settings;
mod stitcher_tab;
#[cfg(test)]
mod tests;
mod transform_ui;
mod undo;
mod workspace;

use canvas_2d::{
    CanvasAction, CanvasViewParams, PathView, draw_guides, draw_route_handles, thread_color,
};
use chrome::{UpdateMessage, UpdateState};
use gotek_ops::{
    GotekEmptyScan, GotekExportMode, GotekInspectionMessage, GotekWriteJob, PendingGotekConfirm,
};
use lcd::mhv_preview_color;
use settings::{GuiSettings, initial_open_dir};
use workspace::{FolderFileSnapshot, StashedFolderWorkspace};

use crate::density::DensityMap;
use crate::disk::DiskDesignInput;
use crate::gotek::{GotekDeviceCandidate, SlotInspection};
use crate::gui_theme::{Density, StudioTheme, apply_studio_visuals};
use crate::model::{
    Design, DesignPreflight, DesignStats, InputYAxis, SignatureMode, StitchMetrics,
};
use crate::shv::{ColorStopBoundary, ShvReadbackReport, ShvStep};
use crate::svg::{SvgCompileReport, SvgStitchRecipe};
use crate::threads::ThreadBrand;
use crate::transform::DesignTransform;
use eframe::egui;
use egui::{Color32, Margin, Sense, Stroke, TextureHandle, Vec2};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

const DISK_TITLE_MAX_BYTES: usize = 24;
const MENU_LABEL_MAX_BYTES: usize = 12;
const SHV_NAME_MAX_BYTES: usize = 32;
const TOOLBAR_ICON_SIZE: f32 = 16.0;
const COMPACT_ICON_SIZE: f32 = 14.5;

fn design_count(count: usize) -> String {
    if count == 1 {
        "1 design".to_owned()
    } else {
        format!("{count} designs")
    }
}

fn icon_text(icon: &str, size: f32) -> egui::RichText {
    egui::RichText::new(icon).size(size)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum CanvasColorMode {
    #[default]
    ThreadRgb,
    Machine4Bpp,
    LengthHeatmap,
    DensityHeatmap,
}

impl CanvasColorMode {
    const ALL: [Self; 4] = [
        Self::ThreadRgb,
        Self::Machine4Bpp,
        Self::LengthHeatmap,
        Self::DensityHeatmap,
    ];

    fn short_label(self) -> &'static str {
        match self {
            Self::ThreadRgb => "RGB",
            Self::Machine4Bpp => "4bpp",
            Self::LengthHeatmap => "Length",
            Self::DensityHeatmap => "Density",
        }
    }

    fn next(self) -> Self {
        match self {
            Self::ThreadRgb => Self::Machine4Bpp,
            Self::Machine4Bpp => Self::LengthHeatmap,
            Self::LengthHeatmap => Self::DensityHeatmap,
            Self::DensityHeatmap => Self::ThreadRgb,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum PlaybackSpeed {
    RealTime,
    Half,
    #[default]
    Normal,
    Fast2x,
    Fast4x,
    Fast8x,
}

impl PlaybackSpeed {
    const ALL: [Self; 6] = [
        Self::RealTime,
        Self::Half,
        Self::Normal,
        Self::Fast2x,
        Self::Fast4x,
        Self::Fast8x,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::RealTime => "600 SPM",
            Self::Half => "0.5×",
            Self::Normal => "1×",
            Self::Fast2x => "2×",
            Self::Fast4x => "4×",
            Self::Fast8x => "8×",
        }
    }

    /// Stitches per second for stitch-rate-aware simulation.
    fn stitches_per_second(self, total_steps: usize) -> f64 {
        let total = total_steps.max(1) as f64;
        match self {
            // Authentic Designer 1 operating speed: 600 SPM = 10 stitches/sec.
            Self::RealTime => 10.0,
            // Relative speeds scale comfortably with design length while staying smooth
            // on both tiny motifs (~50 st) and dense jacket backs (~25,000 st).
            Self::Half => (total * 0.11).clamp(15.0, 250.0),
            Self::Normal => (total * 0.22).clamp(35.0, 600.0),
            Self::Fast2x => (total * 0.44).clamp(80.0, 1400.0),
            Self::Fast4x => (total * 0.88).clamp(180.0, 3200.0),
            Self::Fast8x => (total * 1.76).clamp(400.0, 7500.0),
        }
    }

    fn parse(value: &str) -> Option<Self> {
        let trimmed = value.trim();
        Self::ALL.into_iter().find(|s| s.label() == trimmed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum InspectorTab {
    #[default]
    Design,
    Stitcher,
    Gotek,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum LcdView {
    #[default]
    MhvGrid,
    PhvRoot,
    ShvThumb,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum CanvasBackdrop {
    #[default]
    LinenLight,
    MachineAmber,
    DarkSlate,
}

impl CanvasBackdrop {
    const ALL: [Self; 3] = [Self::LinenLight, Self::MachineAmber, Self::DarkSlate];

    fn label(self) -> &'static str {
        match self {
            Self::LinenLight => "Linen Light",
            Self::MachineAmber => "Machine Amber LCD",
            Self::DarkSlate => "Dark Slate",
        }
    }

    fn toml_key(self) -> &'static str {
        match self {
            Self::LinenLight => "linen_light",
            Self::MachineAmber => "machine_amber",
            Self::DarkSlate => "dark_slate",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "linen_light" | "linen" => Some(Self::LinenLight),
            "machine_amber" | "amber" => Some(Self::MachineAmber),
            "dark_slate" | "slate" => Some(Self::DarkSlate),
            _ => None,
        }
    }

    fn bg_color(self) -> Color32 {
        match self {
            Self::LinenLight => Color32::from_rgb(248, 250, 252),
            Self::MachineAmber => mhv_preview_color(0),
            Self::DarkSlate => Color32::from_rgb(48, 58, 74),
        }
    }

    fn grid_stroke(self) -> Stroke {
        let color = match self {
            Self::LinenLight => Color32::from_rgba_unmultiplied(100, 116, 139, 48),
            Self::MachineAmber => Color32::from_rgba_unmultiplied(40, 40, 40, 42),
            Self::DarkSlate => Color32::from_rgba_unmultiplied(226, 232, 240, 36),
        };
        Stroke::new(1.0_f32, color)
    }

    fn axis_stroke(self) -> Stroke {
        let color = match self {
            Self::LinenLight => Color32::from_rgba_unmultiplied(100, 116, 139, 110),
            Self::MachineAmber => Color32::from_rgba_unmultiplied(40, 40, 40, 96),
            Self::DarkSlate => Color32::from_rgba_unmultiplied(226, 232, 240, 92),
        };
        Stroke::new(1.0_f32, color)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum HoopPreset {
    #[default]
    Standard100,
    Large150x240,
    Mega150x360,
    Off,
}

impl HoopPreset {
    const ALL: [Self; 4] = [
        Self::Standard100,
        Self::Large150x240,
        Self::Mega150x360,
        Self::Off,
    ];

    fn dimensions_mm(self) -> Option<(f32, f32)> {
        match self {
            Self::Standard100 => Some((100.0, 100.0)),
            Self::Large150x240 => Some((150.0, 240.0)),
            Self::Mega150x360 => Some((150.0, 360.0)),
            Self::Off => None,
        }
    }

    fn short_label(self) -> &'static str {
        match self {
            Self::Standard100 => "100×100",
            Self::Large150x240 => "150×240",
            Self::Mega150x360 => "150×360",
            Self::Off => "Hoop Off",
        }
    }

    fn menu_label(self) -> &'static str {
        match self {
            Self::Standard100 => "Standard Hoop (100 × 100 mm)",
            Self::Large150x240 => "Large Hoop (150 × 240 mm)",
            Self::Mega150x360 => "Mega Hoop (150 × 360 mm)",
            Self::Off => "Hoop Overlay Off",
        }
    }

    fn fits_design(self, stats: &DesignStats) -> bool {
        let Some((w_mm, h_mm)) = self.dimensions_mm() else {
            return true;
        };
        // SHV coordinates are 0.1 mm units centered at (0, 0).
        let half_w = (w_mm * 5.0).round() as i32;
        let half_h = (h_mm * 5.0).round() as i32;
        stats.left >= -half_w
            && stats.right <= half_w
            && stats.bottom >= -half_h
            && stats.top <= half_h
    }

    fn smallest_fitting(stats: &DesignStats) -> Self {
        for preset in [Self::Standard100, Self::Large150x240, Self::Mega150x360] {
            if preset.fits_design(stats) {
                return preset;
            }
        }
        Self::Mega150x360
    }
}

fn window_icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/icons/256x256/designer1-gui.png"))
        .expect("the bundled Designer 1 window icon must be a valid PNG")
}

pub fn run() -> eframe::Result {
    run_with_path(None)
}

pub fn run_with_path(initial_path: Option<PathBuf>) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("designer1-gui")
            .with_icon(window_icon())
            .with_inner_size([1320.0, 920.0])
            .with_min_inner_size([920.0, 620.0]),
        ..Default::default()
    };

    #[cfg(not(target_os = "linux"))]
    use eframe::run_native;
    #[cfg(target_os = "linux")]
    use resize::run_native;

    run_native(
        "Designer 1 Studio",
        options,
        Box::new(move |cc| {
            let mut app = Designer1App::new_with_path(&cc.egui_ctx, initial_path);
            app.embroidery.gpu = cc.wgpu_render_state.clone();
            Ok(Box::new(app))
        }),
    )
}

#[derive(Default)]
struct CanvasResize {
    size: Option<Vec2>,
    settle_at: f64,
}

impl CanvasResize {
    fn active(&mut self, ui: &egui::Ui) -> bool {
        let now = ui.input(|i| i.time);
        let size = ui.available_size();
        if self.size.replace(size).is_some_and(|old| old != size) {
            self.settle_at = now + 0.10;
        }
        if now < self.settle_at {
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f64(self.settle_at - now));
            return true;
        }
        false
    }
}

struct Canvas {
    resize: CanvasResize,
    design: Design,
    stats: DesignStats,
    metrics: StitchMetrics,
    preflight: DesignPreflight,
    density: DensityMap,
    boundaries: Vec<ColorStopBoundary>,
}

struct Designer1App {
    input_path: Option<PathBuf>,
    loaded_shv_path: Option<PathBuf>,
    disk_root: Option<PathBuf>,
    disk_designs: Vec<DiskDesignInput>,
    selected_disk_index: Option<usize>,
    raw_design: Option<Design>,
    design: Option<Design>,
    transform: DesignTransform,
    shv_bytes: Option<Vec<u8>>,
    report: Option<ShvReadbackReport>,
    preview_bytes: Option<Vec<u8>>,

    name_override: String,
    disk_title: String,
    menu_label: String,
    scale: f64,
    center: bool,
    input_y_axis: InputYAxis,
    signature: SignatureMode,
    thread_brand: ThreadBrand,
    path_view: PathView,
    solo_thread: Option<usize>,
    stitch_scrub_pct: f64,
    stitch_steps: Vec<ShvStep>,
    canvas: Option<Canvas>,
    canvas_thread_indices: Vec<usize>,
    visible_stitches: usize,
    stitch_playing: bool,
    playback_speed: PlaybackSpeed,
    pause_on_stop: bool,
    play_stitch_cursor: f64,
    last_play_tick: Option<Instant>,
    canvas_hover_mm: Option<(f32, f32)>,
    embroidery: embroidery::Preview,
    show_color_debug: bool,
    dark_mode: bool,
    density: Density,
    auto_reload_folder: bool,
    live_watch: bool,
    persist_settings: bool,
    recent_paths: Vec<PathBuf>,
    folder_snapshot: Vec<FolderFileSnapshot>,
    folder_changed_on_disk: bool,
    source_snapshot: Vec<FolderFileSnapshot>,
    source_changed_on_disk: bool,
    last_folder_poll: Instant,
    stashed_folder: Option<StashedFolderWorkspace>,
    gotek_preview_source: Option<(u16, String)>,
    svg_report: Option<SvgCompileReport>,
    recipe_undo: undo::UndoStack<SvgStitchRecipe>,
    selected_svg_element: Option<String>,
    hovered_svg_element: Option<String>,
    stitcher_color_draft: (String, String),
    inspector_tab: InspectorTab,
    lcd_view: LcdView,
    show_shortcuts_window: bool,
    last_open_dir: PathBuf,

    mhv_texture: Option<TextureHandle>,
    mhv_texture_dirty: bool,
    shv_texture: Option<TextureHandle>,
    shv_texture_dirty: bool,

    gotek_device_path: String,
    gotek_devices: Vec<GotekDeviceCandidate>,
    gotek_discovery_warning: Option<String>,
    gotek_slot: u16,
    gotek_export_mode: GotekExportMode,
    gotek_slot_inspection: Option<SlotInspection>,
    gotek_slot_inspection_error: Option<String>,
    gotek_slot_cache: BTreeMap<(PathBuf, u16), SlotInspection>,
    gotek_empty_scan: Option<GotekEmptyScan>,
    gotek_inspection_tx: Sender<GotekInspectionMessage>,
    gotek_inspection_rx: Receiver<GotekInspectionMessage>,
    gotek_inspection_generation: u64,
    gotek_inspection_target: Option<(PathBuf, u16)>,
    gotek_inspection_due: Option<Instant>,
    gotek_inspection_loading: bool,
    gotek_pending_confirm: Option<PendingGotekConfirm>,
    gotek_write_job: Option<GotekWriteJob>,

    status: String,
    error: Option<String>,
    update_state: UpdateState,
    update_rx: Option<Receiver<UpdateMessage>>,
    update_helper: Option<std::process::Child>,
}

impl Default for Designer1App {
    fn default() -> Self {
        let (gotek_inspection_tx, gotek_inspection_rx) = mpsc::channel();
        Self {
            input_path: None,
            loaded_shv_path: None,
            disk_root: None,
            disk_designs: Vec::new(),
            selected_disk_index: None,
            raw_design: None,
            design: None,
            transform: DesignTransform::default(),
            shv_bytes: None,
            report: None,
            preview_bytes: None,
            name_override: String::new(),
            disk_title: "Designer 1 Disk".to_owned(),
            menu_label: "Menu 1".to_owned(),
            scale: 1.0,
            center: true,
            input_y_axis: InputYAxis::Down,
            signature: SignatureMode::Official,
            thread_brand: ThreadBrand::default(),
            path_view: PathView::default(),
            solo_thread: None,
            stitch_scrub_pct: 100.0,
            stitch_steps: Vec::new(),
            canvas: None,
            canvas_thread_indices: Vec::new(),
            visible_stitches: 0,
            stitch_playing: false,
            playback_speed: PlaybackSpeed::Normal,
            pause_on_stop: false,
            play_stitch_cursor: 0.0,
            last_play_tick: None,
            canvas_hover_mm: None,
            embroidery: embroidery::Preview::default(),
            show_color_debug: false,
            dark_mode: true,
            density: Density::default(),
            auto_reload_folder: false,
            live_watch: true,
            persist_settings: false,
            recent_paths: Vec::new(),
            folder_snapshot: Vec::new(),
            folder_changed_on_disk: false,
            source_snapshot: Vec::new(),
            source_changed_on_disk: false,
            last_folder_poll: Instant::now(),
            stashed_folder: None,
            gotek_preview_source: None,
            svg_report: None,
            recipe_undo: undo::UndoStack::default(),
            selected_svg_element: None,
            hovered_svg_element: None,
            stitcher_color_draft: (String::new(), String::new()),
            inspector_tab: InspectorTab::Design,
            lcd_view: LcdView::MhvGrid,
            show_shortcuts_window: false,
            last_open_dir: initial_open_dir(),
            mhv_texture: None,
            mhv_texture_dirty: true,
            shv_texture: None,
            shv_texture_dirty: true,
            gotek_device_path: String::new(),
            gotek_devices: Vec::new(),
            gotek_discovery_warning: None,
            gotek_slot: 0,
            gotek_export_mode: GotekExportMode::SingleMenu,
            gotek_slot_inspection: None,
            gotek_slot_inspection_error: None,
            gotek_slot_cache: BTreeMap::new(),
            gotek_empty_scan: None,
            gotek_inspection_tx,
            gotek_inspection_rx,
            gotek_inspection_generation: 0,
            gotek_inspection_target: None,
            gotek_inspection_due: None,
            gotek_inspection_loading: false,
            gotek_pending_confirm: None,
            gotek_write_job: None,
            status: String::new(),
            error: None,
            update_state: UpdateState::Idle,
            update_rx: None,
            update_helper: None,
        }
    }
}

impl eframe::App for Designer1App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show_app_ui(ui);
    }
}

fn build_font_definitions() -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    let mut phosphor_font = egui_phosphor::Variant::Regular.font_data();
    phosphor_font.tweak.scale = 1.15;
    fonts
        .font_data
        .insert("phosphor".into(), phosphor_font.into());
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        if let Some(font_keys) = fonts.families.get_mut(&family) {
            let idx = font_keys.len().min(1);
            font_keys.insert(idx, "phosphor".into());
        }
    }
    fonts
}

impl Designer1App {
    pub(crate) fn show_app_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let theme = StudioTheme::for_mode(self.dark_mode);
        self.handle_dropped_files(&ctx);
        self.handle_keyboard_shortcuts(&ctx);
        self.advance_stitch_playback(&ctx);
        self.poll_workspace_changes(&ctx);
        self.update_gotek_write_job(&ctx);
        self.update_gotek_slot_inspection(&ctx);
        self.poll_app_update(&ctx);

        egui::Panel::top("top_bar")
            .frame(
                egui::Frame::NONE
                    .fill(theme.topbar_fill)
                    .stroke(Stroke::new(1.0, theme.card_stroke))
                    .inner_margin(Margin::symmetric(10, 6)),
            )
            .show_inside(ui, |ui| {
                self.show_top_bar(ui, &theme);
            });

        egui::Panel::bottom("status_bar")
            .frame(
                egui::Frame::NONE
                    .fill(theme.topbar_fill)
                    .stroke(Stroke::new(1.0, theme.card_stroke))
                    .inner_margin(Margin::symmetric(10, 5)),
            )
            .show_inside(ui, |ui| {
                self.show_status_bar(ui, &theme);
            });

        egui::Panel::right("inspector")
            .resizable(true)
            .default_size(368.0)
            .size_range(310.0..=500.0)
            .frame(
                egui::Frame::NONE
                    .fill(theme.inspector_fill)
                    .stroke(Stroke::new(1.0, theme.card_stroke))
                    .inner_margin(Margin::symmetric(10, 8)),
            )
            .show_inside(ui, |ui| {
                self.show_inspector(ui, &ctx, &theme);
            });

        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(theme.recessed_fill)
                    .inner_margin(Margin::same(6)),
            )
            .show_inside(ui, |ui| {
                self.show_central_canvas(ui, &theme);
            });

        self.show_drop_overlay(&ctx, &theme);
        self.show_shortcuts_popup(&ctx);
    }

    fn new_with_path(ctx: &egui::Context, initial_path: Option<PathBuf>) -> Self {
        ctx.set_fonts(build_font_definitions());
        let mut app = Self::default();
        app.persist_settings = true;
        let settings = GuiSettings::load();
        app.density = settings.density;
        app.dark_mode = settings.dark_mode;
        app.path_view.backdrop = settings.canvas_backdrop;
        app.embroidery.cloth = settings.cloth_color;
        app.embroidery.fabric = settings.fabric_material;
        app.embroidery.finish = settings.thread_finish;
        app.thread_brand = settings.thread_brand;
        app.auto_reload_folder = settings.auto_reload_folder;
        app.live_watch = settings.live_watch;
        app.playback_speed = settings.playback_speed;
        app.pause_on_stop = settings.pause_on_stop;
        app.recent_paths = settings.recent_paths;
        if let Some(dir) = settings.last_open_dir.as_ref().filter(|p| p.is_dir()) {
            app.last_open_dir = dir.clone();
        }
        app.apply_visuals(ctx);
        app.refresh_gotek_devices();
        if let Some(path) = initial_path {
            app.open_path(path);
        } else if let Some(path) = settings.last_open_dir.filter(|path| path.is_dir()) {
            app.load_folder_on_startup(path);
        }
        app
    }

    fn apply_visuals(&self, ctx: &egui::Context) {
        apply_studio_visuals(ctx, self.dark_mode, self.density);
    }
}

fn paint_color_dot(ui: &mut egui::Ui, fill: Color32, stroke: Stroke) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
    ui.painter().circle(rect.center(), 4.5, fill, stroke);
}

fn format_duration(seconds: f64) -> String {
    let total = seconds.round().max(0.0) as u64;
    let hours = total / 3600;
    let mins = (total % 3600) / 60;
    let secs = total % 60;
    if hours > 0 {
        format!("{hours}h {mins:02}m")
    } else if mins > 0 {
        format!("{mins}m {secs:02}s")
    } else {
        format!("{secs}s")
    }
}

fn meters_to_yards(meters: f64) -> f64 {
    meters * 1.093_613_3
}

fn truncate_ui_label(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn recent_path_label(path: &Path) -> String {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| path.display().to_string());
    if path.is_dir() {
        format!("{name}/")
    } else {
        name
    }
}

fn mm(units: i32) -> String {
    format!("{:.1}", units as f32 * 0.1)
}

