mod script;

use crate::svg::{
    EmbroideryFontId, EmittedMove, LetterTrimMode, Pt, RailReverseMode, TextAnchor, UnderlayMode,
    running, satin,
};
use kurbo::{Affine, Point as KPoint};
use std::f64::consts::PI;

pub(crate) struct TextStitchParams<'a> {
    pub text: &'a str,
    pub font: EmbroideryFontId,
    pub cap_height_mm: f64,
    pub letter_spacing_pct: f64,
    pub arch_deg: f64,
    pub anchor: TextAnchor,
    pub local_origin: Pt,
    pub transform_to_mm: Affine,
    pub base_cap_height_mm: f64,
    pub letter_trim: LetterTrimMode,
    pub row_spacing_mm: f64,
    pub pull_comp_mm: f64,
    pub max_stitch_length_mm: f64,
    pub underlay: UnderlayMode,
    pub min_stitch_mm: f64,
    pub trim_distance_mm: f64,
    pub underpath_routing: bool,
}

#[derive(Debug, Clone)]
enum GlyphStroke {
    // Two rails followed by optional direction rungs.
    Satin(Vec<Vec<Pt>>),
    Run { pts: Vec<Pt>, closed: bool },
}

#[derive(Debug, Clone)]
struct GlyphDef {
    advance: f64,
    strokes: Vec<GlyphStroke>,
}

pub(crate) fn generate_text_stitches(params: &TextStitchParams<'_>) -> Vec<EmittedMove> {
    let lines: Vec<&str> = params.text.lines().collect();
    if lines.is_empty() {
        return Vec::new();
    }

    // Glyph definitions live in a 0..10.0 cap-height box (+Y up).
    let unit_to_mm = params.cap_height_mm / 10.0;
    let spacing_mult = (params.letter_spacing_pct / 100.0).clamp(0.5, 2.2);
    let script = params.font == EmbroideryFontId::NightCourtScript;
    // Script advances already include the exit stroke to the next letter.
    let gap = if script {
        1.2 * (spacing_mult - 1.0)
    } else {
        1.2 * spacing_mult
    };
    let gap_mm = gap * unit_to_mm;
    let line_step_mm = params.cap_height_mm * if script { 1.55 } else { 1.35 };
    let reverse_rails = if script {
        RailReverseMode::None
    } else {
        RailReverseMode::Auto
    };

    // Anchor origin in mm space; scale uniformly around local_origin if cap_height_mm differs.
    let origin_k =
        params.transform_to_mm * KPoint::new(params.local_origin.x, params.local_origin.y);
    let origin_mm = Pt::new(origin_k.x, origin_k.y);

    // Extract rotation/orientation from transform_to_mm without distorting requested cap_height_mm.
    let c = params.transform_to_mm.as_coeffs();
    let base_scale = params.transform_to_mm.determinant().abs().sqrt().max(1e-6);
    let rot_a = c[0] / base_scale;
    let rot_b = c[1] / base_scale;
    let rot_c = c[2] / base_scale;
    let rot_d = c[3] / base_scale;
    let _ = params.base_cap_height_mm;

    let map_local_mm = |lx: f64, ly_up: f64| -> Pt {
        // SVG local space has +Y down, font space has +Y up.
        let sx = lx;
        let sy = -ly_up;
        Pt::new(
            origin_mm.x + rot_a * sx + rot_c * sy,
            origin_mm.y + rot_b * sx + rot_d * sy,
        )
    };

    let is_micro = matches!(
        params.font,
        EmbroideryFontId::MicroRun | EmbroideryFontId::MicroBean
    );
    let bean_passes = if matches!(params.font, EmbroideryFontId::MicroBean) {
        3
    } else {
        1
    };

    let mut moves: Vec<EmittedMove> = Vec::new();
    let mut cur_pos: Option<Pt> = None;

    for (line_idx, line) in lines.iter().enumerate() {
        let mut chars = line.chars().peekable();
        let mut glyphs = Vec::new();
        let mut prev = None;
        while let Some(ch) = chars.next() {
            glyphs.push(match params.font {
                EmbroideryFontId::NightCourtScript => {
                    script::glyph(prev, ch, chars.peek().copied(), gap)
                }
                EmbroideryFontId::VikingSansSatin => build_satin_glyph(ch, false),
                EmbroideryFontId::HeritageSerifSatin => build_satin_glyph(ch, true),
                EmbroideryFontId::MicroRun | EmbroideryFontId::MicroBean => build_micro_glyph(ch),
            });
            prev = Some(ch);
        }
        if glyphs.is_empty() {
            continue;
        }

        let total_w_mm = glyphs.iter().map(|g| g.advance * unit_to_mm).sum::<f64>()
            + gap_mm * (glyphs.len() - 1) as f64;

        let start_x_mm = match params.anchor {
            TextAnchor::Start => 0.0,
            TextAnchor::Middle => -total_w_mm * 0.5,
            TextAnchor::End => -total_w_mm,
        };
        let baseline_y_up = -(line_idx as f64) * line_step_mm;
        let arch_mid_x = start_x_mm + total_w_mm * 0.5;
        let arch_rad = params.arch_deg.clamp(-180.0, 180.0).to_radians();

        let bend_pt = |x_mm: f64, y_up: f64| -> Pt {
            if arch_rad.abs() < 0.015 || total_w_mm < 1.0 {
                return map_local_mm(x_mm, y_up);
            }
            let r_base = (total_w_mm / arch_rad.abs()).max(total_w_mm * 0.42);
            let dx = x_mm - arch_mid_x;
            let dy = y_up - baseline_y_up;
            let phi = dx / r_base;
            let (bx, by) = if arch_rad > 0.0 {
                let angle = PI * 0.5 - phi;
                let r = (r_base + dy).max(1.0);
                (
                    arch_mid_x + r * angle.cos(),
                    baseline_y_up - r_base + r * angle.sin(),
                )
            } else {
                let angle = -PI * 0.5 + phi;
                let r = (r_base - dy).max(1.0);
                (
                    arch_mid_x + r * angle.cos(),
                    baseline_y_up + r_base + r * angle.sin(),
                )
            };
            map_local_mm(bx, by)
        };

        // Map rails and rungs together for all three routing modes.
        let mut cursor_x_mm = start_x_mm;
        for glyph in &mut glyphs {
            for stroke in &mut glyph.strokes {
                if let GlyphStroke::Satin(paths) = stroke {
                    for p in paths.iter_mut().flatten() {
                        *p = bend_pt(
                            cursor_x_mm + p.x * unit_to_mm,
                            baseline_y_up + p.y * unit_to_mm,
                        );
                    }
                }
            }
            cursor_x_mm += glyph.advance * unit_to_mm + gap_mm;
        }
        let prepare = |stroke| {
            let GlyphStroke::Satin(subpaths) = stroke else {
                return None;
            };
            satin::prepare_satin_column(&satin::SatinColumnInput {
                owner_idx: 0,
                subpaths,
                zigzag_spacing_mm: params.row_spacing_mm,
                pull_comp_mm: params.pull_comp_mm,
                max_stitch_length_mm: params.max_stitch_length_mm,
                underlay: params.underlay,
                reverse_rails,
                min_stitch_mm: params.min_stitch_mm,
            })
        };
        cursor_x_mm = start_x_mm;
        let continuous = params.letter_trim == LetterTrimMode::Continuous;
        if !is_micro
            && params.underpath_routing
            && (continuous || (script && params.letter_trim == LetterTrimMode::Auto))
        {
            // Route connected letters as a word. Spaces separate routing graphs.
            let mut iter = glyphs.into_iter().peekable();
            while let Some(glyph) = iter.next() {
                let word_start_x = cursor_x_mm;
                cursor_x_mm += glyph.advance * unit_to_mm + gap_mm;
                if glyph.strokes.is_empty() {
                    continue;
                }
                let mut batch_cols: Vec<_> =
                    glyph.strokes.into_iter().filter_map(prepare).collect();
                while let Some(next) = iter.next_if(|g| !g.strokes.is_empty()) {
                    cursor_x_mm += next.advance * unit_to_mm + gap_mm;
                    batch_cols.extend(next.strokes.into_iter().filter_map(prepare));
                }
                let word_start_hint =
                    cur_pos.or_else(|| Some(bend_pt(word_start_x, baseline_y_up)));
                let word_end_hint = Some(bend_pt(cursor_x_mm, baseline_y_up + 2.5 * unit_to_mm));
                let routed = satin::auto_route_satin_columns(
                    &batch_cols,
                    word_start_hint,
                    word_end_hint,
                    if continuous {
                        f64::INFINITY
                    } else {
                        params.trim_distance_mm
                    },
                    false,
                );
                if let Some(prev) = cur_pos
                    && let Some(EmittedMove::Stitch(p)) = routed.first().map(|m| m.mv)
                {
                    let dist = prev.dist(p);
                    if !continuous && dist > params.trim_distance_mm {
                        moves.push(EmittedMove::Trim(p));
                    } else if dist > 1.3 {
                        moves.push(EmittedMove::Jump(p));
                    }
                }
                if let Some(end_pt) = routed.iter().rev().find_map(|m| match m.mv {
                    EmittedMove::Stitch(p) => Some(p),
                    _ => None,
                }) {
                    cur_pos = Some(end_pt);
                }
                moves.extend(routed.into_iter().map(|am| am.mv));
            }
            continue;
        }

        for glyph in glyphs {
            if glyph.strokes.is_empty() {
                cursor_x_mm += glyph.advance * unit_to_mm + gap_mm;
                continue;
            }

            let mut glyph_moves: Vec<EmittedMove> = Vec::new();
            let all_satin = !is_micro
                && params.underpath_routing
                && glyph
                    .strokes
                    .iter()
                    .all(|s| matches!(s, GlyphStroke::Satin(_)));

            if all_satin {
                let cols: Vec<_> = glyph.strokes.into_iter().filter_map(prepare).collect();
                let glyph_start_hint =
                    cur_pos.or_else(|| Some(bend_pt(cursor_x_mm, baseline_y_up)));
                let glyph_right_exit_hint = Some(bend_pt(
                    cursor_x_mm + glyph.advance * unit_to_mm,
                    baseline_y_up + 2.5 * unit_to_mm,
                ));
                let routed = satin::auto_route_satin_columns(
                    &cols,
                    glyph_start_hint,
                    glyph_right_exit_hint,
                    params.trim_distance_mm,
                    false,
                );
                glyph_moves.extend(routed.into_iter().map(|am| am.mv));
            } else {
                for stroke in glyph.strokes {
                    let prev_stroke_pos = glyph_moves
                        .iter()
                        .rev()
                        .find_map(|m| match m {
                            EmittedMove::Stitch(p) => Some(*p),
                            _ => None,
                        })
                        .or(cur_pos);
                    let stroke_moves = match stroke {
                        GlyphStroke::Satin(paths) => satin::generate_satin_column(
                            &paths,
                            params.row_spacing_mm,
                            params.pull_comp_mm,
                            params.max_stitch_length_mm,
                            params.underlay,
                            reverse_rails,
                            params.min_stitch_mm,
                        )
                        .unwrap_or_default(),
                        GlyphStroke::Run { pts, closed } => {
                            let mapped: Vec<Pt> = pts
                                .into_iter()
                                .map(|p| {
                                    bend_pt(
                                        cursor_x_mm + p.x * unit_to_mm,
                                        baseline_y_up + p.y * unit_to_mm,
                                    )
                                })
                                .collect();
                            let step = if is_micro {
                                (params.cap_height_mm * 0.25).clamp(0.7, 2.0)
                            } else {
                                1.5
                            };
                            running::generate_running_routed(
                                &[mapped],
                                &[closed],
                                step,
                                bean_passes,
                                params.min_stitch_mm,
                                params.trim_distance_mm,
                                prev_stroke_pos.filter(|_| params.underpath_routing),
                                None,
                                params.underpath_routing,
                            )
                        }
                    };

                    if stroke_moves.is_empty() {
                        continue;
                    }
                    if let Some(prev) = glyph_moves.iter().rev().find_map(|m| match m {
                        EmittedMove::Stitch(p) => Some(*p),
                        _ => None,
                    }) && let Some(first) = stroke_moves.iter().find_map(|m| match m {
                        EmittedMove::Stitch(p) | EmittedMove::Jump(p) | EmittedMove::Trim(p) => {
                            Some(*p)
                        }
                    }) {
                        let gap = prev.dist(first);
                        if gap > params.trim_distance_mm {
                            glyph_moves.push(EmittedMove::Trim(first));
                        } else if gap > 1.2
                            && !matches!(params.letter_trim, LetterTrimMode::Continuous)
                        {
                            glyph_moves.push(EmittedMove::Jump(first));
                        }
                    }
                    glyph_moves.extend(stroke_moves);
                }
            }

            if let Some(first_pt) = glyph_moves.iter().find_map(|m| match m {
                EmittedMove::Stitch(p) | EmittedMove::Jump(p) | EmittedMove::Trim(p) => Some(*p),
            }) {
                if let Some(prev) = cur_pos {
                    let gap = prev.dist(first_pt);
                    let want_trim = match params.letter_trim {
                        LetterTrimMode::Auto => gap > params.trim_distance_mm,
                        LetterTrimMode::BetweenLetters => gap > 0.6,
                        LetterTrimMode::Continuous => false,
                    };
                    if want_trim {
                        moves.push(EmittedMove::Trim(first_pt));
                    } else if script && gap > 1.3 {
                        moves.push(EmittedMove::Jump(first_pt));
                    }
                }
                if let Some(end_pt) = glyph_moves.iter().rev().find_map(|m| match m {
                    EmittedMove::Stitch(p) => Some(*p),
                    _ => None,
                }) {
                    cur_pos = Some(end_pt);
                }
                moves.extend(glyph_moves);
            }

            cursor_x_mm += glyph.advance * unit_to_mm + gap_mm;
        }
    }

    moves
}

