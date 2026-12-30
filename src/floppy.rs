//! Safe floppy-drive selection, disk read, and verified file writes.
//!
//! Writes go through ordinary files on a drive letter. A target is accepted only
//! when it is a removable volume whose capacity is under 1.5 MB. The writer
//! replaces `MENU_SEL.PHV` and `MENU_01`..`MENU_04` and leaves every other file
//! untouched. Unformatted media is never formatted unless the caller asks.

use crate::disk::{
    DiskDesignInput, DiskExportOptions, MAX_DISK_DESIGNS, MAX_MENU_DESIGNS, MENU_COUNT,
    export_disk_from_designs,
};
use crate::inkstitch::LoadOptions;
use crate::model::Design;
use crate::shv::design_from_shv;
use crate::svg::load_design_source_file;
use anyhow::{Context, Result, bail};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Hard capacity ceiling for a writable floppy. USB sticks and hard drives are larger.
pub const MAX_FLOPPY_BYTES: u64 = 1_500_000;
/// Menu files alone use about 135 KB; keep a small cushion for FAT overhead.
pub const MENU_OVERHEAD_BYTES: u64 = 160 * 1024;
/// Real Viking disks can store this many designs in one menu.
pub const MACHINE_MENU_DESIGNS: usize = 36;

const ROOT_MENU_FILE: &str = "MENU_SEL.PHV";

/// Host volume as seen by the drive catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveVolume {
    pub letter: char,
    pub root: PathBuf,
    pub kind: DriveKind,
    pub total_bytes: Option<u64>,
    pub free_bytes: Option<u64>,
    /// True when the filesystem can be queried. False for empty, unformatted, or unreadable media.
    pub ready: bool,
    /// True only when the drive positively reports that media is present.
    pub media_present: bool,
    /// True only when the drive positively reports that no disk is inserted.
    pub media_absent: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriveKind {
    Removable,
    Fixed,
    Remote,
    CdRom,
    RamDisk,
    Unknown,
}

/// Lists volumes. Tests inject a fake catalog so safety rules do not need real hardware.
pub trait DriveCatalog: Send {
    fn list_volumes(&self) -> Result<Vec<DriveVolume>>;
}

/// Formats a drive letter. The GUI uses the Windows format dialog; tests record the request.
pub trait FormatPrompt {
    fn prompt_format(&self, letter: char) -> Result<FormatOutcome>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatOutcome {
    Formatted,
    Cancelled,
}

/// Filesystem used for write/verify. Production uses the real disk; tests use a temp folder.
pub trait FloppyStore {
    fn root(&self) -> &Path;
    fn exists(&self, relative: &Path) -> bool;
    fn read(&self, relative: &Path) -> Result<Vec<u8>>;
    fn write(&self, relative: &Path, bytes: &[u8]) -> Result<()>;
    fn remove_file(&self, relative: &Path) -> Result<()>;
    fn create_dir_all(&self, relative: &Path) -> Result<()>;
    fn list_dir(&self, relative: &Path) -> Result<Vec<PathBuf>>;
    fn flush(&self) -> Result<()>;
}

/// Why a volume cannot be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriveReject {
    NotRemovable,
    TooLarge { total_bytes: u64 },
    NotReady,
    CapacityUnknown,
}

impl DriveReject {
    pub fn message(&self) -> String {
        match self {
            Self::NotRemovable => {
                "That drive is not a floppy drive. Pick the floppy disk.".to_owned()
            }
            Self::TooLarge { total_bytes } => format!(
                "That drive is too big to be a floppy ({:.1} MB). USB sticks and hard drives are never written.",
                *total_bytes as f64 / 1_000_000.0
            ),
            Self::NotReady => "Put a floppy disk in the drive, then try again.".to_owned(),
            Self::CapacityUnknown => {
                "This drive could not be confirmed as a floppy. Nothing was written or formatted."
                    .to_owned()
            }
        }
    }
}

/// True only for a removable volume with a known capacity under 1.5 MB.
pub fn floppy_write_eligibility(volume: &DriveVolume) -> Result<(), DriveReject> {
    if volume.kind != DriveKind::Removable {
        return Err(DriveReject::NotRemovable);
    }
    if volume.media_absent || !volume.ready {
        return Err(DriveReject::NotReady);
    }
    match volume.total_bytes {
        Some(total) if total > 0 && total < MAX_FLOPPY_BYTES => Ok(()),
        Some(total) if total >= MAX_FLOPPY_BYTES => Err(DriveReject::TooLarge { total_bytes: total }),
        _ => Err(DriveReject::CapacityUnknown),
    }
}

pub fn eligible_floppy_drives(volumes: &[DriveVolume]) -> Vec<DriveVolume> {
    volumes
        .iter()
        .filter(|volume| floppy_write_eligibility(volume).is_ok())
        .cloned()
        .collect()
}

/// Removable volumes that are empty floppy drives, or positively identified as floppy-sized.
/// Unknown capacity is excluded so a card reader or locked USB stick is never treated as a floppy.
pub fn floppy_candidates(volumes: &[DriveVolume]) -> Vec<DriveVolume> {
    volumes
        .iter()
        .filter(|volume| volume.kind == DriveKind::Removable)
        .filter(|volume| {
            if volume.media_absent {
                return true;
            }
            volume.media_present
                && matches!(volume.total_bytes, Some(total) if total > 0 && total < MAX_FLOPPY_BYTES)
        })
        .cloned()
        .collect()
}

/// What the app should do before writing, including whether the format dialog is allowed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormatOffer {
    Allowed,
    InsertDisk,
    AlreadyFormatted,
    Refused(DriveReject),
}

/// Offer the Windows format dialog only for a removable, floppy-sized device with media present
/// and an unreadable or unformatted filesystem. Unknown capacity or device type fails closed.
pub fn floppy_format_offer(volume: &DriveVolume) -> FormatOffer {
    if volume.kind != DriveKind::Removable {
        return FormatOffer::Refused(DriveReject::NotRemovable);
    }
    if volume.media_absent {
        return FormatOffer::InsertDisk;
    }
    if !volume.media_present {
        return FormatOffer::Refused(DriveReject::CapacityUnknown);
    }
    match volume.total_bytes {
        Some(total) if total >= MAX_FLOPPY_BYTES => {
            FormatOffer::Refused(DriveReject::TooLarge { total_bytes: total })
        }
        Some(total) if total > 0 && total < MAX_FLOPPY_BYTES => {
            if volume.ready {
                FormatOffer::AlreadyFormatted
            } else {
                FormatOffer::Allowed
            }
        }
        _ => FormatOffer::Refused(DriveReject::CapacityUnknown),
    }
}

