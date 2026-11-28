use crate::disk::{
    DiskDesignInput, DiskExportOptions, MHV_PREVIEW_HEIGHT, MHV_PREVIEW_WIDTH, build_menu_assets,
    export_single_menu_disk_from_designs, load_disk_designs, render_mhv_preview_pixels,
};
use crate::gotek::{
    GotekDeviceCandidate, SLOT_COUNT, SlotInspection, create_designer_disk_image,
    create_updated_designer_menu_image, discover_gotek_devices, gotek_device_paths_match,
    gotek_slot_count_for_size, inspect_slot, verify_slot, write_slot,
};
use crate::inkstitch::{LoadOptions, load_inkstitch_json_file};
use crate::model::{Design, DesignStats, InputYAxis, SignatureMode, StitchCommand};
use crate::preview::{DESIGNER1_PALETTE, design_path_svg, quantized_thread_index};
use crate::shv::{
    ShvOptions, ShvReadbackReport, ShvStep, build_shv_with_threads, decode_stitch_path,
    parse_generated_shv, validate_generated_shv,
};
use crate::updater::{self, PreparedUpdate, UpdateInfo};
use eframe::egui;
use egui::{
    Color32, ColorImage, CornerRadius, Key, Pos2, Rect, Sense, Stroke, StrokeKind, TextureHandle,
    TextureOptions, Vec2,
};
use egui_phosphor::regular as icons;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

const SETTINGS_DIR: &str = "designer1-rs";
const SETTINGS_FILE: &str = "gui.toml";
const GOTEK_INSPECTION_DEBOUNCE: Duration = Duration::from_millis(250);
const GOTEK_INSPECTION_POLL: Duration = Duration::from_millis(40);
const DISK_TITLE_MAX_BYTES: usize = 24;
const MENU_LABEL_MAX_BYTES: usize = 12;
const SHV_NAME_MAX_BYTES: usize = 32;
const TOOLBAR_ICON_SIZE: f32 = 16.0;
const COMPACT_ICON_SIZE: f32 = 14.5;

