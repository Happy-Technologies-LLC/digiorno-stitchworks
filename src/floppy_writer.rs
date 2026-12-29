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
    self, Color32, ColorImage, FontId, RichText, TextureHandle, TextureOptions, Vec2,
};
use rfd::FileDialog;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

const APP_TITLE: &str = "Designer 1 Floppy Writer";
const TEST_TITLE: &str = "Designer 1 Floppy Writer — TEST MODE";
const DRIVE_POLL: Duration = Duration::from_millis(1500);
const THUMB: usize = 112;
const WARN: Color32 = Color32::from_rgb(120, 40, 0);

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
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("designer1-floppy-writer")
            .with_inner_size([1024.0, 720.0])
            .with_min_inner_size([900.0, 640.0])
            .with_title(title),
        ..Default::default()
    };
    eframe::run_native(
        title,
        native,
        Box::new(move |cc| {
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

fn apply_app_style(ctx: &egui::Context) {
    // A sewing-room PC is easier to read in a light theme with large type.
    // set_global_style only changes the active theme, so both themes get the same sizes.
    ctx.set_theme(egui::ThemePreference::Light);
    ctx.all_styles_mut(|style| {
        style.text_styles.insert(egui::TextStyle::Small, FontId::proportional(17.0));
        style.text_styles.insert(egui::TextStyle::Body, FontId::proportional(20.0));
        style.text_styles.insert(egui::TextStyle::Button, FontId::proportional(20.0));
        style.text_styles.insert(egui::TextStyle::Heading, FontId::proportional(28.0));
        style.spacing.button_padding = Vec2::new(16.0, 10.0);
        style.spacing.item_spacing = Vec2::new(12.0, 10.0);
        style.spacing.window_margin = egui::Margin::same(16);
        style.visuals = egui::Visuals::light();
        style.visuals.override_text_color = Some(Color32::from_rgb(28, 28, 28));
        style.visuals.panel_fill = Color32::from_rgb(247, 244, 238);
        style.visuals.window_fill = Color32::from_rgb(255, 252, 247);
        style.visuals.widgets.inactive.bg_fill = Color32::from_rgb(236, 232, 224);
        style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(226, 220, 210);
        style.visuals.selection.bg_fill = Color32::from_rgb(11, 92, 171);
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
        if self.items.len() > before {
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
        let mut label = display_name(&design.name, &path);
        if let Some(ext) = path.extension().and_then(|ext| ext.to_str()) {
            let suffix = format!(".{}", ext.to_ascii_lowercase());
            if !label.to_ascii_lowercase().ends_with(&suffix) {
                label.push_str(&suffix);
            }
        }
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
                Ok(WorkerMsg::Write(Ok(WriteOutcome::DoesNotFit { needed, free }))) => {
                    self.busy = false;
                    self.worker = None;
                    self.progress.clear();
                    self.dialog = Dialog::Message {
                        title: "The designs do not fit".to_owned(),
                        body: format!(
                            "These designs need about {} KB, and the disk has about {} KB free. Remove a design and try again.",
                            needed / 1024,
                            free / 1024
                        ),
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

        egui::Panel::top("header").show_inside(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.heading(APP_TITLE);
                if self.test_mode {
                    ui.colored_label(WARN, RichText::new("Test mode").strong());
                }
            });
            ui.label("Add designs, check them, then write the floppy.");
            if self.test_mode
                && let Some(folder) = &self.test_folder
            {
                ui.label(format!("Pretend disk: {}", plain_path(folder)));
            }
            ui.add_space(4.0);
        });

        egui::Panel::bottom("footer").show_inside(ui, |ui| {
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        !self.busy && !self.read_only,
                        egui::Button::new("Add designs").min_size(Vec2::new(150.0, 48.0)),
                    )
                    .clicked()
                    && let Some(paths) = FileDialog::new()
                        .add_filter("Designs", crate::formats::ALL_SUPPORTED_EXTENSIONS)
                        .pick_files()
                {
                    self.add_paths(&ctx, paths);
                }
                if self.test_mode
                    && ui
                        .add_enabled(
                            !self.busy && !self.read_only,
                            egui::Button::new("Add sample designs").min_size(Vec2::new(180.0, 48.0)),
                        )
                        .clicked()
                {
                    self.add_paths(&ctx, sample_design_paths());
                }
                if ui
                    .add_enabled(
                        !self.busy,
                        egui::Button::new("Open floppy").min_size(Vec2::new(140.0, 48.0)),
                    )
                    .clicked()
                {
                    self.request_open_floppy(&ctx);
                }
                let write = egui::Button::new(
                    RichText::new("Write to floppy")
                        .size(22.0)
                        .color(Color32::WHITE)
                        .strong(),
                )
                .fill(Color32::from_rgb(11, 92, 171))
                .min_size(Vec2::new(200.0, 52.0));
                if ui
                    .add_enabled(!self.read_only && !self.busy, write)
                    .clicked()
                {
                    self.write_clicked(&ctx, false);
                }
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if self.busy {
                    ui.label("Working on the disk. Leave it in the drive.");
                } else if self.status != self.drive_status() {
                    ui.label(&self.status);
                }
                if self.undo_remove.is_some() && ui.button("Undo remove").clicked() {
                    self.undo_last_remove(&ctx, 0);
                }
            });
            ui.add_space(6.0);
        });

        egui::CentralPanel::default().show_inside(ui, |ui| {
            self.drive_card(ui);
            ui.add_space(4.0);
            if let Some(reason) = &self.read_only_reason {
                ui.colored_label(WARN, reason);
            }
            if !self.warnings.is_empty() {
                ui.colored_label(WARN, "Some files need attention:");
                for warning in &self.warnings {
                    ui.colored_label(WARN, warning);
                }
                if ui.button("Clear messages").clicked() {
                    self.warnings.clear();
                }
            }
            if self.read_only {
                ui.label(format!("{} designs on this disk.", self.items.len()));
            } else {
                ui.label(format!(
                    "{} of {MAX_DISK_DESIGNS} designs. Six designs fill one menu.",
                    self.items.len()
                ));
            }

            if self.items.is_empty() {
                ui.add_space(36.0);
                ui.vertical_centered(|ui| {
                    ui.heading("No designs yet");
                    ui.label("Drag design files into this window, or press Add designs.");
                    ui.label("PES, DST, VP3, JEF, EXP, SHV, HUS, and VIP files all work.");
                });
                return;
            }

            egui::ScrollArea::vertical().show(ui, |ui| {
                let mut remove = None;
                let mut move_earlier = None;
                let mut move_later = None;
                let mut rotate = None;
                let menus = if self.read_only {
                    self.items.iter().map(|item| item.menu).max().unwrap_or(1)
                } else {
                    ((self.items.len() + MAX_MENU_DESIGNS - 1) / MAX_MENU_DESIGNS).max(1) as u8
                };
                for menu in 1..=menus {
                    ui.add_space(4.0);
                    ui.label(RichText::new(format!("Menu {menu}")).size(22.0).strong());
                    let columns = if ui.available_width() < 920.0 { 2usize } else { 3usize };
                    let card_w = ((ui.available_width() - 48.0) / columns as f32).max(160.0);
                    egui::Grid::new(format!("menu-grid-{menu}-{columns}"))
                        .num_columns(columns)
                        .spacing([8.0, 8.0])
                        .show(ui, |ui| {
                            let last_slot = if self.read_only {
                                self.items
                                    .iter()
                                    .filter(|item| item.menu == menu)
                                    .map(|item| item.slot)
                                    .max()
                                    .unwrap_or(MAX_MENU_DESIGNS as u8)
                                    .max(MAX_MENU_DESIGNS as u8)
                            } else {
                                MAX_MENU_DESIGNS as u8
                            };
                            let last_slot = last_slot.div_ceil(columns as u8) * columns as u8;
                            for slot in 1..=last_slot {
                                let found = self.items.iter().position(|item| {
                                    item.menu == menu && item.slot == slot
                                });
                                ui.group(|ui| {
                                    ui.set_min_width(card_w);
                                    ui.set_max_width(card_w);
                                    ui.set_min_height(148.0);
                                    ui.vertical(|ui| {
                                        if let Some(idx) = found {
                                            let item = &self.items[idx];
                                            ui.horizontal(|ui| {
                                                if let Some(texture) = &item.thumbnail {
                                                    ui.image((texture.id(), Vec2::splat(72.0)));
                                                }
                                                ui.vertical(|ui| {
                                                    ui.label(RichText::new(&item.label).strong().size(18.0));
                                                    ui.label(format!("Spot {}", item.slot));
                                                    let stats = item.design.stats();
                                                    let width_mm = stats.width as f32 * 0.1;
                                                    let height_mm = stats.height as f32 * 0.1;
                                                    ui.label(format!(
                                                        "{width_mm:.0}×{height_mm:.0} mm · {:.1}×{:.1} in",
                                                        width_mm / 25.4,
                                                        height_mm / 25.4
                                                    ));
                                                });
                                            });
                                            if item.hoop_warning.is_some() {
                                                ui.colored_label(WARN, "Too big for the 150 × 240 mm hoop.");
                                            }
                                            ui.add_enabled_ui(!self.read_only && !self.busy, |ui| {
                                                ui.horizontal(|ui| {
                                                    if ui.button("Earlier").clicked() {
                                                        move_earlier = Some(idx);
                                                    }
                                                    if ui.button("Later").clicked() {
                                                        move_later = Some(idx);
                                                    }
                                                    if ui.button("Remove").clicked() {
                                                        remove = Some(idx);
                                                    }
                                                });
                                                if item.can_rotate && ui.button("Rotate to fit").clicked() {
                                                    rotate = Some(idx);
                                                }
                                            });
                                        } else {
                                            ui.label(RichText::new(format!("Spot {slot}")).weak());
                                            ui.label("Empty");
                                        }
                                    });
                                });
                                if slot as usize % columns == 0 {
                                    ui.end_row();
                                }
                            }
                        });
                }
                if let Some(idx) = remove {
                    let item = self.items.remove(idx);
                    self.undo_remove = Some((idx, item));
                    self.renumber_composed_slots();
                    self.status = "A design was removed. You can undo that.".to_owned();
                }
                if let Some(idx) = move_earlier
                    && idx > 0
                {
                    self.items.swap(idx, idx - 1);
                    self.renumber_composed_slots();
                    self.undo_remove = None;
                }
                if let Some(idx) = move_later
                    && idx + 1 < self.items.len()
                {
                    self.items.swap(idx, idx + 1);
                    self.renumber_composed_slots();
                    self.undo_remove = None;
                }
                if let Some(idx) = rotate
                    && let Ok(Some(rotated)) = rotate_to_fit_hoop(&self.items[idx].design)
                {
                    self.items[idx].design = rotated;
                    self.items[idx].thumbnail =
                        Some(make_thumbnail(&ctx, &self.items[idx].design, &self.items[idx].label));
                    let (warning, can_rotate) = hoop_status(&self.items[idx].design);
                    self.items[idx].hoop_warning = warning;
                    self.items[idx].can_rotate = can_rotate;
                }
            });
        });

        self.show_dialog(&ctx);
        if self.busy {
            egui::Modal::new(egui::Id::new("busy")).show(&ctx, |ui| {
                ui.set_min_width(420.0);
                ui.heading("Writing the floppy");
                ui.add_space(8.0);
                ui.label(&self.progress);
                ui.label("Leave the disk in the drive until this finishes.");
                ui.add_space(8.0);
                ui.add(egui::ProgressBar::new(0.55).animate(true));
            });
        }
    }
}

impl FloppyWriterApp {
    fn drive_card(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(self.drive_status()).size(20.0).strong());
            if let Some(drive) = self.selected_volume_cached()
                && let (Some(total), Some(free)) = (drive.total_bytes, drive.free_bytes)
                && total > 0
            {
                let used = total.saturating_sub(free);
                let fraction = (used as f32 / total as f32).clamp(0.0, 1.0);
                ui.label(format!("{} KB free", free / 1024));
                let (rect, _) = ui.allocate_exact_size(Vec2::new(220.0, 16.0), egui::Sense::hover());
                ui.painter()
                    .rect_filled(rect, 4.0, Color32::from_rgb(220, 214, 204));
                if fraction > 0.0 {
                    let mut fill = rect;
                    fill.set_width((rect.width() * fraction).max(8.0));
                    ui.painter()
                        .rect_filled(fill, 4.0, Color32::from_rgb(11, 92, 171));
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
        self.renumber_composed_slots();
        self.status = "The design is back in the list.".to_owned();
    }

    fn show_dialog(&mut self, ctx: &egui::Context) {
        match &self.dialog {
            Dialog::None => {}
            Dialog::ConfirmOpen => {
                egui::Modal::new(egui::Id::new("confirm-open")).show(ctx, |ui| {
                    ui.set_min_width(460.0);
                    ui.heading("Open the floppy?");
                    ui.add_space(6.0);
                    ui.label("Opening the floppy will replace the designs currently in this list.");
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.button("Keep my list").clicked() {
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
                egui::Modal::new(egui::Id::new("replace")).show(ctx, |ui| {
                    ui.set_min_width(520.0);
                    ui.heading("This disk already has designs");
                    ui.add_space(6.0);
                    ui.label(format!(
                        "This floppy already has {count} designs. Writing will replace those menu designs."
                    ));
                    ui.label("Other files on the disk will be left alone.");
                    ui.add_space(10.0);
                    if ui.button("Keep the disk as it is").clicked() {
                        self.dialog = Dialog::None;
                        self.status = "The disk was left as it is.".to_owned();
                    }
                    if ui.button("Save a copy, then replace the designs").clicked() {
                        self.dialog = Dialog::None;
                        self.save_copy_then_replace(ctx);
                    }
                    if ui.button("Replace the designs on the disk").clicked() {
                        self.dialog = Dialog::None;
                        self.write_clicked(ctx, true);
                    }
                });
            }
            Dialog::Format { letter } => {
                let letter = *letter;
                egui::Modal::new(egui::Id::new("format")).show(ctx, |ui| {
                    ui.set_min_width(480.0);
                    ui.heading("This disk needs to be formatted");
                    ui.add_space(6.0);
                    if self.test_mode {
                        ui.label("The pretend disk is not ready to use. Test mode can format it.");
                    } else {
                        ui.label("The floppy is not ready to use. Windows can format it.");
                    }
                    ui.label("Formatting erases the disk. This app will not format unless you choose it.");
                    ui.add_space(10.0);
                    if ui.button("Keep the disk as it is").clicked() {
                        self.dialog = Dialog::None;
                    }
                    let label = if self.test_mode {
                        "Format the pretend disk"
                    } else {
                        "Open the format window"
                    };
                    if ui.button(label).clicked() {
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
                egui::Modal::new(egui::Id::new("done")).show(ctx, |ui| {
                    ui.set_min_width(420.0);
                    ui.heading("Done");
                    ui.add_space(6.0);
                    ui.colored_label(
                        Color32::from_rgb(16, 90, 40),
                        RichText::new("The designs are on the floppy.").strong(),
                    );
                    ui.label("You can take the disk out.");
                    ui.add_space(10.0);
                    if ui
                        .add(egui::Button::new("OK").min_size(Vec2::new(120.0, 44.0)))
                        .clicked()
                    {
                        self.dialog = Dialog::None;
                    }
                });
            }
            Dialog::Message { title, body } => {
                let title = title.clone();
                let body = body.clone();
                egui::Modal::new(egui::Id::new("message")).show(ctx, |ui| {
                    ui.set_min_width(420.0);
                    ui.heading(title);
                    ui.add_space(6.0);
                    ui.label(body);
                    ui.add_space(10.0);
                    if ui.button("OK").clicked() {
                        self.dialog = Dialog::None;
                    }
                });
            }
        }
    }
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
        paths.sort();
        if !paths.is_empty() {
            return paths;
        }
    }
    Vec::new()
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
    let scale = ((size as f32) - 10.0) / width.max(height);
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
