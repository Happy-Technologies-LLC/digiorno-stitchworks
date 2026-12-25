use crate::color::{Rgb, is_neutral_oklab, rgb_to_oklab};
use crate::model::{Design, PreflightSeverity, StitchCommand, StitchPoint};
use crate::shv::ShvReadbackReport;
use crate::svg::Guide;
use anyhow::{Result, bail};
use std::fmt::Write as _;
use std::sync::Arc;

pub const DESIGNER1_PALETTE: [[u8; 3]; 16] = [
    [230, 190, 100],
    [40, 40, 40],
    [240, 240, 240],
    [0, 100, 200],
    [0, 60, 160],
    [20, 100, 40],
    [40, 160, 40],
    [200, 40, 40],
    [150, 60, 180],
    [220, 170, 40],
    [120, 120, 120],
    [200, 100, 80],
    [220, 120, 40],
    [180, 100, 140],
    [220, 140, 160],
    [160, 40, 40],
];

const SHV_PREVIEW_UNITS_PER_PIXEL: i32 = 10;

/// Render a quantized 4bpp SHV preview bitmap using the observed Designer 1 palette.
///
/// Pixels are packed high-nibble first, low-nibble second.
pub fn render_preview_4bpp(design: &Design, width: u8, height: u8) -> Result<Vec<u8>> {
    if width == 0 || height == 0 {
        bail!("preview width and height must be non-zero");
    }

    let width = width as usize;
    let height = height as usize;
    let drawable: Vec<&StitchPoint> = design
        .points
        .iter()
        .filter(|p| p.command.is_positioning_move())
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
    let pad = 2.0;
    let scale_x = ((width as f64 - 1.0) - 2.0 * pad) / span_x;
    let scale_y = ((height as f64 - 1.0) - 2.0 * pad) / span_y;
    let scale = scale_x.min(scale_y).max(0.001);
    let drawn_w = span_x * scale;
    let drawn_h = span_y * scale;
    let offset_x = pad + (((width as f64 - 1.0) - 2.0 * pad) - drawn_w) / 2.0;
    let offset_y = pad + (((height as f64 - 1.0) - 2.0 * pad) - drawn_h) / 2.0;

    let to_pixel = |p: &StitchPoint| -> (i32, i32) {
        let px = ((p.x - min_x) as f64 * scale + offset_x).round() as i32;
        // Bitmap row 0 is top; design coordinates are Cartesian +Y up.
        let py = ((max_y - p.y) as f64 * scale + offset_y).round() as i32;
        (
            px.clamp(0, width as i32 - 1),
            py.clamp(0, height as i32 - 1),
        )
    };

    let mut pixels = vec![0u8; width * height];
    let mut prev: Option<(i32, i32)> = None;
    let mut thread_index = 0usize;
    let mut color_index = quantized_thread_index(design, thread_index);
    for p in &design.points {
        match &p.command {
            StitchCommand::End => break,
            StitchCommand::Jump | StitchCommand::Trim => {
                prev = None;
            }
            StitchCommand::Stitch => {
                let pt = to_pixel(p);
                if let Some(prev_pt) = prev {
                    draw_line(
                        &mut pixels,
                        width,
                        height,
                        prev_pt.0,
                        prev_pt.1,
                        pt.0,
                        pt.1,
                        color_index,
                    );
                } else {
                    set_pixel(&mut pixels, width, height, pt.0, pt.1, color_index);
                }
                prev = Some(pt);
            }
            StitchCommand::ColorChange | StitchCommand::Stop => {
                thread_index = (thread_index + 1).min(design.threads.len().saturating_sub(1));
                color_index = quantized_thread_index(design, thread_index);
                prev = None;
            }
            StitchCommand::Other(_) => {
                prev = None;
            }
        }
    }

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
    Ok(out)
}