fn icon_text(icon: &str, size: f32) -> egui::RichText {
    egui::RichText::new(icon).size(size)
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Density {
    Compact,
    #[default]
    Comfortable,
    Spacious,
}

impl Density {
    const ALL: [Self; 3] = [Self::Compact, Self::Comfortable, Self::Spacious];

    fn label(self) -> &'static str {
        match self {
            Self::Compact => "Compact",
            Self::Comfortable => "Comfortable",
            Self::Spacious => "Spacious",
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
            Self::LinenLight => "Linen Light (best for dark threads)",
            Self::MachineAmber => "Machine Amber LCD",
            Self::DarkSlate => "Dark Slate",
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
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("designer1-gui")
            .with_icon(window_icon())
            .with_inner_size([1280.0, 920.0])
            .with_min_inner_size([900.0, 600.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Designer 1 Studio",
        options,
        Box::new(|cc| Ok(Box::new(Designer1App::new(&cc.egui_ctx)))),
    )
}

struct Designer1App {
    input_path: Option<PathBuf>,
    loaded_shv_path: Option<PathBuf>,
    disk_root: Option<PathBuf>,
    disk_designs: Vec<DiskDesignInput>,
    selected_disk_index: Option<usize>,
    design: Option<Design>,
    shv_bytes: Option<Vec<u8>>,
    report: Option<ShvReadbackReport>,
    preview_bytes: Option<Vec<u8>>,

    name_override: String,
    disk_title: String,
    menu_label: String,
    phv_selected_menu: u8,
    scale: f64,
    center: bool,
    input_y_axis: InputYAxis,
    signature: SignatureMode,
    show_cm_grid: bool,
    show_jumps: bool,
    preview_4bpp_colors: bool,
    canvas_backdrop: CanvasBackdrop,
    hoop_preset: HoopPreset,
    solo_thread: Option<usize>,
    stitch_scrub_pct: f64,
    stitch_steps: Vec<ShvStep>,
    canvas_design: Option<Design>,
    canvas_thread_indices: Vec<usize>,
    visible_stitches: usize,
    stitch_playing: bool,
    last_play_tick: Option<Instant>,
    path_zoom: f32,
    path_pan: Vec2,
    show_color_debug: bool,
    dark_mode: bool,
    density: Density,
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
            design: None,
            shv_bytes: None,
            report: None,
            preview_bytes: None,
            name_override: String::new(),
            disk_title: "Designer 1 Disk".to_owned(),
            menu_label: "Menu 1".to_owned(),
            phv_selected_menu: 1,
            scale: 1.0,
            center: true,
            input_y_axis: InputYAxis::Down,
            signature: SignatureMode::Official,
            show_cm_grid: true,
            show_jumps: true,
            preview_4bpp_colors: false,
            canvas_backdrop: CanvasBackdrop::LinenLight,
            hoop_preset: HoopPreset::Standard100,
            solo_thread: None,
            stitch_scrub_pct: 100.0,
            stitch_steps: Vec::new(),
            canvas_design: None,
            canvas_thread_indices: Vec::new(),
            visible_stitches: 0,
            stitch_playing: false,
            last_play_tick: None,
            path_zoom: 1.0,
            path_pan: Vec2::ZERO,
            show_color_debug: false,
            dark_mode: true,
            density: Density::default(),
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
            status: "Open a JSON, SHV, or disk folder — or inspect Gotek slots on the right."
                .to_owned(),
            error: None,
            update_state: UpdateState::Idle,
            update_rx: None,
            update_helper: None,
        }
    }
}

impl eframe::App for Designer1App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_dropped_files(&ctx);
        self.handle_keyboard_shortcuts(&ctx);
        self.advance_stitch_playback(&ctx);
        self.update_gotek_write_job(&ctx);
        self.update_gotek_slot_inspection(&ctx);
        self.poll_app_update(&ctx);

        egui::Panel::top("top_bar").show_inside(ui, |ui| {
            self.show_top_bar(ui);
        });

        egui::Panel::bottom("status_bar").show_inside(ui, |ui| {
            self.show_status_bar(ui);
        });

        egui::Panel::right("inspector")
            .resizable(true)
            .default_size(350.0)
            .size_range(300.0..=480.0)
            .show_inside(ui, |ui| {
                self.show_inspector(ui, &ctx);
            });

        egui::CentralPanel::default().show_inside(ui, |ui| {
            self.show_central_canvas(ui);
        });

        self.show_shortcuts_popup(&ctx);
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
    fn new(ctx: &egui::Context) -> Self {
        ctx.set_fonts(build_font_definitions());
        let mut app = Self::default();
        app.density = load_density();
        app.apply_visuals(ctx);
        app.refresh_gotek_devices();
        if let Some(path) = load_last_open_dir().filter(|path| path.is_dir()) {
            app.last_open_dir = path.clone();
            app.load_folder_on_startup(path);
        }
        app
    }

    fn apply_visuals(&self, ctx: &egui::Context) {
        let (font_size, height, padding, spacing) = match self.density {
            Density::Compact => (13.0, 18.0, Vec2::new(4.0, 1.0), Vec2::new(8.0, 3.0)),
            Density::Comfortable => (15.0, 26.0, Vec2::new(8.0, 4.0), Vec2::new(9.0, 5.0)),
            Density::Spacious => (17.0, 32.0, Vec2::new(10.0, 5.0), Vec2::new(11.0, 7.0)),
        };
        let visuals = if self.dark_mode {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        ctx.set_visuals(visuals);
        ctx.global_style_mut(|style| {
            for text_style in [egui::TextStyle::Body, egui::TextStyle::Button] {
                if let Some(font) = style.text_styles.get_mut(&text_style) {
                    font.size = font_size;
                }
            }
            style.spacing.interact_size.y = height;
            style.spacing.button_padding = padding;
            style.spacing.item_spacing = spacing;
        });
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
                    UpdateState::Idle => {
                        ui.label("Updates are downloaded from GitHub Releases.");
                    }
                    UpdateState::Checking => {
                        ui.label("Checking GitHub…");
                    }
                    UpdateState::UpToDate => {
                        ui.label("You have the latest release.");
                    }
                    UpdateState::Downloading => {
                        ui.label("Downloading and verifying update…");
                    }
                    UpdateState::Error(error) => {
                        ui.colored_label(Color32::from_rgb(190, 40, 40), error);
                    }
                    UpdateState::Available(info) => {
                        ui.label(format!("Version {} is available.", info.version));
                        if !info.notes.trim().is_empty() {
                            egui::CollapsingHeader::new("Release notes").show(ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .max_height(150.0)
                                    .show(ui, |ui| {
                                        ui.label(&info.notes);
                                    });
                            });
                        }
                        ui.label("Installing will close and restart the app.");
                        let update = info.clone();
                        if ui
                            .button("Download and Install")
                            .on_hover_text(
                                "The app will close and restart after the update is installed.",
                            )
                            .clicked()
                        {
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

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        let Some(path) = dropped.into_iter().find_map(|file| file.path) else {
            return;
        };
        if path.is_dir() {
            self.load_folder(path);
            return;
        }
        let ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase());
        match ext.as_deref() {
            Some("json") => self.load_json_file(path),
            Some("shv") => self.load_shv_file(path),
            Some("img") => {
                if let Some(parent) = path.parent() {
                    self.remember_open_dir(parent);
                }
                self.gotek_device_path = path.display().to_string();
                self.gotek_pending_confirm = None;
                self.inspector_tab = InspectorTab::Gotek;
                self.schedule_gotek_slot_inspection(Duration::ZERO);
                self.status = format!("Selected Gotek bank image {}", path.display());
            }
            _ => {
                self.error = Some(format!(
                    "Unsupported dropped file: {} (expected folder, .json, .shv, or .img)",
                    path.display()
                ));
            }
        }
    }

    fn handle_keyboard_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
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
            for (idx, key) in slot_keys.into_iter().enumerate() {
                if idx < self.disk_designs.len() && ctx.input(|i| i.key_pressed(key)) {
                    self.select_disk_design(idx);
                    return;
                }
            }
        }
        if self.design.is_some() {
            if ctx.input(|i| i.key_pressed(Key::Space)) {
                self.toggle_stitch_playback();
            }
            if ctx.input(|i| i.key_pressed(Key::G)) {
                self.show_cm_grid = !self.show_cm_grid;
            }
            if ctx.input(|i| i.key_pressed(Key::J)) {
                self.show_jumps = !self.show_jumps;
            }
            if ctx.input(|i| i.key_pressed(Key::F)) {
                self.path_zoom = 1.0;
                self.path_pan = Vec2::ZERO;
            }
        }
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
            if self.visible_stitches == total {
                self.visible_stitches = 0;
            }
            self.stitch_scrub_pct = 100.0 * self.visible_stitches as f64 / total as f64;
            self.stitch_playing = true;
            self.last_play_tick = Some(Instant::now());
        }
    }

    fn advance_stitch_playback(&mut self, ctx: &egui::Context) {
        if !self.stitch_playing || self.design.is_none() {
            return;
        }
        let now = Instant::now();
        let dt = self
            .last_play_tick
            .map(|prev| now.duration_since(prev).as_secs_f64())
            .unwrap_or(0.016)
            .min(0.1);
        self.last_play_tick = Some(now);
        self.stitch_scrub_pct = (self.stitch_scrub_pct + dt * 22.0).min(100.0);
        self.visible_stitches =
            (self.stitch_scrub_pct / 100.0 * self.stitch_steps.len() as f64).round() as usize;
        if self.stitch_scrub_pct >= 100.0 {
            self.stitch_playing = false;
            self.last_play_tick = None;
        } else {
            ctx.request_repaint();
        }
    }

    fn show_top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.strong("Designer 1");
            ui.separator();

            ui.menu_button("Open…", |ui| {
                if ui.button("Open Disk Folder…").clicked() {
                    ui.close();
                    self.pick_and_load_folder();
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
                if self.design.is_some() || self.disk_root.is_some() {
                    ui.separator();
                    if ui.button("Close Workspace").clicked() {
                        ui.close();
                        self.close_workspace();
                    }
                }
            });

            if ui
                .add_enabled(self.disk_root.is_some(), egui::Button::new("Reload Folder"))
                .clicked()
            {
                self.rebuild_current();
            }

            let breadcrumb = self.source_breadcrumb();
            ui.label(egui::RichText::new(breadcrumb).monospace().weak());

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
                            if let Err(err) = save_density(density) {
                                self.error =
                                    Some(format!("Could not save interface density: {err}"));
                            }
                            ui.close();
                        }
                    }
                    ui.separator();
                    self.show_update_section(ui);
                    ui.separator();
                    if ui.checkbox(&mut self.dark_mode, "Dark mode").changed() {
                        self.apply_visuals(ui.ctx());
                    }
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
                        .color(Color32::from_rgb(20, 20, 20)),
                )
                .fill(Color32::from_rgb(230, 168, 40));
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
                    if ui
                        .add_enabled(
                            self.design.is_some(),
                            egui::Button::new("Export SVG Path Preview…"),
                        )
                        .clicked()
                    {
                        ui.close();
                        self.export_svg();
                    }
                });
            });
        });
    }

    fn source_breadcrumb(&self) -> String {
        if let Some(root) = &self.disk_root {
            let folder = root
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_owned)
                .unwrap_or_else(|| root.display().to_string());
            return format!("{folder} · {}/6", self.disk_designs.len());
        }
        if let Some(path) = &self.input_path {
            let file = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("design.json");
            return format!("{file} · JSON");
        }
        if let Some(path) = &self.loaded_shv_path {
            let file = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("design.shv");
            return format!("{file} · SHV");
        }
        "No source open".to_owned()
    }

    fn show_status_bar(&mut self, ui: &mut egui::Ui) {
        egui::Sides::new().shrink_left().show(
            ui,
            |ui| {
                let (badge_icon, badge_label, badge_color) = if self.error.is_some() {
                    (icons::X_CIRCLE, "Error", Color32::from_rgb(220, 65, 65))
                } else if self.gotek_write_job.is_some() {
                    (
                        icons::ARROWS_CLOCKWISE,
                        "Writing",
                        Color32::from_rgb(59, 130, 246),
                    )
                } else if self.gotek_pending_confirm.is_some() {
                    (icons::WARNING, "Confirm", Color32::from_rgb(234, 179, 8))
                } else if self.report.is_some() {
                    (
                        icons::CHECK_CIRCLE,
                        "SHV Validated",
                        Color32::from_rgb(34, 197, 94),
                    )
                } else {
                    (icons::CIRCLE, "Ready", ui.visuals().weak_text_color())
                };
                ui.colored_label(
                    badge_color,
                    egui::RichText::new(format!("{badge_icon} {badge_label}")).strong(),
                );
                ui.separator();

                if let Some(err) = self.error.clone() {
                    if ui.small_button("Dismiss").clicked() {
                        self.error = None;
                    }
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&err).color(Color32::from_rgb(220, 65, 65)),
                        )
                        .truncate(),
                    )
                    .on_hover_text(err);
                } else {
                    ui.add(egui::Label::new(egui::RichText::new(&self.status).weak()).truncate())
                        .on_hover_text(&self.status);
                }
            },
            |ui| {
                ui.label(
                    egui::RichText::new("1–6 Slot · Space Sim · G Grid · J Jumps · F Fit")
                        .monospace()
                        .weak(),
                );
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
                            ("1 – 6", "Select menu slot 1–6 (Folder mode)"),
                            ("Space", "Play / pause stitch simulation"),
                            ("G", "Toggle 1 cm grid"),
                            ("J", "Toggle jump & trim stitch lines"),
                            ("F", "Fit design in canvas"),
                            ("Drag", "Pan stitch canvas"),
                            ("Scroll", "Cursor-centered zoom"),
                            ("Drop file", "Load .json, .shv, .img, or disk folder"),
                        ];
                        for (key, desc) in rows {
                            ui.monospace(key);
                            ui.label(desc);
                            ui.end_row();
                        }
                    });
            });
    }

    fn show_inspector(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.add_space(4.0);
        ui.columns(2, |cols| {
            if cols[0]
                .selectable_label(self.inspector_tab == InspectorTab::Design, "Design")
                .clicked()
            {
                self.inspector_tab = InspectorTab::Design;
            }
            let gotek_tab_label = format!("Gotek {:03}", self.gotek_slot);
            if cols[1]
                .selectable_label(self.inspector_tab == InspectorTab::Gotek, gotek_tab_label)
                .clicked()
            {
                self.inspector_tab = InspectorTab::Gotek;
            }
        });
        ui.separator();

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| match self.inspector_tab {
                InspectorTab::Design => self.show_design_tab(ui, ctx),
                InspectorTab::Gotek => self.show_gotek_tab(ui),
            });
    }

    fn show_design_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if self.design.is_none() {
            egui::Frame::group(ui.style())
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.strong("No Design Loaded");
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(
                            "Open an Ink/Stitch JSON, an SHV file, or a disk folder — or inspect Gotek slots in the Gotek tab.",
                        )
                        .weak(),
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Open Folder…").clicked() {
                            self.pick_and_load_folder();
                        }
                        if ui.button("Open File…").clicked() {
                            self.pick_and_load_design_file();
                        }
                        if ui.button(format!("Gotek {}", icons::ARROW_RIGHT)).clicked() {
                            self.inspector_tab = InspectorTab::Gotek;
                        }
                    });
                });
            return;
        }

        self.show_machine_lcd_card(ui, ctx);
        ui.add_space(6.0);
        self.show_design_identity_and_threads_card(ui);
        ui.add_space(6.0);
        self.show_adjust_and_format_disclosure(ui);
        ui.add_space(4.0);
        self.show_shv_readback_disclosure(ui);
    }

    fn show_machine_lcd_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let folder_mode = self.disk_root.is_some() && !self.disk_designs.is_empty();
        if !folder_mode && self.lcd_view != LcdView::ShvThumb {
            self.lcd_view = LcdView::ShvThumb;
        }

        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.strong("Machine LCD");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if folder_mode {
                            for (view, label) in [
                                (LcdView::ShvThumb, "SHV"),
                                (LcdView::PhvRoot, "PHV Root"),
                                (LcdView::MhvGrid, "MHV 3×2"),
                            ] {
                                if ui.selectable_label(self.lcd_view == view, label).clicked() {
                                    self.lcd_view = view;
                                }
                            }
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

                ui.add_space(4.0);
                let bezel_fill = Color32::from_rgb(16, 20, 28);
                egui::Frame::NONE
                    .fill(bezel_fill)
                    .stroke(Stroke::new(1.0_f32, Color32::from_gray(70)))
                    .corner_radius(6.0)
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        ui.vertical_centered(|ui| match self.lcd_view {
                            LcdView::MhvGrid => self.draw_interactive_mhv_lcd(ui, ctx),
                            LcdView::PhvRoot => self.draw_interactive_phv_lcd(ui),
                            LcdView::ShvThumb => self.draw_shv_thumb_lcd(ui, ctx),
                        });
                    });

                if folder_mode && self.lcd_view == LcdView::MhvGrid {
                    ui.add_space(4.0);
                    let total = self.disk_designs.len();
                    let active_pos = self.selected_disk_index.map_or(0, |i| i + 1);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!("Tile {active_pos} of {total}"))
                                .monospace()
                                .weak(),
                        );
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
                                .on_hover_text("Move design later in the 3×2 menu grid")
                                .clicked()
                            {
                                self.move_selected_disk_design(1);
                            }
                            if ui
                                .add_enabled(
                                    can_prev,
                                    egui::Button::new(format!("{} Move", icons::CARET_LEFT)),
                                )
                                .on_hover_text("Move design earlier in the 3×2 menu grid")
                                .clicked()
                            {
                                self.move_selected_disk_design(-1);
                            }
                        });
                    });
                } else if folder_mode && self.lcd_view == LcdView::PhvRoot {
                    ui.add_space(4.0);
                    ui.columns(2, |cols| {
                        let title_len = self.disk_title.trim().len().min(DISK_TITLE_MAX_BYTES);
                        cols[0].horizontal(|ui| {
                            ui.label("Disk Title");
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "{title_len}/{DISK_TITLE_MAX_BYTES}"
                                        ))
                                        .monospace()
                                        .weak(),
                                    );
                                },
                            );
                        });
                        cols[0].add(
                            egui::TextEdit::singleline(&mut self.disk_title)
                                .char_limit(DISK_TITLE_MAX_BYTES),
                        );

                        let menu_len = self.menu_label.trim().len().min(MENU_LABEL_MAX_BYTES);
                        cols[1].horizontal(|ui| {
                            ui.label("Menu 1 Label");
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "{menu_len}/{MENU_LABEL_MAX_BYTES}"
                                        ))
                                        .monospace()
                                        .weak(),
                                    );
                                },
                            );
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
        if self.mhv_texture_dirty || self.mhv_texture.is_none() {
            match render_mhv_preview_pixels(&self.disk_designs, self.show_color_debug) {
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
                    ui.colored_label(
                        Color32::from_rgb(220, 65, 65),
                        format!("MHV preview failed: {err}"),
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
        if let Some(selected) = self.selected_disk_index {
            let col = (selected % 3) as f32;
            let row = (selected / 3) as f32;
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
            let idx = row * 3 + col;
            if idx < self.disk_designs.len() {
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
        let mut clicked_menu = None;
        for idx in 1..=4u8 {
            let y0 = top_start + (idx - 1) as f32 * row_h;
            let btn_rect = Rect::from_min_size(
                Pos2::new(rect.left() + 14.0, y0),
                Vec2::new(rect.width() - 28.0, (row_h - 8.0).max(18.0)),
            );
            let is_active = self.phv_selected_menu == idx;
            let fill = if is_active {
                mhv_preview_color(9)
            } else {
                mhv_preview_color(0)
            };
            painter.rect(
                btn_rect,
                2.0,
                fill,
                Stroke::new(1.5_f32, mhv_preview_color(5)),
                StrokeKind::Inside,
            );
            let menu_name = if idx == 1 {
                if self.menu_label.trim().is_empty() {
                    "MENU 1".to_owned()
                } else {
                    self.menu_label.trim().to_ascii_uppercase()
                }
            } else {
                format!("MENU {idx}")
            };
            let count = if idx == 1 { self.disk_designs.len() } else { 0 };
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
                format!("[{count}/6]"),
                egui::FontId::monospace(11.0),
                mhv_preview_color(1),
            );
            if response.clicked()
                && let Some(pos) = response.interact_pointer_pos()
                && btn_rect.contains(pos)
            {
                clicked_menu = Some(idx);
            }
        }
        if let Some(menu) = clicked_menu {
            self.phv_selected_menu = menu;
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

    fn show_design_identity_and_threads_card(&mut self, ui: &mut egui::Ui) {
        let Some(design) = self.design.clone() else {
            return;
        };
        let stats = design.stats();
        let slot_badge = self.active_slot_badge();

        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    egui::Frame::NONE
                        .fill(Color32::from_rgba_unmultiplied(230, 168, 40, 35))
                        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(230, 168, 40)))
                        .corner_radius(4.0)
                        .inner_margin(egui::Margin::symmetric(6, 3))
                        .show(ui, |ui| {
                            ui.label(
                                egui::RichText::new(slot_badge)
                                    .monospace()
                                    .strong()
                                    .color(Color32::from_rgb(235, 178, 56)),
                            );
                        });
                    let name_resp = ui.add(
                        egui::TextEdit::singleline(&mut self.name_override)
                            .desired_width(f32::INFINITY)
                            .char_limit(SHV_NAME_MAX_BYTES)
                            .hint_text("Internal SHV design name"),
                    );
                    if name_resp.changed() {
                        self.apply_name_override_change();
                    }
                });

                ui.add_space(4.0);
                let metrics = design.stitch_metrics();
                ui.label(
                    egui::RichText::new(format!(
                        "{} × {} mm · {} stitches · {} jumps",
                        mm(stats.width),
                        mm(stats.height),
                        stats.stitches,
                        stats.jumps
                    ))
                    .monospace()
                    .weak(),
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
                ui.label(egui::RichText::new(est_summary).monospace().weak())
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
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Thread Stops (click to solo)").weak());
                    if self.solo_thread.is_some() && ui.small_button("Show all").clicked() {
                        self.solo_thread = None;
                    }
                });
                ui.add_space(2.0);

                if design.threads.is_empty() {
                    ui.label("No threads.");
                    return;
                }
                let swatch_stroke =
                    Stroke::new(1.0_f32, ui.visuals().widgets.noninteractive.fg_stroke.color);
                ui.horizontal_wrapped(|ui| {
                    for (idx, thread) in design.threads.iter().enumerate() {
                        let shv_color = thread.shv_color();
                        let rgb = thread.effective_rgb();
                        let source_color = Color32::from_rgb(rgb.r, rgb.g, rgb.b);
                        let q_color = mhv_preview_color(quantized_thread_index(&design, idx));
                        let stop = metrics.stops.get(idx);
                        let count = stop.map_or(0, |s| s.stitches);
                        let is_solo = self.solo_thread == Some(idx);

                        let frame = if is_solo {
                            egui::Frame::NONE
                                .fill(Color32::from_rgba_unmultiplied(230, 168, 40, 36))
                                .stroke(Stroke::new(1.2_f32, Color32::from_rgb(230, 168, 40)))
                                .corner_radius(6.0)
                                .inner_margin(egui::Margin::symmetric(6, 3))
                        } else {
                            egui::Frame::NONE
                                .fill(ui.visuals().widgets.inactive.bg_fill)
                                .stroke(Stroke::new(
                                    1.0_f32,
                                    ui.visuals().widgets.noninteractive.bg_stroke.color,
                                ))
                                .corner_radius(6.0)
                                .inner_margin(egui::Margin::symmetric(6, 3))
                        };

                        let chip_resp = frame
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    paint_color_dot(ui, source_color, swatch_stroke);
                                    ui.label(egui::RichText::new(icons::ARROW_RIGHT).weak());
                                    paint_color_dot(ui, q_color, swatch_stroke);
                                    ui.label(thread.display_name());
                                    ui.label(
                                        egui::RichText::new(format!("{count}")).monospace().weak(),
                                    );
                                });
                            })
                            .response
                            .interact(Sense::click());

                        let source_hex = thread
                            .resolved_rgb()
                            .map(|c| c.to_hex())
                            .or_else(|| thread.color.clone())
                            .unwrap_or_else(|| shv_color.rgb.to_hex());
                        let stop_sew = stop.map_or(0.0, |s| s.sew_seconds);
                        let stop_top_m = stop.map_or(0.0, |s| s.top_thread_m);
                        let chip_resp = chip_resp.on_hover_text(format!(
                            "Stop #{}: {} · Source {} · SHV {} ({})\n\
                             {} stitches · ~{} sew · {:.2} m ({:.1} yd) top thread",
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
                        if chip_resp.clicked() {
                            self.solo_thread = if is_solo { None } else { Some(idx) };
                        }
                    }
                });
            });
    }

    fn show_adjust_and_format_disclosure(&mut self, ui: &mut egui::Ui) {
        let summary = format!(
            "Adjust & Format ({:.2}× · {} · {})",
            self.scale,
            if self.center { "Centered" } else { "Origin" },
            self.signature
        );
        egui::CollapsingHeader::new(summary)
            .id_salt("adjust_and_format_disclosure")
            .default_open(false)
            .show(ui, |ui| {
                let mut changed = false;
                ui.horizontal(|ui| {
                    ui.label("Scale");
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

                if self.disk_root.is_some()
                    && ui
                        .checkbox(
                            &mut self.show_color_debug,
                            "Show color debug swatch in MHV slot 6",
                        )
                        .changed()
                {
                    self.mhv_texture_dirty = true;
                }

                if changed {
                    self.rebuild_current();
                }
            });
    }

    fn show_shv_readback_disclosure(&self, ui: &mut egui::Ui) {
        let header = if self.report.is_some() {
            format!("SHV Binary Readback (Validated {})", icons::CHECK)
        } else {
            "SHV Binary Readback".to_owned()
        };
        egui::CollapsingHeader::new(header)
            .id_salt("shv_readback_disclosure")
            .default_open(false)
            .show(ui, |ui| {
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

    fn show_gotek_tab(&mut self, ui: &mut egui::Ui) {
        if let Some(warning) = &self.gotek_discovery_warning {
            ui.label(warning);
        }
        let mut inspect_delay = None;
        let mut selected_slot = None;
        let mut force_inspect = false;
        let mut start_empty_scan = false;
        let mut cancel_empty_scan = false;

        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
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
                    ui.label(
                        egui::RichText::new("No initialized Gotek USB devices detected.").weak(),
                    );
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
        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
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
                        .on_hover_text("Reload slot, ignoring cache")
                        .clicked()
                    {
                        force_inspect = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(scan) = &self.gotek_empty_scan {
                            if ui.small_button("Stop").clicked() {
                                cancel_empty_scan = true;
                            }
                            ui.label(egui::RichText::new(format!("{}…", scan.checked)).weak());
                        } else if ui
                            .small_button(format!("Next Empty {}", icons::SKIP_FORWARD))
                            .on_hover_text(
                                "Find the next unformatted, non-Designer, or design-free slot.",
                            )
                            .clicked()
                        {
                            start_empty_scan = true;
                        }
                    });
                });

                // 8-slot minimap ribbon for the current 8-slot page
                if let Some(device) = self.current_gotek_device() {
                    ui.add_space(4.0);
                    let page_start = (self.gotek_slot / 8) * 8;
                    let page_end = (page_start + 8).min(slot_limit);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        for slot in page_start..page_end {
                            let is_sel = slot == self.gotek_slot;
                            let cached = self.gotek_slot_cache.get(&(device.clone(), slot));
                            let dot_color = match cached {
                                Some(ins) if ins.designer1_disk && !ins.design_names.is_empty() => {
                                    Some(Color32::from_rgb(34, 197, 94))
                                }
                                Some(ins) if ins.valid_fat12_1440 => {
                                    Some(Color32::from_rgb(234, 179, 8))
                                }
                                Some(_) => Some(Color32::from_gray(120)),
                                None => None,
                            };
                            let text = format!("{slot:03}");
                            let resp =
                                ui.selectable_label(is_sel, text)
                                    .on_hover_text(match cached {
                                        Some(ins) if ins.designer1_disk => format!(
                                            "Slot {slot:03}: {} design(s)",
                                            ins.design_names.len()
                                        ),
                                        Some(ins) if ins.valid_fat12_1440 => {
                                            format!("Slot {slot:03}: FAT12 (non-Designer 1)")
                                        }
                                        Some(_) => format!("Slot {slot:03}: Empty / unformatted"),
                                        None => format!("Slot {slot:03}: Not cached yet"),
                                    });
                            if let Some(col) = dot_color {
                                let dot_pos =
                                    Pos2::new(resp.rect.right() - 4.0, resp.rect.top() + 4.0);
                                ui.painter().circle_filled(dot_pos, 2.5, col);
                            }
                            if resp.clicked() {
                                selected_slot = Some(slot);
                            }
                        }
                    });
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
            egui::Frame::group(ui.style())
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.strong("Upload Scope");
                    ui.add_space(4.0);
                    ui.columns(5, |cols| {
                        for (idx, mode) in GotekExportMode::ALL.into_iter().enumerate() {
                            if cols[idx]
                                .selectable_label(
                                    self.gotek_export_mode == mode,
                                    mode.short_label(),
                                )
                                .clicked()
                            {
                                self.gotek_export_mode = mode;
                                self.gotek_pending_confirm = None;
                            }
                        }
                    });
                    ui.add_space(2.0);
                    if let Some(menu_index) = self.gotek_export_mode.menu_index() {
                        ui.label(
                            egui::RichText::new(format!(
                                "Updates only MENU_{menu_index:02}; preserves other menus & MENU_SEL.PHV."
                            ))
                            .weak(),
                        );
                    } else {
                        ui.label(
                            egui::RichText::new(
                                "Builds a fresh single-menu disk and replaces the whole slot.",
                            )
                            .weak(),
                        );
                    }
                });
        }

        ui.add_space(6.0);
        self.show_gotek_slot_info(ui);

        if self.disk_root.is_some() {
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
            "Write and SHA-256 verify the selected Gotek slot"
        } else {
            "Select a device/bank and wait for targeted menu slot inspection"
        });
        if resp.clicked() {
            self.request_gotek_write();
        }
    }

    fn show_central_canvas(&mut self, ui: &mut egui::Ui) {
        if let (Some(design), Some(canvas_design)) = (&self.design, &self.canvas_design) {
            let stats = design.stats();
            let estimated_seconds = design.stitch_metrics().total_seconds;
            let slot_tag = self.active_slot_badge();
            let show_scrubber = true;
            let canvas_state = CanvasViewParams {
                slot_tag: &slot_tag,
                stats: &stats,
                estimated_seconds,
                backdrop: self.canvas_backdrop,
                hoop_preset: self.hoop_preset,
                preview_4bpp_colors: self.preview_4bpp_colors,
                solo_thread: self.solo_thread,
                thread_indices: &self.canvas_thread_indices,
                show_scrubber,
            };
            let mut action = CanvasAction::default();
            draw_design_path(
                ui,
                canvas_design,
                &canvas_state,
                &mut self.show_cm_grid,
                &mut self.show_jumps,
                &mut self.preview_4bpp_colors,
                &mut self.canvas_backdrop,
                &mut self.hoop_preset,
                &self.stitch_steps,
                &mut self.visible_stitches,
                &mut self.stitch_playing,
                &mut self.path_zoom,
                &mut self.path_pan,
                &mut action,
            );
            if action.toggle_play {
                self.toggle_stitch_playback();
            }
            return;
        }

        // Empty-state dropzone
        let available = ui.available_rect_before_wrap();
        ui.scope_builder(
            egui::UiBuilder::new().max_rect(available),
            |ui| {
                ui.centered_and_justified(|ui| {
                    egui::Frame::group(ui.style())
                        .inner_margin(egui::Margin::same(24))
                        .show(ui, |ui| {
                            ui.set_max_width(420.0);
                            ui.vertical_centered(|ui| {
                                ui.heading("Drop .json, .shv, or a disk folder here");
                                ui.add_space(6.0);
                                ui.label(
                                    egui::RichText::new(
                                        "Load an Ink/Stitch JSON design, inspect an SHV file, open a 3×2 disk folder, or browse Gotek slots in the right panel.",
                                    )
                                    .weak(),
                                );
                                ui.add_space(12.0);
                                ui.horizontal(|ui| {
                                    if ui.button("Open Disk Folder…").clicked() {
                                        self.pick_and_load_folder();
                                    }
                                    if ui.button("Open JSON / SHV…").clicked() {
                                        self.pick_and_load_design_file();
                                    }
                                    if ui
                                        .button(format!("Browse Gotek Slots {}", icons::ARROW_RIGHT))
                                        .clicked()
                                    {
                                        self.inspector_tab = InspectorTab::Gotek;
                                    }
                                });
                            });
                        });
                });
            },
        );
    }

    fn active_slot_badge(&self) -> String {
        if let Some(idx) = self.selected_disk_index
            && let Some(item) = self.disk_designs.get(idx)
        {
            let menu_index = self.gotek_export_mode.menu_index().unwrap_or(1);
            return format!("DES{menu_index:02}_{:02}", item.slot);
        }
        if self.loaded_shv_path.is_some() {
            return "SHV".to_owned();
        }
        "JSON".to_owned()
    }

    fn pick_and_load_design_file(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .add_filter("Designer 1 Designs", &["json", "shv", "SHV"])
            .pick_file()
        {
            let is_shv = path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("shv"));
            if is_shv {
                self.load_shv_file(path);
            } else {
                self.load_json_file(path);
            }
        }
    }

    fn pick_and_load_json(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .add_filter("Ink/Stitch JSON", &["json"])
            .pick_file()
        {
            self.load_json_file(path);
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

    fn load_json_file(&mut self, path: PathBuf) {
        self.remember_open_dir(path.parent().unwrap_or(&path));
        self.input_path = Some(path);
        self.loaded_shv_path = None;
        self.disk_root = None;
        self.disk_designs.clear();
        self.selected_disk_index = None;
        self.name_override.clear();
        self.solo_thread = None;
        self.stitch_scrub_pct = 100.0;
        self.stitch_playing = false;
        self.lcd_view = LcdView::ShvThumb;
        self.gotek_pending_confirm = None;
        self.path_zoom = 1.0;
        self.path_pan = Vec2::ZERO;
        self.rebuild_current();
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
                let preview = bytes
                    [report.preview_offset..report.preview_offset + report.preview_length]
                    .to_vec();
                self.input_path = None;
                self.loaded_shv_path = Some(path.clone());
                self.disk_root = None;
                self.disk_designs.clear();
                self.selected_disk_index = None;
                self.name_override = design.name.clone();
                self.stitch_steps = steps;
                self.canvas_design = Some(design.clone());
                self.canvas_thread_indices = (0..design.threads.len()).collect();
                self.visible_stitches = self.stitch_steps.len();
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
                self.path_zoom = 1.0;
                self.path_pan = Vec2::ZERO;
                self.auto_select_hoop_for_current_design();
                self.status = format!("Loaded SHV {}", path.display());
            }
            Err(err) => {
                self.error = Some(format!("{err:#}"));
                self.status = "SHV load failed.".to_owned();
            }
        }
    }

    fn close_workspace(&mut self) {
        self.input_path = None;
        self.loaded_shv_path = None;
        self.disk_root = None;
        self.disk_designs.clear();
        self.selected_disk_index = None;
        self.design = None;
        self.canvas_design = None;
        self.shv_bytes = None;
        self.report = None;
        self.preview_bytes = None;
        self.name_override.clear();
        self.solo_thread = None;
        self.stitch_scrub_pct = 100.0;
        self.stitch_playing = false;
        self.gotek_pending_confirm = None;
        self.error = None;
        self.status = "Closed workspace — drop a file or browse Gotek slots.".to_owned();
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
            let previous_order: Vec<(PathBuf, String)> = self
                .disk_designs
                .iter()
                .map(|item| (item.source.clone(), item.label.clone()))
                .collect();
            let previous_selected_source = self
                .selected_disk_index
                .and_then(|idx| self.disk_designs.get(idx))
                .map(|item| item.source.clone());

            match load_disk_designs(&root, &self.disk_options()) {
                Ok(reloaded) => {
                    self.disk_designs = merge_reloaded_disk_designs(reloaded, &previous_order);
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
                    self.shv_texture_dirty = true;
                    self.status = "Loaded and validated generated SHV bytes.".to_owned();
                }
                Err(err) => {
                    self.error = Some(err.to_string());
                    self.status = "Rebuild failed.".to_owned();
                    self.design = None;
                    self.canvas_design = None;
                    self.shv_bytes = None;
                    self.report = None;
                    self.preview_bytes = None;
                }
            }
            return;
        }
        if let Some(mut design) = self.design.clone() {
            if !self.name_override.trim().is_empty() {
                design.name = self.name_override.trim().to_owned();
            }
            match self.rebuild_from_design(design) {
                Ok(()) => {
                    self.shv_texture_dirty = true;
                    self.status = "Rebuilt SHV bytes.".to_owned();
                }
                Err(err) => {
                    self.error = Some(err.to_string());
                    self.status = "Rebuild failed.".to_owned();
                }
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
            let slot = item.slot;
            let label = item.label.clone();
            match self.rebuild_from_design(design) {
                Ok(()) => {
                    self.mhv_texture_dirty = true;
                    self.shv_texture_dirty = true;
                    let menu_index = self.gotek_export_mode.menu_index().unwrap_or(1);
                    self.status = format!("Updated DES{menu_index:02}_{slot:02} label: {label}");
                }
                Err(err) => {
                    self.error = Some(err.to_string());
                }
            }
            return;
        }

        if let Some(mut design) = self.design.clone() {
            design.name = effective;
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
        let label = &self.disk_designs[target].label;
        self.status = format!("Moved {label} to slot {}.", target + 1);
    }

    fn load_folder(&mut self, path: PathBuf) {
        self.error = None;
        match load_disk_designs(&path, &self.disk_options()) {
            Ok(designs) => {
                self.remember_open_dir(&path);
                self.input_path = None;
                self.loaded_shv_path = None;
                self.disk_root = Some(path);
                self.disk_designs = designs;
                self.selected_disk_index = None;
                self.gotek_pending_confirm = None;
                self.lcd_view = LcdView::MhvGrid;
                self.mhv_texture_dirty = true;
                self.path_zoom = 1.0;
                self.path_pan = Vec2::ZERO;
                if !self.disk_designs.is_empty() {
                    self.select_disk_design(0);
                    self.auto_select_hoop_for_current_design();
                }
                self.status = format!("Loaded {} disk design(s).", self.disk_designs.len());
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
            self.hoop_preset = HoopPreset::smallest_fitting(&design.stats());
        }
    }

    fn select_disk_design(&mut self, idx: usize) {
        self.error = None;
        let Some(item) = self.disk_designs.get(idx) else {
            self.error = Some("Selected disk design is out of range.".to_owned());
            return;
        };
        let switching_design = self.selected_disk_index != Some(idx);
        let mut design = item.design.clone();
        design.name = item.label.clone();
        let slot = item.slot;
        let label = item.label.clone();
        match self.rebuild_from_design(design) {
            Ok(()) => {
                self.selected_disk_index = Some(idx);
                if switching_design && self.hoop_preset != HoopPreset::Off {
                    self.auto_select_hoop_for_current_design();
                }
                self.name_override = label.clone();
                self.solo_thread = None;
                self.stitch_scrub_pct = 100.0;
                self.stitch_playing = false;
                self.shv_texture_dirty = true;
                let menu_index = self.gotek_export_mode.menu_index().unwrap_or(1);
                self.status = format!("Selected DES{menu_index:02}_{slot:02}: {label}");
            }
            Err(err) => {
                self.error = Some(err.to_string());
                self.status = "Preview build failed.".to_owned();
            }
        }
    }

    fn rebuild_from_path(&mut self, path: &Path) -> anyhow::Result<()> {
        let mut design = load_inkstitch_json_file(path, &self.load_options())?;
        if self.name_override.trim().is_empty() {
            self.name_override = design.name.clone();
        } else {
            design.name = self.name_override.trim().to_owned();
        }

        self.rebuild_from_design(design)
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
        self.canvas_design = Some(canvas_design);
        self.canvas_thread_indices = thread_indices;
        self.stitch_steps = steps;
        self.visible_stitches = self.stitch_steps.len();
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
        let base_name = if !self.name_override.trim().is_empty() {
            self.name_override.trim()
        } else if !design.name.trim().is_empty() {
            design.name.trim()
        } else {
            "design"
        };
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
            let svg = design_path_svg(design, 1000.0, 1000.0);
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

    fn export_disk(&mut self) {
        self.error = None;
        let Some(root) = self.disk_root.clone() else {
            self.error = Some("Open a disk root folder first.".to_owned());
            return;
        };
        match export_single_menu_disk_from_designs(&root, &self.disk_designs, &self.disk_options())
        {
            Ok(report) => {
                self.status = format!(
                    "Generated {} design(s) and {} disk file(s).",
                    report.designs.len(),
                    report.written_files.len()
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
                self.status = format!("No empty slot found after checking {checked} slot(s).");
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
            "Selected empty Gotek slot {} after checking {checked} slot(s).",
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
        self.disk_root.is_some()
            && !self.disk_designs.is_empty()
            && self.current_gotek_device().is_some()
            && self.gotek_write_job.is_none()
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
        let expected: Vec<String> = self
            .disk_designs
            .iter()
            .map(|design| design.label.clone())
            .collect();
        let target_menu = self.gotek_export_mode.menu_index();
        let existing = if let Some(menu_index) = target_menu {
            inspection
                .menu(menu_index)
                .map(|menu| menu.design_names.as_slice())
                .unwrap_or(&[])
        } else {
            inspection.design_names.as_slice()
        };
        let comparison = compare_design_names(existing, &expected);
        if target_menu.is_none() {
            let extra_menus_count: usize = inspection
                .menus
                .iter()
                .filter(|menu| menu.index > 1)
                .map(|menu| menu.design_names.len())
                .sum();
            if extra_menus_count > 0 {
                return Some(format!(
                    "Whole-slot write will erase {} design(s) ({} in Menus 2–4).",
                    comparison.removed.len(),
                    extra_menus_count
                ));
            }
        }
        if !comparison.removed.is_empty() {
            return Some(format!(
                "This write will remove {} design(s): {}.",
                comparison.removed.len(),
                comparison.removed.join(", ")
            ));
        }
        None
    }

    fn request_gotek_write(&mut self) {
        self.error = None;
        if self.disk_root.is_none() {
            self.error = Some("Open a disk root folder first.".to_owned());
            return;
        }
        let Some(device) = self.current_gotek_device() else {
            self.error = Some("Enter a Gotek device path or bank file.".to_owned());
            return;
        };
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
                mode: self.gotek_export_mode,
                warning,
            });
            self.status = "Confirm overwrite in the Gotek inspector.".to_owned();
            return;
        }
        self.start_gotek_write_job_for(device, self.gotek_slot, self.gotek_export_mode);
    }

    fn start_gotek_write_job_for(&mut self, device: PathBuf, slot: u16, mode: GotekExportMode) {
        self.error = None;
        let Some(root) = self.disk_root.clone() else {
            self.error = Some("Open a disk root folder first.".to_owned());
            return;
        };
        let options = self.disk_options();
        let disk_designs = self.disk_designs.clone();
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
                match mode.menu_index() {
                    None => {
                        let export =
                            export_single_menu_disk_from_designs(&root, &disk_designs, &options)?;
                        create_designer_disk_image(&root, &export.written_files, &image, None)?;
                        let bytes = write_and_verify_slot(&device, slot, &image, &tx)?;
                        Ok(format!(
                            "Exported {} design(s) as a single-menu disk, replaced slot {slot}, wrote {bytes} bytes, and verified.",
                            export.designs.len(),
                        ))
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
                        let update = create_updated_designer_menu_image(
                            &device,
                            slot,
                            menu_index,
                            &replacements,
                            &image,
                        )?;
                        let bytes = write_and_verify_slot(&device, slot, &image, &tx)?;
                        Ok(format!(
                            "Updated Menu {menu_index} ({menu_label}) with {} design(s), preserved {} other file(s), wrote {bytes} bytes to slot {slot}, and verified.",
                            disk_designs.len(),
                            update.preserved_files,
                        ))
                    }
                }
            };

            let outcome = run_write().map_err(|err| format!("{err:#}"));
            let _ = fs::remove_file(&image);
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

    fn show_gotek_slot_info(&self, ui: &mut egui::Ui) {
        let expected = self
            .disk_designs
            .iter()
            .map(|design| design.label.clone())
            .collect::<Vec<_>>();
        let target_menu = self.gotek_export_mode.menu_index();
        egui::Frame::group(ui.style())
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                let scope = target_menu
                    .map(|index| format!("Menu {index}"))
                    .unwrap_or_else(|| "Whole slot".to_owned());
                ui.strong(format!("Slot {:03} — {scope}", self.gotek_slot));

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
                    ui.colored_label(ui.visuals().warn_fg_color, format!("Could not inspect: {err}"));
                    return;
                }
                let Some(inspection) = &self.gotek_slot_inspection else {
                    if self.gotek_inspection_loading {
                        ui.label(egui::RichText::new("Loading slot information…").weak());
                    } else if self.gotek_inspection_due.is_some() {
                        ui.label(
                            egui::RichText::new("Waiting for slot selection to settle…").weak(),
                        );
                    } else {
                        ui.label(
                            egui::RichText::new("Select or inspect a device and slot.").weak(),
                        );
                    }
                    return;
                };

                if !inspection.valid_fat12_1440 {
                    ui.label(
                        egui::RichText::new(
                            "No valid 1.44 MB FAT12 disk detected; Whole-slot mode can initialize it.",
                        )
                        .weak(),
                    );
                    return;
                } else if !inspection.designer1_disk {
                    ui.label(
                        egui::RichText::new(
                            "Valid 1.44 MB FAT12 disk (not a complete Designer 1 menu layout).",
                        )
                        .weak(),
                    );
                } else {
                    let label = inspection.label.as_deref().unwrap_or("unlabeled");
                    ui.label(format!("Designer 1 disk: {label}"));
                }

                // Read-only slot breakdown when no local folder is open
                if self.disk_root.is_none() {
                    if inspection.designer1_disk {
                        for menu in &inspection.menus {
                            if !menu.design_names.is_empty() {
                                let label = menu.label.as_deref().unwrap_or("");
                                ui.label(
                                    egui::RichText::new(format!(
                                        "Menu {} ({label}): {}",
                                        menu.index,
                                        menu.design_names.join(", ")
                                    ))
                                    .monospace(),
                                );
                            }
                        }
                        if inspection.design_names.is_empty() {
                            ui.label(egui::RichText::new("No designs found on this slot.").weak());
                        }
                    } else if !inspection.files.is_empty() {
                        ui.label(
                            egui::RichText::new(format!("{} file(s) on slot", inspection.files.len()))
                                .weak(),
                        );
                    }
                    return;
                }

                let existing_names = if let Some(menu_index) = target_menu {
                    let menu = inspection.menu(menu_index);
                    if let Some(label) = menu.and_then(|menu| menu.label.as_deref()) {
                        ui.label(format!("Menu {menu_index} label: {label}"));
                    }
                    let names = menu
                        .map(|menu| menu.design_names.as_slice())
                        .unwrap_or(&[]);
                    ui.label(format!(
                        "{} current design(s) in Menu {menu_index}",
                        names.len()
                    ));
                    if !inspection.designer1_disk {
                        ui.colored_label(
                            ui.visuals().warn_fg_color,
                            "Targeted menu upload requires an existing complete Designer 1 disk.",
                        );
                    }
                    names
                } else {
                    ui.label(format!(
                        "{} current design(s) on slot",
                        inspection.design_names.len()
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
                        .color(Color32::from_rgb(34, 197, 94)),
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
            });
    }

    fn remember_open_dir(&mut self, path: &Path) {
        if path.is_dir() {
            self.last_open_dir = path.to_path_buf();
            let _ = save_last_open_dir(path);
        }
    }
}

fn merge_reloaded_disk_designs(
    reloaded: Vec<DiskDesignInput>,
    previous_order: &[(PathBuf, String)],
) -> Vec<DiskDesignInput> {
    let mut by_source: HashMap<PathBuf, DiskDesignInput> = reloaded
        .into_iter()
        .map(|item| (item.source.clone(), item))
        .collect();
    let mut ordered = Vec::with_capacity(by_source.len());
    for (source, prev_label) in previous_order {
        if let Some(mut item) = by_source.remove(source) {
            if !prev_label.trim().is_empty() {
                item.label = prev_label.clone();
                item.design.name = prev_label.clone();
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
) -> anyhow::Result<usize> {
    let _ = tx.send(GotekWriteUpdate::Progress {
        fraction: 0.55,
        message: "Writing 1.44 MB slot…".to_owned(),
    });
    let write = write_slot(device, slot, image)?;
    let _ = tx.send(GotekWriteUpdate::Progress {
        fraction: 0.85,
        message: "Verifying SHA-256 readback…".to_owned(),
    });
    let verify = verify_slot(device, slot, image)?;
    if !verify.ok {
        anyhow::bail!(
            "Gotek slot verification failed: local {} device {}",
            verify.local_sha256,
            verify.device_sha256
        );
    }
    Ok(write.bytes)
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

fn load_density() -> Density {
    settings_path()
        .and_then(|path| fs::read_to_string(path.with_file_name("density")).ok())
        .and_then(|value| {
            Density::ALL
                .into_iter()
                .find(|density| density.label() == value.trim())
        })
        .unwrap_or_default()
}

fn save_density(density: Density) -> std::io::Result<()> {
    if let Some(path) = settings_path() {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path.with_file_name("density"), density.label())?;
    }
    Ok(())
}

fn stitch_scrubber(ui: &mut egui::Ui, steps: &[ShvStep], visible: &mut usize) {
    let total = steps.len();
    if total > 0 {
        ui.horizontal_wrapped(|ui| {
            ui.label("Machine stitch");
            if ui
                .add_enabled(*visible > 0, egui::Button::new("Start"))
                .clicked()
            {
                *visible = 0;
            }
            if ui
                .add_enabled(*visible > 0, egui::Button::new("Previous"))
                .clicked()
            {
                *visible -= 1;
            }
            let last_record = steps[total - 1].record_number;
            ui.add(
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
            ui.label(format!("/ {last_record}"));
            if ui
                .add_enabled(*visible < total, egui::Button::new("Next"))
                .clicked()
            {
                *visible += 1;
            }
            if ui
                .add_enabled(*visible < total, egui::Button::new("End"))
                .clicked()
            {
                *visible = total;
            }
        });
    }
}

fn initial_open_dir() -> PathBuf {
    load_last_open_dir()
        .filter(|path| path.is_dir())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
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

fn load_last_open_dir() -> Option<PathBuf> {
    load_last_open_dir_from(&settings_path()?)
}

fn load_last_open_dir_from(settings_path: &Path) -> Option<PathBuf> {
    let contents = fs::read_to_string(settings_path).ok()?;
    for line in contents.lines() {
        let line = line.trim();
        let Some(value) = line.strip_prefix("last_open_dir") else {
            continue;
        };
        let Some(value) = value.trim_start().strip_prefix('=') else {
            continue;
        };
        let value = parse_toml_string(value.trim())?;
        return Some(PathBuf::from(value));
    }
    None
}

fn save_last_open_dir(path: &Path) -> std::io::Result<()> {
    let Some(settings_path) = settings_path() else {
        return Ok(());
    };
    save_last_open_dir_to(&settings_path, path)
}

fn save_last_open_dir_to(settings_path: &Path, path: &Path) -> std::io::Result<()> {
    if let Some(parent) = settings_path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(
        settings_path,
        format!(
            "last_open_dir = \"{}\"\n",
            escape_toml_string(&path.display().to_string())
        ),
    )
}

fn parse_toml_string(value: &str) -> Option<String> {
    let mut chars = value.chars();
    if chars.next()? != '"' {
        return None;
    }
    let mut out = String::new();
    let mut escaped = false;
    for ch in chars {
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
            return Some(out);
        } else {
            out.push(ch);
        }
    }
    None
}

fn escape_toml_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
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

struct CanvasViewParams<'a> {
    slot_tag: &'a str,
    stats: &'a DesignStats,
    estimated_seconds: f64,
    backdrop: CanvasBackdrop,
    hoop_preset: HoopPreset,
    preview_4bpp_colors: bool,
    solo_thread: Option<usize>,
    thread_indices: &'a [usize],
    show_scrubber: bool,
}

#[derive(Default)]
struct CanvasAction {
    toggle_play: bool,
}

#[allow(clippy::too_many_arguments)]
fn draw_design_path(
    ui: &mut egui::Ui,
    design: &Design,
    params: &CanvasViewParams<'_>,
    show_cm_grid: &mut bool,
    show_jumps: &mut bool,
    preview_4bpp_colors: &mut bool,
    backdrop: &mut CanvasBackdrop,
    hoop_preset: &mut HoopPreset,
    stitch_steps: &[ShvStep],
    visible_stitches: &mut usize,
    stitch_playing: &mut bool,
    zoom: &mut f32,
    pan: &mut Vec2,
    action: &mut CanvasAction,
) {
    let desired = ui.available_size().max(Vec2::new(240.0, 240.0));
    let (rect, response) = ui.allocate_exact_size(desired, Sense::drag());
    let painter = ui.painter_at(rect);
    let visuals = ui.visuals().clone();
    painter.rect_filled(rect, 6.0, params.backdrop.bg_color());

    let stats = params.stats;
    let (span_x, span_y) = if let Some((hw_mm, hh_mm)) = params.hoop_preset.dimensions_mm() {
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
    let scale = fit_scale * *zoom;
    let center = rect.center() + *pan;
    let design_center_x = if params.hoop_preset.dimensions_mm().is_some() {
        0.0
    } else {
        (stats.left + stats.right) as f32 / 2.0
    };
    let design_center_y = if params.hoop_preset.dimensions_mm().is_some() {
        0.0
    } else {
        (stats.bottom + stats.top) as f32 / 2.0
    };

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

    if *show_cm_grid {
        let (gl, gr, gb, gt) = if let Some((hw_mm, hh_mm)) = params.hoop_preset.dimensions_mm() {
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
        draw_cm_grid(&painter, rect, [gl, gr, gb, gt], params.backdrop, &map);
    }

    if let Some((hw_mm, hh_mm)) = params.hoop_preset.dimensions_mm() {
        let half_w = (hw_mm * 5.0).round() as i32;
        let half_h = (hh_mm * 5.0).round() as i32;
        let tl = map(-half_w, half_h);
        let br = map(half_w, -half_h);
        let hoop_rect = Rect::from_min_max(tl, br);
        let fits = params.hoop_preset.fits_design(stats);
        let hoop_color = if fits {
            Color32::from_rgba_unmultiplied(16, 185, 129, 200)
        } else {
            Color32::from_rgba_unmultiplied(239, 68, 68, 225)
        };
        draw_dashed_rect(&painter, hoop_rect, Stroke::new(1.75_f32, hoop_color));
    }

    let visible_points = if *visible_stitches == stitch_steps.len() {
        usize::MAX
    } else {
        visible_stitches
            .checked_sub(1)
            .map_or(0, |index| stitch_steps[index].point_end)
    };
    let mut needle_pos: Option<Pos2> = None;

    let mut prev: Option<Pos2> = None;
    let mut thread_index = 0usize;
    let thread_dimmed = |thread_index| {
        params
            .solo_thread
            .is_some_and(|solo| params.thread_indices.get(thread_index) != Some(&solo))
    };
    let mut current_color = effective_canvas_thread_color(
        design,
        thread_index,
        params.preview_4bpp_colors,
        thread_dimmed(thread_index),
    );

    for p in design.points.iter().take(visible_points) {
        match &p.command {
            StitchCommand::End => break,
            StitchCommand::Jump | StitchCommand::Trim => {
                let pos = map(p.x, p.y);
                needle_pos = Some(pos);
                if *show_jumps {
                    let jump_alpha = if thread_dimmed(thread_index) { 70 } else { 220 };
                    let jump_col = Color32::from_rgba_unmultiplied(210, 42, 42, jump_alpha);
                    if let Some(prev_pos) = prev {
                        draw_dotted_line(&painter, prev_pos, pos, Stroke::new(1.0_f32, jump_col));
                    }
                    painter.circle_filled(pos, 1.5, jump_col);
                }
                prev = Some(pos);
            }
            StitchCommand::Stitch => {
                let pos = map(p.x, p.y);
                needle_pos = Some(pos);
                if let Some(prev_pos) = prev {
                    painter.line_segment([prev_pos, pos], Stroke::new(1.25_f32, current_color));
                } else {
                    painter.circle_filled(pos, 1.5, current_color);
                }
                prev = Some(pos);
            }
            StitchCommand::ColorChange | StitchCommand::Stop => {
                thread_index = (thread_index + 1).min(design.threads.len().saturating_sub(1));
                current_color = effective_canvas_thread_color(
                    design,
                    thread_index,
                    params.preview_4bpp_colors,
                    thread_dimmed(thread_index),
                );
                prev = None;
            }
            StitchCommand::Other(_) => {
                prev = None;
            }
        }
    }

    if *visible_stitches < stitch_steps.len()
        && let Some(pos) = needle_pos
    {
        let needle_color = Color32::from_rgb(245, 158, 11);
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

    // Top-left floating badge (non-interactable so canvas drag/zoom passes right through)
    let hover_mm = ui
        .input(|i| i.pointer.hover_pos())
        .filter(|pos| rect.contains(*pos))
        .map(|pos| {
            let x_mm = ((pos.x - center.x) / scale + design_center_x) * 0.1;
            let y_mm = ((center.y - pos.y) / scale + design_center_y) * 0.1;
            format!("{x_mm:.1}, {y_mm:.1} mm")
        });
    egui::Area::new(ui.id().with("canvas_top_left_badge"))
        .order(egui::Order::Middle)
        .interactable(false)
        .fixed_pos(rect.left_top() + Vec2::new(10.0, 10.0))
        .pivot(egui::Align2::LEFT_TOP)
        .show(ui.ctx(), |ui| {
            egui::Frame::NONE
                .fill(visuals.window_fill().linear_multiply(0.92))
                .stroke(visuals.window_stroke())
                .corner_radius(CornerRadius::same(14))
                .inner_margin(egui::Margin::symmetric(10, 4))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(params.slot_tag)
                                .monospace()
                                .strong()
                                .color(Color32::from_rgb(235, 178, 56)),
                        );
                        ui.label(&design.name);
                        if let Some(coords) = hover_mm {
                            ui.separator();
                            ui.label(egui::RichText::new(coords).monospace().weak());
                        }
                    });
                });
        });

    // Top-right whisper-quiet floating pill toolbar
    let fits_hoop = params.hoop_preset.fits_design(stats);
    egui::Area::new(ui.id().with("path_view_toolbar"))
        .order(egui::Order::Middle)
        .fixed_pos(rect.right_top() + Vec2::new(-10.0, 10.0))
        .pivot(egui::Align2::RIGHT_TOP)
        .show(ui.ctx(), |ui| {
            egui::Frame::NONE
                .fill(visuals.window_fill().linear_multiply(0.94))
                .stroke(visuals.window_stroke())
                .corner_radius(CornerRadius::same(14))
                .inner_margin(egui::Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let hoop_text = if params.hoop_preset == HoopPreset::Off {
                            "Hoop Off".to_owned()
                        } else if fits_hoop {
                            format!("{} {}", icons::CHECK, params.hoop_preset.short_label())
                        } else {
                            format!("{} >{}", icons::WARNING, params.hoop_preset.short_label())
                        };
                        let hoop_color = if params.hoop_preset == HoopPreset::Off {
                            visuals.text_color()
                        } else if fits_hoop {
                            Color32::from_rgb(34, 197, 94)
                        } else {
                            Color32::from_rgb(239, 68, 68)
                        };
                        ui.menu_button(egui::RichText::new(hoop_text).color(hoop_color), |ui| {
                            for preset in HoopPreset::ALL {
                                if ui
                                    .selectable_label(*hoop_preset == preset, preset.menu_label())
                                    .clicked()
                                {
                                    *hoop_preset = preset;
                                    ui.close();
                                }
                            }
                        });

                        ui.separator();
                        if ui.selectable_label(*show_jumps, "Jumps").clicked() {
                            *show_jumps = !*show_jumps;
                        }
                        if ui.selectable_label(*show_cm_grid, "Grid").clicked() {
                            *show_cm_grid = !*show_cm_grid;
                        }
                        if ui
                            .selectable_label(*preview_4bpp_colors, "4bpp")
                            .on_hover_text("Toggle Ink/Stitch RGB vs quantized 16-color machine preview palette")
                            .clicked()
                        {
                            *preview_4bpp_colors = !*preview_4bpp_colors;
                        }

                        ui.separator();
                        for option in CanvasBackdrop::ALL {
                            let (dot_rect, dot_resp) =
                                ui.allocate_exact_size(Vec2::splat(16.0), Sense::click());
                            let border = if *backdrop == option {
                                Stroke::new(2.0_f32, Color32::from_rgb(230, 168, 40))
                            } else {
                                Stroke::new(1.0_f32, Color32::from_gray(130))
                            };
                            ui.painter()
                                .circle(dot_rect.center(), 6.0, option.bg_color(), border);
                            if dot_resp.on_hover_text(option.label()).clicked() {
                                *backdrop = option;
                            }
                        }

                        ui.separator();
                        if ui.button("Fit").on_hover_text("Reset view (F)").clicked() {
                            *zoom = 1.0;
                            *pan = Vec2::ZERO;
                        }
                    });
                });
        });

    // Bottom-center slim stitch scrubber pill
    if params.show_scrubber {
        egui::Area::new(ui.id().with("canvas_scrubber_pill"))
            .order(egui::Order::Middle)
            .fixed_pos(Pos2::new(rect.center().x, rect.bottom() - 12.0))
            .pivot(egui::Align2::CENTER_BOTTOM)
            .show(ui.ctx(), |ui| {
                egui::Frame::NONE
                    .fill(visuals.window_fill().linear_multiply(0.94))
                    .stroke(visuals.window_stroke())
                    .corner_radius(CornerRadius::same(16))
                    .inner_margin(egui::Margin::symmetric(10, 4))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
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
                            let before = *visible_stitches;
                            stitch_scrubber(ui, stitch_steps, visible_stitches);
                            if *visible_stitches != before {
                                *stitch_playing = false;
                                ui.ctx().request_repaint();
                            }
                            ui.label(
                                egui::RichText::new(format!(
                                    "{}×{} mm · ~{}",
                                    mm(stats.width),
                                    mm(stats.height),
                                    format_duration(params.estimated_seconds)
                                ))
                                .monospace(),
                            );
                        });
                    });
            });
    }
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
        thread_color(design, thread_index)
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

