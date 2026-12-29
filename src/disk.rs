use crate::inkstitch::LoadOptions;
use crate::model::{Design, InputYAxis, SignatureMode, StitchCommand};
use crate::preview::{DESIGNER1_PALETTE, quantized_thread_index};
use crate::shv::{OFFICIAL_NOTICE, ShvOptions, ZERO_NOTICE, build_shv, validate_generated_shv};
use crate::svg::load_design_source_file;
use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Designs per menu in the 3x2 large-icon layout.
pub const MAX_MENU_DESIGNS: usize = 6;
/// Menus on a Designer 1 disk.
pub const MENU_COUNT: usize = 4;
/// Designs per disk when every menu is full.
pub const MAX_DISK_DESIGNS: usize = MAX_MENU_DESIGNS * MENU_COUNT;
const ROOT_MENU_FILE: &str = "MENU_SEL.PHV";
const PHV_BITMAP_WIDTH: usize = 173;
const PHV_BITMAP_HEIGHT: usize = 181;
const PHV_BITMAP_OFFSET: usize = 0x04fb;
/// Root-menu buttons: a leading byte, then `y, x, height, width, enabled` per menu.
/// This is the known-good block for a disk where only Menu 1 has designs.
const PHV_HITBOX_BLOCK: [u8; 21] = [
    0x01, 0x1a, 0x78, 0x1d, 0x17, 0x01, 0x1a, 0x52, 0x1d, 0x17, 0x00, 0x1a, 0x2c, 0x1d, 0x17, 0x00,
    0x1a, 0x06, 0x1d, 0x17, 0x00,
];
const MHV_BITMAP_WIDTH: usize = 244;
const MHV_BITMAP_HEIGHT: usize = 238;
const MHV_BITMAP_OFFSET: usize = 0x013f;
const MHV_LOGICAL_WIDTH: usize = MHV_BITMAP_HEIGHT;
const MHV_LOGICAL_HEIGHT: usize = MHV_BITMAP_WIDTH;
const MHV_SCREEN_WIDTH: usize = MHV_BITMAP_WIDTH;
const MHV_SCREEN_HEIGHT: usize = MHV_BITMAP_HEIGHT;
const MHV_GRID_COLS: usize = 3;
const MHV_GRID_ROWS: usize = 2;
const MHV_GRID_CELL_W: usize = MHV_LOGICAL_WIDTH / MHV_GRID_COLS;
const MHV_GRID_CELL_H: usize = MHV_LOGICAL_HEIGHT / MHV_GRID_ROWS;
const MHV_GRID_THUMB_W: usize = 72;
const MHV_GRID_THUMB_H: usize = 72;
const MHV_GRID_LINE_VALUE: u8 = 0x5;
const MHV_TEXT_VALUE: u8 = 0x1;
const MHV_DEBUG_LABEL: &str = "6 COLORS";

pub const MHV_PREVIEW_WIDTH: usize = MHV_SCREEN_WIDTH;
pub const MHV_PREVIEW_HEIGHT: usize = MHV_SCREEN_HEIGHT;
pub const MHV_PREVIEW_PALETTE: [[u8; 3]; 16] = DESIGNER1_PALETTE;

#[derive(Debug, Clone)]
pub struct DiskExportOptions {
    pub signature: SignatureMode,
    pub scale: f64,
    pub center: bool,
    pub input_y_axis: InputYAxis,
    pub disk_title: String,
    pub menu_label: String,
    pub show_color_debug: bool,
}

impl Default for DiskExportOptions {
    fn default() -> Self {
        Self {
            signature: SignatureMode::Official,
            scale: 1.0,
            center: true,
            input_y_axis: InputYAxis::Down,
            disk_title: "Designer 1 Disk".to_owned(),
            menu_label: "Menu 1".to_owned(),
            show_color_debug: false,
        }
    }
}

