use crate::svg::{
    EmittedMove, Pt, RailReverseMode, UnderlayMode, closest_point_on_polyline, dedupe_consecutive,
    is_closed_ring, polyline_closest_pair, polyline_length, running, sample_at_distance,
    segment_closest_points, signed_area,
};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BinaryHeap, HashSet};

#[derive(Debug, Clone)]
pub(crate) struct SatinColumnInput {
    pub owner_idx: usize,
    pub subpaths: Vec<Vec<Pt>>,
    pub zigzag_spacing_mm: f64,
    pub pull_comp_mm: f64,
    pub max_stitch_length_mm: f64,
    pub underlay: UnderlayMode,
    pub reverse_rails: RailReverseMode,
    pub min_stitch_mm: f64,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct AttributedMove {
    pub owner_idx: usize,
    pub mv: EmittedMove,
}

#[derive(Debug, Clone)]
pub(crate) struct PreparedSatin {
    pub pins: [Option<Pt>; 2],
    pub owner_idx: usize,
    pub pairs: Vec<SatinPair>,
    pub is_closed: bool,
    pub max_stitch_length_mm: f64,
    pub underlay: UnderlayMode,
    pub min_stitch_mm: f64,
}

impl PreparedSatin {
    pub fn open_ends(&self) -> Option<[Pt; 2]> {
        let ends = [self.pairs.first()?.mid(), self.pairs.last()?.mid()];
        (!self.is_closed && ends[0].dist(ends[1]) > 0.35).then_some(ends)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct RungDetection {
    pub rail_a: usize,
    pub rail_b: usize,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct RungHit {
    pub s_a: f64,
    pub s_b: f64,
}

/// Identify the two satin rails and any crossing rungs among `subpaths`, regardless of subpath order.
pub(crate) fn detect_rails_and_rungs(subpaths: &[Vec<Pt>]) -> Option<RungDetection> {
    let m = subpaths.len();
    if m < 2 {
        return None;
    }
    if m == 2 {
        return Some(RungDetection {
            rail_a: 0,
            rail_b: 1,
        });
    }

    let lengths: Vec<f64> = subpaths.iter().map(|sp| polyline_length(sp)).collect();
    let mut best: Option<(usize, f64, RungDetection)> = None;

    for i in 0..m {
        if lengths[i] < 0.3 {
            continue;
        }
        for j in (i + 1)..m {
            if lengths[j] < 0.3 {
                continue;
            }
            let mut rung_count = 0usize;
            for (k, sp_k) in subpaths.iter().enumerate() {
                if k == i || k == j {
                    continue;
                }
                let (d_a, _, _) = polyline_closest_pair(sp_k, &subpaths[i]);
                let (d_b, _, _) = polyline_closest_pair(sp_k, &subpaths[j]);
                if d_a <= 0.35 && d_b <= 0.35 {
                    rung_count += 1;
                }
            }
            if rung_count == 0 {
                continue;
            }
            let min_rail_len = lengths[i].min(lengths[j]);
            let replace = match &best {
                None => true,
                Some((best_count, best_len, _)) => {
                    rung_count > *best_count
                        || (rung_count == *best_count && min_rail_len > *best_len)
                }
            };
            if replace {
                best = Some((
                    rung_count,
                    min_rail_len,
                    RungDetection {
                        rail_a: i,
                        rail_b: j,
                    },
                ));
            }
        }
    }

    best.map(|(_, _, det)| det)
}

pub(crate) fn prepare_satin_column(input: &SatinColumnInput) -> Option<PreparedSatin> {
    let (pairs, is_closed) = prepare_satin_pairs(
        &input.subpaths,
        input.zigzag_spacing_mm,
        input.pull_comp_mm,
        input.min_stitch_mm,
        input.reverse_rails,
    )?;
    Some(PreparedSatin {
        pins: [None; 2],
        owner_idx: input.owner_idx,
        pairs,
        is_closed,
        max_stitch_length_mm: input.max_stitch_length_mm,
        underlay: input.underlay,
        min_stitch_mm: input.min_stitch_mm,
    })
}

fn prepare_satin_pairs(
    subpaths: &[Vec<Pt>],
    zigzag_spacing_mm: f64,
    pull_comp_mm: f64,
    min_stitch_mm: f64,
    reverse_rails: RailReverseMode,
) -> Option<(Vec<SatinPair>, bool)> {
    let det = detect_rails_and_rungs(subpaths)?;
    let mut rail_a = dedupe_consecutive(subpaths[det.rail_a].clone(), 1e-4);
    let mut rail_b = dedupe_consecutive(subpaths[det.rail_b].clone(), 1e-4);
    if rail_a.len() < 2 || rail_b.len() < 2 {
        return None;
    }

    let closed_a = is_closed_ring(&rail_a, 0.20);
    let closed_b = is_closed_ring(&rail_b, 0.20);
    let is_closed = closed_a && closed_b;

    let rung_subpaths: Vec<&[Pt]> = if subpaths.len() > 2 {
        subpaths
            .iter()
            .enumerate()
            .filter(|(idx, _)| *idx != det.rail_a && *idx != det.rail_b)
            .filter_map(|(_, sp)| {
                let (da, _, _) = polyline_closest_pair(sp, &rail_a);
                let (db, _, _) = polyline_closest_pair(sp, &rail_b);
                (da <= 0.35 && db <= 0.35).then_some(sp.as_slice())
            })
            .collect()
    } else {
        Vec::new()
    };

    let sections = if is_closed {
        prepare_closed_sections(&mut rail_a, &mut rail_b, &rung_subpaths, reverse_rails)
    } else {
        prepare_open_sections(&mut rail_a, &mut rail_b, &rung_subpaths, reverse_rails)
    };

    let pairs = sample_satin_pairs(
        &rail_a,
        &rail_b,
        &sections,
        zigzag_spacing_mm.clamp(0.20, 2.0),
        pull_comp_mm.clamp(0.0, 1.0),
        min_stitch_mm.clamp(0.15, 0.8),
    );
    if pairs.len() < 2 {
        return None;
    }
    Some((pairs, is_closed))
}

pub(crate) fn generate_satin_column(
    subpaths: &[Vec<Pt>],
    zigzag_spacing_mm: f64,
    pull_comp_mm: f64,
    max_stitch_length_mm: f64,
    underlay: UnderlayMode,
    reverse_rails: RailReverseMode,
    min_stitch_mm: f64,
) -> Option<Vec<EmittedMove>> {
    let (pairs, _) = prepare_satin_pairs(
        subpaths,
        zigzag_spacing_mm,
        pull_comp_mm,
        min_stitch_mm,
        reverse_rails,
    )?;

    let effective_max_stitch = (max_stitch_length_mm.clamp(3.0, 12.0) - 0.18).max(2.0);
    let mut moves = Vec::with_capacity(pairs.len() * 3);
    emit_satin_underlay(&pairs, underlay, min_stitch_mm, effective_max_stitch, &mut moves);
    emit_satin_top_pass(
        &pairs,
        effective_max_stitch,
        min_stitch_mm.clamp(0.15, 0.8),
        &mut moves,
    );
    Some(moves)
}

pub(crate) fn expand_satin_line_subpaths(
    subpaths: &[Vec<Pt>],
    closed_flags: &[bool],
    width_mm: f64,
) -> Vec<Vec<Vec<Pt>>> {
    let half_w = (width_mm * 0.5).clamp(0.4, 8.0);
    let mut out = Vec::new();

    for (idx, raw) in subpaths.iter().enumerate() {
        let is_closed =
            closed_flags.get(idx).copied().unwrap_or(false) || is_closed_ring(raw, 0.15);
        let center = running::resample_polyline_with_corners(raw, is_closed, 0.65, 0.20);
        if center.len() < 2 {
            continue;
        }
        let open_pts = if is_closed
            && center.len() >= 3
            && center.first().unwrap().dist(*center.last().unwrap()) < 0.05
        {
            &center[..center.len() - 1]
        } else {
            &center[..]
        };
        if open_pts.len() < 2 {
            continue;
        }

        let mut rail_a = Vec::with_capacity(open_pts.len() + usize::from(is_closed));
        let mut rail_b = Vec::with_capacity(open_pts.len() + usize::from(is_closed));
        let n = open_pts.len();
        for i in 0..n {
            let prev = if i == 0 {
                if is_closed {
                    open_pts[n - 1]
                } else {
                    open_pts[0]
                }
            } else {
                open_pts[i - 1]
            };
            let curr = open_pts[i];
            let next = if i + 1 == n {
                if is_closed {
                    open_pts[0]
                } else {
                    open_pts[n - 1]
                }
            } else {
                open_pts[i + 1]
            };

            let t1 = curr.sub(prev).normalized_or(Pt::new(0.0, 0.0));
            let t2 = next.sub(curr).normalized_or(Pt::new(0.0, 0.0));
            let tangent = if t1.norm_sq() < 1e-9 {
                t2
            } else if t2.norm_sq() < 1e-9 {
                t1
            } else {
                t1.add(t2).normalized_or(t1)
            };
            let normal = Pt::new(-tangent.y, tangent.x);

            // Clamped miter scale so sharp corners thicken cleanly without wild spikes.
            let seg_n = if t1.norm_sq() > 1e-9 {
                Pt::new(-t1.y, t1.x)
            } else {
                normal
            };
            let denom = normal.dot(seg_n).abs().max(0.62);
            let offset = (half_w / denom).min(half_w * 1.6);

            rail_a.push(curr.add(normal.scale(offset)));
            rail_b.push(curr.sub(normal.scale(offset)));
        }

        if is_closed {
            rail_a.push(rail_a[0]);
            rail_b.push(rail_b[0]);
        }
        out.push(vec![rail_a, rail_b]);
    }
    out
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn generate_satin_line(
    subpaths: &[Vec<Pt>],
    closed_flags: &[bool],
    width_mm: f64,
    zigzag_spacing_mm: f64,
    pull_comp_mm: f64,
    max_stitch_length_mm: f64,
    underlay: UnderlayMode,
    min_stitch_mm: f64,
    trim_distance_mm: f64,
) -> Vec<EmittedMove> {
    let expanded = expand_satin_line_subpaths(subpaths, closed_flags, width_mm);
    let mut all_moves = Vec::new();
    let mut last_pos: Option<Pt> = None;

    for rails in expanded {
        if let Some(sub_moves) = generate_satin_column(
            &rails,
            zigzag_spacing_mm,
            pull_comp_mm,
            max_stitch_length_mm,
            underlay,
            RailReverseMode::None,
            min_stitch_mm,
        ) {
            if let Some(prev) = last_pos
                && let Some(first_pt) = sub_moves.iter().find_map(|m| match m {
                    EmittedMove::Stitch(p) | EmittedMove::Jump(p) | EmittedMove::Trim(p) => Some(*p),
                })
                && prev.dist(first_pt) > trim_distance_mm
            {
                all_moves.push(EmittedMove::Trim(first_pt));
            }
            if let Some(end_pt) = sub_moves.iter().rev().find_map(|m| match m {
                EmittedMove::Stitch(p) => Some(*p),
                _ => None,
            }) {
                last_pos = Some(end_pt);
            }
            all_moves.extend(sub_moves);
        }
    }

    all_moves
}

fn prepare_open_sections(
    rail_a: &mut Vec<Pt>,
    rail_b: &mut Vec<Pt>,
    rung_subpaths: &[&[Pt]],
    reverse_rails: RailReverseMode,
) -> Vec<(f64, f64)> {
    match reverse_rails {
        RailReverseMode::None => {}
        RailReverseMode::First => rail_a.reverse(),
        RailReverseMode::Second => rail_b.reverse(),
        RailReverseMode::Both => {
            rail_a.reverse();
            rail_b.reverse();
        }
        RailReverseMode::Auto => {
            if should_reverse_second_rail_auto(rail_a, rail_b, rung_subpaths) {
                rail_b.reverse();
            }
        }
    }

    let len_a = polyline_length(rail_a);
    let len_b = polyline_length(rail_b);
    let mut hits: Vec<RungHit> = rung_subpaths
        .iter()
        .map(|sp| {
            let (_, _, s_a) = polyline_closest_pair(sp, rail_a);
            let (_, _, s_b) = polyline_closest_pair(sp, rail_b);
            RungHit { s_a, s_b }
        })
        .collect();
    hits.sort_by(|a, b| a.s_a.total_cmp(&b.s_a));

    let mut sections = Vec::with_capacity(hits.len() + 2);
    sections.push((0.0, 0.0));
    let mut prev_a = 0.0;
    let mut prev_b = 0.0;
    for hit in hits {
        if hit.s_a > prev_a + 0.05
            && hit.s_a < len_a - 0.05
            && hit.s_b >= prev_b
            && hit.s_b < len_b - 0.05
        {
            sections.push((hit.s_a, hit.s_b));
            prev_a = hit.s_a;
            prev_b = hit.s_b;
        }
    }
    sections.push((len_a, len_b));
    sections
}

fn should_reverse_second_rail_auto(
    rail_a: &[Pt],
    rail_b: &[Pt],
    rung_subpaths: &[&[Pt]],
) -> bool {
    if rung_subpaths.len() >= 2 {
        let mut hits: Vec<RungHit> = rung_subpaths
            .iter()
            .map(|sp| {
                let (_, _, s_a) = polyline_closest_pair(sp, rail_a);
                let (_, _, s_b) = polyline_closest_pair(sp, rail_b);
                RungHit { s_a, s_b }
            })
            .collect();
        hits.sort_by(|a, b| a.s_a.total_cmp(&b.s_a));
        let mut inc = 0usize;
        let mut dec = 0usize;
        for w in hits.windows(2) {
            if w[1].s_b > w[0].s_b {
                inc += 1;
            } else if w[1].s_b < w[0].s_b {
                dec += 1;
            }
        }
        if dec > inc {
            return true;
        }
        if inc > dec {
            return false;
        }
    }

    // Fallback (0 or 1 rung, or tied): compare sample distance sum along same vs reversed parameterization.
    let len_a = polyline_length(rail_a);
    let len_b = polyline_length(rail_b);
    let samples = 17usize;
    let mut same_cost = 0.0;
    let mut rev_cost = 0.0;
    for idx in 0..samples {
        let t = idx as f64 / (samples - 1) as f64;
        let pa = sample_at_distance(rail_a, t * len_a);
        let pb_same = sample_at_distance(rail_b, t * len_b);
        let pb_rev = sample_at_distance(rail_b, (1.0 - t) * len_b);
        same_cost += pa.dist_sq(pb_same);
        rev_cost += pa.dist_sq(pb_rev);
    }
    rev_cost + 1e-6 < same_cost
}

fn prepare_closed_sections(
    rail_a: &mut Vec<Pt>,
    rail_b: &mut Vec<Pt>,
    rung_subpaths: &[&[Pt]],
    reverse_rails: RailReverseMode,
) -> Vec<(f64, f64)> {
    match reverse_rails {
        RailReverseMode::None => {}
        RailReverseMode::First => rail_a.reverse(),
        RailReverseMode::Second => rail_b.reverse(),
        RailReverseMode::Both => {
            rail_a.reverse();
            rail_b.reverse();
        }
        RailReverseMode::Auto => {
            let area_a = signed_area(rail_a);
            let area_b = signed_area(rail_b);
            if area_a * area_b < 0.0 {
                rail_b.reverse();
            }
        }
    }

    if let Some(&first_rung) = rung_subpaths.first() {
        let (_, _, s_a0) = polyline_closest_pair(first_rung, rail_a);
        let (_, _, s_b0) = polyline_closest_pair(first_rung, rail_b);
        *rail_a = rotate_closed_ring_to_arc(rail_a, s_a0);
        *rail_b = rotate_closed_ring_to_arc(rail_b, s_b0);
    } else {
        let (_, s_b0, _) = closest_point_on_polyline(rail_a[0], rail_b);
        *rail_b = rotate_closed_ring_to_arc(rail_b, s_b0);
    }

    let len_a = polyline_length(rail_a);
    let len_b = polyline_length(rail_b);

    let mut hits: Vec<RungHit> = rung_subpaths
        .iter()
        .skip(1)
        .map(|sp| {
            let (_, _, s_a) = polyline_closest_pair(sp, rail_a);
            let (_, _, s_b) = polyline_closest_pair(sp, rail_b);
            RungHit { s_a, s_b }
        })
        .collect();
    hits.sort_by(|a, b| a.s_a.total_cmp(&b.s_a));

    let mut sections = vec![(0.0, 0.0)];
    let mut prev_a = 0.0;
    let mut prev_b = 0.0;
    for hit in hits {
        if hit.s_a > prev_a + 0.05
            && hit.s_a < len_a - 0.05
            && hit.s_b >= prev_b
            && hit.s_b < len_b - 0.05
        {
            sections.push((hit.s_a, hit.s_b));
            prev_a = hit.s_a;
            prev_b = hit.s_b;
        }
    }
    sections.push((len_a, len_b));
    sections
}

fn rotate_closed_ring_to_arc(ring: &[Pt], s_target: f64) -> Vec<Pt> {
    let mut open = ring.to_vec();
    if open.len() >= 2 && open.first().unwrap().dist(*open.last().unwrap()) <= 0.25 {
        open.pop();
    }
    if open.len() < 3 {
        return ring.to_vec();
    }

    // Build closed edge list and locate edge containing s_target.
    let n = open.len();
    let mut closed = open.clone();
    closed.push(open[0]);

    let mut acc = 0.0;
    let mut split_edge = 0usize;
    let mut split_pt = open[0];
    let total = polyline_length(&closed);
    let target = s_target.clamp(0.0, total);
    for i in 0..n {
        let a = open[i];
        let b = open[(i + 1) % n];
        let seg = a.dist(b);
        if acc + seg >= target || i + 1 == n {
            let t = if seg > 1e-9 {
                ((target - acc) / seg).clamp(0.0, 1.0)
            } else {
                0.0
            };
            split_edge = i;
            split_pt = a.lerp(b, t);
            break;
        }
        acc += seg;
    }

    let mut rotated = Vec::with_capacity(n + 2);
    rotated.push(split_pt);
    for k in 1..=n {
        let pt = open[(split_edge + k) % n];
        if rotated.last().unwrap().dist(pt) > 1e-4 {
            rotated.push(pt);
        }
    }
    if rotated.last().unwrap().dist(split_pt) > 1e-4 {
        rotated.push(split_pt);
    }
    rotated
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SatinPair {
    a: Pt,
    b: Pt,
    a_raw: Pt,
    b_raw: Pt,
}

impl SatinPair {
    fn mid(self) -> Pt {
        self.a_raw.lerp(self.b_raw, 0.5)
    }

    fn half_w(self) -> f64 {
        0.5 * self.a.dist(self.b)
    }

    fn rung_dist(self, other: Self) -> f64 {
        segment_closest_points(self.a, self.b, other.a, other.b).0
    }
}

fn sample_satin_pairs(
    rail_a: &[Pt],
    rail_b: &[Pt],
    sections: &[(f64, f64)],
    zigzag_spacing_mm: f64,
    pull_comp_mm: f64,
    min_stitch_mm: f64,
) -> Vec<SatinPair> {
    let mut raw_pairs: Vec<SatinPair> = Vec::new();
    for (sec_idx, win) in sections.windows(2).enumerate() {
        let (sa0, sb0) = win[0];
        let (sa1, sb1) = win[1];
        let ds_a = (sa1 - sa0).max(0.0);
        let ds_b = (sb1 - sb0).max(0.0);
        let max_ds = ds_a.max(ds_b);
        if max_ds < 1e-4 {
            continue;
        }
        let steps = (max_ds / zigzag_spacing_mm).ceil().max(1.0) as usize;
        let start_step = usize::from(sec_idx > 0);
        for step in start_step..=steps {
            let t = step as f64 / steps as f64;
            let pa_raw = sample_at_distance(rail_a, sa0 + t * ds_a);
            let pb_raw = sample_at_distance(rail_b, sb0 + t * ds_b);
            let dir = pb_raw.sub(pa_raw).normalized_or(Pt::new(0.0, 0.0));
            let pa = pa_raw.sub(dir.scale(pull_comp_mm));
            let pb = pb_raw.add(dir.scale(pull_comp_mm));
            raw_pairs.push(SatinPair {
                a: pa,
                b: pb,
                a_raw: pa_raw,
                b_raw: pb_raw,
            });
        }
    }

    if raw_pairs.is_empty() {
        return raw_pairs;
    }

    // Filter ultra-pinched tips and inset tight inner-curve stitches to prevent knot clusters.
    let mut out: Vec<SatinPair> = Vec::with_capacity(raw_pairs.len());
    let len = raw_pairs.len();
    for (idx, mut pair) in raw_pairs.into_iter().enumerate() {
        let is_end = idx == 0 || idx + 1 == len;
        let width = pair.a.dist(pair.b);
        if let Some(prev) = out.last().copied() {
            let da = pair.a.dist(prev.a);
            let db = pair.b.dist(prev.b);
            if !is_end && width < min_stitch_mm && da < min_stitch_mm && db < min_stitch_mm {
                continue;
            }
            if width >= 1.2 && idx % 2 == 1 {
                if da < min_stitch_mm && db >= min_stitch_mm {
                    pair.a = pair.a.lerp(pair.b, 0.26);
                } else if db < min_stitch_mm && da >= min_stitch_mm {
                    pair.b = pair.b.lerp(pair.a, 0.26);
                }
            }
        }
        out.push(pair);
    }
    out
}

fn effective_satin_underlay(pairs: &[SatinPair], underlay: UnderlayMode) -> UnderlayMode {
    let mut widths: Vec<f64> = pairs.iter().map(|p| p.a_raw.dist(p.b_raw)).collect();
    widths.sort_by(f64::total_cmp);
    let median_width = widths[widths.len() / 2];

    match underlay {
        UnderlayMode::Auto => {
            if median_width >= 2.1 {
                UnderlayMode::Contour
            } else if median_width >= 1.1 {
                UnderlayMode::CenterWalk
            } else {
                UnderlayMode::None
            }
        }
        other => other,
    }
}

fn emit_satin_underlay(
    pairs: &[SatinPair],
    underlay: UnderlayMode,
    min_stitch_mm: f64,
    max_stitch_length_mm: f64,
    moves: &mut Vec<EmittedMove>,
) {
    let effective = effective_satin_underlay(pairs, underlay);

    let emit_center = |out: &mut Vec<EmittedMove>| {
        let resampled = emit_satin_underpath(pairs, min_stitch_mm, max_stitch_length_mm, out);
        // A closed walk already finishes at the seam. On a through
        // route, stagger return penetrations between outbound stitches.
        if is_closed_ring(&resampled, 0.35) {
            return;
        }
        for pair in resampled.windows(2).rev() {
            let mid = pair[0].lerp(pair[1], 0.5);
            if let Some(EmittedMove::Stitch(prev)) = out.last().copied() {
                if prev.dist(mid) < min_stitch_mm {
                    continue;
                }
                emit_split_throw(prev, mid, 0, max_stitch_length_mm, out);
            }
            out.push(EmittedMove::Stitch(mid));
        }
    };

    let emit_contour = |out: &mut Vec<EmittedMove>| {
        let inset_a: Vec<Pt> = pairs
            .iter()
            .map(|p| {
                let w = p.a_raw.dist(p.b_raw);
                let frac = if w > 0.8 { (0.35 / w).min(0.32) } else { 0.25 };
                p.a_raw.lerp(p.b_raw, frac)
            })
            .collect();
        let inset_b: Vec<Pt> = pairs
            .iter()
            .map(|p| {
                let w = p.a_raw.dist(p.b_raw);
                let frac = if w > 0.8 { (0.35 / w).min(0.32) } else { 0.25 };
                p.b_raw.lerp(p.a_raw, frac)
            })
            .collect();
        let res_a = running::resample_polyline_with_corners(&inset_a, false, 2.0, min_stitch_mm);
        let res_b = running::resample_polyline_with_corners(&inset_b, false, 2.0, min_stitch_mm);
        for &p in &res_a {
            if let Some(prev) = out.iter().rev().find_map(|m| match m {
                EmittedMove::Stitch(q) => Some(*q),
                _ => None,
            }) {
                emit_split_throw(prev, p, 0, max_stitch_length_mm, out);
            }
            out.push(EmittedMove::Stitch(p));
        }
        if let (Some(&end_a), Some(&end_b)) = (res_a.last(), res_b.last()) {
            emit_split_throw(end_a, end_b, 0, max_stitch_length_mm, out);
        }
        for &p in res_b.iter().rev() {
            out.push(EmittedMove::Stitch(p));
        }
    };

    let emit_zigzag = |out: &mut Vec<EmittedMove>| {
        let mut acc = 0.0;
        let mut last = pairs[0];
        let mut zig_pairs = vec![last];
        for &p in &pairs[1..] {
            acc += p.a_raw.dist(last.a_raw).max(p.b_raw.dist(last.b_raw));
            if acc >= 1.8 {
                zig_pairs.push(p);
                last = p;
                acc = 0.0;
            }
        }
        if zig_pairs.len() >= 2 {
            // Walk center out start -> end first so zigzag backward never jumps over the column.
            let _ = emit_satin_underpath(pairs, min_stitch_mm, max_stitch_length_mm, out);
            let mut prev_z: Option<Pt> = out.iter().rev().find_map(|m| match m {
                EmittedMove::Stitch(q) => Some(*q),
                _ => None,
            });
            for (z_idx, p) in zig_pairs.iter().rev().enumerate() {
                let w = p.a_raw.dist(p.b_raw);
                let frac = if w > 0.8 { (0.25 / w).min(0.28) } else { 0.2 };
                let pb = p.b_raw.lerp(p.a_raw, frac);
                let pa = p.a_raw.lerp(p.b_raw, frac);
                if let Some(prev) = prev_z {
                    emit_split_throw(prev, pb, z_idx, max_stitch_length_mm, out);
                }
                out.push(EmittedMove::Stitch(pb));
                emit_split_throw(pb, pa, z_idx, max_stitch_length_mm, out);
                out.push(EmittedMove::Stitch(pa));
                prev_z = Some(pa);
            }
        }
    };

    match effective {
        UnderlayMode::None => {}
        UnderlayMode::CenterWalk => emit_center(moves),
        UnderlayMode::Contour => emit_contour(moves),
        UnderlayMode::Zigzag => emit_zigzag(moves),
        UnderlayMode::ContourAndZigzag => {
            emit_contour(moves);
            emit_zigzag(moves);
        }
        UnderlayMode::TatamiCross => emit_contour(moves),
        UnderlayMode::Auto => {}
    }
}

fn emit_satin_top_pass(
    pairs: &[SatinPair],
    max_stitch_length_mm: f64,
    min_stitch_mm: f64,
    moves: &mut Vec<EmittedMove>,
) {
    let mut prev_pt: Option<Pt> = moves.iter().rev().find_map(|m| match m {
        EmittedMove::Stitch(p) => Some(*p),
        _ => None,
    });
    let flip_side = prev_pt.is_some_and(|prev| prev.dist(pairs[0].b) + 0.05 < prev.dist(pairs[0].a));
    for (idx, pair) in pairs.iter().enumerate() {
        let (first_pt, second_pt) = if flip_side {
            (pair.b, pair.a)
        } else {
            (pair.a, pair.b)
        };
        let width = first_pt.dist(second_pt);
        if width < min_stitch_mm {
            let mid = first_pt.lerp(second_pt, 0.5);
            if let Some(prev) = prev_pt {
                if prev.dist(mid) < min_stitch_mm && idx + 1 < pairs.len() {
                    continue;
                }
                emit_split_throw(prev, mid, idx, max_stitch_length_mm, moves);
            }
            moves.push(EmittedMove::Stitch(mid));
            prev_pt = Some(mid);
            continue;
        }
        if let Some(prev) = prev_pt {
            emit_split_throw(prev, first_pt, idx, max_stitch_length_mm, moves);
        }
        moves.push(EmittedMove::Stitch(first_pt));
        emit_split_throw(first_pt, second_pt, idx, max_stitch_length_mm, moves);
        moves.push(EmittedMove::Stitch(second_pt));
        prev_pt = Some(second_pt);
    }
}

fn emit_satin_underpath(
    pairs: &[SatinPair],
    min_stitch_mm: f64,
    max_stitch_length_mm: f64,
    moves: &mut Vec<EmittedMove>,
) -> Vec<Pt> {
    let track: Vec<Pt> = pairs.iter().map(|p| p.mid()).collect();
    let resampled = running::resample_polyline_with_corners(&track, false, 2.0, min_stitch_mm);
    let mut prev_pt = moves.iter().rev().find_map(|m| match m {
        EmittedMove::Stitch(p) => Some(*p),
        _ => None,
    });
    for &p in &resampled {
        if let Some(prev) = prev_pt {
            if prev.dist(p) < 0.08 {
                continue;
            }
            emit_split_throw(prev, p, 0, max_stitch_length_mm, moves);
        }
        moves.push(EmittedMove::Stitch(p));
        prev_pt = Some(p);
    }
    resampled
}

fn sew_satin_segment(
    pairs: &[SatinPair],
    reversed: bool,
    was_underpathed: bool,
    underlay: UnderlayMode,
    max_stitch_length_mm: f64,
    min_stitch_mm: f64,
    moves: &mut Vec<EmittedMove>,
) {
    let ordered: Vec<SatinPair> = if reversed {
        pairs.iter().rev().copied().collect()
    } else {
        pairs.to_vec()
    };
    if ordered.len() < 2 {
        return;
    }
    let effective_max = (max_stitch_length_mm.clamp(3.0, 12.0) - 0.18).max(2.0);
    let min_step = min_stitch_mm.clamp(0.15, 0.8);
    let eff_underlay = effective_satin_underlay(&ordered, underlay);

    if was_underpathed {
        match eff_underlay {
            UnderlayMode::None | UnderlayMode::CenterWalk => {
                // Hidden underpath already stabilized the center of this segment.
            }
            other => {
                emit_satin_underlay(&ordered, other, min_step, effective_max, moves);
            }
        }
    } else {
        emit_satin_underlay(&ordered, eff_underlay, min_step, effective_max, moves);
    }

    emit_satin_top_pass(&ordered, effective_max, min_step, moves);
}

#[derive(Clone)]
struct SatinSegment {
    owner_idx: usize,
    input_order: usize,
    pairs: Vec<SatinPair>,
    max_stitch_length_mm: f64,
    underlay: UnderlayMode,
    min_stitch_mm: f64,
    u_node: usize,
    v_node: usize,
    len_mm: f64,
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum EdgeState {
    Unvisited,
    Reserved,
    Done,
}

/// Millimetres of hidden running stitch worth sewing to shorten a jump by 1 mm.
const EXIT_GAP_WEIGHT: f64 = 3.0;
/// Widest gap between satin columns that their thread still covers.
const CONTACT_MM: f64 = 0.18;

pub(crate) fn auto_route_satin_columns(
    columns: &[PreparedSatin],
    start_hint: Option<Pt>,
    end_hint: Option<Pt>,
    trim_distance_mm: f64,
    preserve_component_order: bool,
) -> Vec<AttributedMove> {
    if columns.is_empty() {
        return Vec::new();
    }

    let mut work_cols: Vec<PreparedSatin> = columns.to_vec();

    // Precompute AABBs for each satin column so disjoint columns skip O(P^2) rung checks.
    let col_aabb = |col: &PreparedSatin| -> [f64; 4] {
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for p in &col.pairs {
            min_x = min_x.min(p.a.x).min(p.b.x);
            min_y = min_y.min(p.a.y).min(p.b.y);
            max_x = max_x.max(p.a.x).max(p.b.x);
            max_y = max_y.max(p.a.y).max(p.b.y);
        }
        [min_x, min_y, max_x, max_y]
    };
    let aabbs_close = |a: [f64; 4], b: [f64; 4], tol: f64| -> bool {
        a[0] <= b[2] + tol && b[0] <= a[2] + tol && a[1] <= b[3] + tol && b[1] <= a[3] + tol
    };
    let col_boxes: Vec<[f64; 4]> = work_cols.iter().map(col_aabb).collect();

    // Rotate closed rings to seam at a touching column or nearest start_hint.
    for c_idx in 0..work_cols.len() {
        let len = work_cols[c_idx].pairs.len();
        if len < 4 {
            continue;
        }
        let closed = work_cols[c_idx].is_closed
            || work_cols[c_idx]
                .pairs
                .first()
                .unwrap()
                .mid()
                .dist(work_cols[c_idx].pairs.last().unwrap().mid())
                <= 0.35;
        if !closed {
            continue;
        }
        let mut best_touch: Option<(f64, usize)> = None;
        for (o_idx, other) in columns.iter().enumerate() {
            if o_idx == c_idx || !aabbs_close(col_boxes[c_idx], col_boxes[o_idx], 0.5) {
                continue;
            }
            for (i, p) in work_cols[c_idx].pairs.iter().enumerate() {
                for op in &other.pairs {
                    let d = p.rung_dist(*op);
                    if d <= 0.45 && best_touch.is_none_or(|(bd, _)| d < bd) {
                        best_touch = Some((d, i));
                    }
                }
            }
        }
        let rot_idx = if let Some((_, i)) = best_touch {
            Some(i)
        } else if work_cols.len() == 1
            && let Some(sh) = start_hint
        {
            work_cols[c_idx]
                .pairs
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| a.mid().dist(sh).total_cmp(&b.mid().dist(sh)))
                .map(|(i, _)| i)
        } else {
            None
        };
        if let Some(idx) = rot_idx
            && idx > 0
            && idx + 1 < work_cols[c_idx].pairs.len()
        {
            let pairs = &work_cols[c_idx].pairs;
            let open_len = if pairs.first().unwrap().mid().dist(pairs.last().unwrap().mid()) <= 0.25
            {
                pairs.len() - 1
            } else {
                pairs.len()
            };
            if open_len >= 3 {
                let start_i = idx % open_len;
                let mut rotated = Vec::with_capacity(open_len + 1);
                rotated.extend_from_slice(&pairs[start_i..open_len]);
                rotated.extend_from_slice(&pairs[..start_i]);
                rotated.push(rotated[0]);
                work_cols[c_idx].pairs = rotated;
            }
        }
    }

    // Columns that already meet, directly or through others, never need a
    // shortcut across the open gap between them: that stitch would show.
    let mut contact: Vec<usize> = (0..work_cols.len()).collect();
    for a in 0..work_cols.len() {
        for b in (a + 1)..work_cols.len() {
            if !aabbs_close(col_boxes[a], col_boxes[b], CONTACT_MM + 0.05) {
                continue;
            }
            if work_cols[a]
                .pairs
                .iter()
                .any(|p| work_cols[b].pairs.iter().any(|q| p.rung_dist(*q) <= CONTACT_MM))
            {
                let (ra, rb) = (uf_find(&mut contact, a), uf_find(&mut contact, b));
                contact[rb] = ra;
            }
        }
    }

    // Detect T-junctions and X-crossings to split satin columns at clean junction vertices.
    let mut segments: Vec<SatinSegment> = Vec::new();
    for (c_idx, col) in work_cols.iter().enumerate() {
        let p_len = col.pairs.len();
        if p_len < 2 {
            continue;
        }
        let mut arc_s = vec![0.0_f64; p_len];
        for i in 1..p_len {
            arc_s[i] = arc_s[i - 1] + col.pairs[i - 1].mid().dist(col.pairs[i].mid());
        }
        let total_l = arc_s[p_len - 1];
        let mut raw_splits: Vec<usize> = vec![0, p_len - 1];

        for (o_idx, other) in work_cols.iter().enumerate() {
            if o_idx == c_idx
                || other.pairs.len() < 2
                || !aabbs_close(col_boxes[c_idx], col_boxes[o_idx], 0.5)
            {
                continue;
            }
            // T-junctions: endpoint pairs of `other` touching interior of `col`.
            for &ep in &[other.pairs[0], *other.pairs.last().unwrap()] {
                let mut best: Option<(f64, usize)> = None;
                for (i, cp) in col.pairs.iter().enumerate() {
                    let d = cp.rung_dist(ep);
                    if best.is_none_or(|(bd, _)| d < bd) {
                        best = Some((d, i));
                    }
                }
                if let Some((bd, bi)) = best
                    && bd <= 0.45
                    && (bd <= CONTACT_MM
                        || uf_find(&mut contact, c_idx) != uf_find(&mut contact, o_idx))
                    && bi >= 1
                    && bi + 1 < p_len
                    && arc_s[bi] >= 0.48
                    && arc_s[bi] <= total_l - 0.48
                {
                    raw_splits.push(bi);
                }
            }

            // X-crossings: contiguous patches where interior rungs intersect (`<= 0.18 mm`).
            let mut min_d = vec![f64::INFINITY; p_len];
            let mut match_mid_d = vec![f64::INFINITY; p_len];
            for i in 0..p_len {
                for op in &other.pairs {
                    let d = col.pairs[i].rung_dist(*op);
                    let md = col.pairs[i].mid().dist(op.mid());
                    if d < min_d[i] || ((d - min_d[i]).abs() < 1e-6 && md < match_mid_d[i]) {
                        min_d[i] = d;
                        match_mid_d[i] = md;
                    }
                }
            }
            let mut i = 0usize;
            while i < p_len {
                if min_d[i] <= 0.18 {
                    let lo = i;
                    while i + 1 < p_len && min_d[i + 1] <= 0.18 {
                        i += 1;
                    }
                    let hi = i;
                    let best_i = (lo..=hi)
                        .min_by(|&a, &b| {
                            min_d[a]
                                .total_cmp(&min_d[b])
                                .then_with(|| match_mid_d[a].total_cmp(&match_mid_d[b]))
                        })
                        .unwrap();
                    if best_i >= 1
                        && best_i + 1 < p_len
                        && arc_s[best_i] >= 0.48
                        && arc_s[best_i] <= total_l - 0.48
                    {
                        raw_splits.push(best_i);
                    }
                }
                i += 1;
            }
        }

        raw_splits.sort_unstable();
        raw_splits.dedup();
        let mut clean_splits = vec![0usize];
        for &sp in &raw_splits[1..raw_splits.len() - 1] {
            let prev_sp = *clean_splits.last().unwrap();
            if sp > prev_sp && arc_s[sp] - arc_s[prev_sp] >= 0.50 && total_l - arc_s[sp] >= 0.48 {
                clean_splits.push(sp);
            }
        }
        clean_splits.push(p_len - 1);

        for win in clean_splits.windows(2) {
            let s0 = win[0];
            let s1 = win[1];
            if s1 <= s0 {
                continue;
            }
            let sub_pairs = col.pairs[s0..=s1].to_vec();
            let len_mm = (arc_s[s1] - arc_s[s0]).max(0.05);
            segments.push(SatinSegment {
                owner_idx: col.owner_idx,
                input_order: c_idx,
                pairs: sub_pairs,
                max_stitch_length_mm: col.max_stitch_length_mm,
                underlay: col.underlay,
                min_stitch_mm: col.min_stitch_mm,
                u_node: 0,
                v_node: 0,
                len_mm,
            });
        }
    }

    if segments.is_empty() {
        return Vec::new();
    }

    // Cluster segment endpoints via Union-Find with cluster-diameter safety guard.
    let n_ep = segments.len() * 2;
    let mut uf_parent: Vec<usize> = (0..n_ep).collect();
    let mut uf_members: Vec<Vec<usize>> = (0..n_ep).map(|i| vec![i]).collect();

    fn seg_ep_pair(segments: &[SatinSegment], ep: usize) -> SatinPair {
        let seg = &segments[ep / 2];
        if ep % 2 == 0 {
            seg.pairs[0]
        } else {
            *seg.pairs.last().unwrap()
        }
    }
    fn uf_find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }

    for i in 0..n_ep {
        let pi = seg_ep_pair(&segments, i);
        for j in (i + 1)..n_ep {
            let ri = uf_find(&mut uf_parent, i);
            let rj = uf_find(&mut uf_parent, j);
            if ri == rj {
                continue;
            }
            let pj = seg_ep_pair(&segments, j);
            let rd = pi.rung_dist(pj);
            let md = pi.mid().dist(pj.mid());
            let touch_lim = pi.half_w() + pj.half_w() + 0.65;
            // Keep the two selectable ends of a short pinned column distinct.
            if i / 2 == j / 2 && work_cols[segments[i / 2].input_order].pins != [None; 2] {
                continue;
            }
            if rd > 0.55 || md > touch_lim {
                continue;
            }
            // Check pairwise diameter before merging so unrelated columns cannot chain.
            let mut diam_ok = true;
            for &mi in &uf_members[ri] {
                let pmi = seg_ep_pair(&segments, mi);
                for &mj in &uf_members[rj] {
                    let pmj = seg_ep_pair(&segments, mj);
                    let max_diam = 2.6 * (pmi.half_w() + pmj.half_w()).max(0.8);
                    if pmi.mid().dist(pmj.mid()) > max_diam {
                        diam_ok = false;
                        break;
                    }
                }
                if !diam_ok {
                    break;
                }
            }
            if diam_ok {
                uf_parent[rj] = ri;
                let moved = std::mem::take(&mut uf_members[rj]);
                uf_members[ri].extend(moved);
            }
        }
    }

    let mut root_to_vid: BTreeMap<usize, usize> = BTreeMap::new();
    let mut node_positions: Vec<Pt> = Vec::new();
    for s_idx in 0..segments.len() {
        for (side, ep_idx) in [(0usize, s_idx * 2), (1usize, s_idx * 2 + 1)] {
            let root = uf_find(&mut uf_parent, ep_idx);
            let vid = *root_to_vid.entry(root).or_insert_with(|| {
                let id = node_positions.len();
                let members = &uf_members[root];
                let sum = members
                    .iter()
                    .fold(Pt::new(0.0, 0.0), |acc, &m| acc.add(seg_ep_pair(&segments, m).mid()));
                node_positions.push(sum.scale(1.0 / members.len().max(1) as f64));
                id
            });
            if side == 0 {
                segments[s_idx].u_node = vid;
            } else {
                segments[s_idx].v_node = vid;
            }
        }
    }

    let n_verts = node_positions.len();
    let mut vert_adj: Vec<Vec<(usize, usize, f64)>> = vec![Vec::new(); n_verts];
    for (s_idx, seg) in segments.iter().enumerate() {
        vert_adj[seg.u_node].push((seg.v_node, s_idx, seg.len_mm));
        if seg.u_node != seg.v_node {
            vert_adj[seg.v_node].push((seg.u_node, s_idx, seg.len_mm));
        }
    }

    // Group vertices/edges into connected components.
    let mut vert_comp = vec![usize::MAX; n_verts];
    let mut comp_verts: Vec<Vec<usize>> = Vec::new();
    let mut comp_edges: Vec<Vec<usize>> = Vec::new();
    for start_v in 0..n_verts {
        if vert_comp[start_v] != usize::MAX || vert_adj[start_v].is_empty() {
            continue;
        }
        let cid = comp_verts.len();
        let mut stack = vec![start_v];
        vert_comp[start_v] = cid;
        let mut cvs = Vec::new();
        while let Some(u) = stack.pop() {
            cvs.push(u);
            for &(v, _, _) in &vert_adj[u] {
                if vert_comp[v] == usize::MAX {
                    vert_comp[v] = cid;
                    stack.push(v);
                }
            }
        }
        cvs.sort_unstable();
        comp_verts.push(cvs);
        comp_edges.push(Vec::new());
    }
    for (s_idx, seg) in segments.iter().enumerate() {
        let cid = vert_comp[seg.u_node];
        if cid != usize::MAX {
            comp_edges[cid].push(s_idx);
        }
    }

    let n_comps = comp_verts.len();
    let mut used_comp = vec![false; n_comps];
    let mut ordered_cids = Vec::with_capacity(n_comps);
    let mut cur_needle = start_hint;

    if preserve_component_order {
        let mut cids: Vec<usize> = (0..n_comps).collect();
        cids.sort_by_key(|&cid| {
            comp_edges[cid]
                .iter()
                .map(|&ei| segments[ei].input_order)
                .min()
                .unwrap_or(usize::MAX)
        });
        ordered_cids = cids;
    } else {
        for _ in 0..n_comps {
            let pick = if let Some(cp) = cur_needle {
                (0..n_comps)
                    .filter(|&cid| !used_comp[cid])
                    .min_by(|&a, &b| {
                        let da = comp_verts[a]
                            .iter()
                            .map(|&v| node_positions[v].dist(cp))
                            .fold(f64::INFINITY, f64::min);
                        let db = comp_verts[b]
                            .iter()
                            .map(|&v| node_positions[v].dist(cp))
                            .fold(f64::INFINITY, f64::min);
                        da.total_cmp(&db)
                    })
                    .unwrap()
            } else {
                (0..n_comps).find(|&cid| !used_comp[cid]).unwrap()
            };
            used_comp[pick] = true;
            if let Some(&last_v) = comp_verts[pick].last() {
                cur_needle = Some(node_positions[last_v]);
            }
            ordered_cids.push(pick);
        }
    }

    let last_move_pt = |moves: &[AttributedMove]| -> Option<Pt> {
        moves.last().map(|m| match m.mv {
            EmittedMove::Stitch(p) | EmittedMove::Jump(p) | EmittedMove::Trim(p) => p,
        })
    };

    let mut out_moves: Vec<AttributedMove> = Vec::new();
    let mut edge_states = vec![EdgeState::Unvisited; segments.len()];

    for (comp_pos, &cid) in ordered_cids.iter().enumerate() {
        let is_last_comp = comp_pos + 1 == n_comps;
        let cvs = &comp_verts[cid];
        let ces = &comp_edges[cid];
        if ces.is_empty() {
            continue;
        }

        let needle_now = last_move_pt(&out_moves).or(start_hint);

        let (v_start, v_root) = if ces.len() == 1 && cvs.len() == 2 {
            let seg = &segments[ces[0]];
            let (u, v) = (seg.u_node, seg.v_node);
            let step_cost = |d: f64| -> (usize, usize, f64) {
                if d > trim_distance_mm {
                    (1, 1, d)
                } else if d > 1.3 {
                    (0, 1, d)
                } else {
                    (0, 0, d)
                }
            };
            let out_dist = |exit_v: usize| -> Option<f64> {
                let ep = node_positions[exit_v];
                if !is_last_comp {
                    ordered_cids[comp_pos + 1..]
                        .iter()
                        .find(|&&ncid| !comp_edges[ncid].is_empty())
                        .and_then(|&ncid| {
                            comp_verts[ncid]
                                .iter()
                                .map(|&nv| ep.dist(node_positions[nv]))
                                .reduce(f64::min)
                        })
                } else {
                    end_hint.map(|eh| ep.dist(eh))
                }
            };
            let [start_pin, end_pin] = work_cols[seg.input_order].pins.map(|pin| {
                pin.map(|p| {
                    if p.dist(node_positions[v]) < p.dist(node_positions[u]) {
                        v
                    } else {
                        u
                    }
                })
            });
            // Equal start and root makes the existing branch walker lay
            // one hidden center run out and sew the satin on the way back.
            let center_walk =
                effective_satin_underlay(&seg.pairs, seg.underlay) == UnderlayMode::CenterWalk;
            let allow_return = center_walk || (start_pin.is_some() && start_pin == end_pin);
            let cost = |(entry, exit): (usize, usize)| {
                let incoming =
                    needle_now.map_or((0, 0, 0.0), |p| step_cost(p.dist(node_positions[entry])));
                let outgoing = out_dist(exit).map_or((0, 0, 0.0), step_cost);
                let retrace = if center_walk && entry != exit {
                    seg.len_mm
                } else {
                    0.0
                };
                (
                    incoming.0 + outgoing.0,
                    incoming.1 + outgoing.1,
                    incoming.2 + outgoing.2 + retrace,
                )
            };
            [(u, u), (v, v), (u, v), (v, u)]
                .into_iter()
                .filter(|&(a, b)| {
                    (a != b || allow_return)
                        && start_pin.is_none_or(|p| p == a)
                        && end_pin.is_none_or(|p| p == b)
                })
                .min_by(|&a, &b| {
                    let (ta, ja, da) = cost(a);
                    let (tb, jb, db) = cost(b);
                    (ta, ja).cmp(&(tb, jb)).then_with(|| da.total_cmp(&db))
                })
                .unwrap()
        } else {
            let v_start = if let Some(cp) = needle_now {
                *cvs.iter()
                    .min_by(|&&a, &&b| {
                        node_positions[a].dist(cp).total_cmp(&node_positions[b].dist(cp))
                    })
                    .unwrap()
            } else {
                *cvs.iter()
                    .min_by(|&&a, &&b| {
                        let odd_a = vert_adj[a].len() % 2 == 1;
                        let odd_b = vert_adj[b].len() % 2 == 1;
                        odd_b
                            .cmp(&odd_a)
                            .then_with(|| node_positions[a].x.total_cmp(&node_positions[b].x))
                            .then_with(|| node_positions[a].y.total_cmp(&node_positions[b].y))
                    })
                    .unwrap()
            };

            let v_root = if cvs.len() == 2 {
                cvs.iter().copied().find(|&v| v != v_start).unwrap_or(v_start)
            } else if is_last_comp && let Some(eh) = end_hint {
                *cvs.iter()
                    .filter(|&&v| cvs.len() <= 1 || v != v_start || node_positions[v].dist(eh) < 0.8)
                    .min_by(|&&a, &&b| node_positions[a].dist(eh).total_cmp(&node_positions[b].dist(eh)))
                    .unwrap_or(&v_start)
            } else {
                let (d_from_start, _) = graph_dijkstra(n_verts, &vert_adj, v_start);
                let next_verts = ordered_cids[comp_pos + 1..]
                    .iter()
                    .find(|&&ncid| !comp_edges[ncid].is_empty())
                    .map(|&ncid| &comp_verts[ncid]);
                // A distant exit keeps the hidden return runs short, but not
                // at the price of a long jump back across finished stitches.
                let score = |v: usize| {
                    let p = node_positions[v];
                    let gap = next_verts
                        .and_then(|vs| vs.iter().map(|&n| p.dist(node_positions[n])).reduce(f64::min))
                        .unwrap_or(0.0);
                    d_from_start[v] + 0.15 * p.x - EXIT_GAP_WEIGHT * gap
                };
                *cvs.iter()
                    .filter(|&&v| cvs.len() <= 1 || v != v_start)
                    .max_by(|&&a, &&b| score(a).total_cmp(&score(b)))
                    .unwrap_or(&v_start)
            };
            (v_start, v_root)
        };

        let (_, tree_parent) = graph_dijkstra(n_verts, &vert_adj, v_root);
        let mut spine = Vec::new();
        let mut walk = Some(v_start);
        while let Some(v) = walk {
            spine.push(v);
            if v == v_root {
                break;
            }
            walk = tree_parent[v].map(|(p, _)| p);
        }
        let on_spine: HashSet<usize> = spine.iter().copied().collect();

        let mut tree_edge_set: HashSet<usize> = HashSet::new();
        let mut tree_children: BTreeMap<usize, Vec<(usize, usize)>> = BTreeMap::new();
        for &v in cvs {
            if v != v_root
                && let Some((p, edge_idx)) = tree_parent[v]
            {
                tree_edge_set.insert(edge_idx);
                tree_children.entry(p).or_default().push((v, edge_idx));
            }
        }

        // Compute post-order visit ranks to attach each non-tree cycle edge to its earliest visited endpoint.
        let mut visit_rank: BTreeMap<usize, usize> = BTreeMap::new();
        fn assign_ranks(
            u: usize,
            tree_children: &BTreeMap<usize, Vec<(usize, usize)>>,
            on_spine: &HashSet<usize>,
            is_spine_walk: bool,
            next_rank: &mut usize,
            visit_rank: &mut BTreeMap<usize, usize>,
        ) {
            if let Some(children) = tree_children.get(&u) {
                for &(c, _) in children {
                    if !is_spine_walk || !on_spine.contains(&c) {
                        assign_ranks(c, tree_children, on_spine, false, next_rank, visit_rank);
                    }
                }
            }
            visit_rank.entry(u).or_insert_with(|| {
                let r = *next_rank;
                *next_rank += 1;
                r
            });
        }
        let mut rank_counter = 0usize;
        for &s_v in &spine {
            assign_ranks(
                s_v,
                &tree_children,
                &on_spine,
                true,
                &mut rank_counter,
                &mut visit_rank,
            );
        }

        let mut attached_self_loops: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        let mut attached_cycles: BTreeMap<usize, Vec<(usize, usize)>> = BTreeMap::new();
        for &ei in ces {
            if tree_edge_set.contains(&ei) {
                continue;
            }
            let u = segments[ei].u_node;
            let v = segments[ei].v_node;
            if u == v {
                attached_self_loops.entry(u).or_default().push(ei);
            } else {
                let ru = visit_rank.get(&u).copied().unwrap_or(usize::MAX);
                let rv = visit_rank.get(&v).copied().unwrap_or(usize::MAX);
                if ru <= rv {
                    attached_cycles.entry(u).or_default().push((ei, v));
                } else {
                    attached_cycles.entry(v).or_default().push((ei, u));
                }
            }
        }

        let emit_segment_moves = |ei: usize, from_v: usize, to_v: usize, underpathed: bool, out: &mut Vec<AttributedMove>| {
            let seg = &segments[ei];
            let reversed = if seg.u_node == seg.v_node {
                false
            } else {
                from_v == seg.v_node && to_v == seg.u_node
            };
            let mut local = Vec::new();
            if let Some(prev) = last_move_pt(out) {
                local.push(EmittedMove::Stitch(prev));
            }
            let prefix_len = local.len();
            sew_satin_segment(
                &seg.pairs,
                reversed,
                underpathed,
                seg.underlay,
                seg.max_stitch_length_mm,
                seg.min_stitch_mm,
                &mut local,
            );
            for mv in local.into_iter().skip(prefix_len) {
                out.push(AttributedMove {
                    owner_idx: seg.owner_idx,
                    mv,
                });
            }
        };

        let emit_underpath_moves = |ei: usize, from_v: usize, to_v: usize, out: &mut Vec<AttributedMove>| {
            let seg = &segments[ei];
            let reversed = if seg.u_node == seg.v_node {
                false
            } else {
                from_v == seg.v_node && to_v == seg.u_node
            };
            let ordered: Vec<SatinPair> = if reversed {
                seg.pairs.iter().rev().copied().collect()
            } else {
                seg.pairs.clone()
            };
            let mut local = Vec::new();
            if let Some(prev) = last_move_pt(out) {
                local.push(EmittedMove::Stitch(prev));
            }
            let prefix_len = local.len();
            let eff_max = (seg.max_stitch_length_mm.clamp(3.0, 12.0) - 0.18).max(2.0);
            emit_satin_underpath(&ordered, seg.min_stitch_mm, eff_max, &mut local);
            for mv in local.into_iter().skip(prefix_len) {
                out.push(AttributedMove {
                    owner_idx: seg.owner_idx,
                    mv,
                });
            }
        };

        struct SatinPlanCtx<'a> {
            segments: &'a [SatinSegment],
            tree_children: &'a BTreeMap<usize, Vec<(usize, usize)>>,
            attached_self_loops: &'a BTreeMap<usize, Vec<usize>>,
            attached_cycles: &'a BTreeMap<usize, Vec<(usize, usize)>>,
            edge_states: &'a mut [EdgeState],
            out_moves: &'a mut Vec<AttributedMove>,
            on_spine: &'a HashSet<usize>,
        }

        fn process_vertex_children(
            u: usize,
            is_spine_vert: bool,
            ctx: &mut SatinPlanCtx<'_>,
            emit_sew: &dyn Fn(usize, usize, usize, bool, &mut Vec<AttributedMove>),
            emit_up: &dyn Fn(usize, usize, usize, &mut Vec<AttributedMove>),
        ) {
            if let Some(loops) = ctx.attached_self_loops.get(&u) {
                for &ei in loops {
                    if ctx.edge_states[ei] == EdgeState::Unvisited {
                        ctx.edge_states[ei] = EdgeState::Done;
                        emit_sew(ei, u, u, false, ctx.out_moves);
                    }
                }
            }

            let children: Vec<(usize, usize)> = ctx
                .tree_children
                .get(&u)
                .map(|list| {
                    list.iter()
                        .copied()
                        .filter(|&(c, _)| !is_spine_vert || !ctx.on_spine.contains(&c))
                        .collect()
                })
                .unwrap_or_default();

            for (child_y, e_tree) in children {
                if ctx.edge_states[e_tree] != EdgeState::Unvisited {
                    continue;
                }
                // Parallel-loop Eulerian check: unvisited non-tree cycle connecting u and child_y directly.
                let parallel_ret = (0..ctx.segments.len()).find(|&ei| {
                    ei != e_tree
                        && ctx.edge_states[ei] == EdgeState::Unvisited
                        && ((ctx.segments[ei].u_node == u && ctx.segments[ei].v_node == child_y)
                            || (ctx.segments[ei].v_node == u
                                && ctx.segments[ei].u_node == child_y))
                });

                if let Some(e_ret) = parallel_ret {
                    ctx.edge_states[e_tree] = EdgeState::Done;
                    ctx.edge_states[e_ret] = EdgeState::Reserved;
                    emit_sew(e_tree, u, child_y, false, ctx.out_moves);
                    process_vertex_children(child_y, false, ctx, emit_sew, emit_up);
                    ctx.edge_states[e_ret] = EdgeState::Done;
                    emit_sew(e_ret, child_y, u, false, ctx.out_moves);
                } else {
                    ctx.edge_states[e_tree] = EdgeState::Reserved;
                    emit_up(e_tree, u, child_y, ctx.out_moves);
                    process_vertex_children(child_y, false, ctx, emit_sew, emit_up);
                    ctx.edge_states[e_tree] = EdgeState::Done;
                    emit_sew(e_tree, child_y, u, true, ctx.out_moves);
                }
            }

            if let Some(cycles) = ctx.attached_cycles.get(&u) {
                for &(e_cyc, z) in cycles {
                    if ctx.edge_states[e_cyc] == EdgeState::Unvisited {
                        ctx.edge_states[e_cyc] = EdgeState::Done;
                        emit_up(e_cyc, u, z, ctx.out_moves);
                        emit_sew(e_cyc, z, u, true, ctx.out_moves);
                    }
                }
            }
        }

        let mut comp_moves: Vec<AttributedMove> = Vec::new();
        let mut plan_ctx = SatinPlanCtx {
            segments: &segments,
            tree_children: &tree_children,
            attached_self_loops: &attached_self_loops,
            attached_cycles: &attached_cycles,
            edge_states: &mut edge_states,
            out_moves: &mut comp_moves,
            on_spine: &on_spine,
        };

        for m in 0..spine.len() {
            let u_m = spine[m];
            process_vertex_children(
                u_m,
                true,
                &mut plan_ctx,
                &emit_segment_moves,
                &emit_underpath_moves,
            );
            if m + 1 < spine.len() {
                let u_next = spine[m + 1];
                if let Some((_, e_spine)) = tree_parent[u_m]
                    && plan_ctx.edge_states[e_spine] == EdgeState::Unvisited
                {
                    plan_ctx.edge_states[e_spine] = EdgeState::Done;
                    emit_segment_moves(e_spine, u_m, u_next, false, plan_ctx.out_moves);
                }
            }
        }

        if let Some((first_pt, jump_owner)) = comp_moves.iter().find_map(|am| match am.mv {
            EmittedMove::Stitch(p) => Some((p, am.owner_idx)),
            _ => None,
        }) {
            if let Some(prev) = last_move_pt(&out_moves) {
                let gap = prev.dist(first_pt);
                if gap > trim_distance_mm {
                    out_moves.push(AttributedMove {
                        owner_idx: jump_owner,
                        mv: EmittedMove::Trim(first_pt),
                    });
                } else if gap > 1.3 {
                    out_moves.push(AttributedMove {
                        owner_idx: jump_owner,
                        mv: EmittedMove::Jump(first_pt),
                    });
                }
            }
            out_moves.extend(comp_moves);
        }
    }

    out_moves
}

#[derive(Copy, Clone)]
struct GraphHeapItem {
    cost: f64,
    node: usize,
}

impl PartialEq for GraphHeapItem {
    fn eq(&self, other: &Self) -> bool {
        self.cost == other.cost && self.node == other.node
    }
}

impl Eq for GraphHeapItem {}

impl PartialOrd for GraphHeapItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for GraphHeapItem {
    fn cmp(&self, other: &Self) -> Ordering {
        other.cost.total_cmp(&self.cost).then_with(|| self.node.cmp(&other.node))
    }
}

fn graph_dijkstra(
    n: usize,
    adj: &[Vec<(usize, usize, f64)>],
    start: usize,
) -> (Vec<f64>, Vec<Option<(usize, usize)>>) {
    let mut dist = vec![f64::INFINITY; n];
    let mut prev = vec![None; n];
    let mut heap = BinaryHeap::new();
    dist[start] = 0.0;
    heap.push(GraphHeapItem {
        cost: 0.0,
        node: start,
    });

    while let Some(GraphHeapItem { cost, node }) = heap.pop() {
        if cost > dist[node] {
            continue;
        }
        for &(next, edge_idx, w) in &adj[node] {
            let next_cost = cost + w;
            if next_cost + 1e-9 < dist[next] {
                dist[next] = next_cost;
                prev[next] = Some((node, edge_idx));
                heap.push(GraphHeapItem {
                    cost: next_cost,
                    node: next,
                });
            }
        }
    }
    (dist, prev)
}

fn emit_split_throw(
    from: Pt,
    to: Pt,
    pair_idx: usize,
    max_stitch_length_mm: f64,
    moves: &mut Vec<EmittedMove>,
) {
    let d = from.dist(to);
    if d <= max_stitch_length_mm {
        return;
    }
    let splits = (d / max_stitch_length_mm).ceil().max(2.0) as usize;
    let seg_len = d / splits as f64;
    let slack = ((max_stitch_length_mm - seg_len) / d).max(0.0);
    let max_shift = (0.45 * slack).min(0.18 / splits as f64);
    let shift = ((pair_idx % 3) as f64 - 1.0) * max_shift;
    for k in 1..splits {
        let t = (k as f64 / splits as f64 + shift).clamp(0.05, 0.95);
        moves.push(EmittedMove::Stitch(from.lerp(to, t)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_rails_regardless_of_rung_position() {
        let r0 = vec![Pt::new(0.0, 0.0), Pt::new(20.0, 0.0)];
        let r1 = vec![Pt::new(0.0, 4.0), Pt::new(20.0, 4.0)];
        let rung_a = vec![Pt::new(5.0, -1.0), Pt::new(5.0, 5.0)];
        let rung_b = vec![Pt::new(15.0, -1.0), Pt::new(15.0, 5.0)];

        // Rungs first, rails last (like Ink/Stitch lettering glyphs).
        let subpaths = vec![rung_a, rung_b, r0, r1];
        let det = detect_rails_and_rungs(&subpaths).unwrap();
        assert_eq!((det.rail_a, det.rail_b), (2, 3));
    }

    #[test]
    fn reverses_opposite_rail_auto_and_splits_wide_satin() {
        let rail_a = vec![Pt::new(0.0, 0.0), Pt::new(10.0, 0.0)];
        let rail_b_rev = vec![Pt::new(10.0, 10.0), Pt::new(0.0, 10.0)];
        let moves = generate_satin_column(
            &[rail_a, rail_b_rev],
            0.4,
            0.1,
            7.0,
            UnderlayMode::None,
            RailReverseMode::Auto,
            0.35,
        )
        .unwrap();

        let stitches: Vec<Pt> = moves
            .into_iter()
            .filter_map(|m| match m {
                EmittedMove::Stitch(p) => Some(p),
                _ => None,
            })
            .collect();
        assert!(stitches.len() > 40);
        // Verify first two stitch points stay on the left (x near 0), not crossing 10mm diagonally.
        assert!(stitches[0].x < 1.0);
        assert!(stitches[1].x < 1.0);
        // Verify max segment length <= 7.0mm due to wide satin auto-splitting.
        for w in stitches.windows(2) {
            assert!(
                w[0].dist(w[1]) <= 7.1,
                "stitch exceeded max length: {}",
                w[0].dist(w[1])
            );
        }
    }

    #[test]
    fn generates_closed_ring_satin_without_twist() {
        let outer = vec![
            Pt::new(0.0, 0.0),
            Pt::new(20.0, 0.0),
            Pt::new(20.0, 20.0),
            Pt::new(0.0, 20.0),
            Pt::new(0.0, 0.0),
        ];
        // Opposite winding on inner square to verify winding alignment.
        let inner = vec![
            Pt::new(3.0, 3.0),
            Pt::new(3.0, 17.0),
            Pt::new(17.0, 17.0),
            Pt::new(17.0, 3.0),
            Pt::new(3.0, 3.0),
        ];
        let rung = vec![Pt::new(10.0, -1.0), Pt::new(10.0, 4.0)];
        let moves = generate_satin_column(
            &[outer, inner, rung],
            0.5,
            0.1,
            7.0,
            UnderlayMode::None,
            RailReverseMode::Auto,
            0.35,
        )
        .unwrap();
        let stitches: Vec<Pt> = moves
            .into_iter()
            .filter_map(|m| match m {
                EmittedMove::Stitch(p) => Some(p),
                _ => None,
            })
            .collect();
        for w in stitches.windows(2) {
            assert!(w[0].dist(w[1]) <= 7.0, "ring stitch jumped across ring: {}", w[0].dist(w[1]));
        }
    }

    fn make_bar_satin(owner_idx: usize, p0: Pt, p1: Pt, w: f64) -> PreparedSatin {
        let dir = p1.sub(p0).normalized_or(Pt::new(1.0, 0.0));
        let n = Pt::new(-dir.y, dir.x).scale(w * 0.5);
        prepare_satin_column(&SatinColumnInput {
            owner_idx,
            subpaths: vec![
                vec![p0.add(n), p1.add(n)],
                vec![p0.sub(n), p1.sub(n)],
            ],
            zigzag_spacing_mm: 0.45,
            pull_comp_mm: 0.1,
            max_stitch_length_mm: 7.0,
            underlay: UnderlayMode::Auto,
            reverse_rails: RailReverseMode::Auto,
            min_stitch_mm: 0.35,
        })
        .unwrap()
    }

    #[test]
    fn center_walk_routes_all_four_ways_and_staggers_the_return() {
        let ends = [Pt::new(0.0, 0.0), Pt::new(16.0, 0.0)];
        let mut col = make_bar_satin(0, ends[0], ends[1], 1.6);
        let route = |c: &PreparedSatin, start, end| {
            auto_route_satin_columns(std::slice::from_ref(c), start, end, 3.0, true)
                .into_iter()
                .map(|m| match m.mv {
                    EmittedMove::Stitch(p) => p,
                    _ => panic!("unexpected travel within a single column"),
                })
                .collect::<Vec<_>>()
        };
        let default = route(&col, None, None);
        assert_eq!(default[0].x, 0.0);
        assert_eq!(default.last().unwrap().x, 0.0);
        for a in 0..2 {
            for b in 0..2 {
                col.pins = [None; 2];
                let automatic = route(&col, Some(ends[a]), Some(ends[b]));
                col.pins = [Some(ends[a]), Some(ends[b])];
                let pinned = route(&col, Some(ends[1 - a]), Some(ends[1 - b]));
                assert_eq!(automatic, pinned);
                assert_eq!(pinned[0].x, ends[a].x);
                assert_eq!(pinned.last().unwrap().x, ends[b].x);
                let first_top = pinned.iter().position(|p| p.y.abs() > 0.5).unwrap();
                assert_eq!(pinned[first_top].x, ends[1 - b].x);
                let walk = &pinned[..first_top];
                for (i, p) in walk.iter().enumerate() {
                    assert!(walk[..i].iter().all(|q| p.dist(*q) > 0.1));
                }
                if a == b {
                    assert!(
                        walk.windows(2)
                            .all(|w| (w[1].x - w[0].x) * (ends[1 - a].x - ends[a].x) > 0.0)
                    );
                } else {
                    assert!(pinned.len() > default.len());
                }
            }
        }
    }

    #[test]
    fn connected_columns_are_not_bridged_across_an_open_gap() {
        // Like a script r: the upstroke runs 0.4 mm beside the stem and the
        // two only meet at the top.
        let columns = [
            make_bar_satin(0, Pt::new(-6.0, 0.0), Pt::new(-1.6, 3.0), 1.2),
            make_bar_satin(1, Pt::new(-1.6, 3.0), Pt::new(-1.6, 10.0), 1.2),
            make_bar_satin(2, Pt::new(-1.6, 10.0), Pt::new(0.0, 10.0), 1.2),
            make_bar_satin(3, Pt::new(0.0, 10.0), Pt::new(0.0, 0.0), 1.2),
        ];
        let points: Vec<Pt> = auto_route_satin_columns(&columns, None, None, 2.0, true)
            .iter()
            .map(|m| match m.mv {
                EmittedMove::Stitch(p) | EmittedMove::Jump(p) | EmittedMove::Trim(p) => p,
            })
            .collect();
        let bridge = points.windows(2).find(|w| {
            let (l, r) = if w[0].x < w[1].x { (w[0], w[1]) } else { (w[1], w[0]) };
            l.x < -0.9 && r.x > -0.7 && l.y.max(r.y) < 8.5
        });
        assert!(bridge.is_none(), "{bridge:?}");
    }

    #[test]
    fn branched_shape_exits_beside_the_next_shape() {
        // A tall T whose far tip points away from the next column.
        let columns = [
            make_bar_satin(0, Pt::new(0.0, 0.0), Pt::new(0.0, 30.0), 1.2),
            make_bar_satin(1, Pt::new(0.0, 0.0), Pt::new(-8.0, 0.0), 1.2),
            make_bar_satin(2, Pt::new(0.0, 0.0), Pt::new(8.0, 0.0), 1.2),
            make_bar_satin(3, Pt::new(12.0, -4.0), Pt::new(20.0, -4.0), 1.2),
        ];
        let moves =
            auto_route_satin_columns(&columns, Some(Pt::new(-9.0, 0.0)), None, 2.0, true);
        let at = |m: &AttributedMove| match m.mv {
            EmittedMove::Stitch(p) | EmittedMove::Jump(p) | EmittedMove::Trim(p) => p,
        };
        let travel: Vec<f64> = moves
            .windows(2)
            .filter(|w| !matches!(w[1].mv, EmittedMove::Stitch(_)))
            .map(|w| at(&w[0]).dist(at(&w[1])))
            .collect();
        assert_eq!(travel.len(), 1, "{travel:?}");
        assert!(travel[0] < 8.0, "{travel:?}");
    }

    #[test]
    fn auto_routes_touching_h_and_x_satin_columns_without_jumps_or_trims() {
        // 3 touching columns forming an 'H' (two T-junctions).
        let h_cols = vec![
            make_bar_satin(0, Pt::new(0.0, 0.0), Pt::new(0.0, 14.0), 1.8),
            make_bar_satin(1, Pt::new(8.0, 0.0), Pt::new(8.0, 14.0), 1.8),
            make_bar_satin(2, Pt::new(0.0, 7.0), Pt::new(8.0, 7.0), 1.6),
        ];
        let h_moves = auto_route_satin_columns(&h_cols, None, None, 3.0, false);
        let h_stitches: Vec<Pt> = h_moves
            .iter()
            .map(|am| match am.mv {
                EmittedMove::Stitch(p) => p,
                other => panic!("unexpected jump/trim in touching H satin: {:?}", other),
            })
            .collect();
        assert!(h_stitches.len() > 80);
        for w in h_stitches.windows(2) {
            assert!(
                w[0].dist(w[1]) <= 7.0,
                "H stitch exceeded 7.0mm: {}",
                w[0].dist(w[1])
            );
        }

        // 2 crossing columns forming an 'X' (one X-crossing).
        let x_cols = vec![
            make_bar_satin(0, Pt::new(0.0, 0.0), Pt::new(12.0, 12.0), 1.6),
            make_bar_satin(1, Pt::new(0.0, 12.0), Pt::new(12.0, 0.0), 1.6),
        ];
        let x_moves = auto_route_satin_columns(&x_cols, None, None, 3.0, false);
        let x_stitches: Vec<Pt> = x_moves
            .iter()
            .map(|am| match am.mv {
                EmittedMove::Stitch(p) => p,
                other => panic!("unexpected jump/trim in crossing X satin: {:?}", other),
            })
            .collect();
        assert!(x_stitches.len() > 60);
        for w in x_stitches.windows(2) {
            assert!(
                w[0].dist(w[1]) <= 7.0,
                "X stitch exceeded 7.0mm: {}",
                w[0].dist(w[1])
            );
        }

        // Disconnected parallel 8mm satin columns 20mm apart in one batch:
        // must emit at least one Trim between them and never bridge the trim gap
        // with a throwback stitch.
        let disc_cols = vec![
            make_bar_satin(0, Pt::new(0.0, 0.0), Pt::new(8.0, 0.0), 1.6),
            make_bar_satin(1, Pt::new(20.0, 0.0), Pt::new(28.0, 0.0), 1.6),
        ];
        let disc_moves = auto_route_satin_columns(&disc_cols, None, None, 3.0, false);
        let trim_count = disc_moves
            .iter()
            .filter(|am| matches!(am.mv, EmittedMove::Trim(_)))
            .count();
        assert!(
            trim_count >= 1,
            "expected at least one Trim between disconnected columns, got {trim_count}"
        );
        for w in disc_moves.windows(2) {
            match (w[0].mv, w[1].mv) {
                (EmittedMove::Stitch(a), EmittedMove::Stitch(b)) => {
                    assert!(
                        a.dist(b) <= 7.0,
                        "disconnected stitch step exceeded 7.0mm: {} ({a:?} -> {b:?})",
                        a.dist(b)
                    );
                }
                (EmittedMove::Trim(t) | EmittedMove::Jump(t), EmittedMove::Stitch(b)) => {
                    assert!(
                        t.dist(b) <= 7.0,
                        "post-trim stitch threw away from trim landing: {} ({t:?} -> {b:?})",
                        t.dist(b)
                    );
                }
                _ => {}
            }
        }
    }
}
