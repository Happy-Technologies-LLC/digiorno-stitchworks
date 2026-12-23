use crate::disk::{self, DiskExportOptions};
use crate::inkstitch::LoadOptions;
use crate::model::{
    Design, DesignPreflight, DesignStats, InputYAxis, SignatureMode, StitchMetrics, Thread,
};
use crate::preview::{SvgPreviewOptions, render_design_svg, render_sew_out_sheet_svg};
use crate::shv::{
    ShvOptions, ShvReadbackReport, build_shv, design_from_shv, parse_generated_shv,
    validate_generated_shv,
};
use crate::svg::{compile_svg_file, is_svg_path, load_design_source_file};
use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Serialize;
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(name = "designer1")]
#[command(about = "SVG & Ink/Stitch JSON to Husqvarna/Viking Designer 1 SHV converter")]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Convert an SVG or Ink/Stitch JSON file into an SHV design file.
    Convert(ConvertArgs),
    /// Read SVG, JSON, or SHV, normalize it, and print design statistics.
    Inspect(InspectArgs),
    /// Write a quick SVG preview of the normalized stitch path.
    PreviewSvg(PreviewSvgArgs),
    /// Validate/read back a generated SHV file.
    ValidateShv(ValidateShvArgs),
    /// Export a folder of SVG/JSON files as a Designer 1 disk: up to 24 designs, six per menu.
    ExportDisk(ExportDiskArgs),
}

#[derive(Debug, Args)]
struct CommonInputArgs {
    /// Input design file (.svg, .json, or .shv where supported).
    input: PathBuf,

    /// Coordinate scale multiplier (1.0 preserves physical mm for SVG and 0.1 mm units for JSON).
    #[arg(long, default_value_t = 1.0)]
    scale: f64,

    /// Do not center the design around SHV origin.
    #[arg(long)]
    no_center: bool,

    /// Y-axis convention of input JSON. Ink/Stitch/SVG normally uses +Y down.
    #[arg(long, value_enum, default_value_t = YAxisArg::Down)]
    input_y_axis: YAxisArg,
}

impl CommonInputArgs {
    fn load_options(&self) -> LoadOptions {
        LoadOptions {
            scale: self.scale,
            center: !self.no_center,
            input_y_axis: self.input_y_axis.into(),
        }
    }
}

#[derive(Debug, Args)]
struct ConvertArgs {
    #[command(flatten)]
    common: CommonInputArgs,

    /// Output SHV file.
    #[arg(short, long)]
    output: PathBuf,

    /// Override internal SHV design name.
    #[arg(long)]
    name: Option<String>,

    /// Signature/notice region to write.
    #[arg(long, value_enum, default_value_t = SignatureArg::Official)]
    signature: SignatureArg,

    /// Optional path to write a JSON readback validation report.
    #[arg(long)]
    validation_report: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct InspectArgs {
    #[command(flatten)]
    common: CommonInputArgs,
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

    /// Render a printable operator sew-out sheet with color stops and machine start records.
    #[arg(long)]
    sew_sheet: bool,
}

#[derive(Debug, Args)]
struct ValidateShvArgs {
    /// Generated SHV file to read back.
    input: PathBuf,
}

#[derive(Debug, Args)]
struct ExportDiskArgs {
    /// Disk root folder containing Ink/Stitch JSON files.
    root: PathBuf,

    /// Coordinate scale into SHV units. Default assumes Ink/Stitch JSON units are already 0.1 mm-ish.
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
        Command::ValidateShv(args) => validate_shv(args),
        Command::ExportDisk(args) => export_disk(args),
    }
}

fn convert(args: ConvertArgs) -> Result<()> {
    let mut design = load_design_source_file(&args.common.input, &args.common.load_options())?;
    if let Some(name) = &args.name {
        design.name = name.clone();
    }

    let shv = build_shv(
        &design,
        &ShvOptions {
            name: None,
            signature: args.signature.into(),
        },
    )?;
    let report = validate_generated_shv(&shv)?;

    if let Some(parent) = args.output.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating output directory {}", parent.display()))?;
        }
    }
    std::fs::write(&args.output, &shv)
        .with_context(|| format!("writing SHV {}", args.output.display()))?;

    if let Some(path) = args.validation_report {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("creating report directory {}", parent.display()))?;
            }
        }
        let json = serde_json::to_vec_pretty(&report)?;
        std::fs::write(&path, json).with_context(|| format!("writing {}", path.display()))?;
    }

    println!("Wrote {}", args.output.display());
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

#[derive(Debug, Serialize)]
struct InspectReport {
    name: String,
    #[serde(flatten)]
    stats: DesignStats,
    metrics: StitchMetrics,
    preflight: DesignPreflight,
    threads: Vec<Thread>,
    #[serde(skip_serializing_if = "Option::is_none")]
    shv_readback: Option<ShvReadbackReport>,
}

fn load_design_input(args: &CommonInputArgs) -> Result<(Design, Option<ShvReadbackReport>)> {
    let is_shv = args
        .input
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("shv"));
    if is_shv {
        let bytes = std::fs::read(&args.input)
            .with_context(|| format!("reading {}", args.input.display()))?;
        let (design, report) = design_from_shv(&bytes)?;
        Ok((design, Some(report)))
    } else {
        let design = load_design_source_file(&args.input, &args.load_options())?;
        Ok((design, None))
    }
}

