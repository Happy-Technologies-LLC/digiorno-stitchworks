use crate::color::Rgb;
use crate::disk::{self, DiskExportOptions};
use crate::formats::{EmbroideryFormat, dst, json_export, pes};
use crate::gotek::create_designer_disk_image;
use crate::gui::embroidery::{FabricMaterial, Render3dOptions, ThreadFinish, render_design_3d_png};
use crate::inkstitch::LoadOptions;
use crate::model::{
    Design, DesignPreflight, DesignStats, InputYAxis, PreflightSeverity, SignatureMode,
    StitchMetrics, Thread,
};
use crate::preview::{
    SvgPreviewOptions, render_design_svg, render_sew_out_sheet_svg_with_brand,
};
use crate::shv::{
    ShvOptions, ShvReadbackReport, build_shv, design_from_shv, parse_generated_shv,
    validate_generated_shv,
};
use crate::svg::{Guide, compile_svg_file, is_svg_path, load_design_source_file};
use crate::threads::{ThreadBrand, match_thread};
use crate::transform::{BastingBoxOptions, DesignTransform, TransformSummary, apply_design_transform};
use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Parser)]
#[command(name = "designer1")]
#[command(
    about = "Embroidery studio CLI for Husqvarna/Viking Designer 1 (SHV, SVG, PES, DST, VP3, JEF, EXP, JSON)"
)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Convert any supported design (.svg, .json, .shv, .pes, .dst, .vp3, .jef, .exp) to SHV, DST, PES, or JSON.
    Convert(ConvertArgs),
    /// Read any supported design, run spatial density & preflight checks, and print statistics.
    Inspect(InspectArgs),
    /// Write a multi-color SVG preview or printable operator sew-out sheet.
    PreviewSvg(PreviewSvgArgs),
    /// Render a photorealistic 3D embroidery PNG mockup using wgpu.
    #[command(name = "render-3d", alias = "render3d")]
    Render3d(Render3dArgs),
    /// Validate/read back a generated SHV file.
    ValidateShv(ValidateShvArgs),
    /// Export a folder of embroidery designs as a Designer 1 disk (up to 24 designs, six per menu).
    ExportDisk(ExportDiskArgs),
}

#[derive(Debug, Args)]
struct CommonInputArgs {
    /// Input design file (.svg, .json, .shv, .pes, .dst, .vp3, .jef, or .exp).
    input: PathBuf,

    /// Coordinate scale multiplier (1.0 preserves physical mm).
    #[arg(long, default_value_t = 1.0)]
    scale: f64,

    /// Do not center the design around SHV origin.
    #[arg(long)]
    no_center: bool,

    /// Y-axis convention of input JSON. Ink/Stitch/SVG normally uses +Y down.
    #[arg(long, value_enum, default_value_t = YAxisArg::Down)]
    input_y_axis: YAxisArg,

    /// Rotate the loaded design clockwise by the given degrees (e.g. 90 or -90 to fit the 150x240 hoop).
    #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
    rotate: f64,

    /// Mirror horizontally (flip left-to-right).
    #[arg(long)]
    mirror_x: bool,

    /// Mirror vertically (flip top-to-bottom).
    #[arg(long)]
    mirror_y: bool,

    /// Prepend a removable running-stitch basting box as Stop #1 (optional margin in mm, default 5).
    #[arg(long, num_args = 0..=1, default_missing_value = "5.0")]
    basting_box: Option<f64>,

    /// Merge adjacent color stops that map to the same Designer 1 SHV palette index.
    #[arg(long)]
    merge_stops: bool,

    /// Remove accidental micro-stitches shorter than this length in mm (e.g. 0.35).
    #[arg(long)]
    filter_short: Option<f64>,

    /// Split stitches longer than this length in mm (e.g. 7.0) to prevent snagging.
    #[arg(long)]
    split_long: Option<f64>,
}

