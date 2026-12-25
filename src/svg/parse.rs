use crate::color::Rgb;
use crate::svg::{
    ElementOverride, EmbroideryFontId, FillRule, ParsedElement, ParsedSvg, ParsedTextBlock, Pt,
    RailReverseMode, StitchKindChoice, TextAnchor, UnderlayMode, dedupe_consecutive, satin,
    signed_area,
};
use anyhow::{Context, Result};
use kurbo::{Affine, BezPath, Circle, Ellipse, PathEl, Point as KPoint, Rect, RoundedRect, Shape};
use roxmltree::{Document, Node};
use std::collections::HashMap;

const INKSCAPE_NS: &str = "http://www.inkscape.org/namespaces/inkscape";
const INKSTITCH_NS: &str = "http://inkstitch.org/namespace";
const XLINK_NS: &str = "http://www.w3.org/1999/xlink";

#[derive(Debug, Clone)]
struct InheritedStyle {
    fill: Option<Rgb>,
    fill_explicit_none: bool,
    fill_opacity: f64,
    fill_rule: FillRule,
    stroke: Option<Rgb>,
    stroke_width_user: f64,
    stroke_opacity: f64,
    stroke_dashed: bool,
    opacity: f64,
    font_size_user: f64,
    text_anchor: TextAnchor,
    visible: bool,
    /// Set by a `[guide]` label or `ignore_object` on the shape or any parent.
    unsewn: Option<StitchKindChoice>,
}

impl Default for InheritedStyle {
    fn default() -> Self {
        Self {
            fill: Some(Rgb::new(0, 0, 0)),
            fill_explicit_none: false,
            fill_opacity: 1.0,
            fill_rule: FillRule::NonZero,
            stroke: None,
            stroke_width_user: 1.0,
            stroke_opacity: 1.0,
            stroke_dashed: false,
            opacity: 1.0,
            font_size_user: 16.0,
            text_anchor: TextAnchor::Start,
            visible: true,
            unsewn: None,
        }
    }
}

pub(crate) fn parse_svg(svg_xml: &str) -> Result<ParsedSvg> {
    let doc = Document::parse(svg_xml).context("parsing SVG XML")?;
    let root = doc.root_element();
    if root.tag_name().name() != "svg" {
        anyhow::bail!("root XML element is <{}>, expected <svg>", root.tag_name().name());
    }

    let (page_width_mm, page_height_mm, root_to_mm) = compute_root_viewport(root);

    let mut id_map: HashMap<String, Node<'_, '_>> = HashMap::new();
    for node in doc.descendants() {
        if node.is_element()
            && let Some(id) = node.attribute("id")
        {
            id_map.insert(id.to_owned(), node);
        }
    }

    let (min_stitch_len_mm, collapse_len_mm, min_satin_stroke_width_mm) = parse_metadata(root);
    let stylesheet = parse_svg_stylesheets(&doc);

    let mut ctx = ParseContext {
        id_map: &id_map,
        stylesheet: &stylesheet,
        min_satin_stroke_width_mm: min_satin_stroke_width_mm.unwrap_or(1.2).max(0.8),
        elements: Vec::new(),
        warnings: Vec::new(),
        auto_id_counter: 0,
        id_prefix_stack: Vec::new(),
        used_ids: std::collections::HashSet::new(),
    };

    let base_style = apply_style_attributes(root, &InheritedStyle::default(), ctx.stylesheet);
    for child in root.children().filter(|n| n.is_element()) {
        visit_node(&mut ctx, child, root_to_mm, &base_style, None, 0);
    }

    Ok(ParsedSvg {
        page_width_mm,
        page_height_mm,
        elements: ctx.elements,
        warnings: ctx.warnings,
        min_stitch_len_mm,
        collapse_len_mm,
    })
}

#[derive(Debug, Clone)]
enum CssSelector {
    Tag(String),
    Class(String),
    Id(String),
}

#[derive(Debug, Default)]
struct CssStylesheet {
    rules: Vec<(CssSelector, Vec<(String, String)>)>,
}

fn parse_svg_stylesheets(doc: &Document<'_>) -> CssStylesheet {
    let mut rules = Vec::new();
    for node in doc.descendants() {
        if !node.is_element() || node.tag_name().name() != "style" {
            continue;
        }
        let mut css = String::new();
        for child in node.children() {
            if let Some(t) = child.text() {
                css.push_str(t);
            }
        }
        let cleaned = strip_css_comments(&css);
        let mut rest = cleaned.as_str();
        while let Some(open) = rest.find('{') {
            let selector_list = rest[..open].trim();
            let after_open = &rest[open + 1..];
            let Some(close) = after_open.find('}') else {
                break;
            };
            let body = &after_open[..close];
            let mut decls = Vec::new();
            for decl in body.split(';') {
                if let Some((k, v)) = decl.split_once(':') {
                    let k = k.trim().to_ascii_lowercase();
                    let v = v.trim().trim_end_matches("!important").trim().to_owned();
                    if !k.is_empty() && !v.is_empty() {
                        decls.push((k, v));
                    }
                }
            }
            if !decls.is_empty() {
                for raw_sel in selector_list.split(',') {
                    let sel = raw_sel.trim();
                    if let Some(class) = sel.strip_prefix('.') {
                        if !class.is_empty() && !class.contains([' ', '>', ':']) {
                            rules.push((CssSelector::Class(class.to_owned()), decls.clone()));
                        }
                    } else if let Some(id) = sel.strip_prefix('#') {
                        if !id.is_empty() && !id.contains([' ', '>', ':']) {
                            rules.push((CssSelector::Id(id.to_owned()), decls.clone()));
                        }
                    } else if !sel.is_empty() && !sel.contains([' ', '>', ':', '.', '#']) {
                        rules.push((CssSelector::Tag(sel.to_ascii_lowercase()), decls.clone()));
                    }
                }
            }
            rest = &after_open[close + 1..];
        }
    }
    CssStylesheet { rules }
}