// ---------------------------------------------------------------------------
// Satin & Serif Parametric Glyph Library (0..10.0 cap-height, 0..7.0 x-height)
// ---------------------------------------------------------------------------

fn bar(x0: f64, y0: f64, x1: f64, y1: f64, w: f64) -> GlyphStroke {
    let p0 = Pt::new(x0, y0);
    let p1 = Pt::new(x1, y1);
    let dir = p1.sub(p0).normalized_or(Pt::new(1.0, 0.0));
    let n = Pt::new(-dir.y, dir.x).scale(w * 0.5);
    GlyphStroke::Satin(vec![vec![p0.add(n), p1.add(n)], vec![p0.sub(n), p1.sub(n)]])
}

fn h_serif(cx: f64, y: f64, half_len: f64, thick: f64) -> GlyphStroke {
    bar(cx - half_len, y, cx + half_len, y, thick)
}

fn v_serif(x: f64, cy: f64, half_len: f64, thick: f64) -> GlyphStroke {
    bar(x, cy - half_len, x, cy + half_len, thick)
}

fn arc_satin(
    cx: f64,
    cy: f64,
    rx_mid: f64,
    ry_mid: f64,
    w: f64,
    a0_deg: f64,
    a1_deg: f64,
    steps: usize,
) -> GlyphStroke {
    let steps = steps.max(6);
    let mut rail_a = Vec::with_capacity(steps + 1);
    let mut rail_b = Vec::with_capacity(steps + 1);
    let half = w * 0.5;
    for i in 0..=steps {
        let t = i as f64 / steps as f64;
        let ang = (a0_deg + (a1_deg - a0_deg) * t).to_radians();
        let (s, c) = ang.sin_cos();
        let mid = Pt::new(cx + rx_mid * c, cy + ry_mid * s);
        let normal = Pt::new(c / rx_mid.max(0.2), s / ry_mid.max(0.2))
            .normalized_or(Pt::new(c, s));
        rail_a.push(mid.add(normal.scale(half)));
        rail_b.push(mid.sub(normal.scale(half)));
    }
    let closed = (a1_deg - a0_deg).abs() >= 359.0;
    if closed {
        if let (Some(&fa), Some(&fb)) = (rail_a.first(), rail_b.first()) {
            *rail_a.last_mut().unwrap() = fa;
            *rail_b.last_mut().unwrap() = fb;
        }
    }
    GlyphStroke::Satin(vec![rail_a, rail_b])
}

fn join_satin_paths(parts: Vec<GlyphStroke>) -> GlyphStroke {
    let mut rail_a: Vec<Pt> = Vec::new();
    let mut rail_b: Vec<Pt> = Vec::new();
    for part in parts {
        if let GlyphStroke::Satin(paths) = part {
            let (mut pa, mut pb) = (paths[0].clone(), paths[1].clone());
            if let (Some(&la), Some(&lb), Some(&na), Some(&nb)) =
                (rail_a.last(), rail_b.last(), pa.first(), pb.first())
            {
                let straight = la.dist_sq(na) + lb.dist_sq(nb);
                let swapped = la.dist_sq(nb) + lb.dist_sq(na);
                if swapped + 1e-9 < straight {
                    std::mem::swap(&mut pa, &mut pb);
                }
            }
            rail_a.extend(pa);
            rail_b.extend(pb);
        }
    }
    GlyphStroke::Satin(vec![rail_a, rail_b])
}

