mod density_view;
pub mod embroidery;
#[cfg(target_os = "linux")]
mod resize;
mod transform_ui;
mod undo;

use crate::color::{Rgb, SHV_PALETTE};
use crate::density::{DENSITY_WARNING_PER_MM2, DensityMap};
use crate::disk::{
    DiskDesignInput, DiskExportOptions, MAX_DISK_DESIGNS, MAX_MENU_DESIGNS, MENU_COUNT,
    MHV_PREVIEW_HEIGHT, MHV_PREVIEW_WIDTH, build_menu_assets, export_disk_from_designs,
    load_disk_designs, render_mhv_preview_pixels,
};
use crate::formats::{
    ALL_SUPPORTED_EXTENSIONS, EmbroideryFormat, dst::write_dst, is_supported_design_path,
    json_export::write_inkstitch_json, pes::write_pes,
};
use crate::gotek::{
    GotekDeviceCandidate, SLOT_COUNT, SlotDesignFile, SlotInspection, create_designer_disk_image,
    create_updated_designer_menu_image, discover_gotek_devices, extract_slot_files,
    gotek_device_paths_match, gotek_slot_count_for_size, inspect_slot, read_slot, read_slot_file,
    verify_slot, write_slot,
};
use crate::gui_theme::{
    Density, StudioTheme, accent_badge_frame, apply_studio_visuals, card_frame, hud_frame,
    segmented_control, segmented_pill,
};
use crate::inkstitch::LoadOptions;
use crate::model::{
    Design, DesignPreflight, DesignStats, InputYAxis, PreflightSeverity, SignatureMode,
    StitchCommand, StitchMetrics, Thread,
};
use crate::preview::{
    DESIGNER1_PALETTE, SvgPreviewOptions, quantized_thread_index, render_design_svg,
    render_sew_out_sheet_svg_with_brand,
};
use crate::shv::{
    ColorStopBoundary, ShvOptions, ShvReadbackReport, ShvStep, ShvStepKind, build_shv_with_threads,
    color_stop_boundaries, decode_stitch_path, parse_generated_shv, validate_generated_shv,
};
use crate::svg::{
    EmbroideryFontId, Guide, LetterTrimMode, RailReverseMode, StandaloneLettering,
    StitchKindChoice, SvgCompileReport, SvgElementSummary, SvgStitchRecipe, UnderlayMode,
    compile_svg_file, is_svg_path, optimize_sewing_order, save_sidecar_recipe, sidecar_recipe_path,
};
use crate::threads::{ThreadBrand, match_thread};
use crate::transform::{DesignTransform, apply_design_transform};
use crate::updater::{self, PreparedUpdate, UpdateInfo};
use embroidery::{FabricMaterial, ThreadFinish};
use eframe::egui;
use egui::{
    Color32, ColorImage, CornerRadius, CursorIcon, Key, Margin, Pos2, Rect, Sense, Stroke,
    StrokeKind, TextureHandle, TextureOptions, Vec2,
};
use egui_phosphor::regular as icons;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant, UNIX_EPOCH};

const SETTINGS_DIR: &str = "designer1-rs";
const SETTINGS_FILE: &str = "gui.toml";
const GOTEK_INSPECTION_DEBOUNCE: Duration = Duration::from_millis(250);
const GOTEK_INSPECTION_POLL: Duration = Duration::from_millis(40);
const FOLDER_POLL_INTERVAL: Duration = Duration::from_millis(1500);
const SVG_WATCH_POLL_INTERVAL: Duration = Duration::from_millis(350);
const MAX_RECENT_PATHS: usize = 8;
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct FolderFileSnapshot {
    path: PathBuf,
    modified_ns: Option<u128>,
    len: u64,
}

struct StashedFolderWorkspace {
    disk_root: PathBuf,
    disk_designs: Vec<DiskDesignInput>,
    selected_disk_index: Option<usize>,
    lcd_view: LcdView,
    folder_snapshot: Vec<FolderFileSnapshot>,
    folder_changed_on_disk: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GuiSettings {
    last_open_dir: Option<PathBuf>,
    density: Density,
    dark_mode: bool,
    canvas_backdrop: CanvasBackdrop,
    cloth_color: Rgb,
    fabric_material: FabricMaterial,
    thread_finish: ThreadFinish,
    thread_brand: ThreadBrand,
    auto_reload_folder: bool,
    live_watch: bool,
    playback_speed: PlaybackSpeed,
    pause_on_stop: bool,
    recent_paths: Vec<PathBuf>,
}

impl Default for GuiSettings {
    fn default() -> Self {
        Self {
            last_open_dir: None,
            density: Density::default(),
            dark_mode: true,
            canvas_backdrop: CanvasBackdrop::LinenLight,
            cloth_color: embroidery::LINEN,
            fabric_material: FabricMaterial::default(),
            thread_finish: ThreadFinish::default(),
            thread_brand: ThreadBrand::default(),
            auto_reload_folder: false,
            live_watch: true,
            playback_speed: PlaybackSpeed::Normal,
            pause_on_stop: false,
            recent_paths: Vec::new(),
        }
    }
}

enum UpdateMessage {
    Checked(Result<Option<UpdateInfo>, String>),
    Prepared(Result<PreparedUpdate, String>),
}

#[derive(Default)]
enum UpdateState {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(UpdateInfo),
    Downloading,
    Error(String),
}

struct GotekInspectionMessage {
    generation: u64,
    device: PathBuf,
    slot: u16,
    result: Result<SlotInspection, String>,
}

#[derive(Debug, Clone)]
struct GotekEmptyScan {
    device: PathBuf,
    next_slot: u16,
    slot_limit: u16,
    remaining: u16,
    checked: u16,
    generation: u64,
}

enum GotekWriteUpdate {
    Progress { fraction: f32, message: String },
    Finished(Result<String, String>),
}

struct GotekWriteJob {
    slot: u16,
    rx: Receiver<GotekWriteUpdate>,
    fraction: f32,
    message: String,
}

#[derive(Debug, Clone)]
struct PendingGotekConfirm {
    device: PathBuf,
    slot: u16,
    mode: GotekExportMode,
    warning: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GotekExportMode {
    SingleMenu,
    Menu1,
    Menu2,
    Menu3,
    Menu4,
}

impl GotekExportMode {
    const ALL: [Self; 5] = [
        Self::SingleMenu,
        Self::Menu1,
        Self::Menu2,
        Self::Menu3,
        Self::Menu4,
    ];

    fn short_label(self) -> &'static str {
        match self {
            Self::SingleMenu => "Whole",
            Self::Menu1 => "M1",
            Self::Menu2 => "M2",
            Self::Menu3 => "M3",
            Self::Menu4 => "M4",
        }
    }