impl DiskExportOptions {
    fn load_options(&self) -> LoadOptions {
        LoadOptions {
            scale: self.scale,
            center: self.center,
            input_y_axis: self.input_y_axis,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DiskDesignInput {
    /// Disk-wide position, `1..=24`. Menu 1 holds 1-6, Menu 2 holds 7-12, and so on.
    pub slot: u8,
    pub source: PathBuf,
    pub label: String,
    #[serde(skip)]
    pub design: Design,
}

impl DiskDesignInput {
    /// Menu (`1..=4`) that this design's disk-wide slot falls in.
    pub fn menu_index(&self) -> u8 {
        self.slot.saturating_sub(1) / MAX_MENU_DESIGNS as u8 + 1
    }

    /// Position (`1..=6`) within that menu.
    pub fn menu_slot(&self) -> u8 {
        self.slot.saturating_sub(1) % MAX_MENU_DESIGNS as u8 + 1
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DiskWrittenDesign {
    pub slot: u8,
    pub source: PathBuf,
    pub output: PathBuf,
    pub label: String,
    pub records: u32,
    pub colors: u8,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiskExportReport {
    pub root: PathBuf,
    pub designs: Vec<DiskWrittenDesign>,
    pub written_files: Vec<PathBuf>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct BuiltMenuAsset {
    pub relative_path: PathBuf,
    pub bytes: Vec<u8>,
}

pub fn load_disk_designs(
    root_dir: impl AsRef<Path>,
    options: &DiskExportOptions,
) -> Result<Vec<DiskDesignInput>> {
    let root_dir = root_dir.as_ref();
    let paths = discover_design_files(root_dir)?;
    if paths.is_empty() {
        bail!(
            "no embroidery design files found in {}",
            root_dir.display()
        );
    }
    if paths.len() > MAX_DISK_DESIGNS {
        bail!(
            "a disk holds at most {MAX_DISK_DESIGNS} design files ({MENU_COUNT} menus of {MAX_MENU_DESIGNS}); found {}",
            paths.len()
        );
    }

    let mut designs = Vec::with_capacity(paths.len());
    for (idx, path) in paths.into_iter().enumerate() {
        let design = load_design_source_file(&path, &options.load_options())?;
        designs.push(DiskDesignInput {
            slot: (idx + 1) as u8,
            source: path,
            label: menu_label_for_design(&design),
            design,
        });
    }
    Ok(designs)
}

pub fn export_disk(
    root_dir: impl AsRef<Path>,
    options: &DiskExportOptions,
) -> Result<DiskExportReport> {
    let root_dir = root_dir.as_ref();
    let designs = load_disk_designs(root_dir, options)?;
    export_disk_from_designs(root_dir, &designs, options)
}

/// Export a Designer 1 disk layout from an explicit slice of designs, six per menu.
pub fn export_disk_from_designs(
    root_dir: impl AsRef<Path>,
    designs: &[DiskDesignInput],
    options: &DiskExportOptions,
) -> Result<DiskExportReport> {
    let root_dir = root_dir.as_ref();
    if designs.is_empty() {
        bail!("no designs were provided for disk export");
    }
    if designs.len() > MAX_DISK_DESIGNS {
        bail!(
            "disk export supports at most {MAX_DISK_DESIGNS} designs; found {}",
            designs.len()
        );
    }
    let mut used_slots = [false; MAX_DISK_DESIGNS];
    for input in designs {
        if input.slot == 0 || input.slot as usize > MAX_DISK_DESIGNS {
            bail!(
                "design slot must be 1..={MAX_DISK_DESIGNS}, got {}",
                input.slot
            );
        }
        if std::mem::replace(&mut used_slots[input.slot as usize - 1], true) {
            bail!("design slot {} is used more than once", input.slot);
        }
    }

    // Build everything before touching the folder so a bad design leaves it unchanged.
    let mut menus = Vec::with_capacity(MENU_COUNT);
    for menu_index in 1..=MENU_COUNT as u8 {
        let menu_designs: Vec<DiskDesignInput> = designs
            .iter()
            .filter(|input| input.menu_index() == menu_index)
            .cloned()
            .collect();
        let label = menu_label_for_index(options, menu_index as usize - 1);
        let assets = build_menu_assets(menu_index, &menu_designs, options, &label)?;
        menus.push((menu_index, menu_designs, assets));
    }
    let populated: [bool; MENU_COUNT] = std::array::from_fn(|idx| !menus[idx].1.is_empty());

    let mut written_files = Vec::new();
    let mut written_designs = Vec::new();
    for (menu_index, menu_designs, assets) in menus {
        let menu_dir = root_dir.join(format!("MENU_{menu_index:02}"));
        fs::create_dir_all(&menu_dir)
            .with_context(|| format!("creating menu directory {}", menu_dir.display()))?;
        remove_generated_files(&menu_dir, menu_index)?;

        // Assets are the menu's designs in order, followed by its MHV file.
        for (idx, asset) in assets.into_iter().enumerate() {
            let output = root_dir.join(&asset.relative_path);
            if let Some(input) = menu_designs.get(idx) {
                let report = validate_generated_shv(&asset.bytes)?;
                written_designs.push(DiskWrittenDesign {
                    slot: input.slot,
                    source: input.source.clone(),
                    output: output.clone(),
                    label: input.label.clone(),
                    records: report.total_records,
                    colors: report.color_count,
                });
            }
            fs::write(&output, asset.bytes)
                .with_context(|| format!("writing {}", output.display()))?;
            written_files.push(output);
        }
    }

    let phv_path = root_dir.join(ROOT_MENU_FILE);
    fs::write(&phv_path, build_phv(options, populated)?)
        .with_context(|| format!("writing {}", phv_path.display()))?;
    written_files.push(phv_path);

    Ok(DiskExportReport {
        root: root_dir.to_path_buf(),
        designs: written_designs,
        written_files,
        warnings: Vec::new(),
    })
}

/// Build the files for one menu. Each design keeps its position within its own menu, so a
/// disk's designs 7-12 fill positions 1-6 here.
pub fn build_menu_assets(
    menu_index: u8,
    designs: &[DiskDesignInput],
    options: &DiskExportOptions,
    menu_label: &str,
) -> Result<Vec<BuiltMenuAsset>> {
    if !(1..=4).contains(&menu_index) {
        bail!("menu index must be 1..=4, got {menu_index}");
    }
    if designs.len() > MAX_MENU_DESIGNS {
        bail!(
            "3x2 menu export supports at most {MAX_MENU_DESIGNS} designs; found {}",
            designs.len()
        );
    }

    let menu_dir = format!("MENU_{menu_index:02}");
    let mut seen_slots = [false; MAX_MENU_DESIGNS];
    let mut assets = Vec::with_capacity(designs.len() + 1);
    for input in designs {
        if input.slot == 0 || input.slot as usize > MAX_DISK_DESIGNS {
            bail!(
                "design slot must be 1..={MAX_DISK_DESIGNS}, got {}",
                input.slot
            );
        }
        let mslot = input.menu_slot();
        if std::mem::replace(&mut seen_slots[(mslot - 1) as usize], true) {
            bail!("menu slot {mslot} is used more than once in MENU_{menu_index:02}");
        }
        let bytes = build_shv(
            &input.design,
            &ShvOptions {
                name: Some(input.label.clone()),
                signature: options.signature,
            },
        )?;
        validate_generated_shv(&bytes)?;
        assets.push(BuiltMenuAsset {
            relative_path: PathBuf::from(&menu_dir)
                .join(format!("DES{menu_index:02}_{:02}.SHV", mslot)),
            bytes,
        });
    }
    assets.push(BuiltMenuAsset {
        relative_path: PathBuf::from(&menu_dir).join(format!("MENU_{menu_index:02}.MHV")),
        bytes: build_mhv_for_label(options, designs, menu_label)?,
    });
    Ok(assets)
}

pub(crate) fn discover_design_files(root_dir: &Path) -> Result<Vec<PathBuf>> {
    if !root_dir.is_dir() {
        bail!("{} is not a directory", root_dir.display());
    }
    // Priority when multiple files share a stem: editable SVG > JSON > SHV > external stitch formats.
    let mut by_stem: HashMap<String, (u8, PathBuf)> = HashMap::new();
    for entry in
        fs::read_dir(root_dir).with_context(|| format!("reading {}", root_dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(fmt) = crate::formats::EmbroideryFormat::from_path(&path) else {
            continue;
        };
        if fmt == crate::formats::EmbroideryFormat::Svg && is_generated_preview_svg(&path) {
            continue;
        }
        if fmt == crate::formats::EmbroideryFormat::Json && !looks_like_inkstitch_json(&path) {
            continue;
        }
        let priority = match fmt {
            crate::formats::EmbroideryFormat::Svg => 4,
            crate::formats::EmbroideryFormat::Json => 3,
            crate::formats::EmbroideryFormat::Shv => 2,
            _ => 1,
        };
        let stem_key = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        match by_stem.get(&stem_key) {
            Some((existing_prio, _)) if *existing_prio >= priority => {}
            _ => {
                by_stem.insert(stem_key, (priority, path));
            }
        }
    }
    let mut paths: Vec<PathBuf> = by_stem.into_values().map(|(_, p)| p).collect();
    paths.sort_by(compare_paths_case_insensitive);
    Ok(paths)
}

fn looks_like_inkstitch_json(path: &Path) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return true;
    };
    let mut buf = [0u8; 4096];
    let Ok(n) = file.read(&mut buf) else {
        return true;
    };
    let head = String::from_utf8_lossy(&buf[..n]);
    // Skip Designer 1 CLI report JSONs (e.g. validation-report / inspect / export-disk reports).
    let is_tool_report = (head.contains("\"summary_offset\"") && head.contains("\"color_rows\""))
        || (head.contains("\"written_files\"") && head.contains("\"designs\""));
    !is_tool_report
}

fn is_generated_preview_svg(path: &Path) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut buf = [0u8; 1024];
    let Ok(n) = file.read(&mut buf) else {
        return false;
    };
    let head = String::from_utf8_lossy(&buf[..n]);
    head.contains("data-designer1-generated=")
}

fn compare_paths_case_insensitive(a: &PathBuf, b: &PathBuf) -> Ordering {
    let a_name = a
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let b_name = b
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    a_name
        .cmp(&b_name)
        .then_with(|| a.file_name().cmp(&b.file_name()))
}

fn remove_generated_files(menu_dir: &Path, menu_index: u8) -> Result<()> {
    let designs = (1..=MAX_MENU_DESIGNS).map(|slot| format!("DES{menu_index:02}_{slot:02}.SHV"));
    let menus = ["MENU", "Menu", "menu"]
        .into_iter()
        .zip(["MHV", "mhv", "mhv"])
        .map(|(stem, ext)| format!("{stem}_{menu_index:02}.{ext}"));
    for name in designs.chain(menus) {
        let path = menu_dir.join(name);
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err).with_context(|| format!("removing {}", path.display())),
        }
    }
    Ok(())
}

fn menu_label_for_design(design: &Design) -> String {
    let label = design.name.trim();
    if label.is_empty() {
        "DESIGN".to_owned()
    } else {
        label.to_owned()
    }
}

fn menu_label_for_index(options: &DiskExportOptions, menu_index: usize) -> String {
    if menu_index == 0 {
        options.menu_label.clone()
    } else {
        format!("Menu {}", menu_index + 1)
    }
}

fn build_mhv_for_label(
    options: &DiskExportOptions,
    designs: &[DiskDesignInput],
    menu_label: &str,
) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    out.extend_from_slice(signature_bytes(options.signature));
    let menu_labels = vec![menu_label.to_owned(); 16];
    for label in padded_label_slots(&menu_labels, 12, 16) {
        out.extend_from_slice(&label);
    }
    out.extend_from_slice(&[0x77, 0xfb, 0x06]);
    let mut zones = [0u8; 36];
    for design in designs {
        let slot = design.menu_slot();
        if (1..=MAX_MENU_DESIGNS as u8).contains(&slot) {
            zones[(slot - 1) as usize] = slot;
        }
    }
    out.extend_from_slice(&zones);
    debug_assert_eq!(out.len(), MHV_BITMAP_OFFSET - 2);
    out.push(MHV_BITMAP_HEIGHT as u8);
    out.push(MHV_BITMAP_WIDTH as u8);
    out.extend_from_slice(&render_mhv_bitmap(designs, options.show_color_debug)?);
    Ok(out)
}

fn build_phv(options: &DiskExportOptions, populated: [bool; MENU_COUNT]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    out.extend_from_slice(signature_bytes(options.signature));
    out.extend_from_slice(&[0x00, 0x01, 0x00, 0x00]);

    let disk_titles = vec![options.disk_title.clone(); 16];
    for title in padded_label_slots(&disk_titles, 24, 16) {
        out.extend_from_slice(&title);
    }

    out.extend_from_slice(&[0x5a, 0xa0]);
    let menu_meta = [[0x39, 0x82], [0x39, 0x5c], [0x39, 0x36], [0x39, 0x10]];
    for (idx, meta) in menu_meta.iter().enumerate() {
        out.extend_from_slice(meta);
        let labels = vec![menu_label_for_index(options, idx); 16];
        for label in padded_label_slots(&labels, 12, 16) {
            out.extend_from_slice(&label);
        }
    }
    let mut hitboxes = PHV_HITBOX_BLOCK;
    for (idx, populated) in populated.into_iter().enumerate() {
        // Only ever add flags: a Menu 1 disk must keep the known-good bytes.
        if populated {
            hitboxes[(idx + 1) * 5] = 0x01;
        }
    }
    out.extend_from_slice(&hitboxes);
    debug_assert_eq!(out.len(), PHV_BITMAP_OFFSET - 2);
    out.push(PHV_BITMAP_HEIGHT as u8);
    out.push(PHV_BITMAP_WIDTH as u8);
    out.extend_from_slice(&render_text_bitmap(
        PHV_BITMAP_WIDTH,
        PHV_BITMAP_HEIGHT,
        std::slice::from_ref(&options.menu_label),
        12,
        28,
    ));
    Ok(out)
}

fn signature_bytes(signature: SignatureMode) -> &'static [u8; 86] {
    match signature {
        SignatureMode::Official => OFFICIAL_NOTICE,
        SignatureMode::Zero => ZERO_NOTICE,
    }
}

fn padded_label_slots(labels: &[String], width: usize, count: usize) -> Vec<Vec<u8>> {
    (0..count)
        .map(|idx| encode_label(labels.get(idx).map(String::as_str).unwrap_or(""), width))
        .collect()
}

pub fn encode_label(label: &str, width: usize) -> Vec<u8> {
    let mut out = vec![0u8; width];
    for (idx, ch) in label.trim().chars().take(width).enumerate() {
        out[idx] = if ch.is_ascii_graphic() || ch == ' ' {
            ch as u8
        } else {
            b'_'
        };
    }
    out
}

fn render_text_bitmap(
    width: usize,
    height: usize,
    labels: &[String],
    left: usize,
    top: usize,
) -> Vec<u8> {
    let mut pixels = vec![0u8; width * height];
    for (idx, label) in labels.iter().enumerate() {
        let y = top + idx * 13;
        if y + 7 >= height {
            break;
        }
        draw_text(&mut pixels, width, height, left, y, label, 0x7);
    }
    pack_4bpp(&pixels, width, height)
}

pub fn render_mhv_preview_pixels(
    designs: &[DiskDesignInput],
    show_color_debug: bool,
) -> Result<Vec<u8>> {
    let mut pixels = vec![0u8; MHV_LOGICAL_WIDTH * MHV_LOGICAL_HEIGHT];
    draw_mhv_grid(&mut pixels, MHV_LOGICAL_WIDTH, MHV_LOGICAL_HEIGHT);

    let visible_designs = if show_color_debug {
        MAX_MENU_DESIGNS.saturating_sub(1)
    } else {
        MAX_MENU_DESIGNS
    };
    for design in designs.iter() {
        let slot_idx = design.menu_slot().saturating_sub(1) as usize;
        if slot_idx >= visible_designs {
            continue;
        }
        let col = slot_idx % MHV_GRID_COLS;
        let row = slot_idx / MHV_GRID_COLS;
        let cell_x = col * MHV_GRID_CELL_W;
        let cell_y = row * MHV_GRID_CELL_H;
        draw_menu_design_thumbnail(
            &mut pixels,
            MHV_LOGICAL_WIDTH,
            MHV_LOGICAL_HEIGHT,
            &design.design,
            cell_x,
            cell_y,
            MHV_GRID_CELL_W,
            MHV_GRID_CELL_H,
        );
        let label = format!("{} {}", design.menu_slot(), design.label);
        draw_text_clipped(
            &mut pixels,
            MHV_LOGICAL_WIDTH,
            MHV_LOGICAL_HEIGHT,
            cell_x + 4,
            cell_y + MHV_GRID_CELL_H - 14,
            cell_x + MHV_GRID_CELL_W.saturating_sub(2),
            &label,
            MHV_TEXT_VALUE,
        );
    }

    if show_color_debug {
        let debug_cell = MAX_MENU_DESIGNS - 1;
        let debug_col = debug_cell % MHV_GRID_COLS;
        let debug_row = debug_cell / MHV_GRID_COLS;
        let debug_x = debug_col * MHV_GRID_CELL_W;
        let debug_y = debug_row * MHV_GRID_CELL_H;
        draw_color_debug_tile(
            &mut pixels,
            MHV_LOGICAL_WIDTH,
            MHV_LOGICAL_HEIGHT,
            debug_x,
            debug_y,
            MHV_GRID_CELL_W,
            MHV_GRID_CELL_H,
        );
    }

    Ok(rotate_pixels_clockwise(
        &pixels,
        MHV_LOGICAL_WIDTH,
        MHV_LOGICAL_HEIGHT,
    ))
}

fn render_mhv_bitmap(designs: &[DiskDesignInput], show_color_debug: bool) -> Result<Vec<u8>> {
    let pixels = render_mhv_preview_pixels(designs, show_color_debug)?;
    Ok(pack_4bpp(&pixels, MHV_BITMAP_WIDTH, MHV_BITMAP_HEIGHT))
}

fn draw_mhv_grid(pixels: &mut [u8], width: usize, height: usize) {
    for row in 1..MHV_GRID_ROWS {
        let y = row * MHV_GRID_CELL_H;
        for x in 0..width {
            pixels[y * width + x] = MHV_GRID_LINE_VALUE;
        }
    }
    for col in 1..MHV_GRID_COLS {
        let x = col * MHV_GRID_CELL_W;
        for y in 0..height {
            pixels[y * width + x] = MHV_GRID_LINE_VALUE;
        }
    }
}

fn draw_menu_design_thumbnail(
    dest: &mut [u8],
    width: usize,
    height: usize,
    design: &Design,
    cell_x: usize,
    cell_y: usize,
    cell_w: usize,
    cell_h: usize,
) {
    let drawable: Vec<_> = design
        .points
        .iter()
        .filter(|p| p.command.is_drawn_stitch())
        .collect();
    let (min_x, max_x, min_y, max_y) = if drawable.is_empty() {
        (0, 1, 0, 1)
    } else {
        (
            drawable.iter().map(|p| p.x).min().unwrap(),
            drawable.iter().map(|p| p.x).max().unwrap(),
            drawable.iter().map(|p| p.y).min().unwrap(),
            drawable.iter().map(|p| p.y).max().unwrap(),
        )
    };

    let span_x = (max_x - min_x).max(1) as f64;
    let span_y = (max_y - min_y).max(1) as f64;
    let thumb_w = MHV_GRID_THUMB_W.min(cell_w.saturating_sub(10)).max(1);
    let thumb_h = MHV_GRID_THUMB_H.min(cell_h.saturating_sub(28)).max(1);
    let scale = ((thumb_w - 1) as f64 / span_x)
        .min((thumb_h - 1) as f64 / span_y)
        .max(0.001);
    let drawn_w = span_x * scale;
    let drawn_h = span_y * scale;
    let origin_x = cell_x as f64 + (cell_w as f64 - drawn_w) / 2.0;
    let origin_y = cell_y as f64 + (cell_h as f64 - 22.0 - drawn_h) / 2.0;
    let to_pixel = |x: i32, y: i32| -> (i32, i32) {
        (
            (origin_x + (x - min_x) as f64 * scale).round() as i32,
            (origin_y + (max_y - y) as f64 * scale).round() as i32,
        )
    };

    let mut prev: Option<(i32, i32)> = None;
    let mut thread_index = 0usize;
    let mut current_value = thread_palette_value(design, thread_index);
    for point in &design.points {
        match &point.command {
            StitchCommand::End => break,
            StitchCommand::Jump | StitchCommand::Trim => {
                prev = None;
            }
            StitchCommand::Stitch => {
                let pt = to_pixel(point.x, point.y);
                if let Some(prev_pt) = prev {
                    draw_indexed_line(
                        dest,
                        width,
                        height,
                        prev_pt.0,
                        prev_pt.1,
                        pt.0,
                        pt.1,
                        current_value,
                    );
                } else {
                    set_indexed_pixel(dest, width, height, pt.0, pt.1, current_value);
                }
                prev = Some(pt);
            }
            StitchCommand::ColorChange | StitchCommand::Stop => {
                thread_index = (thread_index + 1).min(design.threads.len().saturating_sub(1));
                current_value = thread_palette_value(design, thread_index);
                prev = None;
            }
            StitchCommand::Other(_) => {
                prev = None;
            }
        }
    }
}

fn draw_color_debug_tile(
    pixels: &mut [u8],
    width: usize,
    height: usize,
    cell_x: usize,
    cell_y: usize,
    cell_w: usize,
    cell_h: usize,
) {
    let box_cols = 4;
    let box_rows = 4;
    let inner_left = cell_x + 6;
    let inner_top = cell_y + 6;
    let inner_w = cell_w.saturating_sub(12);
    let inner_h = cell_h.saturating_sub(26);
    let box_w = (inner_w / box_cols).max(1);
    let box_h = (inner_h / box_rows).max(1);

    for idx in 0..16usize {
        let col = idx % box_cols;
        let row = idx / box_cols;
        let x0 = inner_left + col * box_w;
        let y0 = inner_top + row * box_h;
        let x1 = (x0 + box_w).min(cell_x + cell_w - 1);
        let y1 = (y0 + box_h).min(cell_y + cell_h - 15);
        fill_rect(pixels, width, height, x0, y0, x1, y1, idx as u8);
        stroke_rect(pixels, width, height, x0, y0, x1, y1, MHV_GRID_LINE_VALUE);
        let text_value = if idx == MHV_TEXT_VALUE as usize {
            0x0f
        } else {
            MHV_TEXT_VALUE
        };
        draw_text(
            pixels,
            width,
            height,
            x0 + 2,
            y0 + 2,
            &format!("{idx:X}"),
            text_value,
        );
    }

    draw_text(
        pixels,
        width,
        height,
        cell_x + 6,
        cell_y + cell_h - 14,
        MHV_DEBUG_LABEL,
        MHV_TEXT_VALUE,
    );
}

fn thread_palette_value(design: &Design, index: usize) -> u8 {
    quantized_thread_index(design, index)
}

fn set_indexed_pixel(pixels: &mut [u8], width: usize, height: usize, x: i32, y: i32, value: u8) {
    if x >= 0 && y >= 0 {
        let x = x as usize;
        let y = y as usize;
        if x < width && y < height {
            pixels[y * width + x] = value;
        }
    }
}

fn fill_rect(
    pixels: &mut [u8],
    width: usize,
    height: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    value: u8,
) {
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    for y in y0..y1 {
        if y >= height {
            break;
        }
        for x in x0..x1 {
            if x >= width {
                break;
            }
            pixels[y * width + x] = value;
        }
    }
}

fn stroke_rect(
    pixels: &mut [u8],
    width: usize,
    height: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    value: u8,
) {
    if x0 >= width || y0 >= height || x0 >= x1 || y0 >= y1 {
        return;
    }
    for x in x0..x1 {
        if x < width {
            if y0 < height {
                pixels[y0 * width + x] = value;
            }
            if y1 > 0 && y1 - 1 < height {
                pixels[(y1 - 1) * width + x] = value;
            }
        }
    }
    for y in y0..y1 {
        if y < height {
            if x0 < width {
                pixels[y * width + x0] = value;
            }
            if x1 > 0 && x1 - 1 < width {
                pixels[y * width + (x1 - 1)] = value;
            }
        }
    }
}

fn rotate_pixels_clockwise(src: &[u8], src_width: usize, src_height: usize) -> Vec<u8> {
    let mut out = vec![0u8; src.len()];
    let dest_width = src_height;
    for y in 0..src_height {
        for x in 0..src_width {
            let dest_x = src_height - 1 - y;
            let dest_y = x;
            out[dest_y * dest_width + dest_x] = src[y * src_width + x];
        }
    }
    out
}

fn draw_indexed_line(
    pixels: &mut [u8],
    width: usize,
    height: usize,
    mut x0: i32,
    mut y0: i32,
    x1: i32,
    y1: i32,
    value: u8,
) {
    let dx = (x1 - x0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let dy = -(y1 - y0).abs();
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;

    loop {
        set_indexed_pixel(pixels, width, height, x0, y0, value);
        if x0 == x1 && y0 == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x0 += sx;
        }
        if e2 <= dx {
            err += dx;
            y0 += sy;
        }
    }
}

fn draw_text(
    pixels: &mut [u8],
    width: usize,
    height: usize,
    x: usize,
    y: usize,
    text: &str,
    value: u8,
) {
    draw_text_clipped(pixels, width, height, x, y, width, text, value);
}

fn draw_text_clipped(
    pixels: &mut [u8],
    width: usize,
    height: usize,
    x: usize,
    y: usize,
    max_x: usize,
    text: &str,
    value: u8,
) {
    let limit = max_x.min(width);
    let mut cursor = x;
    for ch in text.chars().take(20) {
        if cursor + 5 > limit {
            break;
        }
        draw_char(pixels, width, height, cursor, y, ch, value);
        cursor += 6;
    }
}

fn draw_char(
    pixels: &mut [u8],
    width: usize,
    height: usize,
    x: usize,
    y: usize,
    ch: char,
    value: u8,
) {
    for (row, bits) in glyph(ch).iter().enumerate() {
        for col in 0..5 {
            if bits & (1 << (4 - col)) != 0 {
                let px = x + col;
                let py = y + row;
                if px < width && py < height {
                    pixels[py * width + px] = value;
                }
            }
        }
    }
}

fn pack_4bpp(pixels: &[u8], width: usize, height: usize) -> Vec<u8> {
    let stride = width.div_ceil(2);
    let mut out = Vec::with_capacity(height * stride);
    for y in 0..height {
        for x in (0..width).step_by(2) {
            let hi = pixels[y * width + x] & 0x0f;
            let lo = if x + 1 < width {
                pixels[y * width + x + 1] & 0x0f
            } else {
                0
            };
            out.push((hi << 4) | lo);
        }
    }
    out
}

fn glyph(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0x0e, 0x11, 0x11, 0x1f, 0x11, 0x11, 0x11],
        'B' => [0x1e, 0x11, 0x11, 0x1e, 0x11, 0x11, 0x1e],
        'C' => [0x0e, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0e],
        'D' => [0x1e, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1e],
        'E' => [0x1f, 0x10, 0x10, 0x1e, 0x10, 0x10, 0x1f],
        'F' => [0x1f, 0x10, 0x10, 0x1e, 0x10, 0x10, 0x10],
        'G' => [0x0e, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0f],
        'H' => [0x11, 0x11, 0x11, 0x1f, 0x11, 0x11, 0x11],
        'I' => [0x0e, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0e],
        'J' => [0x01, 0x01, 0x01, 0x01, 0x11, 0x11, 0x0e],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1f],
        'M' => [0x11, 0x1b, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0e, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0e],
        'P' => [0x1e, 0x11, 0x11, 0x1e, 0x10, 0x10, 0x10],
        'Q' => [0x0e, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0d],
        'R' => [0x1e, 0x11, 0x11, 0x1e, 0x14, 0x12, 0x11],
        'S' => [0x0f, 0x10, 0x10, 0x0e, 0x01, 0x01, 0x1e],
        'T' => [0x1f, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0e],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0a, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x15, 0x0a],
        'X' => [0x11, 0x11, 0x0a, 0x04, 0x0a, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0a, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1f, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1f],
        '0' => [0x0e, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0e],
        '1' => [0x04, 0x0c, 0x04, 0x04, 0x04, 0x04, 0x0e],
        '2' => [0x0e, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1f],
        '3' => [0x1e, 0x01, 0x01, 0x0e, 0x01, 0x01, 0x1e],
        '4' => [0x02, 0x06, 0x0a, 0x12, 0x1f, 0x02, 0x02],
        '5' => [0x1f, 0x10, 0x10, 0x1e, 0x01, 0x01, 0x1e],
        '6' => [0x0e, 0x10, 0x10, 0x1e, 0x11, 0x11, 0x0e],
        '7' => [0x1f, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0e, 0x11, 0x11, 0x0e, 0x11, 0x11, 0x0e],
        '9' => [0x0e, 0x11, 0x11, 0x0f, 0x01, 0x01, 0x0e],
        '-' => [0x00, 0x00, 0x00, 0x1f, 0x00, 0x00, 0x00],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1f],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0c, 0x0c],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x06, 0x06, 0x04],
        ':' => [0x00, 0x0c, 0x0c, 0x00, 0x0c, 0x0c, 0x00],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        '+' => [0x00, 0x04, 0x04, 0x1f, 0x04, 0x04, 0x00],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '&' => [0x0c, 0x12, 0x14, 0x08, 0x15, 0x12, 0x0d],
        '\'' => [0x04, 0x04, 0x08, 0x00, 0x00, 0x00, 0x00],
        '#' => [0x0a, 0x0a, 0x1f, 0x0a, 0x1f, 0x0a, 0x0a],
        ' ' => [0; 7],
        _ => [0x1f, 0x11, 0x02, 0x04, 0x04, 0x00, 0x04],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn label_encoding_pads_and_truncates() {
        assert_eq!(encode_label("ABC", 6), b"ABC\0\0\0");
        assert_eq!(encode_label("ABCDEFGHI", 4), b"ABCD");
    }

    #[test]
    fn generated_menu_lengths_match_documented_offsets() {
        let options = DiskExportOptions::default();
        let mhv = build_mhv_for_label(
            &options,
            &[sample_disk_design(1, "One"), sample_disk_design(2, "Two")],
            &options.menu_label,
        )
        .unwrap();
        assert_eq!(
            mhv.len(),
            MHV_BITMAP_OFFSET + MHV_BITMAP_HEIGHT * MHV_BITMAP_WIDTH.div_ceil(2)
        );
        assert_eq!(mhv[MHV_BITMAP_OFFSET - 2], MHV_BITMAP_HEIGHT as u8);
        assert_eq!(mhv[MHV_BITMAP_OFFSET - 1], MHV_BITMAP_WIDTH as u8);
        assert_eq!(&mhv[0x0116..0x0119], &[0x77, 0xfb, 0x06]);
        assert_eq!(&mhv[0x0119..0x011d], &[0x01, 0x02, 0x00, 0x00]);

        let phv = build_phv(&options, [true, false, false, false]).unwrap();
        assert_eq!(
            phv.len(),
            PHV_BITMAP_OFFSET + PHV_BITMAP_HEIGHT * PHV_BITMAP_WIDTH.div_ceil(2)
        );
        assert_eq!(phv[PHV_BITMAP_OFFSET - 2], PHV_BITMAP_HEIGHT as u8);
        assert_eq!(phv[PHV_BITMAP_OFFSET - 1], PHV_BITMAP_WIDTH as u8);
    }

    #[test]
    fn builds_assets_for_selected_menu() {
        let options = DiskExportOptions::default();
        let assets = build_menu_assets(
            3,
            &[sample_disk_design(1, "One"), sample_disk_design(2, "Two")],
            &options,
            "Animals",
        )
        .unwrap();
        let paths = assets
            .iter()
            .map(|asset| asset.relative_path.to_string_lossy().replace('\\', "/"))
            .collect::<Vec<_>>();
        assert_eq!(
            paths,
            vec![
                "MENU_03/DES03_01.SHV",
                "MENU_03/DES03_02.SHV",
                "MENU_03/MENU_03.MHV",
            ]
        );
        let mhv = &assets.last().unwrap().bytes;
        assert_eq!(&mhv[0x56..0x5d], b"Animals");
        assert_eq!(&mhv[0x0119..0x011d], &[0x01, 0x02, 0x00, 0x00]);
    }

    #[test]
    fn mhv_preview_uses_thread_colors_and_black_labels() {
        let pixels = render_mhv_preview_pixels(&[sample_disk_design(1, "One")], false).unwrap();
        assert!(pixels.contains(&MHV_TEXT_VALUE));
        assert!(pixels.iter().any(|&value| value > 1));
    }

    #[test]
    fn mhv_preview_includes_color_debug_tile() {
        let pixels = render_mhv_preview_pixels(&[], true).unwrap();
        for idx in 0..16u8 {
            assert!(pixels.contains(&idx), "missing palette index {idx}");
        }
    }

    #[test]
    fn export_rejects_empty_folder() {
        let dir = temp_test_dir("empty");
        fs::create_dir_all(&dir).unwrap();
        let err = export_disk(&dir, &DiskExportOptions::default()).unwrap_err();
        assert!(err.to_string().contains("no embroidery design files"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn discover_deduplicates_svg_over_json_and_skips_generated_previews() {
        let dir = temp_test_dir("svg_dedup");
        fs::create_dir_all(&dir).unwrap();
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="30mm" height="30mm" viewBox="0 0 30 30"><rect x="5" y="5" width="20" height="20" fill="#0e5fbb"/></svg>"##;
        let generated_preview = r##"<svg xmlns="http://www.w3.org/2000/svg" data-designer1-generated="preview" width="100" height="100" viewBox="0 0 100 100"><rect width="100%" height="100%" fill="#f8fafc"/></svg>"##;

        fs::write(dir.join("badge.svg"), svg).unwrap();
        fs::write(dir.join("badge.json"), sample_json("BadgeJson")).unwrap();
        fs::write(dir.join("badge-preview.svg"), generated_preview).unwrap();
        fs::write(dir.join("only_json.json"), sample_json("OnlyJson")).unwrap();

        let designs = load_disk_designs(&dir, &DiskExportOptions::default()).unwrap();
        assert_eq!(designs.len(), 2);
        assert_eq!(designs[0].source.file_name().unwrap(), "badge.svg");
        assert_eq!(designs[1].source.file_name().unwrap(), "only_json.json");

        let report =
            export_disk_from_designs(&dir, &designs, &DiskExportOptions::default()).unwrap();
        assert_eq!(report.designs.len(), 2);
        for d in report.designs {
            let bytes = fs::read(d.output).unwrap();
            validate_generated_shv(&bytes).unwrap();
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn export_rejects_more_designs_than_a_disk_holds() {
        let dir = temp_test_dir("too_many");
        fs::create_dir_all(&dir).unwrap();
        for idx in 0..25 {
            fs::write(dir.join(format!("{idx:02}.json")), "{}").unwrap();
        }
        let err = export_disk(&dir, &DiskExportOptions::default()).unwrap_err();
        assert!(err.to_string().contains("at most 24"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn export_spills_past_six_designs_and_cleans_up_when_the_folder_shrinks() {
        let dir = temp_test_dir("spill");
        fs::create_dir_all(&dir).unwrap();
        for idx in 1..=14 {
            fs::write(dir.join(format!("d{idx:02}.json")), sample_json("D")).unwrap();
        }
        let report = export_disk(&dir, &DiskExportOptions::default()).unwrap();
        assert_eq!(report.designs.len(), 14);
        for (idx, design) in report.designs.iter().enumerate() {
            let (menu, slot) = (idx / 6 + 1, idx % 6 + 1);
            assert_eq!(
                design.output,
                dir.join(format!("MENU_{menu:02}/DES{menu:02}_{slot:02}.SHV"))
            );
            let name = crate::shv::read_shv_name(&fs::read(&design.output).unwrap()).unwrap();
            assert_eq!(name, format!("d{:02}", idx + 1));
        }
        for (menu, count) in [(1, 6), (2, 6), (3, 2), (4, 0u8)] {
            let mhv = fs::read(dir.join(format!("MENU_{menu:02}/MENU_{menu:02}.MHV"))).unwrap();
            let expected: Vec<u8> = (1..=36).map(|n| if n <= count { n } else { 0 }).collect();
            assert_eq!(&mhv[0x0119..0x013d], expected);
        }
        let enabled = |dir: &Path| {
            let phv = fs::read(dir.join(ROOT_MENU_FILE)).unwrap();
            [5, 10, 15, 20].map(|offset| phv[0x04e4 + offset])
        };
        assert_eq!(enabled(&dir), [1, 1, 1, 0]);

        for idx in 3..=14 {
            fs::remove_file(dir.join(format!("d{idx:02}.json"))).unwrap();
        }
        export_disk(&dir, &DiskExportOptions::default()).unwrap();
        assert!(dir.join("MENU_01/DES01_02.SHV").is_file());
        assert!(!dir.join("MENU_01/DES01_03.SHV").exists());
        assert!(!dir.join("MENU_02/DES02_01.SHV").exists());
        assert!(!dir.join("MENU_03/DES03_02.SHV").exists());
        // A Menu 1 disk keeps the block verified on the machine.
        let phv = fs::read(dir.join(ROOT_MENU_FILE)).unwrap();
        assert_eq!(&phv[0x04e4..0x04f9], &PHV_HITBOX_BLOCK);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn export_writes_single_menu_disk() {
        let dir = temp_test_dir("export");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("b.json"), sample_json("Beta")).unwrap();
        fs::write(dir.join("A.json"), sample_json("Alpha")).unwrap();

        let report = export_disk(&dir, &DiskExportOptions::default()).unwrap();
        assert_eq!(report.designs.len(), 2);
        assert!(dir.join(ROOT_MENU_FILE).is_file());
        assert!(dir.join("MENU_01").join("MENU_01.MHV").is_file());
        assert!(dir.join("MENU_01").join("DES01_01.SHV").is_file());
        assert!(dir.join("MENU_01").join("DES01_02.SHV").is_file());
        assert!(dir.join("MENU_02").join("MENU_02.MHV").is_file());
        assert!(dir.join("MENU_03").join("MENU_03.MHV").is_file());
        assert!(dir.join("MENU_04").join("MENU_04.MHV").is_file());
        assert_eq!(report.designs[0].label, "A");
        assert_eq!(report.designs[1].label, "b");

        for design in report.designs {
            let bytes = fs::read(design.output).unwrap();
            validate_generated_shv(&bytes).unwrap();
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn export_disk_from_designs_respects_custom_order_and_labels() {
        let dir = temp_test_dir("custom_order");
        fs::create_dir_all(&dir).unwrap();

        let designs = vec![
            sample_disk_design(1, "SecondFirst"),
            sample_disk_design(2, "FirstSecond"),
        ];
        let options = DiskExportOptions {
            disk_title: "Custom Disk".to_owned(),
            menu_label: "Custom Menu".to_owned(),
            ..DiskExportOptions::default()
        };
        let report = export_disk_from_designs(&dir, &designs, &options).unwrap();
        assert_eq!(report.designs.len(), 2);
        assert_eq!(report.designs[0].slot, 1);
        assert_eq!(report.designs[0].label, "SecondFirst");
        assert_eq!(report.designs[1].slot, 2);
        assert_eq!(report.designs[1].label, "FirstSecond");

        let phv = fs::read(dir.join(ROOT_MENU_FILE)).unwrap();
        assert!(phv[0x5a..0x72].starts_with(b"Custom Disk"));
        let mhv = fs::read(dir.join("MENU_01").join("MENU_01.MHV")).unwrap();
        assert!(mhv[0x56..0x62].starts_with(b"Custom Menu"));
        assert_eq!(
            crate::shv::read_shv_name(&fs::read(dir.join("MENU_01").join("DES01_01.SHV")).unwrap())
                .unwrap(),
            "SecondFirst"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    fn temp_test_dir(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("designer1_disk_{name}_{nonce}"))
    }

    fn sample_json(name: &str) -> String {
        format!(
            r##"{{
  "threadlist": [{{ "color": "#df5bd7" }}],
  "extras": {{ "name": "{name}" }},
  "stitches": [
    [0.0, 0.0, "JUMP"],
    [0.0, 0.0, "STITCH"],
    [20.0, 0.0, "STITCH"],
    [20.0, 20.0, "STITCH"],
    [0.0, 20.0, "STITCH"],
    [0.0, 0.0, "STITCH"],
    [0.0, 0.0, "END"]
  ]
}}"##
        )
    }

    fn sample_disk_design(slot: u8, name: &str) -> DiskDesignInput {
        DiskDesignInput {
            slot,
            source: PathBuf::from(format!("{name}.json")),
            label: name.to_owned(),
            design: Design {
                name: name.to_owned(),
                threads: vec![crate::model::Thread::from_parts(
                    Some("#df5bd7".to_owned()),
                    None,
                    None,
                    None,
                )],
                points: vec![
                    crate::model::StitchPoint {
                        x: 0,
                        y: 0,
                        command: crate::model::StitchCommand::Jump,
                    },
                    crate::model::StitchPoint {
                        x: 0,
                        y: 0,
                        command: crate::model::StitchCommand::Stitch,
                    },
                    crate::model::StitchPoint {
                        x: 30,
                        y: 0,
                        command: crate::model::StitchCommand::Stitch,
                    },
                    crate::model::StitchPoint {
                        x: 30,
                        y: 30,
                        command: crate::model::StitchCommand::Stitch,
                    },
                    crate::model::StitchPoint {
                        x: 0,
                        y: 30,
                        command: crate::model::StitchCommand::Stitch,
                    },
                    crate::model::StitchPoint {
                        x: 0,
                        y: 0,
                        command: crate::model::StitchCommand::End,
                    },
                ],
            },
        }
    }
}