fn build_satin_glyph(ch: char, serif: bool) -> GlyphDef {
    let w = 1.68;
    let sw = 0.85;
    let sh = 1.45;
    match ch {
        ' ' => GlyphDef {
            advance: 4.0,
            strokes: Vec::new(),
        },
        'A' => {
            let mut s = vec![
                bar(0.8, 0.0, 3.8, 10.0, w),
                bar(3.8, 10.0, 6.8, 0.0, w),
                bar(1.6, 3.3, 6.0, 3.3, w * 0.82),
            ];
            if serif {
                s.push(h_serif(0.8, 0.4, sh, sw));
                s.push(h_serif(6.8, 0.4, sh, sw));
            }
            GlyphDef {
                advance: 7.6,
                strokes: s,
            }
        }
        'B' => {
            let mut s = vec![
                bar(1.0, 0.0, 1.0, 10.0, w),
                join_satin_paths(vec![
                    bar(1.0, 9.2, 3.8, 9.2, w * 0.9),
                    arc_satin(3.8, 7.2, 2.2, 2.0, w * 0.92, 90.0, -90.0, 10),
                    bar(3.8, 5.2, 1.0, 5.2, w * 0.85),
                ]),
                join_satin_paths(vec![
                    bar(1.0, 5.0, 4.1, 5.0, w * 0.88),
                    arc_satin(4.1, 2.9, 2.4, 2.1, w * 0.95, 90.0, -90.0, 10),
                    bar(4.1, 0.8, 1.0, 0.8, w * 0.9),
                ]),
            ];
            if serif {
                s.push(h_serif(1.0, 9.6, sh * 0.9, sw));
                s.push(h_serif(1.0, 0.4, sh * 0.9, sw));
            }
            GlyphDef {
                advance: 7.4,
                strokes: s,
            }
        }
        'C' => GlyphDef {
            advance: 7.2,
            strokes: vec![arc_satin(4.0, 5.0, 3.0, 4.2, w, 42.0, 318.0, 18)],
        },
        'D' => {
            let mut s = vec![
                bar(1.0, 0.0, 1.0, 10.0, w),
                join_satin_paths(vec![
                    bar(1.0, 9.2, 3.4, 9.2, w * 0.92),
                    arc_satin(3.4, 5.0, 3.2, 4.2, w, 90.0, -90.0, 16),
                    bar(3.4, 0.8, 1.0, 0.8, w * 0.92),
                ]),
            ];
            if serif {
                s.push(h_serif(1.0, 9.6, sh * 0.9, sw));
                s.push(h_serif(1.0, 0.4, sh * 0.9, sw));
            }
            GlyphDef {
                advance: 7.6,
                strokes: s,
            }
        }
        'E' => {
            let mut s = vec![
                bar(1.0, 0.0, 1.0, 10.0, w),
                bar(1.0, 9.2, 6.2, 9.2, w * 0.92),
                bar(1.0, 5.1, 5.2, 5.1, w * 0.85),
                bar(1.0, 0.8, 6.4, 0.8, w * 0.92),
            ];
            if serif {
                s.push(v_serif(6.0, 8.6, 1.0, sw));
                s.push(v_serif(6.2, 1.4, 1.0, sw));
            }
            GlyphDef {
                advance: 7.0,
                strokes: s,
            }
        }
        'F' => {
            let mut s = vec![
                bar(1.0, 0.0, 1.0, 10.0, w),
                bar(1.0, 9.2, 6.2, 9.2, w * 0.92),
                bar(1.0, 5.1, 5.0, 5.1, w * 0.85),
            ];
            if serif {
                s.push(h_serif(1.0, 0.4, sh, sw));
                s.push(v_serif(6.0, 8.6, 1.0, sw));
            }
            GlyphDef {
                advance: 6.8,
                strokes: s,
            }
        }
        'G' => GlyphDef {
            advance: 7.6,
            strokes: vec![
                arc_satin(4.0, 5.0, 3.0, 4.2, w, 45.0, 340.0, 18),
                bar(6.8, 0.8, 6.8, 4.8, w * 0.92),
                bar(4.2, 4.5, 7.2, 4.5, w * 0.85),
            ],
        },
        'H' => {
            let mut s = vec![
                bar(1.0, 0.0, 1.0, 10.0, w),
                bar(6.2, 0.0, 6.2, 10.0, w),
                bar(1.0, 5.1, 6.2, 5.1, w * 0.85),
            ];
            if serif {
                s.push(h_serif(1.0, 9.6, sh, sw));
                s.push(h_serif(1.0, 0.4, sh, sw));
                s.push(h_serif(6.2, 9.6, sh, sw));
                s.push(h_serif(6.2, 0.4, sh, sw));
            }
            GlyphDef {
                advance: 7.4,
                strokes: s,
            }
        }
        'I' => {
            let mut s = vec![bar(2.4, 0.4, 2.4, 9.6, w)];
            if serif {
                s.push(h_serif(2.4, 9.5, sh * 1.15, sw * 1.1));
                s.push(h_serif(2.4, 0.5, sh * 1.15, sw * 1.1));
            }
            GlyphDef {
                advance: 4.8,
                strokes: s,
            }
        }
        'J' => {
            let mut s = vec![
                join_satin_paths(vec![
                    bar(4.8, 10.0, 4.8, 3.0, w),
                    arc_satin(2.8, 3.0, 2.0, 2.2, w, 0.0, -165.0, 10),
                ]),
            ];
            if serif {
                s.push(h_serif(4.8, 9.6, sh, sw));
            }
            GlyphDef {
                advance: 6.2,
                strokes: s,
            }
        }
        'K' => {
            let mut s = vec![
                bar(1.0, 0.0, 1.0, 10.0, w),
                bar(1.4, 4.4, 6.2, 9.8, w * 0.92),
                bar(2.4, 5.4, 6.5, 0.0, w * 0.95),
            ];
            if serif {
                s.push(h_serif(1.0, 9.6, sh * 0.9, sw));
                s.push(h_serif(1.0, 0.4, sh * 0.9, sw));
            }
            GlyphDef {
                advance: 7.2,
                strokes: s,
            }
        }
        'L' => {
            let mut s = vec![
                bar(1.0, 0.0, 1.0, 10.0, w),
                bar(1.0, 0.8, 6.2, 0.8, w * 0.92),
            ];
            if serif {
                s.push(h_serif(1.0, 9.6, sh * 0.95, sw));
                s.push(v_serif(6.0, 1.4, 1.0, sw));
            }
            GlyphDef {
                advance: 6.8,
                strokes: s,
            }
        }
        'M' => {
            let mut s = vec![
                bar(1.0, 0.0, 1.0, 10.0, w),
                bar(1.2, 9.8, 4.3, 2.2, w * 0.88),
                bar(4.3, 2.2, 7.4, 9.8, w * 0.88),
                bar(7.6, 10.0, 7.6, 0.0, w),
            ];
            if serif {
                s.push(h_serif(1.0, 0.4, sh * 0.9, sw));
                s.push(h_serif(7.6, 0.4, sh * 0.9, sw));
            }
            GlyphDef {
                advance: 8.8,
                strokes: s,
            }
        }
        'N' => {
            let mut s = vec![
                bar(1.0, 0.0, 1.0, 10.0, w),
                bar(1.3, 9.6, 5.9, 0.4, w * 0.92),
                bar(6.2, 0.0, 6.2, 10.0, w),
            ];
            if serif {
                s.push(h_serif(1.0, 0.4, sh * 0.9, sw));
                s.push(h_serif(6.2, 9.6, sh * 0.9, sw));
            }
            GlyphDef {
                advance: 7.4,
                strokes: s,
            }
        }
        'O' | '0' => {
            let mut s = vec![arc_satin(4.1, 5.0, 3.1, 4.2, w, 0.0, 360.0, 24)];
            if ch == '0' {
                s.push(bar(2.0, 2.0, 6.2, 8.0, w * 0.65));
            }
            GlyphDef {
                advance: 8.2,
                strokes: s,
            }
        }
        'P' => {
            let mut s = vec![
                bar(1.0, 0.0, 1.0, 10.0, w),
                join_satin_paths(vec![
                    bar(1.0, 9.2, 3.8, 9.2, w * 0.92),
                    arc_satin(3.8, 6.9, 2.4, 2.3, w * 0.95, 90.0, -90.0, 12),
                    bar(3.8, 4.6, 1.0, 4.6, w * 0.88),
                ]),
            ];
            if serif {
                s.push(h_serif(1.0, 0.4, sh, sw));
            }
            GlyphDef {
                advance: 7.0,
                strokes: s,
            }
        }
        'Q' => GlyphDef {
            advance: 8.2,
            strokes: vec![
                arc_satin(4.1, 5.0, 3.1, 4.2, w, 0.0, 360.0, 24),
                bar(4.6, 2.2, 7.6, -1.0, w * 0.9),
            ],
        },
        'R' => {
            let mut s = vec![
                bar(1.0, 0.0, 1.0, 10.0, w),
                join_satin_paths(vec![
                    bar(1.0, 9.2, 3.8, 9.2, w * 0.92),
                    arc_satin(3.8, 7.0, 2.3, 2.2, w * 0.95, 90.0, -90.0, 12),
                    bar(3.8, 4.8, 1.0, 4.8, w * 0.88),
                ]),
                bar(3.6, 4.8, 6.6, 0.0, w * 0.95),
            ];
            if serif {
                s.push(h_serif(1.0, 0.4, sh, sw));
                s.push(h_serif(6.6, 0.4, sh * 0.8, sw));
            }
            GlyphDef {
                advance: 7.4,
                strokes: s,
            }
        }
        'S' => GlyphDef {
            advance: 7.0,
            strokes: vec![join_satin_paths(vec![
                arc_satin(3.5, 7.2, 2.5, 2.1, w * 0.95, 30.0, 255.0, 12),
                arc_satin(3.5, 2.8, 2.6, 2.1, w * 0.95, 95.0, -150.0, 12),
            ])],
        },
        'T' => {
            let mut s = vec![
                bar(3.5, 0.0, 3.5, 9.2, w),
                bar(0.4, 9.2, 6.6, 9.2, w * 0.95),
            ];
            if serif {
                s.push(h_serif(3.5, 0.4, sh, sw));
                s.push(v_serif(0.6, 8.6, 1.0, sw));
                s.push(v_serif(6.4, 8.6, 1.0, sw));
            }
            GlyphDef {
                advance: 7.0,
                strokes: s,
            }
        }
        'U' => {
            let mut s = vec![join_satin_paths(vec![
                bar(1.0, 10.0, 1.0, 3.2, w),
                arc_satin(3.7, 3.2, 2.7, 2.4, w, 180.0, 360.0, 12),
                bar(6.4, 3.2, 6.4, 10.0, w),
            ])];
            if serif {
                s.push(h_serif(1.0, 9.6, sh * 0.9, sw));
                s.push(h_serif(6.4, 9.6, sh * 0.9, sw));
            }
            GlyphDef {
                advance: 7.4,
                strokes: s,
            }
        }
        'V' => {
            let mut s = vec![
                bar(0.8, 10.0, 3.6, 0.4, w * 0.95),
                bar(3.6, 0.4, 6.4, 10.0, w * 0.95),
            ];
            if serif {
                s.push(h_serif(0.8, 9.6, sh * 0.85, sw));
                s.push(h_serif(6.4, 9.6, sh * 0.85, sw));
            }
            GlyphDef {
                advance: 7.2,
                strokes: s,
            }
        }
        'W' => GlyphDef {
            advance: 9.4,
            strokes: vec![
                bar(0.7, 10.0, 2.5, 0.4, w * 0.9),
                bar(2.5, 0.4, 4.7, 7.6, w * 0.85),
                bar(4.7, 7.6, 6.9, 0.4, w * 0.85),
                bar(6.9, 0.4, 8.7, 10.0, w * 0.9),
            ],
        },
        'X' => {
            let mut s = vec![
                bar(0.8, 0.0, 6.2, 10.0, w * 0.95),
                bar(0.8, 10.0, 6.2, 0.0, w * 0.95),
            ];
            if serif {
                s.push(h_serif(0.8, 9.6, sh * 0.8, sw));
                s.push(h_serif(6.2, 9.6, sh * 0.8, sw));
                s.push(h_serif(0.8, 0.4, sh * 0.8, sw));
                s.push(h_serif(6.2, 0.4, sh * 0.8, sw));
            }
            GlyphDef {
                advance: 7.0,
                strokes: s,
            }
        }
        'Y' => {
            let mut s = vec![
                bar(0.7, 10.0, 3.5, 4.6, w * 0.92),
                bar(6.3, 10.0, 3.5, 4.6, w * 0.92),
                bar(3.5, 4.8, 3.5, 0.0, w),
            ];
            if serif {
                s.push(h_serif(3.5, 0.4, sh, sw));
            }
            GlyphDef {
                advance: 7.0,
                strokes: s,
            }
        }
        'Z' => GlyphDef {
            advance: 6.8,
            strokes: vec![
                bar(0.6, 9.2, 6.2, 9.2, w * 0.92),
                bar(6.0, 9.0, 0.8, 1.0, w * 0.95),
                bar(0.6, 0.8, 6.2, 0.8, w * 0.92),
            ],
        },
        // Lowercase letters
        'a' => GlyphDef {
            advance: 6.4,
            strokes: vec![
                arc_satin(3.0, 2.7, 2.0, 2.0, w * 0.86, 45.0, 330.0, 14),
                bar(5.0, 5.8, 5.0, 0.0, w * 0.9),
                arc_satin(3.0, 5.0, 2.0, 1.5, w * 0.82, 160.0, 0.0, 8),
            ],
        },
        'b' => GlyphDef {
            advance: 6.4,
            strokes: vec![
                bar(1.0, 0.0, 1.0, 10.0, w * 0.92),
                arc_satin(3.3, 3.4, 2.2, 2.7, w * 0.88, 115.0, -115.0, 14),
            ],
        },
        'c' => GlyphDef {
            advance: 5.8,
            strokes: vec![arc_satin(3.3, 3.5, 2.3, 2.8, w * 0.9, 48.0, 312.0, 16)],
        },
        'd' => GlyphDef {
            advance: 6.4,
            strokes: vec![
                arc_satin(3.1, 3.4, 2.2, 2.7, w * 0.88, 65.0, 295.0, 14),
                bar(5.3, 0.0, 5.3, 10.0, w * 0.92),
            ],
        },
        'e' => GlyphDef {
            advance: 6.0,
            strokes: vec![
                bar(1.2, 3.6, 5.4, 3.6, w * 0.78),
                arc_satin(3.1, 3.5, 2.2, 2.8, w * 0.88, 10.0, 325.0, 18),
            ],
        },
        'f' => GlyphDef {
            advance: 4.4,
            strokes: vec![
                join_satin_paths(vec![
                    bar(1.8, 0.0, 1.8, 8.2, w * 0.88),
                    arc_satin(3.1, 8.2, 1.3, 1.3, w * 0.84, 180.0, 25.0, 8),
                ]),
                bar(0.4, 6.2, 3.8, 6.2, w * 0.78),
            ],
        },
        'g' => GlyphDef {
            advance: 6.4,
            strokes: vec![
                arc_satin(3.1, 3.6, 2.2, 2.6, w * 0.88, 60.0, 300.0, 14),
                join_satin_paths(vec![
                    bar(5.2, 6.8, 5.2, -0.5, w * 0.9),
                    arc_satin(3.2, -0.5, 2.0, 1.6, w * 0.86, 0.0, -165.0, 10),
                ]),
            ],
        },
        'h' => {
            let mut s = vec![
                bar(1.0, 0.0, 1.0, 10.0, w * 0.92),
                join_satin_paths(vec![
                    arc_satin(3.2, 4.6, 2.1, 2.0, w * 0.88, 165.0, 0.0, 10),
                    bar(5.3, 4.6, 5.3, 0.0, w * 0.9),
                ]),
            ];
            if serif {
                s.push(h_serif(1.0, 9.6, sh * 0.8, sw));
            }
            GlyphDef {
                advance: 6.4,
                strokes: s,
            }
        }
        'i' => GlyphDef {
            advance: 3.0,
            strokes: vec![
                bar(1.5, 0.0, 1.5, 6.8, w * 0.9),
                bar(1.5, 8.2, 1.5, 9.7, w * 0.95),
            ],
        },
        'j' => GlyphDef {
            advance: 3.6,
            strokes: vec![
                join_satin_paths(vec![
                    bar(2.4, 6.8, 2.4, -0.5, w * 0.9),
                    arc_satin(1.1, -0.5, 1.3, 1.6, w * 0.86, 0.0, -160.0, 8),
                ]),
                bar(2.4, 8.2, 2.4, 9.7, w * 0.95),
            ],
        },
        'k' => GlyphDef {
            advance: 5.8,
            strokes: vec![
                bar(1.0, 0.0, 1.0, 10.0, w * 0.92),
                bar(1.4, 3.2, 5.2, 6.8, w * 0.85),
                bar(2.4, 4.0, 5.4, 0.0, w * 0.88),
            ],
        },
        'l' => {
            let mut s = vec![bar(1.5, 0.0, 1.5, 10.0, w * 0.92)];
            if serif {
                s.push(h_serif(1.5, 0.4, sh * 0.85, sw));
            }
            GlyphDef {
                advance: 3.2,
                strokes: s,
            }
        }
        'm' => GlyphDef {
            advance: 9.2,
            strokes: vec![
                bar(1.0, 0.0, 1.0, 6.8, w * 0.88),
                join_satin_paths(vec![
                    arc_satin(2.8, 4.6, 1.8, 1.9, w * 0.84, 165.0, 0.0, 8),
                    bar(4.6, 4.6, 4.6, 0.0, w * 0.86),
                ]),
                join_satin_paths(vec![
                    arc_satin(6.4, 4.6, 1.8, 1.9, w * 0.84, 165.0, 0.0, 8),
                    bar(8.2, 4.6, 8.2, 0.0, w * 0.86),
                ]),
            ],
        },
        'n' => GlyphDef {
            advance: 6.4,
            strokes: vec![
                bar(1.0, 0.0, 1.0, 6.8, w * 0.9),
                join_satin_paths(vec![
                    arc_satin(3.2, 4.6, 2.1, 2.0, w * 0.86, 165.0, 0.0, 10),
                    bar(5.3, 4.6, 5.3, 0.0, w * 0.88),
                ]),
            ],
        },
        'o' => GlyphDef {
            advance: 6.4,
            strokes: vec![arc_satin(3.2, 3.5, 2.3, 2.8, w * 0.88, 0.0, 360.0, 20)],
        },
        'p' => GlyphDef {
            advance: 6.4,
            strokes: vec![
                bar(1.0, -2.4, 1.0, 6.8, w * 0.92),
                arc_satin(3.3, 3.6, 2.2, 2.6, w * 0.88, 115.0, -115.0, 14),
            ],
        },
        'q' => GlyphDef {
            advance: 6.4,
            strokes: vec![
                arc_satin(3.1, 3.6, 2.2, 2.6, w * 0.88, 65.0, 295.0, 14),
                bar(5.3, -2.4, 5.3, 6.8, w * 0.92),
            ],
        },
        'r' => GlyphDef {
            advance: 4.4,
            strokes: vec![
                bar(1.0, 0.0, 1.0, 6.8, w * 0.9),
                arc_satin(2.8, 4.8, 1.7, 1.6, w * 0.84, 165.0, 30.0, 8),
            ],
        },
        's' => GlyphDef {
            advance: 5.4,
            strokes: vec![join_satin_paths(vec![
                arc_satin(2.7, 5.0, 1.8, 1.4, w * 0.86, 30.0, 255.0, 10),
                arc_satin(2.7, 2.0, 1.9, 1.4, w * 0.86, 95.0, -150.0, 10),
            ])],
        },
        't' => GlyphDef {
            advance: 4.4,
            strokes: vec![
                join_satin_paths(vec![
                    bar(1.9, 9.2, 1.9, 1.8, w * 0.88),
                    arc_satin(3.0, 1.8, 1.1, 1.1, w * 0.82, 180.0, 320.0, 8),
                ]),
                bar(0.4, 6.4, 3.9, 6.4, w * 0.78),
            ],
        },
        'u' => GlyphDef {
            advance: 6.4,
            strokes: vec![
                join_satin_paths(vec![
                    bar(1.0, 6.8, 1.0, 2.4, w * 0.88),
                    arc_satin(3.1, 2.4, 2.1, 1.8, w * 0.86, 180.0, 360.0, 10),
                ]),
                bar(5.2, 6.8, 5.2, 0.0, w * 0.9),
            ],
        },
        'v' => GlyphDef {
            advance: 6.0,
            strokes: vec![
                bar(0.7, 6.8, 3.0, 0.2, w * 0.88),
                bar(3.0, 0.2, 5.3, 6.8, w * 0.88),
            ],
        },
        'w' => GlyphDef {
            advance: 8.2,
            strokes: vec![
                bar(0.6, 6.8, 2.2, 0.2, w * 0.84),
                bar(2.2, 0.2, 4.1, 5.4, w * 0.8),
                bar(4.1, 5.4, 6.0, 0.2, w * 0.8),
                bar(6.0, 0.2, 7.6, 6.8, w * 0.84),
            ],
        },
        'x' => GlyphDef {
            advance: 5.8,
            strokes: vec![
                bar(0.7, 0.0, 5.1, 6.8, w * 0.88),
                bar(0.7, 6.8, 5.1, 0.0, w * 0.88),
            ],
        },
        'y' => GlyphDef {
            advance: 6.0,
            strokes: vec![
                bar(0.7, 6.8, 3.0, 0.8, w * 0.88),
                bar(5.3, 6.8, 2.0, -2.4, w * 0.9),
            ],
        },
        'z' => GlyphDef {
            advance: 5.4,
            strokes: vec![
                bar(0.5, 6.2, 4.9, 6.2, w * 0.85),
                bar(4.7, 6.0, 0.7, 0.8, w * 0.88),
                bar(0.5, 0.6, 4.9, 0.6, w * 0.85),
            ],
        },
        // Digits 1..=9 ('0' handled with 'O')
        '1' => {
            let mut s = vec![
                bar(1.0, 7.8, 3.2, 9.8, w * 0.88),
                bar(3.2, 9.8, 3.2, 0.0, w),
            ];
            if serif {
                s.push(h_serif(3.2, 0.4, sh * 1.15, sw));
            } else {
                s.push(bar(1.2, 0.6, 5.2, 0.6, w * 0.85));
            }
            GlyphDef {
                advance: 6.2,
                strokes: s,
            }
        }
        '2' => GlyphDef {
            advance: 6.8,
            strokes: vec![
                join_satin_paths(vec![
                    arc_satin(3.4, 7.2, 2.4, 2.1, w * 0.95, 165.0, -35.0, 12),
                    bar(5.3, 5.6, 0.8, 0.8, w * 0.95),
                ]),
                bar(0.6, 0.8, 6.2, 0.8, w * 0.92),
            ],
        },
        '3' => GlyphDef {
            advance: 6.8,
            strokes: vec![
                arc_satin(3.3, 7.3, 2.4, 2.0, w * 0.92, 155.0, -90.0, 12),
                arc_satin(3.4, 2.8, 2.6, 2.2, w * 0.94, 90.0, -160.0, 12),
            ],
        },
        '4' => GlyphDef {
            advance: 7.0,
            strokes: vec![
                bar(4.6, 9.8, 0.7, 3.4, w * 0.9),
                bar(0.6, 3.4, 6.4, 3.4, w * 0.88),
                bar(4.8, 10.0, 4.8, 0.0, w),
            ],
        },
        '5' => GlyphDef {
            advance: 6.8,
            strokes: vec![
                bar(5.8, 9.2, 1.2, 9.2, w * 0.92),
                bar(1.3, 9.4, 1.1, 5.2, w * 0.92),
                arc_satin(3.3, 3.1, 2.6, 2.4, w * 0.94, 130.0, -155.0, 14),
            ],
        },
        '6' => GlyphDef {
            advance: 7.0,
            strokes: vec![
                arc_satin(4.0, 5.1, 2.8, 4.2, w * 0.94, 42.0, 260.0, 14),
                arc_satin(3.6, 3.1, 2.4, 2.4, w * 0.9, 175.0, -185.0, 16),
            ],
        },
        '7' => GlyphDef {
            advance: 6.6,
            strokes: vec![
                bar(0.6, 9.2, 6.0, 9.2, w * 0.92),
                bar(5.8, 9.0, 2.0, 0.0, w),
            ],
        },
        '8' => GlyphDef {
            advance: 7.0,
            strokes: vec![
                arc_satin(3.5, 7.3, 2.2, 2.0, w * 0.9, 0.0, 360.0, 16),
                arc_satin(3.5, 2.8, 2.5, 2.2, w * 0.94, 0.0, 360.0, 16),
            ],
        },
        '9' => GlyphDef {
            advance: 7.0,
            strokes: vec![
                arc_satin(3.4, 6.9, 2.4, 2.4, w * 0.9, 0.0, 360.0, 16),
                arc_satin(3.2, 4.9, 2.8, 4.2, w * 0.94, 20.0, -140.0, 14),
            ],
        },
        // Common punctuation
        '!' => GlyphDef {
            advance: 3.2,
            strokes: vec![
                bar(1.6, 3.0, 1.6, 10.0, w * 0.95),
                bar(1.6, 0.0, 1.6, 1.6, w),
            ],
        },
        '?' => GlyphDef {
            advance: 6.0,
            strokes: vec![
                join_satin_paths(vec![
                    arc_satin(3.0, 7.3, 2.2, 2.0, w * 0.92, 165.0, -65.0, 12),
                    bar(3.0, 5.2, 3.0, 3.0, w * 0.9),
                ]),
                bar(3.0, 0.0, 3.0, 1.6, w),
            ],
        },
        '.' => GlyphDef {
            advance: 2.8,
            strokes: vec![bar(1.4, 0.0, 1.4, 1.6, w)],
        },
        ',' => GlyphDef {
            advance: 2.8,
            strokes: vec![bar(1.6, 1.6, 0.9, -1.2, w * 0.85)],
        },
        '-' => GlyphDef {
            advance: 4.8,
            strokes: vec![bar(0.6, 4.2, 4.2, 4.2, w * 0.85)],
        },
        '_' => GlyphDef {
            advance: 5.8,
            strokes: vec![bar(0.4, 0.4, 5.4, 0.4, w * 0.85)],
        },
        '\'' => GlyphDef {
            advance: 2.8,
            strokes: vec![bar(1.5, 10.0, 1.1, 7.0, w * 0.8)],
        },
        '"' => GlyphDef {
            advance: 4.6,
            strokes: vec![
                bar(1.3, 10.0, 1.0, 7.0, w * 0.78),
                bar(3.3, 10.0, 3.0, 7.0, w * 0.78),
            ],
        },
        ':' => GlyphDef {
            advance: 2.8,
            strokes: vec![
                bar(1.4, 5.4, 1.4, 7.0, w * 0.95),
                bar(1.4, 0.0, 1.4, 1.6, w * 0.95),
            ],
        },
        ';' => GlyphDef {
            advance: 2.8,
            strokes: vec![
                bar(1.4, 5.4, 1.4, 7.0, w * 0.95),
                bar(1.6, 1.6, 0.9, -1.2, w * 0.85),
            ],
        },
        '/' => GlyphDef {
            advance: 5.0,
            strokes: vec![bar(0.6, -0.4, 4.4, 10.4, w * 0.88)],
        },
        '+' => GlyphDef {
            advance: 6.4,
            strokes: vec![
                bar(3.2, 1.5, 3.2, 7.5, w * 0.88),
                bar(0.4, 4.5, 6.0, 4.5, w * 0.88),
            ],
        },
        '(' => GlyphDef {
            advance: 3.8,
            strokes: vec![arc_satin(3.6, 5.0, 2.2, 5.2, w * 0.88, 125.0, 235.0, 12)],
        },
        ')' => GlyphDef {
            advance: 3.8,
            strokes: vec![arc_satin(0.2, 5.0, 2.2, 5.2, w * 0.88, 55.0, -55.0, 12)],
        },
        '&' => GlyphDef {
            advance: 7.4,
            strokes: vec![
                arc_satin(3.1, 7.5, 1.7, 1.8, w * 0.86, -45.0, 230.0, 12),
                bar(1.8, 6.2, 6.8, 0.2, w * 0.88),
                arc_satin(3.0, 2.7, 2.2, 2.1, w * 0.88, 115.0, 345.0, 12),
            ],
        },
        '#' => GlyphDef {
            advance: 7.0,
            strokes: vec![
                bar(1.7, 0.0, 2.7, 10.0, w * 0.78),
                bar(4.3, 0.0, 5.3, 10.0, w * 0.78),
                bar(0.5, 6.6, 6.5, 6.6, w * 0.78),
                bar(0.3, 3.4, 6.3, 3.4, w * 0.78),
            ],
        },
        _ => GlyphDef {
            advance: 6.2,
            strokes: vec![
                bar(1.0, 0.6, 5.2, 0.6, w * 0.8),
                bar(5.2, 0.6, 5.2, 9.4, w * 0.8),
                bar(5.2, 9.4, 1.0, 9.4, w * 0.8),
                bar(1.0, 9.4, 1.0, 0.6, w * 0.8),
            ],
        },
    }
}