fn thread_color(design: &Design, index: usize) -> Color32 {
    let Some(thread) = design.threads.get(index).or_else(|| design.threads.first()) else {
        return Color32::BLACK;
    };
    let rgb = thread.effective_rgb();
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

    fn sample_design(name: &str, max_abs_coord: i32) -> Design {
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
                files: Vec::new(),
                design_names: vec!["Alpha".to_owned(), "ExtraMenuDesign".to_owned()],
                menus: vec![
                    SlotMenuInspection {
                        index: 1,
                        label: Some("Menu 1".to_owned()),
                        files: Vec::new(),
                        design_names: vec!["Alpha".to_owned()],
                    },
                    SlotMenuInspection {
                        index: 2,
                        label: Some("Menu 2".to_owned()),
                        files: Vec::new(),
                        design_names: vec!["ExtraMenuDesign".to_owned()],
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
        assert_eq!(app.hoop_preset, HoopPreset::Standard100);

        app.select_disk_design(1);
        assert_eq!(app.hoop_preset, HoopPreset::Large150x240);

        // Re-selecting the same design (e.g. during rebuild) preserves manual hoop overrides.
        app.hoop_preset = HoopPreset::Mega150x360;
        app.select_disk_design(1);
        assert_eq!(app.hoop_preset, HoopPreset::Mega150x360);

        // Explicitly turning the hoop overlay off stays off when switching designs.
        app.hoop_preset = HoopPreset::Off;
        app.select_disk_design(0);
        assert_eq!(app.hoop_preset, HoopPreset::Off);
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
}