pub fn render_preview_4bpp_auto(design: &Design) -> Result<(u8, u8, Vec<u8>)> {
    let mut drawable: Vec<&StitchPoint> = design
        .points
        .iter()
        .filter(|p| p.command.is_drawn_stitch())
        .collect();
    if drawable.is_empty() {
        drawable = design
            .points
            .iter()
            .filter(|p| p.command.is_positioning_move())
            .collect();
    }

    let (min_x, max_x, min_y, max_y) = if drawable.is_empty() {
        (0, 0, 0, 0)
    } else {
        (
            drawable.iter().map(|p| p.x).min().unwrap(),
            drawable.iter().map(|p| p.x).max().unwrap(),
            drawable.iter().map(|p| p.y).min().unwrap(),
            drawable.iter().map(|p| p.y).max().unwrap(),
        )
    };

    let span_x = (max_x - min_x).max(0);
    let span_y = (max_y - min_y).max(0);
    // Keep 1 mm/px up to 254 mm; scale proportionally above 254 mm (e.g. Mega Hoop) so nothing squashes.
    let max_span = span_x.max(span_y) as f64;
    let units_per_pixel = (SHV_PREVIEW_UNITS_PER_PIXEL as f64).max(max_span / 254.0);
    let width = ((span_x as f64 / units_per_pixel).ceil() as usize + 1).clamp(1, u8::MAX as usize);
    let height =
        ((span_y as f64 / units_per_pixel).ceil() as usize + 1).clamp(1, u8::MAX as usize);

    let to_pixel = |p: &StitchPoint| -> (i32, i32) {
        let px = ((p.x - min_x) as f64 / units_per_pixel).floor() as i32;
        let py = ((max_y - p.y) as f64 / units_per_pixel).floor() as i32;
        (
            px.clamp(0, width as i32 - 1),
            py.clamp(0, height as i32 - 1),
        )
    };

    let mut pixels = vec![0u8; width * height];
    let mut prev: Option<(i32, i32)> = None;
    let mut thread_index = 0usize;
    let mut color_index = quantized_thread_index(design, thread_index);
    for p in &design.points {
        match &p.command {
            StitchCommand::End => break,
            StitchCommand::Jump | StitchCommand::Trim => {
                prev = None;
            }
            StitchCommand::Stitch => {
                let pt = to_pixel(p);
                if let Some(prev_pt) = prev {
                    draw_line(
                        &mut pixels,
                        width,
                        height,
                        prev_pt.0,
                        prev_pt.1,
                        pt.0,
                        pt.1,
                        color_index,
                    );
                } else {
                    set_pixel(&mut pixels, width, height, pt.0, pt.1, color_index);
                }
                prev = Some(pt);
            }
            StitchCommand::ColorChange | StitchCommand::Stop => {
                thread_index = (thread_index + 1).min(design.threads.len().saturating_sub(1));
                color_index = quantized_thread_index(design, thread_index);
                prev = None;
            }
            StitchCommand::Other(_) => {
                prev = None;
            }
        }
    }

    let rotated = rotate_pixels_clockwise(&pixels, width, height);
    let rotated_width = height;
    let rotated_height = width;
    let stride = rotated_width.div_ceil(2);
    let mut out = Vec::with_capacity(rotated_height * stride);
    for y in 0..rotated_height {
        for x in (0..rotated_width).step_by(2) {
            let hi = rotated[y * rotated_width + x] & 0x0f;
            let lo = if x + 1 < rotated_width {
                rotated[y * rotated_width + x + 1] & 0x0f
            } else {
                0
            };
            out.push((hi << 4) | lo);
        }
    }

    Ok((rotated_width as u8, rotated_height as u8, out))
}

pub fn quantized_thread_index(design: &Design, index: usize) -> u8 {
    let Some(thread) = design.threads.get(index).or_else(|| design.threads.first()) else {
        return 1;
    };
    nearest_palette_value(thread.effective_rgb())
}

/// Map an sRGB thread color to the closest Designer 1 4bpp foreground palette index (`1..=15`).
///
/// Index `0` is the LCD amber background and is never returned. Neutrals stay in `{1, 10, 2}`
/// so grays do not drift into pink/mauve, while chromatic threads prioritize Oklab hue accuracy.
pub fn nearest_palette_value(rgb: Rgb) -> u8 {
    let (l, a, b) = rgb_to_oklab(rgb);
    if is_neutral_oklab(l, a, b) {
        return if l < 0.36 {
            1
        } else if l > 0.88 {
            2
        } else {
            10
        };
    }

    let h = b.atan2(a);
    [3usize, 4, 5, 6, 7, 8, 9, 11, 12, 13, 14, 15]
        .into_iter()
        .min_by(|&lhs, &rhs| {
            let dist = |idx: usize| {
                let [r, g, b_ch] = DESIGNER1_PALETTE[idx];
                let (lb, ab, bb) = rgb_to_oklab(Rgb::new(r, g, b_ch));
                let hb = bb.atan2(ab);
                let mut dh = (h - hb).abs();
                if dh > std::f64::consts::PI {
                    dh = std::f64::consts::TAU - dh;
                }
                0.5 * (l - lb).powi(2)
                    + 1.5 * ((a - ab).powi(2) + (b - bb).powi(2))
                    + 0.12 * dh.powi(2)
            };
            dist(lhs).total_cmp(&dist(rhs))
        })
        .map(|idx| idx as u8)
        .unwrap_or(1)
}