    fn menu_index(self) -> Option<u8> {
        match self {
            Self::SingleMenu => None,
            Self::Menu1 => Some(1),
            Self::Menu2 => Some(2),
            Self::Menu3 => Some(3),
            Self::Menu4 => Some(4),
        }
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

    fn save_settings(&self) {
        if !self.persist_settings {
            return;
        }
        let settings = GuiSettings {
            last_open_dir: self
                .last_open_dir
                .is_dir()
                .then(|| self.last_open_dir.clone()),
            density: self.density,
            dark_mode: self.dark_mode,
            canvas_backdrop: self.path_view.backdrop,
            cloth_color: self.embroidery.cloth,
            fabric_material: self.embroidery.fabric,
            thread_finish: self.embroidery.finish,
            thread_brand: self.thread_brand,
            auto_reload_folder: self.auto_reload_folder,
            live_watch: self.live_watch,
            playback_speed: self.playback_speed,
            pause_on_stop: self.pause_on_stop,
            recent_paths: self.recent_paths.clone(),
        };
        let _ = settings.save();
    }

    fn record_recent_path(&mut self, path: &Path) {
        let path_buf = path.to_path_buf();
        self.recent_paths.retain(|existing| existing != &path_buf);
        self.recent_paths.insert(0, path_buf);
        self.recent_paths.truncate(MAX_RECENT_PATHS);
        self.save_settings();
    }

    fn show_update_section(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new("App updates")
            .default_open(true)
            .show(ui, |ui| {
                ui.label(format!("Installed version: {}", env!("CARGO_PKG_VERSION")));
                let busy = matches!(
                    self.update_state,
                    UpdateState::Checking | UpdateState::Downloading
                );
                if ui
                    .add_enabled(!busy, egui::Button::new("Check for Updates"))
                    .clicked()
                {
                    self.start_update_check(ui.ctx());
                }
                match &self.update_state {
                    UpdateState::Idle => {}
                    UpdateState::Checking => {
                        ui.label("Checking for updates…");
                    }
                    UpdateState::UpToDate => {
                        ui.label("Up to date");
                    }
                    UpdateState::Downloading => {
                        ui.label("Downloading and verifying update…");
                    }
                    UpdateState::Error(error) => {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(error).color(ui.visuals().error_fg_color),
                            )
                            .selectable(true),
                        );
                    }
                    UpdateState::Available(info) => {
                        ui.label(format!("Version {} is available.", info.version));
                        if !info.notes.trim().is_empty() {
                            egui::CollapsingHeader::new("Release notes").show(ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .max_height(150.0)
                                    .show(ui, |ui| {
                                        ui.add(egui::Label::new(&info.notes).selectable(true));
                                    });
                            });
                        }
                        ui.label("Installing will close and restart the app.");
                        let update = info.clone();
                        if ui.button("Download and Install").clicked() {
                            self.start_update_download(update, ui.ctx());
                        }
                    }
                }
            });
    }

    fn start_update_check(&mut self, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        self.update_rx = Some(rx);
        self.update_state = UpdateState::Checking;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = updater::check().map_err(|err| format!("{err:#}"));
            let _ = tx.send(UpdateMessage::Checked(result));
            ctx.request_repaint();
        });
    }

    fn start_update_download(&mut self, info: UpdateInfo, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        self.update_rx = Some(rx);
        self.update_state = UpdateState::Downloading;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = updater::prepare(&info).map_err(|err| format!("{err:#}"));
            let _ = tx.send(UpdateMessage::Prepared(result));
            ctx.request_repaint();
        });
    }

    fn poll_app_update(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.update_rx.as_ref() else {
            return;
        };
        let message = match rx.try_recv() {
            Ok(message) => message,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.update_rx = None;
                self.update_state =
                    UpdateState::Error("The update task stopped unexpectedly.".to_owned());
                return;
            }
        };
        self.update_rx = None;
        match message {
            UpdateMessage::Checked(Ok(Some(info))) => {
                self.update_state = UpdateState::Available(info)
            }
            UpdateMessage::Checked(Ok(None)) => self.update_state = UpdateState::UpToDate,
            UpdateMessage::Checked(Err(error)) | UpdateMessage::Prepared(Err(error)) => {
                self.update_state = UpdateState::Error(error)
            }
            UpdateMessage::Prepared(Ok(update)) => match updater::launch_helper(update) {
                Ok(child) => {
                    self.update_helper = Some(child);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Err(err) => self.update_state = UpdateState::Error(format!("{err:#}")),
            },
        }
    }

    fn load_folder_on_startup(&mut self, path: PathBuf) {
        if load_disk_designs(&path, &self.disk_options()).is_ok() {
            self.load_folder(path);
        }
    }

    fn open_path(&mut self, path: PathBuf) {
        if path.is_dir() {
            self.load_folder(path);
            return;
        }
        let ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase());
        match ext.as_deref() {
            Some("shv") => self.load_shv_file(path),
            Some("img") => {
                if let Some(parent) = path.parent() {
                    self.remember_open_dir(parent);
                }
                self.record_recent_path(&path);
                self.gotek_device_path = path.display().to_string();
                self.gotek_pending_confirm = None;
                self.inspector_tab = InspectorTab::Gotek;
                self.schedule_gotek_slot_inspection(Duration::ZERO);
                self.status = format!("Selected Gotek bank image {}", path.display());
            }
            _ if is_supported_design_path(&path) => self.load_source_file(path),
            _ => {
                self.error = Some(format!(
                    "Unsupported file: {} (expected folder, .svg, .json, .shv, .pes, .dst, .vp3, .jef, .exp, or .img)",
                    path.display()
                ));
            }
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        let Some(path) = dropped.into_iter().find_map(|file| file.path) else {
            return;
        };
        self.open_path(path);
    }

    fn show_drop_overlay(&self, ctx: &egui::Context, theme: &StudioTheme) {
        let hovered = ctx.input(|i| i.raw.hovered_files.clone());
        if hovered.is_empty() {
            return;
        }
        let screen = ctx.content_rect();
        egui::Area::new(egui::Id::new("drop_overlay"))
            .order(egui::Order::Foreground)
            .interactable(false)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                ui.set_min_size(screen.size());
                let painter = ui.painter();
                painter.rect_filled(
                    screen,
                    0.0,
                    Color32::from_black_alpha(if theme.dark_mode { 140 } else { 100 }),
                );
                painter.rect_stroke(
                    screen.shrink(14.0),
                    CornerRadius::same(12),
                    Stroke::new(2.5, theme.accent_fill),
                    StrokeKind::Inside,
                );
                ui.centered_and_justified(|ui| {
                    hud_frame(theme, 12, Margin::same(20)).show(ui, |ui| {
                        ui.vertical_centered(|ui| {
                            ui.label(icon_text(icons::FOLDER_OPEN, 28.0).color(theme.accent_text));
                            ui.add_space(6.0);
                            ui.heading("Drop to open");
                            ui.label(
                                egui::RichText::new(
                                    "Supports .svg, .json, .shv, .pes, .dst, .vp3, .jef, .exp, .img, or a disk folder",
                                )
                                .weak(),
                            );
                            let names = hovered
                                .iter()
                                .filter_map(|f| f.path.as_ref())
                                .filter_map(|p| p.file_name())
                                .map(|n| n.to_string_lossy().to_string())
                                .take(3)
                                .collect::<Vec<_>>();
                            if !names.is_empty() {
                                ui.add_space(4.0);
                                ui.label(
                                    egui::RichText::new(names.join(", "))
                                        .monospace()
                                        .color(theme.accent_text),
                                );
                            }
                        });
                    });
                });
            });
    }

    fn poll_workspace_changes(&mut self, ctx: &egui::Context) {
        let has_svg = self.input_path.as_deref().is_some_and(is_svg_path)
            || self.disk_designs.iter().any(|d| is_svg_path(&d.source));
        let poll_interval = if has_svg {
            SVG_WATCH_POLL_INTERVAL
        } else {
            FOLDER_POLL_INTERVAL
        };

        if let Some(root) = self.disk_root.clone() {
            let now = Instant::now();
            if now.duration_since(self.last_folder_poll) < poll_interval {
                ctx.request_repaint_after(
                    poll_interval.saturating_sub(now.duration_since(self.last_folder_poll)),
                );
                return;
            }
            self.last_folder_poll = now;
            ctx.request_repaint_after(poll_interval);

            let auto_reload = self.auto_reload_folder || (has_svg && self.live_watch);
            if self.folder_changed_on_disk && !auto_reload {
                return;
            }
            let current = snapshot_folder_design_files(&root);
            if current != self.folder_snapshot {
                if auto_reload {
                    self.rebuild_current();
                    if self.error.is_none() {
                        self.status = "Folder reloaded".to_owned();
                    }
                } else {
                    self.folder_changed_on_disk = true;
                }
            }
            return;
        }

        if let Some(path) = self.input_path.clone() {
            let now = Instant::now();
            if now.duration_since(self.last_folder_poll) < poll_interval {
                ctx.request_repaint_after(
                    poll_interval.saturating_sub(now.duration_since(self.last_folder_poll)),
                );
                return;
            }
            self.last_folder_poll = now;
            ctx.request_repaint_after(poll_interval);

            let auto_reload = (is_svg_path(&path) && self.live_watch) || self.auto_reload_folder;
            if self.source_changed_on_disk && !auto_reload {
                return;
            }
            let current = snapshot_single_source_files(&path);
            if current != self.source_snapshot {
                if auto_reload {
                    let prev_design = self.design.clone();
                    self.source_snapshot = current;
                    match self.rebuild_from_path(&path) {
                        Ok(()) => {
                            self.error = None;
                            self.source_changed_on_disk = false;
                            self.shv_texture_dirty = true;
                            if let Some(rep) = &self.svg_report {
                                let name = path
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("design.svg");
                                self.status = format!(
                                    "Reloaded {name} · {} stitches",
                                    rep.design.stats().stitches
                                );
                            } else {
                                self.status = "File reloaded".to_owned();
                            }
                        }
                        Err(err) => {
                            // Keep previous preview intact if Inkscape is mid-save or XML has a typo.
                            self.error = Some(err.to_string());
                            if self.design.is_none() {
                                self.design = prev_design;
                            }
                        }
                    }
                } else {
                    self.source_changed_on_disk = true;
                }
            }
        }
    }

    fn handle_keyboard_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            if self.show_shortcuts_window {
                self.show_shortcuts_window = false;
            } else if self.solo_thread.is_some() {
                self.solo_thread = None;
            } else if self.selected_svg_element.is_some() {
                self.selected_svg_element = None;
            }
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Questionmark) || (i.modifiers.shift && i.key_pressed(Key::Slash))) {
            self.show_shortcuts_window = !self.show_shortcuts_window;
            return;
        }
        // Stitcher Undo / Redo (Ctrl+Z / Ctrl+Shift+Z / Ctrl+Y)
        if self.svg_report.is_some() {
            let redo = ctx.input(|i| {
                i.modifiers.command
                    && if i.modifiers.shift {
                        i.key_pressed(Key::Z)
                    } else {
                        i.key_pressed(Key::Y)
                    }
            });
            let undo = ctx.input(|i| {
                i.modifiers.command && !i.modifiers.shift && i.key_pressed(Key::Z)
            });
            if redo {
                self.redo_svg_recipe();
                return;
            }
            if undo {
                self.undo_svg_recipe();
                return;
            }
        }
        let refresh_pressed = (self.disk_root.is_some() || self.input_path.is_some())
            && ctx.input(|i| {
                i.key_pressed(Key::F5) || (i.modifiers.command && i.key_pressed(Key::R))
            });
        if refresh_pressed {
            self.rebuild_current();
            return;
        }
        if !self.disk_designs.is_empty() {
            let slot_keys = [
                Key::Num1,
                Key::Num2,
                Key::Num3,
                Key::Num4,
                Key::Num5,
                Key::Num6,
            ];
            let first = self.viewed_menu_range().start;
            for (offset, key) in slot_keys.into_iter().enumerate() {
                let idx = first + offset;
                if idx < self.disk_designs.len()
                    && ctx.input(|i| i.key_pressed(key) && i.modifiers.is_none())
                {
                    self.select_disk_design(idx);
                    return;
                }
            }
        }
        if self.design.is_some() {
            if ctx.input(|i| i.key_pressed(Key::Space) && i.modifiers.is_none()) {
                self.toggle_stitch_playback();
            }
            if ctx.input(|i| i.key_pressed(Key::Home)) {
                self.set_visible_stitches_manual(0);
            }
            if ctx.input(|i| i.key_pressed(Key::End)) {
                self.set_visible_stitches_manual(self.stitch_steps.len());
            }
            if ctx.input(|i| i.key_pressed(Key::V) && i.modifiers.is_none()) {
                self.embroidery.enabled = !self.embroidery.enabled;
            }
            if ctx.input(|i| i.key_pressed(Key::G) && i.modifiers.is_none()) {
                self.embroidery.enabled = false;
                self.path_view.show_cm_grid = !self.path_view.show_cm_grid;
            }
            if ctx.input(|i| i.key_pressed(Key::J) && i.modifiers.is_none()) {
                if self.embroidery.enabled {
                    self.embroidery.toggle_travel();
                } else {
                    self.path_view.show_jumps = !self.path_view.show_jumps;
                }
            }
            if ctx.input(|i| i.key_pressed(Key::U) && i.modifiers.is_none()) {
                self.path_view.show_guides = !self.path_view.show_guides;
            }
            if ctx.input(|i| i.key_pressed(Key::H) && i.modifiers.is_none()) {
                self.embroidery.enabled = false;
                self.path_view.color_mode = self.path_view.color_mode.next();
            }
            if ctx.input(|i| i.key_pressed(Key::F) && i.modifiers.is_none()) {
                if self.embroidery.enabled {
                    self.embroidery.fit();
                } else {
                    self.path_view.fit();
                }
            }
            if !self.embroidery.enabled {
                if ctx.input(|i| i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals)) {
                    self.path_view.zoom = (self.path_view.zoom * 1.25).clamp(0.1, 20.0);
                }
                if ctx.input(|i| i.key_pressed(Key::Minus)) {
                    self.path_view.zoom = (self.path_view.zoom / 1.25).clamp(0.1, 20.0);
                }
            }
            let step_mag = if ctx.input(|i| i.modifiers.shift) {
                10isize
            } else {
                1isize
            };
            if ctx.input(|i| i.key_pressed(Key::ArrowLeft)) {
                self.step_visible_stitches(-step_mag);
            }
            if ctx.input(|i| i.key_pressed(Key::ArrowRight)) {
                self.step_visible_stitches(step_mag);
            }
            if ctx.input(|i| i.key_pressed(Key::OpenBracket) && i.modifiers.is_none()) {
                self.jump_to_adjacent_stop(-1);
            }
            if ctx.input(|i| i.key_pressed(Key::CloseBracket) && i.modifiers.is_none()) {
                self.jump_to_adjacent_stop(1);
            }
        }
    }

    fn set_visible_stitches_manual(&mut self, target: usize) {
        let total = self.stitch_steps.len();
        self.visible_stitches = target.min(total);
        self.play_stitch_cursor = self.visible_stitches as f64;
        self.stitch_scrub_pct = if total > 0 {
            100.0 * self.visible_stitches as f64 / total as f64
        } else {
            100.0
        };
        self.stitch_playing = false;
        self.last_play_tick = None;
    }

    fn step_visible_stitches(&mut self, delta: isize) {
        let total = self.stitch_steps.len() as isize;
        let next = (self.visible_stitches as isize + delta).clamp(0, total) as usize;
        self.set_visible_stitches_manual(next);
    }

    fn jump_to_adjacent_stop(&mut self, dir: isize) {
        let boundaries = color_stop_boundaries(&self.stitch_steps);
        if boundaries.is_empty() {
            return;
        }
        let target = if dir < 0 {
            boundaries
                .iter()
                .rev()
                .find(|b| b.start_step < self.visible_stitches)
                .map_or(0, |b| b.start_step)
        } else {
            boundaries
                .iter()
                .find(|b| b.start_step > self.visible_stitches)
                .map_or(self.stitch_steps.len(), |b| b.start_step)
        };
        self.set_visible_stitches_manual(target);
    }

    fn toggle_stitch_playback(&mut self) {
        if self.stitch_playing {
            self.stitch_playing = false;
            self.last_play_tick = None;
        } else {
            let total = self.stitch_steps.len();
            if total == 0 {
                return;
            }
            if self.visible_stitches >= total {
                self.visible_stitches = 0;
            }
            self.play_stitch_cursor = self.visible_stitches as f64;
            self.stitch_scrub_pct = 100.0 * self.visible_stitches as f64 / total as f64;
            self.stitch_playing = true;
            self.last_play_tick = Some(Instant::now());
        }
    }

    fn advance_stitch_playback(&mut self, ctx: &egui::Context) {
        if !self.stitch_playing || self.design.is_none() {
            return;
        }
        let total = self.stitch_steps.len();
        if total == 0 {
            self.stitch_playing = false;
            return;
        }
        let now = Instant::now();
        let dt = self
            .last_play_tick
            .map(|prev| now.duration_since(prev).as_secs_f64())
            .unwrap_or(0.016)
            .min(0.1);
        self.last_play_tick = Some(now);
        let prev_visible = self.visible_stitches;
        let rate = self.playback_speed.stitches_per_second(total);
        self.play_stitch_cursor = (self.play_stitch_cursor + dt * rate).min(total as f64);
        let mut next_visible = (self.play_stitch_cursor.round() as usize).min(total);

        if self.pause_on_stop && next_visible > prev_visible && let Some(canvas) = &self.canvas {
            if let Some(boundary) = canvas
                .boundaries
                .iter()
                .find(|b| b.start_step > prev_visible && b.start_step <= next_visible)
            {
                next_visible = boundary.start_step;
                self.play_stitch_cursor = next_visible as f64;
                self.visible_stitches = next_visible;
                self.stitch_scrub_pct = 100.0 * next_visible as f64 / total as f64;
                self.stitch_playing = false;
                self.last_play_tick = None;
                self.status = format!("Paused at Color Stop #{}", boundary.stop_index + 1);
                return;
            }
        }

        self.visible_stitches = next_visible;
        self.stitch_scrub_pct = 100.0 * self.visible_stitches as f64 / total as f64;
        if self.visible_stitches >= total {
            self.stitch_playing = false;
            self.last_play_tick = None;
        } else {
            ctx.request_repaint();
        }
    }

    fn show_top_bar(&mut self, ui: &mut egui::Ui, theme: &StudioTheme) {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("Designer 1")
                    .strong()
                    .color(theme.accent_text),
            );
            ui.separator();

            ui.menu_button("Open…", |ui| {
                if ui.button("Open SVG Design…").clicked() {
                    ui.close();
                    self.pick_and_load_svg();
                }
                if ui.button("New Embroidery Text SVG…").clicked() {
                    ui.close();
                    self.create_starter_text_svg();
                }
                ui.separator();
                if ui.button("Open Disk Folder…").clicked() {
                    ui.close();
                    self.pick_and_load_folder();
                }
                if ui
                    .button("Open Embroidery File (PES/DST/VP3/JEF/EXP)…")
                    .clicked()
                {
                    ui.close();
                    self.pick_and_load_design_file();
                }
                if ui.button("Open JSON File…").clicked() {
                    ui.close();
                    self.pick_and_load_json();
                }
                if ui.button("Open SHV File…").clicked() {
                    ui.close();
                    self.pick_and_load_shv();
                }
                ui.separator();
                if ui.button("Open Gotek Bank Image…").clicked() {
                    ui.close();
                    self.pick_gotek_device_file();
                    self.inspector_tab = InspectorTab::Gotek;
                }
                if !self.recent_paths.is_empty() {
                    ui.separator();
                    ui.menu_button("Open Recent", |ui| {
                        let recent = self.recent_paths.clone();
                        for path in recent {
                            let label = recent_path_label(&path);
                            if ui
                                .button(label)
                                .on_hover_text(path.display().to_string())
                                .clicked()
                            {
                                ui.close();
                                self.open_path(path);
                            }
                        }
                        ui.separator();
                        if ui.button("Clear Recent").clicked() {
                            self.recent_paths.clear();
                            self.save_settings();
                            ui.close();
                        }
                    });
                }
                if self.design.is_some() || self.disk_root.is_some() {
                    ui.separator();
                    if ui.button("Close Workspace").clicked() {
                        ui.close();
                        self.close_workspace();
                    }
                }
            });

            if self.stashed_folder.is_some() {
                let back_btn = egui::Button::new(
                    egui::RichText::new(format!("{} Return to Folder", icons::ARROW_LEFT))
                        .strong()
                        .color(theme.accent_text),
                )
                .stroke(Stroke::new(1.0, theme.accent_fill));
                if ui
                    .add(back_btn)
                    .on_hover_text("Return to your stashed local disk folder")
                    .clicked()
                {
                    self.restore_stashed_folder();
                }
            }

            let any_changed = self.folder_changed_on_disk || self.source_changed_on_disk;
            let reload_label = if self.disk_root.is_some() {
                "Reload Folder"
            } else {
                "Reload"
            };
            let reload_btn = if any_changed {
                egui::Button::new(
                    egui::RichText::new(format!("{} Reload • Changed", icons::ARROWS_CLOCKWISE))
                        .strong()
                        .color(theme.accent_text),
                )
                .stroke(Stroke::new(1.0, theme.accent_fill))
            } else {
                egui::Button::new(reload_label)
            };
            if ui
                .add_enabled(
                    self.disk_root.is_some() || self.input_path.is_some(),
                    reload_btn,
                )
                .on_hover_text("Reload the active SVG/JSON file or disk folder (F5 / Ctrl+R)")
                .clicked()
            {
                self.rebuild_current();
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .button(icon_text(icons::QUESTION, TOOLBAR_ICON_SIZE))
                    .on_hover_text("Keyboard shortcuts")
                    .clicked()
                {
                    self.show_shortcuts_window = !self.show_shortcuts_window;
                }

                ui.menu_button("Settings", |ui| {
                    ui.label("Interface density");
                    for density in Density::ALL {
                        if ui
                            .selectable_value(&mut self.density, density, density.label())
                            .changed()
                        {
                            self.apply_visuals(ui.ctx());
                            self.save_settings();
                            ui.close();
                        }
                    }
                    ui.separator();
                    if ui
                        .checkbox(&mut self.live_watch, "Auto-reload SVG")
                        .on_hover_text("Update stitches when the SVG or its settings change")
                        .changed()
                    {
                        self.save_settings();
                    }
                    if ui
                        .checkbox(&mut self.auto_reload_folder, "Auto-reload folder")
                        .on_hover_text("Automatically rebuild when files in the open folder change")
                        .changed()
                    {
                        self.save_settings();
                    }
                    if ui.checkbox(&mut self.dark_mode, "Dark mode").changed() {
                        self.apply_visuals(ui.ctx());
                        self.save_settings();
                    }
                    ui.separator();
                    self.show_update_section(ui);
                });

                let write_label =
                    format!("Write Slot {:03} {}", self.gotek_slot, icons::ARROW_RIGHT);
                let write_ready = if self.inspector_tab == InspectorTab::Gotek {
                    self.can_write_gotek_slot()
                } else {
                    self.gotek_write_job.is_none()
                };
                let write_btn = egui::Button::new(
                    egui::RichText::new(write_label)
                        .strong()
                        .color(theme.cta_text),
                )
                .fill(theme.accent_fill);
                let write_resp = ui.add_enabled(write_ready, write_btn).on_hover_text(
                    if self.inspector_tab == InspectorTab::Gotek {
                        "Write and verify the selected Gotek slot"
                    } else {
                        "Open the Gotek inspector tab for this slot"
                    },
                );
                if write_resp.clicked() {
                    if self.inspector_tab != InspectorTab::Gotek {
                        self.inspector_tab = InspectorTab::Gotek;
                    } else {
                        self.request_gotek_write();
                    }
                }

                ui.menu_button(format!("Export {}", icons::CARET_DOWN), |ui| {
                    if ui
                        .add_enabled(
                            self.disk_root.is_some() && !self.disk_designs.is_empty(),
                            egui::Button::new("Export Disk Folder (PHV/MHV)"),
                        )
                        .clicked()
                    {
                        ui.close();
                        self.export_disk();
                    }
                    if ui
                        .add_enabled(
                            self.shv_bytes.is_some(),
                            egui::Button::new(format!(
                                "Export Single .SHV ({})…",
                                self.default_shv_export_filename()
                            )),
                        )
                        .clicked()
                    {
                        ui.close();
                        self.export_shv();
                    }
                    ui.separator();
                    if ui
                        .add_enabled(
                            self.design.is_some(),
                            egui::Button::new("Export Tajima .DST…"),
                        )
                        .clicked()
                    {
                        ui.close();
                        self.export_external_format(EmbroideryFormat::Dst);
                    }
                    if ui
                        .add_enabled(
                            self.design.is_some(),
                            egui::Button::new("Export Brother .PES…"),
                        )
                        .clicked()
                    {
                        ui.close();
                        self.export_external_format(EmbroideryFormat::Pes);
                    }
                    if ui
                        .add_enabled(
                            self.design.is_some(),
                            egui::Button::new("Export Ink/Stitch .JSON…"),
                        )
                        .clicked()
                    {
                        ui.close();
                        self.export_external_format(EmbroideryFormat::Json);
                    }
                    ui.separator();
                    if ui
                        .add_enabled(
                            self.design.is_some(),
                            egui::Button::new("Export 3D Studio Render (.png)…"),
                        )
                        .clicked()
                    {
                        ui.close();
                        self.export_3d_png();
                    }
                    if ui
                        .add_enabled(
                            self.design.is_some(),
                            egui::Button::new("Export Multi-Color SVG Preview…"),
                        )
                        .clicked()
                    {
                        ui.close();
                        self.export_svg();
                    }
                    if ui
                        .add_enabled(
                            self.design.is_some(),
                            egui::Button::new("Export Operator Sew-Out Sheet (.svg)…"),
                        )
                        .clicked()
                    {
                        ui.close();
                        self.export_sew_sheet();
                    }
                });
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let source = self.source_breadcrumb();
                    if !source.is_empty() {
                        ui.add(egui::Label::new(source).selectable(true).truncate());
                    }
                });
            });
        });
    }

    /// Menu (`1..=4`) holding the selected design; the LCD grid shows this menu.
    fn viewed_menu(&self) -> u8 {
        (self.selected_disk_index.unwrap_or(0) / MAX_MENU_DESIGNS) as u8 + 1
    }

    /// Indices into `disk_designs` shown by [`Self::viewed_menu`].
    fn viewed_menu_range(&self) -> std::ops::Range<usize> {
        self.menu_range(self.viewed_menu())
    }

    fn menu_range(&self, menu: u8) -> std::ops::Range<usize> {
        let len = self.disk_designs.len();
        let start = (usize::from(menu) - 1) * MAX_MENU_DESIGNS;
        start.min(len)..(start + MAX_MENU_DESIGNS).min(len)
    }

    /// Designs the current Gotek scope writes. A folder that fits one menu can go to any menu;
    /// a larger folder sends each menu its own six designs.
    fn gotek_scope_designs(&self) -> &[DiskDesignInput] {
        match self.gotek_export_mode.menu_index() {
            Some(menu) if self.disk_designs.len() > MAX_MENU_DESIGNS => {
                &self.disk_designs[self.menu_range(menu)]
            }
            _ => &self.disk_designs,
        }
    }

    /// On-disk name of a design, following the Gotek scope when the folder fits one menu.
    fn disk_design_code(&self, item: &DiskDesignInput) -> String {
        let menu = self
            .gotek_export_mode
            .menu_index()
            .filter(|_| self.disk_designs.len() <= MAX_MENU_DESIGNS)
            .unwrap_or_else(|| item.menu_index());
        format!("DES{menu:02}_{:02}", item.menu_slot())
    }

    fn source_breadcrumb(&self) -> String {
        if let Some((slot, path)) = &self.gotek_preview_source {
            let file = Path::new(path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(path);
            return format!("Slot {slot:03} · {file}");
        }
        if let Some(root) = &self.disk_root {
            let folder = root
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_owned)
                .unwrap_or_else(|| root.display().to_string());
            return format!("{folder} · {}/{MAX_DISK_DESIGNS}", self.disk_designs.len());
        }
        if let Some(path) = &self.input_path {
            let file = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("design");
            return if is_svg_path(path) {
                if self.live_watch {
                    format!("{file} · SVG Live")
                } else {
                    format!("{file} · SVG")
                }
            } else {
                let tag = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_uppercase())
                    .unwrap_or_else(|| "JSON".to_owned());
                format!("{file} · {tag}")
            };
        }
        if let Some(path) = &self.loaded_shv_path {
            let file = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("design.shv");
            return format!("{file} · SHV");
        }
        String::new()
    }

    fn show_status_bar(&mut self, ui: &mut egui::Ui, theme: &StudioTheme) {
        egui::Sides::new().shrink_left().show(
            ui,
            |ui| {
                let (badge_icon, badge_label, badge_color) = if self.error.is_some() {
                    (icons::X_CIRCLE, "Error", theme.error_fg)
                } else if self.gotek_write_job.is_some() {
                    (icons::ARROWS_CLOCKWISE, "Writing", theme.info_fg)
                } else if self.gotek_pending_confirm.is_some() {
                    (icons::WARNING, "Confirm", theme.warn_fg)
                } else if self.report.is_some() {
                    (icons::CHECK_CIRCLE, "Validated", theme.success_fg)
                } else {
                    (icons::CIRCLE, "Ready", ui.visuals().weak_text_color())
                };
                ui.colored_label(
                    badge_color,
                    egui::RichText::new(format!("{badge_icon} {badge_label}")).strong(),
                );
                if self.error.is_some() || !self.status.is_empty() {
                    ui.separator();
                }

                if let Some(err) = self.error.clone() {
                    if ui.small_button("Dismiss").clicked() {
                        self.error = None;
                    }
                    ui.add(
                        egui::Label::new(egui::RichText::new(&err).color(theme.error_fg))
                            .selectable(true)
                            .truncate(),
                    )
                    .on_hover_ui(|ui| {
                        ui.add(egui::Label::new(err).selectable(true));
                    });
                } else if !self.status.is_empty() {
                    ui.add(egui::Label::new(&self.status).truncate())
                        .on_hover_ui(|ui| {
                            ui.add(egui::Label::new(&self.status).selectable(true));
                        });
                }
            },
            |ui| {
                if let Some((x, y)) = self.canvas_hover_mm {
                    let density_val = self
                        .canvas
                        .as_ref()
                        .map(|c| c.density.density_at_mm(x as f64, y as f64))
                        .unwrap_or(0);
                    if density_val > 0 {
                        let color = if density_val >= DENSITY_WARNING_PER_MM2 {
                            theme.warn_fg
                        } else {
                            ui.visuals().text_color()
                        };
                        ui.colored_label(
                            color,
                            egui::RichText::new(format!(
                                "X {x:+6.1}, Y {y:+6.1} mm · {density_val}/mm²"
                            ))
                            .monospace(),
                        );
                    } else {
                        ui.monospace(format!("X {x:+6.1}, Y {y:+6.1} mm"));
                    }
                }
            },
        );
    }

    fn show_shortcuts_popup(&mut self, ctx: &egui::Context) {
        if !self.show_shortcuts_window {
            return;
        }
        egui::Window::new("Keyboard & Mouse Shortcuts")
            .open(&mut self.show_shortcuts_window)
            .order(egui::Order::Foreground)
            .resizable(false)
            .collapsible(false)
            .show(ctx, |ui| {
                egui::Grid::new("shortcuts_grid")
                    .num_columns(2)
                    .spacing([16.0, 6.0])
                    .show(ui, |ui| {
                        let rows = [
                            ("1 – 6", "Select slot 1–6 in the current menu (Folder mode)"),
                            ("Space", "Play / pause stitch simulation"),
                            ("Home / End", "Jump to stitch 0 / final stitch"),
                            ("← / →", "Step -1 / +1 machine stitch (Shift: ±10)"),
                            ("[ / ]", "Jump to previous / next color stop"),
                            ("V", "Switch between 2D and 3D"),
                            ("G", "Toggle 1 cm grid in 2D"),
                            ("J", "Toggle jump lines in 2D or loose jump thread in 3D"),
                            ("U", "Toggle placement guides"),
                            ("H", "Cycle color mode (RGB / 4bpp / Length / Density)"),
                            ("F / + / -", "Fit design or zoom in/out in 2D"),
                            ("Ctrl+Z / Shift+Z", "Undo / redo SVG stitcher recipe edits"),
                            ("Esc", "Clear solo stop, element selection, or close popup"),
                            ("?", "Toggle this shortcuts window"),
                            ("F5 / Ctrl+R", "Reload active design or disk folder"),
                            ("Drag", "Pan in 2D or rotate and tilt in 3D"),
                            ("Right / Shift drag", "Pan in 3D"),
                            ("Click canvas", "Select SVG element on canvas"),
                            ("Scroll", "Cursor-centered zoom"),
                            ("Drop file", "Load .svg, .json, .shv, .pes, .dst, .vp3, .jef, .exp, .img, or folder"),
                        ];
                        for (key, desc) in rows {
                            ui.monospace(key);
                            ui.label(desc);
                            ui.end_row();
                        }
                    });
            });
    }

    fn show_inspector(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, theme: &StudioTheme) {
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

    fn show_design_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, theme: &StudioTheme) {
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

    fn show_machine_lcd_card(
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

    fn draw_interactive_mhv_lcd(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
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

    fn draw_interactive_phv_lcd(&mut self, ui: &mut egui::Ui) {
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

    fn draw_shv_thumb_lcd(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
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

    fn show_design_identity_and_threads_card(&mut self, ui: &mut egui::Ui, theme: &StudioTheme) {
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
                    ui.horizontal(|ui| {
                        let spool_match = match_thread(rgb, self.thread_brand);
                        let solo_resp = ui
                            .horizontal(|ui| {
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
                                ui.add(egui::Label::new(name_text).truncate());
                            })
                            .response
                            .interact(Sense::click())
                            .on_hover_cursor(CursorIcon::PointingHand);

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
                        let solo_resp = solo_resp.on_hover_text(format!(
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
                        ));
                        if solo_resp.clicked() {
                            self.solo_thread = if is_solo { None } else { Some(idx) };
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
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
                        });
                    });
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

    fn show_preflight_card(&mut self, ui: &mut egui::Ui, theme: &StudioTheme) {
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

    fn show_adjust_and_format_disclosure(&mut self, ui: &mut egui::Ui) {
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

    fn show_shv_readback_disclosure(&mut self, ui: &mut egui::Ui) {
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

    fn active_svg_path(&self) -> Option<PathBuf> {
        if let Some(idx) = self.selected_disk_index
            && let Some(item) = self.disk_designs.get(idx)
            && is_svg_path(&item.source)
        {
            return Some(item.source.clone());
        }
        self.input_path.clone().filter(|p| is_svg_path(p))
    }

    fn apply_svg_recipe_edit(&mut self, next_recipe: SvgStitchRecipe) {
        self.apply_svg_recipe_edit_inner(next_recipe, true);
    }

    fn undo_svg_recipe(&mut self) {
        let Some(current) = self.svg_report.as_ref().map(|r| r.recipe.clone()) else {
            return;
        };
        if let Some(prev) = self.recipe_undo.undo(current) {
            self.apply_svg_recipe_edit_inner(prev, false);
            self.status = "Undid last stitcher edit".to_owned();
        }
    }

    fn redo_svg_recipe(&mut self) {
        let Some(current) = self.svg_report.as_ref().map(|r| r.recipe.clone()) else {
            return;
        };
        if let Some(next) = self.recipe_undo.redo(current) {
            self.apply_svg_recipe_edit_inner(next, false);
            self.status = "Redid stitcher edit".to_owned();
        }
    }

    fn apply_svg_recipe_edit_inner(&mut self, mut next_recipe: SvgStitchRecipe, record_undo: bool) {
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

    fn scrub_to_svg_element(&mut self, el: &SvgElementSummary) {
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

    fn add_standalone_lettering_block(&mut self) {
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

    fn show_stitcher_tab(&mut self, ui: &mut egui::Ui, theme: &StudioTheme) {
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

    fn show_stitcher_live_card(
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

    fn show_stitcher_elements_card(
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

    fn show_stitcher_params_card(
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

    fn show_gotek_tab(&mut self, ui: &mut egui::Ui, theme: &StudioTheme) {
        if let Some(warning) = &self.gotek_discovery_warning {
            ui.add(
                egui::Label::new(egui::RichText::new(warning).color(theme.warn_fg))
                    .selectable(true),
            );
        }
        let mut inspect_delay = None;
        let mut selected_slot = None;
        let mut force_inspect = false;
        let mut start_empty_scan = false;
        let mut cancel_empty_scan = false;

        card_frame(theme).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Device / Bank");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Browse…").clicked() {
                        self.pick_gotek_device_file();
                    }
                    if ui
                        .small_button(icon_text(icons::ARROWS_CLOCKWISE, COMPACT_ICON_SIZE))
                        .on_hover_text("Refresh Gotek devices")
                        .clicked()
                    {
                        self.refresh_gotek_devices();
                    }
                });
            });
            ui.add_space(4.0);

            if self.gotek_devices.is_empty() {
                ui.label(egui::RichText::new("No initialized Gotek USB devices detected.").weak());
            } else {
                let selected = self
                    .gotek_devices
                    .iter()
                    .find(|candidate| {
                        gotek_device_paths_match(
                            &candidate.path,
                            Path::new(self.gotek_device_path.trim()),
                        )
                    })
                    .map(|candidate| candidate.label.clone())
                    .unwrap_or_else(|| "Select device…".to_owned());
                egui::ComboBox::from_id_salt("gotek_device")
                    .width(ui.available_width())
                    .selected_text(selected)
                    .show_ui(ui, |ui| {
                        for candidate in self.gotek_devices.clone() {
                            if ui
                                .selectable_label(
                                    gotek_device_paths_match(
                                        &candidate.path,
                                        Path::new(self.gotek_device_path.trim()),
                                    ),
                                    &candidate.label,
                                )
                                .clicked()
                            {
                                self.gotek_device_path = candidate.path.display().to_string();
                                inspect_delay = Some(GOTEK_INSPECTION_DEBOUNCE);
                            }
                        }
                    });
            }

            let response = ui.add(
                egui::TextEdit::singleline(&mut self.gotek_device_path)
                    .desired_width(f32::INFINITY)
                    .hint_text("/dev/sdX, \\\\.\\PhysicalDriveN, or bank.img"),
            );
            if response.changed() {
                inspect_delay = Some(GOTEK_INSPECTION_DEBOUNCE);
            } else if response.lost_focus() {
                inspect_delay = Some(Duration::ZERO);
            }
        });

        ui.add_space(6.0);
        let slot_limit = self.gotek_slot_limit();
        card_frame(theme).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong("Slot");
                if ui
                    .add_enabled(
                        self.gotek_slot > 0,
                        egui::Button::new(icon_text(icons::CARET_LEFT, COMPACT_ICON_SIZE)),
                    )
                    .on_hover_text("Previous slot")
                    .clicked()
                {
                    selected_slot = Some(self.gotek_slot - 1);
                }
                if ui
                    .add(
                        egui::DragValue::new(&mut self.gotek_slot)
                            .range(0..=slot_limit.saturating_sub(1)),
                    )
                    .changed()
                {
                    inspect_delay = Some(GOTEK_INSPECTION_DEBOUNCE);
                }
                if ui
                    .add_enabled(
                        self.gotek_slot + 1 < slot_limit,
                        egui::Button::new(icon_text(icons::CARET_RIGHT, COMPACT_ICON_SIZE)),
                    )
                    .on_hover_text("Next slot")
                    .clicked()
                {
                    selected_slot = Some(self.gotek_slot + 1);
                }
                if ui
                    .small_button(icon_text(icons::ARROWS_CLOCKWISE, COMPACT_ICON_SIZE))
                    .on_hover_text("Refresh slot")
                    .clicked()
                {
                    force_inspect = true;
                }
                if let Some(scan) = &self.gotek_empty_scan {
                    if ui.small_button("Stop").clicked() {
                        cancel_empty_scan = true;
                    }
                    ui.label(egui::RichText::new(format!("{}…", scan.checked)).weak());
                } else if ui
                    .small_button(format!("Next Empty {}", icons::SKIP_FORWARD))
                    .on_hover_text("Find the next unformatted, non-Designer, or design-free slot.")
                    .clicked()
                {
                    start_empty_scan = true;
                }
            });

            // Hardware-style 8-slot page minimap (4 x 2 mini-cards)
            if let Some(device) = self.current_gotek_device() {
                ui.add_space(6.0);
                let page_start = (self.gotek_slot / 8) * 8;
                let page_end = (page_start + 8).min(slot_limit);
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "Slots {:03}–{:03}",
                            page_start,
                            page_end.saturating_sub(1)
                        ))
                        .monospace()
                        .weak(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let has_next_page = page_start + 8 < slot_limit;
                        if ui
                            .add_enabled(
                                has_next_page,
                                egui::Button::new(icon_text(
                                    icons::CARET_DOUBLE_RIGHT,
                                    COMPACT_ICON_SIZE,
                                )),
                            )
                            .on_hover_text("Next 8 slots")
                            .clicked()
                        {
                            selected_slot =
                                Some((page_start + 8).min(slot_limit.saturating_sub(1)));
                        }
                        if ui
                            .add_enabled(
                                page_start >= 8,
                                egui::Button::new(icon_text(
                                    icons::CARET_DOUBLE_LEFT,
                                    COMPACT_ICON_SIZE,
                                )),
                            )
                            .on_hover_text("Previous 8 slots")
                            .clicked()
                        {
                            selected_slot = Some(page_start.saturating_sub(8));
                        }
                    });
                });
                ui.add_space(4.0);

                for row in 0..2u16 {
                    let row_start = page_start + row * 4;
                    if row_start >= page_end {
                        break;
                    }
                    ui.columns(4, |cols| {
                        for col in 0..4usize {
                            let slot = row_start + col as u16;
                            if slot >= page_end {
                                continue;
                            }
                            let is_sel = slot == self.gotek_slot;
                            let cached = self.gotek_slot_cache.get(&(device.clone(), slot));
                            let status_color = match cached {
                                Some(ins) if ins.designer1_disk && !ins.design_names.is_empty() => {
                                    Some(theme.success_fg)
                                }
                                Some(ins) if ins.valid_fat12_1440 => Some(theme.warn_fg),
                                Some(_) => Some(Color32::from_gray(120)),
                                None => None,
                            };
                            let fill = if is_sel {
                                theme.elevated_segment_fill
                            } else {
                                theme.recessed_fill
                            };
                            let stroke = if is_sel {
                                Stroke::new(1.5, theme.accent_fill)
                            } else {
                                Stroke::new(1.0, theme.card_stroke)
                            };
                            let card_resp = cols[col]
                                .vertical_centered(|ui| {
                                    egui::Frame::NONE
                                        .fill(fill)
                                        .stroke(stroke)
                                        .corner_radius(5.0)
                                        .inner_margin(Margin::symmetric(4, 4))
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.vertical_centered(|ui| {
                                                let mut txt =
                                                    egui::RichText::new(format!("{slot:03}"))
                                                        .monospace();
                                                if is_sel {
                                                    txt = txt.strong().color(theme.accent_text);
                                                }
                                                ui.label(txt);
                                            });
                                        })
                                        .response
                                })
                                .inner
                                .interact(Sense::click())
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text(match cached {
                                    Some(ins) if ins.designer1_disk => format!(
                                        "Slot {slot:03}: {}",
                                        design_count(ins.design_names.len())
                                    ),
                                    Some(ins) if ins.valid_fat12_1440 => {
                                        format!("Slot {slot:03}: FAT12 (non-Designer 1)")
                                    }
                                    Some(_) => format!("Slot {slot:03}: Empty / unformatted"),
                                    None => format!("Slot {slot:03}: Not inspected"),
                                });
                            if let Some(col_bar) = status_color {
                                let bar = Rect::from_min_max(
                                    Pos2::new(
                                        card_resp.rect.left() + 4.0,
                                        card_resp.rect.bottom() - 3.5,
                                    ),
                                    Pos2::new(
                                        card_resp.rect.right() - 4.0,
                                        card_resp.rect.bottom() - 1.0,
                                    ),
                                );
                                cols[col].painter().rect_filled(bar, 1.5, col_bar);
                            }
                            if card_resp.clicked() {
                                selected_slot = Some(slot);
                            }
                        }
                    });
                    if row == 0 {
                        ui.add_space(4.0);
                    }
                }
            }
        });

        if let Some(slot) = selected_slot {
            self.gotek_pending_confirm = None;
            self.select_gotek_slot(slot, GOTEK_INSPECTION_DEBOUNCE);
        } else if force_inspect {
            self.gotek_pending_confirm = None;
            self.force_gotek_slot_inspection();
        } else if let Some(delay) = inspect_delay {
            self.gotek_pending_confirm = None;
            self.schedule_gotek_slot_inspection(delay);
        }
        if cancel_empty_scan {
            self.cancel_gotek_empty_scan();
        } else if start_empty_scan {
            self.gotek_pending_confirm = None;
            self.start_gotek_empty_scan();
        }

        if self.disk_root.is_some() {
            ui.add_space(6.0);
            card_frame(theme).show(ui, |ui| {
                ui.strong("Upload Scope");
                ui.add_space(4.0);
                let scopes = GotekExportMode::ALL
                    .into_iter()
                    .map(|mode| (mode, mode.short_label()))
                    .collect::<Vec<_>>();
                if segmented_control(
                    ui,
                    theme,
                    "gotek_upload_scope",
                    &mut self.gotek_export_mode,
                    &scopes,
                ) {
                    self.gotek_pending_confirm = None;
                }
                ui.add_space(4.0);
                if let Some(menu_index) = self.gotek_export_mode.menu_index() {
                    if self.disk_designs.len() <= MAX_MENU_DESIGNS {
                        ui.label(format!("Replace Menu {menu_index} only"));
                    } else if self.gotek_scope_designs().is_empty() {
                        ui.label(format!("This folder has no designs for Menu {menu_index}"));
                    } else {
                        ui.label(format!(
                            "Replace Menu {menu_index} only, with this folder's Menu {menu_index} designs"
                        ));
                    }
                } else {
                    ui.label("Replace all menus and files in this slot");
                }
            });
        } else if self.design.is_some() {
            ui.add_space(6.0);
            card_frame(theme).show(ui, |ui| {
                ui.strong("Single-Design Upload");
                ui.add_space(3.0);
                ui.label(
                    egui::RichText::new(
                        "Writes the active design into Menu 1, Slot 1 of the selected Gotek slot.",
                    )
                    .small()
                    .weak(),
                );
            });
        }

        ui.add_space(6.0);
        self.show_gotek_slot_info(ui, theme);

        if self.disk_root.is_some() || self.design.is_some() {
            ui.add_space(6.0);
            self.show_gotek_write_controls(ui);
        }
    }

    fn show_gotek_write_controls(&mut self, ui: &mut egui::Ui) {
        if let Some(job) = &self.gotek_write_job {
            egui::Frame::group(ui.style())
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "Writing Slot {:03}: {}",
                            job.slot, job.message
                        ))
                        .strong(),
                    );
                    ui.add(egui::ProgressBar::new(job.fraction).show_percentage());
                });
            return;
        }

        if let Some(confirm) = self.gotek_pending_confirm.clone() {
            egui::Frame::NONE
                .fill(Color32::from_rgba_unmultiplied(234, 179, 8, 28))
                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(234, 179, 8)))
                .corner_radius(6.0)
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        format!(
                            "Slot {:03} ({}) on {}: {}",
                            confirm.slot,
                            confirm.mode.short_label(),
                            confirm.device.display(),
                            confirm.warning
                        ),
                    );
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let btn = egui::Button::new(
                            egui::RichText::new("Confirm Overwrite")
                                .strong()
                                .color(Color32::from_rgb(20, 20, 20)),
                        )
                        .fill(Color32::from_rgb(230, 168, 40));
                        if ui.add(btn).clicked() {
                            self.gotek_pending_confirm = None;
                            self.start_gotek_write_job_for(
                                confirm.device,
                                confirm.slot,
                                confirm.mode,
                            );
                        }
                        if ui.button("Cancel").clicked() {
                            self.gotek_pending_confirm = None;
                            self.status = "Gotek slot write canceled.".to_owned();
                        }
                    });
                });
            return;
        }

        let ready = self.can_write_gotek_slot();
        let label = format!("Write & Verify Slot {:03}", self.gotek_slot);
        let btn = egui::Button::new(
            egui::RichText::new(label)
                .strong()
                .color(Color32::from_rgb(20, 20, 20)),
        )
        .fill(Color32::from_rgb(230, 168, 40))
        .min_size(Vec2::new(ui.available_width(), 28.0));
        let resp = ui.add_enabled(ready, btn).on_hover_text(if ready {
            "Write and verify the selected slot"
        } else {
            "Select a device and wait for the slot to load"
        });
        if resp.clicked() {
            self.request_gotek_write();
        }
    }

    fn show_central_canvas(&mut self, ui: &mut egui::Ui, theme: &StudioTheme) {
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

    fn active_slot_badge(&self) -> String {
        if let Some((slot, _)) = &self.gotek_preview_source {
            return format!("SLOT {slot:03}");
        }
        if let Some(idx) = self.selected_disk_index
            && let Some(item) = self.disk_designs.get(idx)
        {
            return self.disk_design_code(item);
        }
        if self.loaded_shv_path.is_some() {
            return "SHV".to_owned();
        }
        if let Some(path) = &self.input_path
            && let Some(ext) = path.extension().and_then(|e| e.to_str())
        {
            return ext.to_ascii_uppercase();
        }
        "JSON".to_owned()
    }

    fn pick_and_load_design_file(&mut self) {
        let mut exts: Vec<String> = Vec::with_capacity(ALL_SUPPORTED_EXTENSIONS.len() * 2);
        for ext in ALL_SUPPORTED_EXTENSIONS {
            exts.push((*ext).to_owned());
            exts.push(ext.to_ascii_uppercase());
        }
        let ext_refs: Vec<&str> = exts.iter().map(String::as_str).collect();
        if let Some(path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .add_filter("Embroidery Designs", &ext_refs)
            .pick_file()
        {
            self.open_path(path);
        }
    }

    fn pick_and_load_svg(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .add_filter("Inkscape / SVG", &["svg", "SVG"])
            .pick_file()
        {
            self.load_source_file(path);
        }
    }

    fn create_starter_text_svg(&mut self) {
        let Some(mut path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .add_filter("SVG Design", &["svg"])
            .set_file_name("lettering.svg")
            .save_file()
        else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("svg");
        }
        self.create_starter_text_svg_at(path);
    }

    fn create_starter_text_svg_at(&mut self, path: PathBuf) {
        let starter_svg = r##"<?xml version="1.0" encoding="UTF-8" standalone="no"?>
<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="100mm" viewBox="0 0 100 100">
  <text id="title_1" x="50" y="54" font-size="16" text-anchor="middle" fill="#0e5fbb">DESIGNER 1</text>
</svg>
"##;
        if let Err(err) = fs::write(&path, starter_svg) {
            self.error = Some(format!("Failed to write {}: {err}", path.display()));
            return;
        }
        self.load_source_file(path);
        if self.svg_report.is_some() {
            self.selected_svg_element = Some("title_1".to_owned());
            self.inspector_tab = InspectorTab::Stitcher;
        }
    }

    fn pick_and_load_json(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .add_filter("Ink/Stitch JSON", &["json"])
            .pick_file()
        {
            self.load_source_file(path);
        }
    }

    fn pick_and_load_shv(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .add_filter("Husqvarna SHV", &["shv", "SHV"])
            .pick_file()
        {
            self.load_shv_file(path);
        }
    }

    fn load_source_file(&mut self, path: PathBuf) {
        self.remember_open_dir(path.parent().unwrap_or(&path));
        self.stashed_folder = None;
        self.gotek_preview_source = None;
        self.folder_snapshot.clear();
        self.folder_changed_on_disk = false;
        self.source_changed_on_disk = false;
        self.input_path = Some(path.clone());
        self.source_snapshot = snapshot_single_source_files(&path);
        self.last_folder_poll = Instant::now();
        self.loaded_shv_path = None;
        self.disk_root = None;
        self.disk_designs.clear();
        self.selected_disk_index = None;
        self.svg_report = None;
        self.recipe_undo.clear();
        self.transform = DesignTransform::default();
        self.selected_svg_element = None;
        self.hovered_svg_element = None;
        self.name_override.clear();
        self.solo_thread = None;
        self.stitch_scrub_pct = 100.0;
        self.stitch_playing = false;
        self.lcd_view = LcdView::ShvThumb;
        self.gotek_pending_confirm = None;
        self.path_view.fit();
        self.embroidery.new_design();
        self.rebuild_current();
        if self.design.is_some() {
            self.record_recent_path(&path);
        }
        self.auto_select_hoop_for_current_design();
    }

    fn load_shv_file(&mut self, path: PathBuf) {
        self.error = None;
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.error = Some(format!("Failed to read {}: {err}", path.display()));
                self.status = "SHV load failed.".to_owned();
                return;
            }
        };
        match parse_generated_shv(&bytes) {
            Ok(report) => {
                let (design, steps) = decode_stitch_path(&bytes, &report);
                self.remember_open_dir(path.parent().unwrap_or(&path));
                self.stashed_folder = None;
                self.gotek_preview_source = None;
                self.folder_snapshot.clear();
                self.folder_changed_on_disk = false;
                let preview = bytes
                    [report.preview_offset..report.preview_offset + report.preview_length]
                    .to_vec();
                self.input_path = None;
                self.source_snapshot.clear();
                self.source_changed_on_disk = false;
                self.svg_report = None;
                self.recipe_undo.clear();
                self.transform = DesignTransform::default();
                self.selected_svg_element = None;
                self.hovered_svg_element = None;
                self.loaded_shv_path = Some(path.clone());
                self.disk_root = None;
                self.disk_designs.clear();
                self.selected_disk_index = None;
                self.name_override = design.name.clone();
                self.raw_design = Some(design.clone());
                self.set_canvas(
                    &design,
                    design.clone(),
                    steps,
                    (0..design.threads.len()).collect(),
                );
                self.embroidery.new_design();
                self.design = Some(design);
                self.shv_bytes = Some(bytes);
                self.report = Some(report);
                self.preview_bytes = Some(preview);
                self.shv_texture_dirty = true;
                self.solo_thread = None;
                self.stitch_scrub_pct = 100.0;
                self.stitch_playing = false;
                self.lcd_view = LcdView::ShvThumb;
                self.gotek_pending_confirm = None;
                self.path_view.fit();
                self.auto_select_hoop_for_current_design();
                self.record_recent_path(&path);
                self.status = format!("Loaded SHV {}", path.display());
            }
            Err(err) => {
                self.error = Some(format!("{err:#}"));
                self.status = "SHV load failed.".to_owned();
            }
        }
    }

    fn preview_gotek_slot_design(&mut self, device: &Path, slot: u16, entry: &SlotDesignFile) {
        self.error = None;
        let bytes = match read_slot_file(device, slot, &entry.path) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.error = Some(format!(
                    "Failed to read {} from slot {slot:03}: {err:#}",
                    entry.path
                ));
                return;
            }
        };
        let report = match parse_generated_shv(&bytes) {
            Ok(report) => report,
            Err(err) => {
                self.error = Some(format!(
                    "Failed to parse {} from slot {slot:03}: {err:#}",
                    entry.path
                ));
                return;
            }
        };
        if self.stashed_folder.is_none()
            && let Some(disk_root) = self.disk_root.clone()
        {
            self.stashed_folder = Some(StashedFolderWorkspace {
                disk_root,
                disk_designs: self.disk_designs.clone(),
                selected_disk_index: self.selected_disk_index,
                lcd_view: self.lcd_view,
                folder_snapshot: self.folder_snapshot.clone(),
                folder_changed_on_disk: self.folder_changed_on_disk,
            });
        }

        let (design, steps) = decode_stitch_path(&bytes, &report);
        let preview =
            bytes[report.preview_offset..report.preview_offset + report.preview_length].to_vec();
        self.input_path = None;
        self.source_snapshot.clear();
        self.source_changed_on_disk = false;
        self.svg_report = None;
        self.selected_svg_element = None;
        self.hovered_svg_element = None;
        self.loaded_shv_path = None;
        self.disk_root = None;
        self.disk_designs.clear();
        self.selected_disk_index = None;
        self.folder_snapshot.clear();
        self.folder_changed_on_disk = false;
        self.gotek_preview_source = Some((slot, entry.path.clone()));
        self.recipe_undo.clear();
        self.transform = DesignTransform::default();
        self.name_override = design.name.clone();
        self.raw_design = Some(design.clone());
        self.set_canvas(
            &design,
            design.clone(),
            steps,
            (0..design.threads.len()).collect(),
        );
        self.embroidery.new_design();
        self.design = Some(design);
        self.shv_bytes = Some(bytes);
        self.report = Some(report);
        self.preview_bytes = Some(preview);
        self.shv_texture_dirty = true;
        self.solo_thread = None;
        self.stitch_scrub_pct = 100.0;
        self.stitch_playing = false;
        self.lcd_view = LcdView::ShvThumb;
        self.path_view.fit();
        self.auto_select_hoop_for_current_design();
        self.status = format!(
            "Previewing {} from Gotek slot {slot:03} ({})",
            entry.file_name, entry.design_name
        );
    }

    fn restore_stashed_folder(&mut self) {
        let Some(stashed) = self.stashed_folder.take() else {
            return;
        };
        self.gotek_preview_source = None;
        self.input_path = None;
        self.source_snapshot.clear();
        self.source_changed_on_disk = false;
        self.svg_report = None;
        self.selected_svg_element = None;
        self.hovered_svg_element = None;
        self.loaded_shv_path = None;
        self.disk_root = Some(stashed.disk_root);
        self.disk_designs = stashed.disk_designs;
        self.selected_disk_index = None;
        self.lcd_view = stashed.lcd_view;
        self.folder_snapshot = stashed.folder_snapshot;
        self.folder_changed_on_disk = stashed.folder_changed_on_disk;
        self.mhv_texture_dirty = true;
        self.shv_texture_dirty = true;
        self.path_view.fit();
        if !self.disk_designs.is_empty() {
            let target = stashed
                .selected_disk_index
                .unwrap_or(0)
                .min(self.disk_designs.len().saturating_sub(1));
            self.select_disk_design(target);
        }
        self.status = "Restored local disk folder workspace.".to_owned();
    }

    fn save_gotek_slot_image(&mut self, device: &Path, slot: u16) {
        let default_name = format!("slot_{slot:03}.img");
        let Some(mut path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .add_filter("Floppy Image", &["img"])
            .set_file_name(&default_name)
            .save_file()
        else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("img");
        }
        match read_slot(device, slot, &path) {
            Ok(_) => {
                if let Some(parent) = path.parent() {
                    self.remember_open_dir(parent);
                }
                self.status = format!("Saved slot {slot:03} to {}", path.display());
                self.error = None;
            }
            Err(err) => {
                self.error = Some(format!("Failed to save slot {slot:03}: {err:#}"));
            }
        }
    }

    fn extract_gotek_slot_to_folder(&mut self, device: &Path, slot: u16) {
        let Some(output_dir) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .pick_folder()
        else {
            return;
        };
        match extract_slot_files(device, slot, &output_dir) {
            Ok(_) => {
                self.remember_open_dir(&output_dir);
                self.status = format!("Extracted slot {slot:03} to {}", output_dir.display());
                self.error = None;
            }
            Err(err) => {
                self.error = Some(format!("Failed to extract slot {slot:03}: {err:#}"));
            }
        }
    }

    fn close_workspace(&mut self) {
        self.stashed_folder = None;
        self.gotek_preview_source = None;
        self.folder_snapshot.clear();
        self.folder_changed_on_disk = false;
        self.source_snapshot.clear();
        self.source_changed_on_disk = false;
        self.svg_report = None;
        self.recipe_undo.clear();
        self.transform = DesignTransform::default();
        self.selected_svg_element = None;
        self.hovered_svg_element = None;
        self.input_path = None;
        self.loaded_shv_path = None;
        self.disk_root = None;
        self.disk_designs.clear();
        self.selected_disk_index = None;
        self.raw_design = None;
        self.design = None;
        self.canvas = None;
        self.embroidery.invalidate();
        self.shv_bytes = None;
        self.report = None;
        self.preview_bytes = None;
        self.name_override.clear();
        self.solo_thread = None;
        self.stitch_scrub_pct = 100.0;
        self.stitch_playing = false;
        self.gotek_pending_confirm = None;
        self.error = None;
        self.status = "Workspace closed".to_owned();
    }

    fn pick_and_load_folder(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .pick_folder()
        {
            self.load_folder(path);
        }
    }

    fn load_options(&self) -> LoadOptions {
        LoadOptions {
            scale: self.scale,
            center: self.center,
            input_y_axis: self.input_y_axis,
        }
    }

    fn disk_options(&self) -> DiskExportOptions {
        let disk_title = if self.disk_title.trim().is_empty() {
            "Designer 1 Disk".to_owned()
        } else {
            self.disk_title.trim().to_owned()
        };
        let menu_label = if self.menu_label.trim().is_empty() {
            "Menu 1".to_owned()
        } else {
            self.menu_label.trim().to_owned()
        };
        DiskExportOptions {
            signature: self.signature,
            scale: self.scale,
            center: self.center,
            input_y_axis: self.input_y_axis,
            disk_title,
            menu_label,
            show_color_debug: self.show_color_debug,
        }
    }

    fn rebuild_current(&mut self) {
        self.error = None;
        if let Some(root) = self.disk_root.clone() {
            let previous_items = self.disk_designs.clone();
            let previous_selected_source = self
                .selected_disk_index
                .and_then(|idx| self.disk_designs.get(idx))
                .map(|item| item.source.clone());

            match load_disk_designs(&root, &self.disk_options()) {
                Ok(reloaded) => {
                    self.disk_designs = merge_reloaded_disk_designs(reloaded, &previous_items);
                    self.folder_snapshot = snapshot_folder_design_files(&root);
                    self.folder_changed_on_disk = false;
                    self.last_folder_poll = Instant::now();
                    self.mhv_texture_dirty = true;
                    self.shv_texture_dirty = true;
                    let target_idx = previous_selected_source
                        .and_then(|source| {
                            self.disk_designs
                                .iter()
                                .position(|item| item.source == source)
                        })
                        .or(self.selected_disk_index)
                        .unwrap_or(0)
                        .min(self.disk_designs.len().saturating_sub(1));
                    self.select_disk_design(target_idx);
                }
                Err(err) => {
                    self.error = Some(err.to_string());
                    self.status = "Folder rebuild failed.".to_owned();
                }
            }
            return;
        }
        if let Some(path) = self.input_path.clone() {
            match self.rebuild_from_path(&path) {
                Ok(()) => {
                    self.source_snapshot = snapshot_single_source_files(&path);
                    self.source_changed_on_disk = false;
                    self.shv_texture_dirty = true;
                    self.status = if let Some(rep) = &self.svg_report {
                        format!(
                            "Loaded {} · {} stitches",
                            rep.design.name,
                            rep.design.stats().stitches
                        )
                    } else {
                        "Design loaded".to_owned()
                    };
                }
                Err(err) => {
                    self.error = Some(err.to_string());
                    self.status = "Rebuild failed.".to_owned();
                    self.design = None;
                    self.canvas = None;
                    self.embroidery.invalidate();
                    self.shv_bytes = None;
                    self.report = None;
                    self.preview_bytes = None;
                }
            }
            return;
        }
        if let Some(mut base) = self.raw_design.clone().or_else(|| self.design.clone()) {
            if !self.name_override.trim().is_empty() {
                base.name = self.name_override.trim().to_owned();
            }
            self.raw_design = Some(base.clone());
            match self
                .apply_active_transform(&base)
                .and_then(|transformed| self.rebuild_from_design(transformed))
            {
                Ok(()) => {
                    self.shv_texture_dirty = true;
                    self.status = "Preview updated".to_owned();
                }
                Err(err) => {
                    self.error = Some(err.to_string());
                    self.status = "Rebuild failed.".to_owned();
                }
            }
        }
    }

    fn apply_active_transform(&self, base: &Design) -> anyhow::Result<Design> {
        if self.transform.is_identity() {
            Ok(base.clone())
        } else {
            apply_design_transform(base, &self.transform).map(|(design, _)| design)
        }
    }

    fn reapply_transform(&mut self) {
        let Some(base) = self.raw_design.clone().or_else(|| self.design.clone()) else {
            return;
        };
        let transformed = match self.apply_active_transform(&base) {
            Ok(d) => d,
            Err(err) => {
                self.error = Some(format!("{err:#}"));
                return;
            }
        };
        let saved_visible = self.visible_stitches;
        let was_end = saved_visible >= self.stitch_steps.len();
        match self.rebuild_from_design(transformed.clone()) {
            Ok(()) => {
                if let Some(disk_idx) = self.selected_disk_index
                    && let Some(item) = self.disk_designs.get_mut(disk_idx)
                {
                    item.design = transformed;
                    self.mhv_texture_dirty = true;
                }
                self.shv_texture_dirty = true;
                if !was_end {
                    self.set_visible_stitches_manual(saved_visible.min(self.stitch_steps.len()));
                }
                self.error = None;
            }
            Err(err) => {
                self.error = Some(format!("{err:#}"));
            }
        }
    }

    fn remap_thread_shv_color(&mut self, thread_idx: usize, shv_index: Option<u8>) {
        let Some(mut design) = self.design.clone() else {
            return;
        };
        let Some(thread) = design.threads.get_mut(thread_idx) else {
            return;
        };
        let action_desc = match shv_index {
            Some(idx) => {
                let Some(updated) = thread.with_shv_override(idx) else {
                    return;
                };
                *thread = updated;
                let color = thread.shv_color();
                format!("SHV #{} ({})", color.index, color.name)
            }
            None => {
                thread.reset_shv_override();
                let color = thread.shv_color();
                format!("auto SHV #{} ({})", color.index, color.name)
            }
        };
        if let Some(raw) = &mut self.raw_design {
            let basting_shift = usize::from(self.transform.basting_box.is_some());
            if let Some(raw_idx) = thread_idx.checked_sub(basting_shift)
                && let Some(raw_thread) = raw.threads.get_mut(raw_idx)
            {
                *raw_thread = thread.clone();
            }
        }
        if let Some(disk_idx) = self.selected_disk_index
            && let Some(item) = self.disk_designs.get_mut(disk_idx)
            && let Some(slot_thread) = item.design.threads.get_mut(thread_idx)
        {
            *slot_thread = thread.clone();
            self.mhv_texture_dirty = true;
        }
        let saved_visible = self.visible_stitches;
        let was_end = saved_visible >= self.stitch_steps.len();
        match self.rebuild_from_design(design) {
            Ok(()) => {
                self.shv_texture_dirty = true;
                if !was_end {
                    self.set_visible_stitches_manual(saved_visible.min(self.stitch_steps.len()));
                }
                self.status = format!("Stop #{} mapped to {action_desc}.", thread_idx + 1);
            }
            Err(err) => {
                self.error = Some(err.to_string());
            }
        }
    }

    fn reset_all_thread_overrides(&mut self) {
        let Some(mut design) = self.design.clone() else {
            return;
        };
        for thread in &mut design.threads {
            thread.reset_shv_override();
        }
        if let Some(raw) = &mut self.raw_design {
            for thread in &mut raw.threads {
                thread.reset_shv_override();
            }
        }
        if let Some(disk_idx) = self.selected_disk_index
            && let Some(item) = self.disk_designs.get_mut(disk_idx)
        {
            for (slot_thread, updated) in item.design.threads.iter_mut().zip(design.threads.iter())
            {
                *slot_thread = updated.clone();
            }
            self.mhv_texture_dirty = true;
        }
        let saved_visible = self.visible_stitches;
        let was_end = saved_visible >= self.stitch_steps.len();
        match self.rebuild_from_design(design) {
            Ok(()) => {
                self.shv_texture_dirty = true;
                if !was_end {
                    self.set_visible_stitches_manual(saved_visible.min(self.stitch_steps.len()));
                }
                self.status = "Reset all thread stops to automatic SHV palette colors.".to_owned();
            }
            Err(err) => {
                self.error = Some(err.to_string());
            }
        }
    }

    fn apply_name_override_change(&mut self) {
        self.error = None;
        let trimmed = self.name_override.trim();
        let effective = if trimmed.is_empty() {
            "DESIGN".to_owned()
        } else {
            trimmed.to_owned()
        };

        if let Some(idx) = self.selected_disk_index
            && let Some(item) = self.disk_designs.get_mut(idx)
        {
            item.label = effective.clone();
            item.design.name = effective;
            let design = item.design.clone();
            let label = item.label.clone();
            match self.rebuild_from_design(design) {
                Ok(()) => {
                    self.mhv_texture_dirty = true;
                    self.shv_texture_dirty = true;
                    let code = self.disk_design_code(&self.disk_designs[idx]);
                    self.status = format!("Updated {code} label: {label}");
                }
                Err(err) => {
                    self.error = Some(err.to_string());
                }
            }
            return;
        }

        if let Some(mut design) = self.design.clone() {
            design.name = effective.clone();
            if let Some(raw) = &mut self.raw_design {
                raw.name = effective;
            }
            match self.rebuild_from_design(design) {
                Ok(()) => {
                    self.shv_texture_dirty = true;
                    self.status = "Updated SHV design name.".to_owned();
                }
                Err(err) => {
                    self.error = Some(err.to_string());
                }
            }
        }
    }

    fn move_selected_disk_design(&mut self, delta: isize) {
        let Some(idx) = self.selected_disk_index else {
            return;
        };
        let target = idx as isize + delta;
        if target < 0 || (target as usize) >= self.disk_designs.len() {
            return;
        }
        let target = target as usize;
        self.disk_designs.swap(idx, target);
        for (i, item) in self.disk_designs.iter_mut().enumerate() {
            item.slot = (i + 1) as u8;
        }
        self.selected_disk_index = Some(target);
        self.mhv_texture_dirty = true;
        self.gotek_pending_confirm = None;
        let item = &self.disk_designs[target];
        self.status = format!("Moved {} to {}.", item.label, self.disk_design_code(item));
    }

    fn load_folder(&mut self, path: PathBuf) {
        self.error = None;
        match load_disk_designs(&path, &self.disk_options()) {
            Ok(designs) => {
                self.remember_open_dir(&path);
                self.stashed_folder = None;
                self.gotek_preview_source = None;
                self.folder_snapshot = snapshot_folder_design_files(&path);
                self.folder_changed_on_disk = false;
                self.source_snapshot.clear();
                self.source_changed_on_disk = false;
                self.svg_report = None;
                self.selected_svg_element = None;
                self.hovered_svg_element = None;
                self.last_folder_poll = Instant::now();
                self.input_path = None;
                self.loaded_shv_path = None;
                self.disk_root = Some(path.clone());
                self.disk_designs = designs;
                self.selected_disk_index = None;
                self.gotek_pending_confirm = None;
                self.lcd_view = LcdView::MhvGrid;
                self.mhv_texture_dirty = true;
                self.path_view.fit();
                if !self.disk_designs.is_empty() {
                    self.select_disk_design(0);
                    self.auto_select_hoop_for_current_design();
                }
                self.record_recent_path(&path);
                self.status = format!("Loaded {}", design_count(self.disk_designs.len()));
            }
            Err(err) => {
                self.error = Some(err.to_string());
                self.status = "Folder load failed.".to_owned();
                self.disk_root = None;
                self.disk_designs.clear();
                self.selected_disk_index = None;
            }
        }
    }

    fn auto_select_hoop_for_current_design(&mut self) {
        if let Some(design) = &self.design {
            self.path_view.hoop_preset = HoopPreset::smallest_fitting(&design.stats());
        }
    }

    fn select_disk_design(&mut self, idx: usize) {
        self.error = None;
        let Some(item) = self.disk_designs.get(idx).cloned() else {
            self.error = Some("Selected disk design is out of range.".to_owned());
            return;
        };
        let switching_design = self.selected_disk_index != Some(idx);
        if switching_design {
            self.transform = DesignTransform::default();
            self.recipe_undo.clear();
        }
        let mut design = item.design.clone();
        design.name = item.label.clone();
        let label = item.label.clone();
        let previous_menu = self.viewed_menu();
        let svg_rep = if is_svg_path(&item.source) {
            compile_svg_file(&item.source, &self.load_options(), None).ok()
        } else {
            None
        };
        match self
            .apply_active_transform(&design)
            .and_then(|transformed| self.rebuild_from_design(transformed))
        {
            Ok(()) => {
                self.raw_design = Some(design);
                self.selected_disk_index = Some(idx);
                self.mhv_texture_dirty |= self.viewed_menu() != previous_menu;
                self.svg_report = svg_rep;
                if switching_design {
                    self.embroidery.new_design();
                    self.selected_svg_element = self
                        .svg_report
                        .as_ref()
                        .and_then(|r| r.elements.first().map(|e| e.id.clone()));
                    self.hovered_svg_element = None;
                } else if let Some(rep) = &self.svg_report {
                    let still_exists = self
                        .selected_svg_element
                        .as_ref()
                        .is_some_and(|id| rep.elements.iter().any(|e| &e.id == id));
                    if !still_exists {
                        self.selected_svg_element = rep.elements.first().map(|e| e.id.clone());
                    }
                } else {
                    self.selected_svg_element = None;
                }
                if switching_design && self.path_view.hoop_preset != HoopPreset::Off {
                    self.auto_select_hoop_for_current_design();
                }
                self.name_override = label.clone();
                self.solo_thread = None;
                self.stitch_scrub_pct = 100.0;
                self.stitch_playing = false;
                self.shv_texture_dirty = true;
                self.status = format!("Selected {}: {label}", self.disk_design_code(&item));
            }
            Err(err) => {
                self.error = Some(err.to_string());
                self.status = "Preview build failed.".to_owned();
            }
        }
    }

    fn rebuild_from_path(&mut self, path: &Path) -> anyhow::Result<()> {
        let prev_design = self.raw_design.as_ref().or(self.design.as_ref());
        let prev_overrides: Vec<Option<u8>> = prev_design
            .map(|d| {
                d.threads
                    .iter()
                    .map(|t| t.has_shv_override().then(|| t.shv_color().index))
                    .collect()
            })
            .unwrap_or_default();
        let (mut design, maybe_svg_report) = if is_svg_path(path) {
            let mut report = compile_svg_file(path, &self.load_options(), None)?;
            // Preserve manual SHV overrides by originating element ID when live-reloading SVG.
            if let (Some(prev), Some(prev_d)) = (&self.svg_report, prev_design) {
                let by_id: HashMap<_, _> = prev
                    .elements
                    .iter()
                    .filter_map(|el| {
                        let thread = prev_d.threads.get(el.thread_stop?)?;
                        thread
                            .has_shv_override()
                            .then(|| (el.id.as_str(), thread.shv_color().index))
                    })
                    .collect();
                for el in &report.elements {
                    if let Some(stop) = el.thread_stop
                        && let Some(&idx) = by_id.get(el.id.as_str())
                        && let Some(thread) = report.design.threads.get_mut(stop)
                        && let Some(updated) = thread.with_shv_override(idx)
                    {
                        *thread = updated;
                    }
                }
            }
            (report.design.clone(), Some(report))
        } else {
            let mut d = crate::svg::load_design_source_file(path, &self.load_options())?;
            for (thread, maybe_override) in d.threads.iter_mut().zip(prev_overrides.into_iter()) {
                if let Some(shv_idx) = maybe_override
                    && let Some(updated) = thread.with_shv_override(shv_idx)
                {
                    *thread = updated;
                }
            }
            (d, None)
        };
        if self.name_override.trim().is_empty() {
            self.name_override = design.name.clone();
        } else {
            design.name = self.name_override.trim().to_owned();
        }

        self.raw_design = Some(design.clone());
        let transformed = self.apply_active_transform(&design)?;
        self.rebuild_from_design(transformed)?;
        self.svg_report = maybe_svg_report;
        if let Some(rep) = &self.svg_report {
            let still_exists = self
                .selected_svg_element
                .as_ref()
                .is_some_and(|id| rep.elements.iter().any(|e| &e.id == id));
            if !still_exists {
                self.selected_svg_element = rep.elements.first().map(|e| e.id.clone());
            }
        } else {
            self.selected_svg_element = None;
            self.hovered_svg_element = None;
        }
        Ok(())
    }

    fn set_canvas(
        &mut self,
        source: &Design,
        design: Design,
        steps: Vec<ShvStep>,
        thread_indices: Vec<usize>,
    ) {
        self.embroidery.invalidate();
        // The inspector describes the source, while playback follows the encoded path.
        self.canvas = Some(Canvas {
            resize: CanvasResize::default(),
            design,
            stats: source.stats(),
            metrics: source.stitch_metrics(),
            preflight: source.preflight(),
            density: DensityMap::from_design(source),
            boundaries: color_stop_boundaries(&steps),
        });
        self.canvas_thread_indices = thread_indices;
        self.visible_stitches = steps.len();
        self.play_stitch_cursor = steps.len() as f64;
        self.stitch_steps = steps;
    }

    fn rebuild_from_design(&mut self, design: Design) -> anyhow::Result<()> {
        let options = ShvOptions {
            name: None,
            signature: self.signature,
        };
        let (shv, thread_indices) = build_shv_with_threads(&design, &options)?;
        let report = validate_generated_shv(&shv)?;
        let preview =
            shv[report.preview_offset..report.preview_offset + report.preview_length].to_vec();

        let (mut canvas_design, steps) = decode_stitch_path(&shv, &report);
        for (thread, source_index) in canvas_design
            .threads
            .iter_mut()
            .zip(thread_indices.iter().copied())
        {
            if let Some(source) = design.threads.get(source_index) {
                *thread = source.clone();
            }
        }
        self.set_canvas(&design, canvas_design, steps, thread_indices);
        self.design = Some(design);
        self.shv_bytes = Some(shv);
        self.report = Some(report);
        self.preview_bytes = Some(preview);
        Ok(())
    }

    fn default_shv_export_filename(&self) -> String {
        let raw = if !self.name_override.trim().is_empty() {
            self.name_override.trim()
        } else if let Some(design) = &self.design
            && !design.name.trim().is_empty()
        {
            design.name.trim()
        } else {
            "DESIGN"
        };
        format!("{}.SHV", raw.to_ascii_uppercase())
    }

    fn export_shv(&mut self) {
        self.rebuild_current();
        if self.shv_bytes.is_none() {
            return;
        }
        let default_name = self.default_shv_export_filename();
        if let Some(mut path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .add_filter("Husqvarna SHV", &["shv", "SHV"])
            .set_file_name(&default_name)
            .save_file()
        {
            if path.extension().is_none() {
                path.set_extension("SHV");
            }
            let bytes = self.shv_bytes.as_ref().unwrap();
            match std::fs::write(&path, bytes) {
                Ok(()) => {
                    if let Some(parent) = path.parent() {
                        self.remember_open_dir(parent);
                    }
                    self.status = format!("Exported {}", path.display());
                    self.error = None;
                }
                Err(err) => {
                    self.error = Some(format!("Failed to write {}: {err}", path.display()));
                }
            }
        }
    }

    fn export_svg(&mut self) {
        let Some(design) = &self.design else {
            self.error = Some("Load a design before exporting SVG.".to_owned());
            return;
        };
        let base_name = self.effective_export_base_name(design);
        let default_name = format!("{base_name}.svg");
        if let Some(mut path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .add_filter("Scalable Vector Graphics", &["svg", "SVG"])
            .set_file_name(&default_name)
            .save_file()
        {
            if path.extension().is_none() {
                path.set_extension("svg");
            }
            let svg = render_design_svg(
                design,
                &SvgPreviewOptions {
                    width: 1000.0,
                    height: 1000.0,
                    show_jumps: self.path_view.show_jumps,
                    hoop_mm: self
                        .path_view
                        .hoop_preset
                        .dimensions_mm()
                        .map(|(w, h)| (w as f64, h as f64)),
                    guides: self
                        .svg_report
                        .as_ref()
                        .filter(|_| self.path_view.show_guides)
                        .map(|r| r.guides.clone())
                        .unwrap_or_default(),
                },
            );
            match fs::write(&path, svg) {
                Ok(()) => {
                    if let Some(parent) = path.parent() {
                        self.remember_open_dir(parent);
                    }
                    self.status = format!("Exported {}", path.display());
                    self.error = None;
                }
                Err(err) => {
                    self.error = Some(format!("Failed to write {}: {err}", path.display()));
                }
            }
        }
    }

    fn export_sew_sheet(&mut self) {
        let Some(design) = &self.design else {
            self.error = Some("Load a design before exporting a sew-out sheet.".to_owned());
            return;
        };
        let base_name = self.effective_export_base_name(design);
        let default_name = format!("{base_name}-sew-sheet.svg");
        if let Some(mut path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .add_filter("Scalable Vector Graphics", &["svg", "SVG"])
            .set_file_name(&default_name)
            .save_file()
        {
            if path.extension().is_none() {
                path.set_extension("svg");
            }
            let svg =
                render_sew_out_sheet_svg_with_brand(design, self.report.as_ref(), self.thread_brand);
            match fs::write(&path, svg) {
                Ok(()) => {
                    if let Some(parent) = path.parent() {
                        self.remember_open_dir(parent);
                    }
                    self.status = format!("Exported sew-out sheet {}", path.display());
                    self.error = None;
                }
                Err(err) => {
                    self.error = Some(format!("Failed to write {}: {err}", path.display()));
                }
            }
        }
    }

    fn export_external_format(&mut self, format: EmbroideryFormat) {
        let Some(design) = self.design.clone() else {
            self.error = Some("Load a design before exporting.".to_owned());
            return;
        };
        let base_name = self.effective_export_base_name(&design);
        let ext = format.extension();
        let default_name = format!("{base_name}.{ext}");
        let filter_name = format.label();
        let upper_ext = ext.to_ascii_uppercase();
        if let Some(mut path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .add_filter(filter_name, &[ext, upper_ext.as_str()])
            .set_file_name(&default_name)
            .save_file()
        {
            if path.extension().is_none() {
                path.set_extension(ext);
            }
            let result = match format {
                EmbroideryFormat::Dst => write_dst(&design),
                EmbroideryFormat::Pes => write_pes(&design),
                EmbroideryFormat::Json => write_inkstitch_json(&design).map(String::into_bytes),
                _ => Err(anyhow::anyhow!("unsupported export format {}", format.label())),
            };
            match result.and_then(|bytes| fs::write(&path, bytes).map_err(anyhow::Error::from)) {
                Ok(()) => {
                    if let Some(parent) = path.parent() {
                        self.remember_open_dir(parent);
                    }
                    self.status = format!("Exported {}", path.display());
                    self.error = None;
                }
                Err(err) => {
                    self.error = Some(format!("Failed to export {}: {err:#}", path.display()));
                }
            }
        }
    }

    fn export_3d_png(&mut self) {
        let Some(canvas) = &self.canvas else {
            self.error = Some("Load a design before exporting a 3D render.".to_owned());
            return;
        };
        let base_name = self.effective_export_base_name(&canvas.design);
        let default_name = format!("{base_name}-3d.png");
        let Some(mut path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .add_filter("PNG Image", &["png", "PNG"])
            .set_file_name(&default_name)
            .save_file()
        else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("png");
        }
        let design = canvas.design.clone();
        let steps = self.stitch_steps.clone();
        let thread_indices = self.canvas_thread_indices.clone();
        let visible = self.visible_stitches;
        match self
            .embroidery
            .export_png(&design, &steps, &thread_indices, visible, 1600, 1200)
            .and_then(|bytes| fs::write(&path, bytes).map_err(anyhow::Error::from))
        {
            Ok(()) => {
                if let Some(parent) = path.parent() {
                    self.remember_open_dir(parent);
                }
                self.status = format!("Exported 3D studio render {}", path.display());
                self.error = None;
            }
            Err(err) => {
                self.error = Some(format!("3D PNG export failed: {err:#}"));
            }
        }
    }

    fn effective_export_base_name(&self, design: &Design) -> String {
        if !self.name_override.trim().is_empty() {
            self.name_override.trim().to_owned()
        } else if !design.name.trim().is_empty() {
            design.name.trim().to_owned()
        } else {
            "design".to_owned()
        }
    }

    fn export_disk(&mut self) {
        self.error = None;
        let Some(root) = self.disk_root.clone() else {
            self.error = Some("Open a disk root folder first.".to_owned());
            return;
        };
        match export_disk_from_designs(&root, &self.disk_designs, &self.disk_options()) {
            Ok(report) => {
                self.status = format!(
                    "Exported {} to {}",
                    design_count(report.designs.len()),
                    root.display()
                );
            }
            Err(err) => {
                self.error = Some(err.to_string());
                self.status = "Disk export failed.".to_owned();
            }
        }
    }

    fn pick_gotek_device_file(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .pick_file()
        {
            if let Some(parent) = path.parent() {
                self.remember_open_dir(parent);
            }
            self.gotek_device_path = path.display().to_string();
            self.gotek_pending_confirm = None;
            self.schedule_gotek_slot_inspection(GOTEK_INSPECTION_DEBOUNCE);
        }
    }

    fn refresh_gotek_devices(&mut self) {
        match discover_gotek_devices() {
            Ok((devices, warning)) => {
                self.gotek_devices = devices;
                self.gotek_discovery_warning = warning;
            }
            Err(err) => {
                self.gotek_devices.clear();
                self.gotek_discovery_warning =
                    Some(format!("Gotek device discovery failed: {err:#}"));
            }
        }
        if self.gotek_device_path.trim().is_empty()
            && let Some(candidate) = self.gotek_devices.first()
        {
            self.gotek_device_path = candidate.path.display().to_string();
        }
        self.schedule_gotek_slot_inspection(GOTEK_INSPECTION_DEBOUNCE);
    }

    fn current_gotek_device(&self) -> Option<PathBuf> {
        let path = self.gotek_device_path.trim();
        (!path.is_empty()).then(|| PathBuf::from(path))
    }

    fn gotek_slot_limit(&self) -> u16 {
        let selected = Path::new(self.gotek_device_path.trim());
        let detected = self
            .gotek_devices
            .iter()
            .find(|candidate| gotek_device_paths_match(&candidate.path, selected))
            .and_then(|candidate| candidate.check.slot_count)
            .or_else(|| {
                fs::metadata(selected)
                    .ok()
                    .filter(|metadata| metadata.is_file())
                    .map(|metadata| gotek_slot_count_for_size(metadata.len()))
            })
            .unwrap_or(SLOT_COUNT as u64);
        detected.clamp(1, SLOT_COUNT as u64) as u16
    }

    fn select_gotek_slot(&mut self, slot: u16, delay: Duration) {
        let limit = self.gotek_slot_limit();
        self.gotek_slot = slot.min(limit.saturating_sub(1));
        self.schedule_gotek_slot_inspection(delay);
    }

    fn schedule_gotek_slot_inspection(&mut self, delay: Duration) {
        self.schedule_selected_gotek_slot(delay, false);
    }

    fn force_gotek_slot_inspection(&mut self) {
        self.schedule_selected_gotek_slot(Duration::ZERO, true);
    }

    fn schedule_selected_gotek_slot(&mut self, delay: Duration, force: bool) {
        self.gotek_empty_scan = None;
        self.gotek_inspection_generation = self.gotek_inspection_generation.wrapping_add(1);
        self.gotek_inspection_target = None;
        self.gotek_inspection_due = None;
        self.gotek_slot_inspection_error = None;

        let Some(device) = self.current_gotek_device() else {
            self.gotek_slot_inspection = None;
            return;
        };
        let limit = self.gotek_slot_limit();
        self.gotek_slot = self.gotek_slot.min(limit.saturating_sub(1));
        let key = (device.clone(), self.gotek_slot);
        if force {
            self.gotek_slot_cache.remove(&key);
        }
        if let Some(cached) = self.gotek_slot_cache.get(&key).cloned() {
            self.gotek_slot_inspection = Some(cached);
            return;
        }

        self.gotek_slot_inspection = None;
        self.gotek_inspection_target = Some(key);
        self.gotek_inspection_due = Some(Instant::now() + delay);
    }

    fn start_gotek_empty_scan(&mut self) {
        self.error = None;
        let Some(device) = self.current_gotek_device() else {
            self.error =
                Some("Select a Gotek device before scanning for an empty slot.".to_owned());
            return;
        };
        let slot_limit = self.gotek_slot_limit();
        if slot_limit <= 1 {
            self.status = "There are no other slots to scan.".to_owned();
            return;
        }

        self.gotek_inspection_generation = self.gotek_inspection_generation.wrapping_add(1);
        let generation = self.gotek_inspection_generation;
        self.gotek_inspection_target = None;
        self.gotek_inspection_due = None;
        self.gotek_slot_inspection_error = None;
        self.gotek_empty_scan = Some(GotekEmptyScan {
            device,
            next_slot: advance_slot_number(self.gotek_slot, slot_limit),
            slot_limit,
            remaining: slot_limit - 1,
            checked: 0,
            generation,
        });
        self.status = "Scanning for the next empty Gotek slot…".to_owned();
        self.advance_gotek_empty_scan();
    }

    fn cancel_gotek_empty_scan(&mut self) {
        if self.gotek_empty_scan.take().is_some() {
            self.gotek_inspection_generation = self.gotek_inspection_generation.wrapping_add(1);
            self.gotek_inspection_target = None;
            self.gotek_inspection_due = None;
            self.status = "Empty-slot scan canceled.".to_owned();
        }
    }

    fn advance_gotek_empty_scan(&mut self) {
        loop {
            let next = {
                let Some(scan) = self.gotek_empty_scan.as_mut() else {
                    return;
                };
                if scan.remaining == 0 {
                    None
                } else {
                    let slot = scan.next_slot;
                    scan.next_slot = advance_slot_number(slot, scan.slot_limit);
                    scan.remaining -= 1;
                    scan.checked += 1;
                    Some((scan.device.clone(), slot, scan.generation, scan.checked))
                }
            };

            let Some((device, slot, generation, _checked)) = next else {
                let checked = self
                    .gotek_empty_scan
                    .as_ref()
                    .map_or(0, |scan| scan.checked);
                self.gotek_empty_scan = None;
                self.gotek_inspection_target = None;
                self.gotek_inspection_due = None;
                self.status = format!("No empty slot found · {checked} checked");
                return;
            };

            let key = (device.clone(), slot);
            if let Some(cached) = self.gotek_slot_cache.get(&key).cloned() {
                if slot_is_available(&cached) {
                    self.finish_gotek_empty_scan(cached);
                    return;
                }
                continue;
            }

            self.gotek_inspection_target = Some((device, slot));
            self.gotek_inspection_due = Some(Instant::now());
            self.gotek_inspection_generation = generation;
            return;
        }
    }

    fn finish_gotek_empty_scan(&mut self, inspection: SlotInspection) {
        let checked = self
            .gotek_empty_scan
            .as_ref()
            .map_or(0, |scan| scan.checked);
        self.gotek_slot = inspection.slot;
        self.gotek_slot_inspection = Some(inspection);
        self.gotek_slot_inspection_error = None;
        self.gotek_empty_scan = None;
        self.gotek_inspection_target = None;
        self.gotek_inspection_due = None;
        self.status = format!(
            "Empty slot {:03} selected · {checked} checked",
            self.gotek_slot
        );
    }

    fn update_gotek_slot_inspection(&mut self, ctx: &egui::Context) {
        while let Ok(message) = self.gotek_inspection_rx.try_recv() {
            self.gotek_inspection_loading = false;
            if message.generation != self.gotek_inspection_generation {
                continue;
            }
            if self.gotek_inspection_target.as_ref()
                == Some(&(message.device.clone(), message.slot))
            {
                self.gotek_inspection_target = None;
            }

            match message.result {
                Ok(inspection) => {
                    self.gotek_slot_cache.insert(
                        (inspection.device.clone(), inspection.slot),
                        inspection.clone(),
                    );
                    let scanning = self.gotek_empty_scan.as_ref().is_some_and(|scan| {
                        scan.generation == message.generation && scan.device == message.device
                    });
                    if scanning {
                        if slot_is_available(&inspection) {
                            self.finish_gotek_empty_scan(inspection);
                        } else {
                            self.advance_gotek_empty_scan();
                        }
                    } else if self.current_gotek_device().as_deref()
                        == Some(message.device.as_path())
                        && self.gotek_slot == message.slot
                    {
                        self.gotek_slot_inspection = Some(inspection);
                    }
                }
                Err(err) => {
                    if self.gotek_empty_scan.as_ref().is_some_and(|scan| {
                        scan.generation == message.generation && scan.device == message.device
                    }) {
                        self.gotek_empty_scan = None;
                        self.error = Some(format!(
                            "Empty-slot scan failed while reading slot {}: {err}",
                            message.slot
                        ));
                        self.status = "Empty-slot scan failed.".to_owned();
                    } else {
                        self.gotek_slot_inspection_error = Some(err);
                    }
                }
            }
        }

        if self.gotek_inspection_loading {
            ctx.request_repaint_after(GOTEK_INSPECTION_POLL);
            return;
        }
        let Some(due) = self.gotek_inspection_due else {
            return;
        };
        let now = Instant::now();
        if due > now {
            ctx.request_repaint_after(due - now);
            return;
        }

        self.gotek_inspection_due = None;
        let Some((device, slot)) = self.gotek_inspection_target.clone() else {
            return;
        };
        let generation = self.gotek_inspection_generation;
        let tx = self.gotek_inspection_tx.clone();
        self.gotek_inspection_loading = true;
        std::thread::spawn(move || {
            let result = inspect_slot(&device, slot).map_err(|err| format!("{err:#}"));
            let _ = tx.send(GotekInspectionMessage {
                generation,
                device,
                slot,
                result,
            });
        });
        ctx.request_repaint_after(GOTEK_INSPECTION_POLL);
    }

    fn can_write_gotek_slot(&self) -> bool {
        if self.current_gotek_device().is_none() || self.gotek_write_job.is_some() {
            return false;
        }
        if self.disk_root.is_some() {
            !self.gotek_scope_designs().is_empty()
                && (self.gotek_export_mode.menu_index().is_none()
                    || self
                        .gotek_slot_inspection
                        .as_ref()
                        .is_some_and(|inspection| {
                            inspection.designer1_disk
                                && inspection.slot == self.gotek_slot
                                && self.current_gotek_device().as_deref()
                                    == Some(inspection.device.as_path())
                        }))
        } else {
            self.design.is_some()
        }
    }

    fn gotek_expected_labels(&self) -> Vec<String> {
        if self.disk_root.is_some() {
            self.gotek_scope_designs()
                .iter()
                .map(|design| design.label.clone())
                .collect()
        } else if let Some(design) = &self.design {
            vec![self.effective_export_base_name(design)]
        } else {
            Vec::new()
        }
    }

    fn gotek_write_warning(&self) -> Option<String> {
        let inspection = self.gotek_slot_inspection.as_ref()?;
        if self.current_gotek_device().as_deref() != Some(inspection.device.as_path())
            || inspection.slot != self.gotek_slot
        {
            return None;
        }
        if !inspection.valid_fat12_1440 {
            return None;
        }
        if !inspection.designer1_disk {
            return Some(format!(
                "Slot {:03} contains a non-Designer 1 FAT12 disk that will be overwritten.",
                self.gotek_slot
            ));
        }
        let expected = self.gotek_expected_labels();
        let target_menu = if self.disk_root.is_some() {
            self.gotek_export_mode.menu_index()
        } else {
            None
        };
        let existing = if let Some(menu_index) = target_menu {
            inspection
                .menu(menu_index)
                .map(|menu| menu.design_names.as_slice())
                .unwrap_or(&[])
        } else {
            inspection.design_names.as_slice()
        };
        let comparison = compare_design_names(existing, &expected);
        if !comparison.removed.is_empty() {
            return Some(format!(
                "This write will remove {}: {}.",
                design_count(comparison.removed.len()),
                comparison.removed.join(", ")
            ));
        }
        None
    }

    fn request_gotek_write(&mut self) {
        self.error = None;
        if self.disk_root.is_none() && self.design.is_none() {
            self.error = Some("Load a design or open a disk folder first.".to_owned());
            return;
        }
        let Some(device) = self.current_gotek_device() else {
            self.error = Some("Enter a Gotek device path or bank file.".to_owned());
            return;
        };
        let effective_mode = if self.disk_root.is_some() {
            self.gotek_export_mode
        } else {
            GotekExportMode::SingleMenu
        };
        if self.disk_root.is_some()
            && let Some(menu) = effective_mode.menu_index()
            && self.gotek_scope_designs().is_empty()
        {
            self.error = Some(format!("This folder has no designs for Menu {menu}."));
            return;
        }
        if !self.can_write_gotek_slot() {
            self.error = Some(
                "Wait for a complete Designer 1 slot inspection, or switch scope to Whole."
                    .to_owned(),
            );
            return;
        }
        if let Some(warning) = self.gotek_write_warning() {
            self.gotek_pending_confirm = Some(PendingGotekConfirm {
                device,
                slot: self.gotek_slot,
                mode: effective_mode,
                warning,
            });
            self.status = "Confirm overwrite in the Gotek inspector.".to_owned();
            return;
        }
        self.start_gotek_write_job_for(device, self.gotek_slot, effective_mode);
    }

    fn start_gotek_write_job_for(&mut self, device: PathBuf, slot: u16, mode: GotekExportMode) {
        self.error = None;
        let options = self.disk_options();
        let (root, temp_stage_dir, disk_designs) = if let Some(root) = self.disk_root.clone() {
            (root, None, self.gotek_scope_designs().to_vec())
        } else if let Some(design) = self.design.clone() {
            let label = self.effective_export_base_name(&design);
            let source = self
                .input_path
                .clone()
                .or_else(|| self.loaded_shv_path.clone())
                .unwrap_or_else(|| PathBuf::from(format!("{label}.shv")));
            let stage_dir = temp_gotek_stage_dir(slot);
            let single = DiskDesignInput {
                slot: 1,
                source,
                label,
                design,
            };
            (stage_dir.clone(), Some(stage_dir), vec![single])
        } else {
            self.error = Some("Load a design or open a disk folder first.".to_owned());
            return;
        };
        let inspection = self.gotek_slot_inspection.clone();
        let image = temp_gotek_image_path(slot);
        let (tx, rx) = mpsc::channel();

        self.gotek_write_job = Some(GotekWriteJob {
            slot,
            rx,
            fraction: 0.1,
            message: "Preparing disk image…".to_owned(),
        });
        self.status = format!("Writing Gotek slot {slot:03}…");

        std::thread::spawn(move || {
            let run_write = || -> anyhow::Result<String> {
                let _ = tx.send(GotekWriteUpdate::Progress {
                    fraction: 0.25,
                    message: "Building SHV/MHV image…".to_owned(),
                });
                if let Some(stage) = &temp_stage_dir {
                    fs::create_dir_all(stage)?;
                }
                match mode.menu_index() {
                    None => {
                        let export = export_disk_from_designs(&root, &disk_designs, &options)?;
                        create_designer_disk_image(&root, &export.written_files, &image, None)?;
                        write_and_verify_slot(&device, slot, &image, &tx)?;
                        Ok(format!("Slot {slot:03} written and verified"))
                    }
                    Some(menu_index) => {
                        let current = inspection
                            .as_ref()
                            .filter(|ins| {
                                ins.device == device && ins.slot == slot && ins.designer1_disk
                            })
                            .ok_or_else(|| {
                                anyhow::anyhow!(
                                    "Inspect the selected complete Designer 1 slot before using targeted menu mode"
                                )
                            })?;
                        let menu_label = current
                            .menu(menu_index)
                            .and_then(|menu| menu.label.clone())
                            .ok_or_else(|| {
                                anyhow::anyhow!(
                                    "Could not read the existing Menu {menu_index} label; refusing to update it without changing MENU_SEL.PHV"
                                )
                            })?;
                        let assets =
                            build_menu_assets(menu_index, &disk_designs, &options, &menu_label)?;
                        let replacements = assets
                            .into_iter()
                            .map(|asset| {
                                (
                                    asset.relative_path.to_string_lossy().replace('\\', "/"),
                                    asset.bytes,
                                )
                            })
                            .collect::<Vec<_>>();
                        create_updated_designer_menu_image(
                            &device,
                            slot,
                            menu_index,
                            &replacements,
                            &image,
                        )?;
                        write_and_verify_slot(&device, slot, &image, &tx)?;
                        Ok(format!(
                            "Slot {slot:03} · Menu {menu_index} written and verified"
                        ))
                    }
                }
            };

            let outcome = run_write().map_err(|err| format!("{err:#}"));
            let _ = fs::remove_file(&image);
            if let Some(stage) = &temp_stage_dir {
                let _ = fs::remove_dir_all(stage);
            }
            let _ = tx.send(GotekWriteUpdate::Finished(outcome));
        });
    }

    fn update_gotek_write_job(&mut self, ctx: &egui::Context) {
        let mut finished: Option<Result<String, String>> = None;
        if let Some(job) = &mut self.gotek_write_job {
            while let Ok(msg) = job.rx.try_recv() {
                match msg {
                    GotekWriteUpdate::Progress { fraction, message } => {
                        job.fraction = fraction;
                        job.message = message;
                    }
                    GotekWriteUpdate::Finished(res) => {
                        finished = Some(res);
                    }
                }
            }
        }
        if let Some(result) = finished {
            self.gotek_write_job = None;
            match result {
                Ok(status) => {
                    self.status = status;
                    self.error = None;
                    self.force_gotek_slot_inspection();
                }
                Err(err) => {
                    self.error = Some(err);
                    self.status = "Gotek export failed.".to_owned();
                }
            }
        } else if self.gotek_write_job.is_some() {
            ctx.request_repaint_after(GOTEK_INSPECTION_POLL);
        }
    }

    fn show_gotek_slot_info(&mut self, ui: &mut egui::Ui, theme: &StudioTheme) {
        let expected = self.gotek_expected_labels();
        let target_menu = if self.disk_root.is_some() {
            self.gotek_export_mode.menu_index()
        } else {
            None
        };
        let selected_device = self.current_gotek_device();
        let mut return_to_folder = false;
        let mut preview_request: Option<(PathBuf, u16, SlotDesignFile)> = None;
        let mut save_img_req: Option<(PathBuf, u16)> = None;
        let mut extract_req: Option<(PathBuf, u16)> = None;

        card_frame(theme).show(ui, |ui| {
            let scope = target_menu
                .map(|index| format!("Menu {index}"))
                .unwrap_or_else(|| "Whole slot".to_owned());
            ui.horizontal(|ui| {
                ui.strong(format!("Slot {:03} — {scope}", self.gotek_slot));
                if self.stashed_folder.is_some() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .button(format!("{} Return to Folder", icons::ARROW_LEFT))
                            .on_hover_text("Restore the previously open local disk folder")
                            .clicked()
                        {
                            return_to_folder = true;
                        }
                    });
                }
            });

            if let Some(scan) = &self.gotek_empty_scan {
                let target = self
                    .gotek_inspection_target
                    .as_ref()
                    .map(|(_, slot)| *slot)
                    .unwrap_or(scan.next_slot);
                ui.label(
                    egui::RichText::new(format!(
                        "Scanning slot {target} for availability ({} checked)…",
                        scan.checked
                    ))
                    .weak(),
                );
            }
            if let Some(err) = &self.gotek_slot_inspection_error {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(format!("Could not inspect slot: {err}"))
                            .color(theme.warn_fg),
                    )
                    .selectable(true),
                );
                return;
            }
            let Some(inspection) = &self.gotek_slot_inspection else {
                if self.gotek_inspection_loading || self.gotek_inspection_due.is_some() {
                    ui.label("Loading slot…");
                } else {
                    ui.label(egui::RichText::new("Select a device and slot").weak());
                }
                return;
            };

            if !inspection.valid_fat12_1440 {
                ui.label(
                    egui::RichText::new(
                        "Unformatted or incompatible disk. Choose Whole to replace it.",
                    )
                    .weak(),
                );
                return;
            } else if !inspection.designer1_disk {
                ui.label(egui::RichText::new("This disk has no complete Designer 1 menu.").weak());
            } else {
                let label = inspection.label.as_deref().unwrap_or("unlabeled");
                ui.label(format!("Designer 1 disk: {label}"));
                if let Some(title) = inspection
                    .disk_title
                    .as_deref()
                    .filter(|t| !t.trim().is_empty())
                {
                    ui.label(title);
                }
            }

            if let Some(device) = selected_device.as_ref() {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .button(format!("{} Save Slot .img…", icons::FLOPPY_DISK))
                        .on_hover_text("Export this 1.44 MB floppy slot to a standalone .img file")
                        .clicked()
                    {
                        save_img_req = Some((device.clone(), self.gotek_slot));
                    }
                    if ui
                        .button(format!("{} Extract to Folder…", icons::DOWNLOAD_SIMPLE))
                        .on_hover_text("Extract all files from this Gotek slot into a directory")
                        .clicked()
                    {
                        extract_req = Some((device.clone(), self.gotek_slot));
                    }
                });
            }

            let mut show_slot_design_browser = |ui: &mut egui::Ui| {
                for menu in &inspection.menus {
                    if menu.designs.is_empty() && menu.design_names.is_empty() {
                        continue;
                    }
                    let label = menu.label.as_deref().unwrap_or("");
                    let heading = if label.is_empty() {
                        format!("Menu {}", menu.index)
                    } else {
                        format!("Menu {} ({label})", menu.index)
                    };
                    ui.add_space(4.0);
                    ui.strong(heading);
                    if !menu.designs.is_empty() {
                        for (design_idx, entry) in menu.designs.iter().enumerate() {
                            let is_active = self.gotek_preview_source.as_ref().is_some_and(
                                |(src_slot, src_path)| {
                                    *src_slot == inspection.slot && src_path == &entry.path
                                },
                            );
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "M{}:{}",
                                        menu.index,
                                        design_idx + 1
                                    ))
                                    .small()
                                    .color(theme.accent_text),
                                );
                                let display = if entry.design_name.trim().is_empty() {
                                    entry.file_name.as_str()
                                } else {
                                    entry.design_name.as_str()
                                };
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let preview_btn =
                                            egui::Button::new(format!("{} Preview", icons::EYE))
                                                .selected(is_active);
                                        if ui
                                            .add(preview_btn)
                                            .on_hover_text(format!(
                                                "Load {} ({} bytes) into the canvas",
                                                entry.path, entry.size_bytes
                                            ))
                                            .clicked()
                                        {
                                            preview_request = Some((
                                                inspection.device.clone(),
                                                inspection.slot,
                                                entry.clone(),
                                            ));
                                        }
                                        ui.with_layout(
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.add(egui::Label::new(display).truncate())
                                                    .on_hover_text(display);
                                            },
                                        );
                                    },
                                );
                            });
                        }
                    } else {
                        ui.label(menu.design_names.join(", "));
                    }
                }
                if inspection.design_names.is_empty()
                    && inspection.menus.iter().all(|m| m.designs.is_empty())
                {
                    ui.label(egui::RichText::new("No designs found on this slot.").weak());
                }
            };

            // Read-only slot breakdown when no local folder is active
            if self.disk_root.is_none() {
                if inspection.designer1_disk {
                    ui.add_space(4.0);
                    show_slot_design_browser(ui);
                } else if !inspection.files.is_empty() {
                    ui.label(
                        egui::RichText::new(format!("Files on slot: {}", inspection.files.len()))
                            .weak(),
                    );
                }
                return;
            }

            ui.add_space(4.0);
            let existing_names = if let Some(menu_index) = target_menu {
                let menu = inspection.menu(menu_index);
                if let Some(label) = menu.and_then(|menu| menu.label.as_deref()) {
                    ui.label(format!("Menu {menu_index} label: {label}"));
                }
                let names = menu.map(|menu| menu.design_names.as_slice()).unwrap_or(&[]);
                ui.label(format!("Menu {menu_index} · {}", design_count(names.len())));
                if !inspection.designer1_disk {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        "A complete Designer 1 disk is required to replace one menu.",
                    );
                }
                names
            } else {
                ui.label(format!(
                    "{} on this slot",
                    design_count(inspection.design_names.len())
                ));
                inspection.design_names.as_slice()
            };

            let comparison = compare_design_names(existing_names, &expected);
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new(format!(
                        "{} {} replaced",
                        icons::ARROWS_CLOCKWISE,
                        comparison.replaced.len()
                    ))
                    .monospace(),
                );
                ui.label(
                    egui::RichText::new(format!(
                        "{} {} added",
                        icons::PLUS,
                        comparison.added.len()
                    ))
                    .monospace()
                    .color(theme.success_fg),
                );
                let rem_color = if comparison.removed.is_empty() {
                    ui.visuals().weak_text_color()
                } else {
                    ui.visuals().warn_fg_color
                };
                ui.label(
                    egui::RichText::new(format!(
                        "{} {} removed",
                        icons::MINUS,
                        comparison.removed.len()
                    ))
                    .monospace()
                    .color(rem_color),
                );
            });

            show_slot_design_group(ui, "Will be replaced", &comparison.replaced, None);
            show_slot_design_group(ui, "Will be added", &comparison.added, None);
            let removed_heading = target_menu
                .map(|index| format!("Only in Menu {index} — will be removed"))
                .unwrap_or_else(|| "Only on current slot — will be removed".to_owned());
            show_slot_design_group(
                ui,
                &removed_heading,
                &comparison.removed,
                Some(ui.visuals().warn_fg_color),
            );

            if inspection.designer1_disk && !inspection.design_names.is_empty() {
                ui.add_space(4.0);
                egui::CollapsingHeader::new(format!(
                    "Browse slot files ({})",
                    design_count(inspection.design_names.len())
                ))
                .id_salt("gotek_browse_slot_files")
                .show(ui, |ui| {
                    show_slot_design_browser(ui);
                });
            }
        });

        if return_to_folder {
            self.restore_stashed_folder();
        }
        if let Some((device, slot, entry)) = preview_request {
            self.preview_gotek_slot_design(&device, slot, &entry);
        }
        if let Some((device, slot)) = save_img_req {
            self.save_gotek_slot_image(&device, slot);
        }
        if let Some((device, slot)) = extract_req {
            self.extract_gotek_slot_to_folder(&device, slot);
        }
    }

    fn remember_open_dir(&mut self, path: &Path) {
        if path.is_dir() {
            self.last_open_dir = path.to_path_buf();
            if self.persist_settings {
                self.save_settings();
            }
        }
    }
}