/// Re-read one drive from the catalog immediately before a format prompt.
pub fn recheck_format_offer(
    catalog: &dyn DriveCatalog,
    letter: char,
) -> Result<FormatOffer> {
    let volumes = catalog.list_volumes()?;
    let Some(volume) = volumes.into_iter().find(|volume| volume.letter == letter) else {
        return Ok(FormatOffer::InsertDisk);
    };
    Ok(floppy_format_offer(&volume))
}

#[derive(Debug, Clone)]
pub struct LoadedFloppyDesign {
    pub menu: u8,
    pub slot: u8,
    pub path: PathBuf,
    pub design: Design,
    pub label: String,
}

#[derive(Debug, Clone)]
pub struct FloppyReadResult {
    pub designs: Vec<LoadedFloppyDesign>,
    pub read_only: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ExistingDiskContents {
    pub has_designs: bool,
    pub design_count: usize,
    pub extra_files: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct WritePlan {
    pub files: Vec<(PathBuf, Vec<u8>)>,
    pub total_bytes: u64,
}

#[derive(Debug, Clone)]
pub enum WriteOutcome {
    Done,
    NeedsReplaceConfirm { existing: ExistingDiskContents },
    NeedsFormat,
    DoesNotFit { needed: u64, free: u64 },
}

/// Inspect a disk folder or drive root for Designer 1 menu files.
pub fn inspect_existing_disk(store: &dyn FloppyStore) -> Result<ExistingDiskContents> {
    let mut design_count = 0usize;
    let mut extra_files = Vec::new();
    if store.exists(Path::new(ROOT_MENU_FILE)) {
        // Root menu alone still counts as disk content the machine uses.
    }
    for entry in store.list_dir(Path::new(""))? {
        let name = file_name_upper(&entry);
        if name == ROOT_MENU_FILE || is_menu_dir_name(&name) {
            continue;
        }
        extra_files.push(entry);
    }
    for menu in 1..=MENU_COUNT as u8 {
        let dir = PathBuf::from(format!("MENU_{menu:02}"));
        if !store.exists(&dir) {
            continue;
        }
        for entry in store.list_dir(&dir)? {
            if parse_design_file_name(&file_name_upper(&entry)).is_some() {
                design_count += 1;
            } else if !is_menu_mhv_name(&file_name_upper(&entry), menu) {
                extra_files.push(dir.join(entry));
            }
        }
    }
    Ok(ExistingDiskContents {
        has_designs: design_count > 0 || store.exists(Path::new(ROOT_MENU_FILE)),
        design_count,
        extra_files,
    })
}

/// Load designs from `MENU_0X/DES0X_YY.SHV`. Never drops a design silently.
pub fn read_floppy_designs(store: &dyn FloppyStore) -> Result<FloppyReadResult> {
    let mut designs = Vec::new();
    let mut over_app_limit = false;
    let mut max_in_menu = 0usize;

    for menu in 1..=MENU_COUNT as u8 {
        let dir = PathBuf::from(format!("MENU_{menu:02}"));
        if !store.exists(&dir) {
            continue;
        }
        let mut menu_designs = Vec::new();
        for entry in store.list_dir(&dir)? {
            let name = file_name_upper(&entry);
            let Some((file_menu, slot)) = parse_design_file_name(&name) else {
                continue;
            };
            if file_menu != menu {
                continue;
            }
            let relative = dir.join(&entry);
            let bytes = store.read(&relative)?;
            let (design, _) = design_from_shv(&bytes)
                .with_context(|| format!("reading {}", relative.display()))?;
            let label = display_name(&design.name, &relative);
            menu_designs.push(LoadedFloppyDesign {
                menu,
                slot,
                path: relative,
                design,
                label,
            });
        }
        menu_designs.sort_by_key(|d| d.slot);
        max_in_menu = max_in_menu.max(menu_designs.len());
        if menu_designs.len() > MAX_MENU_DESIGNS
            || menu_designs.iter().any(|d| d.slot as usize > MAX_MENU_DESIGNS)
        {
            over_app_limit = true;
        }
        designs.extend(menu_designs);
    }

    if designs.len() > MAX_DISK_DESIGNS {
        over_app_limit = true;
    }

    let (read_only, reason) = if over_app_limit {
        (
            true,
            Some(format!(
                "This disk has more designs than this app can rewrite ({} designs, up to {max_in_menu} in one menu). The machine can hold 36 per menu; this app writes 6. The disk was opened so you can look, and nothing was dropped. Writing is turned off so no design is lost.",
                designs.len()
            )),
        )
    } else {
        (false, None)
    };

    Ok(FloppyReadResult {
        designs,
        read_only,
        reason,
    })
}

/// Build the Designer 1 menu files in memory from the current design list.
pub fn build_write_plan(designs: &[DiskDesignInput], title: &str) -> Result<WritePlan> {
    if designs.is_empty() {
        bail!("Add at least one design before writing the floppy.");
    }
    if designs.len() > MAX_DISK_DESIGNS {
        bail!(
            "A floppy holds at most {MAX_DISK_DESIGNS} designs. Remove some before writing."
        );
    }
    let temp = tempfile::tempdir().context("creating a temporary folder for the disk")?;
    let options = DiskExportOptions {
        disk_title: title.to_owned(),
        signature: crate::model::SignatureMode::Official,
        ..DiskExportOptions::default()
    };
    export_disk_from_designs(temp.path(), designs, &options)?;

    let mut files = Vec::new();
    let mut total_bytes = 0u64;
    collect_plan_file(temp.path(), Path::new(ROOT_MENU_FILE), &mut files, &mut total_bytes)?;
    for menu in 1..=MENU_COUNT as u8 {
        let dir = PathBuf::from(format!("MENU_{menu:02}"));
        for entry in fs::read_dir(temp.path().join(&dir))? {
            let entry = entry?;
            let relative = dir.join(entry.file_name());
            collect_plan_file(temp.path(), &relative, &mut files, &mut total_bytes)?;
        }
    }
    Ok(WritePlan { files, total_bytes })
}

fn collect_plan_file(
    root: &Path,
    relative: &Path,
    files: &mut Vec<(PathBuf, Vec<u8>)>,
    total_bytes: &mut u64,
) -> Result<()> {
    let bytes = fs::read(root.join(relative))
        .with_context(|| format!("reading generated {}", relative.display()))?;
    *total_bytes += bytes.len() as u64;
    files.push((relative.to_path_buf(), bytes));
    Ok(())
}

/// Write a prepared plan after safety checks. Never formats. Never deletes unrelated files.
pub fn write_plan_to_store(
    store: &dyn FloppyStore,
    volume: &DriveVolume,
    plan: &WritePlan,
    replace_confirmed: bool,
) -> Result<WriteOutcome> {
    floppy_write_eligibility(volume).map_err(|reject| anyhow::anyhow!(reject.message()))?;

    let existing = inspect_existing_disk(store)?;
    if existing.has_designs && !replace_confirmed {
        return Ok(WriteOutcome::NeedsReplaceConfirm { existing });
    }

    if let Some(free) = volume.free_bytes {
        let reclaim = existing_menu_bytes(store)?;
        if plan.total_bytes > free.saturating_add(reclaim) {
            return Ok(WriteOutcome::DoesNotFit {
                needed: plan.total_bytes,
                free: free.saturating_add(reclaim),
            });
        }
    } else if plan.total_bytes + MENU_OVERHEAD_BYTES > MAX_FLOPPY_BYTES {
        return Ok(WriteOutcome::DoesNotFit {
            needed: plan.total_bytes,
            free: MAX_FLOPPY_BYTES,
        });
    }

    replace_menu_files(store, plan)?;
    store.flush()?;
    verify_plan(store, plan)?;
    Ok(WriteOutcome::Done)
}

/// Bytes that a new write will replace, so a fullness estimate can subtract them.
pub fn replaceable_menu_bytes(root: &Path) -> u64 {
    existing_menu_bytes(&FsFloppyStore::new(root)).unwrap_or(0)
}

fn existing_menu_bytes(store: &dyn FloppyStore) -> Result<u64> {
    let mut total = 0u64;
    if store.exists(Path::new(ROOT_MENU_FILE)) {
        total += store.read(Path::new(ROOT_MENU_FILE))?.len() as u64;
    }
    for menu in 1..=MENU_COUNT as u8 {
        let dir = PathBuf::from(format!("MENU_{menu:02}"));
        if !store.exists(&dir) {
            continue;
        }
        for entry in store.list_dir(&dir)? {
            let name = file_name_upper(&entry);
            if parse_design_file_name(&name).is_some() || is_menu_mhv_name(&name, menu) {
                total += store.read(&dir.join(entry))?.len() as u64;
            }
        }
    }
    Ok(total)
}

fn replace_menu_files(store: &dyn FloppyStore, plan: &WritePlan) -> Result<()> {
    // Remove only previous menu design/MHV files so leftover slots cannot linger.
    // Unrelated files stay in place.
    if store.exists(Path::new(ROOT_MENU_FILE)) {
        store.remove_file(Path::new(ROOT_MENU_FILE))?;
    }
    for menu in 1..=MENU_COUNT as u8 {
        let dir = PathBuf::from(format!("MENU_{menu:02}"));
        store.create_dir_all(&dir)?;
        if store.exists(&dir) {
            for entry in store.list_dir(&dir)? {
                let name = file_name_upper(&entry);
                if parse_design_file_name(&name).is_some() || is_menu_mhv_name(&name, menu) {
                    store.remove_file(&dir.join(entry))?;
                }
            }
        }
    }
    for (relative, bytes) in &plan.files {
        if let Some(parent) = relative.parent()
            && !parent.as_os_str().is_empty()
        {
            store.create_dir_all(parent)?;
        }
        store.write(relative, bytes)?;
    }
    Ok(())
}

fn verify_plan(store: &dyn FloppyStore, plan: &WritePlan) -> Result<()> {
    for (relative, expected) in &plan.files {
        let actual = store
            .read(relative)
            .with_context(|| format!("reading back {}", relative.display()))?;
        if actual != *expected {
            bail!(
                "The floppy did not keep a correct copy of {}. Try writing again.",
                relative.display()
            );
        }
    }
    Ok(())
}

/// Copy the current menu files off a disk so they can be saved on the PC first.
pub fn backup_menu_files(store: &dyn FloppyStore, dest: &Path) -> Result<()> {
    fs::create_dir_all(dest)?;
    if store.exists(Path::new(ROOT_MENU_FILE)) {
        fs::write(dest.join(ROOT_MENU_FILE), store.read(Path::new(ROOT_MENU_FILE))?)?;
    }
    for menu in 1..=MENU_COUNT as u8 {
        let dir = PathBuf::from(format!("MENU_{menu:02}"));
        if !store.exists(&dir) {
            continue;
        }
        let dest_dir = dest.join(&dir);
        fs::create_dir_all(&dest_dir)?;
        for entry in store.list_dir(&dir)? {
            fs::write(dest_dir.join(&entry), store.read(&dir.join(&entry))?)?;
        }
    }
    Ok(())
}

pub fn load_design_for_writer(path: &Path) -> Result<Design> {
    let mut design = load_design_source_file(
        path,
        &LoadOptions {
            scale: 1.0,
            center: true,
            input_y_axis: crate::model::InputYAxis::Down,
        },
    )?;
    design.name = display_name(&design.name, path);
    Ok(design)
}

pub fn display_name(internal: &str, path: &Path) -> String {
    let trimmed = internal.trim();
    let raw = if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("untitled") {
        path.file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Design")
    } else {
        trimmed
    };
    friendly_design_label(&strip_design_extension(raw))
}

fn friendly_design_label(name: &str) -> String {
    if !(name.contains('-') || name.contains('_')) {
        return name.to_owned();
    }
    name.replace(['-', '_'], " ")
        .split_whitespace()
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn strip_design_extension(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    for ext in [
        ".dst", ".pes", ".hus", ".vip", ".vp3", ".jef", ".exp", ".shv", ".svg", ".json",
    ] {
        if lower.ends_with(ext) && name.len() > ext.len() {
            return name[..name.len() - ext.len()].trim().to_owned();
        }
    }
    name.to_owned()
}

pub fn fits_designer_hoop(design: &Design) -> bool {
    design.preflight().fits_large_150x240
}

pub fn rotate_to_fit_hoop(design: &Design) -> Result<Option<Design>> {
    let preflight = design.preflight();
    if preflight.fits_large_150x240 {
        return Ok(None);
    }
    if preflight.fits_rotated_90_hoop.as_deref() != Some("150x240") {
        return Ok(None);
    }
    let (rotated, _) = crate::transform::apply_design_transform(
        design,
        &crate::transform::DesignTransform {
            rotate_deg: 90.0,
            recenter: true,
            ..crate::transform::DesignTransform::default()
        },
    )?;
    Ok(Some(rotated))
}

pub fn parse_design_file_name(name: &str) -> Option<(u8, u8)> {
    let upper = name.to_ascii_uppercase();
    let stem = upper.strip_suffix(".SHV")?;
    let rest = stem.strip_prefix("DES")?;
    let (menu, slot) = rest.split_once('_')?;
    let menu = menu.parse().ok()?;
    let slot = slot.parse().ok()?;
    if (1..=MENU_COUNT as u8).contains(&menu) && (1..=MACHINE_MENU_DESIGNS as u8).contains(&slot) {
        Some((menu, slot))
    } else {
        None
    }
}

fn is_menu_dir_name(name: &str) -> bool {
    matches!(name, "MENU_01" | "MENU_02" | "MENU_03" | "MENU_04")
}

fn is_menu_mhv_name(name: &str, menu: u8) -> bool {
    name == format!("MENU_{menu:02}.MHV")
}

fn file_name_upper(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_uppercase()
}

/// Real directory-backed store used for a drive letter or a test folder.
pub struct FsFloppyStore {
    root: PathBuf,
}

impl FsFloppyStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
}

impl FloppyStore for FsFloppyStore {
    fn root(&self) -> &Path {
        &self.root
    }

    fn exists(&self, relative: &Path) -> bool {
        self.root.join(relative).exists()
    }

    fn read(&self, relative: &Path) -> Result<Vec<u8>> {
        let path = self.root.join(relative);
        fs::read(&path).with_context(|| format!("reading {}", path.display()))
    }

    fn write(&self, relative: &Path, bytes: &[u8]) -> Result<()> {
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = File::create(&path).with_context(|| format!("writing {}", path.display()))?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    }

    fn remove_file(&self, relative: &Path) -> Result<()> {
        let path = self.root.join(relative);
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err).with_context(|| format!("removing {}", path.display())),
        }
    }

