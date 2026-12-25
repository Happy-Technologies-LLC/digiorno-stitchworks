use crate::color::{
    Rgb, SHV_BLACK, ShvColor, nearest_shv_color, shv_color_by_index, shv_color_by_name,
};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputYAxis {
    /// SVG/screen coordinates: +Y moves down the page/screen. This is the normal Ink/Stitch JSON export convention.
    Down,
    /// Cartesian coordinates: +Y moves up.
    Up,
}

impl Default for InputYAxis {
    fn default() -> Self {
        Self::Down
    }
}

impl fmt::Display for InputYAxis {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Down => write!(f, "down"),
            Self::Up => write!(f, "up"),
        }
    }
}

impl FromStr for InputYAxis {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "down" | "svg" | "screen" => Ok(Self::Down),
            "up" | "cartesian" => Ok(Self::Up),
            other => Err(format!("unknown Y axis mode {other:?}; use 'down' or 'up'")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SignatureMode {
    /// Write the 86-byte official Viking notice observed in public notes.
    Official,
    /// Write 86 zero bytes, matching the Embird-generated samples we inspected.
    Zero,
}

impl Default for SignatureMode {
    fn default() -> Self {
        Self::Official
    }
}

impl fmt::Display for SignatureMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Official => write!(f, "official"),
            Self::Zero => write!(f, "zero"),
        }
    }
}