fn set_pixel(pixels: &mut [u8], width: usize, height: usize, x: i32, y: i32, value: u8) {
    if x >= 0 && y >= 0 && (x as usize) < width && (y as usize) < height {
        pixels[y as usize * width + x as usize] = value & 0x0f;
    }
}

fn draw_line(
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
        set_pixel(pixels, width, height, x0, y0, value);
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

#[derive(Debug, Clone)]
pub struct SvgPreviewOptions {
    pub width: f64,
    pub height: f64,
    pub show_jumps: bool,
    pub hoop_mm: Option<(f64, f64)>,
    /// Placement guides to draw over the stitches.
    pub guides: Arc<[Guide]>,
}

impl Default for SvgPreviewOptions {
    fn default() -> Self {
        Self {
            width: 1000.0,
            height: 1000.0,
            show_jumps: false,
            hoop_mm: None,
            guides: Arc::default(),
        }
    }
}

pub fn design_path_svg(design: &Design, svg_width: f64, svg_height: f64) -> String {
    render_design_svg(
        design,
        &SvgPreviewOptions {
            width: svg_width,
            height: svg_height,
            ..Default::default()
        },
    )
}

pub fn render_design_svg(design: &Design, options: &SvgPreviewOptions) -> String {
    let width = options.width.max(32.0);
    let height = options.height.max(32.0);
    let stats = design.stats();
    let bounds = frame_bounds(&stats, options.hoop_mm);
    let layers = render_design_svg_layers(
        design,
        &stats,
        bounds,
        (0.0, 0.0, width, height),
        16.0,
        options.show_jumps,
        options.hoop_mm,
        false,
        &options.guides,
    );
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" data-designer1-generated="preview" width="{width}" height="{height}" viewBox="0 0 {width} {height}">
  <rect width="100%" height="100%" fill="#f8fafc"/>
{layers}</svg>
"##
    )
}

pub fn render_sew_out_sheet_svg(design: &Design, shv_report: Option<&ShvReadbackReport>) -> String {
    render_sew_out_sheet_svg_with_brand(design, shv_report, crate::threads::ThreadBrand::None)
}

