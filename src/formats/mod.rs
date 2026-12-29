//! Universal embroidery stitch-format codecs (DST, PES, JEF, EXP, VP3, HUS, VIP, and Ink/Stitch JSON).
//!
//! All readers normalize into the shared [`Design`] coordinate space (centered or raw
//! Cartesian `0.1 mm` units, `+X` right, `+Y` up) and integrate directly with the CLI,
//! Designer 1 Studio GUI, and disk folder discovery.

pub mod dst;
pub mod emb_compress;
pub mod exp;
pub mod hus;
pub mod jef;
pub mod json_export;
pub mod pes;
pub mod vip;
pub mod vp3;

use crate::color::Rgb;
use crate::inkstitch::LoadOptions;
use crate::model::{Design, StitchCommand, StitchPoint, Thread};
use anyhow::{Context, Result, bail};
use std::fs;
use std::path::Path;

/// Embroidery design file formats supported for loading and/or exporting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmbroideryFormat {
    Shv,
    Dst,
    Pes,
    Jef,
    Exp,
    Vp3,
    Hus,
    Vip,
    Json,
    Svg,
}

impl EmbroideryFormat {
    /// Detect format from a file path's extension (case-insensitive).
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "shv" => Some(Self::Shv),
            "dst" => Some(Self::Dst),
            "pes" | "pec" => Some(Self::Pes),
            "jef" => Some(Self::Jef),
            "exp" => Some(Self::Exp),
            "vp3" => Some(Self::Vp3),
            "hus" => Some(Self::Hus),
            "vip" => Some(Self::Vip),
            "json" => Some(Self::Json),
            "svg" => Some(Self::Svg),
            _ => None,
        }
    }

    pub const fn extension(self) -> &'static str {
        match self {
            Self::Shv => "shv",
            Self::Dst => "dst",
            Self::Pes => "pes",
            Self::Jef => "jef",
            Self::Exp => "exp",
            Self::Vp3 => "vp3",
            Self::Hus => "hus",
            Self::Vip => "vip",
            Self::Json => "json",
            Self::Svg => "svg",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Shv => "Husqvarna Designer 1 (SHV)",
            Self::Dst => "Tajima (DST)",
            Self::Pes => "Brother / Babylock (PES)",
            Self::Jef => "Janome (JEF)",
            Self::Exp => "Melco / Bernina (EXP)",
            Self::Vp3 => "Husqvarna Viking (VP3)",
            Self::Hus => "Husqvarna Viking (HUS)",
            Self::Vip => "Husqvarna Viking (VIP)",
            Self::Json => "Ink/Stitch JSON",
            Self::Svg => "SVG Vector Design",
        }
    }

    /// True for binary embroidery stitch formats handled by `crate::formats`.
    pub const fn is_external_stitch_format(self) -> bool {
        matches!(
            self,
            Self::Dst | Self::Pes | Self::Jef | Self::Exp | Self::Vp3 | Self::Hus | Self::Vip
        )
    }
}

/// Supported file extensions for design loading & file pickers.
pub const ALL_SUPPORTED_EXTENSIONS: &[&str] = &[
    "svg", "SVG", "json", "JSON", "shv", "SHV", "pes", "PES", "dst", "DST", "vp3", "VP3", "jef",
    "JEF", "exp", "EXP", "hus", "HUS", "vip", "VIP",
];

/// Return true if `path` has any supported embroidery or SVG extension.
pub fn is_supported_design_path(path: &Path) -> bool {
    EmbroideryFormat::from_path(path).is_some()
}

/// Load an external binary stitch file (`.dst`, `.pes`, `.jef`, `.exp`, `.vp3`, `.hus`, `.vip`), applying
/// companion `.edr`/`.inf` thread colors (when present) and [`LoadOptions`] scaling/centering.
pub fn load_external_stitch_file(path: &Path, options: &LoadOptions) -> Result<Design> {
    let format = EmbroideryFormat::from_path(path)
        .filter(|f| f.is_external_stitch_format())
        .with_context(|| format!("unsupported stitch format for {}", path.display()))?;
    let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let fallback_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("design");

    let mut design = match format {
        EmbroideryFormat::Dst => dst::read_dst(&bytes, fallback_name)?,
        EmbroideryFormat::Pes => pes::read_pes(&bytes, fallback_name)?,
        EmbroideryFormat::Jef => jef::read_jef(&bytes, fallback_name)?,
        EmbroideryFormat::Exp => exp::read_exp(&bytes, fallback_name)?,
        EmbroideryFormat::Vp3 => vp3::read_vp3(&bytes, fallback_name)?,
        EmbroideryFormat::Hus => hus::read_hus(&bytes, fallback_name)?,
        EmbroideryFormat::Vip => vip::read_vip(&bytes, fallback_name)?,
        _ => unreachable!(),
    };

    // DST and EXP do not embed RGB thread tables; load companion .edr or .inf when present.
    if matches!(format, EmbroideryFormat::Dst | EmbroideryFormat::Exp)
        && let Some(sidecar_threads) = load_companion_thread_colors(path)
    {
        for (slot, thread) in design.threads.iter_mut().zip(sidecar_threads.into_iter()) {
            *slot = thread;
        }
    }

    ensure_leading_jump(&mut design.points);
    apply_load_options(design, options)
}