impl FromStr for SignatureMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "official" | "viking" => Ok(Self::Official),
            "zero" | "zeros" | "embird" => Ok(Self::Zero),
            other => Err(format!(
                "unknown signature mode {other:?}; use 'official' or 'zero'"
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Thread {
    #[serde(default)]
    pub rgb: Option<Rgb>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub shv_color_index: Option<u8>,
    #[serde(default)]
    pub shv_color_name: Option<String>,
    #[serde(default)]
    pub catalog_number: Option<String>,
    #[serde(default)]
    pub brand: Option<String>,
}

impl Thread {
    /// Construct a normalized [`Thread`] from raw metadata, resolving its RGB and SHV color.
    pub fn from_parts(
        color: Option<String>,
        description: Option<String>,
        catalog_number: Option<String>,
        brand: Option<String>,
    ) -> Self {
        let trimmed_color = clean_optional_string(color);
        let trimmed_desc = clean_optional_string(description);
        let catalog_number = clean_optional_string(catalog_number);
        let brand = clean_optional_string(brand);

        let rgb = trimmed_color.as_deref().and_then(Rgb::parse);
        let normalized_color = rgb.map(Rgb::to_hex).or(trimmed_color);
        let shv_color = rgb
            .map(nearest_shv_color)
            .or_else(|| trimmed_desc.as_deref().and_then(shv_color_by_name))
            .unwrap_or(SHV_BLACK);
        let description = trimmed_desc.or_else(|| Some(shv_color.name.to_owned()));

        Self {
            rgb,
            color: normalized_color,
            description,
            shv_color_index: Some(shv_color.index),
            shv_color_name: Some(shv_color.name.to_owned()),
            catalog_number,
            brand,
        }
    }

    /// Return the parsed RGB value from `rgb` or `color`, if available.
    pub fn resolved_rgb(&self) -> Option<Rgb> {
        self.rgb
            .or_else(|| self.color.as_deref().and_then(Rgb::parse))
    }

    /// Return the automatic SHV palette color derived from RGB or thread description.
    pub fn default_shv_color(&self) -> ShvColor {
        self.resolved_rgb()
            .map(nearest_shv_color)
            .or_else(|| self.description.as_deref().and_then(shv_color_by_name))
            .unwrap_or(SHV_BLACK)
    }

    /// Return the resolved SHV palette color entry for this thread.
    pub fn shv_color(&self) -> ShvColor {
        self.shv_color_index
            .and_then(shv_color_by_index)
            .unwrap_or_else(|| self.default_shv_color())
    }

    /// Return true when an explicit SHV palette color override differs from the automatic match.
    pub fn has_shv_override(&self) -> bool {
        self.shv_color_index
            .is_some_and(|idx| idx != self.default_shv_color().index)
    }

    /// Clone this thread with an explicit SHV palette index override.
    pub fn with_shv_override(&self, index: u8) -> Option<Self> {
        let color = shv_color_by_index(index)?;
        let mut next = self.clone();
        next.shv_color_index = Some(color.index);
        next.shv_color_name = Some(color.name.to_owned());
        Some(next)
    }

    /// Clear any manual SHV color override and revert to the automatic match.
    pub fn reset_shv_override(&mut self) {
        let default_color = self.default_shv_color();
        self.shv_color_index = Some(default_color.index);
        self.shv_color_name = Some(default_color.name.to_owned());
    }

    /// Return the thread's RGB color, falling back to its resolved SHV color.
    pub fn effective_rgb(&self) -> Rgb {
        self.resolved_rgb().unwrap_or_else(|| self.shv_color().rgb)
    }

    /// Return a non-empty human-readable name for this thread.
    pub fn display_name(&self) -> &str {
        self.description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.shv_color_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| self.shv_color().name)
    }
}

fn clean_optional_string(value: Option<String>) -> Option<String> {
    value.and_then(|s| {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StitchCommand {
    Stitch,
    Jump,
    Trim,
    ColorChange,
    Stop,
    End,
    Other(String),
}

impl StitchCommand {
    pub fn from_inkstitch_str(value: &str) -> Self {
        let normalized = value.trim().to_ascii_uppercase();
        let command = normalized.split_whitespace().next().unwrap_or("");
        match command {
            "STITCH" => Self::Stitch,
            "JUMP" => Self::Jump,
            "TRIM" => Self::Trim,
            "COLOR" | "COLOR_CHANGE" | "COLORCHANGE" => Self::ColorChange,
            "STOP" => Self::Stop,
            "END" => Self::End,
            _ => Self::Other(normalized),
        }
    }

    pub fn is_drawn_stitch(&self) -> bool {
        matches!(self, Self::Stitch)
    }

    pub fn is_positioning_move(&self) -> bool {
        matches!(self, Self::Stitch | Self::Jump | Self::Trim)
    }
}

impl fmt::Display for StitchCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stitch => write!(f, "STITCH"),
            Self::Jump => write!(f, "JUMP"),
            Self::Trim => write!(f, "TRIM"),
            Self::ColorChange => write!(f, "COLOR_CHANGE"),
            Self::Stop => write!(f, "STOP"),
            Self::End => write!(f, "END"),
            Self::Other(s) => write!(f, "{s}"),
        }
    }
}

/// A normalized point in centered Cartesian 0.1 mm-ish units: +X right, +Y up.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StitchPoint {
    pub x: i32,
    pub y: i32,
    pub command: StitchCommand,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Design {
    pub name: String,
    pub threads: Vec<Thread>,
    pub points: Vec<StitchPoint>,
}

impl Design {
    pub fn stats(&self) -> DesignStats {
        let mut min_x = i32::MAX;
        let mut max_x = i32::MIN;
        let mut min_y = i32::MAX;
        let mut max_y = i32::MIN;
        let mut stitches = 0usize;
        let mut jumps = 0usize;
        let mut trims = 0usize;
        let mut color_changes = 0usize;
        let mut ends = 0usize;

        for point in &self.points {
            if point.command.is_positioning_move() {
                min_x = min_x.min(point.x);
                max_x = max_x.max(point.x);
                min_y = min_y.min(point.y);
                max_y = max_y.max(point.y);
            }
            match &point.command {
                StitchCommand::Stitch => stitches += 1,
                StitchCommand::Jump => jumps += 1,
                StitchCommand::Trim => trims += 1,
                StitchCommand::ColorChange | StitchCommand::Stop => color_changes += 1,
                StitchCommand::End => ends += 1,
                StitchCommand::Other(_) => {}
            }
        }

        if min_x == i32::MAX {
            min_x = 0;
            max_x = 0;
            min_y = 0;
            max_y = 0;
        }

        DesignStats {
            point_count: self.points.len(),
            thread_count: self.threads.len(),
            stitches,
            jumps,
            trims,
            color_changes,
            ends,
            left: min_x,
            right: max_x,
            bottom: min_y,
            top: max_y,
            width: max_x - min_x,
            height: max_y - min_y,
        }
    }

    /// Estimate stitch geometry, thread consumption, and sewing duration for this design.
    pub fn stitch_metrics(&self) -> StitchMetrics {
        const SECONDS_PER_STITCH: f64 = 0.10;
        const LONG_STITCH_THRESHOLD_MM: f64 = 4.0;
        const EXTRA_SECONDS_PER_LONG_MM: f64 = 0.012;
        const SECONDS_PER_JUMP_GROUP: f64 = 1.5;
        const SECONDS_PER_COLOR_CHANGE: f64 = 45.0;
        const TOP_THREAD_LENGTH_FACTOR: f64 = 1.3;
        const TOP_THREAD_PER_STITCH_MM: f64 = 0.5;
        const STOP_TAIL_MM: f64 = 100.0;
        const JUMP_TAIL_MM: f64 = 50.0;
        const BOBBIN_RATIO: f64 = 0.35;

        let mut stops = vec![ThreadStopMetrics::default(); self.threads.len().max(1)];
        let mut thread_idx = 0usize;
        let mut prev: Option<(i32, i32)> = None;
        let mut in_jump_group = false;
        let mut color_changes = 0usize;
        let mut max_stitch_mm = 0.0_f64;

        for point in &self.points {
            match &point.command {
                StitchCommand::End => break,
                StitchCommand::Stitch => {
                    let stop = &mut stops[thread_idx];
                    if let Some((px, py)) = prev {
                        let len_mm = ((point.x - px) as f64).hypot((point.y - py) as f64) * 0.1;
                        stop.stitch_path_mm += len_mm;
                        max_stitch_mm = max_stitch_mm.max(len_mm);
                        stop.sew_seconds += SECONDS_PER_STITCH
                            + EXTRA_SECONDS_PER_LONG_MM
                                * (len_mm - LONG_STITCH_THRESHOLD_MM).max(0.0);
                    } else {
                        stop.sew_seconds += SECONDS_PER_STITCH;
                    }
                    stop.stitches += 1;
                    prev = Some((point.x, point.y));
                    in_jump_group = false;
                }
                StitchCommand::Jump | StitchCommand::Trim => {
                    let stop = &mut stops[thread_idx];
                    if !in_jump_group {
                        stop.jump_groups += 1;
                        stop.sew_seconds += SECONDS_PER_JUMP_GROUP;
                        in_jump_group = true;
                    }
                    prev = Some((point.x, point.y));
                }
                StitchCommand::ColorChange | StitchCommand::Stop => {
                    color_changes += 1;
                    thread_idx = (thread_idx + 1).min(stops.len().saturating_sub(1));
                    prev = None;
                    in_jump_group = false;
                }
                StitchCommand::Other(_) => {
                    prev = None;
                    in_jump_group = false;
                }
            }
        }

        let mut total_stitches = 0usize;
        let mut total_jump_groups = 0usize;
        let mut total_path_mm = 0.0_f64;
        let mut total_top_m = 0.0_f64;
        let mut total_bobbin_m = 0.0_f64;
        let mut sew_seconds = 0.0_f64;

        for stop in &mut stops {
            if stop.stitches > 0 {
                let top_mm = TOP_THREAD_LENGTH_FACTOR * stop.stitch_path_mm
                    + TOP_THREAD_PER_STITCH_MM * (stop.stitches as f64)
                    + STOP_TAIL_MM
                    + JUMP_TAIL_MM * (stop.jump_groups as f64);
                stop.top_thread_m = top_mm / 1000.0;
                stop.bobbin_thread_m = stop.top_thread_m * BOBBIN_RATIO;
            }
            total_stitches += stop.stitches;
            total_jump_groups += stop.jump_groups;
            total_path_mm += stop.stitch_path_mm;
            total_top_m += stop.top_thread_m;
            total_bobbin_m += stop.bobbin_thread_m;
            sew_seconds += stop.sew_seconds;
        }

        let color_change_seconds = color_changes as f64 * SECONDS_PER_COLOR_CHANGE;
        let avg_stitch_mm = if total_stitches > 0 {
            total_path_mm / total_stitches as f64
        } else {
            0.0
        };

        StitchMetrics {
            stitches: total_stitches,
            jump_groups: total_jump_groups,
            color_changes,
            avg_stitch_mm,
            max_stitch_mm,
            stitch_path_m: total_path_mm / 1000.0,
            top_thread_m: total_top_m,
            bobbin_thread_m: total_bobbin_m,
            sew_seconds,
            color_change_seconds,
            total_seconds: sew_seconds + color_change_seconds,
            stops,
        }
    }

    /// Run Designer 1 machine readiness and stitch-quality preflight checks.
    pub fn preflight(&self) -> DesignPreflight {
        let stats = self.stats();
        let fits_standard_100 =
            stats.left >= -500 && stats.right <= 500 && stats.bottom >= -500 && stats.top <= 500;
        let fits_large_150x240 =
            stats.left >= -750 && stats.right <= 750 && stats.bottom >= -1200 && stats.top <= 1200;
        let fits_mega_150x360 =
            stats.left >= -750 && stats.right <= 750 && stats.bottom >= -1800 && stats.top <= 1800;

        // Check whether rotating 90° improves hoop fit (common for landscape designs on the 150×240 hoop).
        let rot_fits_large =
            stats.bottom >= -750 && stats.top <= 750 && stats.left >= -1200 && stats.right <= 1200;
        let rot_fits_mega =
            stats.bottom >= -750 && stats.top <= 750 && stats.left >= -1800 && stats.right <= 1800;
        let fits_rotated_90_hoop = if !fits_large_150x240 && rot_fits_large {
            Some("150x240".to_owned())
        } else if !fits_mega_150x360 && rot_fits_mega {
            Some("150x360".to_owned())
        } else {
            None
        };

        let (recommended_hoop, hoop_margin_mm) = if fits_standard_100 {
            let margin = [500 - stats.right, stats.left + 500, 500 - stats.top, stats.bottom + 500]
                .into_iter()
                .min()
                .unwrap_or(0) as f64
                * 0.1;
            (Some("100x100".to_owned()), Some(margin))
        } else if fits_large_150x240 {
            let margin = [
                750 - stats.right,
                stats.left + 750,
                1200 - stats.top,
                stats.bottom + 1200,
            ]
            .into_iter()
            .min()
            .unwrap_or(0) as f64
                * 0.1;
            (Some("150x240".to_owned()), Some(margin))
        } else if fits_mega_150x360 {
            let margin = [
                750 - stats.right,
                stats.left + 750,
                1800 - stats.top,
                stats.bottom + 1800,
            ]
            .into_iter()
            .min()
            .unwrap_or(0) as f64
                * 0.1;
            (Some("150x360".to_owned()), Some(margin))
        } else {
            (None, None)
        };

        let mut stop_stitches = vec![0usize; self.threads.len().max(1)];
        let mut thread_idx = 0usize;
        let mut prev: Option<(i32, i32)> = None;
        let mut just_jumped = false;
        let mut long_stitch_count_7mm = 0usize;
        let mut split_stitch_count_12_7mm = 0usize;
        let mut max_stitch_mm = 0.0_f64;
        let mut max_stitch_at_mm = None;
        let mut max_stitch_point_idx = None;
        let mut short_stitch_count_0_3mm = 0usize;
        let mut dense_knot_clusters = 0usize;
        let mut first_knot_at_mm = None;
        let mut first_knot_point_idx = None;
        let mut short_run = 0usize;

        for (pt_idx, point) in self.points.iter().enumerate() {
            match &point.command {
                StitchCommand::End => break,
                StitchCommand::Stitch => {
                    stop_stitches[thread_idx] += 1;
                    if let Some((px, py)) = prev {
                        let dx = (point.x - px).abs();
                        let dy = (point.y - py).abs();
                        let len_mm = ((point.x - px) as f64).hypot((point.y - py) as f64) * 0.1;
                        // Skip the zero-length needle-drop anchor right after a Jump/Trim when tracking short runs.
                        let is_jump_anchor = just_jumped && len_mm == 0.0;
                        if len_mm > max_stitch_mm {
                            max_stitch_mm = len_mm;
                            max_stitch_at_mm = Some((point.x as f64 * 0.1, point.y as f64 * 0.1));
                            max_stitch_point_idx = Some(pt_idx);
                        }
                        if len_mm > 7.0 {
                            long_stitch_count_7mm += 1;
                        }
                        if dx > 127 || dy > 127 {
                            split_stitch_count_12_7mm += 1;
                        }
                        if len_mm > 0.0 && len_mm < 0.3 {
                            short_stitch_count_0_3mm += 1;
                        }
                        if !is_jump_anchor {
                            if len_mm < 0.35 {
                                short_run += 1;
                                if short_run == 4 {
                                    dense_knot_clusters += 1;
                                    if first_knot_at_mm.is_none() {
                                        first_knot_at_mm =
                                            Some((point.x as f64 * 0.1, point.y as f64 * 0.1));
                                        first_knot_point_idx = Some(pt_idx);
                                    }
                                }
                            } else {
                                short_run = 0;
                            }
                        }
                    }
                    prev = Some((point.x, point.y));
                    just_jumped = false;
                }
                StitchCommand::Jump | StitchCommand::Trim => {
                    prev = Some((point.x, point.y));
                    just_jumped = true;
                    short_run = 0;
                }
                StitchCommand::ColorChange | StitchCommand::Stop => {
                    thread_idx = (thread_idx + 1).min(stop_stitches.len().saturating_sub(1));
                    prev = None;
                    just_jumped = false;
                    short_run = 0;
                }
                StitchCommand::Other(_) => {
                    prev = None;
                    just_jumped = false;
                    short_run = 0;
                }
            }
        }

        let total_stitches: usize = stop_stitches.iter().sum();
        let mut duplicate_adjacent_shv_stops = Vec::new();
        for k in 1..self.threads.len() {
            let prev_has = stop_stitches.get(k - 1).copied().unwrap_or(0) > 0;
            let curr_has = stop_stitches.get(k).copied().unwrap_or(0) > 0;
            if prev_has
                && curr_has
                && self.threads[k - 1].shv_color().index == self.threads[k].shv_color().index
            {
                duplicate_adjacent_shv_stops.push(k + 1);
            }
        }

        let density = crate::density::DensityMap::from_design(self);
        let metrics = self.stitch_metrics();

        let mut issues = Vec::new();
        if total_stitches == 0 {
            issues.push(PreflightIssue {
                severity: PreflightSeverity::Error,
                code: "no_stitches".to_owned(),
                message: "Design contains no stitches.".to_owned(),
                at_mm: None,
                point_index: None,
            });
        }
        if !fits_mega_150x360 {
            let hint = fits_rotated_90_hoop
                .as_deref()
                .map(|h| format!(" Rotating 90° fits the {h} mm hoop."))
                .unwrap_or_default();
            issues.push(PreflightIssue {
                severity: PreflightSeverity::Error,
                code: "exceeds_mega_hoop".to_owned(),
                message: format!(
                    "Design ({:.1} × {:.1} mm) exceeds the 150 × 360 mm Mega Hoop.{hint}",
                    stats.width as f64 * 0.1,
                    stats.height as f64 * 0.1
                ),
                at_mm: None,
                point_index: None,
            });
        } else if !fits_large_150x240 {
            let hint = fits_rotated_90_hoop
                .as_deref()
                .map(|h| format!(" Rotate 90° to fit the standard {h} mm hoop."))
                .unwrap_or_default();
            issues.push(PreflightIssue {
                severity: PreflightSeverity::Info,
                code: "requires_mega_hoop".to_owned(),
                message: format!(
                    "Requires the multi-position 150 × 360 mm Mega Hoop.{hint}"
                ),
                at_mm: None,
                point_index: None,
            });
        } else if let Some(margin) = hoop_margin_mm
            && margin < 2.5
            && let Some(hoop) = recommended_hoop.as_deref()
        {
            issues.push(PreflightIssue {
                severity: PreflightSeverity::Info,
                code: "tight_hoop_margin".to_owned(),
                message: format!(
                    "Tight {margin:.1} mm clearance inside {hoop} mm hoop (check presser foot clearance)."
                ),
                at_mm: None,
                point_index: None,
            });
        }
        if split_stitch_count_12_7mm > 0 {
            issues.push(PreflightIssue {
                severity: PreflightSeverity::Warning,
                code: "split_stitches".to_owned(),
                message: format!(
                    "{split_stitch_count_12_7mm} stitch(es) exceed 12.7 mm and will be auto-split in SHV."
                ),
                at_mm: max_stitch_at_mm,
                point_index: max_stitch_point_idx,
            });
        }
        if long_stitch_count_7mm > 0 {
            issues.push(PreflightIssue {
                severity: PreflightSeverity::Warning,
                code: "long_stitches".to_owned(),
                message: format!(
                    "{long_stitch_count_7mm} stitch(es) exceed 7.0 mm (max {max_stitch_mm:.1} mm; snag risk)."
                ),
                at_mm: max_stitch_at_mm,
                point_index: max_stitch_point_idx,
            });
        }
        if dense_knot_clusters > 0 {
            issues.push(PreflightIssue {
                severity: PreflightSeverity::Warning,
                code: "dense_knots".to_owned(),
                message: format!(
                    "{dense_knot_clusters} dense cluster(s) of tiny stitches (< 0.35 mm; thread break / bird-nest risk)."
                ),
                at_mm: first_knot_at_mm,
                point_index: first_knot_point_idx,
            });
        }
        if density.peak_per_mm2 >= crate::density::DENSITY_CRITICAL_PER_MM2 {
            let loc = density
                .peak_at_mm
                .map(|(x, y)| format!(" at ({x:.1}, {y:.1}) mm"))
                .unwrap_or_default();
            issues.push(PreflightIssue {
                severity: PreflightSeverity::Warning,
                code: "critical_needle_density".to_owned(),
                message: format!(
                    "Extreme thread buildup: {} penetrations/mm²{loc} ({} hotspot(s); needle-break risk).",
                    density.peak_per_mm2,
                    density.hotspots.len()
                ),
                at_mm: density.peak_at_mm,
                point_index: density.peak_point_index,
            });
        } else if density.peak_per_mm2 >= crate::density::DENSITY_WARNING_PER_MM2 {
            let loc = density
                .peak_at_mm
                .map(|(x, y)| format!(" at ({x:.1}, {y:.1}) mm"))
                .unwrap_or_default();
            issues.push(PreflightIssue {
                severity: PreflightSeverity::Warning,
                code: "high_needle_density".to_owned(),
                message: format!(
                    "High stitch density: {} penetrations/mm²{loc} ({} hotspot(s)).",
                    density.peak_per_mm2,
                    density.hotspots.len()
                ),
                at_mm: density.peak_at_mm,
                point_index: density.peak_point_index,
            });
        }
        if !duplicate_adjacent_shv_stops.is_empty() {
            let stop_list = duplicate_adjacent_shv_stops
                .iter()
                .map(|s| format!("#{s}"))
                .collect::<Vec<_>>()
                .join(", ");
            issues.push(PreflightIssue {
                severity: PreflightSeverity::Warning,
                code: "duplicate_shv_stops".to_owned(),
                message: format!(
                    "Adjacent thread stop(s) {stop_list} resolve to the same Designer 1 SHV color."
                ),
                at_mm: None,
                point_index: None,
            });
        }
        if metrics.bobbin_thread_m > 30.0 {
            issues.push(PreflightIssue {
                severity: PreflightSeverity::Info,
                code: "bobbin_capacity".to_owned(),
                message: format!(
                    "Estimated bobbin usage ({:.1} m) may exceed one wound Viking bobbin (~30 m); keep a spare ready.",
                    metrics.bobbin_thread_m
                ),
                at_mm: None,
                point_index: None,
            });
        }

        DesignPreflight {
            recommended_hoop,
            fits_standard_100,
            fits_large_150x240,
            fits_mega_150x360,
            fits_rotated_90_hoop,
            hoop_margin_mm,
            long_stitch_count_7mm,
            split_stitch_count_12_7mm,
            max_stitch_mm,
            max_stitch_at_mm,
            short_stitch_count_0_3mm,
            dense_knot_clusters,
            peak_density_per_mm2: density.peak_per_mm2,
            peak_density_at_mm: density.peak_at_mm,
            density_hotspot_count: density.hotspots.len(),
            multi_stop_overlap_mm2: density.multi_stop_overlap_mm2,
            duplicate_adjacent_shv_stops,
            issues,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PreflightSeverity {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreflightIssue {
    pub severity: PreflightSeverity,
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_mm: Option<(f64, f64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point_index: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignPreflight {
    pub recommended_hoop: Option<String>,
    pub fits_standard_100: bool,
    pub fits_large_150x240: bool,
    pub fits_mega_150x360: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fits_rotated_90_hoop: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hoop_margin_mm: Option<f64>,
    pub long_stitch_count_7mm: usize,
    pub split_stitch_count_12_7mm: usize,
    pub max_stitch_mm: f64,
    pub max_stitch_at_mm: Option<(f64, f64)>,
    pub short_stitch_count_0_3mm: usize,
    pub dense_knot_clusters: usize,
    #[serde(default)]
    pub peak_density_per_mm2: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_density_at_mm: Option<(f64, f64)>,
    #[serde(default)]
    pub density_hotspot_count: usize,
    #[serde(default)]
    pub multi_stop_overlap_mm2: f64,
    pub duplicate_adjacent_shv_stops: Vec<usize>,
    pub issues: Vec<PreflightIssue>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ThreadStopMetrics {
    pub stitches: usize,
    pub jump_groups: usize,
    pub stitch_path_mm: f64,
    pub top_thread_m: f64,
    pub bobbin_thread_m: f64,
    pub sew_seconds: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StitchMetrics {
    pub stitches: usize,
    pub jump_groups: usize,
    pub color_changes: usize,
    pub avg_stitch_mm: f64,
    pub max_stitch_mm: f64,
    pub stitch_path_m: f64,
    pub top_thread_m: f64,
    pub bobbin_thread_m: f64,
    pub sew_seconds: f64,
    pub color_change_seconds: f64,
    pub total_seconds: f64,
    pub stops: Vec<ThreadStopMetrics>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DesignStats {
    pub point_count: usize,
    pub thread_count: usize,
    pub stitches: usize,
    pub jumps: usize,
    pub trims: usize,
    pub color_changes: usize,
    pub ends: usize,
    pub left: i32,
    pub right: i32,
    pub bottom: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

#[cfg(test)]
mod tests {
    use super::{Design, PreflightSeverity, StitchCommand, StitchPoint, Thread};
    use crate::color::Rgb;

    #[test]
    fn parses_inkstitch_color_change_with_metadata() {
        assert_eq!(
            StitchCommand::from_inkstitch_str("COLOR_CHANGE t1 n2"),
            StitchCommand::ColorChange
        );
    }

    #[test]
    fn thread_from_parts_auto_names_and_normalizes_hex() {
        let thread = Thread::from_parts(
            Some(" #0E5FBB ".to_owned()),
            Some("  ".to_owned()),
            None,
            None,
        );
        assert_eq!(thread.rgb, Some(Rgb::new(14, 95, 187)));
        assert_eq!(thread.color.as_deref(), Some("#0e5fbb"));
        assert_eq!(thread.description.as_deref(), Some("Blue"));
        assert_eq!(thread.shv_color_index, Some(1));
        assert_eq!(thread.shv_color_name.as_deref(), Some("Blue"));
        assert_eq!(thread.display_name(), "Blue");
    }

    #[test]
    fn thread_from_parts_preserves_custom_description_and_resolves_shv() {
        let thread = Thread::from_parts(
            Some("#904f1d".to_owned()),
            Some(" Saddle Stitch ".to_owned()),
            Some("1129".to_owned()),
            Some("Sulky".to_owned()),
        );
        assert_eq!(thread.description.as_deref(), Some("Saddle Stitch"));
        assert_eq!(thread.shv_color_index, Some(11));
        assert_eq!(thread.shv_color_name.as_deref(), Some("Brown"));
        assert_eq!(thread.catalog_number.as_deref(), Some("1129"));
        assert_eq!(thread.brand.as_deref(), Some("Sulky"));
        assert_eq!(thread.display_name(), "Saddle Stitch");
    }

    #[test]
    fn thread_from_parts_falls_back_to_description_when_color_missing() {
        let thread = Thread::from_parts(None, Some("dark-grey".to_owned()), None, None);
        assert_eq!(thread.rgb, None);
        assert_eq!(thread.shv_color_index, Some(38));
        assert_eq!(thread.shv_color_name.as_deref(), Some("Dark Gray"));
        assert_eq!(thread.effective_rgb(), Rgb::new(72, 72, 72));
    }

    #[test]
    fn manual_thread_resolves_color_dynamically() {
        let thread = Thread {
            color: Some("#f20000".to_owned()),
            ..Default::default()
        };
        assert_eq!(thread.resolved_rgb(), Some(Rgb::new(242, 0, 0)));
        assert_eq!(thread.shv_color().index, 3);
        assert_eq!(thread.shv_color().name, "Red");
        assert_eq!(thread.display_name(), "Red");
    }

    #[test]
    fn stitch_metrics_computes_thread_and_time_estimates() {
        let design = Design {
            name: "metrics".to_owned(),
            threads: vec![
                Thread::from_parts(Some("#000000".to_owned()), None, None, None),
                Thread::from_parts(Some("#ff0000".to_owned()), None, None, None),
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
                    command: StitchCommand::Trim,
                },
                StitchPoint {
                    x: 0,
                    y: 0,
                    command: StitchCommand::Stitch,
                },
                StitchPoint {
                    x: 30,
                    y: 0,
                    command: StitchCommand::Stitch,
                },
                StitchPoint {
                    x: 30,
                    y: 40,
                    command: StitchCommand::Stitch,
                },
                StitchPoint {
                    x: 0,
                    y: 0,
                    command: StitchCommand::ColorChange,
                },
                StitchPoint {
                    x: 0,
                    y: 0,
                    command: StitchCommand::Stitch,
                },
                StitchPoint {
                    x: 100,
                    y: 0,
                    command: StitchCommand::Stitch,
                },
                StitchPoint {
                    x: 0,
                    y: 0,
                    command: StitchCommand::End,
                },
            ],
        };

        let m = design.stitch_metrics();
        assert_eq!(m.stitches, 5);
        assert_eq!(m.jump_groups, 1);
        assert_eq!(m.color_changes, 1);
        assert_eq!(m.stops.len(), 2);
        // Stop 0: 3mm + 4mm = 7mm; Stop 1: 10mm; total = 17mm
        assert!((m.stops[0].stitch_path_mm - 7.0).abs() < 1e-6);
        assert!((m.stops[1].stitch_path_mm - 10.0).abs() < 1e-6);
        assert!((m.stitch_path_m - 0.017).abs() < 1e-6);
        assert!((m.max_stitch_mm - 10.0).abs() < 1e-6);
        assert!((m.avg_stitch_mm - 3.4).abs() < 1e-6);
        assert!((m.color_change_seconds - 45.0).abs() < 1e-6);
        assert!(m.top_thread_m > m.stitch_path_m);
        assert!((m.bobbin_thread_m - m.top_thread_m * 0.35).abs() < 1e-9);
        assert!((m.total_seconds - (m.sew_seconds + m.color_change_seconds)).abs() < 1e-9);
    }

    #[test]
    fn thread_shv_override_round_trips_and_resets() {
        let base = Thread::from_parts(
            Some("#f20000".to_owned()),
            Some("Crimson".to_owned()),
            None,
            None,
        );
        assert!(!base.has_shv_override());
        assert_eq!(base.shv_color().index, 3);

        let mut overridden = base.with_shv_override(9).expect("Orange is index 9");
        assert!(overridden.has_shv_override());
        assert_eq!(overridden.shv_color().index, 9);
        assert_eq!(overridden.shv_color().name, "Orange");
        assert_eq!(overridden.description.as_deref(), Some("Crimson"));
        assert_eq!(overridden.effective_rgb(), Rgb::new(242, 0, 0));

        assert!(base.with_shv_override(250).is_none());

        overridden.reset_shv_override();
        assert!(!overridden.has_shv_override());
        assert_eq!(overridden.shv_color().index, 3);
    }

    #[test]
    fn preflight_detects_hoop_limits_long_splits_dense_knots_and_duplicate_stops() {
        let design = Design {
            name: "preflight".to_owned(),
            threads: vec![
                Thread::from_parts(Some("#f20000".to_owned()), None, None, None),
                Thread::from_parts(Some("#ec1515".to_owned()), None, None, None),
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
                    x: 1,
                    y: 0,
                    command: StitchCommand::Stitch,
                },
                StitchPoint {
                    x: 2,
                    y: 0,
                    command: StitchCommand::Stitch,
                },
                StitchPoint {
                    x: 3,
                    y: 0,
                    command: StitchCommand::Stitch,
                },
                StitchPoint {
                    x: 4,
                    y: 0,
                    command: StitchCommand::Stitch,
                },
                StitchPoint {
                    x: 150,
                    y: 0,
                    command: StitchCommand::Stitch,
                }, // 14.6 mm -> long & split
                StitchPoint {
                    x: 0,
                    y: 0,
                    command: StitchCommand::ColorChange,
                },
                StitchPoint {
                    x: 0,
                    y: 0,
                    command: StitchCommand::Stitch,
                },
                StitchPoint {
                    x: 80,
                    y: 0,
                    command: StitchCommand::Stitch,
                }, // 8.0 mm -> long
                StitchPoint {
                    x: 0,
                    y: 0,
                    command: StitchCommand::End,
                },
            ],
        };

        let preflight = design.preflight();
        assert_eq!(preflight.recommended_hoop.as_deref(), Some("100x100"));
        assert!(preflight.fits_standard_100);
        assert_eq!(preflight.dense_knot_clusters, 1);
        assert_eq!(preflight.short_stitch_count_0_3mm, 4);
        assert_eq!(preflight.split_stitch_count_12_7mm, 1);
        assert_eq!(preflight.long_stitch_count_7mm, 2);
        assert!((preflight.max_stitch_mm - 14.6).abs() < 1e-6);
        assert_eq!(preflight.max_stitch_at_mm, Some((15.0, 0.0)));
        assert_eq!(preflight.duplicate_adjacent_shv_stops, vec![2]);
        assert!(preflight.issues.iter().any(|i| i.code == "split_stitches"));
        assert!(preflight.issues.iter().any(|i| i.code == "long_stitches"));
        assert!(preflight.issues.iter().any(|i| i.code == "dense_knots"));
        assert!(
            preflight
                .issues
                .iter()
                .any(|i| i.code == "duplicate_shv_stops")
        );
    }

    #[test]
    fn preflight_recommends_mega_or_rejects_oversize_design() {
        let mega_only = Design {
            name: "mega".to_owned(),
            threads: vec![Thread::from_parts(
                Some("#000000".to_owned()),
                None,
                None,
                None,
            )],
            points: vec![
                StitchPoint {
                    x: 0,
                    y: -1500,
                    command: StitchCommand::Stitch,
                },
                StitchPoint {
                    x: 0,
                    y: 1500,
                    command: StitchCommand::Stitch,
                },
                StitchPoint {
                    x: 0,
                    y: 0,
                    command: StitchCommand::End,
                },
            ],
        };
        let p_mega = mega_only.preflight();
        assert_eq!(p_mega.recommended_hoop.as_deref(), Some("150x360"));
        assert!(!p_mega.fits_large_150x240);
        assert!(p_mega.fits_mega_150x360);
        assert!(p_mega.issues.iter().any(|i| i.code == "requires_mega_hoop"));

        let oversize = Design {
            name: "huge".to_owned(),
            threads: vec![Thread::from_parts(
                Some("#000000".to_owned()),
                None,
                None,
                None,
            )],
            points: vec![
                StitchPoint {
                    x: -800,
                    y: 0,
                    command: StitchCommand::Stitch,
                },
                StitchPoint {
                    x: 800,
                    y: 0,
                    command: StitchCommand::Stitch,
                },
                StitchPoint {
                    x: 0,
                    y: 0,
                    command: StitchCommand::End,
                },
            ],
        };
        let p_over = oversize.preflight();
        assert_eq!(p_over.recommended_hoop, None);
        assert!(!p_over.fits_mega_150x360);
        assert!(
            p_over
                .issues
                .iter()
                .any(|i| i.code == "exceeds_mega_hoop" && i.severity == PreflightSeverity::Error)
        );
    }
}