fn strip_css_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        if let Some(end) = rest[start + 2..].find("*/") {
            rest = &rest[start + 2 + end + 2..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

struct ParseContext<'a, 'doc> {
    id_map: &'a HashMap<String, Node<'a, 'doc>>,
    stylesheet: &'a CssStylesheet,
    min_satin_stroke_width_mm: f64,
    elements: Vec<ParsedElement>,
    warnings: Vec<String>,
    auto_id_counter: usize,
    id_prefix_stack: Vec<String>,
    used_ids: std::collections::HashSet<String>,
}

impl<'a, 'doc> ParseContext<'a, 'doc> {
    fn element_id(&mut self, node: Node<'_, '_>, tag: &str) -> String {
        let base = if let Some(id) = node.attribute("id")
            && !id.trim().is_empty()
        {
            id.trim().to_owned()
        } else {
            self.auto_id_counter += 1;
            format!("auto_{tag}_{}", self.auto_id_counter)
        };
        let candidate = if self.id_prefix_stack.is_empty() {
            base
        } else {
            format!("{}__{base}", self.id_prefix_stack.join("__"))
        };
        if self.used_ids.insert(candidate.clone()) {
            candidate
        } else {
            let mut n = 2usize;
            loop {
                let unique = format!("{candidate}_{n}");
                if self.used_ids.insert(unique.clone()) {
                    return unique;
                }
                n += 1;
            }
        }
    }
}

fn parse_metadata(root: Node<'_, '_>) -> (Option<f64>, Option<f64>, Option<f64>) {
    let mut min_stitch = None;
    let mut collapse = None;
    let mut min_satin = None;
    for node in root.descendants() {
        if !node.is_element() {
            continue;
        }
        let local = node.tag_name().name();
        let is_inkstitch = node.tag_name().namespace() == Some(INKSTITCH_NS);
        if !is_inkstitch
            && !matches!(
                local,
                "min_stitch_len_mm" | "collapse_len_mm" | "min_satin_stroke_width_mm"
            )
        {
            continue;
        }
        let text = node.text().map(str::trim).unwrap_or("");
        let Ok(val) = text.parse::<f64>() else {
            continue;
        };
        if !val.is_finite() || val <= 0.0 {
            continue;
        }
        match local {
            "min_stitch_len_mm" => min_stitch = Some(val),
            "collapse_len_mm" => collapse = Some(val),
            "min_satin_stroke_width_mm" => min_satin = Some(val),
            _ => {}
        }
    }
    (min_stitch, collapse, min_satin)
}

fn compute_root_viewport(root: Node<'_, '_>) -> (f64, f64, Affine) {
    let vb = root.attribute("viewBox").and_then(parse_view_box);
    let raw_w = root.attribute("width").and_then(parse_svg_length_mm);
    let raw_h = root.attribute("height").and_then(parse_svg_length_mm);

    let px_to_mm = 25.4 / 96.0;
    let (page_w, page_h) = match (raw_w, raw_h, vb) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some((_, _, vw, vh))) if vw > 0.0 => (w, w * vh / vw),
        (None, Some(h), Some((_, _, vw, vh))) if vh > 0.0 => (h * vw / vh, h),
        (None, None, Some((_, _, vw, vh))) => (vw * px_to_mm, vh * px_to_mm),
        (Some(w), None, _) => (w, w),
        (None, Some(h), _) => (h, h),
        (None, None, None) => (100.0, 100.0),
    };

    let affine = if let Some((min_x, min_y, vw, vh)) = vb {
        if vw > 1e-9 && vh > 1e-9 {
            let preserve_none = root
                .attribute("preserveAspectRatio")
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("none"));
            if preserve_none {
                let sx = page_w / vw;
                let sy = page_h / vh;
                Affine::translate((-min_x * sx, -min_y * sy)) * Affine::scale_non_uniform(sx, sy)
            } else {
                let s = (page_w / vw).min(page_h / vh);
                let tx = (page_w - vw * s) * 0.5 - min_x * s;
                let ty = (page_h - vh * s) * 0.5 - min_y * s;
                Affine::translate((tx, ty)) * Affine::scale(s)
            }
        } else {
            Affine::scale(px_to_mm)
        }
    } else {
        Affine::scale(px_to_mm)
    };

    (page_w, page_h, affine)
}

fn parse_view_box(value: &str) -> Option<(f64, f64, f64, f64)> {
    let nums = parse_number_list(value);
    if nums.len() != 4 || nums[2] <= 0.0 || nums[3] <= 0.0 {
        return None;
    }
    Some((nums[0], nums[1], nums[2], nums[3]))
}

fn visit_node<'a, 'doc>(
    ctx: &mut ParseContext<'a, 'doc>,
    node: Node<'a, 'doc>,
    parent_affine: Affine,
    parent_style: &InheritedStyle,
    parent_group_label: Option<&str>,
    depth: usize,
) {
    if !node.is_element() || depth > 32 {
        return;
    }
    let tag = node.tag_name().name();
    if matches!(
        tag,
        "defs" | "metadata" | "namedview" | "clipPath" | "mask" | "style" | "script" | "title" | "desc"
    ) {
        return;
    }

    let mut style = apply_style_attributes(node, parent_style, ctx.stylesheet);
    if !style.visible {
        return;
    }
    if node_label(node).is_some_and(|l| l.to_ascii_lowercase().contains("[guide]")) {
        style.unsewn = Some(StitchKindChoice::Guide);
    } else if style.unsewn.is_none()
        && inkstitch_attr(node, "ignore_object").and_then(parse_bool_attr) == Some(true)
    {
        style.unsewn = Some(StitchKindChoice::Ignore);
    }

    let local_transform = node
        .attribute("transform")
        .map(parse_transform_list)
        .unwrap_or(Affine::IDENTITY);
    let cur_affine = parent_affine * local_transform;

    match tag {
        "g" | "svg" | "a" | "switch" => {
            let is_layer = node
                .attribute((INKSCAPE_NS, "groupmode"))
                .is_some_and(|m| m.eq_ignore_ascii_case("layer"));
            let own_label = if tag == "g" && !is_layer {
                node_label(node)
            } else {
                None
            };
            let next_group_label = own_label.as_deref().or(parent_group_label);
            for child in node.children().filter(|n| n.is_element()) {
                visit_node(ctx, child, cur_affine, &style, next_group_label, depth + 1);
            }
        }
        "use" => {
            if depth >= 8 {
                ctx.warnings
                    .push("Skipped deeply nested <use> reference".to_owned());
                return;
            }
            let href = node
                .attribute("href")
                .or_else(|| node.attribute((XLINK_NS, "href")))
                .map(str::trim);
            if let Some(target_id) = href.and_then(|h| h.strip_prefix('#'))
                && let Some(&target_node) = ctx.id_map.get(target_id)
            {
                let x = node
                    .attribute("x")
                    .and_then(parse_svg_length_user)
                    .unwrap_or(0.0);
                let y = node
                    .attribute("y")
                    .and_then(parse_svg_length_user)
                    .unwrap_or(0.0);
                let use_affine = cur_affine * Affine::translate((x, y));
                let use_label = node_label(node);
                let use_prefix = node
                    .attribute("id")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        ctx.auto_id_counter += 1;
                        format!("use_{}", ctx.auto_id_counter)
                    });
                ctx.id_prefix_stack.push(use_prefix);
                visit_node(
                    ctx,
                    target_node,
                    use_affine,
                    &style,
                    use_label.as_deref().or(parent_group_label),
                    depth + 1,
                );
                ctx.id_prefix_stack.pop();
            }
        }
        "text" => {
            if let Some(elem) = parse_text_element(ctx, node, cur_affine, &style, parent_group_label) {
                ctx.elements.push(elem);
            }
        }
        "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon" => {
            let elems =
                parse_geometry_elements(ctx, node, tag, cur_affine, &style, parent_group_label);
            ctx.elements.extend(elems);
        }
        _ => {}
    }
}

