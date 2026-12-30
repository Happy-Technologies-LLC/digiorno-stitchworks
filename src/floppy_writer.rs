//! One-screen app: pick designs, then write them to a Designer 1 floppy.

use crate::disk::{DiskDesignInput, MAX_DISK_DESIGNS, MAX_MENU_DESIGNS};
use crate::floppy::{
    DriveCatalog, DriveVolume, FormatOffer, FormatOutcome, FormatPrompt, FsFloppyStore,
    LaunchOptions, SystemDriveCatalog, SystemFormatPrompt, TestDriveCatalog,
    TestFloppySession, TestFormatPrompt, WriteOutcome, assert_safe_write_target, backup_menu_files,
    build_write_plan, display_name, eligible_floppy_drives, fits_designer_hoop, floppy_candidates,
    floppy_format_offer, floppy_write_eligibility, friendly_error, load_design_for_writer,
    parse_floppy_writer_args, read_floppy_designs, recheck_format_offer, rotate_to_fit_hoop,
    write_plan_to_store,
};
use crate::formats::is_supported_design_path;
use crate::model::{Design, StitchCommand};
use eframe::egui::{
    self, Color32, ColorImage, FontFamily, FontId, RichText, TextureHandle, TextureOptions, Vec2,
};
use egui_phosphor::regular as icons;
use rfd::FileDialog;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

const APP_TITLE: &str = "Designer 1 Floppy Writer";
const TEST_TITLE: &str = "Designer 1 Floppy Writer — TEST MODE";
const DRIVE_POLL: Duration = Duration::from_millis(1500);
const THUMB: usize = 220;
const WARN: Color32 = Color32::from_rgb(140, 62, 8);
const INK: Color32 = Color32::from_rgb(28, 32, 36);
const MUTED: Color32 = Color32::from_rgb(78, 84, 90);
const PAPER: Color32 = Color32::from_rgb(244, 246, 248);
const CARD: Color32 = Color32::from_rgb(255, 255, 255);
const LINE: Color32 = Color32::from_rgb(214, 220, 226);
const ACCENT: Color32 = Color32::from_rgb(15, 92, 168);
const DANGER: Color32 = Color32::from_rgb(153, 42, 42);

pub fn run() -> eframe::Result {
    run_with_paths(Vec::new())
}

pub fn run_with_paths(initial_paths: Vec<PathBuf>) -> eframe::Result {
    let mut args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if args.is_empty() {
        args = initial_paths.into_iter().map(Into::into).collect();
    } else if !initial_paths.is_empty() && args.iter().all(|arg| !arg.to_string_lossy().starts_with('-'))
    {
        args = initial_paths.into_iter().map(Into::into).collect();
    }
    let options = match parse_floppy_writer_args(args) {
        Ok(options) => options,
        Err(err) => {
            eprintln!("{}", friendly_error(&err));
            LaunchOptions {
                test_floppy: None,
                test_disk: crate::floppy::TestDiskState::Ready,
                paths: Vec::new(),
                help: false,
                zoom: None,
                window_size: None,
            }
        }
    };
    if options.help {
        println!("{}", crate::floppy::floppy_writer_help());
        return Ok(());
    }
    run_with_options(options)
}

pub fn run_with_options(options: LaunchOptions) -> eframe::Result {
    let title = if options.test_floppy.is_some() {
        TEST_TITLE
    } else {
        APP_TITLE
    };
    let size = options.window_size.unwrap_or((1280.0, 720.0));
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("designer1-floppy-writer")
            .with_inner_size([size.0, size.1])
            .with_min_inner_size([800.0, 560.0])
            .with_title(title),
        ..Default::default()
    };
    eframe::run_native(
        title,
        native,
        Box::new(move |cc| {
            install_fonts(&cc.egui_ctx);
            apply_app_style(&cc.egui_ctx);
            if let Some(zoom) = options.zoom {
                cc.egui_ctx.set_zoom_factor(zoom);
            }
            let mut app = FloppyWriterApp::new(options.clone());
            app.add_paths(&cc.egui_ctx, options.paths.clone());
            Ok(Box::new(app))
        }),
    )
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "atkinson".into(),
        egui::FontData::from_static(include_bytes!(
            "../assets/fonts/AtkinsonHyperlegibleNext-Regular.ttf"
        ))
        .into(),
    );
    fonts.font_data.insert(
        "atkinson-semibold".into(),
        egui::FontData::from_static(include_bytes!(
            "../assets/fonts/AtkinsonHyperlegibleNext-SemiBold.ttf"
        ))
        .into(),
    );
    let mut phosphor = egui_phosphor::Variant::Regular.font_data();
    phosphor.tweak.scale = 1.1;
    fonts.font_data.insert("phosphor".into(), phosphor.into());
    fonts.families.insert(
        FontFamily::Proportional,
        vec!["atkinson".into(), "phosphor".into()],
    );
    fonts.families.insert(
        FontFamily::Name("bold".into()),
        vec!["atkinson-semibold".into(), "phosphor".into()],
    );
    ctx.set_fonts(fonts);
}

fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

fn apply_app_style(ctx: &egui::Context) {
    // A sewing-room PC is easier to read in a light theme with large type.
    // set_global_style only changes the active theme, so both themes get the same sizes.
    ctx.set_theme(egui::ThemePreference::Light);
    ctx.all_styles_mut(|style| {
        style.text_styles.insert(egui::TextStyle::Small, FontId::proportional(16.0));
        style.text_styles.insert(egui::TextStyle::Body, FontId::proportional(18.0));
        style.text_styles.insert(egui::TextStyle::Button, FontId::proportional(18.0));
        style.text_styles.insert(egui::TextStyle::Heading, bold(26.0));
        style.spacing.button_padding = Vec2::new(14.0, 8.0);
        style.spacing.item_spacing = Vec2::new(10.0, 8.0);
        style.spacing.window_margin = egui::Margin::same(24);
        style.visuals = egui::Visuals::light();
        style.visuals.override_text_color = Some(INK);
        style.visuals.panel_fill = PAPER;
        style.visuals.window_fill = CARD;
        style.visuals.window_corner_radius = 12.0.into();
        style.visuals.widgets.inactive.bg_fill = Color32::from_rgb(236, 240, 243);
        style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(226, 232, 237);
        style.visuals.widgets.inactive.corner_radius = 8.0.into();
        style.visuals.widgets.hovered.corner_radius = 8.0.into();
        style.visuals.widgets.active.corner_radius = 8.0.into();
        style.visuals.selection.bg_fill = ACCENT;
    });
}

struct LoadedItem {
    path: PathBuf,
    design: Design,
    label: String,
    thumbnail: Option<TextureHandle>,
    hoop_warning: Option<String>,
    can_rotate: bool,
    menu: u8,
    slot: u8,
}

enum Dialog {
    None,
    Replace { existing_count: usize },
    Format { letter: char },
    ConfirmOpen,
    Message { title: String, body: String },
    Done,
}

enum WorkerMsg {
    Progress(String),
    Write(Result<WriteOutcome, String>),
    Read(Result<crate::floppy::FloppyReadResult, String>),
}

