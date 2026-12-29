use crate::color::Rgb;
use crate::inkstitch::LoadOptions;
use crate::model::{Design, InputYAxis, StitchCommand, StitchPoint, Thread};
use anyhow::{Context, Result, bail};
use kurbo::Affine;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

pub mod font;
pub mod parse;
pub mod running;
pub mod satin;
pub mod tatami;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum StitchKindChoice {
    #[default]
    Auto,
    Tatami,
    SatinColumn,
    SatinLine,
    Running,
    Bean,
    Lettering,
    Ignore,
    /// Drawn in the previews as a placement aid, never sewn.
    Guide,
}

impl StitchKindChoice {
    pub const ALL: [Self; 9] = [
        Self::Auto,
        Self::Tatami,
        Self::SatinColumn,
        Self::SatinLine,
        Self::Running,
        Self::Bean,
        Self::Lettering,
        Self::Ignore,
        Self::Guide,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Tatami => "Tatami Fill",
            Self::SatinColumn => "Satin Column",
            Self::SatinLine => "Satin Line",
            Self::Running => "Running Stitch",
            Self::Bean => "Bean Stitch",
            Self::Lettering => "Lettering",
            Self::Ignore => "Ignore",
            Self::Guide => "Guide",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Tatami => "Tatami",
            Self::SatinColumn => "Satin",
            Self::SatinLine => "SatinLine",
            Self::Running => "Run",
            Self::Bean => "Bean",
            Self::Lettering => "Text",
            Self::Ignore => "Ignored",
            Self::Guide => "Guide",
        }
    }

    const fn is_sewn(self) -> bool {
        !matches!(self, Self::Ignore | Self::Guide)
    }
}

impl fmt::Display for StitchKindChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UnderlayMode {
    #[default]
    Auto,
    None,
    CenterWalk,
    Contour,
    Zigzag,
    ContourAndZigzag,
    TatamiCross,
}

impl UnderlayMode {
    pub const ALL: [Self; 7] = [
        Self::Auto,
        Self::None,
        Self::CenterWalk,
        Self::Contour,
        Self::Zigzag,
        Self::ContourAndZigzag,
        Self::TatamiCross,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::None => "None",
            Self::CenterWalk => "Center Walk",
            Self::Contour => "Contour",
            Self::Zigzag => "Zigzag",
            Self::ContourAndZigzag => "Contour + Zigzag",
            Self::TatamiCross => "Tatami Cross",
        }
    }
}

impl fmt::Display for UnderlayMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RailReverseMode {
    #[default]
    Auto,
    None,
    First,
    Second,
    Both,
}

impl RailReverseMode {
    pub const ALL: [Self; 5] = [
        Self::Auto,
        Self::None,
        Self::First,
        Self::Second,
        Self::Both,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::None => "None (As Drawn)",
            Self::First => "Reverse Rail 1",
            Self::Second => "Reverse Rail 2",
            Self::Both => "Reverse Both",
        }
    }
}

impl fmt::Display for RailReverseMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum EmbroideryFontId {
    #[default]
    VikingSansSatin,
    HeritageSerifSatin,
    NightCourtScript,
    MicroRun,
    MicroBean,
}

impl EmbroideryFontId {
    pub const ALL: [Self; 5] = [
        Self::VikingSansSatin,
        Self::HeritageSerifSatin,
        Self::NightCourtScript,
        Self::MicroRun,
        Self::MicroBean,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::VikingSansSatin => "Viking Sans (Satin)",
            Self::HeritageSerifSatin => "Heritage Serif (Satin)",
            Self::NightCourtScript => "Night Court Script (Satin)",
            Self::MicroRun => "Micro Run (Single)",
            Self::MicroBean => "Micro Bean (Triple)",
        }
    }

    pub const fn slug(self) -> &'static str {
        match self {
            Self::VikingSansSatin => "block_satin",
            Self::HeritageSerifSatin => "classic_serif",
            Self::NightCourtScript => "night_court_script",
            Self::MicroRun => "micro_run",
            Self::MicroBean => "micro_bean",
        }
    }
}

impl fmt::Display for EmbroideryFontId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LetterTrimMode {
    #[default]
    Auto,
    BetweenLetters,
    Continuous,
}

impl LetterTrimMode {
    pub const ALL: [Self; 3] = [Self::Auto, Self::BetweenLetters, Self::Continuous];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (> Trim Dist)",
            Self::BetweenLetters => "Trim Between Letters",
            Self::Continuous => "Continuous (Nearest)",
        }
    }
}

impl fmt::Display for LetterTrimMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ElementOverride {
    /// Routing targets in SVG page millimeters, before centering and scaling.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_mm: Option<[f64; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_mm: Option<[f64; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<StitchKindChoice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub angle_deg: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub row_spacing_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stitch_length_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_stitch_length_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_compensation_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub satin_width_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub underlay: Option<UnderlayMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reverse_rails: Option<RailReverseMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bean_passes: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<EmbroideryFontId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_override: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cap_height_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub letter_spacing_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arch_deg: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub letter_trim: Option<LetterTrimMode>,
}

