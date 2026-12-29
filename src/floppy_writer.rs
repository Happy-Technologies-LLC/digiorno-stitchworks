//! One-screen Windows app: pick designs, then write them to a Designer 1 floppy.

use crate::disk::{DiskDesignInput, MAX_DISK_DESIGNS, MAX_MENU_DESIGNS};
use crate::floppy::{
    DriveCatalog, DriveVolume, FormatOutcome, FormatPrompt, FsFloppyStore, SystemDriveCatalog,
    SystemFormatPrompt, WriteOutcome, assert_safe_write_target, backup_menu_files, build_write_plan,
    display_name, eligible_floppy_drives, fits_designer_hoop, floppy_candidates,
    floppy_format_offer, floppy_write_eligibility, load_design_for_writer, read_floppy_designs,
    recheck_format_offer, rotate_to_fit_hoop, write_plan_to_store, FormatOffer,
};
use crate::formats::is_supported_design_path;
use crate::model::Design;
use eframe::egui::{
    self, Color32, ColorImage, FontId, RichText, TextureHandle, TextureOptions, Vec2,
};
use rfd::FileDialog;
use std::path::{Path, PathBuf};

const APP_TITLE: &str = "Designer 1 Floppy Writer";

pub fn run() -> eframe::Result {
    run_with_paths(Vec::new())
}