fn parse_geometry_elements(
    ctx: &mut ParseContext<'_, '_>,
    node: Node<'_, '_>,
    tag: &str,
    affine: Affine,
    style: &InheritedStyle,
    parent_group_label: Option<&str>,
) -> Vec<ParsedElement> {
    let id = ctx.element_id(node, tag);
    let own_label = node_label(node);
    let label = own_label.clone().or_else(|| parent_group_label.map(str::to_owned));

    let bez = match build_bezpath_for_shape(node, tag) {
        Ok(Some(path)) => path,
        Ok(None) => {
            ctx.warnings.push(format!("Skipped empty <{tag}> #{id}"));
            return Vec::new();
        }
        Err(reason) => {
            ctx.warnings
                .push(format!("Skipped <{tag}> #{id}: {reason}"));
            return Vec::new();
        }
    };

    let transformed = affine * bez;
    let (subpaths_mm, closed_flags) = flatten_bezpath(&transformed, 0.04);
    if subpaths_mm.is_empty() {
        ctx.warnings.push(format!("Skipped empty <{tag}> #{id}"));
        return Vec::new();
    }

    let det_scale = affine.determinant().abs().sqrt().max(1e-6);
    let stroke_width_mm = style.stroke_width_user * det_scale;
    let mut inline_defaults = parse_inkstitch_element_attrs(node, own_label.as_deref());
    inline_defaults.kind = style.unsewn.or(inline_defaults.kind);

    let visible_fill = style
        .fill
        .filter(|_| !style.fill_explicit_none && style.fill_opacity * style.opacity > 0.01);
    let visible_stroke = style
        .stroke
        .filter(|_| style.stroke_opacity * style.opacity > 0.01 && stroke_width_mm > 1e-4);

    if visible_fill.is_none()
        && visible_stroke.is_none()
        && inline_defaults.kind.is_none()
    {
        return Vec::new();
    }

    let enclosed_area_mm2: f64 = subpaths_mm
        .iter()
        .filter(|sp| sp.len() >= 3)
        .map(|sp| signed_area(sp).abs())
        .sum();

    let detected_kind = auto_classify_geometry(
        &subpaths_mm,
        enclosed_area_mm2,
        visible_fill.is_some(),
        visible_stroke.is_some(),
        stroke_width_mm,
        style.stroke_dashed,
        ctx.min_satin_stroke_width_mm,
        &inline_defaults,
    );

    let color = match detected_kind {
        StitchKindChoice::Tatami => visible_fill.or(visible_stroke),
        _ => visible_stroke.or(visible_fill),
    }
    .unwrap_or(Rgb::new(0, 0, 0));

    let primary = ParsedElement {
        id: id.clone(),
        label: label.clone(),
        tag: tag.to_owned(),
        color,
        detected_kind,
        subpaths_mm: subpaths_mm.clone(),
        closed_flags: closed_flags.clone(),
        fill: visible_fill.map(|rgb| (rgb, style.fill_opacity * style.opacity)),
        fill_rule: style.fill_rule,
        stroke_width_mm,
        inline_defaults: inline_defaults.clone(),
        text_block: None,
    };

    let mut out = vec![primary];

    // If a shape has BOTH a visible fill (Tatami) and a visible stroke (and no explicit
    // single-mode/unsewn override), emit a linked border element so strokes never silently vanish.
    if detected_kind == StitchKindChoice::Tatami
        && inline_defaults.kind.is_none()
        && let Some(stroke_rgb) = visible_stroke
    {
        let stroke_kind = if style.stroke_dashed {
            StitchKindChoice::Running
        } else if stroke_width_mm >= ctx.min_satin_stroke_width_mm {
            StitchKindChoice::SatinLine
        } else {
            StitchKindChoice::Running
        };
        let stroke_id = format!("{id}__stroke");
        ctx.used_ids.insert(stroke_id.clone());
        let stroke_label = Some(format!(
            "{} (Border)",
            label.as_deref().unwrap_or(id.as_str())
        ));
        out.push(ParsedElement {
            id: stroke_id,
            label: stroke_label,
            tag: tag.to_owned(),
            color: stroke_rgb,
            detected_kind: stroke_kind,
            subpaths_mm,
            closed_flags,
            fill: None,
            fill_rule: style.fill_rule,
            stroke_width_mm,
            inline_defaults: ElementOverride::default(),
            text_block: None,
        });
    }

    out
}

#[allow(clippy::too_many_arguments)]
fn auto_classify_geometry(
    subpaths_mm: &[Vec<Pt>],
    enclosed_area_mm2: f64,
    has_fill: bool,
    has_stroke: bool,
    stroke_width_mm: f64,
    stroke_dashed: bool,
    min_satin_stroke_width_mm: f64,
    inline: &ElementOverride,
) -> StitchKindChoice {
    if let Some(explicit) = inline.kind {
        return match explicit {
            StitchKindChoice::SatinColumn if subpaths_mm.len() < 2 => StitchKindChoice::SatinLine,
            other => other,
        };
    }

    if has_fill && enclosed_area_mm2 >= 0.15 {
        return StitchKindChoice::Tatami;
    }

    if has_stroke {
        if stroke_dashed {
            return if inline.bean_passes.is_some_and(|p| p > 1) {
                StitchKindChoice::Bean
            } else {
                StitchKindChoice::Running
            };
        }
        if subpaths_mm.len() >= 3 && satin::detect_rails_and_rungs(subpaths_mm).is_some() {
            return StitchKindChoice::SatinColumn;
        }
        if subpaths_mm.len() == 1 && stroke_width_mm >= min_satin_stroke_width_mm {
            return StitchKindChoice::SatinLine;
        }
        return if inline.bean_passes.is_some_and(|p| p > 1) {
            StitchKindChoice::Bean
        } else {
            StitchKindChoice::Running
        };
    }

    if has_fill {
        StitchKindChoice::Running
    } else {
        StitchKindChoice::Ignore
    }
}