struct FloppyWriterApp {
    items: Vec<LoadedItem>,
    warnings: Vec<String>,
    status: String,
    drives: Vec<DriveVolume>,
    selected_drive: Option<char>,
    read_only: bool,
    read_only_reason: Option<String>,
    dialog: Dialog,
    catalog: Box<dyn DriveCatalog>,
    formatter: Box<dyn FormatPrompt>,
    test_mode: bool,
    test_folder: Option<PathBuf>,
    busy: bool,
    progress: String,
    worker: Option<Receiver<WorkerMsg>>,
    last_drive_poll: Instant,
    undo_remove: Option<(usize, LoadedItem)>,
    style_ready: bool,
    busy_started: Option<Instant>,
    hold_done_until: Option<Instant>,
    selected: Option<usize>,
    menu_tab: u8,
    planned_bytes: Option<u64>,
}

impl FloppyWriterApp {
    fn new(options: LaunchOptions) -> Self {
        let (catalog, formatter, test_mode, test_folder, status): (
            Box<dyn DriveCatalog>,
            Box<dyn FormatPrompt>,
            bool,
            Option<PathBuf>,
            String,
        ) = if let Some(folder) = options.test_floppy {
            match TestFloppySession::prepare(folder, options.test_disk) {
                Ok(session) => {
                    let path = session.folder.clone();
                    (
                        Box::new(TestDriveCatalog::new(session.clone())),
                        Box::new(TestFormatPrompt::new(session)),
                        true,
                        Some(path),
                        "TEST MODE: this folder is a pretend floppy. No real drive is used.".to_owned(),
                    )
                }
                Err(err) => (
                    Box::new(SystemDriveCatalog),
                    Box::new(SystemFormatPrompt),
                    false,
                    None,
                    friendly_error(&err),
                ),
            }
        } else {
            (
                Box::new(SystemDriveCatalog),
                Box::new(SystemFormatPrompt),
                false,
                None,
                "Add designs, put a floppy in the drive, then press Write to floppy.".to_owned(),
            )
        };
        let mut app = Self {
            items: Vec::new(),
            warnings: Vec::new(),
            status,
            drives: Vec::new(),
            selected_drive: None,
            read_only: false,
            read_only_reason: None,
            dialog: Dialog::None,
            catalog,
            formatter,
            test_mode,
            test_folder,
            busy: false,
            progress: String::new(),
            worker: None,
            last_drive_poll: Instant::now(),
            undo_remove: None,
            style_ready: false,
            busy_started: None,
            hold_done_until: None,
            selected: None,
            menu_tab: 1,
            planned_bytes: None,
        };
        app.refresh_drives();
        app
    }

    fn refresh_drives(&mut self) {
        self.last_drive_poll = Instant::now();
        match self.catalog.list_volumes() {
            Ok(volumes) => {
                let previous = self.selected_drive;
                self.drives = floppy_candidates(&volumes);
                if self
                    .selected_drive
                    .is_none_or(|letter| !self.drives.iter().any(|d| d.letter == letter))
                {
                    self.selected_drive = eligible_floppy_drives(&volumes)
                        .first()
                        .map(|d| d.letter)
                        .or_else(|| self.drives.first().map(|d| d.letter));
                }
                if previous != self.selected_drive && !self.busy && self.items.is_empty() {
                    self.status = self.drive_status();
                }
            }
            Err(err) => {
                self.warnings
                    .push(format!("Could not look for a floppy drive. {}", friendly_error(&err)));
            }
        }
    }

    fn drive_status(&self) -> String {
        if self.test_mode {
            return match self.drives.first() {
                Some(drive) if drive.media_absent => {
                    "The pretend drive is empty. Put a disk in.".to_owned()
                }
                Some(drive) if !drive.ready => {
                    "The pretend disk needs to be formatted before writing.".to_owned()
                }
                Some(_) => "The pretend floppy is ready.".to_owned(),
                None => "No pretend floppy is available.".to_owned(),
            };
        }
        match self.selected_volume_cached() {
            Some(drive) if drive.media_absent => {
                "Put a floppy disk in the drive.".to_owned()
            }
            Some(drive) if floppy_write_eligibility(drive).is_ok() => {
                "Floppy disk ready.".to_owned()
            }
            Some(_) => "The drive is not ready to write.".to_owned(),
            None => "No floppy drive found. Plug in the floppy drive.".to_owned(),
        }
    }

    fn add_paths(&mut self, ctx: &egui::Context, paths: impl IntoIterator<Item = PathBuf>) {
        if self.read_only {
            self.dialog = Dialog::Message {
                title: "This disk is read-only".to_owned(),
                body: "This disk has more designs than this app can rewrite. You can look at it, but designs cannot be added or written.".to_owned(),
            };
            return;
        }
        let before = self.items.len();
        for path in paths {
            if self.items.len() >= MAX_DISK_DESIGNS {
                self.warnings.push(format!(
                    "A floppy holds {MAX_DISK_DESIGNS} designs. {} was not added.",
                    file_label(&path)
                ));
                continue;
            }
            if !is_supported_design_path(&path) {
                self.warnings.push(format!(
                    "{} is not a design file this app can open.",
                    file_label(&path)
                ));
                continue;
            }
            match load_design_for_writer(&path) {
                Ok(design) => self.push_design(ctx, path, design, None, None),
                Err(err) => self.warnings.push(format!(
                    "Could not open {}. {}",
                    file_label(&path),
                    friendly_error(&err)
                )),
            }
        }
        self.renumber_composed_slots();
        self.refresh_estimate();
        if self.items.len() > before {
            self.selected = Some(self.items.len() - 1);
            if before == 0 {
                self.menu_tab = 1;
                self.selected = Some(0);
            } else {
                self.menu_tab = self.items.last().map(|item| item.menu).unwrap_or(1);
            }
            self.status = "Designs added. Check the menus, then write the floppy.".to_owned();
        }
    }

    fn push_design(
        &mut self,
        ctx: &egui::Context,
        path: PathBuf,
        design: Design,
        menu: Option<u8>,
        slot: Option<u8>,
    ) {
        let label = display_name(&design.name, &path);
        let (hoop_warning, can_rotate) = hoop_status(&design);
        let thumbnail = Some(make_thumbnail(ctx, &design, &label));
        let index = self.items.len();
        self.items.push(LoadedItem {
            path,
            design,
            label,
            thumbnail,
            hoop_warning,
            can_rotate,
            menu: menu.unwrap_or((index / MAX_MENU_DESIGNS + 1) as u8),
            slot: slot.unwrap_or((index % MAX_MENU_DESIGNS + 1) as u8),
        });
    }

    fn renumber_composed_slots(&mut self) {
        if self.read_only {
            return;
        }
        for (idx, item) in self.items.iter_mut().enumerate() {
            item.menu = (idx / MAX_MENU_DESIGNS + 1) as u8;
            item.slot = (idx % MAX_MENU_DESIGNS + 1) as u8;
        }
    }

    fn selected_volume_cached(&self) -> Option<&DriveVolume> {
        let letter = self.selected_drive?;
        self.drives.iter().find(|volume| volume.letter == letter)
    }

    fn selected_volume(&self) -> Option<DriveVolume> {
        let letter = self.selected_drive?;
        self.catalog
            .list_volumes()
            .ok()?
            .into_iter()
            .find(|volume| volume.letter == letter)
    }