fn merge_reloaded_disk_designs(
    reloaded: Vec<DiskDesignInput>,
    previous_items: &[DiskDesignInput],
) -> Vec<DiskDesignInput> {
    let mut by_source: HashMap<PathBuf, DiskDesignInput> = reloaded
        .into_iter()
        .map(|item| (item.source.clone(), item))
        .collect();
    let mut ordered = Vec::with_capacity(by_source.len());
    for prev in previous_items {
        if let Some(mut item) = by_source.remove(&prev.source) {
            if !prev.label.trim().is_empty() {
                item.label = prev.label.clone();
                item.design.name = prev.label.clone();
            }
            for (idx, prev_thread) in prev.design.threads.iter().enumerate() {
                if prev_thread.has_shv_override()
                    && let Some(new_thread) = item.design.threads.get_mut(idx)
                    && let Some(updated) =
                        new_thread.with_shv_override(prev_thread.shv_color().index)
                {
                    *new_thread = updated;
                }
            }
            ordered.push(item);
        }
    }
    let mut leftovers: Vec<DiskDesignInput> = by_source.into_values().collect();
    leftovers.sort_by_key(|item| item.slot);
    ordered.extend(leftovers);
    for (idx, item) in ordered.iter_mut().enumerate() {
        item.slot = (idx + 1) as u8;
    }
    ordered
}