pub fn run_with_paths(initial_paths: Vec<PathBuf>) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("designer1-floppy-writer")
            .with_inner_size([980.0, 760.0])
            .with_min_inner_size([760.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native(
        APP_TITLE,
        options,
        Box::new(move |cc| {
            apply_large_text(&cc.egui_ctx);
            let mut app = FloppyWriterApp::new();
            app.add_paths(&cc.egui_ctx, initial_paths.clone());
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
    ctx.set_global_style(style);
}

struct LoadedItem {
    path: PathBuf,
    design: Design,
    label: String,
    thumbnail: Option<TextureHandle>,
    hoop_warning: Option<String>,
    can_rotate: bool,
}

enum Dialog {
    None,
    Replace {
        existing_count: usize,
    },
    Format {
        letter: char,
    },
    Message {
        title: String,
        body: String,
    },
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
}

impl FloppyWriterApp {
    fn new() -> Self {
        let mut app = Self {
            items: Vec::new(),
            warnings: Vec::new(),
            status: "Add designs, put a floppy in the drive, then press Write to floppy.".to_owned(),
            drives: Vec::new(),
            selected_drive: None,
            read_only: false,
            read_only_reason: None,
            dialog: Dialog::None,
            catalog: Box::new(SystemDriveCatalog),
            formatter: Box::new(SystemFormatPrompt),
        };
        app.refresh_drives();
        app
    }

    fn refresh_drives(&mut self) {
        match self.catalog.list_volumes() {
            Ok(volumes) => {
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
            }
            Err(err) => {
                self.warnings.push(format!("Could not look for a floppy drive: {err:#}"));
            }
        }
    }

    fn add_paths(&mut self, ctx: &egui::Context, paths: impl IntoIterator<Item = PathBuf>) {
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
                Ok(design) => self.push_design(ctx, path, design),
                Err(err) => self.warnings.push(format!(
                    "Could not open {}: {err:#}",
                    file_label(&path)
                )),
            }
        }
    }

    fn push_design(&mut self, ctx: &egui::Context, path: PathBuf, design: Design) {
        let label = display_name(&design.name, &path);
        let (hoop_warning, can_rotate) = hoop_status(&design);
        let thumbnail = Some(make_thumbnail(ctx, &design, &label));
        self.items.push(LoadedItem {
            path,
            design,
            label,
            thumbnail,
            hoop_warning,
            can_rotate,
        });
        self.read_only = false;
        self.read_only_reason = None;
        self.status = format!("{} of {MAX_DISK_DESIGNS} designs", self.items.len());
    }

    fn selected_volume(&self) -> Option<DriveVolume> {
        let letter = self.selected_drive?;
        self.catalog
            .list_volumes()
            .ok()?
            .into_iter()
            .find(|volume| volume.letter == letter)
    }

    fn write_clicked(&mut self, replace_confirmed: bool) {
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
                FormatOffer::AlreadyFormatted => {
                    self.dialog = Dialog::Message {
                        title: "Cannot write to that drive".to_owned(),
                        body: reject.message(),
                    };
                }
                FormatOffer::Refused(format_reject) => {
                    self.dialog = Dialog::Message {
                        title: "Cannot write to that drive".to_owned(),
                        body: format_reject.message(),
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
        let plan = match build_write_plan(&inputs, "Designer 1") {
            Ok(plan) => plan,
            Err(err) => {
                self.dialog = Dialog::Message {
                    title: "Could not prepare the disk".to_owned(),
                    body: format!("{err:#}"),
                };
                return;
            }
        };
        let store = FsFloppyStore::new(&volume.root);
        match write_plan_to_store(&store, &volume, &plan, replace_confirmed) {
            Ok(WriteOutcome::Done) => {
                self.status = "Done, you can take the disk out".to_owned();
                self.dialog = Dialog::Message {
                    title: "Done".to_owned(),
                    body: "Done, you can take the disk out.".to_owned(),
                };
            }
            Ok(WriteOutcome::NeedsReplaceConfirm { existing }) => {
                self.dialog = Dialog::Replace {
                    existing_count: existing.design_count,
                };
            }
            Ok(WriteOutcome::NeedsFormat) => {
                self.dialog = Dialog::Format {
                    letter: volume.letter,
                };
            }
            Ok(WriteOutcome::DoesNotFit { needed, free }) => {
                self.dialog = Dialog::Message {
                    title: "The designs do not fit".to_owned(),
                    body: format!(
                        "These designs need about {} KB, and the disk has about {} KB free. Remove a design and try again.",
                        needed / 1024,
                        free / 1024
                    ),
                };
            }
            Err(err) => {
                self.dialog = Dialog::Message {
                    title: "The disk was not written".to_owned(),
                    body: format!("{err:#}"),
                };
            }
        }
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
        let store = FsFloppyStore::new(&volume.root);
        match read_floppy_designs(&store) {
            Ok(result) => {
                self.items.clear();
                for loaded in result.designs {
                    self.push_design(ctx, loaded.path, loaded.design);
                }
                self.read_only = result.read_only;
                self.read_only_reason = result.reason.clone();
                self.status = if result.read_only {
                    result.reason.unwrap_or_else(|| "Opened read-only.".to_owned())
                } else {
                    format!("Opened {} designs from the floppy.", self.items.len())
                };
            }
            Err(err) => {
                self.dialog = Dialog::Message {
                    title: "Could not read the floppy".to_owned(),
                    body: format!("{err:#}"),
                };
            }
        }
    }

    fn save_copy_then_replace(&mut self) {
        let Some(volume) = self.selected_volume() else {
            return;
        };
        if let Some(folder) = FileDialog::new().pick_folder() {
            let store = FsFloppyStore::new(&volume.root);
            if let Err(err) = backup_menu_files(&store, &folder) {
                self.dialog = Dialog::Message {
                    title: "Could not save a copy".to_owned(),
                    body: format!("{err:#}"),
                };
                return;
            }
        } else {
            return;
        }
        self.write_clicked(true);
    }
}

impl eframe::App for FloppyWriterApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if !ctx.input(|i| i.raw.dropped_files.is_empty()) {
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
            ui.heading(APP_TITLE);
            ui.label("Pick embroidery files, then write them to a floppy for the Designer 1.");
            ui.add_space(6.0);
        });

        egui::Panel::bottom("footer").show_inside(ui, |ui| {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui
                    .add_sized([180.0, 48.0], egui::Button::new("Add designs"))
                    .clicked()
                    && let Some(paths) = FileDialog::new()
                        .add_filter(
                            "Designs",
                            crate::formats::ALL_SUPPORTED_EXTENSIONS,
                        )
                        .pick_files()
                {
                    self.add_paths(&ctx, paths);
                }
                if ui
                    .add_sized([180.0, 48.0], egui::Button::new("Open floppy"))
                    .clicked()
                {
                    self.open_floppy(&ctx);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let write = egui::Button::new(RichText::new("Write to floppy").size(26.0))
                        .min_size(Vec2::new(260.0, 56.0));
                    if ui.add_enabled(!self.read_only, write).clicked() {
                        self.write_clicked(false);
                    }
                });
            });
            ui.add_space(4.0);
            ui.label(&self.status);
            ui.add_space(8.0);
        });

        egui::CentralPanel::default().show_inside(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(format!("{} of {MAX_DISK_DESIGNS} designs", self.items.len()));
                ui.separator();
                ui.label("Six designs go in each of four menus, in this order.");
            });
            if let Some(reason) = &self.read_only_reason {
                ui.colored_label(Color32::from_rgb(160, 60, 20), reason);
            }
            ui.horizontal(|ui| {
                ui.label("Floppy drive:");
                if self.drives.is_empty() {
                    ui.label("No floppy drive found");
                }
                for drive in &self.drives {
                    let selected = self.selected_drive == Some(drive.letter);
                    let text = format!("{}:", drive.letter);
                    if ui.selectable_label(selected, text).clicked() {
                        self.selected_drive = Some(drive.letter);
                    }
                }
                if ui.button("Look again").clicked() {
                    self.refresh_drives();
                }
            });
            ui.separator();

            egui::ScrollArea::vertical().show(ui, |ui| {
                let mut remove = None;
                let mut move_up = None;
                let mut move_down = None;
                let mut rotate = None;
                for (idx, item) in self.items.iter().enumerate() {
                    ui.group(|ui| {
                        ui.horizontal(|ui| {
                            if let Some(texture) = &item.thumbnail {
                                ui.image((texture.id(), Vec2::splat(72.0)));
                            }
                            ui.vertical(|ui| {
                                let menu = idx / MAX_MENU_DESIGNS + 1;
                                let slot = idx % MAX_MENU_DESIGNS + 1;
                                ui.label(RichText::new(&item.label).strong());
                                ui.label(format!(
                                    "Menu {menu}, spot {slot}  ·  {:.1} × {:.1} mm  ·  {} stitches",
                                    item.design.stats().width as f32 * 0.1,
                                    item.design.stats().height as f32 * 0.1,
                                    item.design.stats().stitches
                                ));
                                if let Some(warning) = &item.hoop_warning {
                                    ui.colored_label(Color32::from_rgb(160, 60, 20), warning);
                                }
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.button("Remove").clicked() {
                                    remove = Some(idx);
                                }
                                if ui.button("Down").clicked() {
                                    move_down = Some(idx);
                                }
                                if ui.button("Up").clicked() {
                                    move_up = Some(idx);
                                }
                                if item.can_rotate && ui.button("Rotate to fit").clicked() {
                                    rotate = Some(idx);
                                }
                            });
                        });
                    });
                }
                if let Some(idx) = remove {
                    self.items.remove(idx);
                }
                if let Some(idx) = move_up
                    && idx > 0
                {
                    self.items.swap(idx, idx - 1);
                }
                if let Some(idx) = move_down
                    && idx + 1 < self.items.len()
                {
                    self.items.swap(idx, idx + 1);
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

            if !self.warnings.is_empty() {
                ui.separator();
                ui.label("Some files need attention:");
                for warning in &self.warnings {
                    ui.colored_label(Color32::from_rgb(160, 60, 20), warning);
                }
                if ui.button("Clear messages").clicked() {
                    self.warnings.clear();
                }
            }
        });

        self.show_dialog(&ctx);
    }
}