    fn write_clicked(&mut self, ctx: &egui::Context, replace_confirmed: bool) {
        if self.busy {
            return;
        }
        self.refresh_drives();
        if self.read_only {
            self.dialog = Dialog::Message {
                title: "This disk cannot be rewritten".to_owned(),
                body: self
                    .read_only_reason
                    .clone()
                    .unwrap_or_else(|| "Writing is turned off for this disk.".to_owned()),
            };
            return;
        }
        if self.items.is_empty() {
            self.dialog = Dialog::Message {
                title: "No designs yet".to_owned(),
                body: "Add at least one design first.".to_owned(),
            };
            return;
        }
        let Some(volume) = self.selected_volume() else {
            self.dialog = Dialog::Message {
                title: "No floppy drive".to_owned(),
                body: "Plug in the floppy drive and put a disk in it.".to_owned(),
            };
            return;
        };
        if let Err(reject) = floppy_write_eligibility(&volume) {
            match floppy_format_offer(&volume) {
                FormatOffer::Allowed => {
                    self.dialog = Dialog::Format {
                        letter: volume.letter,
                    };
                }
                FormatOffer::InsertDisk => {
                    self.dialog = Dialog::Message {
                        title: "Put a disk in".to_owned(),
                        body: "Put a floppy disk in the drive, then try again.".to_owned(),
                    };
                }
                FormatOffer::AlreadyFormatted | FormatOffer::Refused(_) => {
                    self.dialog = Dialog::Message {
                        title: "Cannot write to that drive".to_owned(),
                        body: reject.message(),
                    };
                }
            }
            return;
        }
        if let Err(err) = assert_safe_write_target(&volume) {
            self.dialog = Dialog::Message {
                title: "Cannot write to that drive".to_owned(),
                body: err.to_string(),
            };
            return;
        }

        let inputs = self.disk_inputs();
        let (tx, rx) = mpsc::channel();
        self.worker = Some(rx);
        self.busy = true;
        self.busy_started = Some(Instant::now());
        self.progress = "Preparing the disk…".to_owned();
        self.status = self.progress.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(WorkerMsg::Progress("Preparing the disk…".to_owned()));
            ctx.request_repaint();
            let plan = match build_write_plan(&inputs, "Designer 1") {
                Ok(plan) => plan,
                Err(err) => {
                    let _ = tx.send(WorkerMsg::Write(Err(friendly_error(&err))));
                    ctx.request_repaint();
                    return;
                }
            };
            let _ = tx.send(WorkerMsg::Progress("Writing the designs…".to_owned()));
            ctx.request_repaint();
            let store = FsFloppyStore::new(&volume.root);
            let _ = tx.send(WorkerMsg::Progress("Checking the disk…".to_owned()));
            ctx.request_repaint();
            match write_plan_to_store(&store, &volume, &plan, replace_confirmed) {
                Ok(outcome) => {
                    let _ = tx.send(WorkerMsg::Write(Ok(outcome)));
                }
                Err(err) => {
                    let _ = tx.send(WorkerMsg::Write(Err(friendly_error(&err))));
                }
            }
            ctx.request_repaint();
        });
    }

    fn disk_inputs(&self) -> Vec<DiskDesignInput> {
        self.items
            .iter()
            .enumerate()
            .map(|(idx, item)| DiskDesignInput {
                slot: (idx + 1) as u8,
                source: item.path.clone(),
                label: item.label.clone(),
                design: item.design.clone(),
            })
            .collect()
    }

    fn request_open_floppy(&mut self, ctx: &egui::Context) {
        if self.busy {
            return;
        }
        if !self.items.is_empty() {
            self.dialog = Dialog::ConfirmOpen;
            return;
        }
        self.open_floppy(ctx);
    }

    fn open_floppy(&mut self, ctx: &egui::Context) {
        self.refresh_drives();
        let Some(volume) = self.selected_volume() else {
            self.dialog = Dialog::Message {
                title: "No floppy drive".to_owned(),
                body: "Plug in the floppy drive and put a disk in it.".to_owned(),
            };
            return;
        };
        if volume.kind != crate::floppy::DriveKind::Removable {
            self.dialog = Dialog::Message {
                title: "Not a floppy".to_owned(),
                body: "Only a floppy disk can be opened here.".to_owned(),
            };
            return;
        }
        if volume.media_absent || !volume.ready {
            self.dialog = Dialog::Message {
                title: "Put a disk in".to_owned(),
                body: "Put a floppy disk in the drive, then try again.".to_owned(),
            };
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.worker = Some(rx);
        self.busy = true;
        self.busy_started = Some(Instant::now());
        self.progress = "Reading the floppy…".to_owned();
        self.status = self.progress.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let store = FsFloppyStore::new(&volume.root);
            match read_floppy_designs(&store) {
                Ok(result) => {
                    let _ = tx.send(WorkerMsg::Read(Ok(result)));
                }
                Err(err) => {
                    let _ = tx.send(WorkerMsg::Read(Err(friendly_error(&err))));
                }
            }
            ctx.request_repaint();
        });
    }

    fn finish_open(&mut self, ctx: &egui::Context, result: crate::floppy::FloppyReadResult) {
        self.items.clear();
        for loaded in result.designs {
            self.push_design(
                ctx,
                loaded.path,
                loaded.design,
                Some(loaded.menu),
                Some(loaded.slot),
            );
        }
        self.read_only = result.read_only;
        self.read_only_reason = result.reason.clone();
        self.selected = if self.items.is_empty() { None } else { Some(0) };
        self.menu_tab = self.items.first().map(|item| item.menu).unwrap_or(1);
        self.refresh_estimate();
        self.status = if result.read_only {
            "This disk is read-only. Writing is turned off.".to_owned()
        } else {
            format!("Opened {} designs from the floppy.", self.items.len())
        };
    }

    fn save_copy_then_replace(&mut self, ctx: &egui::Context) {
        let Some(volume) = self.selected_volume() else {
            return;
        };
        if let Some(folder) = FileDialog::new().pick_folder() {
            let store = FsFloppyStore::new(&volume.root);
            if let Err(err) = backup_menu_files(&store, &folder) {
                self.dialog = Dialog::Message {
                    title: "Could not save a copy".to_owned(),
                    body: friendly_error(&err),
                };
                return;
            }
            self.status = "A copy was saved on this PC. Replacing the disk designs now.".to_owned();
        } else {
            return;
        }
        self.write_clicked(ctx, true);
    }

    fn finish_write_success(&mut self) {
        self.busy = false;
        self.busy_started = None;
        self.hold_done_until = None;
        self.progress.clear();
        self.status = "Done. You can take the disk out.".to_owned();
        self.dialog = Dialog::Done;
    }

    fn poll_worker(&mut self, ctx: &egui::Context) {
        if let Some(until) = self.hold_done_until {
            if Instant::now() >= until {
                self.finish_write_success();
            }
            return;
        }
        let Some(rx) = self.worker.as_ref() else {
            return;
        };
        loop {
            match rx.try_recv() {
                Ok(WorkerMsg::Progress(text)) => {
                    self.progress = text.clone();
                    self.status = text;
                }
                Ok(WorkerMsg::Write(Ok(WriteOutcome::Done))) => {
                    self.worker = None;
                    self.refresh_drives();
                    let started = self.busy_started.unwrap_or_else(Instant::now);
                    if self.test_mode && started.elapsed() < Duration::from_millis(1600) {
                        self.hold_done_until = Some(started + Duration::from_millis(1600));
                        self.progress = "Checking the written designs…".to_owned();
                    } else {
                        self.finish_write_success();
                    }
                    break;
                }
                Ok(WorkerMsg::Write(Ok(WriteOutcome::NeedsReplaceConfirm { existing }))) => {
                    self.busy = false;
                    self.worker = None;
                    self.progress.clear();
                    self.status = "This disk already has designs.".to_owned();
                    self.dialog = Dialog::Replace {
                        existing_count: existing.design_count,
                    };
                    break;
                }
                Ok(WorkerMsg::Write(Ok(WriteOutcome::NeedsFormat))) => {
                    self.busy = false;
                    self.worker = None;
                    self.progress.clear();
                    self.status = "This disk needs to be formatted.".to_owned();
                    if let Some(letter) = self.selected_drive {
                        self.dialog = Dialog::Format { letter };
                    }
                    break;
                }
                Ok(WorkerMsg::Write(Ok(WriteOutcome::DoesNotFit { .. }))) => {
                    self.busy = false;
                    self.worker = None;
                    self.progress.clear();
                    self.dialog = Dialog::Message {
                        title: "The designs do not fit".to_owned(),
                        body: "These designs need more room than this disk has. Remove a design and try again.".to_owned(),
                    };
                    break;
                }
                Ok(WorkerMsg::Write(Err(err))) => {
                    self.busy = false;
                    self.worker = None;
                    self.progress.clear();
                    self.dialog = Dialog::Message {
                        title: "The disk was not written".to_owned(),
                        body: err,
                    };
                    break;
                }
                Ok(WorkerMsg::Read(Ok(result))) => {
                    self.busy = false;
                    self.worker = None;
                    self.progress.clear();
                    self.finish_open(ctx, result);
                    break;
                }
                Ok(WorkerMsg::Read(Err(err))) => {
                    self.busy = false;
                    self.worker = None;
                    self.progress.clear();
                    self.dialog = Dialog::Message {
                        title: "Could not read the floppy".to_owned(),
                        body: err,
                    };
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.busy = false;
                    self.worker = None;
                    self.progress.clear();
                    self.dialog = Dialog::Message {
                        title: "The disk work stopped".to_owned(),
                        body: "The disk work stopped before it finished. Try again.".to_owned(),
                    };
                    break;
                }
            }
        }
    }
}