impl CommonInputArgs {
    fn load_options(&self) -> LoadOptions {
        LoadOptions {
            scale: self.scale,
            center: !self.no_center,
            input_y_axis: self.input_y_axis.into(),
        }
    }

    fn transform(&self) -> DesignTransform {
        DesignTransform {
            rotate_deg: self.rotate,
            mirror_x: self.mirror_x,
            mirror_y: self.mirror_y,
            scale: 1.0,
            offset_x_mm: 0.0,
            offset_y_mm: 0.0,
            recenter: !self.no_center
                && (self.rotate.abs() >= 1e-6 || self.mirror_x || self.mirror_y),
            basting_box: self.basting_box.map(|margin_mm| BastingBoxOptions {
                margin_mm,
                ..Default::default()
            }),
            merge_adjacent_shv_stops: self.merge_stops,
            filter_short_stitches_mm: self.filter_short,
            split_long_stitches_mm: self.split_long,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum OutputFormatArg {
    Shv,
    Dst,
    Pes,
    Json,
}

#[derive(Debug, Args)]
struct ConvertArgs {
    #[command(flatten)]
    common: CommonInputArgs,

    /// Output file (.shv, .dst, .pes, or .json).
    #[arg(short, long)]
    output: PathBuf,

    /// Explicit output format (inferred from --output extension when omitted; defaults to shv).
    #[arg(long, value_enum)]
    format: Option<OutputFormatArg>,

    /// Override internal design name.
    #[arg(long)]
    name: Option<String>,

    /// Signature/notice region to write for SHV output.
    #[arg(long, value_enum, default_value_t = SignatureArg::Official)]
    signature: SignatureArg,

    /// Optional path to write a JSON readback validation report (SHV output).
    #[arg(long)]
    validation_report: Option<PathBuf>,

    /// Fail with a non-zero exit code if preflight reports any errors (e.g. exceeds Mega Hoop).
    #[arg(long)]
    strict: bool,
}

#[derive(Debug, Args)]
struct InspectArgs {
    #[command(flatten)]
    common: CommonInputArgs,

    /// Match thread stops to a physical embroidery thread catalog (mine = owned spools, madeira, isacord, brother, sulky, robison-anton).
    #[arg(long, default_value = "none")]
    thread_brand: ThreadBrand,

    /// Fail with a non-zero exit code if preflight reports any errors.
    #[arg(long)]
    strict: bool,
}

#[derive(Debug, Args)]
struct PreviewSvgArgs {
    #[command(flatten)]
    common: CommonInputArgs,

    /// Output SVG file.
    #[arg(short, long)]
    output: PathBuf,

    #[arg(long, default_value_t = 1000.0)]
    width: f64,

    #[arg(long, default_value_t = 1000.0)]
    height: f64,

    /// Render jump and trim travel moves in red dashed lines.
    #[arg(long)]
    show_jumps: bool,

    /// Draw the SVG's placement guides, which are never sewn.
    #[arg(long, conflicts_with = "sew_sheet")]
    show_guides: bool,

    /// Frame the preview inside a Designer 1 hoop preset.
    #[arg(long, value_enum)]
    hoop: Option<HoopArg>,

    /// Render a printable operator sew-out sheet with color stops, density, preflight notes, and start records.
    #[arg(long)]
    sew_sheet: bool,

    /// Match thread stops on the sew-out sheet to a physical thread catalog.
    #[arg(long, default_value = "none")]
    thread_brand: ThreadBrand,
}

#[derive(Debug, Args)]
struct Render3dArgs {
    #[command(flatten)]
    common: CommonInputArgs,

    /// Output PNG image path.
    #[arg(short, long)]
    output: PathBuf,

    /// Output image width in pixels.
    #[arg(long, default_value_t = 1600)]
    width: u32,

    /// Output image height in pixels.
    #[arg(long, default_value_t = 1200)]
    height: u32,

    /// Cloth hex color (e.g. #ded3bd, #1e293b).
    #[arg(long, default_value = "#ded3bd")]
    cloth: String,

    /// Procedural normal-mapped fabric preset (linen, denim, terry, velvet, canvas).
    #[arg(long, default_value = "linen")]
    fabric: FabricMaterial,

    /// Thread specular finish preset (rayon, polyester, cotton, metallic).
    #[arg(long, default_value = "rayon")]
    finish: ThreadFinish,

    /// Camera tilt angle from overhead in degrees (0..72).
    #[arg(long, default_value_t = 25.0, allow_hyphen_values = true)]
    tilt: f32,

    /// Camera rotation angle in degrees (-180..180).
    #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
    turn: f32,

    /// Key light azimuth angle in degrees (0..360).
    #[arg(long, default_value_t = 130.0, allow_hyphen_values = true)]
    light: f32,

    /// Simulated thread width in mm (0.20..0.55).
    #[arg(long, default_value_t = 0.36)]
    thread_width: f32,

    /// Render untrimmed jump threads carried between same-color sections.
    #[arg(long)]
    show_jumps: bool,
}

#[derive(Debug, Args)]
struct ValidateShvArgs {
    /// Generated SHV file to read back.
    input: PathBuf,
}

#[derive(Debug, Args)]
struct ExportDiskArgs {
    /// Disk root folder containing design files (.svg, .json, .shv, .pes, .dst, .vp3, .jef, .exp).
    root: PathBuf,

    /// Coordinate scale into SHV units. Default assumes physical mm / 0.1 mm units.
    #[arg(long, default_value_t = 1.0)]
    scale: f64,

    /// Do not center each design around SHV origin.
    #[arg(long)]
    no_center: bool,

    /// Y-axis convention of input JSON. Ink/Stitch/SVG normally uses +Y down.
    #[arg(long, value_enum, default_value_t = YAxisArg::Down)]
    input_y_axis: YAxisArg,

    /// Signature/notice region to write.
    #[arg(long, value_enum, default_value_t = SignatureArg::Official)]
    signature: SignatureArg,

    /// Root disk title used in MENU_SEL.PHV.
    #[arg(long, default_value = "Designer 1 Disk")]
    disk_title: String,

    /// Label for Menu 1. Menus 2-4 are named "Menu 2" to "Menu 4".
    #[arg(long, default_value = "Menu 1")]
    menu_label: String,

    /// Optional path to also pack the exported disk into a 1.44 MB FAT12 floppy .img file.
    #[arg(long)]
    output_img: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum HoopArg {
    #[value(name = "100x100")]
    Standard100,
    #[value(name = "150x240")]
    Large150x240,
    #[value(name = "150x360")]
    Mega150x360,
}

impl HoopArg {
    fn dimensions_mm(self) -> (f64, f64) {
        match self {
            Self::Standard100 => (100.0, 100.0),
            Self::Large150x240 => (150.0, 240.0),
            Self::Mega150x360 => (150.0, 360.0),
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum YAxisArg {
    Down,
    Up,
}

impl From<YAxisArg> for InputYAxis {
    fn from(value: YAxisArg) -> Self {
        match value {
            YAxisArg::Down => Self::Down,
            YAxisArg::Up => Self::Up,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum SignatureArg {
    Official,
    Zero,
}

impl From<SignatureArg> for SignatureMode {
    fn from(value: SignatureArg) -> Self {
        match value {
            SignatureArg::Official => Self::Official,
            SignatureArg::Zero => Self::Zero,
        }
    }
}

pub fn run() -> Result<()> {
    run_from(std::env::args_os())
}

pub fn run_from<I, T>(args: I) -> Result<()>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let cli = Cli::parse_from(args);
    match cli.command {
        Command::Convert(args) => convert(args),
        Command::Inspect(args) => inspect(args),
        Command::PreviewSvg(args) => preview_svg(args),
        Command::Render3d(args) => render_3d(args),
        Command::ValidateShv(args) => validate_shv(args),
        Command::ExportDisk(args) => export_disk(args),
    }
}

fn resolve_output_format(args: &ConvertArgs) -> OutputFormatArg {
    if let Some(fmt) = args.format {
        return fmt;
    }
    match EmbroideryFormat::from_path(&args.output) {
        Some(EmbroideryFormat::Dst) => OutputFormatArg::Dst,
        Some(EmbroideryFormat::Pes) => OutputFormatArg::Pes,
        Some(EmbroideryFormat::Json) => OutputFormatArg::Json,
        _ => OutputFormatArg::Shv,
    }
}

fn check_strict_preflight(design: &Design, strict: bool) -> Result<()> {
    if !strict {
        return Ok(());
    }
    let pre = design.preflight();
    let errs: Vec<&str> = pre
        .issues
        .iter()
        .filter(|i| i.severity == PreflightSeverity::Error)
        .map(|i| i.message.as_str())
        .collect();
    if !errs.is_empty() {
        bail!("preflight failed (--strict): {}", errs.join("; "));
    }
    Ok(())
}

fn convert(args: ConvertArgs) -> Result<()> {
    let (mut design, _, _, _) = load_design_input(&args.common, false)?;
    if let Some(name) = &args.name {
        design.name = name.clone();
    }
    check_strict_preflight(&design, args.strict)?;

    if let Some(parent) = args.output.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating output directory {}", parent.display()))?;
    }

    match resolve_output_format(&args) {
        OutputFormatArg::Shv => {
            let shv = build_shv(
                &design,
                &ShvOptions {
                    name: None,
                    signature: args.signature.into(),
                },
            )?;
            let report = validate_generated_shv(&shv)?;
            std::fs::write(&args.output, &shv)
                .with_context(|| format!("writing SHV {}", args.output.display()))?;

            if let Some(path) = args.validation_report {
                if let Some(parent) = path.parent()
                    && !parent.as_os_str().is_empty()
                {
                    std::fs::create_dir_all(parent)
                        .with_context(|| format!("creating report directory {}", parent.display()))?;
                }
                let json = serde_json::to_vec_pretty(&report)?;
                std::fs::write(&path, json)
                    .with_context(|| format!("writing {}", path.display()))?;
            }

            println!("Wrote {}", args.output.display());
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        OutputFormatArg::Dst => {
            let bytes = dst::write_dst(&design)?;
            std::fs::write(&args.output, &bytes)
                .with_context(|| format!("writing DST {}", args.output.display()))?;
            println!("Wrote {} ({} bytes)", args.output.display(), bytes.len());
        }
        OutputFormatArg::Pes => {
            let bytes = pes::write_pes(&design)?;
            std::fs::write(&args.output, &bytes)
                .with_context(|| format!("writing PES {}", args.output.display()))?;
            println!("Wrote {} ({} bytes)", args.output.display(), bytes.len());
        }
        OutputFormatArg::Json => {
            let json = json_export::write_inkstitch_json(&design)?;
            std::fs::write(&args.output, &json)
                .with_context(|| format!("writing JSON {}", args.output.display()))?;
            println!("Wrote {} ({} bytes)", args.output.display(), json.len());
        }
    }
    Ok(())
}

#[derive(Debug, Serialize)]
struct MatchedSpoolReport {
    stop: usize,
    brand: String,
    catalog_number: String,
    name: String,
    hex: String,
    quality: String,
    delta_e: f64,
}

#[derive(Debug, Serialize)]
struct InspectReport {
    name: String,
    #[serde(flatten)]
    stats: DesignStats,
    metrics: StitchMetrics,
    preflight: DesignPreflight,
    threads: Vec<Thread>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    thread_matches: Vec<MatchedSpoolReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    transform_summary: Option<TransformSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    shv_readback: Option<ShvReadbackReport>,
}

type LoadedDesignTuple = (
    Design,
    Option<ShvReadbackReport>,
    Arc<[Guide]>,
    Option<TransformSummary>,
);

fn load_design_input(args: &CommonInputArgs, want_guides: bool) -> Result<LoadedDesignTuple> {
    let tx = args.transform();
    let (raw_design, mut shv_readback, guides) = if args
        .input
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("shv"))
    {
        let bytes = std::fs::read(&args.input)
            .with_context(|| format!("reading {}", args.input.display()))?;
        let (design, report) = design_from_shv(&bytes)?;
        let load_opts = args.load_options();
        let scaled = if !args.no_center || (args.scale - 1.0).abs() > 1e-9 {
            crate::formats::apply_load_options(design, &load_opts)?
        } else {
            design
        };
        (scaled, Some(report), Arc::from([]))
    } else if want_guides && is_svg_path(&args.input) {
        let compiled = compile_svg_file(&args.input, &args.load_options(), None)?;
        (compiled.design, None, compiled.guides)
    } else {
        let design = load_design_source_file(&args.input, &args.load_options())?;
        (design, None, Arc::from([]))
    };

    if tx.is_identity() {
        Ok((raw_design, shv_readback, guides, None))
    } else {
        let (transformed, summary) = apply_design_transform(&raw_design, &tx)?;
        // Readback report of original un-transformed SHV no longer matches after transforms.
        shv_readback = None;
        Ok((transformed, shv_readback, guides, Some(summary)))
    }
}

fn inspect(args: InspectArgs) -> Result<()> {
    let (design, shv_readback, _, transform_summary) = load_design_input(&args.common, false)?;
    let preflight = design.preflight();
    let thread_matches: Vec<MatchedSpoolReport> = if args.thread_brand != ThreadBrand::None {
        design
            .threads
            .iter()
            .enumerate()
            .filter_map(|(i, t)| {
                let m = match_thread(t.effective_rgb(), args.thread_brand)?;
                Some(MatchedSpoolReport {
                    stop: i + 1,
                    brand: m.brand.label().to_owned(),
                    catalog_number: m.catalog_number.to_owned(),
                    name: m.name.to_owned(),
                    hex: m.rgb.to_hex(),
                    quality: m.quality_label().to_owned(),
                    delta_e: (m.delta_e * 10.0).round() / 10.0,
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    let report = InspectReport {
        name: design.name.clone(),
        stats: design.stats(),
        metrics: design.stitch_metrics(),
        preflight,
        threads: design.threads.clone(),
        thread_matches,
        transform_summary,
        shv_readback,
    };
    println!("{}", serde_json::to_string_pretty(&report)?);
    check_strict_preflight(&design, args.strict)?;
    Ok(())
}

fn preview_svg(args: PreviewSvgArgs) -> Result<()> {
    let (design, maybe_report, guides, _) =
        load_design_input(&args.common, args.show_guides && !args.sew_sheet)?;
    let svg = if args.sew_sheet {
        let report = match maybe_report {
            Some(report) => Some(report),
            None => {
                let shv = build_shv(&design, &ShvOptions::default())?;
                Some(parse_generated_shv(&shv)?)
            }
        };
        render_sew_out_sheet_svg_with_brand(&design, report.as_ref(), args.thread_brand)
    } else {
        render_design_svg(
            &design,
            &SvgPreviewOptions {
                width: args.width,
                height: args.height,
                show_jumps: args.show_jumps,
                hoop_mm: args.hoop.map(HoopArg::dimensions_mm),
                guides,
            },
        )
    };
    if let Some(parent) = args.output.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating output directory {}", parent.display()))?;
    }
    std::fs::write(&args.output, svg)
        .with_context(|| format!("writing SVG {}", args.output.display()))?;
    println!("Wrote {}", args.output.display());
    Ok(())
}

fn render_3d(args: Render3dArgs) -> Result<()> {
    let (design, _, _, _) = load_design_input(&args.common, false)?;
    let cloth = Rgb::parse(&args.cloth)
        .with_context(|| format!("invalid cloth color {:?}", args.cloth))?;
    let png = render_design_3d_png(
        &design,
        &Render3dOptions {
            width: args.width,
            height: args.height,
            cloth,
            fabric: args.fabric,
            finish: args.finish,
            tilt_deg: args.tilt,
            turn_deg: args.turn,
            light_deg: args.light,
            thread_width_mm: args.thread_width,
            show_travel: args.show_jumps,
        },
    )?;
    if let Some(parent) = args.output.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating output directory {}", parent.display()))?;
    }
    std::fs::write(&args.output, &png)
        .with_context(|| format!("writing PNG {}", args.output.display()))?;
    println!(
        "Wrote {} ({}×{}, {} bytes)",
        args.output.display(),
        args.width,
        args.height,
        png.len()
    );
    Ok(())
}

fn validate_shv(args: ValidateShvArgs) -> Result<()> {
    let blob =
        std::fs::read(&args.input).with_context(|| format!("reading {}", args.input.display()))?;
    let report = validate_generated_shv(&blob)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

fn export_disk(args: ExportDiskArgs) -> Result<()> {
    let report = disk::export_disk(
        &args.root,
        &DiskExportOptions {
            signature: args.signature.into(),
            scale: args.scale,
            center: !args.no_center,
            input_y_axis: args.input_y_axis.into(),
            disk_title: args.disk_title.clone(),
            menu_label: args.menu_label,
            show_color_debug: false,
        },
    )?;
    if let Some(img_path) = &args.output_img {
        create_designer_disk_image(
            &args.root,
            &report.written_files,
            img_path,
            Some(&args.disk_title),
        )?;
    }
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_disk_defaults_to_official_signature() {
        let cli = Cli::parse_from(["designer1", "export-disk", "some-folder"]);
        let Command::ExportDisk(args) = cli.command else {
            panic!("expected ExportDisk command");
        };
        assert_eq!(SignatureMode::from(args.signature), SignatureMode::Official);
    }

    #[test]
    fn preview_svg_parses_hoop_jumps_and_sew_sheet_flags() {
        let cli = Cli::parse_from([
            "designer1",
            "preview-svg",
            "design.shv",
            "-o",
            "out.svg",
            "--show-jumps",
            "--hoop",
            "150x240",
            "--sew-sheet",
            "--thread-brand",
            "isacord",
        ]);
        let Command::PreviewSvg(args) = cli.command else {
            panic!("expected PreviewSvg command");
        };
        assert_eq!(args.height, 1000.0);
        assert!(args.show_jumps);
        assert!(args.sew_sheet);
        assert_eq!(args.thread_brand, ThreadBrand::Isacord);
        assert_eq!(args.hoop.map(HoopArg::dimensions_mm), Some((150.0, 240.0)));
    }

    #[test]
    fn cli_end_to_end_convert_inspect_and_sew_sheet_from_shv() {
        let dir = tempfile::tempdir().unwrap();
        let json_path = dir.path().join("badge.json");
        let shv_path = dir.path().join("badge.SHV");
        let dst_path = dir.path().join("badge.dst");
        let pes_path = dir.path().join("badge.pes");
        let svg_path = dir.path().join("badge-sheet.svg");

        let json = r##"{
            "threadlist": [
                {"color": "#dc2626", "description": "Red", "catalog_number": null, "brand": null},
                {"color": "#2563eb", "description": "Blue", "catalog_number": null, "brand": null}
            ],
            "stitches": [
                [0.0, 0.0, "JUMP"],
                [30.0, 0.0, "STITCH"],
                [30.0, 30.0, "STITCH"],
                [30.0, 30.0, "COLOR_CHANGE"],
                [60.0, 30.0, "STITCH"],
                [60.0, 60.0, "STITCH"],
                [60.0, 60.0, "END"]
            ]
        }"##;
        std::fs::write(&json_path, json).unwrap();

        run_from([
            "designer1",
            "convert",
            json_path.to_str().unwrap(),
            "--output",
            shv_path.to_str().unwrap(),
        ])
        .unwrap();
        assert!(shv_path.is_file());

        // Cross-convert SHV -> DST and SHV -> PES with rotation and basting box!
        run_from([
            "designer1",
            "convert",
            shv_path.to_str().unwrap(),
            "-o",
            dst_path.to_str().unwrap(),
            "--rotate",
            "90",
            "--basting-box",
        ])
        .unwrap();
        assert!(dst_path.is_file());

        run_from([
            "designer1",
            "convert",
            dst_path.to_str().unwrap(),
            "-o",
            pes_path.to_str().unwrap(),
        ])
        .unwrap();
        assert!(pes_path.is_file());

        let Cli {
            command: Command::Inspect(inspect_args),
        } = Cli::parse_from(["designer1", "inspect", pes_path.to_str().unwrap()])
        else {
            panic!("expected Inspect");
        };
        let (design, _, _, _) = load_design_input(&inspect_args.common, false).unwrap();
        assert!(design.preflight().fits_standard_100);

        run_from([
            "designer1",
            "preview-svg",
            shv_path.to_str().unwrap(),
            "--output",
            svg_path.to_str().unwrap(),
            "--sew-sheet",
            "--thread-brand",
            "madeira",
        ])
        .unwrap();
        let sheet = std::fs::read_to_string(&svg_path).unwrap();
        assert!(sheet.contains("DESIGNER 1 SHV COLOR"));
        assert!(sheet.contains("START REC"));
        assert!(sheet.contains("@1"));
        assert!(sheet.contains("Madeira #"));
    }

    #[test]
    fn cli_end_to_end_svg_convert_inspect_and_export_disk() {
        let dir = tempfile::tempdir().unwrap();
        let svg_path = dir.path().join("patch.svg");
        let shv_path = dir.path().join("patch.SHV");
        let img_path = dir.path().join("disk.img");
        let svg_doc = r##"<svg xmlns="http://www.w3.org/2000/svg" width="80mm" height="80mm" viewBox="0 0 80 80">
          <rect id="bg" x="10" y="10" width="60" height="60" fill="#0e5fbb" stroke="none"/>
          <text id="lbl" x="40" y="44" font-size="12" text-anchor="middle" fill="#ffffff">D1</text>
        </svg>"##;
        std::fs::write(&svg_path, svg_doc).unwrap();

        run_from([
            "designer1",
            "convert",
            svg_path.to_str().unwrap(),
            "--output",
            shv_path.to_str().unwrap(),
            "--strict",
        ])
        .unwrap();
        assert!(shv_path.is_file());

        run_from([
            "designer1",
            "export-disk",
            dir.path().to_str().unwrap(),
            "--output-img",
            img_path.to_str().unwrap(),
        ])
        .unwrap();
        assert!(dir.path().join("MENU_01").join("DES01_01.SHV").is_file());
        assert!(img_path.is_file());
        assert_eq!(
            std::fs::metadata(&img_path).unwrap().len(),
            crate::gotek::FLOPPY_SIZE as u64
        );
    }

    #[test]
    fn cli_accepts_negative_rotate_and_turn_angles() {
        let cli = Cli::try_parse_from([
            "designer1",
            "render-3d",
            "design.svg",
            "-o",
            "out.png",
            "--rotate",
            "-90",
            "--turn",
            "-14",
            "--light",
            "-30",
        ])
        .expect("negative numeric angles should parse cleanly");
        match cli.command {
            Command::Render3d(args) => {
                assert!((args.common.rotate + 90.0).abs() < 1e-9);
                assert!((args.turn + 14.0).abs() < 1e-6);
                assert!((args.light + 30.0).abs() < 1e-6);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }
}