pub fn render_sew_out_sheet_svg_with_brand(
    design: &Design,
    shv_report: Option<&ShvReadbackReport>,
    thread_brand: crate::threads::ThreadBrand,
) -> String {
    let stats = design.stats();
    let metrics = design.stitch_metrics();
    let preflight = design.preflight();

    let sheet_w = 960.0_f64;
    let stop_count = design.threads.len().max(1);
    let preflight_notes_h = if preflight.issues.is_empty() {
        0.0
    } else {
        38.0 + preflight.issues.len() as f64 * 20.0 + 14.0
    };
    let sheet_h = 640.0 + stop_count as f64 * 34.0 + preflight_notes_h;

    let hoop_mm = match preflight.recommended_hoop.as_deref() {
        Some("100x100") => Some((100.0, 100.0)),
        Some("150x240") => Some((150.0, 240.0)),
        Some("150x360") => Some((150.0, 360.0)),
        _ => None,
    };
    let hoop_label = match preflight.recommended_hoop.as_deref() {
        Some("100x100") => "100 × 100 mm",
        Some("150x240") => "150 × 240 mm",
        Some("150x360") => "150 × 360 mm",
        _ => "Oversize (>150 × 360 mm)",
    };

    let errors = preflight
        .issues
        .iter()
        .filter(|i| i.severity == PreflightSeverity::Error)
        .count();
    let warnings = preflight
        .issues
        .iter()
        .filter(|i| i.severity == PreflightSeverity::Warning)
        .count();
    let (pill_bg, pill_fg, pill_text) = if errors > 0 {
        ("#fee2e2", "#b91c1c", format!("{errors} ERROR(S)"))
    } else if warnings > 0 {
        ("#fef3c7", "#b45309", format!("{warnings} WARNING(S)"))
    } else {
        ("#dcfce7", "#15803d", "READY".to_owned())
    };

    let record_text = shv_report
        .map(|r| r.total_records.to_string())
        .unwrap_or_else(|| "—".to_owned());
    let total_top_yd = metrics.top_thread_m * 1.093_613_3;
    let total_bob_yd = metrics.bobbin_thread_m * 1.093_613_3;

    let preview_box = (24.0, 146.0, 912.0, 380.0);
    let bounds = frame_bounds(&stats, hoop_mm);
    let preview_layers = render_design_svg_layers(
        design,
        &stats,
        bounds,
        preview_box,
        20.0,
        true,
        hoop_mm,
        true,
        &[],
    );

    let mut row_start_records = Vec::with_capacity(design.threads.len());
    if let Some(report) = shv_report {
        let mut cursor = 1usize;
        let mut row_iter = report.color_rows.iter();
        for idx in 0..design.threads.len() {
            let has_stitches = metrics
                .stops
                .get(idx)
                .map_or(true, |stop| stop.stitches > 0);
            if has_stitches && let Some(row) = row_iter.next() {
                row_start_records.push(Some(cursor));
                cursor += row.records as usize;
            } else {
                row_start_records.push(None);
            }
        }
    } else {
        row_start_records.resize(design.threads.len(), None);
    }

    let mut rows_svg = String::new();
    let table_y = 548.0_f64;
    for (idx, thread) in design.threads.iter().enumerate() {
        let y = table_y + 34.0 + idx as f64 * 34.0;
        let row_bg = if idx % 2 == 0 { "#ffffff" } else { "#f8fafc" };
        let src_rgb = thread.effective_rgb();
        let src_hex = src_rgb.to_hex();
        let shv = thread.shv_color();
        let shv_hex = shv.rgb.to_hex();
        let mut src_label = thread.display_name().to_owned();
        if let Some(brand) = thread.brand.as_deref() {
            if let Some(cat) = thread.catalog_number.as_deref() {
                src_label.push_str(&format!(" ({brand} {cat})"));
            } else {
                src_label.push_str(&format!(" ({brand})"));
            }
        } else if let Some(cat) = thread.catalog_number.as_deref() {
            src_label.push_str(&format!(" ({cat})"));
        } else if let Some(matched) = crate::threads::match_thread(src_rgb, thread_brand) {
            src_label = format!("{} · {} ({})", matched.short_code(), matched.name, src_label);
        }
        if src_label.chars().count() > 34 {
            src_label = format!("{}…", src_label.chars().take(33).collect::<String>());
        }
        let stop = metrics.stops.get(idx);
        let stop_stitches = stop.map_or(0, |s| s.stitches);
        let stop_top_m = stop.map_or(0.0, |s| s.top_thread_m);
        let stop_top_yd = stop_top_m * 1.093_613_3;
        let stop_time = format_svg_duration(stop.map_or(0.0, |s| s.sew_seconds));
        let start_rec = row_start_records
            .get(idx)
            .copied()
            .flatten()
            .map(|r| format!("@{r}"))
            .unwrap_or_else(|| "—".to_owned());

        let _ = writeln!(
            rows_svg,
            r##"  <rect x="24" y="{y:.1}" width="912" height="34" fill="{row_bg}" stroke="#e2e8f0" stroke-width="1"/>
  <text x="40" y="{ty:.1}" font-family="ui-monospace, monospace" font-size="12" font-weight="700" fill="#0f172a">#{num}</text>
  <rect x="86" y="{sy:.1}" width="16" height="16" rx="4" fill="{src_hex}" stroke="#64748b" stroke-width="1"/>
  <text x="110" y="{ty:.1}" font-family="system-ui, sans-serif" font-size="12" fill="#0f172a">{src_name}</text>
  <text x="345" y="{ty:.1}" font-family="ui-monospace, monospace" font-size="11" fill="#64748b">{src_hex}</text>
  <rect x="424" y="{sy:.1}" width="16" height="16" rx="4" fill="{shv_hex}" stroke="#64748b" stroke-width="1"/>
  <text x="448" y="{ty:.1}" font-family="system-ui, sans-serif" font-size="12" fill="#0f172a">#{shv_idx} {shv_name}</text>
  <text x="652" y="{ty:.1}" font-family="ui-monospace, monospace" font-size="12" fill="#0f172a" text-anchor="end">{stop_stitches}</text>
  <text x="808" y="{ty:.1}" font-family="ui-monospace, monospace" font-size="11" fill="#334155" text-anchor="end">{stop_top_m:.1}m ({stop_top_yd:.1}yd) · {stop_time}</text>
  <text x="920" y="{ty:.1}" font-family="ui-monospace, monospace" font-size="12" font-weight="600" fill="#0f172a" text-anchor="end">{start_rec}</text>"##,
            ty = y + 21.0,
            sy = y + 9.0,
            num = idx + 1,
            src_name = xml_escape(&src_label),
            shv_idx = shv.index,
            shv_name = xml_escape(shv.name),
        );
    }

    let mut notes_svg = String::new();
    if !preflight.issues.is_empty() {
        let notes_y = table_y + 34.0 + stop_count as f64 * 34.0 + 18.0;
        let box_h = 34.0 + preflight.issues.len() as f64 * 20.0;
        let _ = writeln!(
            notes_svg,
            r##"  <rect x="24" y="{notes_y:.1}" width="912" height="{box_h:.1}" rx="8" fill="#fffbeb" stroke="#f59e0b" stroke-width="1"/>
  <text x="40" y="{title_y:.1}" font-family="system-ui, sans-serif" font-size="11.5" font-weight="700" fill="#92400e">PREFLIGHT NOTES</text>"##,
            title_y = notes_y + 20.0,
        );
        for (i, issue) in preflight.issues.iter().enumerate() {
            let iy = notes_y + 40.0 + i as f64 * 20.0;
            let (tag, col) = match issue.severity {
                PreflightSeverity::Error => ("ERROR", "#b91c1c"),
                PreflightSeverity::Warning => ("WARN", "#b45309"),
                PreflightSeverity::Info => ("INFO", "#1d4ed8"),
            };
            let _ = writeln!(
                notes_svg,
                r##"  <text x="40" y="{iy:.1}" font-family="ui-monospace, monospace" font-size="11" font-weight="700" fill="{col}">[{tag}]</text>
  <text x="100" y="{iy:.1}" font-family="system-ui, sans-serif" font-size="11.5" fill="#1e293b">{msg}</text>"##,
                msg = xml_escape(&issue.message),
            );
        }
    }

    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" data-designer1-generated="preview" width="{sheet_w}" height="{sheet_h}" viewBox="0 0 {sheet_w} {sheet_h}">
  <defs>
    <clipPath id="preview_clip">
      <rect x="{px:.1}" y="{py:.1}" width="{pw:.1}" height="{ph:.1}" rx="8"/>
    </clipPath>
  </defs>
  <rect width="100%" height="100%" fill="#ffffff"/>
  <rect x="24" y="20" width="912" height="110" rx="10" fill="#f8fafc" stroke="#cbd5e1" stroke-width="1.2"/>
  <text x="42" y="50" font-family="system-ui, sans-serif" font-size="20" font-weight="700" fill="#0f172a">{design_name}</text>
  <rect x="780" y="32" width="138" height="26" rx="13" fill="{pill_bg}" stroke="{pill_fg}" stroke-width="1"/>
  <text x="849" y="49" font-family="system-ui, sans-serif" font-size="11" font-weight="700" fill="{pill_fg}" text-anchor="middle">{pill_text}</text>
  <text x="42" y="78" font-family="ui-monospace, monospace" font-size="12.5" fill="#334155">Size: {w_mm:.1} × {h_mm:.1} mm   ·   Hoop: {hoop_label}   ·   Stitches: {stitches}   ·   SHV Records: {record_text}   ·   Peak: {peak_d}/mm²</text>
  <text x="42" y="102" font-family="ui-monospace, monospace" font-size="12.5" fill="#334155">Color Changes: {changes}   ·   Est. Time: ~{est_time}   ·   Top: {top_m:.1} m ({total_top_yd:.1} yd)   ·   Bobbin: {bob_m:.1} m ({total_bob_yd:.1} yd)</text>
  <rect x="{px:.1}" y="{py:.1}" width="{pw:.1}" height="{ph:.1}" rx="8" fill="#f8fafc" stroke="#cbd5e1" stroke-width="1.2"/>
  <g clip-path="url(#preview_clip)">
{preview_layers}  </g>
  <rect x="24" y="{table_y:.1}" width="912" height="34" fill="#f1f5f9" stroke="#cbd5e1" stroke-width="1.2"/>
  <text x="40" y="{th:.1}" font-family="system-ui, sans-serif" font-size="11.5" font-weight="700" fill="#475569">STOP</text>
  <text x="86" y="{th:.1}" font-family="system-ui, sans-serif" font-size="11.5" font-weight="700" fill="#475569">SOURCE THREAD</text>
  <text x="424" y="{th:.1}" font-family="system-ui, sans-serif" font-size="11.5" font-weight="700" fill="#475569">DESIGNER 1 SHV COLOR</text>
  <text x="652" y="{th:.1}" font-family="system-ui, sans-serif" font-size="11.5" font-weight="700" fill="#475569" text-anchor="end">STITCHES</text>
  <text x="808" y="{th:.1}" font-family="system-ui, sans-serif" font-size="11.5" font-weight="700" fill="#475569" text-anchor="end">THREAD / TIME</text>
  <text x="920" y="{th:.1}" font-family="system-ui, sans-serif" font-size="11.5" font-weight="700" fill="#475569" text-anchor="end">START REC</text>
{rows_svg}{notes_svg}</svg>
"##,
        px = preview_box.0,
        py = preview_box.1,
        pw = preview_box.2,
        ph = preview_box.3,
        design_name = xml_escape(&design.name),
        w_mm = stats.width as f64 * 0.1,
        h_mm = stats.height as f64 * 0.1,
        hoop_label = xml_escape(hoop_label),
        stitches = stats.stitches,
        peak_d = preflight.peak_density_per_mm2,
        changes = metrics.color_changes,
        est_time = format_svg_duration(metrics.total_seconds),
        top_m = metrics.top_thread_m,
        bob_m = metrics.bobbin_thread_m,
        th = table_y + 21.0,
    )
}