impl eframe::App for FloppyWriterApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if !self.style_ready {
            install_fonts(&ctx);
            apply_app_style(&ctx);
            self.style_ready = true;
        }
        self.poll_worker(&ctx);
        if !self.busy && self.last_drive_poll.elapsed() >= DRIVE_POLL {
            self.refresh_drives();
        }
        ctx.request_repaint_after(if self.hold_done_until.is_some() {
            Duration::from_millis(100)
        } else {
            DRIVE_POLL
        });

        if !self.busy && !ctx.input(|i| i.raw.dropped_files.is_empty()) {
            let dropped: Vec<PathBuf> = ctx.input(|i| {
                i.raw
                    .dropped_files
                    .iter()
                    .filter_map(|file| file.path.clone())
                    .collect()
            });
            self.add_paths(&ctx, dropped);
        }

        let compact = ctx.content_rect().height() < 540.0;
        let pad = if compact { 16 } else { 24 };

        if self.test_mode || !self.items.is_empty() {
            egui::Panel::top("top")
                .frame(
                    egui::Frame::new()
                        .fill(PAPER)
                        .inner_margin(egui::Margin::symmetric(pad, if compact { 8 } else { 12 })),
                )
                .show_inside(ui, |ui| {
                    ui.horizontal(|ui| {
                        if self.test_mode {
                            ui.label(RichText::new("Test mode").font(bold(16.0)).color(WARN));
                            ui.add_space(12.0);
                        }
                        if !self.items.is_empty() {
                            let menus = self.menu_count();
                            for menu in 1..=menus {
                                let count = self.items.iter().filter(|item| item.menu == menu).count();
                                let label = format!("Menu {menu}   {count}");
                                let selected = self.menu_tab == menu;
                                let text = if selected {
                                    RichText::new(label).font(bold(18.0)).color(Color32::WHITE)
                                } else {
                                    RichText::new(label).font(bold(18.0)).color(INK)
                                };
                                let button = egui::Button::new(text)
                                    .fill(if selected { ACCENT } else { CARD })
                                    .stroke(egui::Stroke::new(
                                        1.0_f32,
                                        if selected { ACCENT } else { LINE },
                                    ))
                                    .min_size(Vec2::new(128.0, if compact { 36.0 } else { 40.0 }));
                                if ui.add(button).clicked() {
                                    self.menu_tab = menu;
                                    let selection_on_menu = self.selected.is_some_and(|idx| {
                                        self.items.get(idx).is_some_and(|item| item.menu == menu)
                                    });
                                    if !selection_on_menu {
                                        self.selected =
                                            self.items.iter().position(|item| item.menu == menu);
                                    }
                                }
                            }
                        }
                    });
                });
        }

        egui::Panel::bottom("footer")
            .frame(
                egui::Frame::new()
                    .fill(CARD)
                    .inner_margin(egui::Margin::symmetric(pad, if compact { 10 } else { 14 })),
            )
            .show_inside(ui, |ui| {
                if !self.items.is_empty() {
                    self.draw_selection_bar(ui, &ctx);
                    ui.add_space(if compact { 6.0 } else { 8.0 });
                }
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        let button_reserve = if self.items.is_empty() { 400.0 } else { 560.0 };
                        ui.set_max_width((ui.available_width() - button_reserve).max(160.0));
                        if compact {
                            ui.label(RichText::new(self.compact_status()).font(bold(16.0)));
                        } else {
                            ui.label(RichText::new(self.drive_status()).font(bold(18.0)));
                            if let Some(sentence) = self.fullness_sentence() {
                                ui.label(RichText::new(sentence).color(MUTED).size(16.0));
                            }
                        }
                        self.paint_meter(ui);
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let can_write = self.can_write();
                        let write = egui::Button::new(
                            RichText::new(format!("{}  Write to floppy", icons::FLOPPY_DISK))
                                .font(bold(18.0))
                                .color(if can_write { Color32::WHITE } else { MUTED }),
                        )
                        .fill(if can_write {
                            ACCENT
                        } else {
                            Color32::from_rgb(220, 226, 232)
                        })
                        .min_size(Vec2::new(210.0, if compact { 42.0 } else { 48.0 }));
                        if ui.add_enabled(can_write, write).clicked() {
                            self.write_clicked(&ctx, false);
                        }
                        if ui
                            .add_enabled(
                                !self.busy,
                                egui::Button::new(format!("{}  Open floppy", icons::FOLDER_OPEN))
                                    .min_size(Vec2::new(150.0, if compact { 42.0 } else { 48.0 })),
                            )
                            .clicked()
                        {
                            self.request_open_floppy(&ctx);
                        }
                        if !self.items.is_empty()
                            && ui
                                .add_enabled(
                                    !self.busy && !self.read_only,
                                    egui::Button::new(format!("{}  Add designs", icons::PLUS))
                                        .min_size(Vec2::new(150.0, if compact { 42.0 } else { 48.0 })),
                                )
                                .clicked()
                            && let Some(paths) = FileDialog::new()
                                .add_filter("Designs", crate::formats::ALL_SUPPORTED_EXTENSIONS)
                                .pick_files()
                        {
                            self.add_paths(&ctx, paths);
                        }
                    });
                });
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(PAPER).inner_margin(egui::Margin::same(pad)))
            .show_inside(ui, |ui| {
                if self.read_only {
                    ui.label(
                        RichText::new(
                            "This disk has more designs than this app can rewrite. You can look, and nothing was dropped. Writing is turned off.",
                        )
                        .color(WARN)
                        .size(16.0),
                    );
                    ui.add_space(8.0);
                }
                if !self.warnings.is_empty() {
                    for warning in &self.warnings {
                        ui.colored_label(WARN, warning);
                    }
                    if ui
                        .add(egui::Button::new("Clear messages").min_size(Vec2::new(140.0, 32.0)))
                        .clicked()
                    {
                        self.warnings.clear();
                    }
                    ui.add_space(8.0);
                }

                if self.items.is_empty() {
                    self.draw_drop_zone(ui, &ctx);
                    return;
                }

                self.draw_menu(ui, &ctx);
            });

        self.show_dialog(&ctx);
        if self.busy {
            egui::Modal::new(egui::Id::new("busy"))
                .frame(dialog_frame())
                .show(&ctx, |ui| {
                    let reading = self.progress.starts_with("Reading");
                    ui.set_min_width(DIALOG_WIDTH);
                    ui.set_max_width(DIALOG_WIDTH);
                    ui.label(
                        RichText::new(if reading {
                            "Reading the floppy"
                        } else {
                            "Writing the floppy"
                        })
                        .font(bold(26.0)),
                    );
                    ui.add_space(12.0);
                    ui.label(&self.progress);
                    ui.label("Leave the disk in the drive until this finishes.");
                    ui.add_space(16.0);
                    paint_progress(ui, 0.62);
                });
        }
    }
}