impl ElementOverride {
    pub fn is_empty(&self) -> bool {
        self.start_mm.is_none()
            && self.end_mm.is_none()
            && self.kind.is_none()
            && self.color.is_none()
            && self.angle_deg.is_none()
            && self.row_spacing_mm.is_none()
            && self.stitch_length_mm.is_none()
            && self.max_stitch_length_mm.is_none()
            && self.pull_compensation_mm.is_none()
            && self.satin_width_mm.is_none()
            && self.underlay.is_none()
            && self.reverse_rails.is_none()
            && self.bean_passes.is_none()
            && self.font.is_none()
            && self.text_override.is_none()
            && self.cap_height_mm.is_none()
            && self.letter_spacing_pct.is_none()
            && self.arch_deg.is_none()
            && self.letter_trim.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StandaloneLettering {
    pub id: String,
    pub text: String,
    pub color: String,
    #[serde(default)]
    pub font: EmbroideryFontId,
    #[serde(default = "default_cap_height_mm")]
    pub cap_height_mm: f64,
    #[serde(default)]
    pub x_mm: f64,
    /// Offset along Cartesian +Y up from the SVG design center (in mm).
    #[serde(default)]
    pub y_mm: f64,
    #[serde(default = "default_letter_spacing_pct")]
    pub letter_spacing_pct: f64,
    #[serde(default)]
    pub arch_deg: f64,
    #[serde(default)]
    pub letter_trim: LetterTrimMode,
    #[serde(default)]
    pub underlay: UnderlayMode,
    #[serde(default = "default_satin_pull_comp_mm")]
    pub pull_compensation_mm: f64,
}

impl Default for StandaloneLettering {
    fn default() -> Self {
        Self {
            id: "studio_text_1".to_owned(),
            text: "DESIGNER 1".to_owned(),
            color: "#0e5fbb".to_owned(),
            font: EmbroideryFontId::VikingSansSatin,
            cap_height_mm: default_cap_height_mm(),
            x_mm: 0.0,
            y_mm: 0.0,
            letter_spacing_pct: default_letter_spacing_pct(),
            arch_deg: 0.0,
            letter_trim: LetterTrimMode::Auto,
            underlay: UnderlayMode::Auto,
            pull_compensation_mm: default_satin_pull_comp_mm(),
        }
    }
}

const fn default_cap_height_mm() -> f64 {
    12.0
}

const fn default_letter_spacing_pct() -> f64 {
    100.0
}

const fn default_satin_pull_comp_mm() -> f64 {
    0.15
}

const fn default_tie_off_locks() -> bool {
    true
}

const fn default_trim_distance_mm() -> f64 {
    3.0
}

const fn default_min_stitch_mm() -> f64 {
    0.35
}

const fn default_underpath_routing() -> bool {
    true
}

const fn default_overlap_margin_mm() -> f64 {
    0.4
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SvgStitchRecipe {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sewing_order: Vec<String>,
    #[serde(default)]
    pub color_sort: bool,
    #[serde(default = "default_tie_off_locks")]
    pub tie_off_locks: bool,
    #[serde(default = "default_trim_distance_mm")]
    pub trim_distance_mm: f64,
    #[serde(default = "default_min_stitch_mm")]
    pub min_stitch_mm: f64,
    #[serde(default = "default_underpath_routing")]
    pub underpath_routing: bool,
    /// Subtract subsequent opaque tatami fills from earlier tatami fills to prevent dense buildup.
    #[serde(default)]
    pub remove_overlaps: bool,
    /// Overlap margin (mm) retained around knockout boundaries so pull doesn't open fabric gaps.
    #[serde(default = "default_overlap_margin_mm")]
    pub overlap_margin_mm: f64,
    #[serde(default)]
    pub elements: BTreeMap<String, ElementOverride>,
    #[serde(default)]
    pub extra_lettering: Vec<StandaloneLettering>,
}

impl Default for SvgStitchRecipe {
    fn default() -> Self {
        Self {
            sewing_order: Vec::new(),
            color_sort: false,
            tie_off_locks: default_tie_off_locks(),
            trim_distance_mm: default_trim_distance_mm(),
            min_stitch_mm: default_min_stitch_mm(),
            underpath_routing: default_underpath_routing(),
            remove_overlaps: false,
            overlap_margin_mm: default_overlap_margin_mm(),
            elements: BTreeMap::new(),
            extra_lettering: Vec::new(),
        }
    }
}

impl SvgStitchRecipe {
    pub fn prune_empty_overrides(&mut self) {
        self.elements.retain(|_, ov| !ov.is_empty());
    }

    pub fn is_default(&self) -> bool {
        self.sewing_order.is_empty()
            && !self.color_sort
            && self.tie_off_locks == default_tie_off_locks()
            && (self.trim_distance_mm - default_trim_distance_mm()).abs() < 1e-6
            && (self.min_stitch_mm - default_min_stitch_mm()).abs() < 1e-6
            && self.underpath_routing == default_underpath_routing()
            && !self.remove_overlaps
            && (self.overlap_margin_mm - default_overlap_margin_mm()).abs() < 1e-6
            && self.elements.values().all(ElementOverride::is_empty)
            && self.extra_lettering.is_empty()
    }
}

/// Return the sidecar `.d1.toml` recipe path next to `svg_path` (`foo.svg` -> `foo.d1.toml`).
pub fn sidecar_recipe_path(svg_path: &Path) -> PathBuf {
    let stem = svg_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("design");
    svg_path.with_file_name(format!("{stem}.d1.toml"))
}

pub fn load_sidecar_recipe(svg_path: &Path) -> Result<Option<SvgStitchRecipe>> {
    let recipe_path = sidecar_recipe_path(svg_path);
    if !recipe_path.is_file() {
        return Ok(None);
    }
    let text = fs::read_to_string(&recipe_path)
        .with_context(|| format!("reading stitch recipe {}", recipe_path.display()))?;
    let mut recipe: SvgStitchRecipe = toml::from_str(&text)
        .with_context(|| format!("parsing stitch recipe {}", recipe_path.display()))?;
    recipe.prune_empty_overrides();
    Ok(Some(recipe))
}

pub fn save_sidecar_recipe(svg_path: &Path, recipe: &SvgStitchRecipe) -> Result<PathBuf> {
    let recipe_path = sidecar_recipe_path(svg_path);
    let mut cleaned = recipe.clone();
    cleaned.prune_empty_overrides();
    if cleaned.is_default() {
        if recipe_path.exists() {
            fs::remove_file(&recipe_path)
                .with_context(|| format!("removing empty recipe {}", recipe_path.display()))?;
        }
        return Ok(recipe_path);
    }
    let toml_text =
        toml::to_string_pretty(&cleaned).context("serializing stitch recipe to TOML")?;
    fs::write(&recipe_path, toml_text)
        .with_context(|| format!("writing stitch recipe {}", recipe_path.display()))?;
    Ok(recipe_path)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SvgElementSummary {
    pub id: String,
    pub label: Option<String>,
    pub tag: String,
    pub color_hex: String,
    pub detected_kind: StitchKindChoice,
    pub effective_kind: StitchKindChoice,
    pub stitch_count: usize,
    /// `[left, bottom, right, top]` in normalized centered `0.1 mm` Cartesian units.
    pub bounds_units: Option<[i32; 4]>,
    /// `(start_drawn_stitch_idx, end_drawn_stitch_idx)` across `Design` drawn `Stitch` moves.
    pub stitch_range: Option<(usize, usize)>,
    pub is_standalone_lettering: bool,
    #[serde(skip)]
    pub(crate) inline_font: Option<EmbroideryFontId>,
    #[serde(skip)]
    pub(crate) thread_stop: Option<usize>,
    #[serde(skip)]
    pub(crate) compound: bool,
    #[serde(skip)]
    pub(crate) endpoints: Option<[(i32, i32); 2]>,
    /// Selectable centerline ends, independent of the actual sewn route.
    #[serde(skip)]
    pub(crate) satin_ends: Option<[(i32, i32); 2]>,
}

/// One outline of a [`StitchKindChoice::Guide`] shape.
#[derive(Debug, Clone, PartialEq)]
pub struct Guide {
    /// Centered `0.1 mm` Cartesian units, matching [`Design`] points.
    pub points: Vec<[f32; 2]>,
    pub closed: bool,
    pub color: Rgb,
    /// Capped at half opacity so stitches stay visible underneath.
    pub fill: Option<(Rgb, f32)>,
}

#[derive(Debug, Clone)]
pub struct SvgCompileReport {
    pub design: Design,
    pub guides: Arc<[Guide]>,
    pub elements: Vec<SvgElementSummary>,
    pub warnings: Vec<String>,
    pub recipe: SvgStitchRecipe,
    pub recipe_path: Option<PathBuf>,
    pub elapsed_ms: f64,
    center_mm: [f64; 2],
    units_per_mm: [f64; 2],
    plan: Arc<StitchPlan>,
    hints: Arc<[(Option<Pt>, Option<Pt>)]>,
}

#[derive(Debug)]
struct StitchPlan {
    items: Vec<PlannedItem>,
    options: LoadOptions,
    min_stitch_mm: f64,
    trim_distance_mm: f64,
}

impl SvgCompileReport {
    /// Predict the actual needle location in the current canvas coordinates.
    /// The pin itself can lie well outside the sewn path.
    pub(crate) fn preview_endpoint(
        &self,
        index: usize,
        ov: &ElementOverride,
        exit: bool,
    ) -> Option<(i32, i32)> {
        let item = &self.plan.items[index];
        let point = if self.elements[index].satin_ends.is_some() {
            // Pinning can split a connected satin batch and change which rail
            // is sewn last. Replay the plan only for the two discrete targets.
            let mut recipe = self.recipe.clone();
            recipe.elements.insert(item.element.id.clone(), ov.clone());
            let preview = emit_plan(
                self.plan.clone(),
                &recipe,
                &self.design.name,
                Vec::new(),
                Instant::now(),
            )
            .ok()?;
            let (x, y) = preview.elements[index].endpoints?[usize::from(exit)];
            let [x, y] = preview.page_mm([x as f32, y as f32]);
            Pt::new(x, y)
        } else {
            // Continuous drags need only the selected object and its neighbors'
            // routing hints. A manual entry supersedes the incoming hint.
            let (start_hint, end_hint) = self.hints[index];
            let covers = if self.recipe.remove_overlaps && item.effective_kind == StitchKindChoice::Tatami {
                collect_later_tatami_covers(&self.plan.items[index + 1..])
            } else {
                Vec::new()
            };
            let moves = digitize_element(
                &item.element,
                item.effective_kind,
                Some(ov),
                item.standalone.as_ref(),
                self.plan.min_stitch_mm,
                self.plan.trim_distance_mm,
                self.recipe.underpath_routing,
                start_hint,
                end_hint,
                &covers,
                self.recipe.overlap_margin_mm,
                &mut Vec::new(),
            );
            let moves = sanitize_element_moves(moves, self.plan.min_stitch_mm);
            let mut stitches = moves.into_iter().filter_map(|m| match m {
                EmittedMove::Stitch(p) => Some(p),
                _ => None,
            });
            if exit {
                stitches.next_back()?
            } else {
                stitches.next()?
            }
        };
        Some((
            ((point.x - self.center_mm[0]) * self.units_per_mm[0]).round() as i32,
            ((point.y - self.center_mm[1]) * self.units_per_mm[1]).round() as i32,
        ))
    }

    pub(crate) fn page_mm(&self, units: [f32; 2]) -> [f64; 2] {
        std::array::from_fn(|i| self.center_mm[i] + f64::from(units[i]) / self.units_per_mm[i])
    }
}

pub fn is_svg_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
}

pub fn load_svg_design_file(path: impl AsRef<Path>, options: &LoadOptions) -> Result<Design> {
    Ok(compile_svg_file(path, options, None)?.design)
}

/// Load a design from `.svg`, `.json` (Ink/Stitch), `.shv`, `.pes`, `.dst`, `.vp3`, `.jef`, `.exp`, `.hus`, or `.vip`.
pub fn load_design_source_file(path: impl AsRef<Path>, options: &LoadOptions) -> Result<Design> {
    let path = path.as_ref();
    match crate::formats::EmbroideryFormat::from_path(path) {
        Some(crate::formats::EmbroideryFormat::Svg) => load_svg_design_file(path, options),
        Some(crate::formats::EmbroideryFormat::Shv) => {
            let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
            let (design, _) = crate::shv::design_from_shv(&bytes)?;
            crate::formats::apply_load_options(design, options)
        }
        Some(fmt) if fmt.is_external_stitch_format() => {
            crate::formats::load_external_stitch_file(path, options)
        }
        _ => crate::inkstitch::load_inkstitch_json_file(path, options),
    }
}

pub fn compile_svg_file(
    path: impl AsRef<Path>,
    options: &LoadOptions,
    recipe_override: Option<&SvgStitchRecipe>,
) -> Result<SvgCompileReport> {
    let path = path.as_ref();
    let svg_xml = fs::read_to_string(path)
        .with_context(|| format!("reading SVG file {}", path.display()))?;
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("design")
        .to_owned();

    let sidecar_path = sidecar_recipe_path(path);
    let recipe = match recipe_override {
        Some(r) => {
            let mut cloned = r.clone();
            cloned.prune_empty_overrides();
            cloned
        }
        None => load_sidecar_recipe(path)?.unwrap_or_default(),
    };

    let mut report = compile_svg_str(&svg_xml, &name, options, &recipe)?;
    report.recipe_path = Some(sidecar_path);
    Ok(report)
}

pub fn compile_svg_str(
    svg_xml: &str,
    name: &str,
    options: &LoadOptions,
    recipe: &SvgStitchRecipe,
) -> Result<SvgCompileReport> {
    let started = Instant::now();
    if !options.scale.is_finite() || options.scale <= 0.0 {
        bail!("scale must be a finite positive number");
    }

    let parsed = parse::parse_svg(svg_xml)?;
    let (base_cx_mm, base_cy_mm) = compute_content_center_mm(&parsed);
    let warnings = parsed.warnings;

    let trim_distance_mm = if (recipe.trim_distance_mm - default_trim_distance_mm()).abs() < 1e-6 {
        parsed.collapse_len_mm.unwrap_or(recipe.trim_distance_mm)
    } else {
        recipe.trim_distance_mm
    }
    .clamp(0.5, 25.0);
    let min_stitch_mm = if (recipe.min_stitch_mm - default_min_stitch_mm()).abs() < 1e-6 {
        parsed
            .min_stitch_len_mm
            .map(|v| v.max(0.35))
            .unwrap_or(recipe.min_stitch_mm)
    } else {
        recipe.min_stitch_mm
    }
    .clamp(0.15, 1.5);

    let mut work_items: Vec<PlannedItem> = Vec::with_capacity(
        parsed.elements.len() + recipe.extra_lettering.len(),
    );
    for (order_idx, el) in parsed.elements.into_iter().enumerate() {
        let ov = recipe.elements.get(&el.id);
        let effective_kind = resolve_effective_kind(&el, ov);
        let effective_color = resolve_effective_color(el.color, ov, &el.inline_defaults);
        let thread = Thread::from_parts(
            Some(effective_color.to_hex()),
            el.label.clone(),
            None,
            None,
        );
        work_items.push(PlannedItem {
            order_idx,
            element: el,
            effective_kind,
            effective_color,
            thread,
            is_standalone_lettering: false,
            standalone: None,
        });
    }

    for (extra_i, extra) in recipe.extra_lettering.iter().enumerate() {
        let mut ov = recipe
            .elements
            .get(&extra.id)
            .cloned()
            .unwrap_or_default();
        if ov.font.is_none() {
            ov.font = Some(extra.font);
        }
        if ov.cap_height_mm.is_none() {
            ov.cap_height_mm = Some(extra.cap_height_mm);
        }
        if ov.letter_spacing_pct.is_none() {
            ov.letter_spacing_pct = Some(extra.letter_spacing_pct);
        }
        if ov.arch_deg.is_none() {
            ov.arch_deg = Some(extra.arch_deg);
        }
        if ov.letter_trim.is_none() {
            ov.letter_trim = Some(extra.letter_trim);
        }
        if ov.underlay.is_none() {
            ov.underlay = Some(extra.underlay);
        }
        if ov.pull_compensation_mm.is_none() {
            ov.pull_compensation_mm = Some(extra.pull_compensation_mm);
        }
        let effective_color = ov
            .color
            .as_deref()
            .and_then(Rgb::parse)
            .or_else(|| Rgb::parse(&extra.color))
            .unwrap_or_else(|| Rgb::new(14, 95, 187));
        let effective_kind = match ov.kind {
            Some(StitchKindChoice::Ignore) => StitchKindChoice::Ignore,
            _ => StitchKindChoice::Lettering,
        };
        let label_text = ov
            .text_override
            .clone()
            .unwrap_or_else(|| extra.text.clone());
        let el = ParsedElement {
            id: extra.id.clone(),
            label: Some(format!("Text: {}", label_text.trim())),
            tag: "studio-text".to_owned(),
            color: effective_color,
            detected_kind: StitchKindChoice::Lettering,
            subpaths_mm: Vec::new(),
            closed_flags: Vec::new(),
            fill: None,
            fill_rule: FillRule::NonZero,
            stroke_width_mm: 1.0,
            inline_defaults: ov,
            text_block: Some(ParsedTextBlock {
                text: extra.text.clone(),
                anchor: TextAnchor::Middle,
                cap_height_mm: extra.cap_height_mm,
                local_origin: Pt::new(0.0, 0.0),
                transform_to_mm: Affine::translate((
                    base_cx_mm + extra.x_mm,
                    base_cy_mm - extra.y_mm,
                )),
            }),
        };
        let thread = Thread::from_parts(
            Some(effective_color.to_hex()),
            el.label.clone(),
            None,
            None,
        );
        work_items.push(PlannedItem {
            order_idx: 100_000 + extra_i,
            element: el,
            effective_kind,
            effective_color,
            thread,
            is_standalone_lettering: true,
            standalone: Some(extra.clone()),
        });
    }

    let manual_order = !recipe.sewing_order.is_empty();
    if manual_order {
        // Stable sort leaves newly added elements in source order at the end.
        let ranks: HashMap<_, _> = recipe
            .sewing_order
            .iter()
            .enumerate()
            .map(|(i, id)| (id, i))
            .collect();
        work_items.sort_by_key(|item| ranks.get(&item.element.id).copied().unwrap_or(usize::MAX));
    } else if recipe.color_sort {
        let mut first_seen: HashMap<u8, usize> = HashMap::new();
        for item in &work_items {
            if item.effective_kind.is_sewn() {
                let idx = item.thread.shv_color().index;
                first_seen.entry(idx).or_insert(item.order_idx);
            }
        }
        work_items.sort_by_key(|item| {
            let group = if !item.effective_kind.is_sewn() {
                usize::MAX
            } else {
                *first_seen
                    .get(&item.thread.shv_color().index)
                    .unwrap_or(&item.order_idx)
            };
            (group, item.order_idx)
        });
    }

    // Sewing batches need neighboring items, so unsewn ones must not split them.
    work_items.sort_by_key(|item| !item.effective_kind.is_sewn());

    let plan = Arc::new(StitchPlan {
        items: work_items,
        options: options.clone(),
        min_stitch_mm,
        trim_distance_mm,
    });
    emit_plan(plan, recipe, name, warnings, started)
}

fn emit_plan(
    plan: Arc<StitchPlan>,
    recipe: &SvgStitchRecipe,
    name: &str,
    mut warnings: Vec<String>,
    started: Instant,
) -> Result<SvgCompileReport> {
    let work_items = &plan.items;
    let options = &plan.options;
    let min_stitch_mm = plan.min_stitch_mm;
    let trim_distance_mm = plan.trim_distance_mm;
    let manual_order = !recipe.sewing_order.is_empty();
    let mut hints = vec![(None, None); work_items.len()];
    let mut threads: Vec<Thread> = Vec::new();
    let mut raw_moves: Vec<RawStreamMove> = Vec::new();
    let mut active_color: Option<Rgb> = None;
    let mut cur_pos: Option<Pt> = None;
    let mut active_has_stitches = false;

    struct PlannedOutput {
        summary_base: SvgElementSummary,
        drawn_start: usize,
        drawn_end: usize,
        raw_bounds_mm: Option<[f64; 4]>,
    }

    let mut outputs: Vec<PlannedOutput> = Vec::with_capacity(work_items.len());
    let mut satin_ends = vec![None; work_items.len()];
    let mut endpoints: Vec<Option<[Pt; 2]>> = vec![None; work_items.len()];
    let mut record_stitch = |index: usize, p: Pt| {
        endpoints[index].get_or_insert([p, p])[1] = p;
    };
    let entry_hint = |item: &PlannedItem, near| {
        recipe
            .elements
            .get(&item.element.id)
            .filter(|_| {
                matches!(
                    item.effective_kind,
                    StitchKindChoice::Running
                        | StitchKindChoice::Bean
                        | StitchKindChoice::Tatami
                        | StitchKindChoice::SatinLine
                        | StitchKindChoice::SatinColumn
                )
            })
            .and_then(|ov| ov.start_mm)
            .map(|[x, y]| Pt::new(x, y))
            .or_else(|| item_anchor_point(item, near))
    };
    let mut cumulative_drawn = 0usize;

    let mut idx = 0usize;
    while idx < work_items.len() {
        // Group contiguous same-color satin items into a single connected auto-route batch.
        if matches!(
            work_items[idx].effective_kind,
            StitchKindChoice::SatinColumn | StitchKindChoice::SatinLine
        ) {
            let batch_color = work_items[idx].effective_color;
            let mut batch_cols: Vec<satin::PreparedSatin> = Vec::new();
            let mut j = idx;
            while j < work_items.len()
                && (!manual_order || j == idx)
                && work_items[j].effective_color == batch_color
                && matches!(
                    work_items[j].effective_kind,
                    StitchKindChoice::SatinColumn | StitchKindChoice::SatinLine
                )
            {
                let ov = recipe.elements.get(&work_items[j].element.id);
                let pinned = ov.is_some_and(|o| o.start_mm.is_some() || o.end_mm.is_some());
                // A pinned object must not be split or traversed by the
                // touching-column graph of its neighbors.
                if pinned && j != idx {
                    break;
                }
                let mut cols_for_j = prepare_item_satin_columns(
                    &work_items[j].element,
                    work_items[j].effective_kind,
                    ov,
                    min_stitch_mm,
                );
                if let [col] = cols_for_j.as_mut_slice() {
                    satin_ends[j] = col.open_ends();
                    if satin_ends[j].is_some()
                        && let Some(ov) = ov
                    {
                        col.pins =
                            [ov.start_mm, ov.end_mm].map(|pin| pin.map(|[x, y]| Pt::new(x, y)));
                    }
                }
                if cols_for_j.is_empty() || (!recipe.underpath_routing && !pinned) {
                    break;
                }
                for mut c in cols_for_j {
                    c.owner_idx = j;
                    batch_cols.push(c);
                }
                j += 1;
                if pinned {
                    break;
                }
            }

            if !batch_cols.is_empty() && j > idx {
                let batch_ref = item_anchor_point(&work_items[idx], None);
                let start_hint = if active_color == Some(batch_color) {
                    cur_pos
                } else {
                    None
                };
                let end_hint = work_items[j..]
                    .iter()
                    .find(|it| it.effective_kind.is_sewn())
                    .filter(|next_it| next_it.effective_color == batch_color)
                    .and_then(|next_it| entry_hint(next_it, batch_ref));

                let routed = sanitize_attributed_moves(
                    satin::auto_route_satin_columns(
                        &batch_cols,
                        start_hint,
                        end_hint,
                        trim_distance_mm,
                        true,
                    ),
                    min_stitch_mm,
                );

                let batch_has_stitches = routed
                    .iter()
                    .any(|m| matches!(m.mv, EmittedMove::Stitch(_)));
                if !batch_has_stitches {
                    for k in idx..j {
                        outputs.push(PlannedOutput {
                            summary_base: SvgElementSummary {
                                id: work_items[k].element.id.clone(),
                                label: work_items[k].element.label.clone(),
                                tag: work_items[k].element.tag.clone(),
                                color_hex: work_items[k].effective_color.to_hex(),
                                detected_kind: work_items[k].element.detected_kind,
                                effective_kind: work_items[k].effective_kind,
                                stitch_count: 0,
                                bounds_units: None,
                                thread_stop: None,
                                compound: false,
                                endpoints: None,
                                satin_ends: None,
                                stitch_range: None,
                                is_standalone_lettering: work_items[k].is_standalone_lettering,
                                inline_font: work_items[k].element.inline_defaults.font,
                            },
                            drawn_start: cumulative_drawn,
                            drawn_end: cumulative_drawn,
                            raw_bounds_mm: None,
                        });
                    }
                    idx = j;
                    continue;
                }

                let needs_color_change = match active_color {
                    None => {
                        threads.push(work_items[idx].thread.clone());
                        active_color = Some(batch_color);
                        false
                    }
                    Some(prev_rgb) if prev_rgb == batch_color => false,
                    Some(_) => {
                        threads.push(work_items[idx].thread.clone());
                        active_color = Some(batch_color);
                        true
                    }
                };
                if needs_color_change && active_has_stitches {
                    if recipe.tie_off_locks {
                        cumulative_drawn += emit_tie_off(&mut raw_moves);
                    }
                    let cc_pos = cur_pos.unwrap_or(Pt::new(0.0, 0.0));
                    raw_moves.push(RawStreamMove {
                        pos: cc_pos,
                        command: StitchCommand::ColorChange,
                    });
                    cur_pos = None;
                    active_has_stitches = false;
                }

                let batch_len = j - idx;
                let mut counts = vec![0usize; batch_len];
                let mut first_drawn: Vec<Option<usize>> = vec![None; batch_len];
                let mut last_drawn: Vec<Option<usize>> = vec![None; batch_len];
                let mut mins_x = vec![f64::INFINITY; batch_len];
                let mut mins_y = vec![f64::INFINITY; batch_len];
                let mut maxs_x = vec![f64::NEG_INFINITY; batch_len];
                let mut maxs_y = vec![f64::NEG_INFINITY; batch_len];

                let mut pending_tie_in = false;
                let mut first_batch_stitch = true;

                for (move_idx, am) in routed.iter().enumerate() {
                    let local_k = am.owner_idx - idx;
                    match am.mv {
                        EmittedMove::Jump(p) | EmittedMove::Trim(p) => {
                            if let Some(prev) = cur_pos
                                && prev.dist(p) <= 0.05
                            {
                                continue;
                            }
                            let want_trim = matches!(am.mv, EmittedMove::Trim(_));
                            // SHV emits `80 03` trim before both Jump and Trim moves, so lock before either.
                            if recipe.tie_off_locks && active_has_stitches && !first_batch_stitch {
                                let added = emit_tie_off(&mut raw_moves);
                                cumulative_drawn += added;
                                counts[local_k] += added;
                                if added > 0 {
                                    last_drawn[local_k] = Some(cumulative_drawn);
                                }
                            }
                            let cmd = if want_trim {
                                StitchCommand::Trim
                            } else {
                                StitchCommand::Jump
                            };
                            raw_moves.push(RawStreamMove { pos: p, command: cmd });
                            cur_pos = Some(p);
                            pending_tie_in = recipe.tie_off_locks;
                        }
                        EmittedMove::Stitch(p) => {
                            record_stitch(am.owner_idx, p);
                            mins_x[local_k] = mins_x[local_k].min(p.x);
                            mins_y[local_k] = mins_y[local_k].min(p.y);
                            maxs_x[local_k] = maxs_x[local_k].max(p.x);
                            maxs_y[local_k] = maxs_y[local_k].max(p.y);

                            match cur_pos {
                                None => {
                                    raw_moves.push(RawStreamMove {
                                        pos: p,
                                        command: StitchCommand::Jump,
                                    });
                                    let d_idx = cumulative_drawn;
                                    raw_moves.push(RawStreamMove {
                                        pos: p,
                                        command: StitchCommand::Stitch,
                                    });
                                    cumulative_drawn += 1;
                                    counts[local_k] += 1;
                                    if first_drawn[local_k].is_none() {
                                        first_drawn[local_k] = Some(d_idx);
                                    }
                                    last_drawn[local_k] = Some(cumulative_drawn);
                                    cur_pos = Some(p);
                                    pending_tie_in = recipe.tie_off_locks;
                                }
                                Some(prev) => {
                                    let d = prev.dist(p);
                                    if first_batch_stitch && d > trim_distance_mm {
                                        if recipe.tie_off_locks && active_has_stitches {
                                            cumulative_drawn += emit_tie_off(&mut raw_moves);
                                        }
                                        raw_moves.push(RawStreamMove {
                                            pos: p,
                                            command: StitchCommand::Trim,
                                        });
                                        raw_moves.push(RawStreamMove {
                                            pos: p,
                                            command: StitchCommand::Jump,
                                        });
                                        let d_idx = cumulative_drawn;
                                        raw_moves.push(RawStreamMove {
                                            pos: p,
                                            command: StitchCommand::Stitch,
                                        });
                                        cumulative_drawn += 1;
                                        counts[local_k] += 1;
                                        if first_drawn[local_k].is_none() {
                                            first_drawn[local_k] = Some(d_idx);
                                        }
                                        last_drawn[local_k] = Some(cumulative_drawn);
                                        cur_pos = Some(p);
                                        pending_tie_in = recipe.tie_off_locks;
                                    } else {
                                        if pending_tie_in {
                                            let next_p = routed[move_idx..]
                                                .iter()
                                                .find_map(|m| match m.mv {
                                                    EmittedMove::Stitch(q)
                                                        if q.dist(prev) > 0.2 =>
                                                    {
                                                        Some(q)
                                                    }
                                                    _ => None,
                                                })
                                                .unwrap_or(p);
                                            let added = emit_tie_in(&mut raw_moves, prev, next_p);
                                            let start_i = cumulative_drawn;
                                            cumulative_drawn += added;
                                            counts[local_k] += added;
                                            if first_drawn[local_k].is_none() {
                                                first_drawn[local_k] = Some(start_i);
                                            }
                                            last_drawn[local_k] = Some(cumulative_drawn);
                                            pending_tie_in = false;
                                        }
                                        if prev.dist(p) >= 0.1 || !active_has_stitches {
                                            let d_idx = cumulative_drawn;
                                            raw_moves.push(RawStreamMove {
                                                pos: p,
                                                command: StitchCommand::Stitch,
                                            });
                                            cumulative_drawn += 1;
                                            counts[local_k] += 1;
                                            if first_drawn[local_k].is_none() {
                                                first_drawn[local_k] = Some(d_idx);
                                            }
                                            last_drawn[local_k] = Some(cumulative_drawn);
                                            cur_pos = Some(p);
                                        }
                                    }
                                }
                            }
                            active_has_stitches = true;
                            first_batch_stitch = false;
                        }
                    }
                }

                for local_k in 0..batch_len {
                    let item_k = &work_items[idx + local_k];
                    let raw_bounds = if mins_x[local_k].is_finite() {
                        Some([
                            mins_x[local_k],
                            mins_y[local_k],
                            maxs_x[local_k],
                            maxs_y[local_k],
                        ])
                    } else {
                        None
                    };
                    let ds = first_drawn[local_k].unwrap_or(cumulative_drawn);
                    let de = last_drawn[local_k].unwrap_or(ds);
                    outputs.push(PlannedOutput {
                        summary_base: SvgElementSummary {
                            id: item_k.element.id.clone(),
                            label: item_k.element.label.clone(),
                            tag: item_k.element.tag.clone(),
                            color_hex: item_k.effective_color.to_hex(),
                            detected_kind: item_k.element.detected_kind,
                            effective_kind: item_k.effective_kind,
                            stitch_count: counts[local_k],
                            bounds_units: None,
                            thread_stop: threads.len().checked_sub(1),
                            compound: false,
                            endpoints: None,
                            satin_ends: None,
                            stitch_range: (de > ds).then_some((ds, de)),
                            is_standalone_lettering: item_k.is_standalone_lettering,
                            inline_font: item_k.element.inline_defaults.font,
                        },
                        drawn_start: ds,
                        drawn_end: de,
                        raw_bounds_mm: raw_bounds,
                    });
                }
                idx = j;
                continue;
            }
        }

        let item = &work_items[idx];
        let ov = recipe.elements.get(&item.element.id);
        let generated = if !item.effective_kind.is_sewn() {
            Vec::new()
        } else {
            let item_start_hint = if active_color == Some(item.effective_color) {
                cur_pos
            } else {
                None
            };
            let item_end_hint = if recipe.underpath_routing {
                let item_ref = item_anchor_point(item, None);
                work_items[idx + 1..]
                    .iter()
                    .find(|it| it.effective_kind.is_sewn())
                    .filter(|next_it| next_it.effective_color == item.effective_color)
                    .and_then(|next_it| entry_hint(next_it, item_ref))
            } else {
                None
            };
            hints[idx] = (item_start_hint, item_end_hint);
            let covers = if recipe.remove_overlaps && item.effective_kind == StitchKindChoice::Tatami {
                collect_later_tatami_covers(&work_items[idx + 1..])
            } else {
                Vec::new()
            };
            digitize_element(
                &item.element,
                item.effective_kind,
                ov,
                item.standalone.as_ref(),
                min_stitch_mm,
                trim_distance_mm,
                recipe.underpath_routing,
                item_start_hint,
                item_end_hint,
                &covers,
                recipe.overlap_margin_mm,
                &mut warnings,
            )
        };

        let generated = sanitize_element_moves(generated, min_stitch_mm);
        let stitch_count_in_elem = generated
            .iter()
            .filter(|m| matches!(m, EmittedMove::Stitch(_)))
            .count();

        if stitch_count_in_elem == 0 {
            outputs.push(PlannedOutput {
                summary_base: SvgElementSummary {
                    id: item.element.id.clone(),
                    label: item.element.label.clone(),
                    tag: item.element.tag.clone(),
                    color_hex: item.effective_color.to_hex(),
                    detected_kind: item.element.detected_kind,
                    effective_kind: item.effective_kind,
                    stitch_count: 0,
                    bounds_units: None,
                    thread_stop: None,
                    compound: false,
                    endpoints: None,
                    satin_ends: None,
                    stitch_range: None,
                    is_standalone_lettering: item.is_standalone_lettering,
                    inline_font: item.element.inline_defaults.font,
                },
                drawn_start: cumulative_drawn,
                drawn_end: cumulative_drawn,
                raw_bounds_mm: None,
            });
            idx += 1;
            continue;
        }

        let needs_color_change = match active_color {
            None => {
                threads.push(item.thread.clone());
                active_color = Some(item.effective_color);
                false
            }
            Some(prev_rgb) if prev_rgb == item.effective_color => false,
            Some(_) => {
                threads.push(item.thread.clone());
                active_color = Some(item.effective_color);
                true
            }
        };

        if needs_color_change && active_has_stitches {
            if recipe.tie_off_locks {
                cumulative_drawn += emit_tie_off(&mut raw_moves);
            }
            let cc_pos = cur_pos.unwrap_or(Pt::new(0.0, 0.0));
            raw_moves.push(RawStreamMove {
                pos: cc_pos,
                command: StitchCommand::ColorChange,
            });
            cur_pos = None;
            active_has_stitches = false;
        }

        let elem_drawn_start = cumulative_drawn;
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        let mut pending_tie_in = false;
        let mut first_elem_stitch = true;

        for (move_idx, mv) in generated.iter().enumerate() {
            match *mv {
                EmittedMove::Jump(p) | EmittedMove::Trim(p) => {
                    if let Some(prev) = cur_pos
                        && prev.dist(p) <= 0.05
                    {
                        continue;
                    }
                    let want_trim = matches!(mv, EmittedMove::Trim(_));
                    // SHV emits `80 03` trim before both Jump and Trim moves, so lock before either.
                    if recipe.tie_off_locks && active_has_stitches && !first_elem_stitch {
                        cumulative_drawn += emit_tie_off(&mut raw_moves);
                    }
                    let cmd = if want_trim {
                        StitchCommand::Trim
                    } else {
                        StitchCommand::Jump
                    };
                    raw_moves.push(RawStreamMove { pos: p, command: cmd });
                    cur_pos = Some(p);
                    pending_tie_in = recipe.tie_off_locks;
                }
                EmittedMove::Stitch(p) => {
                    record_stitch(idx, p);
                    min_x = min_x.min(p.x);
                    min_y = min_y.min(p.y);
                    max_x = max_x.max(p.x);
                    max_y = max_y.max(p.y);

                    match cur_pos {
                        None => {
                            raw_moves.push(RawStreamMove {
                                pos: p,
                                command: StitchCommand::Jump,
                            });
                            raw_moves.push(RawStreamMove {
                                pos: p,
                                command: StitchCommand::Stitch,
                            });
                            cumulative_drawn += 1;
                            cur_pos = Some(p);
                            pending_tie_in = recipe.tie_off_locks;
                        }
                        Some(prev) => {
                            let d = prev.dist(p);
                            if first_elem_stitch && d > trim_distance_mm {
                                if recipe.tie_off_locks && active_has_stitches {
                                    cumulative_drawn += emit_tie_off(&mut raw_moves);
                                }
                                raw_moves.push(RawStreamMove {
                                    pos: p,
                                    command: StitchCommand::Trim,
                                });
                                raw_moves.push(RawStreamMove {
                                    pos: p,
                                    command: StitchCommand::Jump,
                                });
                                raw_moves.push(RawStreamMove {
                                    pos: p,
                                    command: StitchCommand::Stitch,
                                });
                                cumulative_drawn += 1;
                                cur_pos = Some(p);
                                pending_tie_in = recipe.tie_off_locks;
                            } else {
                                if pending_tie_in {
                                    let next_p = generated[move_idx..]
                                        .iter()
                                        .find_map(|m| match m {
                                            EmittedMove::Stitch(q) if q.dist(prev) > 0.2 => Some(*q),
                                            _ => None,
                                        })
                                        .unwrap_or(p);
                                    let added = emit_tie_in(&mut raw_moves, prev, next_p);
                                    cumulative_drawn += added;
                                    pending_tie_in = false;
                                }
                                if prev.dist(p) >= 0.1 || !active_has_stitches {
                                    raw_moves.push(RawStreamMove {
                                        pos: p,
                                        command: StitchCommand::Stitch,
                                    });
                                    cumulative_drawn += 1;
                                    cur_pos = Some(p);
                                }
                            }
                        }
                    }
                    active_has_stitches = true;
                    first_elem_stitch = false;
                }
            }
        }

        let elem_drawn_end = cumulative_drawn;
        let raw_bounds = if min_x.is_finite() {
            Some([min_x, min_y, max_x, max_y])
        } else {
            None
        };

        outputs.push(PlannedOutput {
            summary_base: SvgElementSummary {
                id: item.element.id.clone(),
                label: item.element.label.clone(),
                tag: item.element.tag.clone(),
                color_hex: item.effective_color.to_hex(),
                detected_kind: item.element.detected_kind,
                effective_kind: item.effective_kind,
                stitch_count: elem_drawn_end.saturating_sub(elem_drawn_start),
                bounds_units: None,
                thread_stop: threads.len().checked_sub(1),
                compound: item.element.subpaths_mm.len() > 1,
                endpoints: None,
                satin_ends: None,
                stitch_range: (elem_drawn_end > elem_drawn_start)
                    .then_some((elem_drawn_start, elem_drawn_end)),
                is_standalone_lettering: item.is_standalone_lettering,
                inline_font: item.element.inline_defaults.font,
            },
            drawn_start: elem_drawn_start,
            drawn_end: elem_drawn_end,
            raw_bounds_mm: raw_bounds,
        });
        idx += 1;
    }

    if raw_moves
        .iter()
        .all(|m| !matches!(m.command, StitchCommand::Stitch))
    {
        bail!("SVG produced no stitches (check visible fills, strokes, or Stitcher overrides)");
    }

    if recipe.tie_off_locks && active_has_stitches {
        let _ = emit_tie_off(&mut raw_moves);
    }
    let end_pos = cur_pos.unwrap_or(Pt::new(0.0, 0.0));
    raw_moves.push(RawStreamMove {
        pos: end_pos,
        command: StitchCommand::End,
    });

    if threads.is_empty() {
        threads.push(Thread::from_parts(
            Some("#000000".to_owned()),
            Some("Black".to_owned()),
            None,
            None,
        ));
    }

    // Center across all positioning moves, then scale mm -> 0.1 mm SHV units.
    let (cx_mm, cy_mm) = if options.center {
        let mut min_x = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for m in &raw_moves {
            if m.command.is_positioning_move() {
                min_x = min_x.min(m.pos.x);
                max_x = max_x.max(m.pos.x);
                min_y = min_y.min(m.pos.y);
                max_y = max_y.max(m.pos.y);
            }
        }
        if min_x.is_finite() {
            ((min_x + max_x) * 0.5, (min_y + max_y) * 0.5)
        } else {
            (0.0, 0.0)
        }
    } else {
        (0.0, 0.0)
    };

    let unit_scale = 10.0 * options.scale;
    let to_units = |pt: Pt| -> (i32, i32) {
        let x = ((pt.x - cx_mm) * unit_scale).round() as i32;
        let centered_y = (pt.y - cy_mm) * unit_scale;
        let y = match options.input_y_axis {
            InputYAxis::Down => (-centered_y).round() as i32,
            InputYAxis::Up => centered_y.round() as i32,
        };
        (x, y)
    };

    let mut points = Vec::with_capacity(raw_moves.len());
    for m in raw_moves {
        let (x, y) = to_units(m.pos);
        points.push(StitchPoint {
            x,
            y,
            command: m.command,
        });
    }

    let elements = outputs
        .into_iter()
        .zip(endpoints)
        .zip(satin_ends)
        .map(|((mut out, pair), ends)| {
            out.summary_base.satin_ends = ends.map(|pts| pts.map(to_units));
            out.summary_base.endpoints = pair.map(|pts| pts.map(to_units));
            if let Some([min_x, min_y, max_x, max_y]) = out.raw_bounds_mm {
                let (x0, y0) = to_units(Pt::new(min_x, min_y));
                let (x1, y1) = to_units(Pt::new(max_x, max_y));
                out.summary_base.bounds_units =
                    Some([x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)]);
                if out.drawn_end > out.drawn_start {
                    out.summary_base.stitch_range = Some((out.drawn_start, out.drawn_end));
                }
            }
            out.summary_base
        })
        .collect();

    let y_scale = match options.input_y_axis {
        InputYAxis::Down => -unit_scale,
        InputYAxis::Up => unit_scale,
    };
    let guides = work_items
        .iter()
        .filter(|item| item.effective_kind == StitchKindChoice::Guide)
        .flat_map(|item| {
            let el = &item.element;
            let fill = el
                .fill
                .filter(|_| el.subpaths_mm.len() == 1)
                .map(|(rgb, opacity)| (rgb, opacity.min(0.5) as f32));
            el.subpaths_mm
                .iter()
                .zip(&el.closed_flags)
                .map(move |(path, &closed)| Guide {
                    points: path
                        .iter()
                        .map(|p| {
                            [
                                ((p.x - cx_mm) * unit_scale) as f32,
                                ((p.y - cy_mm) * y_scale) as f32,
                            ]
                        })
                        .collect(),
                    closed,
                    color: item.effective_color,
                    fill,
                })
        })
        .collect();

    let design = Design {
        name: name.to_owned(),
        threads,
        points,
    };

    Ok(SvgCompileReport {
        design,
        guides,
        elements,
        warnings,
        recipe: recipe.clone(),
        recipe_path: None,
        center_mm: [cx_mm, cy_mm],
        units_per_mm: [unit_scale, y_scale],
        plan,
        hints: hints.into(),
        elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
    })
}

fn compute_content_center_mm(parsed: &ParsedSvg) -> (f64, f64) {
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for el in &parsed.elements {
        if el.detected_kind == StitchKindChoice::Guide {
            continue;
        }
        for sp in &el.subpaths_mm {
            for p in sp {
                min_x = min_x.min(p.x);
                max_x = max_x.max(p.x);
                min_y = min_y.min(p.y);
                max_y = max_y.max(p.y);
            }
        }
    }
    if min_x.is_finite() {
        ((min_x + max_x) * 0.5, (min_y + max_y) * 0.5)
    } else {
        (parsed.page_width_mm * 0.5, parsed.page_height_mm * 0.5)
    }
}

fn resolve_effective_kind(el: &ParsedElement, ov: Option<&ElementOverride>) -> StitchKindChoice {
    match ov.and_then(|o| o.kind) {
        Some(StitchKindChoice::Auto) | None => el.detected_kind,
        Some(other) => other,
    }
}

fn resolve_effective_color(
    base: Rgb,
    ov: Option<&ElementOverride>,
    inline: &ElementOverride,
) -> Rgb {
    ov.and_then(|o| o.color.as_deref())
        .and_then(Rgb::parse)
        .or_else(|| inline.color.as_deref().and_then(Rgb::parse))
        .unwrap_or(base)
}

fn item_anchor_point(item: &PlannedItem, near: Option<Pt>) -> Option<Pt> {
    if !item.element.subpaths_mm.is_empty() {
        if let Some(ref_pt) = near {
            let mut best: Option<(f64, Pt)> = None;
            for sp in &item.element.subpaths_mm {
                for &p in sp {
                    let d = p.dist(ref_pt);
                    if best.is_none_or(|(bd, _)| d < bd) {
                        best = Some((d, p));
                    }
                }
            }
            if let Some((_, pt)) = best {
                return Some(pt);
            }
        } else {
            let mut min_x = f64::INFINITY;
            let mut min_y = f64::INFINITY;
            let mut max_x = f64::NEG_INFINITY;
            let mut max_y = f64::NEG_INFINITY;
            for sp in &item.element.subpaths_mm {
                for &p in sp {
                    min_x = min_x.min(p.x);
                    min_y = min_y.min(p.y);
                    max_x = max_x.max(p.x);
                    max_y = max_y.max(p.y);
                }
            }
            if min_x.is_finite() {
                return Some(Pt::new(0.5 * (min_x + max_x), 0.5 * (min_y + max_y)));
            }
        }
    }
    if let Some(tb) = &item.element.text_block {
        let kp = tb.transform_to_mm * kurbo::Point::new(tb.local_origin.x, tb.local_origin.y);
        return Some(Pt::new(kp.x, kp.y));
    }
    None
}

fn prepare_item_satin_columns(
    el: &ParsedElement,
    kind: StitchKindChoice,
    ov: Option<&ElementOverride>,
    min_stitch_mm: f64,
) -> Vec<satin::PreparedSatin> {
    let inline = &el.inline_defaults;
    let zigzag_spacing_mm = ov
        .and_then(|o| o.row_spacing_mm)
        .or(inline.row_spacing_mm)
        .unwrap_or(0.40)
        .clamp(0.20, 2.0);
    let pull_comp = ov
        .and_then(|o| o.pull_compensation_mm)
        .or(inline.pull_compensation_mm)
        .unwrap_or(0.15)
        .clamp(0.0, 1.0);
    let max_stitch_length_mm = ov
        .and_then(|o| o.max_stitch_length_mm)
        .or(inline.max_stitch_length_mm)
        .unwrap_or(7.0)
        .clamp(3.0, 12.0);
    let underlay = ov
        .and_then(|o| o.underlay)
        .or(inline.underlay)
        .unwrap_or(UnderlayMode::Auto);

    match kind {
        StitchKindChoice::SatinColumn => {
            let reverse_rails = ov
                .and_then(|o| o.reverse_rails)
                .or(inline.reverse_rails)
                .unwrap_or(RailReverseMode::Auto);
            satin::prepare_satin_column(&satin::SatinColumnInput {
                owner_idx: 0,
                subpaths: el.subpaths_mm.clone(),
                zigzag_spacing_mm,
                pull_comp_mm: pull_comp,
                max_stitch_length_mm,
                underlay,
                reverse_rails,
                min_stitch_mm,
            })
            .into_iter()
            .collect()
        }
        StitchKindChoice::SatinLine => {
            let width_mm = ov
                .and_then(|o| o.satin_width_mm)
                .or(inline.satin_width_mm)
                .unwrap_or_else(|| el.stroke_width_mm.max(1.4))
                .clamp(0.8, 12.0);
            satin::expand_satin_line_subpaths(&el.subpaths_mm, &el.closed_flags, width_mm)
                .into_iter()
                .filter_map(|rails| {
                    satin::prepare_satin_column(&satin::SatinColumnInput {
                        owner_idx: 0,
                        subpaths: rails,
                        zigzag_spacing_mm,
                        pull_comp_mm: pull_comp,
                        max_stitch_length_mm,
                        underlay,
                        reverse_rails: RailReverseMode::None,
                        min_stitch_mm,
                    })
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

fn collect_later_tatami_covers(later: &[PlannedItem]) -> Vec<tatami::CoverMask> {
    later
        .iter()
        .filter(|it| it.effective_kind == StitchKindChoice::Tatami && !it.element.subpaths_mm.is_empty())
        .map(|it| tatami::CoverMask {
            rings: it.element.subpaths_mm.clone(),
            fill_rule: it.element.fill_rule,
        })
        .collect()
}

/// Compute a jump-minimized sewing order across elements in `report`.
///
/// Groups sewn elements by Designer 1 SHV color (preserving first-seen color layering order)
/// and runs nearest-neighbor + 2-opt spatial refinement within each color group to reduce
/// hoop travel and trims. Unsewn/guide elements remain at the end.
pub fn optimize_sewing_order(report: &SvgCompileReport) -> Vec<String> {
    let mut color_groups: Vec<(u8, Vec<usize>)> = Vec::new();
    let mut unsewn: Vec<usize> = Vec::new();

    for (idx, el) in report.elements.iter().enumerate() {
        if !el.effective_kind.is_sewn() || el.stitch_count == 0 {
            unsewn.push(idx);
            continue;
        }
        let rgb = Rgb::parse(&el.color_hex).unwrap_or(Rgb::new(0, 0, 0));
        let shv_idx = crate::color::nearest_shv_color(rgb).index;
        if let Some((_, group)) = color_groups.iter_mut().find(|(c, _)| *c == shv_idx) {
            group.push(idx);
        } else {
            color_groups.push((shv_idx, vec![idx]));
        }
    }

    let center_of = |idx: usize| -> (f64, f64) {
        if let Some([l, b, r, t]) = report.elements[idx].bounds_units {
            ((l + r) as f64 * 0.05, (b + t) as f64 * 0.05)
        } else {
            (0.0, 0.0)
        }
    };
    let dist_between = |a: usize, b: usize| -> f64 {
        let ca = center_of(a);
        let cb = center_of(b);
        (ca.0 - cb.0).hypot(ca.1 - cb.1)
    };

    let mut ordered_ids = Vec::with_capacity(report.elements.len());
    let mut last_pos = (0.0_f64, 0.0_f64);

    for (_, group) in color_groups {
        if group.len() <= 1 {
            for idx in group {
                last_pos = center_of(idx);
                ordered_ids.push(report.elements[idx].id.clone());
            }
            continue;
        }
        // Nearest-neighbor seed starting closest to `last_pos`.
        let mut remaining = group;
        let mut tour = Vec::with_capacity(remaining.len());
        let first_pos = (0..remaining.len())
            .min_by(|&a, &b| {
                let ca = center_of(remaining[a]);
                let cb = center_of(remaining[b]);
                let da = (ca.0 - last_pos.0).hypot(ca.1 - last_pos.1);
                let db = (cb.0 - last_pos.0).hypot(cb.1 - last_pos.1);
                da.total_cmp(&db)
            })
            .unwrap_or(0);
        tour.push(remaining.swap_remove(first_pos));
        while !remaining.is_empty() {
            let cur = *tour.last().unwrap();
            let best_i = (0..remaining.len())
                .min_by(|&a, &b| dist_between(cur, remaining[a]).total_cmp(&dist_between(cur, remaining[b])))
                .unwrap_or(0);
            tour.push(remaining.swap_remove(best_i));
        }
        // 2-opt refinement pass.
        if tour.len() >= 4 {
            let mut improved = true;
            let mut passes = 0;
            while improved && passes < 16 {
                improved = false;
                passes += 1;
                for i in 0..(tour.len() - 2) {
                    for j in (i + 2)..tour.len() {
                        let before = dist_between(tour[i], tour[i + 1])
                            + if j + 1 < tour.len() {
                                dist_between(tour[j], tour[j + 1])
                            } else {
                                0.0
                            };
                        let after = dist_between(tour[i], tour[j])
                            + if j + 1 < tour.len() {
                                dist_between(tour[i + 1], tour[j + 1])
                            } else {
                                0.0
                            };
                        if after + 0.05 < before {
                            tour[i + 1..=j].reverse();
                            improved = true;
                        }
                    }
                }
            }
        }
        if let Some(&end_idx) = tour.last() {
            last_pos = center_of(end_idx);
        }
        for idx in tour {
            ordered_ids.push(report.elements[idx].id.clone());
        }
    }

    for idx in unsewn {
        ordered_ids.push(report.elements[idx].id.clone());
    }
    ordered_ids
}

#[allow(clippy::too_many_arguments)]
fn digitize_element(
    el: &ParsedElement,
    kind: StitchKindChoice,
    ov: Option<&ElementOverride>,
    standalone: Option<&StandaloneLettering>,
    min_stitch_mm: f64,
    trim_distance_mm: f64,
    underpath_routing: bool,
    start_hint: Option<Pt>,
    end_hint: Option<Pt>,
    covers: &[tatami::CoverMask],
    overlap_margin_mm: f64,
    warnings: &mut Vec<String>,
) -> Vec<EmittedMove> {
    let pinned_start = ov.and_then(|o| o.start_mm).map(|[x, y]| Pt::new(x, y));
    let pinned_end = ov.and_then(|o| o.end_mm).map(|[x, y]| Pt::new(x, y));
    let inline = &el.inline_defaults;
    let angle_deg = ov
        .and_then(|o| o.angle_deg)
        .or(inline.angle_deg)
        .unwrap_or(0.0);
    let stitch_length_mm = ov
        .and_then(|o| o.stitch_length_mm)
        .or(inline.stitch_length_mm);
    let max_stitch_length_mm = ov
        .and_then(|o| o.max_stitch_length_mm)
        .or(inline.max_stitch_length_mm)
        .unwrap_or(7.0)
        .clamp(3.0, 12.0);
    let underlay = ov
        .and_then(|o| o.underlay)
        .or(inline.underlay)
        .unwrap_or(UnderlayMode::Auto);
    let reverse_rails = ov
        .and_then(|o| o.reverse_rails)
        .or(inline.reverse_rails)
        .unwrap_or(RailReverseMode::Auto);

    match kind {
        StitchKindChoice::Ignore | StitchKindChoice::Guide => Vec::new(),
        StitchKindChoice::Lettering | StitchKindChoice::Auto if el.text_block.is_some() => {
            let block = el.text_block.as_ref().expect("checked text_block");
            let text = ov
                .and_then(|o| o.text_override.as_deref())
                .or(standalone.map(|s| s.text.as_str()))
                .unwrap_or(&block.text);
            let font = ov
                .and_then(|o| o.font)
                .or(inline.font)
                .or(standalone.map(|s| s.font))
                .unwrap_or_default();
            let cap_height_mm = ov
                .and_then(|o| o.cap_height_mm)
                .or(inline.cap_height_mm)
                .or(standalone.map(|s| s.cap_height_mm))
                .unwrap_or(block.cap_height_mm)
                .clamp(2.5, 90.0);
            let letter_spacing_pct = ov
                .and_then(|o| o.letter_spacing_pct)
                .or(inline.letter_spacing_pct)
                .or(standalone.map(|s| s.letter_spacing_pct))
                .unwrap_or(100.0)
                .clamp(50.0, 220.0);
            let arch_deg = ov
                .and_then(|o| o.arch_deg)
                .or(inline.arch_deg)
                .or(standalone.map(|s| s.arch_deg))
                .unwrap_or(0.0)
                .clamp(-180.0, 180.0);
            let letter_trim = ov
                .and_then(|o| o.letter_trim)
                .or(inline.letter_trim)
                .or(standalone.map(|s| s.letter_trim))
                .unwrap_or(LetterTrimMode::Auto);
            let row_spacing_mm = ov
                .and_then(|o| o.row_spacing_mm)
                .or(inline.row_spacing_mm)
                .unwrap_or(0.40)
                .clamp(0.20, 1.5);
            let pull_comp_mm = ov
                .and_then(|o| o.pull_compensation_mm)
                .or(inline.pull_compensation_mm)
                .or(standalone.map(|s| s.pull_compensation_mm))
                .unwrap_or(0.15)
                .clamp(0.0, 1.0);

            font::generate_text_stitches(&font::TextStitchParams {
                text,
                font,
                cap_height_mm,
                letter_spacing_pct,
                arch_deg,
                anchor: block.anchor,
                local_origin: block.local_origin,
                transform_to_mm: block.transform_to_mm,
                base_cap_height_mm: block.cap_height_mm,
                letter_trim,
                row_spacing_mm,
                pull_comp_mm,
                max_stitch_length_mm,
                underlay,
                min_stitch_mm,
                trim_distance_mm,
                underpath_routing,
            })
        }
        StitchKindChoice::Tatami => {
            let row_spacing_mm = ov
                .and_then(|o| o.row_spacing_mm)
                .or(inline.row_spacing_mm)
                .unwrap_or(0.38)
                .clamp(0.18, 2.5);
            let stitch_len = stitch_length_mm.unwrap_or(3.2).clamp(1.0, 7.0);
            let pull_comp = ov
                .and_then(|o| o.pull_compensation_mm)
                .or(inline.pull_compensation_mm)
                .unwrap_or(0.10)
                .clamp(0.0, 1.0);
            tatami::generate_tatami_with_covers(
                &el.subpaths_mm,
                el.fill_rule,
                angle_deg,
                row_spacing_mm,
                stitch_len,
                pull_comp,
                underlay,
                min_stitch_mm,
                trim_distance_mm,
                underpath_routing || pinned_start.is_some() || pinned_end.is_some(),
                pinned_start.or(start_hint),
                pinned_end.or(end_hint),
                pinned_start.is_some(),
                covers,
                overlap_margin_mm,
            )
        }
        StitchKindChoice::SatinColumn => {
            let zigzag_spacing_mm = ov
                .and_then(|o| o.row_spacing_mm)
                .or(inline.row_spacing_mm)
                .unwrap_or(0.40)
                .clamp(0.20, 2.0);
            let pull_comp = ov
                .and_then(|o| o.pull_compensation_mm)
                .or(inline.pull_compensation_mm)
                .unwrap_or(0.15)
                .clamp(0.0, 1.0);
            match satin::generate_satin_column(
                &el.subpaths_mm,
                zigzag_spacing_mm,
                pull_comp,
                max_stitch_length_mm,
                underlay,
                reverse_rails,
                min_stitch_mm,
            ) {
                Some(moves) => moves,
                None => {
                    warnings.push(format!(
                        "#{} could not pair 2 satin rails; fell back to running stitch",
                        el.id
                    ));
                    running::generate_running_routed(
                        &el.subpaths_mm,
                        &el.closed_flags,
                        stitch_length_mm.unwrap_or(2.0),
                        1,
                        min_stitch_mm,
                        trim_distance_mm,
                        start_hint.filter(|_| underpath_routing),
                        None,
                        underpath_routing,
                    )
                }
            }
        }
        StitchKindChoice::SatinLine => {
            let zigzag_spacing_mm = ov
                .and_then(|o| o.row_spacing_mm)
                .or(inline.row_spacing_mm)
                .unwrap_or(0.40)
                .clamp(0.20, 2.0);
            let pull_comp = ov
                .and_then(|o| o.pull_compensation_mm)
                .or(inline.pull_compensation_mm)
                .unwrap_or(0.15)
                .clamp(0.0, 1.0);
            let width_mm = ov
                .and_then(|o| o.satin_width_mm)
                .or(inline.satin_width_mm)
                .unwrap_or_else(|| el.stroke_width_mm.max(1.4))
                .clamp(0.8, 12.0);
            satin::generate_satin_line(
                &el.subpaths_mm,
                &el.closed_flags,
                width_mm,
                zigzag_spacing_mm,
                pull_comp,
                max_stitch_length_mm,
                underlay,
                min_stitch_mm,
                trim_distance_mm,
            )
        }
        StitchKindChoice::Bean => {
            let passes = ov
                .and_then(|o| o.bean_passes)
                .or(inline.bean_passes)
                .unwrap_or(3)
                .clamp(2, 7);
            running::generate_running_routed(
                &el.subpaths_mm,
                &el.closed_flags,
                stitch_length_mm.unwrap_or(2.2),
                passes,
                min_stitch_mm,
                trim_distance_mm,
                pinned_start.or(start_hint.filter(|_| underpath_routing)),
                pinned_end,
                underpath_routing,
            )
        }
        StitchKindChoice::Running | StitchKindChoice::Auto | StitchKindChoice::Lettering => {
            running::generate_running_routed(
                &el.subpaths_mm,
                &el.closed_flags,
                stitch_length_mm.unwrap_or(2.0),
                1,
                min_stitch_mm,
                trim_distance_mm,
                pinned_start.or(start_hint.filter(|_| underpath_routing)),
                pinned_end,
                underpath_routing,
            )
        }
    }
}

/// Remove accidental consecutive near-duplicate stitches (< min_stitch_mm) while keeping endpoints & jumps.
fn sanitize_element_moves(moves: Vec<EmittedMove>, min_stitch_mm: f64) -> Vec<EmittedMove> {
    let eps = min_stitch_mm.clamp(0.10, 0.35);
    let mut out: Vec<EmittedMove> = Vec::with_capacity(moves.len());
    for (idx, mv) in moves.iter().copied().enumerate() {
        let keep_endpoint = matches!(
            moves.get(idx + 1),
            None | Some(EmittedMove::Jump(_) | EmittedMove::Trim(_))
        );
        match mv {
            EmittedMove::Jump(_) | EmittedMove::Trim(_) => out.push(mv),
            EmittedMove::Stitch(p) => {
                if let Some(EmittedMove::Stitch(prev)) = out.last().copied() {
                    let d = prev.dist(p);
                    if d < 0.05 || (d < eps && !keep_endpoint) {
                        continue;
                    }
                }
                out.push(EmittedMove::Stitch(p));
            }
        }
    }
    out
}

fn sanitize_attributed_moves(
    moves: Vec<satin::AttributedMove>,
    min_stitch_mm: f64,
) -> Vec<satin::AttributedMove> {
    let eps = min_stitch_mm.clamp(0.10, 0.35);
    let mut out: Vec<satin::AttributedMove> = Vec::with_capacity(moves.len());
    for (idx, am) in moves.iter().copied().enumerate() {
        let keep_endpoint = matches!(
            moves.get(idx + 1).map(|m| m.mv),
            None | Some(EmittedMove::Jump(_) | EmittedMove::Trim(_))
        );
        match am.mv {
            EmittedMove::Jump(_) | EmittedMove::Trim(_) => out.push(am),
            EmittedMove::Stitch(p) => {
                if let Some(satin::AttributedMove {
                    mv: EmittedMove::Stitch(prev),
                    ..
                }) = out.last().copied()
                {
                    let d = prev.dist(p);
                    if d < 0.05 || (d < eps && !keep_endpoint) {
                        continue;
                    }
                }
                out.push(am);
            }
        }
    }
    out
}

#[derive(Debug, Clone)]
struct PlannedItem {
    order_idx: usize,
    element: ParsedElement,
    effective_kind: StitchKindChoice,
    effective_color: Rgb,
    thread: Thread,
    is_standalone_lettering: bool,
    standalone: Option<StandaloneLettering>,
}

#[derive(Debug, Clone)]
struct RawStreamMove {
    pos: Pt,
    command: StitchCommand,
}

fn emit_tie_in(stream: &mut Vec<RawStreamMove>, start: Pt, next_hint: Pt) -> usize {
    let mut added = 0;
    // After a mid-stream Jump/Trim, ensure the needle anchors at `start` before locking.
    let needs_anchor = stream
        .last()
        .is_some_and(|m| !matches!(m.command, StitchCommand::Stitch));
    if needs_anchor {
        stream.push(RawStreamMove {
            pos: start,
            command: StitchCommand::Stitch,
        });
        added += 1;
    }
    let dir = next_hint.sub(start).normalized_or(Pt::new(1.0, 0.0));
    let p1 = start.add(dir.scale(0.42));
    stream.push(RawStreamMove {
        pos: p1,
        command: StitchCommand::Stitch,
    });
    stream.push(RawStreamMove {
        pos: start,
        command: StitchCommand::Stitch,
    });
    added + 2
}

fn emit_tie_off(stream: &mut Vec<RawStreamMove>) -> usize {
    let Some(last) = stream.last().cloned() else {
        return 0;
    };
    if !matches!(last.command, StitchCommand::Stitch) {
        return 0;
    }
    let prev_stitch = stream
        .iter()
        .rev()
        .skip(1)
        .find(|m| matches!(m.command, StitchCommand::Stitch) && m.pos.dist(last.pos) > 0.1)
        .map(|m| m.pos)
        .unwrap_or_else(|| last.pos.add(Pt::new(-1.0, 0.0)));
    let back_dir = prev_stitch.sub(last.pos).normalized_or(Pt::new(-1.0, 0.0));
    let p_back = last.pos.add(back_dir.scale(0.42));
    stream.push(RawStreamMove {
        pos: p_back,
        command: StitchCommand::Stitch,
    });
    stream.push(RawStreamMove {
        pos: last.pos,
        command: StitchCommand::Stitch,
    });
    2
}

// ---------------------------------------------------------------------------
// Internal Geometry & SVG Intermediate Types (shared by submodules)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Pt {
    pub x: f64,
    pub y: f64,
}

impl Pt {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn add(self, other: Self) -> Self {
        Self::new(self.x + other.x, self.y + other.y)
    }

    pub fn sub(self, other: Self) -> Self {
        Self::new(self.x - other.x, self.y - other.y)
    }

    pub fn scale(self, k: f64) -> Self {
        Self::new(self.x * k, self.y * k)
    }

    pub fn dot(self, other: Self) -> f64 {
        self.x * other.x + self.y * other.y
    }

    pub fn cross(self, other: Self) -> f64 {
        self.x * other.y - self.y * other.x
    }

    pub fn norm_sq(self) -> f64 {
        self.dot(self)
    }

    pub fn norm(self) -> f64 {
        self.x.hypot(self.y)
    }

    pub fn dist(self, other: Self) -> f64 {
        self.sub(other).norm()
    }

    pub fn dist_sq(self, other: Self) -> f64 {
        self.sub(other).norm_sq()
    }

    pub fn lerp(self, other: Self, t: f64) -> Self {
        Self::new(
            self.x + (other.x - self.x) * t,
            self.y + (other.y - self.y) * t,
        )
    }

    pub fn normalized_or(self, fallback: Self) -> Self {
        let len = self.norm();
        if len > 1e-9 {
            self.scale(1.0 / len)
        } else {
            fallback
        }
    }

    pub fn rot_rad(self, rad: f64) -> Self {
        let (s, c) = rad.sin_cos();
        Self::new(self.x * c - self.y * s, self.x * s + self.y * c)
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum EmittedMove {
    Stitch(Pt),
    Jump(Pt),
    Trim(Pt),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FillRule {
    NonZero,
    EvenOdd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum TextAnchor {
    #[default]
    Start,
    Middle,
    End,
}

#[derive(Debug, Clone)]
pub(crate) struct ParsedTextBlock {
    pub text: String,
    pub anchor: TextAnchor,
    pub cap_height_mm: f64,
    pub local_origin: Pt,
    pub transform_to_mm: Affine,
}

#[derive(Debug, Clone)]
pub(crate) struct ParsedElement {
    pub id: String,
    pub label: Option<String>,
    pub tag: String,
    pub color: Rgb,
    pub detected_kind: StitchKindChoice,
    pub subpaths_mm: Vec<Vec<Pt>>,
    pub closed_flags: Vec<bool>,
    pub fill: Option<(Rgb, f64)>,
    pub fill_rule: FillRule,
    pub stroke_width_mm: f64,
    pub inline_defaults: ElementOverride,
    pub text_block: Option<ParsedTextBlock>,
}

#[derive(Debug, Clone)]
pub(crate) struct ParsedSvg {
    pub page_width_mm: f64,
    pub page_height_mm: f64,
    pub elements: Vec<ParsedElement>,
    pub warnings: Vec<String>,
    pub min_stitch_len_mm: Option<f64>,
    pub collapse_len_mm: Option<f64>,
}

pub(crate) fn dedupe_consecutive(pts: Vec<Pt>, min_eps: f64) -> Vec<Pt> {
    let mut out: Vec<Pt> = Vec::with_capacity(pts.len());
    for p in pts {
        if out.last().is_none_or(|prev| prev.dist(p) >= min_eps) {
            out.push(p);
        }
    }
    out
}

pub(crate) fn polyline_length(pts: &[Pt]) -> f64 {
    pts.windows(2).map(|w| w[0].dist(w[1])).sum()
}

pub(crate) fn is_closed_ring(pts: &[Pt], tol: f64) -> bool {
    pts.len() >= 3 && pts.first().unwrap().dist(*pts.last().unwrap()) <= tol
}

pub(crate) fn signed_area(pts: &[Pt]) -> f64 {
    if pts.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        sum += a.x * b.y - b.x * a.y;
    }
    0.5 * sum
}

pub(crate) fn point_in_ring(p: Pt, ring: &[Pt]) -> bool {
    if ring.len() < 3 {
        return false;
    }
    let mut inside = false;
    let n = ring.len();
    for i in 0..n {
        let a = ring[i];
        let b = ring[(i + 1) % n];
        if (a.y > p.y) != (b.y > p.y) {
            let x_int = a.x + (p.y - a.y) * (b.x - a.x) / (b.y - a.y);
            if p.x < x_int {
                inside = !inside;
            }
        }
    }
    inside
}

pub(crate) fn point_in_fill(p: Pt, rings: &[Vec<Pt>], fill_rule: FillRule) -> bool {
    match fill_rule {
        FillRule::EvenOdd => {
            let mut inside = false;
            for ring in rings {
                if point_in_ring(p, ring) {
                    inside = !inside;
                }
            }
            inside
        }
        FillRule::NonZero => {
            let mut wind = 0i32;
            for ring in rings {
                let n = ring.len();
                if n < 3 {
                    continue;
                }
                for i in 0..n {
                    let a = ring[i];
                    let b = ring[(i + 1) % n];
                    let is_left = (b.x - a.x) * (p.y - a.y) - (p.x - a.x) * (b.y - a.y);
                    if a.y <= p.y {
                        if b.y > p.y && is_left > 0.0 {
                            wind += 1;
                        }
                    } else if b.y <= p.y && is_left < 0.0 {
                        wind -= 1;
                    }
                }
            }
            wind != 0
        }
    }
}

pub(crate) fn segment_inside_fill(a: Pt, b: Pt, rings: &[Vec<Pt>], fill_rule: FillRule) -> bool {
    if !(point_in_fill(a.lerp(b, 0.25), rings, fill_rule)
        && point_in_fill(a.lerp(b, 0.5), rings, fill_rule)
        && point_in_fill(a.lerp(b, 0.75), rings, fill_rule))
    {
        return false;
    }
    for ring in rings {
        let n = ring.len();
        if n < 2 {
            continue;
        }
        for i in 0..n {
            let e0 = ring[i];
            let e1 = ring[(i + 1) % n];
            if segment_closest_points(a, b, e0, e1).0 < 1e-4 {
                return false;
            }
        }
    }
    true
}

pub(crate) fn sample_at_distance(pts: &[Pt], s: f64) -> Pt {
    if pts.is_empty() {
        return Pt::new(0.0, 0.0);
    }
    if pts.len() == 1 || s <= 0.0 {
        return pts[0];
    }
    let mut remaining = s;
    for w in pts.windows(2) {
        let seg = w[0].dist(w[1]);
        if seg > 1e-9 && remaining <= seg {
            return w[0].lerp(w[1], (remaining / seg).clamp(0.0, 1.0));
        }
        remaining -= seg;
    }
    *pts.last().unwrap()
}

pub(crate) fn closest_point_on_segment(p: Pt, a: Pt, b: Pt) -> (f64, Pt, f64) {
    let ab = b.sub(a);
    let len_sq = ab.norm_sq();
    if len_sq <= 1e-12 {
        return (p.dist(a), a, 0.0);
    }
    let t = (p.sub(a).dot(ab) / len_sq).clamp(0.0, 1.0);
    let q = a.lerp(b, t);
    (p.dist(q), q, t)
}

pub(crate) fn closest_point_on_polyline(p: Pt, pts: &[Pt]) -> (f64, f64, Pt) {
    if pts.is_empty() {
        return (f64::INFINITY, 0.0, Pt::new(0.0, 0.0));
    }
    if pts.len() == 1 {
        return (p.dist(pts[0]), 0.0, pts[0]);
    }
    let mut best_dist = f64::INFINITY;
    let mut best_s = 0.0;
    let mut best_pt = pts[0];
    let mut acc_s = 0.0;
    for w in pts.windows(2) {
        let seg_len = w[0].dist(w[1]);
        let (d, q, t) = closest_point_on_segment(p, w[0], w[1]);
        if d < best_dist {
            best_dist = d;
            best_s = acc_s + t * seg_len;
            best_pt = q;
        }
        acc_s += seg_len;
    }
    (best_dist, best_s, best_pt)
}

pub(crate) fn segment_closest_points(a0: Pt, a1: Pt, b0: Pt, b1: Pt) -> (f64, f64, f64) {
    // Exact check for proper or touching intersection first.
    let da = a1.sub(a0);
    let db = b1.sub(b0);
    let denom = da.cross(db);
    if denom.abs() > 1e-10 {
        let diff = b0.sub(a0);
        let ta = diff.cross(db) / denom;
        let tb = diff.cross(da) / denom;
        if (0.0..=1.0).contains(&ta) && (0.0..=1.0).contains(&tb) {
            return (0.0, ta, tb);
        }
    }
    // Otherwise closest endpoint-to-segment pair.
    let mut best = (f64::INFINITY, 0.0, 0.0);
    let (d, _, tb) = closest_point_on_segment(a0, b0, b1);
    if d < best.0 {
        best = (d, 0.0, tb);
    }
    let (d, _, tb) = closest_point_on_segment(a1, b0, b1);
    if d < best.0 {
        best = (d, 1.0, tb);
    }
    let (d, _, ta) = closest_point_on_segment(b0, a0, a1);
    if d < best.0 {
        best = (d, ta, 0.0);
    }
    let (d, _, ta) = closest_point_on_segment(b1, a0, a1);
    if d < best.0 {
        best = (d, ta, 1.0);
    }
    best
}

pub(crate) fn polyline_closest_pair(a: &[Pt], b: &[Pt]) -> (f64, f64, f64) {
    if a.len() < 2 || b.len() < 2 {
        return (f64::INFINITY, 0.0, 0.0);
    }
    let mut best = (f64::INFINITY, 0.0, 0.0);
    let mut sa_acc = 0.0;
    for wa in a.windows(2) {
        let la = wa[0].dist(wa[1]);
        let mut sb_acc = 0.0;
        for wb in b.windows(2) {
            let lb = wb[0].dist(wb[1]);
            let (d, ta, tb) = segment_closest_points(wa[0], wa[1], wb[0], wb[1]);
            if d < best.0 {
                best = (d, sa_acc + ta * la, sb_acc + tb * lb);
                if d == 0.0 {
                    return best;
                }
            }
            sb_acc += lb;
        }
        sa_acc += la;
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidecar_recipe_path_and_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let svg_path = dir.path().join("badge.svg");
        assert_eq!(sidecar_recipe_path(&svg_path), dir.path().join("badge.d1.toml"));

        let mut recipe = SvgStitchRecipe::default();
        assert!(recipe.is_default());
        recipe.color_sort = true;
        recipe.elements.insert(
            "path6".to_owned(),
            ElementOverride {
                kind: Some(StitchKindChoice::Tatami),
                angle_deg: Some(45.0),
                row_spacing_mm: Some(0.35),
                ..Default::default()
            },
        );
        recipe.extra_lettering.push(StandaloneLettering {
            id: "extra_1".to_owned(),
            text: "HELLO".to_owned(),
            ..Default::default()
        });

        let saved = save_sidecar_recipe(&svg_path, &recipe).unwrap();
        assert!(saved.is_file());
        let loaded = load_sidecar_recipe(&svg_path).unwrap().unwrap();
        assert_eq!(loaded, recipe);

        let empty_recipe = SvgStitchRecipe::default();
        save_sidecar_recipe(&svg_path, &empty_recipe).unwrap();
        assert!(!saved.exists());
    }

    #[test]
    fn pinned_routes_and_manual_order_survive_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("route.svg");
        fs::write(&path, r##"<svg xmlns="http://www.w3.org/2000/svg" width="60mm" height="40mm" viewBox="0 0 60 40">
          <path id="line" fill="none" stroke="#ff0000" d="M2 2H18"/>
          <rect id="fill" fill="#0000ff" x="24" y="2" width="24" height="30"/>
          <path id="ring" fill="none" stroke="#ff0000" d="M2 10H18V30H2Z"/>
        </svg>"##).unwrap();
        let mut recipe = SvgStitchRecipe {
            sewing_order: vec!["ring".into(), "removed".into(), "fill".into()],
            color_sort: true,
            underpath_routing: false,
            ..Default::default()
        };
        for (id, target) in [("line", [18., 2.]), ("ring", [18., 30.])] {
            let ov = recipe.elements.entry(id.into()).or_default();
            ov.kind = Some(StitchKindChoice::Running);
            ov.start_mm = Some(target);
        }
        let fill = recipe.elements.entry("fill".into()).or_default();
        fill.start_mm = Some([24., 14.]);
        fill.end_mm = Some([48., 2.]);
        fill.underlay = Some(UnderlayMode::None);
        save_sidecar_recipe(&path, &recipe).unwrap();
        for axis in [InputYAxis::Up, InputYAxis::Down] {
            let opts = LoadOptions {
                input_y_axis: axis,
                scale: 1.25,
                ..Default::default()
            };
            let report = compile_svg_file(&path, &opts, None).unwrap();
            assert_eq!(report.recipe, recipe);
            assert_eq!(report.design.threads.len(), 3);
            let ids: Vec<_> = report.elements.iter().map(|el| el.id.as_str()).collect();
            assert_eq!(ids, ["ring", "fill", "line"]);
            for (el, wanted) in report.elements.iter().zip([
                [[18., 30.], [18., 30.]],
                [[24., 14.], [48., 2.]],
                [[18., 2.], [2., 2.]],
            ]) {
                for ((x, y), [tx, ty]) in el.endpoints.unwrap().into_iter().zip(wanted) {
                    let [a, b] = report.page_mm([x as f32, y as f32]);
                    assert!(
                        (tx - a).hypot(ty - b) < 0.5,
                        "{} got {a},{b} wanted {tx},{ty}",
                        el.id
                    );
                }
            }
        }
    }

    #[test]
    fn routing_pins_guide_underlay_and_compound_paths() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="60mm" height="40mm" viewBox="0 0 60 40">
          <rect id="fill" fill="#0000ff" x="24" y="2" width="24" height="30"/>
          <path id="lines" fill="none" stroke="#ff0000" d="M2 2H18 M2 6H18"/>
        </svg>"##;
        let mut recipe = SvgStitchRecipe::default();
        let line = recipe.elements.entry("lines".into()).or_default();
        line.kind = Some(StitchKindChoice::Running);
        line.start_mm = Some([18., 2.]);
        line.end_mm = Some([2., 6.]);
        for underlay in [UnderlayMode::Auto, UnderlayMode::TatamiCross] {
            let fill = recipe.elements.entry("fill".into()).or_default();
            fill.underlay = Some(underlay);
            fill.start_mm = Some([48., 18.]);
            fill.end_mm = Some([24., 32.]);
            let report = compile_svg_str(svg, "pins", &LoadOptions::default(), &recipe).unwrap();
            for (el, wanted) in report
                .elements
                .iter()
                .zip([[[48., 18.], [24., 32.]], [[18., 2.], [2., 6.]]])
            {
                for ((x, y), [tx, ty]) in el.endpoints.unwrap().into_iter().zip(wanted) {
                    let [a, b] = report.page_mm([x as f32, y as f32]);
                    assert!(
                        (tx - a).hypot(ty - b) < 1.4,
                        "{} {underlay:?} got {a},{b} wanted {tx},{ty}",
                        el.id
                    );
                }
            }
        }
    }

    #[test]
    fn guides_are_reported_without_changing_the_stitches() {
        let sew = |guides: &str, recipe: &SvgStitchRecipe| {
            let svg = format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:inkscape="http://www.inkscape.org/namespaces/inkscape" xmlns:inkstitch="http://inkstitch.org/namespace" width="50mm" height="50mm" viewBox="0 0 50 50">
                <g fill="none" stroke="#0000ff" stroke-width="1.6">
                  <path id="a" d="M10 10V30"/>{guides}<path id="b" d="M10 20H40"/>
                </g></svg>"##
            );
            compile_svg_str(&svg, "guides", &LoadOptions::default(), recipe).unwrap()
        };
        let path = |r: &SvgCompileReport| {
            let points = r.design.points.iter();
            points.map(|p| (p.x, p.y, p.command.clone())).collect::<Vec<_>>()
        };
        let auto = SvgStitchRecipe::default();
        let plain = sew("", &auto);
        assert!(plain.guides.is_empty());

        // An inherited label wins over every stitch setting. The far-off
        // shape must not move the design's center either.
        let marked = sew(
            r##"<g inkscape:label="Strap [guide]" inkstitch:ignore_object="True" transform="translate(5 0)">
              <rect width="4" height="6" style="fill:#aa0000;fill-opacity:0.8;stroke:none"/>
              <path inkstitch:satin_column="True" stroke="#00ff00" d="M0 45H9"/>
            </g>"##,
            &auto,
        );
        assert!(path(&marked) == path(&plain));
        assert_eq!(marked.design.threads.len(), 1);
        let [strap, line] = &*marked.guides else {
            panic!("{:?}", marked.guides)
        };
        assert_eq!(strap.fill, Some((Rgb::new(170, 0, 0), 0.5)));
        assert!(strap.closed && !line.closed);
        assert_eq!(line.color, Rgb::new(0, 255, 0));
        for (point, wanted) in line.points.iter().zip([[5.0, 45.0], [14.0, 45.0]]) {
            let page = marked.page_mm(*point);
            assert!((page[0] - wanted[0]).hypot(page[1] - wanted[1]) < 1e-3);
        }

        let hole = r#"<circle id="hole" cx="25" cy="5" r="3"/>"#;
        let ignored = format!(r#"<g inkstitch:ignore_object="true">{hole}</g>"#);
        let ignored = sew(&ignored, &auto);
        assert!(path(&ignored) == path(&plain));
        assert!(ignored.guides.is_empty());

        // The Stitcher can turn an ordinary shape into a guide.
        assert!(path(&sew(hole, &auto)) != path(&plain));
        let mut recipe = auto.clone();
        recipe.elements.entry("hole".into()).or_default().kind = Some(StitchKindChoice::Guide);
        let recipe = toml::from_str(&toml::to_string(&recipe).unwrap()).unwrap();
        let chosen = sew(hole, &recipe);
        assert!(path(&chosen) == path(&plain));
        assert_eq!(chosen.guides.len(), 1);
    }

    #[test]
    fn pinned_satin_keeps_both_ends_when_touching_other_columns() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="50mm" height="40mm" viewBox="0 0 50 40">
          <g fill="none" stroke="#0000ff" stroke-width="1.6">
            <path id="left" d="M5 5V25"/>
            <path id="bar" d="M5 14H35 M5 16H35 M20 14V16"/>
            <path id="right" d="M35 5V25"/>
            <circle id="ring" cx="43" cy="15" r="4"/>
          </g>
        </svg>"##;
        for underpath_routing in [true, false] {
            let mut recipe = SvgStitchRecipe {
                underpath_routing,
                ..Default::default()
            };
            let bar = recipe.elements.entry("bar".into()).or_default();
            bar.start_mm = Some([35., 15.]);
            bar.end_mm = Some([35., 15.]);
            let report = compile_svg_str(svg, "pins", &LoadOptions::default(), &recipe).unwrap();
            let el = &report.elements[1];
            assert_eq!(el.effective_kind, StitchKindChoice::SatinColumn);
            assert!(el.satin_ends.is_some());
            assert!(report.elements[0].satin_ends.is_some());
            assert!(report.elements[3].satin_ends.is_none());
            for (x, y) in el.endpoints.unwrap() {
                let [a, _] = report.page_mm([x as f32, y as f32]);
                assert!((a - 35.).abs() < 0.1, "wrong satin end at {a}");
            }
            let shv = crate::shv::build_shv(&report.design, &Default::default()).unwrap();
            crate::shv::validate_generated_shv(&shv).unwrap();
        }
    }

    #[test]
    fn compiles_mixed_svg_modes_and_validates_shv() {
        use crate::shv::{ShvOptions, build_shv, validate_generated_shv};

        let svg = r##"
        <svg xmlns="http://www.w3.org/2000/svg"
             xmlns:inkscape="http://www.inkscape.org/namespaces/inkscape"
             width="90mm" height="90mm" viewBox="0 0 90 90">
          <path id="badge_fill" fill="#30ae30" stroke="none"
                d="M 10,10 H 80 V 80 H 10 Z M 30,30 V 60 H 60 V 30 Z"/>
          <circle id="satin_ring" cx="45" cy="45" r="26" fill="none" stroke="#0e5fbb" stroke-width="2.4"/>
          <path id="bean_line" fill="none" stroke="#dc2626" stroke-width="0.4"
                inkscape:label="trim [bean]" d="M 15,75 L 75,75"/>
          <text id="label_txt" x="45" y="48" font-size="11" text-anchor="middle" fill="#ffffff">D1</text>
        </svg>"##;

        let mut recipe = SvgStitchRecipe::default();
        recipe.color_sort = true;
        recipe.extra_lettering.push(StandaloneLettering {
            id: "sub_title".to_owned(),
            text: "STUDIO".to_owned(),
            y_mm: -32.0,
            cap_height_mm: 8.0,
            ..Default::default()
        });

        let report =
            compile_svg_str(svg, "mixed_test", &LoadOptions::default(), &recipe).unwrap();
        assert_eq!(report.elements.len(), 5);
        let by_id = |id: &str| {
            report
                .elements
                .iter()
                .find(|e| e.id == id)
                .unwrap()
                .effective_kind
        };
        assert_eq!(by_id("badge_fill"), StitchKindChoice::Tatami);
        assert_eq!(by_id("satin_ring"), StitchKindChoice::SatinLine);
        assert_eq!(by_id("bean_line"), StitchKindChoice::Bean);
        assert_eq!(by_id("label_txt"), StitchKindChoice::Lettering);
        assert_eq!(by_id("sub_title"), StitchKindChoice::Lettering);
        // color_sort grouped #0e5fbb (satin_ring + sub_title) into one stop -> 4 thread stops total.
        assert_eq!(report.design.threads.len(), 4);

        let preflight = report.design.preflight();
        assert_eq!(preflight.dense_knot_clusters, 0);
        assert_eq!(preflight.long_stitch_count_7mm, 0);

        let shv = build_shv(&report.design, &ShvOptions::default()).unwrap();
        validate_generated_shv(&shv).unwrap();
    }

    #[test]
    fn routes_same_color_fill_and_touching_satin_elements_preserving_summaries() {
        use crate::shv::{ShvOptions, build_shv, validate_generated_shv};

        let svg = r##"
        <svg xmlns="http://www.w3.org/2000/svg" width="90mm" height="60mm" viewBox="0 0 90 60">
          <path id="u_fill" fill="#0e5fbb" stroke="none"
                d="M 10,10 L 36,10 L 36,46 L 28,46 L 28,22 L 18,22 L 18,46 L 10,46 Z"/>
          <path id="h_left" fill="none" stroke="#0e5fbb" stroke-width="0.4"
                d="M 48,14 L 48,46 M 51,14 L 51,46 M 47.5,30 L 51.5,30"/>
          <path id="h_right" fill="none" stroke="#0e5fbb" stroke-width="0.4"
                d="M 66,14 L 66,46 M 69,14 L 69,46 M 65.5,30 L 69.5,30"/>
          <path id="h_bar" fill="none" stroke="#0e5fbb" stroke-width="0.4"
                d="M 49.5,28.5 L 67.5,28.5 M 49.5,31.5 L 67.5,31.5 M 58,28 L 58,32"/>
        </svg>"##;

        let mut unrouted_recipe = SvgStitchRecipe::default();
        unrouted_recipe.underpath_routing = false;
        let routed_recipe = SvgStitchRecipe::default();
        assert!(routed_recipe.underpath_routing);

        let unrouted =
            compile_svg_str(svg, "route_off", &LoadOptions::default(), &unrouted_recipe).unwrap();
        let routed =
            compile_svg_str(svg, "route_on", &LoadOptions::default(), &routed_recipe).unwrap();

        let u_stats = unrouted.design.stats();
        let r_stats = routed.design.stats();
        assert!(
            r_stats.trims + r_stats.jumps < u_stats.trims + u_stats.jumps,
            "expected routed trims+jumps ({}) < unrouted trims+jumps ({})",
            r_stats.trims + r_stats.jumps,
            u_stats.trims + u_stats.jumps
        );

        assert_eq!(routed.elements.len(), 4);
        for el in &routed.elements {
            assert!(el.stitch_count > 0, "element {} had 0 stitches", el.id);
            assert!(el.bounds_units.is_some(), "element {} missing bounds", el.id);
            assert!(el.stitch_range.is_some(), "element {} missing stitch_range", el.id);
        }

        let preflight = routed.design.preflight();
        assert!(
            preflight.issues.is_empty(),
            "expected 0 preflight issues, got {:?}",
            preflight.issues
        );
        let shv = build_shv(&routed.design, &ShvOptions::default()).unwrap();
        validate_generated_shv(&shv).unwrap();
    }

    #[test]
    fn parses_css_style_blocks_and_splits_dual_fill_and_stroke_elements() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="80mm" height="80mm" viewBox="0 0 80 80">
          <style>
            .badge { fill: royalblue; stroke: crimson; stroke-width: 2; }
          </style>
          <rect id="shield" class="badge" x="15" y="15" width="50" height="50"/>
        </svg>"##;
        let report = compile_svg_str(svg, "css_badge", &LoadOptions::default(), &SvgStitchRecipe::default()).unwrap();
        assert_eq!(report.elements.len(), 2);
        assert_eq!(report.elements[0].id, "shield");
        assert_eq!(report.elements[0].effective_kind, StitchKindChoice::Tatami);
        assert_eq!(report.elements[0].color_hex, "#4169e1");
        assert_eq!(report.elements[1].id, "shield__stroke");
        assert_eq!(report.elements[1].effective_kind, StitchKindChoice::SatinLine);
        assert_eq!(report.elements[1].color_hex, "#dc143c");
    }

    #[test]
    fn tatami_overlap_removal_cuts_stitches_and_overlap_area_and_validates_shv() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="80mm" height="80mm" viewBox="0 0 80 80">
          <rect id="bg" x="10" y="10" width="60" height="60" fill="#0e5fbb" stroke="none"/>
          <rect id="fg" x="22" y="22" width="36" height="36" fill="#f20000" stroke="none"/>
        </svg>"##;
        let opts = LoadOptions::default();
        let baseline = compile_svg_str(svg, "layered", &opts, &SvgStitchRecipe::default()).unwrap();
        let knocked_recipe = SvgStitchRecipe {
            remove_overlaps: true,
            ..Default::default()
        };
        let knocked = compile_svg_str(svg, "layered", &opts, &knocked_recipe).unwrap();

        let base_bg = baseline.elements[0].stitch_count;
        let knock_bg = knocked.elements[0].stitch_count;
        assert!(
            knock_bg < (base_bg * 85) / 100,
            "expected overlap removal to reduce background stitches significantly: {base_bg} -> {knock_bg}"
        );
        assert!(
            knocked.design.preflight().multi_stop_overlap_mm2
                < baseline.design.preflight().multi_stop_overlap_mm2 * 0.5
        );
        let shv = crate::shv::build_shv(&knocked.design, &crate::shv::ShvOptions::default()).unwrap();
        crate::shv::validate_generated_shv(&shv).unwrap();
    }

    #[test]
    fn optimize_sewing_order_groups_colors_and_reduces_zigzag_travel() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="100mm" viewBox="0 0 100 100">
          <rect id="a" x="5" y="5" width="8" height="8" fill="#0e5fbb" stroke="none"/>
          <rect id="b" x="85" y="85" width="8" height="8" fill="#0e5fbb" stroke="none"/>
          <rect id="c" x="15" y="10" width="8" height="8" fill="#0e5fbb" stroke="none"/>
          <rect id="d" x="75" y="80" width="8" height="8" fill="#0e5fbb" stroke="none"/>
        </svg>"##;
        let opts = LoadOptions::default();
        let report = compile_svg_str(svg, "opt", &opts, &SvgStitchRecipe::default()).unwrap();
        let order = optimize_sewing_order(&report);
        assert_eq!(order.len(), 4);
        // Should visit (a, c) consecutively and (d, b) consecutively rather than zig-zagging.
        let pos = |id: &str| order.iter().position(|x| x == id).unwrap();
        assert_eq!((pos("a") as isize - pos("c") as isize).abs(), 1);
        assert_eq!((pos("b") as isize - pos("d") as isize).abs(), 1);
    }
}