fn frame_bounds(stats: &crate::model::DesignStats, hoop_mm: Option<(f64, f64)>) -> [i32; 4] {
    if let Some((hw_mm, hh_mm)) = hoop_mm {
        let half_w = (hw_mm * 5.0).round() as i32;
        let half_h = (hh_mm * 5.0).round() as i32;
        [
            stats.left.min(-half_w),
            stats.right.max(half_w),
            stats.bottom.min(-half_h),
            stats.top.max(half_h),
        ]
    } else {
        [stats.left, stats.right, stats.bottom, stats.top]
    }
}

#[allow(clippy::too_many_arguments)]
fn render_design_svg_layers(
    design: &Design,
    stats: &crate::model::DesignStats,
    bounds: [i32; 4],
    box_rect: (f64, f64, f64, f64),
    pad: f64,
    show_jumps: bool,
    hoop_mm: Option<(f64, f64)>,
    show_cm_grid: bool,
    guides: &[Guide],
) -> String {
    let [left, right, bottom, top] = bounds;
    let (bx, by, bw, bh) = box_rect;
    let span_x = (right - left).max(1) as f64;
    let span_y = (top - bottom).max(1) as f64;
    let usable_w = (bw - 2.0 * pad).max(1.0);
    let usable_h = (bh - 2.0 * pad).max(1.0);
    let scale = (usable_w / span_x).min(usable_h / span_y);
    let drawn_w = span_x * scale;
    let drawn_h = span_y * scale;
    let offset_x = bx + pad + (usable_w - drawn_w) / 2.0;
    let offset_y = by + pad + (usable_h - drawn_h) / 2.0;

    let map = |x: i32, y: i32| -> (f64, f64) {
        let sx = (x - left) as f64 * scale + offset_x;
        let sy = (top - y) as f64 * scale + offset_y;
        (sx, sy)
    };

    let mut out = String::new();
    if show_cm_grid {
        const CM_UNITS: i32 = 100;
        let gl = (left / CM_UNITS - 1) * CM_UNITS;
        let gr = (right / CM_UNITS + 1) * CM_UNITS;
        let gb = (bottom / CM_UNITS - 1) * CM_UNITS;
        let gt = (top / CM_UNITS + 1) * CM_UNITS;
        let mut x = gl;
        while x <= gr {
            let (sx, _) = map(x, 0);
            if sx >= bx && sx <= bx + bw {
                let stroke = if x == 0 { "#cbd5e1" } else { "#e2e8f0" };
                let _ = writeln!(
                    out,
                    r##"  <line x1="{sx:.2}" y1="{by:.2}" x2="{sx:.2}" y2="{y2:.2}" stroke="{stroke}" stroke-width="1"/>"##,
                    y2 = by + bh
                );
            }
            x += CM_UNITS;
        }
        let mut y = gb;
        while y <= gt {
            let (_, sy) = map(0, y);
            if sy >= by && sy <= by + bh {
                let stroke = if y == 0 { "#cbd5e1" } else { "#e2e8f0" };
                let _ = writeln!(
                    out,
                    r##"  <line x1="{bx:.2}" y1="{sy:.2}" x2="{x2:.2}" y2="{sy:.2}" stroke="{stroke}" stroke-width="1"/>"##,
                    x2 = bx + bw
                );
            }
            y += CM_UNITS;
        }
    }

    if let Some((hw_mm, hh_mm)) = hoop_mm {
        let half_w = (hw_mm * 5.0).round() as i32;
        let half_h = (hh_mm * 5.0).round() as i32;
        let (hx0, hy0) = map(-half_w, half_h);
        let (hx1, hy1) = map(half_w, -half_h);
        let fits = stats.left >= -half_w
            && stats.right <= half_w
            && stats.bottom >= -half_h
            && stats.top <= half_h;
        let hoop_color = if fits { "#10b981" } else { "#ef4444" };
        let (ox, oy) = map(0, 0);
        let _ = writeln!(
            out,
            r##"  <line x1="{x0:.2}" y1="{oy:.2}" x2="{x1:.2}" y2="{oy:.2}" stroke="#94a3b8" stroke-width="1"/>
  <line x1="{ox:.2}" y1="{y0:.2}" x2="{ox:.2}" y2="{y1:.2}" stroke="#94a3b8" stroke-width="1"/>
  <rect x="{hx0:.2}" y="{hy0:.2}" width="{hw:.2}" height="{hh:.2}" rx="6" fill="none" stroke="{hoop_color}" stroke-width="1.5" stroke-dasharray="6 4"/>"##,
            x0 = ox - 7.0,
            x1 = ox + 7.0,
            y0 = oy - 7.0,
            y1 = oy + 7.0,
            hw = (hx1 - hx0).max(1.0),
            hh = (hy1 - hy0).max(1.0),
        );
    }

    let mut stops: Vec<(usize, usize, String)> = Vec::new();
    let mut current_d = String::new();
    let mut jump_d = String::new();
    let mut pen_down = false;
    let mut prev_pos: Option<(f64, f64)> = None;
    let mut stop_counter = 0usize;
    let mut thread_idx = 0usize;

    for p in &design.points {
        match &p.command {
            StitchCommand::End => break,
            StitchCommand::Jump | StitchCommand::Trim => {
                let (x, y) = map(p.x, p.y);
                if show_jumps && let Some((px, py)) = prev_pos {
                    let _ = write!(jump_d, "M {px:.2} {py:.2} L {x:.2} {y:.2} ");
                }
                prev_pos = Some((x, y));
                pen_down = false;
            }
            StitchCommand::Stitch => {
                let (x, y) = map(p.x, p.y);
                if pen_down {
                    let _ = write!(current_d, "L {x:.2} {y:.2} ");
                } else {
                    let _ = write!(current_d, "M {x:.2} {y:.2} ");
                    pen_down = true;
                }
                prev_pos = Some((x, y));
            }
            StitchCommand::ColorChange | StitchCommand::Stop => {
                if !current_d.is_empty() {
                    stops.push((stop_counter, thread_idx, std::mem::take(&mut current_d)));
                }
                stop_counter += 1;
                thread_idx = (thread_idx + 1).min(design.threads.len().saturating_sub(1));
                pen_down = false;
            }
            StitchCommand::Other(_) => {
                pen_down = false;
                prev_pos = None;
            }
        }
    }
    if !current_d.is_empty() {
        stops.push((stop_counter, thread_idx, current_d));
    }

    for (stop_idx, t_idx, d) in stops {
        let rgb = design
            .threads
            .get(t_idx)
            .or_else(|| design.threads.first())
            .map(|t| t.effective_rgb())
            .unwrap_or(Rgb::new(0, 0, 0));
        let hex = rgb.to_hex();
        let _ = writeln!(out, r#"  <g id="stop-{}">"#, stop_idx + 1);
        if rgb.r > 232 && rgb.g > 232 && rgb.b > 232 {
            let _ = writeln!(
                out,
                r##"    <path d="{d}" fill="none" stroke="#94a3b8" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"/>"##
            );
        }
        let _ = writeln!(
            out,
            r#"    <path d="{d}" fill="none" stroke="{hex}" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"/>"#
        );
        let _ = writeln!(out, "  </g>");
    }

    if show_jumps && !jump_d.is_empty() {
        let _ = writeln!(
            out,
            r##"  <path d="{jump_d}" fill="none" stroke="#dc2626" stroke-width="0.9" stroke-dasharray="4 3" opacity="0.65" stroke-linecap="round"/>"##
        );
    }

    if !guides.is_empty() {
        let _ = writeln!(out, r#"  <g id="guides">"#);
        for guide in guides {
            let mut d = String::new();
            for (i, &[x, y]) in guide.points.iter().enumerate() {
                let sx = (f64::from(x) - f64::from(left)) * scale + offset_x;
                let sy = (f64::from(top) - f64::from(y)) * scale + offset_y;
                let _ = write!(d, "{} {sx:.2} {sy:.2} ", if i == 0 { 'M' } else { 'L' });
            }
            if guide.closed {
                d.push('Z');
            }
            let (fill, opacity) = guide
                .fill
                .map_or(("none".to_owned(), 0.0), |(rgb, a)| (rgb.to_hex(), a));
            let _ = writeln!(
                out,
                r#"    <path d="{d}" fill="{fill}" fill-opacity="{opacity}" stroke="{}" stroke-width="1.5" stroke-dasharray="6 3"/>"#,
                guide.color.to_hex()
            );
        }
        let _ = writeln!(out, "  </g>");
    }

    out
}

fn format_svg_duration(seconds: f64) -> String {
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

fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreground_palette_entries_self_match() {
        for (idx, [r, g, b]) in DESIGNER1_PALETTE.iter().enumerate().skip(1) {
            assert_eq!(
                nearest_palette_value(Rgb::new(*r, *g, *b)),
                idx as u8,
                "palette index {idx} did not self-match"
            );
        }
    }

    #[test]
    fn never_returns_background_index_zero() {
        let [r, g, b] = DESIGNER1_PALETTE[0];
        let matched = nearest_palette_value(Rgb::new(r, g, b));
        assert_ne!(matched, 0);
        assert_eq!(matched, 9);
    }

    #[test]
    fn grays_stay_gray_instead_of_drifting_to_pink_or_mauve() {
        for hex in ["#878787", "#9d9d9d", "#a8a8a8", "#c0c0c0", "#cccccc"] {
            let rgb = Rgb::parse(hex).unwrap();
            assert_eq!(nearest_palette_value(rgb), 10, "for {hex}");
        }
        assert_eq!(nearest_palette_value(Rgb::parse("#000000").unwrap()), 1);
        assert_eq!(nearest_palette_value(Rgb::parse("#333333").unwrap()), 1);
        assert_eq!(nearest_palette_value(Rgb::parse("#f5f5f5").unwrap()), 2);
        assert_eq!(nearest_palette_value(Rgb::parse("#ffffff").unwrap()), 2);
    }

    #[test]
    fn chromatic_colors_preserve_hue_family() {
        assert_eq!(nearest_palette_value(Rgb::parse("#a8d8f0").unwrap()), 3);
        assert_eq!(nearest_palette_value(Rgb::parse("#ffcddc").unwrap()), 14);
        assert_eq!(nearest_palette_value(Rgb::parse("#904f1d").unwrap()), 12);
    }

    #[test]
    fn render_design_svg_emits_color_stops_white_casing_jumps_and_hoop() {
        use crate::model::Thread;
        use crate::shv::{ShvOptions, build_shv, parse_generated_shv};
        let design = Design {
            name: "Multi & <Test>".to_owned(),
            threads: vec![
                Thread::from_parts(
                    Some("#ffffff".to_owned()),
                    Some("Snow White".to_owned()),
                    None,
                    None,
                ),
                Thread::from_parts(
                    Some("#f20000".to_owned()),
                    Some("Ruby".to_owned()),
                    None,
                    None,
                ),
            ],
            points: vec![
                StitchPoint {
                    x: 0,
                    y: 0,
                    command: StitchCommand::Jump,
                },
                StitchPoint {
                    x: 0,
                    y: 0,
                    command: StitchCommand::Stitch,
                },
                StitchPoint {
                    x: 40,
                    y: 0,
                    command: StitchCommand::Stitch,
                },
                StitchPoint {
                    x: 40,
                    y: 0,
                    command: StitchCommand::ColorChange,
                },
                StitchPoint {
                    x: 100,
                    y: 50,
                    command: StitchCommand::Jump,
                },
                StitchPoint {
                    x: 100,
                    y: 50,
                    command: StitchCommand::Stitch,
                },
                StitchPoint {
                    x: 100,
                    y: 90,
                    command: StitchCommand::Stitch,
                },
                StitchPoint {
                    x: 0,
                    y: 0,
                    command: StitchCommand::End,
                },
            ],
        };

        let svg = render_design_svg(
            &design,
            &SvgPreviewOptions {
                width: 800.0,
                height: 800.0,
                show_jumps: true,
                hoop_mm: Some((100.0, 100.0)),
                guides: [Guide {
                    points: vec![[0.0, 0.0], [100.0, 0.0], [100.0, 50.0]],
                    closed: true,
                    color: Rgb::new(0, 128, 0),
                    fill: Some((Rgb::new(200, 0, 0), 0.25)),
                }]
                .into(),
            },
        );
        assert!(svg.contains(r#"<g id="stop-1">"#));
        assert!(svg.contains(r#"<g id="stop-2">"#));
        assert!(svg.contains(r##"stroke="#94a3b8""##));
        assert!(svg.contains(r##"stroke="#ffffff""##));
        assert!(svg.contains(r##"stroke="#f20000""##));
        assert!(svg.contains(r##"stroke="#dc2626""##));
        assert!(svg.contains(r##"stroke="#10b981""##));
        assert!(svg.contains(r##"fill="#c80000" fill-opacity="0.25" stroke="#008000""##));

        let shv = build_shv(&design, &ShvOptions::default()).unwrap();
        let report = parse_generated_shv(&shv).unwrap();
        let sheet = render_sew_out_sheet_svg(&design, Some(&report));
        assert!(sheet.contains("Multi &amp; &lt;Test&gt;"));
        assert!(sheet.contains("Snow White"));
        assert!(sheet.contains("#12 White"));
        assert!(sheet.contains("#3 Red"));
        assert!(sheet.contains("READY"));
        assert!(sheet.contains("@1"));
    }
}