fn parse_text_element(
    ctx: &mut ParseContext<'_, '_>,
    node: Node<'_, '_>,
    affine: Affine,
    style: &InheritedStyle,
    parent_group_label: Option<&str>,
) -> Option<ParsedElement> {
    let id = ctx.element_id(node, "text");
    let own_label = node_label(node);
    let label = own_label.clone().or_else(|| parent_group_label.map(str::to_owned));
    let text = extract_svg_text(node);
    if text.trim().is_empty() {
        return None;
    }

    let x = node
        .attribute("x")
        .and_then(|s| parse_number_list(s).into_iter().next())
        .unwrap_or(0.0);
    let y = node
        .attribute("y")
        .and_then(|s| parse_number_list(s).into_iter().next())
        .unwrap_or(0.0);

    let det_scale = affine.determinant().abs().sqrt().max(1e-6);
    let cap_height_mm = (style.font_size_user * det_scale * 0.72).clamp(2.5, 90.0);
    let color = style
        .fill
        .filter(|_| !style.fill_explicit_none)
        .or(style.stroke)
        .unwrap_or(Rgb::new(0, 0, 0));
    let mut inline_defaults = parse_inkstitch_element_attrs(node, own_label.as_deref());
    if style.unsewn == Some(StitchKindChoice::Guide) {
        ctx.warnings.push(format!(
            "Guide text #{id} is not shown; convert it to a path first"
        ));
    }
    if style.unsewn.is_some() {
        inline_defaults.kind = Some(StitchKindChoice::Ignore);
    }
    let detected_kind = match inline_defaults.kind {
        Some(StitchKindChoice::Ignore) => StitchKindChoice::Ignore,
        _ => StitchKindChoice::Lettering,
    };

    Some(ParsedElement {
        id,
        label: label.or_else(|| Some(format!("Text: {}", text.trim()))),
        tag: "text".to_owned(),
        color,
        detected_kind,
        subpaths_mm: Vec::new(),
        closed_flags: Vec::new(),
        fill: None,
        fill_rule: style.fill_rule,
        stroke_width_mm: style.stroke_width_user * det_scale,
        inline_defaults,
        text_block: Some(ParsedTextBlock {
            text,
            anchor: style.text_anchor,
            cap_height_mm,
            local_origin: Pt::new(x, y),
            transform_to_mm: affine,
        }),
    })
}