    fn create_dir_all(&self, relative: &Path) -> Result<()> {
        fs::create_dir_all(self.root.join(relative))?;
        Ok(())
    }

    fn list_dir(&self, relative: &Path) -> Result<Vec<PathBuf>> {
        let path = if relative.as_os_str().is_empty() {
            self.root.clone()
        } else {
            self.root.join(relative)
        };
        if !path.exists() {
            return Ok(Vec::new());
        }
        let mut names = Vec::new();
        for entry in fs::read_dir(&path)? {
            names.push(PathBuf::from(entry?.file_name()));
        }
        names.sort();
        Ok(names)
    }

    fn flush(&self) -> Result<()> {
        // Individual writes already call sync_all. Re-open the root on Windows if present.
        let marker = self.root.join(ROOT_MENU_FILE);
        if marker.exists() {
            // Windows rejects FlushFileBuffers on a read-only handle.
            let file = fs::OpenOptions::new().write(true).open(&marker)?;
            file.sync_all()?;
        }
        Ok(())
    }
}

/// Live Windows/host drive listing.
pub struct SystemDriveCatalog;

impl DriveCatalog for SystemDriveCatalog {
    fn list_volumes(&self) -> Result<Vec<DriveVolume>> {
        list_system_volumes()
    }
}

pub struct SystemFormatPrompt;