impl FloppyWriterApp {
    fn menu_count(&self) -> u8 {
        if self.items.is_empty() {
            return 1;
        }
        if self.read_only {
            self.items.iter().map(|item| item.menu).max().unwrap_or(1)
        } else {
            ((self.items.len() + MAX_MENU_DESIGNS - 1) / MAX_MENU_DESIGNS).max(1) as u8
        }
    }

    fn can_write(&self) -> bool {
        if self.busy || self.read_only || self.items.is_empty() {
            return false;
        }
        self.selected_volume_cached()
            .is_some_and(|drive| floppy_write_eligibility(drive).is_ok())
    }

    fn refresh_estimate(&mut self) {
        if self.items.is_empty() || self.read_only {
            self.planned_bytes = None;
            return;
        }
        self.planned_bytes = build_write_plan(&self.disk_inputs(), "Designer 1")
            .ok()
            .map(|plan| plan.total_bytes);
    }

    fn compact_status(&self) -> String {
        let drive = if self.test_mode {
            match self.drives.first() {
                Some(drive) if drive.media_absent => "No disk",
                Some(drive) if !drive.ready => "Needs format",
                Some(_) => "Ready",
                None => "No drive",
            }
        } else {
            match self.selected_volume_cached() {
                Some(drive) if drive.media_absent => "Put a disk in",
                Some(drive) if floppy_write_eligibility(drive).is_ok() => "Ready",
                Some(_) => "Not ready",
                None => "No drive",
            }
        };
        match self.fullness_sentence() {
            Some(sentence) => {
                let short = sentence
                    .replace("After writing, the disk will be about ", "About ")
                    .replace(" after writing", "")
                    .replace("The disk is about ", "About ")
                    .replace(" full.", " full");
                format!("{drive}. {short}")
            }
            None => drive.to_owned(),
        }
    }

    fn fullness_sentence(&self) -> Option<String> {
        let drive = self.selected_volume_cached()?;
        let total = drive.total_bytes.filter(|total| *total > 0)?;
        let free = drive.free_bytes?;
        let used = total.saturating_sub(free);
        if let Some(plan) = self.planned_bytes {
            if plan > free.saturating_add(used.min(plan)) && plan > free {
                return Some("These designs will not fit on this disk.".to_owned());
            }
            let reclaim = crate::floppy::replaceable_menu_bytes(&drive.root);
            let available = free.saturating_add(reclaim);
            if plan > available {
                return Some("These designs will not fit on this disk.".to_owned());
            }
            let after = used.saturating_sub(reclaim).saturating_add(plan).min(total);
            let pct = ((after as f64 / total as f64) * 100.0).round() as u32;
            return Some(format!("After writing, the disk will be about {pct}% full."));
        }
        let pct = ((used as f64 / total as f64) * 100.0).round() as u32;
        Some(format!("The disk is about {pct}% full."))
    }