fn write_and_verify_slot(
    device: &Path,
    slot: u16,
    image: &Path,
    tx: &Sender<GotekWriteUpdate>,
) -> anyhow::Result<()> {
    let _ = tx.send(GotekWriteUpdate::Progress {
        fraction: 0.55,
        message: "Writing disk…".to_owned(),
    });
    write_slot(device, slot, image)?;
    let _ = tx.send(GotekWriteUpdate::Progress {
        fraction: 0.85,
        message: "Verifying…".to_owned(),
    });
    let verify = verify_slot(device, slot, image)?;
    if !verify.ok {
        anyhow::bail!(
            "Gotek slot verification failed: local {} device {}",
            verify.local_sha256,
            verify.device_sha256
        );
    }
    Ok(())
}

fn build_rotated_4bpp_color_image(pixels: &[u8], width: usize, height: usize) -> ColorImage {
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

fn paint_color_dot(ui: &mut egui::Ui, fill: Color32, stroke: Stroke) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
    ui.painter().circle(rect.center(), 4.5, fill, stroke);
}

fn pixel_perfect_lcd_size(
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

fn snap_rect_to_pixels(rect: Rect, ppp: f32) -> Rect {
    let x = (rect.left() * ppp).round() / ppp;
    let y = (rect.top() * ppp).round() / ppp;
    Rect::from_min_size(Pos2::new(x, y), rect.size())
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

fn advance_slot_number(slot: u16, slot_limit: u16) -> u16 {
    if slot + 1 < slot_limit { slot + 1 } else { 0 }
}

fn slot_is_available(inspection: &SlotInspection) -> bool {
    !inspection.valid_fat12_1440 || !inspection.designer1_disk || inspection.design_names.is_empty()
}

#[derive(Debug, Default, PartialEq, Eq)]
struct GotekSlotComparison {
    replaced: Vec<String>,
    added: Vec<String>,
    removed: Vec<String>,
}

fn compare_design_names(existing: &[String], expected: &[String]) -> GotekSlotComparison {
    let existing = design_name_map(existing);
    let expected = design_name_map(expected);
    let mut comparison = GotekSlotComparison::default();

    for (key, expected_names) in &expected {
        let existing_count = existing.get(key).map_or(0, Vec::len);
        let replaced_count = existing_count.min(expected_names.len());
        comparison
            .replaced
            .extend(expected_names[..replaced_count].iter().cloned());
        comparison
            .added
            .extend(expected_names[replaced_count..].iter().cloned());
    }
    for (key, existing_names) in &existing {
        let expected_count = expected.get(key).map_or(0, Vec::len);
        let replaced_count = expected_count.min(existing_names.len());
        comparison
            .removed
            .extend(existing_names[replaced_count..].iter().cloned());
    }

    comparison
        .replaced
        .sort_by_key(|name| name.to_ascii_uppercase());
    comparison
        .added
        .sort_by_key(|name| name.to_ascii_uppercase());
    comparison
        .removed
        .sort_by_key(|name| name.to_ascii_uppercase());
    comparison
}

fn design_name_map(names: &[String]) -> BTreeMap<String, Vec<String>> {
    let mut grouped = BTreeMap::<String, Vec<String>>::new();
    for name in names {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        grouped
            .entry(name.to_ascii_uppercase())
            .or_default()
            .push(name.to_owned());
    }
    grouped
}

fn show_slot_design_group(
    ui: &mut egui::Ui,
    heading: &str,
    designs: &[String],
    color: Option<Color32>,
) {
    if designs.is_empty() {
        return;
    }
    ui.add_space(4.0);
    let heading = egui::RichText::new(format!("{heading} ({})", designs.len())).strong();
    if let Some(color) = color {
        ui.label(heading.color(color));
        for design in designs {
            ui.label(egui::RichText::new(format!("• {design}")).color(color));
        }
    } else {
        ui.label(heading);
        for design in designs {
            ui.label(format!("• {design}"));
        }
    }
}

fn file_snapshot(path: PathBuf) -> Option<FolderFileSnapshot> {
    let meta = fs::metadata(&path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let modified_ns = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos());
    Some(FolderFileSnapshot {
        path,
        modified_ns,
        len: meta.len(),
    })
}

fn is_generated_preview_svg_file(path: &Path) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut buf = [0u8; 1024];
    let Ok(n) = std::io::Read::read(&mut file, &mut buf) else {
        return false;
    };
    let head = String::from_utf8_lossy(&buf[..n]);
    head.contains("data-designer1-generated=")
}

fn snapshot_folder_design_files(root: &Path) -> Vec<FolderFileSnapshot> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let is_d1_toml = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.to_ascii_lowercase().ends_with(".d1.toml"));
        let is_svg = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"));
        if !(is_supported_design_path(&path) || is_d1_toml) {
            continue;
        }
        if is_svg && is_generated_preview_svg_file(&path) {
            continue;
        }
        if let Some(snap) = file_snapshot(path) {
            out.push(snap);
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

fn snapshot_single_source_files(path: &Path) -> Vec<FolderFileSnapshot> {
    let mut out = Vec::new();
    if let Some(snap) = file_snapshot(path.to_path_buf()) {
        out.push(snap);
    }
    if is_svg_path(path) {
        let sidecar = sidecar_recipe_path(path);
        if let Some(snap) = file_snapshot(sidecar) {
            out.push(snap);
        }
    }
    out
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

fn initial_open_dir() -> PathBuf {
    #[cfg(not(test))]
    {
        if let Some(dir) = GuiSettings::load()
            .last_open_dir
            .filter(|path| path.is_dir())
        {
            return dir;
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

#[cfg(target_os = "windows")]
fn settings_path() -> Option<PathBuf> {
    windows_settings_path(std::env::var_os("LOCALAPPDATA"))
}

#[cfg(target_os = "windows")]
fn windows_settings_path(local_app_data: Option<std::ffi::OsString>) -> Option<PathBuf> {
    local_app_data
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .map(|path| path.join(SETTINGS_DIR).join(SETTINGS_FILE))
}

#[cfg(not(target_os = "windows"))]
fn settings_path() -> Option<PathBuf> {
    let cache_home = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .map(|home| home.join(".local").join("cache"))
        })?;
    Some(cache_home.join(SETTINGS_DIR).join(SETTINGS_FILE))
}

impl GuiSettings {
    fn load() -> Self {
        settings_path()
            .map(|path| Self::load_from(&path))
            .unwrap_or_default()
    }

    fn load_from(settings_path: &Path) -> Self {
        let mut settings = Self::default();
        let mut saw_density = false;
        if fs::read_to_string(settings_path).ok().is_none() {
            if let Ok(legacy) = fs::read_to_string(settings_path.with_file_name("density"))
                && let Some(d) = Density::parse(&legacy)
            {
                settings.density = d;
            }
            return settings;
        }
        let Ok(contents) = fs::read_to_string(settings_path) else {
            return settings;
        };

        let mut in_recent_array = false;
        for raw_line in contents.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if in_recent_array {
                if let Some(before_end) = line.strip_suffix(']') {
                    push_parsed_toml_paths(before_end, &mut settings.recent_paths);
                    in_recent_array = false;
                } else {
                    push_parsed_toml_paths(line, &mut settings.recent_paths);
                }
                continue;
            }
            let Some((raw_key, raw_val)) = line.split_once('=') else {
                continue;
            };
            let key = raw_key.trim();
            let val = raw_val.trim();
            match key {
                "last_open_dir" => {
                    if let Some(parsed) = parse_toml_string(val) {
                        settings.last_open_dir = Some(PathBuf::from(parsed));
                    }
                }
                "density" => {
                    if let Some(parsed) = parse_toml_string(val)
                        && let Some(d) = Density::parse(&parsed)
                    {
                        settings.density = d;
                        saw_density = true;
                    }
                }
                "dark_mode" => {
                    if let Some(b) = parse_toml_bool(val) {
                        settings.dark_mode = b;
                    }
                }
                "canvas_backdrop" => {
                    if let Some(parsed) = parse_toml_string(val)
                        && let Some(backdrop) = CanvasBackdrop::parse(&parsed)
                    {
                        settings.canvas_backdrop = backdrop;
                    }
                }
                "cloth_color" => {
                    if let Some(rgb) = parse_toml_string(val).and_then(|s| Rgb::parse(&s)) {
                        settings.cloth_color = rgb;
                    }
                }
                "fabric_material" => {
                    if let Some(parsed) = parse_toml_string(val)
                        && let Ok(mat) = parsed.parse::<FabricMaterial>()
                    {
                        settings.fabric_material = mat;
                    }
                }
                "thread_finish" => {
                    if let Some(parsed) = parse_toml_string(val)
                        && let Ok(fin) = parsed.parse::<ThreadFinish>()
                    {
                        settings.thread_finish = fin;
                    }
                }
                "thread_brand" => {
                    if let Some(parsed) = parse_toml_string(val)
                        && let Ok(brand) = parsed.parse::<ThreadBrand>()
                    {
                        settings.thread_brand = brand;
                    }
                }
                "auto_reload_folder" => {
                    if let Some(b) = parse_toml_bool(val) {
                        settings.auto_reload_folder = b;
                    }
                }
                "live_watch" => {
                    if let Some(b) = parse_toml_bool(val) {
                        settings.live_watch = b;
                    }
                }
                "playback_speed" => {
                    if let Some(parsed) = parse_toml_string(val)
                        && let Some(speed) = PlaybackSpeed::parse(&parsed)
                    {
                        settings.playback_speed = speed;
                    }
                }
                "pause_on_stop" => {
                    if let Some(b) = parse_toml_bool(val) {
                        settings.pause_on_stop = b;
                    }
                }
                "recent_paths" => {
                    if let Some(after_open) = val.strip_prefix('[') {
                        if let Some(inner) = after_open.strip_suffix(']') {
                            push_parsed_toml_paths(inner, &mut settings.recent_paths);
                        } else {
                            push_parsed_toml_paths(after_open, &mut settings.recent_paths);
                            in_recent_array = true;
                        }
                    }
                }
                _ => {}
            }
        }

        if !saw_density
            && let Ok(legacy) = fs::read_to_string(settings_path.with_file_name("density"))
            && let Some(d) = Density::parse(&legacy)
        {
            settings.density = d;
        }
        settings.recent_paths.truncate(MAX_RECENT_PATHS);
        settings
    }

    fn save(&self) -> std::io::Result<()> {
        let Some(path) = settings_path() else {
            return Ok(());
        };
        self.save_to(&path)
    }

    fn save_to(&self, settings_path: &Path) -> std::io::Result<()> {
        if let Some(parent) = settings_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = String::new();
        if let Some(dir) = &self.last_open_dir {
            out.push_str(&format!(
                "last_open_dir = \"{}\"\n",
                escape_toml_string(&dir.display().to_string())
            ));
        }
        out.push_str(&format!("density = \"{}\"\n", self.density.label()));
        out.push_str(&format!("dark_mode = {}\n", self.dark_mode));
        out.push_str(&format!(
            "canvas_backdrop = \"{}\"\n",
            self.canvas_backdrop.toml_key()
        ));
        out.push_str(&format!("cloth_color = \"{}\"\n", self.cloth_color));
        out.push_str(&format!(
            "fabric_material = \"{}\"\n",
            fabric_material_key(self.fabric_material)
        ));
        out.push_str(&format!(
            "thread_finish = \"{}\"\n",
            thread_finish_key(self.thread_finish)
        ));
        out.push_str(&format!(
            "thread_brand = \"{}\"\n",
            self.thread_brand.slug()
        ));
        out.push_str(&format!(
            "auto_reload_folder = {}\n",
            self.auto_reload_folder
        ));
        out.push_str(&format!("live_watch = {}\n", self.live_watch));
        out.push_str(&format!(
            "playback_speed = \"{}\"\n",
            self.playback_speed.label()
        ));
        out.push_str(&format!("pause_on_stop = {}\n", self.pause_on_stop));
        out.push_str("recent_paths = [\n");
        for recent in self.recent_paths.iter().take(MAX_RECENT_PATHS) {
            out.push_str(&format!(
                "  \"{}\",\n",
                escape_toml_string(&recent.display().to_string())
            ));
        }
        out.push_str("]\n");
        fs::write(settings_path, out)
    }
}

#[cfg(test)]
fn load_last_open_dir_from(settings_path: &Path) -> Option<PathBuf> {
    GuiSettings::load_from(settings_path).last_open_dir
}

#[cfg(test)]
fn save_last_open_dir_to(settings_path: &Path, path: &Path) -> std::io::Result<()> {
    let mut settings = GuiSettings::load_from(settings_path);
    settings.last_open_dir = Some(path.to_path_buf());
    settings.save_to(settings_path)
}

fn push_parsed_toml_paths(slice: &str, out: &mut Vec<PathBuf>) {
    let trimmed = slice.trim().trim_end_matches(',').trim();
    if trimmed.is_empty() {
        return;
    }
    if let Some(parsed) = parse_toml_string(trimmed) {
        let pb = PathBuf::from(parsed);
        if !out.contains(&pb) {
            out.push(pb);
        }
        return;
    }
    // Support comma-separated quoted entries on one line
    let mut rest = trimmed;
    while !rest.is_empty() {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
        if !rest.starts_with('"') {
            break;
        }
        let Some(parsed) = parse_toml_string_prefix(rest) else {
            break;
        };
        let (value, consumed) = parsed;
        let pb = PathBuf::from(value);
        if !out.contains(&pb) {
            out.push(pb);
        }
        rest = &rest[consumed..];
    }
}

fn parse_toml_bool(value: &str) -> Option<bool> {
    match value.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn parse_toml_string_prefix(value: &str) -> Option<(String, usize)> {
    let mut chars = value.char_indices();
    if chars.next()?.1 != '"' {
        return None;
    }
    let mut out = String::new();
    let mut escaped = false;
    for (idx, ch) in chars {
        if escaped {
            out.push(match ch {
                '"' => '"',
                '\\' => '\\',
                'n' => '\n',
                't' => '\t',
                other => other,
            });
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return Some((out, idx + ch.len_utf8()));
        } else {
            out.push(ch);
        }
    }
    None
}

fn parse_toml_string(value: &str) -> Option<String> {
    parse_toml_string_prefix(value.trim()).map(|(out, _)| out)
}

fn escape_toml_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn fabric_material_key(material: FabricMaterial) -> &'static str {
    match material {
        FabricMaterial::Linen => "linen",
        FabricMaterial::Denim => "denim",
        FabricMaterial::Terry => "terry",
        FabricMaterial::Velvet => "velvet",
        FabricMaterial::Canvas => "canvas",
    }
}

fn thread_finish_key(finish: ThreadFinish) -> &'static str {
    match finish {
        ThreadFinish::Rayon => "rayon",
        ThreadFinish::Polyester => "polyester",
        ThreadFinish::Cotton => "cotton",
        ThreadFinish::Metallic => "metallic",
    }
}

fn temp_gotek_image_path(slot: u16) -> PathBuf {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    std::env::temp_dir().join(format!(
        "designer1-gotek-slot-{slot:03}-{}-{nonce}.img",
        std::process::id()
    ))
}

fn temp_gotek_stage_dir(slot: u16) -> PathBuf {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    std::env::temp_dir().join(format!(
        "designer1-gotek-stage-{slot:03}-{}-{nonce}",
        std::process::id()
    ))
}

struct PathView {
    show_cm_grid: bool,
    show_jumps: bool,
    /// Shared with the 3D view.
    show_guides: bool,
    color_mode: CanvasColorMode,
    backdrop: CanvasBackdrop,
    hoop_preset: HoopPreset,
    zoom: f32,
    pan: Vec2,
    pending_focus_mm: Option<(f32, f32)>,
    focus_marker: Option<(f32, f32, Instant)>,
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
    fn fit(&mut self) {
        self.zoom = 1.0;
        self.pan = Vec2::ZERO;
    }

    fn controls(&mut self, ui: &mut egui::Ui, params: &CanvasViewParams<'_>, narrow: bool) {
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

struct CanvasViewParams<'a> {
    resizing: bool,
    theme: &'a StudioTheme,
    slot_tag: &'a str,
    stats: &'a DesignStats,
    density: &'a DensityMap,
    boundaries: &'a [ColorStopBoundary],
    estimated_seconds: f64,
    playback_speed: PlaybackSpeed,
    pause_on_stop: bool,
    solo_thread: Option<usize>,
    thread_indices: &'a [usize],
    stitch_steps: &'a [ShvStep],
    svg_elements: &'a [SvgElementSummary],
    /// Empty while guides are switched off.
    guides: &'a [Guide],
    has_guides: bool,
    selected_svg_element: Option<&'a str>,
    hovered_svg_element: Option<&'a str>,
    routing_report: Option<&'a SvgCompileReport>,
}

#[derive(Default)]
struct CanvasAction {
    toggle_play: bool,
    hover_mm: Option<(f32, f32)>,
    jump_stop: Option<isize>,
    set_speed: Option<PlaybackSpeed>,
    toggle_pause_on_stop: bool,
    clicked_svg_element: Option<String>,
    route_target: Option<crate::svg::ElementOverride>,
}

/// Trace guide shapes over the stitches. Only convex shapes get their fill,
/// because the painter cannot fill others correctly.
fn draw_guides(painter: &egui::Painter, guides: &[Guide], map: impl Fn(f32, f32) -> Pos2) {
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

fn is_convex(points: &[[f32; 2]]) -> bool {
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

fn editable_route(el: &SvgElementSummary) -> bool {
    el.satin_ends.is_some()
        || matches!(
            el.effective_kind,
            StitchKindChoice::Running | StitchKindChoice::Bean | StitchKindChoice::Tatami
        )
}

fn draw_route_handles(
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

fn draw_design_path(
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

fn draw_canvas(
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

fn heatmap_color(len_mm: f32, dimmed: bool) -> Color32 {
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

fn effective_canvas_thread_color(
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

fn draw_dashed_rect(painter: &egui::Painter, rect: Rect, stroke: Stroke) {
    let tl = rect.left_top();
    let tr = rect.right_top();
    let br = rect.right_bottom();
    let bl = rect.left_bottom();
    draw_dotted_line(painter, tl, tr, stroke);
    draw_dotted_line(painter, tr, br, stroke);
    draw_dotted_line(painter, br, bl, stroke);
    draw_dotted_line(painter, bl, tl, stroke);
}

fn draw_cm_grid(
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

fn clipped_segment(rect: Rect, a: Pos2, b: Pos2) -> Option<[Pos2; 2]> {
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

fn mm(units: i32) -> String {
    format!("{:.1}", units as f32 * 0.1)
}

fn draw_dotted_line(painter: &egui::Painter, start: Pos2, end: Pos2, stroke: Stroke) {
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

fn thread_color(design: &Design, index: usize, apply_override: bool) -> Color32 {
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

fn mhv_preview_color(value: u8) -> Color32 {
    let [r, g, b] = DESIGNER1_PALETTE
        .get(value as usize)
        .copied()
        .unwrap_or([30, 30, 30]);
    Color32::from_rgb(r, g, b)
}

fn decode_4bpp_preview(preview_bytes: &[u8], width: usize, height: usize) -> Vec<u8> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{StitchPoint, Thread};

    #[test]
    fn toml_path_string_round_trips_quotes_and_backslashes() {
        let path = r#"/tmp/designer "one"\folder"#;
        let encoded = format!("\"{}\"", escape_toml_string(path));
        assert_eq!(parse_toml_string(&encoded).as_deref(), Some(path));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_settings_use_local_app_data() {
        let path = windows_settings_path(Some(r"C:\Users\Test User\AppData\Local".into())).unwrap();
        assert_eq!(
            path,
            PathBuf::from(r"C:\Users\Test User\AppData\Local\designer1-rs\gui.toml")
        );
        assert_eq!(windows_settings_path(None), None);
        assert_eq!(windows_settings_path(Some("".into())), None);
    }

    #[test]
    fn persisted_directory_round_trips_windows_paths() {
        let dir = std::env::temp_dir().join(format!(
            "designer1-settings-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let settings = dir.join("nested/gui.toml");
        let path = PathBuf::from(r#"D:\刺繍 designs\folder "one""#);
        assert_eq!(load_last_open_dir_from(&settings), None);
        save_last_open_dir_to(&settings, &path).unwrap();
        assert_eq!(load_last_open_dir_from(&settings), Some(path));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn design_comparison_classifies_replacements_additions_and_removals() {
        let existing = vec![
            "Flowers".to_owned(),
            "Bird".to_owned(),
            "Bird".to_owned(),
            "Old Design".to_owned(),
        ];
        let expected = vec![
            "flowers".to_owned(),
            "Bird".to_owned(),
            "New Design".to_owned(),
        ];

        let comparison = compare_design_names(&existing, &expected);
        assert_eq!(
            comparison.replaced,
            vec!["Bird".to_owned(), "flowers".to_owned()]
        );
        assert_eq!(comparison.added, vec!["New Design".to_owned()]);
        assert_eq!(
            comparison.removed,
            vec!["Bird".to_owned(), "Old Design".to_owned()]
        );
    }

    #[test]
    fn slot_navigation_wraps_for_scans() {
        assert_eq!(advance_slot_number(0, 3), 1);
        assert_eq!(advance_slot_number(2, 3), 0);
    }

    #[test]
    fn availability_includes_unformatted_non_designer_and_design_free_slots() {
        let inspection =
            |valid_fat12_1440, designer1_disk, design_names: Vec<&str>| SlotInspection {
                device: PathBuf::from("bank.img"),
                slot: 1,
                valid_fat12_1440,
                designer1_disk,
                label: None,
                disk_title: None,
                files: Vec::new(),
                design_names: design_names.into_iter().map(str::to_owned).collect(),
                menus: Vec::new(),
            };

        assert!(slot_is_available(&inspection(false, false, vec![])));
        assert!(slot_is_available(&inspection(true, false, vec![])));
        assert!(slot_is_available(&inspection(true, true, vec![])));
        assert!(!slot_is_available(&inspection(true, true, vec!["Flowers"])));
    }

    #[test]
    fn cached_slot_is_reused_until_forced_refresh() {
        let mut app = Designer1App {
            gotek_device_path: "bank.img".to_owned(),
            gotek_slot: 7,
            ..Default::default()
        };
        let cached = SlotInspection {
            device: PathBuf::from("bank.img"),
            slot: 7,
            valid_fat12_1440: true,
            designer1_disk: true,
            label: Some("DESIGNER1".to_owned()),
            disk_title: None,
            files: Vec::new(),
            design_names: vec!["Flowers".to_owned()],
            menus: Vec::new(),
        };
        app.gotek_slot_cache
            .insert((cached.device.clone(), cached.slot), cached.clone());

        app.schedule_gotek_slot_inspection(GOTEK_INSPECTION_DEBOUNCE);
        assert_eq!(
            app.gotek_slot_inspection
                .as_ref()
                .map(|inspection| &inspection.design_names),
            Some(&cached.design_names)
        );
        assert!(app.gotek_inspection_due.is_none());

        app.force_gotek_slot_inspection();
        assert!(app.gotek_slot_inspection.is_none());
        assert!(app.gotek_inspection_due.is_some());
        assert!(
            !app.gotek_slot_cache
                .contains_key(&(PathBuf::from("bank.img"), 7))
        );
    }

    #[test]
    fn canvas_resize_waits_for_the_last_size_change() {
        let ctx = egui::Context::default();
        let mut resize = CanvasResize::default();
        let mut active = |width, time| {
            let mut active = false;
            let _ = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 480.0))),
                    time: Some(time),
                    ..Default::default()
                },
                |ui| active = resize.active(ui),
            );
            active
        };
        assert!(!active(640.0, 0.0));
        assert!(active(650.0, 0.01));
        assert!(active(660.0, 0.08));
        assert!(active(660.0, 0.12));
        assert!(!active(660.0, 0.20));
    }

    pub(super) fn sample_design(name: &str, max_abs_coord: i32) -> Design {
        Design {
            name: name.to_owned(),
            threads: vec![Thread::from_parts(
                Some("#df5bd7".to_owned()),
                None,
                None,
                None,
            )],
            points: vec![
                StitchPoint {
                    x: -max_abs_coord,
                    y: -max_abs_coord,
                    command: StitchCommand::Jump,
                },
                StitchPoint {
                    x: max_abs_coord,
                    y: max_abs_coord,
                    command: StitchCommand::Stitch,
                },
                StitchPoint {
                    x: 0,
                    y: 0,
                    command: StitchCommand::End,
                },
            ],
        }
    }

    #[test]
    fn only_convex_guides_are_filled() {
        let ring = |step: f32, n: usize| -> Vec<[f32; 2]> {
            (0..n).map(|i| Vec2::angled(i as f32 * step).into()).collect()
        };
        let tau = std::f32::consts::TAU;
        let mut circle = ring(tau / 40.0, 40);
        circle.push(circle[0]);
        assert!(is_convex(&circle));
        // Straight sides with an extra point, in the opposite direction.
        assert!(is_convex(&[[0., 0.], [0., 5.], [0., 9.], [4., 9.], [4., 0.]]));
        assert!(!is_convex(&[[0., 0.], [4., 0.], [1., 1.], [0., 4.]]));
        // A pentagram always turns the same way but overlaps itself.
        assert!(!is_convex(&ring(tau * 0.4, 5)));
    }

    #[test]
    fn preview_shortcuts_preserve_path_view_and_playback() {
        let mut app = Designer1App::default();
        app.rebuild_from_design(sample_design("Preview", 50))
            .unwrap();
        app.path_view.zoom = 2.0;
        let ctx = egui::Context::default();
        let key = |app: &mut Designer1App, key| {
            let events = [true, false].map(|pressed| egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
            let _ = ctx.run_ui(
                egui::RawInput {
                    events: events.into(),
                    ..Default::default()
                },
                |_| app.handle_keyboard_shortcuts(&ctx),
            );
        };
        key(&mut app, Key::V);
        assert!(app.embroidery.enabled);
        key(&mut app, Key::F);
        assert_eq!(app.path_view.zoom, 2.0);
        key(&mut app, Key::ArrowLeft);
        key(&mut app, Key::V);
        assert!(!app.embroidery.enabled);
        assert_eq!(app.visible_stitches, app.stitch_steps.len() - 1);
        key(&mut app, Key::V);
        let path_jumps = app.path_view.show_jumps;
        key(&mut app, Key::J);
        assert!(app.embroidery.enabled);
        assert_eq!(app.path_view.show_jumps, path_jumps);
        key(&mut app, Key::U);
        assert!(app.embroidery.enabled);
        assert!(!app.path_view.show_guides);
        key(&mut app, Key::H);
        assert!(!app.embroidery.enabled);
        assert_eq!(app.path_view.color_mode, CanvasColorMode::Machine4Bpp);
    }

    pub(super) fn preview_gpu() -> Option<eframe::egui_wgpu::RenderState> {
        use eframe::{egui_wgpu, wgpu};
        let gpu = match pollster::block_on(egui_wgpu::RenderState::create(
            &Default::default(),
            &wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env()),
            None,
            Default::default(),
        )) {
            Ok(gpu) => gpu,
            Err(egui_wgpu::WgpuError::RequestAdapterError(err)) => {
                eprintln!("Skipping GPU preview test because no adapter is available ({err})");
                return None;
            }
            Err(err) => panic!("{err}"),
        };
        let adapter = gpu.adapter.get_info();
        eprintln!("Testing {} on {:?}", adapter.name, adapter.backend);
        Some(gpu)
    }

    #[test]
    fn preview_renders_and_releases_resized_textures_when_wgpu_is_available() {
        use eframe::wgpu;
        let Some(gpu) = preview_gpu() else { return };
        let ctx = egui::Context::default();
        let mut app = Designer1App::default();
        app.embroidery.gpu = Some(gpu.clone());
        app.embroidery.enabled = true;
        let theme = StudioTheme::for_mode(app.dark_mode);
        let paint = |app: &mut Designer1App, width, time| {
            let input = egui::RawInput {
                time: Some(time),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 480.0))),
                ..Default::default()
            };
            let frame = ctx.run_ui(input, |ui| app.show_central_canvas(ui, &theme));
            let meshes = ctx.tessellate(frame.shapes, frame.pixels_per_point);
            meshes
                .iter()
                .find_map(|job| match &job.primitive {
                    egui::epaint::Primitive::Mesh(mesh)
                        if matches!(mesh.texture_id, egui::TextureId::User(_)) =>
                    {
                        Some(mesh.texture_id)
                    }
                    _ => None,
                })
                .expect("a native embroidery texture")
        };
        app.rebuild_from_design(sample_design("Small", 50)).unwrap();
        let original = paint(&mut app, 640.0, 0.0);
        assert_eq!(paint(&mut app, 680.0, 0.02), original);
        assert_eq!(paint(&mut app, 720.0, 0.04), original);
        let settled = paint(&mut app, 720.0, 0.20);
        assert_ne!(settled, original);
        assert!(gpu.renderer.read().texture(&original).is_none());
        app.set_visible_stitches_manual(0);
        assert_eq!(paint(&mut app, 720.0, 0.21), settled);
        app.rebuild_from_design(sample_design("Large", 750))
            .unwrap();
        let resized = paint(&mut app, 760.0, 0.22);
        assert_ne!(settled, resized);
        assert!(gpu.renderer.read().texture(&settled).is_none());
        assert!(gpu.renderer.read().texture(&resized).is_some());
        drop(app);
        assert!(gpu.renderer.read().texture(&resized).is_none());
        gpu.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
    }

    #[test]
    fn reordering_disk_designs_updates_slots_and_selection() {
        let mut app = Designer1App {
            disk_root: Some(PathBuf::from("disk")),
            disk_designs: vec![
                DiskDesignInput {
                    slot: 1,
                    source: PathBuf::from("a.json"),
                    label: "Alpha".to_owned(),
                    design: sample_design("Alpha", 100),
                },
                DiskDesignInput {
                    slot: 2,
                    source: PathBuf::from("b.json"),
                    label: "Beta".to_owned(),
                    design: sample_design("Beta", 100),
                },
            ],
            selected_disk_index: Some(1),
            ..Default::default()
        };

        app.move_selected_disk_design(-1);
        assert_eq!(app.selected_disk_index, Some(0));
        assert_eq!(app.disk_designs[0].label, "Beta");
        assert_eq!(app.disk_designs[0].slot, 1);
        assert_eq!(app.disk_designs[1].label, "Alpha");
        assert_eq!(app.disk_designs[1].slot, 2);
    }

    #[test]
    fn folders_past_six_designs_page_through_menus() {
        let mut app = Designer1App {
            disk_root: Some(PathBuf::from("disk")),
            disk_designs: (1..=8)
                .map(|slot| DiskDesignInput {
                    slot,
                    source: PathBuf::from(format!("{slot}.json")),
                    label: format!("D{slot}"),
                    design: sample_design("D", 100),
                })
                .collect(),
            ..Default::default()
        };
        app.select_disk_design(5);
        app.mhv_texture_dirty = false;
        assert_eq!(app.viewed_menu_range(), 0..6);
        assert_eq!(app.active_slot_badge(), "DES01_06");

        app.move_selected_disk_design(1);
        assert_eq!(app.viewed_menu(), 2);
        assert_eq!(app.viewed_menu_range(), 6..8);
        assert_eq!(app.active_slot_badge(), "DES02_01");
        assert!(app.mhv_texture_dirty);

        app.mhv_texture_dirty = false;
        app.select_disk_design(0);
        assert!(app.mhv_texture_dirty);

        // Each targeted menu receives its own share of a spilled folder.
        app.gotek_export_mode = GotekExportMode::Menu2;
        assert_eq!(app.gotek_scope_designs().len(), 2);
        app.gotek_export_mode = GotekExportMode::Menu3;
        assert!(app.gotek_scope_designs().is_empty());
        app.gotek_export_mode = GotekExportMode::SingleMenu;
        assert_eq!(app.gotek_scope_designs().len(), 8);

        // Six or fewer can still be sent to any menu.
        app.disk_designs.truncate(6);
        app.gotek_export_mode = GotekExportMode::Menu3;
        assert_eq!(app.gotek_scope_designs().len(), 6);

        let ctx = egui::Context::default();
        ctx.set_fonts(build_font_definitions());
        app.apply_visuals(&ctx);
        for view in [LcdView::MhvGrid, LcdView::PhvRoot] {
            app.lcd_view = view;
            let _ = ctx.run_ui(egui::RawInput::default(), |ui| app.show_app_ui(ui));
            check_narrow_layout(&mut app);
        }
    }

    #[test]
    fn renaming_disk_design_updates_slot_label_and_export_default() {
        let mut app = Designer1App {
            disk_root: Some(PathBuf::from("disk")),
            disk_designs: vec![DiskDesignInput {
                slot: 1,
                source: PathBuf::from("a.json"),
                label: "Alpha".to_owned(),
                design: sample_design("Alpha", 100),
            }],
            ..Default::default()
        };
        app.select_disk_design(0);
        assert_eq!(app.default_shv_export_filename(), "ALPHA.SHV");

        app.name_override = "CustomOne".to_owned();
        app.apply_name_override_change();
        assert_eq!(app.disk_designs[0].label, "CustomOne");
        assert_eq!(app.design.as_ref().unwrap().name, "CustomOne");
        assert_eq!(app.default_shv_export_filename(), "CUSTOMONE.SHV");
    }

    #[test]
    fn hoop_fit_check_detects_in_and_out_of_bounds() {
        let inside = sample_design("inside", 450).stats();
        let outside = sample_design("outside", 550).stats();

        assert!(HoopPreset::Standard100.fits_design(&inside));
        assert!(!HoopPreset::Standard100.fits_design(&outside));
        assert!(HoopPreset::Large150x240.fits_design(&outside));
        assert!(HoopPreset::Off.fits_design(&outside));
    }

    #[test]
    fn destructive_gotek_write_requires_confirmation() {
        use crate::gotek::SlotMenuInspection;

        let mut app = Designer1App {
            disk_root: Some(PathBuf::from("disk")),
            disk_designs: vec![DiskDesignInput {
                slot: 1,
                source: PathBuf::from("a.json"),
                label: "Alpha".to_owned(),
                design: sample_design("Alpha", 100),
            }],
            gotek_device_path: "bank.img".to_owned(),
            gotek_slot: 1,
            gotek_export_mode: GotekExportMode::SingleMenu,
            gotek_slot_inspection: Some(SlotInspection {
                device: PathBuf::from("bank.img"),
                slot: 1,
                valid_fat12_1440: true,
                designer1_disk: true,
                label: Some("DESIGNER1".to_owned()),
                disk_title: None,
                files: Vec::new(),
                design_names: vec!["Alpha".to_owned(), "ExtraMenuDesign".to_owned()],
                menus: vec![
                    SlotMenuInspection {
                        index: 1,
                        label: Some("Menu 1".to_owned()),
                        files: Vec::new(),
                        design_names: vec!["Alpha".to_owned()],
                        designs: Vec::new(),
                    },
                    SlotMenuInspection {
                        index: 2,
                        label: Some("Menu 2".to_owned()),
                        files: Vec::new(),
                        design_names: vec!["ExtraMenuDesign".to_owned()],
                        designs: Vec::new(),
                    },
                ],
            }),
            ..Default::default()
        };

        assert!(app.gotek_write_warning().is_some());
        app.request_gotek_write();
        assert!(app.gotek_pending_confirm.is_some());
        assert!(app.gotek_write_job.is_none());

        // Switching to targeted Menu 1 mode preserves Menu 2 and matches Menu 1 cleanly.
        app.gotek_pending_confirm = None;
        app.gotek_export_mode = GotekExportMode::Menu1;
        assert!(app.gotek_write_warning().is_none());
    }

    #[test]
    fn phosphor_fonts_registered_for_proportional_and_monospace() {
        let fonts = build_font_definitions();
        assert!(fonts.font_data.contains_key("phosphor"));
        assert!(fonts.font_data["phosphor"].tweak.scale > 1.0);
        assert!(
            fonts.families[&egui::FontFamily::Proportional]
                .iter()
                .any(|name| name == "phosphor")
        );
        assert!(
            fonts.families[&egui::FontFamily::Monospace]
                .iter()
                .any(|name| name == "phosphor")
        );
    }

    #[test]
    fn smallest_fitting_hoop_picks_smallest_preset_and_caps_at_mega() {
        let fits_standard = sample_design("small", 450).stats();
        let fits_large = sample_design("large", 700).stats();
        let fits_mega_y_only = Design {
            name: "tall".to_owned(),
            threads: vec![Thread::from_parts(
                Some("#df5bd7".to_owned()),
                None,
                None,
                None,
            )],
            points: vec![
                StitchPoint {
                    x: -600,
                    y: -1500,
                    command: StitchCommand::Jump,
                },
                StitchPoint {
                    x: 600,
                    y: 1500,
                    command: StitchCommand::Stitch,
                },
                StitchPoint {
                    x: 0,
                    y: 0,
                    command: StitchCommand::End,
                },
            ],
        }
        .stats();
        let oversized = sample_design("oversized", 900).stats();

        assert_eq!(
            HoopPreset::smallest_fitting(&fits_standard),
            HoopPreset::Standard100
        );
        assert_eq!(
            HoopPreset::smallest_fitting(&fits_large),
            HoopPreset::Large150x240
        );
        assert_eq!(
            HoopPreset::smallest_fitting(&fits_mega_y_only),
            HoopPreset::Mega150x360
        );
        let fallback = HoopPreset::smallest_fitting(&oversized);
        assert_eq!(fallback, HoopPreset::Mega150x360);
        assert!(!fallback.fits_design(&oversized));
    }

    #[test]
    fn selecting_disk_design_auto_selects_smallest_fitting_hoop() {
        let mut app = Designer1App {
            disk_root: Some(PathBuf::from("disk")),
            disk_designs: vec![
                DiskDesignInput {
                    slot: 1,
                    source: PathBuf::from("small.json"),
                    label: "Small".to_owned(),
                    design: sample_design("Small", 450),
                },
                DiskDesignInput {
                    slot: 2,
                    source: PathBuf::from("large.json"),
                    label: "Large".to_owned(),
                    design: sample_design("Large", 700),
                },
            ],
            ..Default::default()
        };

        app.select_disk_design(0);
        assert_eq!(app.path_view.hoop_preset, HoopPreset::Standard100);

        app.select_disk_design(1);
        assert_eq!(app.path_view.hoop_preset, HoopPreset::Large150x240);

        // Re-selecting the same design (e.g. during rebuild) preserves manual hoop overrides.
        app.path_view.hoop_preset = HoopPreset::Mega150x360;
        app.select_disk_design(1);
        assert_eq!(app.path_view.hoop_preset, HoopPreset::Mega150x360);

        // Explicitly turning the hoop overlay off stays off when switching designs.
        app.path_view.hoop_preset = HoopPreset::Off;
        app.select_disk_design(0);
        assert_eq!(app.path_view.hoop_preset, HoopPreset::Off);
    }

    #[test]
    fn pixel_perfect_lcd_size_produces_exact_integer_physical_pixels() {
        for ppp in [1.0_f32, 1.25, 1.5, 2.0] {
            let (size, scale) = pixel_perfect_lcd_size(238.0, 244.0, 320.0, None, ppp, 1.0);
            assert_eq!(scale, scale.round());
            assert!(scale >= 1.0);
            let phys_w = size.x * ppp;
            let phys_h = size.y * ppp;
            assert!((phys_w - 238.0 * scale).abs() < 1e-4);
            assert!((phys_h - 244.0 * scale).abs() < 1e-4);
        }
        assert_eq!(format_duration(0.4), "0s");
        assert_eq!(format_duration(45.0), "45s");
        assert_eq!(format_duration(680.0), "11m 20s");
        assert_eq!(format_duration(3900.0), "1h 05m");
    }

    #[test]
    fn gui_settings_round_trips_all_preferences_and_recents() {
        let dir = tempfile::tempdir().unwrap();
        let settings_path = dir.path().join("designer1-rs/gui.toml");
        let settings = GuiSettings {
            last_open_dir: Some(PathBuf::from(r#"/tmp/embroidery "one""#)),
            density: Density::Compact,
            dark_mode: false,
            canvas_backdrop: CanvasBackdrop::DarkSlate,
            cloth_color: Rgb::new(32, 58, 96),
            fabric_material: FabricMaterial::Denim,
            thread_finish: ThreadFinish::Metallic,
            thread_brand: ThreadBrand::Isacord,
            auto_reload_folder: true,
            live_watch: false,
            playback_speed: PlaybackSpeed::Fast4x,
            pause_on_stop: true,
            recent_paths: vec![
                PathBuf::from(r#"/tmp/folder "two""#),
                PathBuf::from("/tmp/design.shv"),
            ],
        };
        settings.save_to(&settings_path).unwrap();
        let reloaded = GuiSettings::load_from(&settings_path);
        assert_eq!(reloaded, settings);
    }

    #[test]
    fn gui_settings_falls_back_to_legacy_density_file_and_preserves_keys_on_dir_save() {
        let dir = tempfile::tempdir().unwrap();
        let settings_path = dir.path().join("gui.toml");
        fs::write(settings_path.with_file_name("density"), "Spacious\n").unwrap();

        let from_legacy = GuiSettings::load_from(&settings_path);
        assert_eq!(from_legacy.density, Density::Spacious);

        let full = GuiSettings {
            last_open_dir: Some(PathBuf::from("/tmp/old")),
            density: Density::Compact,
            dark_mode: false,
            canvas_backdrop: CanvasBackdrop::MachineAmber,
            cloth_color: Rgb::new(182, 6, 93),
            fabric_material: FabricMaterial::Terry,
            thread_finish: ThreadFinish::Cotton,
            thread_brand: ThreadBrand::MadeiraRayon,
            auto_reload_folder: true,
            live_watch: false,
            playback_speed: PlaybackSpeed::Fast2x,
            pause_on_stop: true,
            recent_paths: vec![PathBuf::from("/tmp/recent.json")],
        };
        full.save_to(&settings_path).unwrap();
        save_last_open_dir_to(&settings_path, Path::new("/tmp/new-folder")).unwrap();

        let updated = GuiSettings::load_from(&settings_path);
        assert_eq!(
            updated.last_open_dir.as_deref(),
            Some(Path::new("/tmp/new-folder"))
        );
        assert_eq!(updated.density, Density::Compact);
        assert!(!updated.dark_mode);
        assert_eq!(updated.canvas_backdrop, CanvasBackdrop::MachineAmber);
        assert_eq!(updated.cloth_color, full.cloth_color);
        assert!(updated.auto_reload_folder);
        assert!(!updated.live_watch);
        assert_eq!(updated.playback_speed, PlaybackSpeed::Fast2x);
        assert_eq!(
            updated.recent_paths,
            vec![PathBuf::from("/tmp/recent.json")]
        );
    }

    #[test]
    fn merge_reloaded_disk_designs_preserves_order_labels_and_shv_color_overrides() {
        let prev_beta = DiskDesignInput {
            slot: 1,
            source: PathBuf::from("b.json"),
            label: "CustomBeta".to_owned(),
            design: {
                let mut d = sample_design("Beta", 100);
                d.threads[0] = d.threads[0].with_shv_override(3).unwrap();
                d
            },
        };
        let prev_alpha = DiskDesignInput {
            slot: 2,
            source: PathBuf::from("a.json"),
            label: "Alpha".to_owned(),
            design: sample_design("Alpha", 100),
        };
        let reloaded = vec![
            DiskDesignInput {
                slot: 1,
                source: PathBuf::from("a.json"),
                label: "Alpha".to_owned(),
                design: sample_design("Alpha", 100),
            },
            DiskDesignInput {
                slot: 2,
                source: PathBuf::from("b.json"),
                label: "Beta".to_owned(),
                design: sample_design("Beta", 100),
            },
            DiskDesignInput {
                slot: 3,
                source: PathBuf::from("c.json"),
                label: "Gamma".to_owned(),
                design: sample_design("Gamma", 100),
            },
        ];

        let merged = merge_reloaded_disk_designs(reloaded, &[prev_beta, prev_alpha]);
        let sources: Vec<&Path> = merged.iter().map(|d| d.source.as_path()).collect();
        assert_eq!(
            sources,
            vec![
                Path::new("b.json"),
                Path::new("a.json"),
                Path::new("c.json")
            ]
        );
        let slots: Vec<u8> = merged.iter().map(|d| d.slot).collect();
        assert_eq!(slots, vec![1, 2, 3]);
        assert_eq!(merged[0].label, "CustomBeta");
        assert!(merged[0].design.threads[0].has_shv_override());
        assert_eq!(merged[0].design.threads[0].shv_color().index, 3);
    }

    #[test]
    fn density_scales_secondary_text_and_limits_label_selection() {
        let ctx = egui::Context::default();
        for (density, size, small) in [
            (Density::Compact, 13.0, 12.0),
            (Density::Comfortable, 15.0, 13.0),
            (Density::Spacious, 17.0, 15.0),
        ] {
            apply_studio_visuals(&ctx, true, density);
            let style = ctx.global_style();
            assert!(!style.interaction.selectable_labels);
            assert_eq!(egui::TextStyle::Small.resolve(&style).size, small);
            for role in [
                egui::TextStyle::Body,
                egui::TextStyle::Button,
                egui::TextStyle::Monospace,
            ] {
                assert_eq!(role.resolve(&style).size, size);
            }
        }
    }

    fn check_narrow_layout(app: &mut Designer1App) {
        let ctx = egui::Context::default();
        ctx.set_fonts(build_font_definitions());
        let theme = StudioTheme::for_mode(app.dark_mode);
        for density in Density::ALL {
            apply_studio_visuals(&ctx, app.dark_mode, density);
            // Minimum window with the inspector at its widest and narrowest, plus desktop.
            for width in [408.0, 598.0, 968.0] {
                let raw = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 520.0))),
                    ..Default::default()
                };
                let mut id = egui::Id::NULL;
                for _ in 0..3 {
                    let _ = ctx.run_ui(raw.clone(), |ui| {
                        id = ui.id();
                        app.show_central_canvas(ui, &theme);
                    });
                }
                ctx.memory(|mem| {
                    let area = |name| mem.area_rect(id.with(name)).unwrap();
                    let toolbar = area("path_view_toolbar");
                    let scrubber = area("canvas_scrubber_pill");
                    for rect in [toolbar, scrubber] {
                        assert!(
                            rect.left() >= 0.0 && rect.right() <= width,
                            "{density:?} {width}: {rect:?}"
                        );
                    }
                    let badge = id.with("canvas_top_left_badge");
                    if mem
                        .areas()
                        .is_visible(&egui::LayerId::new(egui::Order::Middle, badge))
                    {
                        assert!(!toolbar.intersects(mem.area_rect(badge).unwrap()));
                    }
                    if !app.embroidery.enabled
                        && app.path_view.color_mode == CanvasColorMode::LengthHeatmap
                    {
                        assert!(area("canvas_heatmap_legend").bottom() < scrubber.top());
                    }
                });
            }
            let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
                // 310-point inspector less the panel margins and border.
                ui.set_width(288.0);
                app.show_inspector(ui, &ctx, &theme);
                assert!(
                    ui.min_rect().width() <= 289.0,
                    "{density:?} {:?}",
                    ui.min_rect()
                );
            });
        }
    }

    #[test]
    fn headless_ui_renders_loaded_folder_dark_light_heatmap_and_gotek_preview() {
        use crate::disk::DiskExportOptions;

        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("project");
        fs::create_dir_all(&folder).unwrap();

        let sample_json = r##"{
            "threadlist": [
                {"color": "#dc2626", "description": "Red", "catalog_number": null, "brand": null},
                {"color": "#2563eb", "description": "Blue", "catalog_number": null, "brand": null}
            ],
            "stitches": [
                [0.0, 0.0, "JUMP"],
                [40.0, 0.0, "STITCH"],
                [40.0, 40.0, "STITCH"],
                [40.0, 40.0, "COLOR_CHANGE"],
                [80.0, 40.0, "STITCH"],
                [80.0, 80.0, "STITCH"],
                [80.0, 80.0, "END"]
            ]
        }"##;
        let alpha_path = folder.join("alpha.json");
        let beta_path = folder.join("beta.json");
        fs::write(&alpha_path, sample_json).unwrap();
        fs::write(&beta_path, sample_json).unwrap();

        let disk_dir = dir.path().join("disk_export");
        fs::create_dir_all(&disk_dir).unwrap();
        let mut app = Designer1App::default();
        app.load_folder(folder.clone());
        assert_eq!(app.disk_designs.len(), 2);

        let export =
            export_disk_from_designs(&disk_dir, &app.disk_designs, &DiskExportOptions::default())
                .unwrap();
        let slot_img = dir.path().join("slot01.img");
        create_designer_disk_image(&disk_dir, &export.written_files, &slot_img, None).unwrap();
        let blank_img = dir.path().join("blank.img");
        crate::gotek::create_blank_image(&blank_img, Some("BLANK")).unwrap();
        let blank_bytes = fs::read(&blank_img).unwrap();
        let bank_path = dir.path().join("bank.img");
        let mut bank_bytes = vec![0u8; 3_145_728];
        bank_bytes[..blank_bytes.len()].copy_from_slice(&blank_bytes);
        fs::write(&bank_path, bank_bytes).unwrap();
        write_slot(&bank_path, 1, &slot_img).unwrap();

        let ctx = egui::Context::default();
        ctx.set_fonts(build_font_definitions());
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1360.0, 860.0))),
            ..Default::default()
        };

        app.dark_mode = true;
        app.apply_visuals(&ctx);
        app.path_view.color_mode = CanvasColorMode::ThreadRgb;
        let _ = ctx.run_ui(raw.clone(), |ui| app.show_app_ui(ui));

        app.dark_mode = false;
        app.apply_visuals(&ctx);
        app.path_view.color_mode = CanvasColorMode::LengthHeatmap;
        let _ = ctx.run_ui(raw.clone(), |ui| app.show_app_ui(ui));

        app.remap_thread_shv_color(0, Some(5));
        assert_eq!(app.design.as_ref().unwrap().threads[0].shv_color().index, 5);
        app.reset_all_thread_overrides();
        assert!(!app.design.as_ref().unwrap().threads[0].has_shv_override());

        let before = app.visible_stitches;
        app.jump_to_adjacent_stop(-1);
        assert!(app.visible_stitches < before);
        app.jump_to_adjacent_stop(1);
        assert_eq!(app.visible_stitches, before);

        check_narrow_layout(&mut app);
        app.embroidery.enabled = true;
        check_narrow_layout(&mut app);
        app.embroidery.enabled = false;
        app.inspector_tab = InspectorTab::Gotek;
        app.gotek_device_path = bank_path.display().to_string();
        app.gotek_slot = 1;
        app.gotek_slot_inspection = Some(inspect_slot(&bank_path, 1).unwrap());
        let _ = ctx.run_ui(raw.clone(), |ui| app.show_app_ui(ui));

        check_narrow_layout(&mut app);
        let entry = app.gotek_slot_inspection.as_ref().unwrap().menus[0].designs[0].clone();
        app.preview_gotek_slot_design(&bank_path, 1, &entry);
        assert!(app.stashed_folder.is_some());
        assert!(app.gotek_preview_source.is_some());
        let _ = ctx.run_ui(raw, |ui| app.show_app_ui(ui));

        app.restore_stashed_folder();
        assert!(app.disk_root.is_some());
        assert!(app.stashed_folder.is_none());
    }

    fn drag_stitcher(app: &mut Designer1App, from: &str, to: &str, offset: Vec2) {
        app.inspector_tab = InspectorTab::Stitcher;
        app.embroidery.enabled = app.embroidery.gpu.is_some();
        let ctx = egui::Context::default();
        ctx.set_fonts(build_font_definitions());
        app.apply_visuals(&ctx);
        let sidecar = sidecar_recipe_path(&app.active_svg_path().unwrap());
        let saved = fs::read(&sidecar).ok();
        let mut frame = |events| {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1360.0, 900.0))),
                    events,
                    ..Default::default()
                },
                |ui| app.show_app_ui(ui),
            )
        };
        frame(vec![]);
        let out = frame(vec![]);
        let locate = |label: &str| {
            out.shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => {
                        Some(t.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {label}"))
        };
        let a = locate(from);
        let b = locate(to) + offset;
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(vec![egui::Event::PointerMoved(a), button(a, true)]);
        frame(vec![egui::Event::PointerMoved(a.lerp(b, 0.35))]);
        let moving = frame(vec![egui::Event::PointerMoved(b)]);
        assert_eq!(fs::read(&sidecar).ok(), saved);
        frame(vec![button(b, false)]);
        if matches!(from, "S" | "E") {
            // The fixed end of the leader must be the actual stitch after
            // release, even when the handle label is offset to avoid overlap.
            let color = if from == "S" {
                Color32::from_rgb(0, 121, 82)
            } else {
                Color32::from_rgb(191, 47, 58)
            };
            let leader = |frame: &egui::FullOutput| {
                frame
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::LineSegment { points, stroke }
                            if stroke.color == color && stroke.width == 2.0 =>
                        {
                            Some(*points)
                        }
                        _ => None,
                    })
                    .expect("missing route leader")
            };
            let [predicted, pointer] = leader(&moving);
            let [actual, _] = leader(&frame(vec![]));
            assert!(pointer.distance(b) < 1.0);
            assert!(
                predicted.distance(actual) < 1.0,
                "{from}: predicted {predicted:?}, actual {actual:?}"
            );
        }
    }

    #[test]
    fn loop_preview_matches_release_in_tilted_view() {
        let Some(gpu) = preview_gpu() else { return };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("loop.svg");
        fs::write(&path, r##"<svg xmlns="http://www.w3.org/2000/svg" width="60mm" height="40mm" viewBox="0 0 60 40">
            <path id="loop" d="M 10 10 H 45 V 30 H 10 Z" fill="none" stroke="#ff0000" stroke-width="0.4"/>
        </svg>"##).unwrap();
        let mut app = Designer1App::default();
        app.embroidery.gpu = Some(gpu);
        app.open_path(path);
        let before = app.svg_report.as_ref().unwrap().elements[0].endpoints;
        drag_stitcher(&mut app, "S", "S", Vec2::new(175.0, 45.0));
        assert_ne!(
            before,
            app.svg_report.as_ref().unwrap().elements[0].endpoints
        );
    }

    #[test]
    fn drag_previews_fill_corners_and_open_path_reversal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("routes.svg");
        fs::write(&path, r##"<svg xmlns="http://www.w3.org/2000/svg" width="60mm" height="40mm" viewBox="0 0 60 40">
            <rect id="fill" x="10" y="5" width="30" height="20" fill="#0000ff"/>
            <path id="line" d="M 10 30 H 40" fill="none" stroke="#ff0000" stroke-width="0.4"/>
        </svg>"##).unwrap();
        let mut app = Designer1App::default();
        app.open_path(path.clone());
        app.path_view.hoop_preset = HoopPreset::Standard100;
        drag_stitcher(&mut app, "E", "S", Vec2::new(15.0, 15.0));
        drag_stitcher(&mut app, "S", "S", Vec2::new(95.0, 50.0));
        app.selected_svg_element = Some("line".into());
        drag_stitcher(&mut app, "E", "S", Vec2::new(15.0, 15.0));
        assert!(app.error.is_none(), "{:?}", app.error);
    }

    #[test]
    fn satin_handles_snap_independently_and_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("satin.svg");
        fs::write(&path, r##"<svg xmlns="http://www.w3.org/2000/svg" width="60mm" height="40mm" viewBox="0 0 60 40">
            <path id="bar" d="M 10 20 H 40" fill="none" stroke="#ff0000" stroke-width="1.6"/>
        </svg>"##).unwrap();
        let mut app = Designer1App::default();
        app.open_path(path.clone());
        app.path_view.hoop_preset = HoopPreset::Standard100;
        drag_stitcher(&mut app, "S", "S", Vec2::new(0.0, 20.0));
        drag_stitcher(&mut app, "E", "E", Vec2::new(210.0, 0.0));
        assert!(app.error.is_none(), "{:?}", app.error);
        let report = compile_svg_file(&path, &app.load_options(), None).unwrap();
        let ov = &report.recipe.elements["bar"];
        assert!((ov.start_mm.unwrap()[0] - 10.0).abs() < 0.1);
        assert!((ov.end_mm.unwrap()[0] - 40.0).abs() < 0.1);
        let [start, end] = report.elements[0].endpoints.unwrap();
        assert!(end.0 - start.0 > 290);
        assert_eq!(app.path_view.pan, Vec2::ZERO);
    }

    #[test]
    fn stitcher_drags_loop_handle_and_order_without_panning() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("objects.svg");
        fs::write(&path, r##"<svg xmlns="http://www.w3.org/2000/svg" width="60mm" height="40mm" viewBox="0 0 60 40">
            <path id="loop" d="M 5 5 H 25 V 25 H 5 Z" fill="none" stroke="#ff0000" stroke-width="0.4"/>
            <rect id="fill" x="30" y="5" width="20" height="20" fill="#0000ff"/>
        </svg>"##).unwrap();
        let mut app = Designer1App::default();
        app.open_path(path.clone());
        let threads = &mut app.design.as_mut().unwrap().threads;
        threads[0] = threads[0].with_shv_override(3).unwrap();
        drag_stitcher(&mut app, "S", "S", Vec2::new(90.0, 0.0));
        let grip = |i| format!("{} {i}", icons::DOTS_SIX_VERTICAL);
        drag_stitcher(&mut app, &grip(1), &grip(2), Vec2::ZERO);
        assert_eq!(app.path_view.pan, Vec2::ZERO);
        assert!(app.error.is_none(), "{:?}", app.error);
        let saved = crate::svg::load_sidecar_recipe(&path).unwrap().unwrap();
        assert!(saved.elements["loop"].start_mm.unwrap()[0] > 10.0);
        assert_eq!(saved.sewing_order, ["fill", "loop"]);
        assert_eq!(app.design.as_ref().unwrap().threads[1].shv_color().index, 3);
        assert_eq!(app.selected_svg_element.as_deref(), Some("loop"));
        assert!(validate_generated_shv(app.shv_bytes.as_ref().unwrap()).is_ok());
    }

    #[test]
    fn headless_ui_renders_svg_stitcher_and_saves_sidecar_recipe() {
        let dir = tempfile::tempdir().unwrap();
        let svg_path = dir.path().join("studio_sample.svg");
        let svg_src = r##"<svg xmlns="http://www.w3.org/2000/svg" width="60mm" height="40mm" viewBox="0 0 60 40">
  <path id="badge_fill" d="M 4 4 H 28 V 36 H 4 Z M 11 12 V 28 H 21 V 12 Z" fill="#dc2626" fill-rule="evenodd" />
  <g id="satin_stripe" stroke="#0e5fbb" fill="none">
    <path d="M 32 8 C 38 6, 48 6, 54 10" stroke-width="0.6" />
    <path d="M 32 14 C 38 12, 48 12, 54 16" stroke-width="0.6" />
    <path d="M 43 5 L 43 16" stroke-width="0.4" />
  </g>
  <path id="run_border" d="M 32 22 L 54 22 L 54 34 L 32 34" fill="none" stroke="#16a34a" stroke-width="0.5" />
  <text id="monogram" x="34" y="30" font-size="6" fill="#111827">D1</text>
</svg>"##;
        fs::write(&svg_path, svg_src).unwrap();

        let mut app = Designer1App::default();
        app.open_path(svg_path.clone());
        assert!(app.error.is_none(), "unexpected error: {:?}", app.error);
        let initial_report = app
            .svg_report
            .as_ref()
            .expect("svg_report should be populated");
        assert!(initial_report.elements.len() >= 4);
        assert!(app.shv_bytes.is_some());
        assert!(app.selected_svg_element.is_some());

        let ctx = egui::Context::default();
        ctx.set_fonts(build_font_definitions());
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1360.0, 860.0))),
            ..Default::default()
        };

        app.inspector_tab = InspectorTab::Stitcher;
        app.dark_mode = true;
        app.apply_visuals(&ctx);
        let _ = ctx.run_ui(raw.clone(), |ui| app.show_app_ui(ui));

        app.dark_mode = false;
        app.apply_visuals(&ctx);
        app.selected_svg_element = Some("satin_stripe".to_owned());
        let _ = ctx.run_ui(raw.clone(), |ui| app.show_app_ui(ui));

        app.selected_svg_element = Some("badge_fill".to_owned());
        check_narrow_layout(&mut app);
        let mut recipe = app.svg_report.as_ref().unwrap().recipe.clone();
        recipe
            .elements
            .entry("run_border".to_owned())
            .or_default()
            .kind = Some(StitchKindChoice::Bean);
        recipe
            .elements
            .entry("badge_fill".to_owned())
            .or_default()
            .angle_deg = Some(45.0);
        app.apply_svg_recipe_edit(recipe);
        app.add_standalone_lettering_block();
        let _ = ctx.run_ui(raw, |ui| app.show_app_ui(ui));

        assert!(
            app.error.is_none(),
            "unexpected error after edit: {:?}",
            app.error
        );
        let sidecar = sidecar_recipe_path(&svg_path);
        assert!(sidecar.is_file(), "missing sidecar {}", sidecar.display());
        let saved = crate::svg::load_sidecar_recipe(&svg_path).unwrap().unwrap();
        assert_eq!(
            saved.elements.get("run_border").and_then(|o| o.kind),
            Some(StitchKindChoice::Bean)
        );
        assert_eq!(saved.extra_lettering.len(), 1);
        let shv = app.shv_bytes.as_ref().unwrap();
        assert!(validate_generated_shv(shv).is_ok());
    }

    #[test]
    fn studio_supports_external_formats_transforms_density_undo_and_single_gotek() {
        let dir = tempfile::tempdir().unwrap();

        // 1. Export a sample design to .pes and open it directly in Designer 1 Studio.
        let mut wide = sample_design("Banner", 100);
        wide.points = vec![
            crate::model::StitchPoint { x: -900, y: 0, command: StitchCommand::Jump },
            crate::model::StitchPoint { x: -900, y: -200, command: StitchCommand::Stitch },
            crate::model::StitchPoint { x: 900, y: -200, command: StitchCommand::Stitch },
            crate::model::StitchPoint { x: 900, y: 200, command: StitchCommand::Stitch },
            crate::model::StitchPoint { x: -900, y: 200, command: StitchCommand::Stitch },
            crate::model::StitchPoint { x: -900, y: 0, command: StitchCommand::End },
        ];
        let pes_path = dir.path().join("banner.pes");
        fs::write(&pes_path, write_pes(&wide).unwrap()).unwrap();

        let mut app = Designer1App::default();
        app.open_path(pes_path);
        assert!(app.error.is_none(), "PES load error: {:?}", app.error);
        assert_eq!(app.active_slot_badge(), "PES");
        assert!(app.design.is_some());

        // Non-destructive 90° rotation + basting box works on external formats and SHV.
        let before_stops = app.design.as_ref().unwrap().threads.len();
        app.transform.rotate_deg = 90.0;
        app.transform.basting_box = Some(crate::transform::BastingBoxOptions::default());
        app.reapply_transform();
        assert!(app.error.is_none(), "transform error: {:?}", app.error);
        let after = app.design.as_ref().unwrap();
        assert_eq!(after.threads.len(), before_stops + 1);
        assert!(after.stats().height > after.stats().width);
        assert!(validate_generated_shv(app.shv_bytes.as_ref().unwrap()).is_ok());

        // Direct single-design Gotek write becomes ready when a bank image is selected.
        let bank_path = dir.path().join("bank.img");
        fs::write(&bank_path, vec![0u8; 1_572_864]).unwrap();
        app.gotek_device_path = bank_path.display().to_string();
        assert!(app.can_write_gotek_slot());

        // Density heatmap + commercial thread brand UI renders cleanly across all narrow widths.
        app.thread_brand = ThreadBrand::Isacord;
        app.path_view.color_mode = CanvasColorMode::DensityHeatmap;
        check_narrow_layout(&mut app);

        // 2. Stitcher Undo / Redo + Remove Overlaps.
        let svg_path = dir.path().join("overlap.svg");
        fs::write(
            &svg_path,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="50mm" height="50mm" viewBox="0 0 50 50">
              <rect id="bg" x="5" y="5" width="40" height="40" fill="#1e3a8a" />
              <rect id="fg" x="15" y="15" width="20" height="20" fill="#ef4444" />
            </svg>"##,
        )
        .unwrap();
        app.open_path(svg_path);
        assert!(!app.recipe_undo.can_undo());
        let initial_stitches = app.design.as_ref().unwrap().stats().stitches;

        let mut recipe = app.svg_report.as_ref().unwrap().recipe.clone();
        recipe.remove_overlaps = true;
        app.apply_svg_recipe_edit(recipe);
        assert!(app.recipe_undo.can_undo());
        let reduced_stitches = app.design.as_ref().unwrap().stats().stitches;
        assert!(
            reduced_stitches < initial_stitches,
            "remove_overlaps should reduce stitch count: {reduced_stitches} vs {initial_stitches}"
        );

        app.undo_svg_recipe();
        assert!(app.recipe_undo.can_redo());
        assert_eq!(
            app.design.as_ref().unwrap().stats().stitches,
            initial_stitches
        );

        app.redo_svg_recipe();
        assert_eq!(
            app.design.as_ref().unwrap().stats().stitches,
            reduced_stitches
        );
    }
}