fn extract_svg_text(node: Node<'_, '_>) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    collect_text_recursive(node, &mut lines, &mut current, true);
    if !current.is_empty() {
        lines.push(current);
    }
    lines
        .into_iter()
        .map(|l| l.trim_end().to_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

fn collect_text_recursive(
    node: Node<'_, '_>,
    lines: &mut Vec<String>,
    current: &mut String,
    is_root: bool,
) {
    for child in node.children() {
        if child.is_text() {
            if let Some(t) = child.text() {
                current.push_str(t);
            }
        } else if child.is_element() && child.tag_name().name() == "tspan" {
            let has_line_break = !is_root || !current.is_empty();
            let breaks_line = has_line_break
                && (child.attribute("x").is_some()
                    || child.attribute("y").is_some()
                    || child
                        .attribute("dy")
                        .and_then(|s| parse_svg_length_user_or_em(s, 16.0))
                        .is_some_and(|dy| dy.abs() > 0.1));
            if breaks_line {
                let finished = std::mem::take(current);
                lines.push(finished);
            }
            collect_text_recursive(child, lines, current, false);
        }
    }
}

fn build_bezpath_for_shape(node: Node<'_, '_>, tag: &str) -> Result<Option<BezPath>, String> {
    match tag {
        "path" => {
            let d = node.attribute("d").unwrap_or("").trim();
            if d.is_empty() {
                return Ok(None);
            }
            let path = BezPath::from_svg(d).map_err(|e| format!("invalid path data ({e})"))?;
            Ok((!path.elements().is_empty()).then_some(path))
        }
        "rect" => {
            let x = attr_len(node, "x").unwrap_or(0.0);
            let y = attr_len(node, "y").unwrap_or(0.0);
            let w = attr_len(node, "width").unwrap_or(0.0);
            let h = attr_len(node, "height").unwrap_or(0.0);
            if w <= 0.0 || h <= 0.0 {
                return Ok(None);
            }
            let rx = attr_len(node, "rx");
            let ry = attr_len(node, "ry");
            let r = match (rx, ry) {
                (Some(rx), Some(ry)) => rx.min(ry),
                (Some(rx), None) => rx,
                (None, Some(ry)) => ry,
                (None, None) => 0.0,
            }
            .clamp(0.0, 0.5 * w.min(h));
            if r > 1e-4 {
                Ok(Some(RoundedRect::new(x, y, x + w, y + h, r).to_path(0.02)))
            } else {
                Ok(Some(Rect::new(x, y, x + w, y + h).to_path(0.02)))
            }
        }
        "circle" => {
            let cx = attr_len(node, "cx").unwrap_or(0.0);
            let cy = attr_len(node, "cy").unwrap_or(0.0);
            let r = attr_len(node, "r").unwrap_or(0.0);
            if r <= 0.0 {
                return Ok(None);
            }
            Ok(Some(Circle::new((cx, cy), r).to_path(0.02)))
        }
        "ellipse" => {
            let cx = attr_len(node, "cx").unwrap_or(0.0);
            let cy = attr_len(node, "cy").unwrap_or(0.0);
            let rx = attr_len(node, "rx").unwrap_or(0.0);
            let ry = attr_len(node, "ry").unwrap_or(0.0);
            if rx <= 0.0 || ry <= 0.0 {
                return Ok(None);
            }
            Ok(Some(Ellipse::new((cx, cy), (rx, ry), 0.0).to_path(0.02)))
        }
        "line" => {
            let x1 = attr_len(node, "x1").unwrap_or(0.0);
            let y1 = attr_len(node, "y1").unwrap_or(0.0);
            let x2 = attr_len(node, "x2").unwrap_or(0.0);
            let y2 = attr_len(node, "y2").unwrap_or(0.0);
            let mut path = BezPath::new();
            path.move_to((x1, y1));
            path.line_to((x2, y2));
            Ok(Some(path))
        }
        "polyline" | "polygon" => {
            let pts_str = node.attribute("points").unwrap_or("");
            let nums = parse_number_list(pts_str);
            if nums.len() < 4 {
                return Ok(None);
            }
            let mut path = BezPath::new();
            path.move_to((nums[0], nums[1]));
            for pair in nums[2..].chunks_exact(2) {
                path.line_to((pair[0], pair[1]));
            }
            if tag == "polygon" {
                path.close_path();
            }
            Ok(Some(path))
        }
        _ => Ok(None),
    }
}

pub(super) fn flatten_bezpath(path: &BezPath, tolerance: f64) -> (Vec<Vec<Pt>>, Vec<bool>) {
    let mut subpaths: Vec<Vec<Pt>> = Vec::new();
    let mut closed_flags: Vec<bool> = Vec::new();
    let mut current: Vec<Pt> = Vec::new();
    let mut current_closed = false;

    kurbo::flatten(path.iter(), tolerance, |el| match el {
        PathEl::MoveTo(p) => {
            if !current.is_empty() {
                let cleaned = dedupe_consecutive(std::mem::take(&mut current), 1e-4);
                if cleaned.len() >= 2 {
                    subpaths.push(cleaned);
                    closed_flags.push(current_closed);
                }
            }
            current.push(Pt::new(p.x, p.y));
            current_closed = false;
        }
        PathEl::LineTo(p) => {
            current.push(Pt::new(p.x, p.y));
        }
        PathEl::ClosePath => {
            current_closed = true;
            if let Some(&first) = current.first()
                && current.last().is_some_and(|last| last.dist(first) > 1e-4)
            {
                current.push(first);
            }
        }
        PathEl::QuadTo(..) | PathEl::CurveTo(..) => {}
    });

    if !current.is_empty() {
        let cleaned = dedupe_consecutive(current, 1e-4);
        if cleaned.len() >= 2 {
            subpaths.push(cleaned);
            closed_flags.push(current_closed);
        }
    }

    (subpaths, closed_flags)
}

fn node_label(node: Node<'_, '_>) -> Option<String> {
    node.attribute((INKSCAPE_NS, "label"))
        .or_else(|| node.attribute("inkscape:label"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn inkstitch_attr<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attribute((INKSTITCH_NS, name)).or_else(|| {
        let prefixed = format!("inkstitch:{name}");
        node.attributes()
            .find(|a| a.name() == prefixed || a.name() == name && a.namespace() == Some(INKSTITCH_NS))
            .map(|a| a.value())
    })
}

fn parse_bool_attr(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

fn parse_inkstitch_element_attrs(node: Node<'_, '_>, label: Option<&str>) -> ElementOverride {
    let mut ov = ElementOverride::default();

    let satin_col = inkstitch_attr(node, "satin_column").and_then(parse_bool_attr);
    let fill_method = inkstitch_attr(node, "fill_method")
        .map(|s| s.trim().to_ascii_lowercase());
    let bean_repeats = inkstitch_attr(node, "bean_stitch_repeats")
        .and_then(|s| s.trim().parse::<u8>().ok());

    if let Some(repeats) = bean_repeats
        && repeats > 0
    {
        ov.bean_passes = Some(repeats.saturating_add(1).min(7));
    }

    if let Some(true) = satin_col {
        ov.kind = Some(StitchKindChoice::SatinColumn);
    } else if matches!(
        fill_method.as_deref(),
        Some("tatami_fill" | "auto_fill" | "legacy_fill")
    ) {
        ov.kind = Some(StitchKindChoice::Tatami);
    } else if let Some(false) = satin_col {
        // Explicit satin_column="False": Ink/Stitch uses this for running stitch or non-satin fill.
        if inkstitch_attr(node, "angle").is_some() && fill_method.is_none() {
            // Could still be tatami fill if filled; parse_geometry_element checks fill area when kind is None,
            // unless we only force Running when there is no fill.
        }
    }

    // Label tag overrides: e.g. "border [satin]", "fill [tatami]", "[run]", "[bean]", "[ignore]"
    if let Some(lbl) = label {
        let lower = lbl.to_ascii_lowercase();
        if lower.contains("[ignore]") || lower.contains("[skip]") {
            ov.kind = Some(StitchKindChoice::Ignore);
        } else if lower.contains("[satin-line]") || lower.contains("[satin_line]") {
            ov.kind = Some(StitchKindChoice::SatinLine);
        } else if lower.contains("[satin]") {
            ov.kind = Some(StitchKindChoice::SatinColumn);
        } else if lower.contains("[tatami]") || lower.contains("[fill]") {
            ov.kind = Some(StitchKindChoice::Tatami);
        } else if lower.contains("[bean]") {
            ov.kind = Some(StitchKindChoice::Bean);
        } else if lower.contains("[run]") || lower.contains("[running]") {
            ov.kind = Some(StitchKindChoice::Running);
        }
    }

    if let Some(v) = inkstitch_attr(node, "angle").and_then(|s| s.trim().parse::<f64>().ok())
        && v.is_finite()
    {
        ov.angle_deg = Some(v);
    }
    if let Some(v) = inkstitch_attr(node, "row_spacing_mm")
        .or_else(|| inkstitch_attr(node, "zig_zag_spacing_mm"))
        .and_then(|s| s.trim().parse::<f64>().ok())
        && v.is_finite()
        && v > 0.0
    {
        ov.row_spacing_mm = Some(v);
    }
    if let Some(v) = inkstitch_attr(node, "running_stitch_length_mm")
        .and_then(|s| s.trim().parse::<f64>().ok())
        && v.is_finite()
        && v > 0.0
    {
        ov.stitch_length_mm = Some(v);
    }
    if let Some(v) = inkstitch_attr(node, "max_stitch_length_mm")
        .and_then(|s| s.trim().parse::<f64>().ok())
        && v.is_finite()
        && v > 0.0
    {
        if satin_col == Some(true) {
            ov.max_stitch_length_mm = Some(v);
        } else if ov.stitch_length_mm.is_none() {
            ov.stitch_length_mm = Some(v);
        }
    }
    if let Some(v) = inkstitch_attr(node, "pull_compensation_mm")
        .and_then(|s| s.trim().parse::<f64>().ok())
        && v.is_finite()
        && v >= 0.0
    {
        ov.pull_compensation_mm = Some(v);
    }
    if let Some(rev) = inkstitch_attr(node, "reverse_rails") {
        ov.reverse_rails = match rev.trim().to_ascii_lowercase().as_str() {
            "none" | "neither" => Some(RailReverseMode::None),
            "first" => Some(RailReverseMode::First),
            "second" => Some(RailReverseMode::Second),
            "both" => Some(RailReverseMode::Both),
            "automatic" | "auto" => Some(RailReverseMode::Auto),
            _ => None,
        };
    }

    let center_u = inkstitch_attr(node, "center_walk_underlay").and_then(parse_bool_attr);
    let contour_u = inkstitch_attr(node, "contour_underlay").and_then(parse_bool_attr);
    let zigzag_u = inkstitch_attr(node, "zigzag_underlay").and_then(parse_bool_attr);
    let fill_u = inkstitch_attr(node, "fill_underlay").and_then(parse_bool_attr);

    if let (Some(false), Some(false), Some(false)) = (center_u, contour_u, zigzag_u) {
        ov.underlay = Some(UnderlayMode::None);
    } else if contour_u == Some(true) && zigzag_u == Some(true) {
        ov.underlay = Some(UnderlayMode::ContourAndZigzag);
    } else if contour_u == Some(true) {
        ov.underlay = Some(UnderlayMode::Contour);
    } else if zigzag_u == Some(true) {
        ov.underlay = Some(UnderlayMode::Zigzag);
    } else if center_u == Some(true) {
        ov.underlay = Some(UnderlayMode::CenterWalk);
    } else if fill_u == Some(false) {
        ov.underlay = Some(UnderlayMode::None);
    } else if fill_u == Some(true) {
        ov.underlay = Some(UnderlayMode::TatamiCross);
    }

    // Check explicit satin_column="False" when neither Tatami nor label was forced:
    // if fill is absent, auto_classify_geometry won't promote it to SatinColumn anyway,
    // and if Bean was requested it uses Bean.
    if satin_col == Some(false) && ov.kind.is_none() && bean_repeats.is_some_and(|r| r > 0) {
        ov.kind = Some(StitchKindChoice::Bean);
    }

    // roxmltree resolves namespaced attributes by URI and local name.
    if let Some(font) = node.attribute(("urn:designer1", "font")).or_else(|| {
        node.lookup_namespace_uri(Some("d1"))
            .and_then(|uri| node.attribute((uri, "font")))
    }) {
        ov.font = match font.trim() {
            "viking_sans_satin" => Some(EmbroideryFontId::VikingSansSatin),
            "heritage_serif_satin" => Some(EmbroideryFontId::HeritageSerifSatin),
            slug => EmbroideryFontId::ALL.into_iter().find(|f| f.slug() == slug),
        };
    }

    ov
}

fn apply_style_attributes(
    node: Node<'_, '_>,
    parent: &InheritedStyle,
    stylesheet: &CssStylesheet,
) -> InheritedStyle {
    let mut style = parent.clone();

    let mut apply_prop = |key: &str, val: &str| {
        let key = key.trim();
        let val = val.trim();
        match key {
            "display" => {
                if val.eq_ignore_ascii_case("none") {
                    style.visible = false;
                }
            }
            "visibility" => {
                if val.eq_ignore_ascii_case("hidden") || val.eq_ignore_ascii_case("collapse") {
                    style.visible = false;
                } else if val.eq_ignore_ascii_case("visible") {
                    style.visible = true;
                }
            }
            "opacity" => {
                if let Ok(op) = val.parse::<f64>() {
                    style.opacity = (parent.opacity * op.clamp(0.0, 1.0)).clamp(0.0, 1.0);
                }
            }
            "fill" => {
                if val.eq_ignore_ascii_case("none") || val.eq_ignore_ascii_case("transparent") {
                    style.fill = None;
                    style.fill_explicit_none = true;
                } else if let Some(rgb) = parse_svg_color(val) {
                    style.fill = Some(rgb);
                    style.fill_explicit_none = false;
                }
            }
            "fill-opacity" => {
                if let Ok(op) = val.parse::<f64>() {
                    style.fill_opacity = op.clamp(0.0, 1.0);
                }
            }
            "fill-rule" => {
                if val.eq_ignore_ascii_case("evenodd") {
                    style.fill_rule = FillRule::EvenOdd;
                } else if val.eq_ignore_ascii_case("nonzero") {
                    style.fill_rule = FillRule::NonZero;
                }
            }
            "stroke" => {
                if val.eq_ignore_ascii_case("none") || val.eq_ignore_ascii_case("transparent") {
                    style.stroke = None;
                } else if let Some(rgb) = parse_svg_color(val) {
                    style.stroke = Some(rgb);
                }
            }
            "stroke-width" => {
                if let Some(w) = parse_svg_length_user(val) {
                    style.stroke_width_user = w.max(0.0);
                }
            }
            "stroke-opacity" => {
                if let Ok(op) = val.parse::<f64>() {
                    style.stroke_opacity = op.clamp(0.0, 1.0);
                }
            }
            "stroke-dasharray" => {
                let lower = val.to_ascii_lowercase();
                style.stroke_dashed = !lower.is_empty() && lower != "none";
            }
            "font-size" => {
                if let Some(fs) = parse_svg_length_user(val) {
                    style.font_size_user = fs.max(0.1);
                }
            }
            "text-anchor" => {
                style.text_anchor = match val.to_ascii_lowercase().as_str() {
                    "middle" => TextAnchor::Middle,
                    "end" => TextAnchor::End,
                    _ => TextAnchor::Start,
                };
            }
            _ => {}
        }
    };

    // 1. Presentation attributes (lowest precedence in CSS cascade, above inherited).
    for attr_name in [
        "display",
        "visibility",
        "opacity",
        "fill",
        "fill-opacity",
        "fill-rule",
        "stroke",
        "stroke-width",
        "stroke-opacity",
        "stroke-dasharray",
        "font-size",
        "text-anchor",
    ] {
        if let Some(val) = node.attribute(attr_name) {
            apply_prop(attr_name, val);
        }
    }

    // 2. Embedded <style> CSS rules in specificity order: tag -> .class -> #id.
    if !stylesheet.rules.is_empty() {
        let tag_lower = node.tag_name().name().to_ascii_lowercase();
        let classes: Vec<&str> = node
            .attribute("class")
            .map(|c| c.split_whitespace().collect())
            .unwrap_or_default();
        let node_id = node.attribute("id").map(str::trim);

        for (sel, decls) in &stylesheet.rules {
            if matches!(sel, CssSelector::Tag(t) if t == &tag_lower) {
                for (k, v) in decls {
                    apply_prop(k, v);
                }
            }
        }
        if !classes.is_empty() {
            for (sel, decls) in &stylesheet.rules {
                if matches!(sel, CssSelector::Class(c) if classes.contains(&c.as_str())) {
                    for (k, v) in decls {
                        apply_prop(k, v);
                    }
                }
            }
        }
        if let Some(id) = node_id {
            for (sel, decls) in &stylesheet.rules {
                if matches!(sel, CssSelector::Id(target) if target == id) {
                    for (k, v) in decls {
                        apply_prop(k, v);
                    }
                }
            }
        }
    }

    // 3. Inline style="..." (highest precedence).
    if let Some(inline_css) = node.attribute("style") {
        for decl in inline_css.split(';') {
            if let Some((k, v)) = decl.split_once(':') {
                apply_prop(k, v);
            }
        }
    }

    style
}

fn parse_svg_color(val: &str) -> Option<Rgb> {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rgb) = Rgb::parse(trimmed) {
        return Some(rgb);
    }
    if let Some(rgb) = parse_css_rgba_or_hsl(trimmed) {
        return Some(rgb);
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "aqua" | "cyan" => Some(Rgb::new(0, 255, 255)),
        "beige" => Some(Rgb::new(245, 245, 220)),
        "black" => Some(Rgb::new(0, 0, 0)),
        "blue" => Some(Rgb::new(0, 0, 255)),
        "brown" => Some(Rgb::new(165, 42, 42)),
        "chocolate" => Some(Rgb::new(210, 105, 30)),
        "coral" => Some(Rgb::new(255, 127, 80)),
        "cornflowerblue" => Some(Rgb::new(100, 149, 237)),
        "crimson" => Some(Rgb::new(220, 20, 60)),
        "darkblue" => Some(Rgb::new(0, 0, 139)),
        "darkcyan" => Some(Rgb::new(0, 139, 139)),
        "darkgray" | "darkgrey" => Some(Rgb::new(169, 169, 169)),
        "darkgreen" => Some(Rgb::new(0, 100, 0)),
        "darkorange" => Some(Rgb::new(255, 140, 0)),
        "darkred" => Some(Rgb::new(139, 0, 0)),
        "darkviolet" => Some(Rgb::new(148, 0, 211)),
        "deeppink" => Some(Rgb::new(255, 20, 147)),
        "deepskyblue" => Some(Rgb::new(0, 191, 255)),
        "dimgray" | "dimgrey" => Some(Rgb::new(105, 105, 105)),
        "dodgerblue" => Some(Rgb::new(30, 144, 255)),
        "firebrick" => Some(Rgb::new(178, 34, 34)),
        "forestgreen" => Some(Rgb::new(34, 139, 34)),
        "fuchsia" | "magenta" => Some(Rgb::new(255, 0, 255)),
        "gold" => Some(Rgb::new(255, 215, 0)),
        "goldenrod" => Some(Rgb::new(218, 165, 32)),
        "green" => Some(Rgb::new(0, 128, 0)),
        "grey" | "gray" => Some(Rgb::new(128, 128, 128)),
        "hotpink" => Some(Rgb::new(255, 105, 180)),
        "indigo" => Some(Rgb::new(75, 0, 130)),
        "ivory" => Some(Rgb::new(255, 255, 240)),
        "khaki" => Some(Rgb::new(240, 230, 140)),
        "lavender" => Some(Rgb::new(230, 230, 250)),
        "lightblue" => Some(Rgb::new(173, 216, 230)),
        "lightgray" | "lightgrey" => Some(Rgb::new(211, 211, 211)),
        "lightgreen" => Some(Rgb::new(144, 238, 144)),
        "lightpink" => Some(Rgb::new(255, 182, 193)),
        "lime" => Some(Rgb::new(0, 255, 0)),
        "limegreen" => Some(Rgb::new(50, 205, 50)),
        "linen" => Some(Rgb::new(250, 240, 230)),
        "maroon" => Some(Rgb::new(128, 0, 0)),
        "midnightblue" => Some(Rgb::new(25, 25, 112)),
        "navy" => Some(Rgb::new(0, 0, 128)),
        "olive" => Some(Rgb::new(128, 128, 0)),
        "orange" => Some(Rgb::new(255, 165, 0)),
        "orangered" => Some(Rgb::new(255, 69, 0)),
        "orchid" => Some(Rgb::new(218, 112, 214)),
        "peru" => Some(Rgb::new(205, 133, 63)),
        "pink" => Some(Rgb::new(255, 192, 203)),
        "plum" => Some(Rgb::new(221, 160, 221)),
        "purple" => Some(Rgb::new(128, 0, 128)),
        "red" => Some(Rgb::new(255, 0, 0)),
        "royalblue" => Some(Rgb::new(65, 105, 225)),
        "saddlebrown" => Some(Rgb::new(139, 69, 19)),
        "salmon" => Some(Rgb::new(250, 128, 114)),
        "seagreen" => Some(Rgb::new(46, 139, 87)),
        "sienna" => Some(Rgb::new(160, 82, 45)),
        "silver" => Some(Rgb::new(192, 192, 192)),
        "skyblue" => Some(Rgb::new(135, 206, 235)),
        "slateblue" => Some(Rgb::new(106, 90, 205)),
        "slategray" | "slategrey" => Some(Rgb::new(112, 128, 144)),
        "steelblue" => Some(Rgb::new(70, 130, 180)),
        "tan" => Some(Rgb::new(210, 180, 140)),
        "teal" => Some(Rgb::new(0, 128, 128)),
        "tomato" => Some(Rgb::new(255, 99, 71)),
        "turquoise" => Some(Rgb::new(64, 224, 208)),
        "violet" => Some(Rgb::new(238, 130, 238)),
        "wheat" => Some(Rgb::new(245, 222, 179)),
        "white" => Some(Rgb::new(255, 255, 255)),
        "yellow" => Some(Rgb::new(255, 255, 0)),
        "yellowgreen" => Some(Rgb::new(154, 205, 50)),
        _ => None,
    }
}

fn parse_css_rgba_or_hsl(val: &str) -> Option<Rgb> {
    let lower = val.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("rgba(")
        .or_else(|| lower.strip_prefix("rgb("))
        .and_then(|s| s.strip_suffix(')'))
    {
        let tokens: Vec<&str> = inner
            .split(|c: char| c == ',' || c == '/' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .collect();
        if tokens.len() >= 3 {
            let parse_ch = |tok: &str| -> Option<u8> {
                if let Some(pct) = tok.strip_suffix('%') {
                    let v = pct.parse::<f64>().ok()?;
                    Some((v.clamp(0.0, 100.0) * 2.55).round() as u8)
                } else {
                    let v = tok.parse::<f64>().ok()?;
                    Some(v.clamp(0.0, 255.0).round() as u8)
                }
            };
            return Some(Rgb::new(
                parse_ch(tokens[0])?,
                parse_ch(tokens[1])?,
                parse_ch(tokens[2])?,
            ));
        }
    }
    if let Some(inner) = lower
        .strip_prefix("hsla(")
        .or_else(|| lower.strip_prefix("hsl("))
        .and_then(|s| s.strip_suffix(')'))
    {
        let tokens: Vec<&str> = inner
            .split(|c: char| c == ',' || c == '/' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .collect();
        if tokens.len() >= 3 {
            let h = tokens[0]
                .trim_end_matches("deg")
                .parse::<f64>()
                .ok()?
                .rem_euclid(360.0);
            let s = tokens[1].trim_end_matches('%').parse::<f64>().ok()?.clamp(0.0, 100.0) / 100.0;
            let l = tokens[2].trim_end_matches('%').parse::<f64>().ok()?.clamp(0.0, 100.0) / 100.0;
            let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
            let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
            let m = l - c * 0.5;
            let (r1, g1, b1) = match h as u32 {
                0..=59 => (c, x, 0.0),
                60..=119 => (x, c, 0.0),
                120..=179 => (0.0, c, x),
                180..=239 => (0.0, x, c),
                240..=299 => (x, 0.0, c),
                _ => (c, 0.0, x),
            };
            return Some(Rgb::new(
                ((r1 + m) * 255.0).round() as u8,
                ((g1 + m) * 255.0).round() as u8,
                ((b1 + m) * 255.0).round() as u8,
            ));
        }
    }
    None
}

fn parse_svg_length_user_or_em(raw: &str, font_size_user: f64) -> Option<f64> {
    if let Some((num, unit)) = split_length_unit(raw) {
        if unit == "em" || unit == "rem" {
            return Some(num * font_size_user);
        }
    }
    parse_svg_length_user(raw)
}

fn attr_len(node: Node<'_, '_>, name: &str) -> Option<f64> {
    node.attribute(name).and_then(parse_svg_length_user)
}

fn parse_svg_length_mm(raw: &str) -> Option<f64> {
    let (num, unit) = split_length_unit(raw)?;
    let factor = match unit {
        "" | "px" => 25.4 / 96.0,
        "mm" => 1.0,
        "cm" => 10.0,
        "in" => 25.4,
        "pt" => 25.4 / 72.0,
        "pc" => 25.4 / 6.0,
        _ => return None,
    };
    Some(num * factor)
}

fn parse_svg_length_user(raw: &str) -> Option<f64> {
    let (num, unit) = split_length_unit(raw)?;
    let factor = match unit {
        "" | "px" => 1.0,
        "mm" => 96.0 / 25.4,
        "cm" => 960.0 / 25.4,
        "in" => 96.0,
        "pt" => 96.0 / 72.0,
        "pc" => 16.0,
        _ => return None,
    };
    Some(num * factor)
}

fn split_length_unit(raw: &str) -> Option<(f64, &str)> {
    let s = raw.trim();
    if s.is_empty() || s.ends_with('%') {
        return None;
    }
    let split_idx = s
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '+' | '-' | 'e' | 'E')))
        .unwrap_or(s.len());
    let num: f64 = s[..split_idx].trim().parse().ok()?;
    if !num.is_finite() {
        return None;
    }
    let unit = s[split_idx..].trim();
    Some((num, unit))
}

fn parse_transform_list(raw: &str) -> Affine {
    let mut acc = Affine::IDENTITY;
    let mut rest = raw.trim();
    while !rest.is_empty() {
        let Some(open) = rest.find('(') else {
            break;
        };
        let Some(close) = rest[open + 1..].find(')') else {
            break;
        };
        let name = rest[..open].trim().to_ascii_lowercase();
        let args_str = &rest[open + 1..open + 1 + close];
        let args = parse_number_list(args_str);
        let step = match name.as_str() {
            "matrix" if args.len() == 6 => {
                Affine::new([args[0], args[1], args[2], args[3], args[4], args[5]])
            }
            "translate" if !args.is_empty() => {
                let tx = args[0];
                let ty = args.get(1).copied().unwrap_or(0.0);
                Affine::translate((tx, ty))
            }
            "scale" if !args.is_empty() => {
                let sx = args[0];
                let sy = args.get(1).copied().unwrap_or(sx);
                Affine::scale_non_uniform(sx, sy)
            }
            "rotate" if !args.is_empty() => {
                let rad = args[0].to_radians();
                if args.len() >= 3 {
                    Affine::rotate_about(rad, KPoint::new(args[1], args[2]))
                } else {
                    Affine::rotate(rad)
                }
            }
            "skewx" if !args.is_empty() => Affine::skew(args[0].to_radians().tan(), 0.0),
            "skewy" if !args.is_empty() => Affine::skew(0.0, args[0].to_radians().tan()),
            _ => Affine::IDENTITY,
        };
        acc *= step;
        rest = rest[open + 1 + close + 1..].trim_start_matches(|c: char| c.is_whitespace() || c == ',');
    }
    acc
}

fn parse_number_list(raw: &str) -> Vec<f64> {
    let mut out = Vec::new();
    let normalized = raw.replace(',', " ");
    for token in normalized.split_whitespace() {
        if let Ok(v) = token.parse::<f64>()
            && v.is_finite()
        {
            out.push(v);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_units_viewbox_transforms_and_empty_paths() {
        let svg = r##"
        <svg xmlns="http://www.w3.org/2000/svg"
             xmlns:inkscape="http://www.inkscape.org/namespaces/inkscape"
             xmlns:inkstitch="http://inkstitch.org/namespace"
             width="10cm" height="10cm" viewBox="0 0 100 100">
          <g transform="translate(10, 20) scale(2)">
            <rect id="r1" x="0" y="0" width="10" height="5" fill="#0e5fbb" stroke="none"/>
            <path id="empty" d="" fill="#ff0000"/>
            <path id="open_line" d="M 0,0 H 10" fill="#000000" stroke="#000000" stroke-width="0.2"/>
          </g>
        </svg>"##;

        let parsed = parse_svg(svg).unwrap();
        assert!((parsed.page_width_mm - 100.0).abs() < 1e-6);
        assert_eq!(parsed.elements.len(), 2);
        assert_eq!(parsed.warnings.len(), 1);
        assert!(parsed.warnings[0].contains("empty"));

        let rect = &parsed.elements[0];
        assert_eq!(rect.id, "r1");
        assert_eq!(rect.detected_kind, StitchKindChoice::Tatami);
        let min_x = rect.subpaths_mm[0].iter().map(|p| p.x).fold(f64::INFINITY, f64::min);
        let max_x = rect.subpaths_mm[0].iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max);
        assert!((min_x - 10.0).abs() < 1e-4);
        assert!((max_x - 30.0).abs() < 1e-4);

        let open_line = &parsed.elements[1];
        assert_eq!(open_line.id, "open_line");
        assert_eq!(open_line.detected_kind, StitchKindChoice::Running);
    }
}