    fn paint_meter(&self, ui: &mut egui::Ui) {
        let Some(drive) = self.selected_volume_cached() else {
            return;
        };
        let (Some(total), Some(free)) = (drive.total_bytes, drive.free_bytes) else {
            return;
        };
        if total == 0 {
            return;
        }
        let used = total.saturating_sub(free);
        let reclaim = crate::floppy::replaceable_menu_bytes(&drive.root);
        let after = self
            .planned_bytes
            .map(|plan| used.saturating_sub(reclaim).saturating_add(plan).min(total))
            .unwrap_or(used);
        let fraction = (after as f32 / total as f32).clamp(0.0, 1.0);
        let width = ui.available_width().clamp(120.0, 240.0);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 8.0), egui::Sense::hover());
        ui.painter().rect_filled(rect, 4.0, Color32::from_rgb(226, 232, 237));
        if fraction > 0.0 {
            let mut fill = rect;
            fill.set_width((rect.width() * fraction).max(8.0));
            let color = if fraction > 0.9 { DANGER } else { ACCENT };
            ui.painter().rect_filled(fill, 4.0, color);
        }
    }

    fn draw_drop_zone(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let rect = ui.available_rect_before_wrap();
        ui.painter().rect(
            rect,
            16.0,
            CARD,
            egui::Stroke::new(2.0_f32, ACCENT),
            egui::StrokeKind::Inside,
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect.shrink(24.0)), |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space((rect.height() * 0.18).max(12.0));
                ui.label(RichText::new(icons::DOWNLOAD_SIMPLE).size(42.0).color(ACCENT));
                ui.add_space(8.0);
                ui.label(RichText::new("Drop designs here").font(bold(28.0)));
                ui.label(RichText::new("or choose files from this computer").color(MUTED));
                ui.add_space(16.0);
                let add = egui::Button::new(
                    RichText::new(format!("{}  Add designs", icons::PLUS))
                        .font(bold(20.0))
                        .color(Color32::WHITE),
                )
                .fill(ACCENT)
                .min_size(Vec2::new(220.0, 52.0));
                if ui
                    .add_enabled(!self.busy && !self.read_only, add)
                    .clicked()
                    && let Some(paths) = FileDialog::new()
                        .add_filter("Designs", crate::formats::ALL_SUPPORTED_EXTENSIONS)
                        .pick_files()
                {
                    self.add_paths(ctx, paths);
                }
                if self.test_mode {
                    ui.add_space(8.0);
                    if ui
                        .add_enabled(
                            !self.busy && !self.read_only,
                            egui::Button::new("Add sample designs").min_size(Vec2::new(220.0, 44.0)),
                        )
                        .clicked()
                    {
                        self.add_paths(ctx, sample_design_paths());
                    }
                }
            });
        });
    }

    fn draw_menu(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let menu = self.menu_tab;
        let slots: Vec<u8> = if self.read_only {
            let mut slots: Vec<u8> = self
                .items
                .iter()
                .filter(|item| item.menu == menu)
                .map(|item| item.slot)
                .collect();
            slots.sort_unstable();
            slots
        } else {
            (1..=MAX_MENU_DESIGNS as u8).collect()
        };
        let columns = if ui.available_width() < 700.0 { 2 } else { 3 };
        let gap = 16.0;
        ui.spacing_mut().item_spacing = Vec2::new(gap, gap);
        let card_w = ((ui.available_width() - gap * (columns as f32 - 1.0)) / columns as f32)
            .floor()
            .max(160.0);
        let rows = slots.len().div_ceil(columns).max(1);
        let grid_h = ui.available_height().max(80.0);
        let min_card = if rows >= 3 {
            112.0
        } else if grid_h < 360.0 {
            118.0
        } else {
            156.0
        };
        let fit_h = ((grid_h - gap * (rows as f32 - 1.0)) / rows as f32).floor();
        let card_h = if fit_h >= min_card {
            fit_h.min(196.0)
        } else {
            min_card
        };
        let thumb = (card_h - if card_h < 150.0 { 52.0 } else { 92.0 })
            .clamp(48.0, 156.0)
            .min(card_w - 36.0);

        let mut drop_to = None;
        egui::ScrollArea::vertical()
            .id_salt("menu-grid")
            .max_height(grid_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(ui.max_rect()));
                for row in slots.chunks(columns) {
                    ui.horizontal(|ui| {
                        for slot in row {
                            let found = self
                                .items
                                .iter()
                                .position(|item| item.menu == menu && item.slot == *slot);
                            let (_, dropped) = ui.dnd_drop_zone::<usize, _>(
                                egui::Frame::new().inner_margin(0.0).outer_margin(0.0),
                                |ui| {
                                    self.draw_card(ui, found, *slot, card_w, card_h, thumb);
                                },
                            );
                            if let (Some(from), Some(to)) = (dropped, found) {
                                drop_to = Some((*from, to));
                            }
                        }
                    });
                }
            });
        if let Some((from, to)) = drop_to
            && from != to
            && !self.read_only
            && !self.busy
        {
            let item = self.items.remove(from);
            let to = if from < to { to - 1 } else { to };
            self.items.insert(to.min(self.items.len()), item);
            self.renumber_composed_slots();
            self.selected = Some(to.min(self.items.len().saturating_sub(1)));
            self.refresh_estimate();
        }
        let _ = ctx;
    }

    fn draw_card(
        &mut self,
        ui: &mut egui::Ui,
        found: Option<usize>,
        slot: u8,
        card_w: f32,
        card_h: f32,
        thumb: f32,
    ) {
        let selected = found.is_some() && found == self.selected;
        let warning = found.and_then(|idx| self.items[idx].hoop_warning.clone());
        let stroke = if selected {
            egui::Stroke::new(2.0_f32, ACCENT)
        } else if warning.is_some() {
            egui::Stroke::new(2.0_f32, WARN)
        } else {
            egui::Stroke::new(1.0_f32, LINE)
        };
        let fill = if warning.is_some() {
            Color32::from_rgb(255, 246, 232)
        } else if found.is_none() {
            Color32::from_rgb(248, 250, 251)
        } else {
            CARD
        };
        let (rect, _) = ui.allocate_exact_size(Vec2::new(card_w, card_h), egui::Sense::hover());
        ui.painter().rect(
            rect,
            12.0,
            fill,
            stroke,
            egui::StrokeKind::Inside,
        );
        let inner = rect.shrink(12.0);
        let previous_clip = ui.clip_rect();
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
            ui.set_clip_rect(inner.intersect(previous_clip));
            ui.vertical_centered(|ui| {
                if let Some(idx) = found {
                    let item = &self.items[idx];
                    let compact_card = inner.height() < 120.0;
                    if let Some(texture) = &item.thumbnail {
                        let reserve = if compact_card {
                            36.0
                        } else if warning.is_some() {
                            78.0
                        } else {
                            78.0
                        };
                        let side = thumb
                            .min(inner.width())
                            .min((inner.height() - reserve).max(36.0));
                        ui.image((texture.id(), Vec2::splat(side)));
                    }
                    let name_size = if compact_card { 18.0 } else { 22.0 };
                    ui.label(RichText::new(&item.label).font(bold(name_size)).color(INK));
                    if !compact_card && warning.is_none() {
                        let stats = item.design.stats();
                        let width_mm = stats.width as f32 * 0.1;
                        let height_mm = stats.height as f32 * 0.1;
                        ui.label(
                            RichText::new(format!(
                                "{width_mm:.0} × {height_mm:.0} mm   {:.1} × {:.1} in",
                                width_mm / 25.4,
                                height_mm / 25.4
                            ))
                            .size(15.0)
                            .color(MUTED),
                        );
                    }
                    if warning.is_some() {
                        ui.label(
                            RichText::new("Too big for the hoop")
                                .font(bold(16.0))
                                .color(WARN),
                        );
                    }
                } else {
                    ui.add_space((thumb * 0.35).min(36.0));
                    ui.label(RichText::new(format!("Spot {slot}")).color(MUTED).size(16.0));
                    ui.label(RichText::new("Empty").font(bold(20.0)).color(MUTED));
                }
            });
        });
        ui.set_clip_rect(previous_clip);
        if let Some(idx) = found {
            let drag_id = ui.id().with(("card", idx));
            let drag = ui.interact(rect, drag_id, egui::Sense::click_and_drag());
            if drag.clicked() {
                self.selected = Some(idx);
            }
            if drag.dragged() && !self.read_only {
                egui::DragAndDrop::set_payload(ui.ctx(), idx);
            }
        }
    }

    fn draw_selection_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let Some(idx) = self.selected.filter(|idx| *idx < self.items.len()) else {
            ui.label(RichText::new("Select a design to move or remove it. Drag a card to reorder.").color(MUTED));
            return;
        };
        let label = self.items[idx].label.clone();
        let can_rotate = self.items[idx].can_rotate;
        let warning = self.items[idx].hoop_warning.clone();
        ui.horizontal(|ui| {
            ui.label(RichText::new(label).font(bold(18.0)));
            if warning.is_some() {
                ui.colored_label(WARN, "Too big for the hoop");
            }
            ui.add_space(8.0);
            let editable = !self.read_only && !self.busy;
            if ui
                .add_enabled(
                    editable && idx > 0,
                    egui::Button::new(format!("{}  Earlier", icons::ARROW_LEFT)).min_size(Vec2::new(120.0, 40.0)),
                )
                .clicked()
            {
                self.items.swap(idx, idx - 1);
                self.selected = Some(idx - 1);
                self.renumber_composed_slots();
                self.menu_tab = self.items[idx - 1].menu;
                self.undo_remove = None;
            }
            if ui
                .add_enabled(
                    editable && idx + 1 < self.items.len(),
                    egui::Button::new(format!("{}  Later", icons::ARROW_RIGHT)).min_size(Vec2::new(110.0, 40.0)),
                )
                .clicked()
            {
                self.items.swap(idx, idx + 1);
                self.selected = Some(idx + 1);
                self.renumber_composed_slots();
                self.menu_tab = self.items[idx + 1].menu;
                self.undo_remove = None;
            }
            if ui
                .add_enabled(
                    editable,
                    egui::Button::new(
                        RichText::new(format!("{}  Remove", icons::TRASH)).color(DANGER),
                    )
                    .min_size(Vec2::new(120.0, 40.0)),
                )
                .clicked()
            {
                let item = self.items.remove(idx);
                self.undo_remove = Some((idx, item));
                self.renumber_composed_slots();
                self.selected = self
                    .items
                    .iter()
                    .position(|item| item.menu == self.menu_tab)
                    .or_else(|| {
                        if self.items.is_empty() {
                            None
                        } else {
                            Some(self.items.len() - 1)
                        }
                    });
                if let Some(selected) = self.selected {
                    self.menu_tab = self.items[selected].menu;
                }
                self.refresh_estimate();
                self.status = "A design was removed.".to_owned();
            }
            if can_rotate
                && ui
                    .add_enabled(
                        editable,
                        egui::Button::new("Rotate to fit").min_size(Vec2::new(140.0, 40.0)),
                    )
                    .clicked()
                && let Ok(Some(rotated)) = rotate_to_fit_hoop(&self.items[idx].design)
            {
                self.items[idx].design = rotated;
                self.items[idx].thumbnail =
                    Some(make_thumbnail(ctx, &self.items[idx].design, &self.items[idx].label));
                let (warning, can_rotate) = hoop_status(&self.items[idx].design);
                self.items[idx].hoop_warning = warning;
                self.items[idx].can_rotate = can_rotate;
            }
            if let Some(removed) = self.undo_remove.as_ref().map(|(_, item)| item.label.clone()) {
                ui.add_space(8.0);
                ui.label(format!("{removed} was removed."));
                if ui
                    .button(format!("{}  Undo", icons::ARROW_COUNTER_CLOCKWISE))
                    .clicked()
                {
                    self.undo_last_remove(ctx, 0);
                }
            }
        });
    }

    fn undo_last_remove(&mut self, ctx: &egui::Context, index: usize) {
        let Some((saved_index, item)) = self.undo_remove.take() else {
            return;
        };
        let index = saved_index.min(self.items.len()).max(index.min(self.items.len()));
        let _ = ctx;
        self.items.insert(index, item);
        self.selected = Some(index);
        self.renumber_composed_slots();
        self.refresh_estimate();
        self.status = "The design is back in the list.".to_owned();
    }

    fn show_dialog(&mut self, ctx: &egui::Context) {
        match &self.dialog {
            Dialog::None => {}
            Dialog::ConfirmOpen => {
                egui::Modal::new(egui::Id::new("confirm-open")).frame(dialog_frame()).show(ctx, |ui| {
                    dialog_body(ui, "Open the floppy?", |ui| {
                        ui.label("Opening the floppy will replace the designs currently in this list.");
                    });
                    dialog_actions(ui, |ui| {
                        if safe_button(ui, "Keep my list").clicked() {
                            self.dialog = Dialog::None;
                        }
                        if ui.button("Open the floppy").clicked() {
                            self.dialog = Dialog::None;
                            self.open_floppy(ctx);
                        }
                    });
                });
            }
            Dialog::Replace { existing_count } => {
                let count = *existing_count;
                egui::Modal::new(egui::Id::new("replace")).frame(dialog_frame()).show(ctx, |ui| {
                    dialog_body(ui, "This disk already has designs", |ui| {
                        ui.label(format!(
                            "This floppy already has {count} designs. Writing will replace the designs on the disk."
                        ));
                        ui.label("Other files on the disk will be left alone.");
                    });
                    dialog_actions(ui, |ui| {
                        if safe_button(ui, "Keep the disk as it is").clicked() {
                            self.dialog = Dialog::None;
                            self.status = "The disk was left as it is.".to_owned();
                        }
                        if ui
                            .add(egui::Button::new("Save a copy, then replace").min_size(Vec2::new(180.0, 44.0)))
                            .clicked()
                        {
                            self.dialog = Dialog::None;
                            self.save_copy_then_replace(ctx);
                        }
                        if danger_button(ui, "Replace the designs").clicked() {
                            self.dialog = Dialog::None;
                            self.write_clicked(ctx, true);
                        }
                    });
                });
            }
            Dialog::Format { letter } => {
                let letter = *letter;
                egui::Modal::new(egui::Id::new("format")).frame(dialog_frame()).show(ctx, |ui| {
                    dialog_body(ui, "This disk needs to be formatted", |ui| {
                        if self.test_mode {
                            ui.label("The pretend disk is not ready to use. Test mode can format it.");
                        } else {
                            ui.label("The floppy is not ready to use. Windows can format it.");
                        }
                        ui.label("Formatting erases the disk. This app will not format unless you choose it.");
                    });
                    let label = if self.test_mode {
                        "Format the pretend disk"
                    } else {
                        "Open the format window"
                    };
                    let mut format_clicked = false;
                    dialog_actions(ui, |ui| {
                        if safe_button(ui, "Keep the disk as it is").clicked() {
                            self.dialog = Dialog::None;
                        }
                        if danger_button(ui, label).clicked() {
                            format_clicked = true;
                        }
                    });
                    if format_clicked {
                        match recheck_format_offer(self.catalog.as_ref(), letter) {
                            Ok(FormatOffer::Allowed) => match self.formatter.prompt_format(letter) {
                                Ok(FormatOutcome::Formatted) => {
                                    self.dialog = Dialog::None;
                                    self.refresh_drives();
                                    self.status = "The disk was formatted. You can write now.".to_owned();
                                }
                                Ok(FormatOutcome::Cancelled) => {
                                    self.dialog = Dialog::None;
                                    self.status = "The disk was not formatted.".to_owned();
                                }
                                Err(err) => {
                                    self.dialog = Dialog::Message {
                                        title: "Could not format".to_owned(),
                                        body: friendly_error(&err),
                                    };
                                }
                            },
                            Ok(FormatOffer::InsertDisk) => {
                                self.dialog = Dialog::Message {
                                    title: "Put a disk in".to_owned(),
                                    body: "Put a floppy disk in the drive, then try again.".to_owned(),
                                };
                            }
                            Ok(FormatOffer::AlreadyFormatted) => {
                                self.dialog = Dialog::None;
                                self.refresh_drives();
                                self.status = "The disk is ready. You can write now.".to_owned();
                            }
                            Ok(FormatOffer::Refused(reject)) => {
                                self.dialog = Dialog::Message {
                                    title: "Cannot format that drive".to_owned(),
                                    body: reject.message(),
                                };
                            }
                            Err(err) => {
                                self.dialog = Dialog::Message {
                                    title: "Could not check the drive".to_owned(),
                                    body: friendly_error(&err),
                                };
                            }
                        }
                    }
                });
            }
            Dialog::Done => {
                egui::Modal::new(egui::Id::new("done")).frame(dialog_frame()).show(ctx, |ui| {
                    dialog_body(ui, "Done", |ui| {
                        ui.label(
                            RichText::new("The designs are on the floppy.")
                                .font(bold(18.0))
                                .color(Color32::from_rgb(16, 90, 40)),
                        );
                        ui.label("You can take the disk out.");
                    });
                    dialog_actions(ui, |ui| {
                        if safe_button(ui, "OK").clicked() {
                            self.dialog = Dialog::None;
                        }
                    });
                });
            }
            Dialog::Message { title, body } => {
                let title = title.clone();
                let body = body.clone();
                egui::Modal::new(egui::Id::new("message")).frame(dialog_frame()).show(ctx, |ui| {
                    dialog_body(ui, &title, |ui| {
                        ui.label(body);
                    });
                    dialog_actions(ui, |ui| {
                        if safe_button(ui, "OK").clicked() {
                            self.dialog = Dialog::None;
                        }
                    });
                });
            }
        }
    }
}