impl FormatPrompt for SystemFormatPrompt {
    fn prompt_format(&self, letter: char) -> Result<FormatOutcome> {
        prompt_system_format(letter)
    }
}

#[cfg(windows)]
fn list_system_volumes() -> Result<Vec<DriveVolume>> {
    use windows_sys::Win32::Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives,
    };

    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;
    const DRIVE_REMOTE: u32 = 4;
    const DRIVE_CDROM: u32 = 5;
    const DRIVE_RAMDISK: u32 = 6;

    let mask = unsafe { GetLogicalDrives() };
    let mut volumes = Vec::new();
    for i in 0..26 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i) as char;
        let root = format!("{letter}:\\");
        let wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
        let kind = match unsafe { GetDriveTypeW(wide.as_ptr()) } {
            DRIVE_REMOVABLE => DriveKind::Removable,
            DRIVE_FIXED => DriveKind::Fixed,
            DRIVE_REMOTE => DriveKind::Remote,
            DRIVE_CDROM => DriveKind::CdRom,
            DRIVE_RAMDISK => DriveKind::RamDisk,
            _ => DriveKind::Unknown,
        };
        let mut free_available = 0u64;
        let mut total = 0u64;
        let mut free = 0u64;
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free_available,
                &mut total,
                &mut free,
            )
        };
        let fs_error = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        let (ready, media_present, media_absent, total_bytes, free_bytes) = if ok != 0 {
            (true, true, false, Some(total), Some(free))
        } else {
            let probe = probe_drive_geometry(letter);
            if let Some(capacity) = probe.capacity {
                (false, true, false, Some(capacity), None)
            } else if probe.media_absent || is_no_media_error(fs_error) {
                (false, false, true, None, None)
            } else {
                (false, false, false, None, None)
            }
        };
        volumes.push(DriveVolume {
            letter,
            root: PathBuf::from(root),
            kind,
            total_bytes,
            free_bytes,
            ready,
            media_present,
            media_absent,
        });
    }
    Ok(volumes)
}

#[cfg(windows)]
struct GeometryProbe {
    capacity: Option<u64>,
    media_absent: bool,
}

/// Identify media with a zero-access handle and drive geometry. A standard user can do this;
/// opening `\\.\X:` for read, or `IOCTL_DISK_GET_LENGTH_INFO`, often fails with access denied.
#[cfg(windows)]
fn probe_drive_geometry(letter: char) -> GeometryProbe {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::{DISK_GEOMETRY, IOCTL_DISK_GET_DRIVE_GEOMETRY};

    let path = format!("\\\\.\\{letter}:");
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return GeometryProbe {
            capacity: None,
            media_absent: is_no_media_error(unsafe { GetLastError() }),
        };
    }

    let mut geometry = DISK_GEOMETRY {
        Cylinders: 0,
        MediaType: 0,
        TracksPerCylinder: 0,
        SectorsPerTrack: 0,
        BytesPerSector: 0,
    };
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_DISK_GET_DRIVE_GEOMETRY,
            std::ptr::null(),
            0,
            (&mut geometry as *mut DISK_GEOMETRY).cast(),
            std::mem::size_of::<DISK_GEOMETRY>() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    let error = unsafe { GetLastError() };
    unsafe {
        CloseHandle(handle);
    }
    if ok == 0 {
        return GeometryProbe {
            capacity: None,
            media_absent: is_no_media_error(error),
        };
    }
    GeometryProbe {
        capacity: geometry_capacity(&geometry),
        media_absent: false,
    }
}

#[cfg(windows)]
fn geometry_capacity(geometry: &windows_sys::Win32::System::Ioctl::DISK_GEOMETRY) -> Option<u64> {
    let cylinders = u64::try_from(geometry.Cylinders).ok()?;
    let capacity = cylinders
        .checked_mul(u64::from(geometry.TracksPerCylinder))?
        .checked_mul(u64::from(geometry.SectorsPerTrack))?
        .checked_mul(u64::from(geometry.BytesPerSector))?;
    (capacity > 0).then_some(capacity)
}

#[cfg(windows)]
fn is_no_media_error(error: u32) -> bool {
    const ERROR_NOT_READY: u32 = 21;
    const ERROR_NO_MEDIA_IN_DRIVE: u32 = 1112;
    error == ERROR_NOT_READY || error == ERROR_NO_MEDIA_IN_DRIVE
}