impl FloppyWriterApp {
    fn show_dialog(&mut self, ctx: &egui::Context) {
        match &self.dialog {
            Dialog::None => {}
            Dialog::Replace { existing_count } => {
                let count = *existing_count;
                egui::Window::new("This disk already has designs")
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
                        ui.label(format!(
                            "This floppy already has {count} designs. Writing will replace those menu designs."
                        ));
                        ui.label("Other files on the disk will be left alone.");
                        ui.horizontal(|ui| {
                            if ui.button("Save a copy on this PC first").clicked() {
                                self.dialog = Dialog::None;
                                self.save_copy_then_replace();
                            }
                            if ui.button("Replace the designs").clicked() {
                                self.dialog = Dialog::None;
                                self.write_clicked(true);
                            }
                            if ui.button("Cancel").clicked() {
                                self.dialog = Dialog::None;
                            }
                        });
                    });
            }
            Dialog::Format { letter } => {
                let letter = *letter;
                egui::Window::new("This disk needs to be formatted")
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
                        ui.label("The floppy is not ready to use. Windows can format it.");
                        ui.label("Formatting erases the disk. This app will not format unless you choose it.");
                        ui.horizontal(|ui| {
                            if ui.button("Open the format window").clicked() {
                                match recheck_format_offer(self.catalog.as_ref(), letter) {
                                    Ok(FormatOffer::Allowed) => {
                                        match self.formatter.prompt_format(letter) {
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
                                                    body: format!("{err:#}"),
                                                };
                                            }
                                        }
                                    }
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
                                            body: format!("{err:#}"),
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
                egui::Window::new(title)
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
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
    let size = 72usize;
    let mut image = ColorImage::new(
        [size, size],
        vec![Color32::from_rgb(248, 246, 240); size * size],
    );
    let stats = design.stats();
    let width = (stats.width.max(1)) as f32;
    let height = (stats.height.max(1)) as f32;
    let scale = ((size as f32) - 8.0) / width.max(height);
    let ox = (size as f32 - width * scale) * 0.5;
    let oy = (size as f32 - height * scale) * 0.5;
    let mut last: Option<(i32, i32)> = None;
    for point in &design.points {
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
            draw_line(&mut image, x0, y0, x1, y1, Color32::from_rgb(20, 70, 140));
        }
        last = Some((point.x, point.y));
    }
    ctx.load_texture(format!("thumb-{label}"), image, TextureOptions::LINEAR)
}

fn draw_line(image: &mut ColorImage, x0: f32, y0: f32, x1: f32, y1: f32, color: Color32) {
    let steps = ((x1 - x0).abs().max((y1 - y0).abs()) as i32).max(1);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let x = (x0 + (x1 - x0) * t).round() as i32;
        let y = (y0 + (y1 - y0) * t).round() as i32;
        if x >= 0 && y >= 0 && (x as usize) < image.size[0] && (y as usize) < image.size[1] {
            image.pixels[y as usize * image.size[0] + x as usize] = color;
        }
    }
}

fn file_label(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file")
        .to_owned()
}