fn inspect(args: InspectArgs) -> Result<()> {
    let (design, shv_readback) = load_design_input(&args.common)?;
    let report = InspectReport {
        name: design.name.clone(),
        stats: design.stats(),
        metrics: design.stitch_metrics(),
        preflight: design.preflight(),
        threads: design.threads,
        shv_readback,
    };
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

fn preview_svg(args: PreviewSvgArgs) -> Result<()> {
    let (design, maybe_report) = load_design_input(&args.common)?;
    let svg = if args.sew_sheet {
        let report = match maybe_report {
            Some(report) => Some(report),
            None => {
                let shv = build_shv(&design, &ShvOptions::default())?;
                Some(parse_generated_shv(&shv)?)
            }
        };
        render_sew_out_sheet_svg(&design, report.as_ref())
    } else {
        render_design_svg(
            &design,
            &SvgPreviewOptions {
                width: args.width,
                height: args.height,
                show_jumps: args.show_jumps,
                hoop_mm: args.hoop.map(HoopArg::dimensions_mm),
                guides: if args.show_guides && is_svg_path(&args.common.input) {
                    compile_svg_file(&args.common.input, &args.common.load_options(), None)?.guides
                } else {
                    Default::default()
                },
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
            disk_title: args.disk_title,
            menu_label: args.menu_label,
            show_color_debug: false,
        },
    )?;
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
        ]);
        let Command::PreviewSvg(args) = cli.command else {
            panic!("expected PreviewSvg command");
        };
        assert_eq!(args.height, 1000.0);
        assert!(args.show_jumps);
        assert!(args.sew_sheet);
        assert_eq!(args.hoop.map(HoopArg::dimensions_mm), Some((150.0, 240.0)));
    }

    #[test]
    fn cli_end_to_end_convert_inspect_and_sew_sheet_from_shv() {
        let dir = tempfile::tempdir().unwrap();
        let json_path = dir.path().join("badge.json");
        let shv_path = dir.path().join("badge.SHV");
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

        let Cli {
            command: Command::Convert(conv_args),
        } = Cli::parse_from([
            "designer1",
            "convert",
            json_path.to_str().unwrap(),
            "--output",
            shv_path.to_str().unwrap(),
        ])
        else {
            panic!("expected Convert");
        };
        convert(conv_args).unwrap();
        assert!(shv_path.is_file());

        let Cli {
            command: Command::Inspect(inspect_args),
        } = Cli::parse_from(["designer1", "inspect", shv_path.to_str().unwrap()])
        else {
            panic!("expected Inspect");
        };
        let (design, readback) = load_design_input(&inspect_args.common).unwrap();
        assert!(readback.is_some());
        assert!(design.preflight().fits_standard_100);

        let Cli {
            command: Command::PreviewSvg(svg_args),
        } = Cli::parse_from([
            "designer1",
            "preview-svg",
            shv_path.to_str().unwrap(),
            "--output",
            svg_path.to_str().unwrap(),
            "--sew-sheet",
        ])
        else {
            panic!("expected PreviewSvg");
        };
        preview_svg(svg_args).unwrap();
        let sheet = std::fs::read_to_string(&svg_path).unwrap();
        assert!(sheet.contains("DESIGNER 1 SHV COLOR"));
        assert!(sheet.contains("START REC"));
        assert!(sheet.contains("@1"));
    }

    #[test]
    fn cli_end_to_end_svg_convert_inspect_and_export_disk() {
        let dir = tempfile::tempdir().unwrap();
        let svg_path = dir.path().join("patch.svg");
        let shv_path = dir.path().join("patch.SHV");
        let svg_doc = r##"<svg xmlns="http://www.w3.org/2000/svg" width="80mm" height="80mm" viewBox="0 0 80 80">
          <rect id="bg" x="10" y="10" width="60" height="60" fill="#0e5fbb" stroke="none"/>
          <text id="lbl" x="40" y="44" font-size="12" text-anchor="middle" fill="#ffffff">D1</text>
        </svg>"##;
        std::fs::write(&svg_path, svg_doc).unwrap();

        let Cli {
            command: Command::Convert(conv_args),
        } = Cli::parse_from([
            "designer1",
            "convert",
            svg_path.to_str().unwrap(),
            "--output",
            shv_path.to_str().unwrap(),
        ])
        else {
            panic!("expected Convert");
        };
        convert(conv_args).unwrap();
        assert!(shv_path.is_file());

        let Cli {
            command: Command::Inspect(inspect_args),
        } = Cli::parse_from(["designer1", "inspect", svg_path.to_str().unwrap()])
        else {
            panic!("expected Inspect");
        };
        let (design, _) = load_design_input(&inspect_args.common).unwrap();
        assert!(design.stats().stitches > 500);
        assert!(design.preflight().fits_standard_100);

        let Cli {
            command: Command::ExportDisk(disk_args),
        } = Cli::parse_from(["designer1", "export-disk", dir.path().to_str().unwrap()])
        else {
            panic!("expected ExportDisk");
        };
        export_disk(disk_args).unwrap();
        assert!(dir.path().join("MENU_01").join("DES01_01.SHV").is_file());
    }
}
