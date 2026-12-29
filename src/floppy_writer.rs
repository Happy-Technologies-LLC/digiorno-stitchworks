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
const OK_GREEN: Color32 = Color32::from_rgb(16, 90, 40);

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
            .with_inner_size([1040.0, 800.0])
            .with_min_inner_size([820.0, 640.0])
            .with_title(title),
        ..Default::default()
    };
    eframe::run_native(
        title,
        native,
        Box::new(move |cc| {
            apply_large_text(&cc.egui_ctx);
            let mut app = FloppyWriterApp::new(options.clone());
            app.add_paths(&cc.egui_ctx, options.paths.clone());
            Ok(Box::new(app))
        }),
    )
}

fn apply_large_text(ctx: &egui::Context) {
    let mut style = (*ctx.global_style()).clone();
    style.text_styles.insert(egui::TextStyle::Body, FontId::proportional(20.0));
    style.text_styles.insert(egui::TextStyle::Button, FontId::proportional(22.0));
    style.text_styles.insert(egui::TextStyle::Heading, FontId::proportional(30.0));
    style.spacing.button_padding = Vec2::new(16.0, 10.0);
    style.spacing.item_spacing = Vec2::new(10.0, 8.0);
    style.visuals.override_text_color = Some(Color32::from_rgb(20, 20, 20));
    ctx.set_global_style(style);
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
                    "TEST MODE: the pretend drive is empty. Put a disk in, or restart with --test-disk ready.".to_owned()
                }
                Some(drive) if !drive.ready => {
                    "TEST MODE: the pretend disk needs to be formatted before writing.".to_owned()
                }
                Some(_) => "TEST MODE: pretend floppy is ready.".to_owned(),
                None => "TEST MODE: no pretend floppy is available.".to_owned(),
            };
        }
        match self.selected_volume_cached() {
            Some(drive) if drive.media_absent => {
                "Put a floppy disk in the drive.".to_owned()
            }
            Some(drive) if floppy_write_eligibility(drive).is_ok() => {
                "Floppy disk found. You can open it or write to it.".to_owned()
            }
            Some(_) => "A drive was found, but it is not ready to write.".to_owned(),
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
        self.status = format!("{} of {MAX_DISK_DESIGNS} designs", self.items.len());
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
            result
                .reason
                .unwrap_or_else(|| "Opened read-only. Writing is turned off.".to_owned())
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

    fn poll_worker(&mut self, ctx: &egui::Context) {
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
                    self.busy = false;
                    self.worker = None;
                    self.progress.clear();
                    self.status = "Done, you can take the disk out".to_owned();
                    self.dialog = Dialog::Message {
                        title: "Done".to_owned(),
                        body: "Done, you can take the disk out.".to_owned(),
                    };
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
        self.poll_worker(&ctx);
        if !self.busy && self.last_drive_poll.elapsed() >= DRIVE_POLL {
            self.refresh_drives();
        }
        ctx.request_repaint_after(DRIVE_POLL);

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
            ui.add_space(8.0);
            if self.test_mode {
                ui.colored_label(
                    Color32::from_rgb(120, 50, 0),
                    RichText::new("TEST MODE — pretend floppy, not a real drive").size(24.0).strong(),
                );
                if let Some(folder) = &self.test_folder {
                    ui.label(format!("Folder: {}", folder.display()));
                }
            }
            ui.heading(if self.test_mode { TEST_TITLE } else { APP_TITLE });
            ui.label("Pick embroidery files, then write them to a floppy for the Designer 1.");
            ui.add_space(6.0);
        });

        egui::Panel::bottom("footer").show_inside(ui, |ui| {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        !self.busy && !self.read_only,
                        egui::Button::new("Add designs").min_size(Vec2::new(180.0, 48.0)),
                    )
                    .clicked()
                    && let Some(paths) = FileDialog::new()
                        .add_filter("Designs", crate::formats::ALL_SUPPORTED_EXTENSIONS)
                        .pick_files()
                {
                    self.add_paths(&ctx, paths);
                }
                if ui
                    .add_enabled(
                        !self.busy,
                        egui::Button::new("Open floppy").min_size(Vec2::new(180.0, 48.0)),
                    )
                    .clicked()
                {
                    self.request_open_floppy(&ctx);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let write = egui::Button::new(RichText::new("Write to floppy").size(26.0))
                        .min_size(Vec2::new(260.0, 56.0));
                    if ui
                        .add_enabled(!self.read_only && !self.busy, write)
                        .clicked()
                    {
                        self.write_clicked(&ctx, false);
                    }
                });
            });
            ui.add_space(4.0);
            if self.busy {
                ui.colored_label(OK_GREEN, RichText::new(&self.progress).strong());
            } else {
                ui.label(&self.status);
            }
            ui.add_space(8.0);
        });

        egui::CentralPanel::default().show_inside(ui, |ui| {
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
                ui.separator();
            }
            ui.horizontal(|ui| {
                ui.label(format!("{} of {MAX_DISK_DESIGNS} designs", self.items.len()));
                ui.separator();
                ui.label("Six designs go in each of four menus, in this order.");
            });
            ui.horizontal(|ui| {
                ui.label(if self.test_mode {
                    "Pretend floppy:"
                } else {
                    "Floppy drive:"
                });
                if self.drives.is_empty() {
                    ui.label("No floppy drive found");
                }
                for drive in &self.drives {
                    let selected = self.selected_drive == Some(drive.letter);
                    let text = if self.test_mode {
                        format!("{}: pretend disk", drive.letter)
                    } else {
                        format!("{}:", drive.letter)
                    };
                    if ui.selectable_label(selected, text).clicked() {
                        self.selected_drive = Some(drive.letter);
                    }
                }
                ui.label("The drive list updates by itself.");
            });
            ui.separator();

            if self.items.is_empty() {
                ui.add_space(40.0);
                ui.vertical_centered(|ui| {
                    ui.heading("No designs yet");
                    ui.label("Drag design files into this window, or press Add designs.");
                    ui.label("You can add PES, DST, VP3, JEF, EXP, SHV, HUS, and VIP files.");
                });
                return;
            }

            egui::ScrollArea::vertical().show(ui, |ui| {
                let mut remove = None;
                let mut move_up = None;
                let mut move_down = None;
                let mut rotate = None;
                let mut current_menu = 0u8;
                for (idx, item) in self.items.iter().enumerate() {
                    if item.menu != current_menu {
                        current_menu = item.menu;
                        ui.add_space(8.0);
                        ui.label(RichText::new(format!("Menu {current_menu}")).heading().strong());
                    }
                    ui.group(|ui| {
                        ui.horizontal(|ui| {
                            if let Some(texture) = &item.thumbnail {
                                ui.image((texture.id(), Vec2::splat(THUMB as f32)));
                            }
                            ui.vertical(|ui| {
                                ui.label(RichText::new(&item.label).strong().size(22.0));
                                ui.label(format!(
                                    "Menu {}, spot {}   ·   {:.1} × {:.1} mm   ·   {} stitches",
                                    item.menu,
                                    item.slot,
                                    item.design.stats().width as f32 * 0.1,
                                    item.design.stats().height as f32 * 0.1,
                                    item.design.stats().stitches
                                ));
                                if let Some(warning) = &item.hoop_warning {
                                    ui.colored_label(WARN, warning);
                                }
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.add_enabled_ui(!self.read_only && !self.busy, |ui| {
                                    if ui.button("Remove").clicked() {
                                        remove = Some(idx);
                                    }
                                    if ui.button("Move down").clicked() {
                                        move_down = Some(idx);
                                    }
                                    if ui.button("Move up").clicked() {
                                        move_up = Some(idx);
                                    }
                                    if item.can_rotate && ui.button("Rotate to fit").clicked() {
                                        rotate = Some(idx);
                                    }
                                });
                            });
                        });
                    });
                }
                if let Some(idx) = remove {
                    self.items.remove(idx);
                    self.renumber_composed_slots();
                    self.status = format!("{} of {MAX_DISK_DESIGNS} designs", self.items.len());
                }
                if let Some(idx) = move_up
                    && idx > 0
                {
                    self.items.swap(idx, idx - 1);
                    self.renumber_composed_slots();
                }
                if let Some(idx) = move_down
                    && idx + 1 < self.items.len()
                {
                    self.items.swap(idx, idx + 1);
                    self.renumber_composed_slots();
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
                ui.heading("Please wait");
                ui.label(&self.progress);
                ui.label("Do not take the disk out yet.");
            });
        }
    }
}