/// Travel to the first needle position with a jump. Without this, a file whose first record is a
/// stitch sews a stray line from the hoop center once the design is centered.
fn ensure_leading_jump(points: &mut Vec<StitchPoint>) {
    let first = points.iter().find(|p| p.command.is_positioning_move());
    if let Some(p) = first
        && p.command.is_drawn_stitch()
    {
        let (x, y) = (p.x, p.y);
        points.insert(0, StitchPoint { x, y, command: StitchCommand::Jump });
    }
}

/// Apply uniform scaling and optional centering to a stitch [`Design`].
pub fn apply_load_options(mut design: Design, options: &LoadOptions) -> Result<Design> {
    if !options.scale.is_finite() || options.scale <= 0.0 {
        bail!("scale must be a finite positive number");
    }

    let (cx, cy) = if options.center {
        let mut min_x = i32::MAX;
        let mut max_x = i32::MIN;
        let mut min_y = i32::MAX;
        let mut max_y = i32::MIN;
        for pt in &design.points {
            if pt.command.is_positioning_move() {
                min_x = min_x.min(pt.x);
                max_x = max_x.max(pt.x);
                min_y = min_y.min(pt.y);
                max_y = max_y.max(pt.y);
            }
        }
        if min_x <= max_x {
            ((min_x + max_x) as f64 * 0.5, (min_y + max_y) as f64 * 0.5)
        } else {
            (0.0, 0.0)
        }
    } else {
        (0.0, 0.0)
    };

    if options.center || (options.scale - 1.0).abs() > 1e-9 {
        for pt in &mut design.points {
            pt.x = ((pt.x as f64 - cx) * options.scale).round() as i32;
            pt.y = ((pt.y as f64 - cy) * options.scale).round() as i32;
        }
    }

    Ok(design)
}

/// Fallback distinct thread palette used when formats without embedded colors (DST/EXP)
/// have no companion `.edr` or `.inf` file.
pub(crate) fn default_palette_threads(count: usize) -> Vec<Thread> {
    const DEFAULTS: [(&str, &str); 12] = [
        ("#0e5fbb", "Blue"),
        ("#dc2626", "Red"),
        ("#15803d", "Green"),
        ("#eab308", "Yellow"),
        ("#7c3aed", "Purple"),
        ("#ea580c", "Orange"),
        ("#0f172a", "Black"),
        ("#ec4899", "Pink"),
        ("#0891b2", "Light Blue"),
        ("#854d0e", "Brown"),
        ("#64748b", "Gray"),
        ("#ffffff", "White"),
    ];
    let n = count.max(1);
    (0..n)
        .map(|i| {
            let (hex, name) = DEFAULTS[i % DEFAULTS.len()];
            Thread::from_parts(Some(hex.to_owned()), Some(name.to_owned()), None, None)
        })
        .collect()
}

/// Attempt to load Embird `.edr` or Melco `.inf` companion color files next to a `.dst`/`.exp`.
fn load_companion_thread_colors(path: &Path) -> Option<Vec<Thread>> {
    for ext in ["edr", "EDR"] {
        let candidate = path.with_extension(ext);
        if let Ok(bytes) = fs::read(&candidate)
            && let Some(threads) = parse_edr_colors(&bytes)
        {
            return Some(threads);
        }
    }
    for ext in ["inf", "INF"] {
        let candidate = path.with_extension(ext);
        if let Ok(bytes) = fs::read(&candidate)
            && let Some(threads) = parse_inf_colors(&bytes)
        {
            return Some(threads);
        }
    }
    None
}

fn parse_edr_colors(bytes: &[u8]) -> Option<Vec<Thread>> {
    if bytes.len() < 4 || bytes.len() % 4 != 0 {
        return None;
    }
    let threads: Vec<Thread> = bytes
        .chunks_exact(4)
        .map(|chunk| {
            let rgb = Rgb::new(chunk[0], chunk[1], chunk[2]);
            Thread::from_parts(Some(rgb.to_hex()), None, None, None)
        })
        .collect();
    (!threads.is_empty()).then_some(threads)
}

fn parse_inf_colors(bytes: &[u8]) -> Option<Vec<Thread>> {
    // INF binary format: 12-byte header, then records: [u16be record_len][u16be index][r][g][b][desc\0][chart\0]
    if bytes.len() < 16 {
        return None;
    }
    let mut off = 12usize;
    let mut threads = Vec::new();
    while off + 7 <= bytes.len() {
        let rec_len = u16::from_be_bytes([bytes[off], bytes[off + 1]]) as usize;
        if rec_len < 7 || off + 2 + rec_len > bytes.len() {
            break;
        }
        let body = &bytes[off + 2..off + 2 + rec_len];
        let rgb = Rgb::new(body[2], body[3], body[4]);
        let rest = &body[5..];
        let mut parts = rest.split(|&b| b == 0);
        let desc = parts
            .next()
            .map(|s| String::from_utf8_lossy(s).trim().to_owned())
            .filter(|s| !s.is_empty());
        let brand = parts
            .next()
            .map(|s| String::from_utf8_lossy(s).trim().to_owned())
            .filter(|s| !s.is_empty());
        threads.push(Thread::from_parts(Some(rgb.to_hex()), desc, None, brand));
        off += 2 + rec_len;
    }
    (!threads.is_empty()).then_some(threads)
}

pub(crate) fn ensure_end_point(points: &mut Vec<StitchPoint>) {
    let last_pos = points
        .last()
        .map(|p| (p.x, p.y))
        .unwrap_or((0, 0));
    if !matches!(points.last().map(|p| &p.command), Some(StitchCommand::End)) {
        points.push(StitchPoint {
            x: last_pos.0,
            y: last_pos.1,
            command: StitchCommand::End,
        });
    }
}