fn dialog_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(CARD)
        .stroke(egui::Stroke::new(1.0_f32, LINE))
        .corner_radius(12.0)
        .inner_margin(egui::Margin::same(24))
}

const DIALOG_WIDTH: f32 = 680.0;

fn dialog_body(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.set_min_width(DIALOG_WIDTH);
    ui.set_max_width(DIALOG_WIDTH);
    ui.label(RichText::new(title).font(bold(26.0)));
    ui.add_space(12.0);
    add(ui);
    ui.add_space(20.0);
}

fn dialog_actions(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    ui.set_min_width(DIALOG_WIDTH);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), add);
}

fn safe_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).font(bold(18.0)).color(Color32::WHITE))
            .fill(ACCENT)
            .min_size(Vec2::new(180.0, 44.0)),
    )
}

fn danger_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).font(bold(18.0)).color(DANGER))
            .fill(Color32::from_rgb(255, 244, 244))
            .stroke(egui::Stroke::new(1.0_f32, DANGER))
            .min_size(Vec2::new(180.0, 44.0)),
    )
}

fn paint_progress(ui: &mut egui::Ui, fraction: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width().max(280.0), 12.0), egui::Sense::hover());
    ui.painter()
        .rect_filled(rect, 6.0, Color32::from_rgb(226, 232, 237));
    let mut fill = rect;
    fill.set_width(rect.width() * fraction.clamp(0.08, 1.0));
    ui.painter().rect_filled(fill, 6.0, ACCENT);
}