impl FloppyWriterApp {
    fn show_dialog(&mut self, ctx: &egui::Context) {
        match &self.dialog {
            Dialog::None => {}
            Dialog::ConfirmOpen => {
                egui::Modal::new(egui::Id::new("confirm-open")).show(ctx, |ui| {
                    ui.heading("Open the floppy?");
                    ui.label("Opening the floppy will replace the designs currently in this list.");
                    ui.horizontal(|ui| {
                        if ui.button("Open the floppy").clicked() {
                            self.dialog = Dialog::None;
                            self.open_floppy(ctx);
                        }
                        if ui.button("Keep my list").clicked() {
                            self.dialog = Dialog::None;
                        }
                    });
                });
            }
            Dialog::Replace { existing_count } => {
                let count = *existing_count;
                egui::Modal::new(egui::Id::new("replace")).show(ctx, |ui| {
                    ui.heading("This disk already has designs");
                    ui.label(format!(
                        "This floppy already has {count} designs. Writing will replace those menu designs."
                    ));
                    ui.label("Other files on the disk will be left alone.");
                    ui.horizontal(|ui| {
                        if ui.button("Save a copy, then replace the designs").clicked() {
                            self.dialog = Dialog::None;
                            self.save_copy_then_replace(ctx);
                        }
                        if ui.button("Replace the designs on the disk").clicked() {
                            self.dialog = Dialog::None;
                            self.write_clicked(ctx, true);
                        }
                        if ui.button("Cancel").clicked() {
                            self.dialog = Dialog::None;
                        }
                    });
                });
            }
            Dialog::Format { letter } => {
                let letter = *letter;
                egui::Modal::new(egui::Id::new("format")).show(ctx, |ui| {
                    ui.heading("This disk needs to be formatted");
                    if self.test_mode {
                        ui.label("The pretend disk is not ready to use. Test mode can format it.");
                    } else {
                        ui.label("The floppy is not ready to use. Windows can format it.");
                    }
                    ui.label("Formatting erases the disk. This app will not format unless you choose it.");
                    ui.horizontal(|ui| {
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
                        if ui.button("Cancel").clicked() {
                            self.dialog = Dialog::None;
                        }
                    });
                });
            }
            Dialog::Message { title, body } => {
                let title = title.clone();
                let body = body.clone();
                egui::Modal::new(egui::Id::new("message")).show(ctx, |ui| {
                    ui.heading(title);
                    ui.label(body);
                    if ui.button("OK").clicked() {
                        self.dialog = Dialog::None;
                    }
                });
            }
        }
    }
}

fn hoop_status(design: &Design) -> (Option<String>, bool) {
    if fits_designer_hoop(design) {
        return (None, false);
    }
    let stats = design.stats();
    let warning = format!(
        "This design is {:.1} × {:.1} mm and does not fit the 150 × 240 mm hoop.",
        stats.width as f32 * 0.1,
        stats.height as f32 * 0.1
    );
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
            for dx in [-1, 1] {
                let nx = x + dx;
                if nx >= 0 && (nx as usize) < image.size[0] {
                    image.pixels[y as usize * image.size[0] + nx as usize] = color;
                }
            }
            for dy in [-1, 1] {
                let ny = y + dy;
                if ny >= 0 && (ny as usize) < image.size[1] {
                    image.pixels[ny as usize * image.size[0] + x as usize] = color;
                }
            }
        }
    }
}

fn file_label(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file")
        .to_owned()
}