#[cfg(windows)]
fn prompt_system_format(letter: char) -> Result<FormatOutcome> {
    use windows_sys::Win32::UI::Shell::SHFormatDrive;

    let drive_index = (letter.to_ascii_uppercase() as u32).saturating_sub(u32::from(b'A'));
    // SHFMT_ID_DEFAULT = 0xFFFF, SHFMT_OPT_FULL = 0? Use default options so Windows shows its dialog.
    const SHFMT_ID_DEFAULT: u32 = 0xFFFF;
    const SHFMT_ERROR: u32 = 0xFFFFFFFF;
    const SHFMT_CANCEL: u32 = 0xFFFFFFFE;
    const SHFMT_NOFORMAT: u32 = 0xFFFFFFFD;
    let result = unsafe { SHFormatDrive(std::ptr::null_mut(), drive_index, SHFMT_ID_DEFAULT, 0) };
    match result {
        SHFMT_ERROR => bail!("Windows could not format drive {letter}:"),
        SHFMT_CANCEL | SHFMT_NOFORMAT => Ok(FormatOutcome::Cancelled),
        _ => Ok(FormatOutcome::Formatted),
    }
}

#[cfg(not(windows))]
fn list_system_volumes() -> Result<Vec<DriveVolume>> {
    Ok(Vec::new())
}

#[cfg(not(windows))]
fn prompt_system_format(_letter: char) -> Result<FormatOutcome> {
    bail!("Formatting a floppy is available on Windows.");
}

/// Guard used by the GUI before any write: refuse unsafe volumes even if a drive letter was typed.
pub fn assert_safe_write_target(volume: &DriveVolume) -> Result<()> {
    floppy_write_eligibility(volume).map_err(|reject| anyhow::anyhow!(reject.message()))
}

/// Letter shown for the pretend floppy. Real drive letters are never used in test mode.
pub const TEST_FLOPPY_LETTER: char = 'T';
/// Standard 1.44 MB floppy size reported by the pretend drive.
pub const TEST_FLOPPY_BYTES: u64 = 1_457_664;

/// Simulated disk state for `--test-floppy`. Real hardware is never opened in this mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestDiskState {
    Ready,
    Empty,
    Full,
    OverLimit,
    Unformatted,
}

impl TestDiskState {
    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "ready" | "formatted" => Ok(Self::Ready),
            "empty" => Ok(Self::Empty),
            "full" => Ok(Self::Full),
            "over-limit" | "overlimit" => Ok(Self::OverLimit),
            "unformatted" => Ok(Self::Unformatted),
            other => bail!(
                "Unknown test disk state {other:?}. Use ready, empty, full, over-limit, or unformatted."
            ),
        }
    }
}

/// Parsed floppy-writer command line. Test mode stays off unless `--test-floppy` is present.
#[derive(Debug, Clone, PartialEq)]
pub struct LaunchOptions {
    pub test_floppy: Option<PathBuf>,
    pub test_disk: TestDiskState,
    pub paths: Vec<PathBuf>,
    pub help: bool,
    /// Optional UI scale for checking the screens at 125% or 150%.
    pub zoom: Option<f32>,
    /// Optional window size, as WIDTHxHEIGHT, for checking small laptop screens.
    pub window_size: Option<(f32, f32)>,
}

pub fn parse_floppy_writer_args<I, S>(args: I) -> Result<LaunchOptions>
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    let mut test_floppy = None;
    let mut test_disk = TestDiskState::Ready;
    let mut saw_test_disk = false;
    let mut paths = Vec::new();
    let mut help = false;
    let mut zoom = None;
    let mut window_size = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let text = arg.as_ref().to_string_lossy();
        match text.as_ref() {
            "-h" | "--help" => help = true,
            "--size" => {
                let Some(value) = args.next() else {
                    bail!("--size needs WIDTHxHEIGHT, such as 1280x720.");
                };
                let text = value.as_ref().to_string_lossy();
                let Some((width, height)) = text.split_once(['x', 'X']) else {
                    bail!("--size needs WIDTHxHEIGHT, such as 1280x720.");
                };
                let width: f32 = width
                    .parse()
                    .map_err(|_| anyhow::anyhow!("--size needs WIDTHxHEIGHT, such as 1280x720."))?;
                let height: f32 = height
                    .parse()
                    .map_err(|_| anyhow::anyhow!("--size needs WIDTHxHEIGHT, such as 1280x720."))?;
                if width < 640.0 || height < 480.0 {
                    bail!("--size must be at least 640x480.");
                }
                window_size = Some((width, height));
            }
            "--zoom" => {
                let Some(value) = args.next() else {
                    bail!("--zoom needs a number such as 1.25 or 1.5.");
                };
                let parsed: f32 = value
                    .as_ref()
                    .to_string_lossy()
                    .parse()
                    .map_err(|_| anyhow::anyhow!("--zoom needs a number such as 1.25 or 1.5."))?;
                if !(1.0..=2.0).contains(&parsed) {
                    bail!("--zoom must be between 1.0 and 2.0.");
                }
                zoom = Some(parsed);
            }
            "--test-floppy" => {
                let Some(folder) = args.next() else {
                    bail!("--test-floppy needs a folder path.");
                };
                test_floppy = Some(PathBuf::from(folder.as_ref()));
            }
            "--test-disk" => {
                let Some(state) = args.next() else {
                    bail!("--test-disk needs ready, empty, full, over-limit, or unformatted.");
                };
                test_disk = TestDiskState::parse(&state.as_ref().to_string_lossy())?;
                saw_test_disk = true;
            }
            other if other.starts_with('-') => {
                bail!("Unknown option {other}. Test mode starts only with --test-floppy.");
            }
            _ => paths.push(PathBuf::from(arg.as_ref())),
        }
    }
    if saw_test_disk && test_floppy.is_none() {
        bail!("--test-disk works only together with --test-floppy.");
    }
    Ok(LaunchOptions {
        test_floppy,
        test_disk,
        paths,
        help,
        zoom,
        window_size,
    })
}

pub fn floppy_writer_help() -> &'static str {
    "Designer 1 Floppy Writer\n\
     \n\
     floppy-writer [design files...]\n\
     floppy-writer --test-floppy FOLDER [--test-disk ready|empty|full|over-limit|unformatted] [design files...]\n\
     \n\
     Test mode is off unless --test-floppy is given. The folder is a pretend floppy.\n\
     Real drives are not used, and the real floppy safety checks stay in place for normal use.\n"
}

/// Test mode may write only inside a chosen folder, never to a drive root.
pub fn assert_test_floppy_folder(path: &Path) -> Result<PathBuf> {
    if path.as_os_str().is_empty() {
        bail!("Choose a folder for the pretend floppy.");
    }
    fs::create_dir_all(path).with_context(|| format!("creating {}", path.display()))?;
    let canon = fs::canonicalize(path).with_context(|| format!("opening {}", path.display()))?;
    if canon.parent().is_none() {
        bail!("Test mode needs a folder, not a whole drive.");
    }
    Ok(canon)
}