fn sample_design_paths() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        roots.push(dir.join("samples"));
    }
    roots.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/floppy-writer-samples"));
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        let mut paths: Vec<_> = std::fs::read_dir(&root)
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| is_supported_design_path(path))
            .collect();
        paths.sort_by_key(|path| sample_sort_key(path));
        if !paths.is_empty() {
            return paths;
        }
    }
    Vec::new()
}

fn sample_sort_key(path: &Path) -> (u8, String) {
    let name = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let order = [
        "heart", "star", "flower", "leaf", "butterfly", "house", "sun", "tree", "cup",
    ];
    let rank = order
        .iter()
        .position(|item| *item == name)
        .map(|idx| idx as u8)
        .unwrap_or(u8::MAX);
    (rank, name)
}

fn hoop_status(design: &Design) -> (Option<String>, bool) {
    if fits_designer_hoop(design) {
        return (None, false);
    }
    let warning = "Too big for the 150 × 240 mm hoop.".to_owned();
    let can_rotate = design.preflight().fits_rotated_90_hoop.as_deref() == Some("150x240");
    (Some(warning), can_rotate)
}

fn make_thumbnail(ctx: &egui::Context, design: &Design, label: &str) -> TextureHandle {
    let size = THUMB;
    let mut image = ColorImage::new(
        [size, size],
        vec![Color32::WHITE; size * size],
    );
    let stats = design.stats();
    let width = (stats.width.max(1)) as f32;
    let height = (stats.height.max(1)) as f32;
        let scale = ((size as f32) - 16.0) / width.max(height);
    let ox = (size as f32 - width * scale) * 0.5;
    let oy = (size as f32 - height * scale) * 0.5;
    let mut last: Option<(i32, i32)> = None;
    let mut thread = 0usize;
    for point in &design.points {
        if point.command == StitchCommand::ColorChange || point.command == StitchCommand::Stop {
            thread = thread.saturating_add(1);
            last = None;
            continue;
        }
        if !point.command.is_positioning_move() {
            last = None;
            continue;
        }
        if point.command.is_drawn_stitch()
            && let Some((lx, ly)) = last
        {
            let x0 = ox + (lx - stats.left) as f32 * scale;
            let y0 = oy + (stats.top - ly) as f32 * scale;
            let x1 = ox + (point.x - stats.left) as f32 * scale;
            let y1 = oy + (stats.top - point.y) as f32 * scale;
            draw_line(&mut image, x0, y0, x1, y1, thread_color(design, thread));
        }
        last = Some((point.x, point.y));
    }
    ctx.load_texture(
        format!("thumb-{label}-{}", design.points.len()),
        image,
        TextureOptions::LINEAR,
    )
}

fn thread_color(design: &Design, index: usize) -> Color32 {
    let fallback = [
        Color32::from_rgb(14, 95, 187),
        Color32::from_rgb(180, 30, 30),
        Color32::from_rgb(20, 120, 50),
        Color32::from_rgb(180, 120, 0),
    ];
    if let Some(thread) = design.threads.get(index)
        && let Some(rgb) = thread.rgb
    {
        return Color32::from_rgb(rgb.r, rgb.g, rgb.b);
    }
    fallback[index % fallback.len()]
}

fn draw_line(image: &mut ColorImage, x0: f32, y0: f32, x1: f32, y1: f32, color: Color32) {
    let steps = ((x1 - x0).abs().max((y1 - y0).abs()) as i32).max(1);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let x = (x0 + (x1 - x0) * t).round() as i32;
        let y = (y0 + (y1 - y0) * t).round() as i32;
        if x >= 0 && y >= 0 && (x as usize) < image.size[0] && (y as usize) < image.size[1] {
            image.pixels[y as usize * image.size[0] + x as usize] = color;
            for dx in -2..=2 {
                let nx = x + dx;
                if nx >= 0 && (nx as usize) < image.size[0] {
                    image.pixels[y as usize * image.size[0] + nx as usize] = color;
                }
            }
            for dy in -2..=2 {
                let ny = y + dy;
                if ny >= 0 && (ny as usize) < image.size[1] {
                    image.pixels[ny as usize * image.size[0] + x as usize] = color;
                }
            }
        }
    }
}

fn plain_path(path: &Path) -> String {
    let text = path.display().to_string();
    text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned()
}

fn file_label(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file")
        .to_owned()
}