// ---------------------------------------------------------------------------
// Micro Single-Line Vector Font (for tiny < 6 mm labels via Running / Bean)
// ---------------------------------------------------------------------------

fn run_stroke(coords: &[(f64, f64)], closed: bool) -> GlyphStroke {
    GlyphStroke::Run {
        pts: coords.iter().map(|&(x, y)| Pt::new(x, y)).collect(),
        closed,
    }
}

fn run_arc(cx: f64, cy: f64, rx: f64, ry: f64, a0_deg: f64, a1_deg: f64, steps: usize) -> Vec<(f64, f64)> {
    (0..=steps.max(6))
        .map(|i| {
            let t = i as f64 / steps.max(6) as f64;
            let ang = (a0_deg + (a1_deg - a0_deg) * t).to_radians();
            (cx + rx * ang.cos(), cy + ry * ang.sin())
        })
        .collect()
}

fn build_micro_glyph(ch: char) -> GlyphDef {
    let up = ch.to_ascii_uppercase();
    match up {
        ' ' => GlyphDef {
            advance: 4.2,
            strokes: Vec::new(),
        },
        'A' => GlyphDef {
            advance: 6.6,
            strokes: vec![
                run_stroke(&[(0.4, 0.0), (3.3, 10.0), (6.2, 0.0)], false),
                run_stroke(&[(1.4, 3.4), (5.2, 3.4)], false),
            ],
        },
        'B' => GlyphDef {
            advance: 6.2,
            strokes: vec![run_stroke(
                &[
                    (0.8, 0.0),
                    (0.8, 10.0),
                    (3.6, 10.0),
                    (5.2, 9.0),
                    (5.2, 6.4),
                    (3.6, 5.2),
                    (0.8, 5.2),
                    (3.8, 5.2),
                    (5.6, 4.0),
                    (5.6, 1.2),
                    (3.8, 0.0),
                    (0.8, 0.0),
                ],
                false,
            )],
        },
        'C' => GlyphDef {
            advance: 6.2,
            strokes: vec![run_stroke(&run_arc(3.6, 5.0, 2.8, 4.8, 45.0, 315.0, 14), false)],
        },
        'D' => GlyphDef {
            advance: 6.4,
            strokes: vec![run_stroke(
                &{
                    let mut v = vec![(0.8, 0.0), (0.8, 10.0), (2.8, 10.0)];
                    v.extend(run_arc(2.8, 5.0, 3.0, 5.0, 90.0, -90.0, 12));
                    v.push((0.8, 0.0));
                    v
                },
                false,
            )],
        },
        'E' => GlyphDef {
            advance: 5.8,
            strokes: vec![
                run_stroke(&[(5.4, 10.0), (0.8, 10.0), (0.8, 0.0), (5.4, 0.0)], false),
                run_stroke(&[(0.8, 5.0), (4.4, 5.0)], false),
            ],
        },
        'F' => GlyphDef {
            advance: 5.6,
            strokes: vec![
                run_stroke(&[(5.2, 10.0), (0.8, 10.0), (0.8, 0.0)], false),
                run_stroke(&[(0.8, 5.0), (4.2, 5.0)], false),
            ],
        },
        'G' => GlyphDef {
            advance: 6.6,
            strokes: vec![run_stroke(
                &{
                    let mut v = run_arc(3.6, 5.0, 2.8, 4.8, 45.0, 345.0, 14);
                    v.push((6.0, 4.5));
                    v.push((3.6, 4.5));
                    v
                },
                false,
            )],
        },
        'H' => GlyphDef {
            advance: 6.4,
            strokes: vec![
                run_stroke(&[(0.8, 0.0), (0.8, 10.0)], false),
                run_stroke(&[(0.8, 5.0), (5.6, 5.0)], false),
                run_stroke(&[(5.6, 10.0), (5.6, 0.0)], false),
            ],
        },
        'I' => GlyphDef {
            advance: 4.0,
            strokes: vec![
                run_stroke(&[(0.8, 10.0), (3.2, 10.0)], false),
                run_stroke(&[(2.0, 10.0), (2.0, 0.0)], false),
                run_stroke(&[(0.8, 0.0), (3.2, 0.0)], false),
            ],
        },
        'J' => GlyphDef {
            advance: 5.4,
            strokes: vec![run_stroke(
                &{
                    let mut v = vec![(4.6, 10.0), (4.6, 2.8)];
                    v.extend(run_arc(2.6, 2.8, 2.0, 2.8, 0.0, -170.0, 10));
                    v
                },
                false,
            )],
        },
        'K' => GlyphDef {
            advance: 6.2,
            strokes: vec![
                run_stroke(&[(0.8, 0.0), (0.8, 10.0)], false),
                run_stroke(&[(5.6, 10.0), (0.8, 4.6), (5.6, 0.0)], false),
            ],
        },
        'L' => GlyphDef {
            advance: 5.6,
            strokes: vec![run_stroke(&[(0.8, 10.0), (0.8, 0.0), (5.2, 0.0)], false)],
        },
        'M' => GlyphDef {
            advance: 7.8,
            strokes: vec![run_stroke(
                &[(0.8, 0.0), (0.8, 10.0), (3.9, 3.2), (7.0, 10.0), (7.0, 0.0)],
                false,
            )],
        },
        'N' => GlyphDef {
            advance: 6.4,
            strokes: vec![run_stroke(
                &[(0.8, 0.0), (0.8, 10.0), (5.6, 0.0), (5.6, 10.0)],
                false,
            )],
        },
        'O' | '0' => GlyphDef {
            advance: 6.8,
            strokes: vec![run_stroke(&run_arc(3.4, 5.0, 2.8, 4.8, 0.0, 360.0, 16), true)],
        },
        'P' => GlyphDef {
            advance: 6.0,
            strokes: vec![run_stroke(
                &{
                    let mut v = vec![(0.8, 0.0), (0.8, 10.0), (3.2, 10.0)];
                    v.extend(run_arc(3.2, 7.3, 2.2, 2.7, 90.0, -90.0, 10));
                    v.push((0.8, 4.6));
                    v
                },
                false,
            )],
        },
        'Q' => GlyphDef {
            advance: 6.8,
            strokes: vec![
                run_stroke(&run_arc(3.4, 5.0, 2.8, 4.8, 0.0, 360.0, 16), true),
                run_stroke(&[(3.8, 2.6), (6.4, -0.8)], false),
            ],
        },
        'R' => GlyphDef {
            advance: 6.2,
            strokes: vec![
                run_stroke(
                    &{
                        let mut v = vec![(0.8, 0.0), (0.8, 10.0), (3.2, 10.0)];
                        v.extend(run_arc(3.2, 7.3, 2.2, 2.7, 90.0, -90.0, 10));
                        v.push((0.8, 4.6));
                        v
                    },
                    false,
                ),
                run_stroke(&[(3.0, 4.6), (5.6, 0.0)], false),
            ],
        },
        'S' => GlyphDef {
            advance: 6.0,
            strokes: vec![run_stroke(
                &{
                    let mut v = run_arc(3.0, 7.5, 2.2, 2.3, 30.0, 260.0, 10);
                    v.extend(run_arc(3.0, 2.6, 2.4, 2.4, 90.0, -155.0, 10));
                    v
                },
                false,
            )],
        },
        'T' => GlyphDef {
            advance: 5.8,
            strokes: vec![
                run_stroke(&[(0.4, 10.0), (5.4, 10.0)], false),
                run_stroke(&[(2.9, 10.0), (2.9, 0.0)], false),
            ],
        },
        'U' => GlyphDef {
            advance: 6.4,
            strokes: vec![run_stroke(
                &{
                    let mut v = vec![(0.8, 10.0), (0.8, 2.8)];
                    v.extend(run_arc(3.2, 2.8, 2.4, 2.8, 180.0, 360.0, 10));
                    v.push((5.6, 10.0));
                    v
                },
                false,
            )],
        },
        'V' => GlyphDef {
            advance: 6.2,
            strokes: vec![run_stroke(&[(0.6, 10.0), (3.1, 0.0), (5.6, 10.0)], false)],
        },
        'W' => GlyphDef {
            advance: 8.2,
            strokes: vec![run_stroke(
                &[(0.6, 10.0), (2.1, 0.0), (4.1, 6.8), (6.1, 0.0), (7.6, 10.0)],
                false,
            )],
        },
        'X' => GlyphDef {
            advance: 6.0,
            strokes: vec![
                run_stroke(&[(0.6, 10.0), (5.4, 0.0)], false),
                run_stroke(&[(0.6, 0.0), (5.4, 10.0)], false),
            ],
        },
        'Y' => GlyphDef {
            advance: 6.0,
            strokes: vec![
                run_stroke(&[(0.6, 10.0), (3.0, 4.8), (5.4, 10.0)], false),
                run_stroke(&[(3.0, 4.8), (3.0, 0.0)], false),
            ],
        },
        'Z' => GlyphDef {
            advance: 5.8,
            strokes: vec![run_stroke(
                &[(0.6, 10.0), (5.2, 10.0), (0.6, 0.0), (5.2, 0.0)],
                false,
            )],
        },
        '1' => GlyphDef {
            advance: 4.8,
            strokes: vec![
                run_stroke(&[(1.0, 7.8), (2.8, 10.0), (2.8, 0.0)], false),
                run_stroke(&[(1.0, 0.0), (4.4, 0.0)], false),
            ],
        },
        '2' => GlyphDef {
            advance: 6.0,
            strokes: vec![run_stroke(
                &{
                    let mut v = run_arc(3.0, 7.4, 2.3, 2.4, 165.0, -35.0, 10);
                    v.push((0.6, 0.0));
                    v.push((5.4, 0.0));
                    v
                },
                false,
            )],
        },
        '3' => GlyphDef {
            advance: 6.0,
            strokes: vec![run_stroke(
                &{
                    let mut v = run_arc(2.8, 7.5, 2.3, 2.3, 155.0, -90.0, 10);
                    v.extend(run_arc(2.8, 2.6, 2.4, 2.5, 90.0, -160.0, 10));
                    v
                },
                false,
            )],
        },
        '4' => GlyphDef {
            advance: 6.2,
            strokes: vec![
                run_stroke(&[(4.4, 10.0), (0.6, 3.2), (5.8, 3.2)], false),
                run_stroke(&[(4.4, 10.0), (4.4, 0.0)], false),
            ],
        },
        '5' => GlyphDef {
            advance: 6.0,
            strokes: vec![run_stroke(
                &{
                    let mut v = vec![(5.2, 10.0), (1.0, 10.0), (0.9, 5.4)];
                    v.extend(run_arc(3.0, 3.0, 2.4, 2.8, 130.0, -155.0, 12));
                    v
                },
                false,
            )],
        },
        '6' => GlyphDef {
            advance: 6.2,
            strokes: vec![run_stroke(
                &{
                    let mut v = run_arc(3.4, 5.0, 2.5, 4.8, 45.0, 250.0, 10);
                    v.extend(run_arc(3.2, 2.8, 2.3, 2.7, 190.0, -170.0, 12));
                    v
                },
                false,
            )],
        },
        '7' => GlyphDef {
            advance: 5.8,
            strokes: vec![run_stroke(&[(0.6, 10.0), (5.2, 10.0), (1.6, 0.0)], false)],
        },
        '8' => GlyphDef {
            advance: 6.0,
            strokes: vec![
                run_stroke(&run_arc(3.0, 7.4, 2.1, 2.4, 0.0, 360.0, 12), true),
                run_stroke(&run_arc(3.0, 2.6, 2.4, 2.5, 0.0, 360.0, 12), true),
            ],
        },
        '9' => GlyphDef {
            advance: 6.2,
            strokes: vec![
                run_stroke(&run_arc(3.0, 7.2, 2.3, 2.6, 0.0, 360.0, 12), true),
                run_stroke(&run_arc(3.0, 5.0, 2.5, 4.8, 20.0, -140.0, 10), false),
            ],
        },
        '.' => GlyphDef {
            advance: 2.4,
            strokes: vec![run_stroke(&[(1.0, 0.0), (1.6, 0.0), (1.6, 0.8), (1.0, 0.8)], true)],
        },
        ',' => GlyphDef {
            advance: 2.6,
            strokes: vec![run_stroke(&[(1.5, 1.0), (0.9, -1.2)], false)],
        },
        '-' => GlyphDef {
            advance: 4.2,
            strokes: vec![run_stroke(&[(0.6, 4.6), (3.6, 4.6)], false)],
        },
        '!' => GlyphDef {
            advance: 2.6,
            strokes: vec![
                run_stroke(&[(1.3, 10.0), (1.3, 2.6)], false),
                run_stroke(&[(1.3, 0.0), (1.3, 1.0)], false),
            ],
        },
        _ => GlyphDef {
            advance: 5.0,
            strokes: vec![run_stroke(&[(0.8, 1.0), (4.2, 1.0), (4.2, 9.0), (0.8, 9.0)], true)],
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inkstitch::LoadOptions;
    use crate::shv::{ShvOptions, build_shv, validate_generated_shv};
    use crate::svg::{ElementOverride, SvgStitchRecipe, compile_svg_str};

    #[test]
    fn renders_all_fonts_multiline_and_arched_to_valid_shv() {
        let svg = r##"
        <svg xmlns="http://www.w3.org/2000/svg" width="120mm" height="80mm" viewBox="0 0 120 80">
          <text id="title" x="60" y="35" font-size="16" text-anchor="middle" fill="#0e5fbb">Viking
2026!</text>
        </svg>"##;

        for font in EmbroideryFontId::ALL {
            let mut recipe = SvgStitchRecipe::default();
            recipe.elements.insert(
                "title".to_owned(),
                ElementOverride {
                    font: Some(font),
                    cap_height_mm: Some(if matches!(font, EmbroideryFontId::MicroRun | EmbroideryFontId::MicroBean) { 5.0 } else { 11.0 }),
                    arch_deg: Some(45.0),
                    ..Default::default()
                },
            );
            let report =
                compile_svg_str(svg, "font_test", &LoadOptions::default(), &recipe).unwrap();
            let stats = report.design.stats();
            assert!(stats.stitches > 20, "font {:?} produced too few stitches", font);

            let shv = build_shv(&report.design, &ShvOptions::default()).unwrap();
            validate_generated_shv(&shv).unwrap();

            let preflight = report.design.preflight();
            assert_eq!(preflight.dense_knot_clusters, 0, "font {:?} had knot clusters", font);
            assert_eq!(preflight.long_stitch_count_7mm, 0, "font {:?} had long stitches", font);
        }
    }

    #[test]
    fn auto_routes_multistroke_satin_letters_reducing_trims() {
        let svg = r##"
        <svg xmlns="http://www.w3.org/2000/svg" width="140mm" height="60mm" viewBox="0 0 140 60">
          <text id="phrase" x="10" y="35" font-size="14" fill="#0e5fbb">THE ARK</text>
        </svg>"##;

        for font in [
            EmbroideryFontId::VikingSansSatin,
            EmbroideryFontId::HeritageSerifSatin,
        ] {
            let mut recipe_unrouted = SvgStitchRecipe::default();
            recipe_unrouted.underpath_routing = false;
            recipe_unrouted.elements.insert(
                "phrase".to_owned(),
                ElementOverride {
                    font: Some(font),
                    cap_height_mm: Some(12.0),
                    ..Default::default()
                },
            );
            let mut recipe_routed = recipe_unrouted.clone();
            recipe_routed.underpath_routing = true;

            let unrouted =
                compile_svg_str(svg, "unrouted_txt", &LoadOptions::default(), &recipe_unrouted)
                    .unwrap();
            let routed =
                compile_svg_str(svg, "routed_txt", &LoadOptions::default(), &recipe_routed)
                    .unwrap();

            let u_stats = unrouted.design.stats();
            let r_stats = routed.design.stats();
            assert!(
                r_stats.trims + r_stats.jumps < u_stats.trims + u_stats.jumps,
                "expected underpath routing to reduce trims+jumps for {:?}: routed={} unrouted={}",
                font,
                r_stats.trims + r_stats.jumps,
                u_stats.trims + u_stats.jumps
            );

            let preflight = routed.design.preflight();
            assert_eq!(preflight.dense_knot_clusters, 0, "dense knots in {:?}", font);
            assert_eq!(preflight.long_stitch_count_7mm, 0, "long stitches in {:?}", font);
            let shv = build_shv(&routed.design, &ShvOptions::default()).unwrap();
            validate_generated_shv(&shv).unwrap();
        }

        // Verify individual multi-stroke satin letters sew with zero intra-letter trims or jumps.
        for ch in ["T", "H", "E", "A", "R", "K"] {
            let single_svg = format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" width="40mm" height="40mm" viewBox="0 0 40 40">
                  <text id="g" x="10" y="28" font-size="14" fill="#0e5fbb">{ch}</text>
                </svg>"##
            );
            let mut recipe = SvgStitchRecipe::default();
            recipe.underpath_routing = true;
            recipe.elements.insert(
                "g".to_owned(),
                ElementOverride {
                    font: Some(EmbroideryFontId::VikingSansSatin),
                    cap_height_mm: Some(12.0),
                    ..Default::default()
                },
            );
            let rep =
                compile_svg_str(&single_svg, ch, &LoadOptions::default(), &recipe).unwrap();
            let stats = rep.design.stats();
            assert_eq!(stats.trims, 0, "letter {ch} had intra-letter trim(s)");
            assert_eq!(
                stats.jumps, 1,
                "letter {ch} had unexpected mid-letter jump(s) (expected only initial jump)"
            );
        }
    }

    #[test]
    fn inline_script_matches_recipe_and_survives_standalone_roundtrip() {
        use crate::svg::StandaloneLettering;
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:d1="urn:designer1"
            width="100mm" height="100mm" viewBox="0 0 100 100">
            <text id="title" x="50" y="30" text-anchor="middle" font-size="18"
                d1:font="night_court_script">Fireheart</text></svg>"#;
        let script = EmbroideryFontId::NightCourtScript;
        let opts = LoadOptions::default();
        let mut recipe = SvgStitchRecipe::default();
        let inline = compile_svg_str(svg, "inline", &opts, &recipe).unwrap();
        assert_eq!(inline.elements[0].inline_font, Some(script));
        let plain = svg.replace(r#"d1:font="night_court_script""#, "");
        recipe.elements.entry("title".into()).or_default().font = Some(script);
        let explicit = compile_svg_str(&plain, "recipe", &opts, &recipe).unwrap();
        let coords = |p: &crate::model::StitchPoint| (p.x, p.y, p.command.clone());
        assert!(
            inline
                .design
                .points
                .iter()
                .map(coords)
                .eq(explicit.design.points.iter().map(coords))
        );

        recipe.extra_lettering.push(StandaloneLettering {
            text: "To the stars\nwho listen".into(),
            font: script,
            y_mm: -12.0,
            ..Default::default()
        });
        let saved = toml::to_string(&recipe).unwrap();
        assert!(saved.contains("night_court_script"));
        let restored: SvgStitchRecipe = toml::from_str(&saved).unwrap();
        assert_eq!(restored, recipe);
        let report = compile_svg_str(&plain, "restored", &opts, &restored).unwrap();
        assert!(report.elements[1].is_standalone_lettering);
        assert!(report.elements[1].stitch_count > 500);
        assert_eq!(report.design.preflight().long_stitch_count_7mm, 0);
        let shv = build_shv(&report.design, &ShvOptions::default()).unwrap();
        validate_generated_shv(&shv).unwrap();
    }

    #[test]
    fn script_routes_connected_words_and_breaks_between_lines() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="100mm" viewBox="0 0 100 100">
            <text id="word" x="50" y="25" font-size="18" text-anchor="middle">stars</text></svg>"#;
        let mut recipe = SvgStitchRecipe::default();
        let ov = recipe.elements.entry("word".into()).or_default();
        ov.font = Some(EmbroideryFontId::NightCourtScript);
        let opts = LoadOptions::default();
        let mut last_width = 0;
        for spacing in [50., 100., 220.] {
            recipe.elements.get_mut("word").unwrap().letter_spacing_pct = Some(spacing);
            let report = compile_svg_str(svg, "joined", &opts, &recipe).unwrap();
            let stats = report.design.stats();
            assert_eq!((stats.trims, stats.jumps), (0, 1), "spacing {spacing}");
            assert!(stats.width > last_width);
            last_width = stats.width;
        }
        for mode in [
            LetterTrimMode::Auto,
            LetterTrimMode::Continuous,
            LetterTrimMode::BetweenLetters,
        ] {
            let ov = recipe.elements.get_mut("word").unwrap();
            ov.letter_trim = Some(mode);
            ov.text_override = Some("Through love,\nall is possible".into());
            let report = compile_svg_str(svg, "lines", &opts, &recipe).unwrap();
            assert_eq!(
                report.design.preflight().long_stitch_count_7mm,
                0,
                "{mode:?}"
            );
            assert_eq!(report.design.preflight().dense_knot_clusters, 0, "{mode:?}");
        }
    }

    #[test]
    fn satin_glyphs_join_rails_without_bowtie_twist_and_break_continuous_lines() {
        for ch in ['S', 's', 'U', 'u', 't'] {
            let def = build_satin_glyph(ch, false);
            for stroke in def.strokes {
                if let GlyphStroke::Satin(rails) = stroke {
                    let a = &rails[0];
                    let b = &rails[1];
                    assert_eq!(a.len(), b.len());
                    // Adjacent rail points should stay on the same side (never cross over a ~1.7u ribbon).
                    for i in 1..a.len() {
                        let straight = a[i - 1].dist_sq(a[i]) + b[i - 1].dist_sq(b[i]);
                        let crossed = a[i - 1].dist_sq(b[i]) + b[i - 1].dist_sq(a[i]);
                        assert!(
                            straight <= crossed + 1e-6,
                            "glyph '{ch}' twisted rails at vertex {i}"
                        );
                    }
                }
            }
        }

        // Continuous mode on non-script VikingSansSatin must not slash a stitch across lines/words.
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="100mm" viewBox="0 0 100 100">
            <text id="t" x="50" y="30" font-size="14" text-anchor="middle">HELLO WORLD
SECOND LINE</text></svg>"#;
        let mut recipe = SvgStitchRecipe::default();
        let ov = recipe.elements.entry("t".into()).or_default();
        ov.font = Some(EmbroideryFontId::VikingSansSatin);
        ov.letter_trim = Some(LetterTrimMode::Continuous);
        let report = compile_svg_str(svg, "cont", &LoadOptions::default(), &recipe).unwrap();
        assert_eq!(report.design.preflight().long_stitch_count_7mm, 0);
    }
}