/// Shared pretend-floppy state used by the test catalog and the test format prompt.
pub struct TestFloppySession {
    pub folder: PathBuf,
    state: std::sync::Mutex<TestDiskState>,
}

impl TestFloppySession {
    pub fn prepare(folder: impl Into<PathBuf>, state: TestDiskState) -> Result<std::sync::Arc<Self>> {
        let folder = assert_test_floppy_folder(&folder.into())?;
        if state == TestDiskState::OverLimit {
            seed_over_limit_disk(&folder)?;
        }
        Ok(std::sync::Arc::new(Self {
            folder,
            state: std::sync::Mutex::new(state),
        }))
    }

    pub fn state(&self) -> TestDiskState {
        *self.state.lock().unwrap_or_else(|err| err.into_inner())
    }

    pub fn mark_formatted(&self) -> Result<()> {
        fs::create_dir_all(&self.folder)?;
        *self.state.lock().unwrap_or_else(|err| err.into_inner()) = TestDiskState::Ready;
        Ok(())
    }
}

/// Catalog that exposes one pretend floppy and never lists real drives.
pub struct TestDriveCatalog {
    session: std::sync::Arc<TestFloppySession>,
}

impl TestDriveCatalog {
    pub fn new(session: std::sync::Arc<TestFloppySession>) -> Self {
        Self { session }
    }
}

impl DriveCatalog for TestDriveCatalog {
    fn list_volumes(&self) -> Result<Vec<DriveVolume>> {
        Ok(vec![test_volume(&self.session)])
    }
}

/// Format prompt that marks the pretend disk ready. It never opens a real drive.
pub struct TestFormatPrompt {
    session: std::sync::Arc<TestFloppySession>,
}

impl TestFormatPrompt {
    pub fn new(session: std::sync::Arc<TestFloppySession>) -> Self {
        Self { session }
    }
}

impl FormatPrompt for TestFormatPrompt {
    fn prompt_format(&self, letter: char) -> Result<FormatOutcome> {
        if letter != TEST_FLOPPY_LETTER {
            bail!("Test mode can format only the pretend floppy.");
        }
        self.session.mark_formatted()?;
        Ok(FormatOutcome::Formatted)
    }
}

fn test_volume(session: &TestFloppySession) -> DriveVolume {
    let state = session.state();
    match state {
        TestDiskState::Empty => DriveVolume {
            letter: TEST_FLOPPY_LETTER,
            root: session.folder.clone(),
            kind: DriveKind::Removable,
            total_bytes: None,
            free_bytes: None,
            ready: false,
            media_present: false,
            media_absent: true,
        },
        TestDiskState::Unformatted => DriveVolume {
            letter: TEST_FLOPPY_LETTER,
            root: session.folder.clone(),
            kind: DriveKind::Removable,
            total_bytes: Some(TEST_FLOPPY_BYTES),
            free_bytes: None,
            ready: false,
            media_present: true,
            media_absent: false,
        },
        TestDiskState::Full => DriveVolume {
            letter: TEST_FLOPPY_LETTER,
            root: session.folder.clone(),
            kind: DriveKind::Removable,
            total_bytes: Some(TEST_FLOPPY_BYTES),
            free_bytes: Some(512),
            ready: true,
            media_present: true,
            media_absent: false,
        },
        TestDiskState::Ready | TestDiskState::OverLimit => {
            let used = folder_bytes(&session.folder);
            DriveVolume {
                letter: TEST_FLOPPY_LETTER,
                root: session.folder.clone(),
                kind: DriveKind::Removable,
                total_bytes: Some(TEST_FLOPPY_BYTES),
                free_bytes: Some(TEST_FLOPPY_BYTES.saturating_sub(used)),
                ready: true,
                media_present: true,
                media_absent: false,
            }
        }
    }
}

fn folder_bytes(path: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    for entry in entries.flatten() {
        let child = entry.path();
        if child.is_dir() {
            total = total.saturating_add(folder_bytes(&child));
        } else if let Ok(meta) = entry.metadata() {
            total = total.saturating_add(meta.len());
        }
    }
    total
}

fn seed_over_limit_disk(folder: &Path) -> Result<()> {
    let design = Design {
        name: "Test".to_owned(),
        threads: vec![crate::model::Thread::from_parts(
            Some("#0e5fbb".to_owned()),
            Some("Blue".to_owned()),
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
                x: 400,
                y: 0,
                command: crate::model::StitchCommand::Stitch,
            },
            crate::model::StitchPoint {
                x: 400,
                y: 400,
                command: crate::model::StitchCommand::Stitch,
            },
            crate::model::StitchPoint {
                x: 0,
                y: 400,
                command: crate::model::StitchCommand::Stitch,
            },
            crate::model::StitchPoint {
                x: 0,
                y: 0,
                command: crate::model::StitchCommand::Stitch,
            },
        ],
    };
    let mut points = design.points;
    let mut y = 40;
    while y < 400 {
        points.push(crate::model::StitchPoint {
            x: 0,
            y,
            command: crate::model::StitchCommand::Stitch,
        });
        points.push(crate::model::StitchPoint {
            x: 400,
            y,
            command: crate::model::StitchCommand::Stitch,
        });
        y += 40;
    }
    points.push(crate::model::StitchPoint {
        x: 400,
        y: 400,
        command: crate::model::StitchCommand::End,
    });
    let design = Design { points, ..design };
    let menu = folder.join("MENU_01");
    fs::create_dir_all(&menu)?;
    for slot in 1..=7u8 {
        let mut named = design.clone();
        named.name = format!("Square {slot}");
        let bytes = crate::shv::build_shv(&named, &crate::shv::ShvOptions::default())?;
        fs::write(menu.join(format!("DES01_{slot:02}.SHV")), &bytes)?;
    }
    Ok(())
}

/// Turn a technical error into a short sentence the owner can act on.
pub fn friendly_error(err: &anyhow::Error) -> String {
    let text = format!("{err:#}");
    let lower = text.to_ascii_lowercase();
    if lower.contains("access is denied") || lower.contains("permission denied") {
        return "The disk could not be opened. Close any other program using it and try again.".to_owned();
    }
    if lower.contains("not ready") || lower.contains("no disk") || lower.contains("there is no disk") {
        return "Put a floppy disk in the drive, then try again.".to_owned();
    }
    if lower.contains("disk full") || lower.contains("not enough space") || lower.contains("no space") {
        return "The disk does not have enough free space. Remove a design and try again.".to_owned();
    }
    if lower.contains("being used by another process") {
        return "The disk is busy. Close other programs and try again.".to_owned();
    }
    text.lines()
        .next()
        .unwrap_or("Something went wrong. Nothing was written.")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::DiskDesignInput;
    use crate::model::{StitchCommand, StitchPoint, Thread};

    struct FakeCatalog {
        volumes: Vec<DriveVolume>,
    }

    impl DriveCatalog for FakeCatalog {
        fn list_volumes(&self) -> Result<Vec<DriveVolume>> {
            Ok(self.volumes.clone())
        }
    }

    fn volume(letter: char, kind: DriveKind, total: Option<u64>, ready: bool) -> DriveVolume {
        DriveVolume {
            letter,
            root: PathBuf::from(format!("{letter}:\\")),
            kind,
            total_bytes: total,
            free_bytes: total,
            ready,
            media_present: ready || total.is_some(),
            media_absent: !ready && total.is_none(),
        }
    }

    fn unknown_removable(letter: char) -> DriveVolume {
        DriveVolume {
            letter,
            root: PathBuf::from(format!("{letter}:\\")),
            kind: DriveKind::Removable,
            total_bytes: None,
            free_bytes: None,
            ready: false,
            media_present: false,
            media_absent: false,
        }
    }

    fn sample_design(name: &str) -> Design {
        Design {
            name: name.to_owned(),
            threads: vec![Thread::from_parts(
                Some("#0e5fbb".to_owned()),
                Some("Blue".to_owned()),
                None,
                None,
            )],
            points: vec![
                StitchPoint {
                    x: 0,
                    y: 0,
                    command: StitchCommand::Jump,
                },
                StitchPoint {
                    x: 40,
                    y: 0,
                    command: StitchCommand::Stitch,
                },
                StitchPoint {
                    x: 40,
                    y: 80,
                    command: StitchCommand::Stitch,
                },
                StitchPoint {
                    x: 0,
                    y: 80,
                    command: StitchCommand::Stitch,
                },
                StitchPoint {
                    x: 0,
                    y: 80,
                    command: StitchCommand::End,
                },
            ],
        }
    }

    fn disk_inputs(count: usize) -> Vec<DiskDesignInput> {
        (1..=count)
            .map(|slot| DiskDesignInput {
                slot: slot as u8,
                source: PathBuf::from(format!("design{slot}.dst")),
                label: format!("D{slot}"),
                design: sample_design(&format!("D{slot}")),
            })
            .collect()
    }

    #[test]
    fn never_selects_fixed_or_large_removable_drives() {
        let catalog = FakeCatalog {
            volumes: vec![
                volume('C', DriveKind::Fixed, Some(500_000_000_000), true),
                volume('E', DriveKind::Removable, Some(16_000_000_000), true),
                volume('A', DriveKind::Removable, Some(1_457_664), true),
                volume('B', DriveKind::Removable, Some(1_457_664), false),
            ],
        };
        let listed = catalog.list_volumes().unwrap();
        let eligible = eligible_floppy_drives(&listed);
        assert_eq!(eligible.len(), 1);
        assert_eq!(eligible[0].letter, 'A');
        assert!(matches!(
            floppy_write_eligibility(&listed[0]),
            Err(DriveReject::NotRemovable)
        ));
        assert!(matches!(
            floppy_write_eligibility(&listed[1]),
            Err(DriveReject::TooLarge { .. })
        ));
    }

    #[test]
    fn write_refuses_usb_stick_and_hard_drive() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsFloppyStore::new(dir.path());
        let plan = build_write_plan(&disk_inputs(1), "Test").unwrap();
        let usb = volume('E', DriveKind::Removable, Some(8_000_000_000), true);
        let err = write_plan_to_store(&store, &usb, &plan, true).unwrap_err();
        assert!(err.to_string().contains("too big"));
        let disk = volume('C', DriveKind::Fixed, Some(1_457_664), true);
        let err = write_plan_to_store(&store, &disk, &plan, true).unwrap_err();
        assert!(err.to_string().contains("not a floppy"));
        assert!(!dir.path().join(ROOT_MENU_FILE).exists());
    }

    #[test]
    fn write_never_deletes_unrelated_files() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("NOTES.TXT"), b"keep me").unwrap();
        fs::create_dir_all(dir.path().join("MENU_01")).unwrap();
        fs::write(dir.path().join("MENU_01").join("PHOTO.JPG"), b"photo").unwrap();
        let store = FsFloppyStore::new(dir.path());
        let plan = build_write_plan(&disk_inputs(2), "Test").unwrap();
        let floppy = volume('A', DriveKind::Removable, Some(1_457_664), true);
        let outcome = write_plan_to_store(&store, &floppy, &plan, true).unwrap();
        assert!(matches!(outcome, WriteOutcome::Done));
        assert_eq!(fs::read(dir.path().join("NOTES.TXT")).unwrap(), b"keep me");
        assert_eq!(
            fs::read(dir.path().join("MENU_01").join("PHOTO.JPG")).unwrap(),
            b"photo"
        );
        assert!(dir.path().join(ROOT_MENU_FILE).exists());
    }

    #[test]
    fn existing_designs_require_confirmation_before_replace() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsFloppyStore::new(dir.path());
        let plan = build_write_plan(&disk_inputs(1), "Test").unwrap();
        let floppy = volume('A', DriveKind::Removable, Some(1_457_664), true);
        write_plan_to_store(&store, &floppy, &plan, true).unwrap();
        let outcome = write_plan_to_store(&store, &floppy, &plan, false).unwrap();
        assert!(matches!(outcome, WriteOutcome::NeedsReplaceConfirm { .. }));
    }

    #[test]
    fn read_keeps_every_design_and_goes_read_only_when_over_limit() {
        let dir = tempfile::tempdir().unwrap();
        let store = FsFloppyStore::new(dir.path());
        let floppy = volume('A', DriveKind::Removable, Some(1_457_664), true);
        let plan = build_write_plan(&disk_inputs(7), "Test").unwrap();
        write_plan_to_store(&store, &floppy, &plan, true).unwrap();

        // Add an extra machine-style slot the writer itself would not create.
        let extra = dir.path().join("MENU_01").join("DES01_07.SHV");
        fs::copy(dir.path().join("MENU_01").join("DES01_01.SHV"), &extra).unwrap();

        let loaded = read_floppy_designs(&store).unwrap();
        assert_eq!(loaded.designs.len(), 8);
        assert!(loaded.read_only);
        assert!(loaded.reason.unwrap().contains("nothing was dropped"));
    }

    #[test]
    fn untitled_and_blank_names_use_the_file_name() {
        assert_eq!(
            display_name("Untitled", Path::new("Rose.pes")),
            "Rose"
        );
        assert_eq!(display_name("  ", Path::new("Leaf.hus")), "Leaf");
        assert_eq!(display_name("Star", Path::new("ignored.dst")), "Star");
        assert_eq!(display_name("Rose.pes", Path::new("ignored.dst")), "Rose");
        assert_eq!(display_name("Untitled", Path::new("Heart.dst")), "Heart");
        assert_eq!(
            display_name("Untitled", Path::new("wide-banner.pes")),
            "Wide Banner"
        );
    }

    #[test]
    fn parse_menu_slot_from_machine_file_names() {
        assert_eq!(parse_design_file_name("DES01_01.SHV"), Some((1, 1)));
        assert_eq!(parse_design_file_name("des02_06.shv"), Some((2, 6)));
        assert_eq!(parse_design_file_name("DES01_36.SHV"), Some((1, 36)));
        assert_eq!(parse_design_file_name("MENU_01.MHV"), None);
    }

    #[test]
    fn unknown_capacity_is_not_a_floppy_candidate_and_cannot_be_formatted() {
        let unknown = unknown_removable('E');
        assert!(floppy_candidates(&[unknown.clone()]).is_empty());
        assert_eq!(
            floppy_format_offer(&unknown),
            FormatOffer::Refused(DriveReject::CapacityUnknown)
        );
    }

    #[test]
    fn empty_drive_asks_for_a_disk_and_does_not_offer_format() {
        let empty = volume('A', DriveKind::Removable, None, false);
        assert_eq!(floppy_candidates(&[empty.clone()]).len(), 1);
        assert_eq!(floppy_format_offer(&empty), FormatOffer::InsertDisk);
        assert!(matches!(
            floppy_write_eligibility(&empty),
            Err(DriveReject::NotReady)
        ));
    }

    #[test]
    fn unformatted_floppy_sized_media_may_be_formatted() {
        let floppy = volume('A', DriveKind::Removable, Some(1_457_664), false);
        assert_eq!(floppy_format_offer(&floppy), FormatOffer::Allowed);
    }

    #[test]
    fn large_or_unknown_drives_are_refused_for_format() {
        let usb = volume('E', DriveKind::Removable, Some(16_000_000_000), false);
        assert!(floppy_candidates(&[usb.clone()]).is_empty());
        assert!(matches!(
            floppy_format_offer(&usb),
            FormatOffer::Refused(DriveReject::TooLarge { .. })
        ));
        let disk = volume('C', DriveKind::Fixed, Some(1_457_664), false);
        assert_eq!(
            floppy_format_offer(&disk),
            FormatOffer::Refused(DriveReject::NotRemovable)
        );
    }

    #[test]
    fn format_offer_is_rechecked_from_the_catalog() {
        let catalog = FakeCatalog {
            volumes: vec![unknown_removable('E')],
        };
        assert_eq!(
            recheck_format_offer(&catalog, 'E').unwrap(),
            FormatOffer::Refused(DriveReject::CapacityUnknown)
        );
        let empty = FakeCatalog {
            volumes: vec![volume('A', DriveKind::Removable, None, false)],
        };
        assert_eq!(
            recheck_format_offer(&empty, 'A').unwrap(),
            FormatOffer::InsertDisk
        );
    }

    #[cfg(windows)]
    #[test]
    fn drive_geometry_is_readable_with_a_zero_access_handle() {
        let probe = probe_drive_geometry('C');
        assert!(
            probe.capacity.is_some_and(|bytes| bytes > MAX_FLOPPY_BYTES),
            "drive geometry should identify a non-floppy disk without a read handle"
        );
    }

    #[test]
    fn test_mode_stays_off_unless_the_flag_is_present() {
        let parsed = parse_floppy_writer_args(["rose.pes", "leaf.dst"]).unwrap();
        assert!(parsed.test_floppy.is_none());
        assert_eq!(parsed.paths.len(), 2);
        assert!(parsed.zoom.is_none());
        let zoomed = parse_floppy_writer_args(["--zoom", "1.5", "rose.pes"]).unwrap();
        assert_eq!(zoomed.zoom, Some(1.5));
        let err = parse_floppy_writer_args(["--test-disk", "empty"]).unwrap_err();
        assert!(err.to_string().contains("--test-floppy"));
    }

    #[test]
    fn test_catalog_never_lists_a_real_drive_and_can_simulate_disk_states() {
        let dir = tempfile::tempdir().unwrap();
        let ready = TestFloppySession::prepare(dir.path().join("ready"), TestDiskState::Ready).unwrap();
        let catalog = TestDriveCatalog::new(ready);
        let volumes = catalog.list_volumes().unwrap();
        assert_eq!(volumes.len(), 1);
        assert_eq!(volumes[0].letter, TEST_FLOPPY_LETTER);
        assert!(floppy_write_eligibility(&volumes[0]).is_ok());

        let empty = TestFloppySession::prepare(dir.path().join("empty"), TestDiskState::Empty).unwrap();
        let empty_volume = TestDriveCatalog::new(empty).list_volumes().unwrap().remove(0);
        assert_eq!(floppy_format_offer(&empty_volume), FormatOffer::InsertDisk);

        let full = TestFloppySession::prepare(dir.path().join("full"), TestDiskState::Full).unwrap();
        let full_volume = TestDriveCatalog::new(full).list_volumes().unwrap().remove(0);
        assert_eq!(full_volume.free_bytes, Some(512));
        assert!(floppy_write_eligibility(&full_volume).is_ok());

        let unformatted =
            TestFloppySession::prepare(dir.path().join("raw"), TestDiskState::Unformatted).unwrap();
        let raw = TestDriveCatalog::new(std::sync::Arc::clone(&unformatted))
            .list_volumes()
            .unwrap()
            .remove(0);
        assert_eq!(floppy_format_offer(&raw), FormatOffer::Allowed);
        TestFormatPrompt::new(unformatted)
            .prompt_format(TEST_FLOPPY_LETTER)
            .unwrap();
    }

    #[test]
    fn test_mode_refuses_a_drive_root() {
        #[cfg(windows)]
        let root = PathBuf::from("C:\\");
        #[cfg(not(windows))]
        let root = PathBuf::from("/");
        let err = assert_test_floppy_folder(&root).unwrap_err();
        assert!(err.to_string().contains("whole drive"));
    }

    #[test]
    fn over_limit_test_disk_opens_read_only_and_keeps_every_design() {
        let dir = tempfile::tempdir().unwrap();
        let session =
            TestFloppySession::prepare(dir.path().join("over"), TestDiskState::OverLimit).unwrap();
        let store = FsFloppyStore::new(&session.folder);
        let loaded = read_floppy_designs(&store).unwrap();
        assert_eq!(loaded.designs.len(), 7);
        assert!(loaded.read_only);
        assert_eq!(loaded.designs[6].slot, 7);
    }

    #[test]
    fn real_write_guard_still_rejects_a_fixed_disk() {
        let disk = volume('C', DriveKind::Fixed, Some(1_457_664), true);
        assert!(assert_safe_write_target(&disk).is_err());
    }
}
