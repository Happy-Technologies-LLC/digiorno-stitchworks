use crate::svg::{
    EmittedMove, FillRule, Pt, UnderlayMode, dedupe_consecutive, point_in_fill, running,
    segment_inside_fill, signed_area,
};
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashSet};

/// Subsequent opaque tatami fill polygon used for automatic overlap knockout.
#[derive(Debug, Clone)]
pub(crate) struct CoverMask {
    pub rings: Vec<Vec<Pt>>,
    pub fill_rule: FillRule,
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn generate_tatami(
    subpaths: &[Vec<Pt>],
    fill_rule: FillRule,
    angle_deg: f64,
    row_spacing_mm: f64,
    stitch_length_mm: f64,
    pull_comp_mm: f64,
    underlay: UnderlayMode,
    min_stitch_mm: f64,
    trim_distance_mm: f64,
    underpath: bool,
    start_hint: Option<Pt>,
    end_hint: Option<Pt>,
    pin_start: bool,
) -> Vec<EmittedMove> {
    generate_tatami_with_covers(
        subpaths,
        fill_rule,
        angle_deg,
        row_spacing_mm,
        stitch_length_mm,
        pull_comp_mm,
        underlay,
        min_stitch_mm,
        trim_distance_mm,
        underpath,
        start_hint,
        end_hint,
        pin_start,
        &[],
        0.0,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn generate_tatami_with_covers(
    subpaths: &[Vec<Pt>],
    fill_rule: FillRule,
    angle_deg: f64,
    row_spacing_mm: f64,
    stitch_length_mm: f64,
    pull_comp_mm: f64,
    underlay: UnderlayMode,
    min_stitch_mm: f64,
    trim_distance_mm: f64,
    underpath: bool,
    start_hint: Option<Pt>,
    end_hint: Option<Pt>,
    pin_start: bool,
    covers: &[CoverMask],
    overlap_margin_mm: f64,
) -> Vec<EmittedMove> {
    let clean_rings = normalize_rings(subpaths);
    if clean_rings.is_empty() {
        return Vec::new();
    }

    let angle_rad = angle_deg.to_radians();
    let mut rot_rings: Vec<Vec<Pt>> = clean_rings
        .iter()
        .map(|ring| ring.iter().map(|p| p.rot_rad(-angle_rad)).collect())
        .collect();
    let rot_covers: Vec<CoverMask> = covers
        .iter()
        .filter_map(|c| {
            let rings: Vec<Vec<Pt>> = normalize_rings(&c.rings)
                .into_iter()
                .map(|r| r.into_iter().map(|p| p.rot_rad(-angle_rad)).collect())
                .collect();
            (!rings.is_empty()).then_some(CoverMask {
                rings,
                fill_rule: c.fill_rule,
            })
        })
        .collect();
    let margin = overlap_margin_mm.clamp(0.0, 2.0);
    let rot_start_hint = start_hint.map(|p| p.rot_rad(-angle_rad));
    let rot_end_hint = end_hint.map(|p| p.rot_rad(-angle_rad));

    // Place the requested boundary point in the travel graph. This also
    // starts contour underlay on the requested ring of a compound fill.
    if pin_start && let Some(target) = rot_start_hint {
        let mut best = (f64::INFINITY, 0, 0, target);
        for (r, ring) in rot_rings.iter().enumerate() {
            for i in 0..ring.len() {
                let (d, p, _) =
                    super::closest_point_on_segment(target, ring[i], ring[(i + 1) % ring.len()]);
                if d < best.0 {
                    best = (d, r, i, p);
                }
            }
        }
        let (_, r, i, point) = best;
        rot_rings.swap(0, r);
        let ring = &mut rot_rings[0];
        if ring[i].dist(point) > 0.05 && ring[(i + 1) % ring.len()].dist(point) > 0.05 {
            ring.insert(i + 1, point);
        }
    }

    let mut moves = Vec::new();

    emit_tatami_underlay(
        &rot_rings,
        fill_rule,
        underlay,
        min_stitch_mm,
        trim_distance_mm,
        underpath,
        rot_start_hint,
        pin_start,
        &rot_covers,
        margin,
        &mut moves,
    );

    let last_underlay = moves.iter().rev().find_map(|m| match m {
        EmittedMove::Stitch(p) => Some(*p),
        _ => None,
    });
    let top_start_hint = last_underlay.or(rot_start_hint);

    let top_moves = generate_tatami_pass(
        &rot_rings,
        fill_rule,
        row_spacing_mm.clamp(0.18, 3.0),
        stitch_length_mm.clamp(1.0, 6.8),
        pull_comp_mm.clamp(0.0, 1.0),
        min_stitch_mm.clamp(0.15, 1.0),
        trim_distance_mm,
        underpath,
        top_start_hint,
        rot_end_hint,
        pin_start && last_underlay.is_none(),
        &rot_covers,
        margin,
    );
    if !moves.is_empty()
        && let Some(first_top) = top_moves.iter().find_map(|m| match m {
            EmittedMove::Stitch(p) | EmittedMove::Jump(p) | EmittedMove::Trim(p) => Some(*p),
        })
        && let Some(last_u) = last_underlay
        && last_u.dist(first_top) > trim_distance_mm.max(6.0)
    {
        moves.push(EmittedMove::Trim(first_top));
    }
    moves.extend(top_moves);

    // Rotate all moves back into page mm coordinates.
    moves
        .into_iter()
        .map(|mv| match mv {
            EmittedMove::Stitch(p) => EmittedMove::Stitch(p.rot_rad(angle_rad)),
            EmittedMove::Jump(p) => EmittedMove::Jump(p.rot_rad(angle_rad)),
            EmittedMove::Trim(p) => EmittedMove::Trim(p.rot_rad(angle_rad)),
        })
        .collect()
}

fn normalize_rings(subpaths: &[Vec<Pt>]) -> Vec<Vec<Pt>> {
    let mut rings = Vec::new();
    for sp in subpaths {
        let mut ring = dedupe_consecutive(sp.clone(), 1e-4);
        if ring.len() >= 2 && ring.first().unwrap().dist(*ring.last().unwrap()) <= 0.15 {
            ring.pop();
        }
        if ring.len() >= 3 && signed_area(&ring).abs() >= 0.05 {
            rings.push(ring);
        }
    }
    rings
}

#[allow(clippy::too_many_arguments)]
fn emit_tatami_underlay(
    rot_rings: &[Vec<Pt>],
    fill_rule: FillRule,
    underlay: UnderlayMode,
    min_stitch_mm: f64,
    trim_distance_mm: f64,
    underpath: bool,
    rot_start_hint: Option<Pt>,
    pin_start: bool,
    rot_covers: &[CoverMask],
    overlap_margin_mm: f64,
    moves: &mut Vec<EmittedMove>,
) {
    let total_area: f64 = rot_rings.iter().map(|r| signed_area(r).abs()).sum();
    let (do_contour, do_cross) = match underlay {
        UnderlayMode::None => (false, false),
        UnderlayMode::Contour | UnderlayMode::CenterWalk => (true, false),
        UnderlayMode::TatamiCross => (false, true),
        UnderlayMode::Zigzag | UnderlayMode::ContourAndZigzag => (true, true),
        UnderlayMode::Auto => {
            if total_area >= 16.0 {
                (true, true)
            } else if total_area >= 3.0 {
                (true, false)
            } else {
                (false, false)
            }
        }
    };

    let mut last_pt: Option<Pt> = None;
    if do_contour {
        for ring in rot_rings {
            let inset_ring = inset_ring_for_underlay(ring, rot_rings, fill_rule, 0.45);
            let mut closed = inset_ring.clone();
            if let Some(&first) = closed.first() {
                closed.push(first);
            }
            let mut sampled =
                running::resample_polyline_with_corners(&closed, true, 2.4, min_stitch_mm);
            if sampled.len() >= 3 {
                if underpath && let Some(ref_pt) = last_pt.or(rot_start_hint) {
                    let open_len = if sampled.len() >= 3
                        && sampled.first().unwrap().dist(*sampled.last().unwrap()) <= 1e-4
                    {
                        sampled.len() - 1
                    } else {
                        sampled.len()
                    };
                    if open_len >= 2
                        && let Some((best_i, _)) = (0..open_len)
                            .map(|i| (i, sampled[i].dist(ref_pt)))
                            .min_by(|a, b| a.1.total_cmp(&b.1))
                        && best_i > 0
                    {
                        let mut rotated = Vec::with_capacity(open_len + 1);
                        rotated.extend_from_slice(&sampled[best_i..open_len]);
                        rotated.extend_from_slice(&sampled[..best_i]);
                        rotated.push(rotated[0]);
                        sampled = rotated;
                    }
                }
                if let Some(prev) = last_pt
                    && prev.dist(sampled[0]) > trim_distance_mm
                {
                    moves.push(EmittedMove::Trim(sampled[0]));
                }
                for &p in &sampled {
                    if !rot_covers.is_empty() && point_deep_inside_covers(p, rot_covers, overlap_margin_mm) {
                        continue;
                    }
                    moves.push(EmittedMove::Stitch(p));
                }
                last_pt = sampled.last().copied();
            }
        }
    }

    if do_cross {
        let cross_rot: Vec<Vec<Pt>> = rot_rings
            .iter()
            .map(|r| r.iter().map(|p| Pt::new(p.y, -p.x)).collect())
            .collect();
        let cross_covers: Vec<CoverMask> = rot_covers
            .iter()
            .map(|c| CoverMask {
                rings: c
                    .rings
                    .iter()
                    .map(|r| r.iter().map(|p| Pt::new(p.y, -p.x)).collect())
                    .collect(),
                fill_rule: c.fill_rule,
            })
            .collect();
        let cross_start_hint = last_pt.or(rot_start_hint).map(|p| Pt::new(p.y, -p.x));
        let cross_moves = generate_tatami_pass(
            &cross_rot,
            fill_rule,
            2.6,
            4.2,
            0.0,
            min_stitch_mm,
            trim_distance_mm,
            underpath,
            cross_start_hint,
            None,
            pin_start && last_pt.is_none(),
            &cross_covers,
            overlap_margin_mm,
        );
        if !moves.is_empty()
            && let Some(first_pt) = cross_moves.iter().find_map(|m| match m {
                EmittedMove::Stitch(p) | EmittedMove::Jump(p) | EmittedMove::Trim(p) => {
                    Some(Pt::new(-p.y, p.x))
                }
            })
            && let Some(last_u) = moves.iter().rev().find_map(|m| match m {
                EmittedMove::Stitch(p) => Some(*p),
                _ => None,
            })
            && last_u.dist(first_pt) > trim_distance_mm.max(6.0)
        {
            moves.push(EmittedMove::Trim(first_pt));
        }
        for mv in cross_moves {
            moves.push(match mv {
                EmittedMove::Stitch(p) => EmittedMove::Stitch(Pt::new(-p.y, p.x)),
                EmittedMove::Jump(p) => EmittedMove::Jump(Pt::new(-p.y, p.x)),
                EmittedMove::Trim(p) => EmittedMove::Trim(Pt::new(-p.y, p.x)),
            });
        }
    }
}

fn inset_ring_for_underlay(
    ring: &[Pt],
    all_rings: &[Vec<Pt>],
    fill_rule: FillRule,
    offset_mm: f64,
) -> Vec<Pt> {
    let n = ring.len();
    if n < 3 {
        return ring.to_vec();
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let prev = ring[(i + n - 1) % n];
        let curr = ring[i];
        let next = ring[(i + 1) % n];
        let e1 = curr.sub(prev).normalized_or(Pt::new(1.0, 0.0));
        let e2 = next.sub(curr).normalized_or(Pt::new(1.0, 0.0));
        let tangent = e1.add(e2).normalized_or(e1);
        let n_left = Pt::new(-tangent.y, tangent.x);

        let cand_a = curr.add(n_left.scale(offset_mm));
        let cand_b = curr.sub(n_left.scale(offset_mm));

        let in_a = point_in_fill(cand_a, all_rings, fill_rule);
        let in_b = point_in_fill(cand_b, all_rings, fill_rule);
        let chosen = match (in_a, in_b) {
            (true, false) => cand_a,
            (false, true) => cand_b,
            _ => curr,
        };
        out.push(chosen);
    }
    out
}

#[derive(Debug, Clone, Copy)]
struct BoundaryHit {
    x_raw: f64,
    ring_idx: usize,
    edge_idx: usize,
    edge_t: f64,
    winding: i32,
}

#[derive(Debug, Clone, Copy)]
struct ScanSegment {
    x_l: f64,
    x_r: f64,
    hit_l: BoundaryHit,
    hit_r: BoundaryHit,
}

#[derive(Debug, Clone)]
struct TatamiRowEntry {
    row_index: usize,
    y: f64,
    seg: ScanSegment,
}

#[derive(Debug, Clone)]
struct TatamiSection {
    rows: Vec<TatamiRowEntry>,
    tl_node: usize,
    tr_node: usize,
    bl_node: usize,
    br_node: usize,
}

#[allow(clippy::too_many_arguments)]
fn generate_tatami_pass(
    rings: &[Vec<Pt>],
    fill_rule: FillRule,
    row_spacing_mm: f64,
    stitch_length_mm: f64,
    pull_comp_mm: f64,
    min_stitch_mm: f64,
    trim_distance_mm: f64,
    underpath: bool,
    start_hint: Option<Pt>,
    end_hint: Option<Pt>,
    pin_start: bool,
    covers: &[CoverMask],
    overlap_margin_mm: f64,
) -> Vec<EmittedMove> {
    let mut y_min = f64::INFINITY;
    let mut y_max = f64::NEG_INFINITY;
    for ring in rings {
        for p in ring {
            y_min = y_min.min(p.y);
            y_max = y_max.max(p.y);
        }
    }
    if !y_min.is_finite() || y_max - y_min < 0.2 {
        return Vec::new();
    }

    let mut scanline_rows: Vec<(usize, f64, Vec<ScanSegment>)> = Vec::new();
    let mut y = y_min + 0.5 * row_spacing_mm;
    let mut row_idx = 0usize;
    while y < y_max - 0.1 * row_spacing_mm {
        let mut segs = slice_rings_at_y(rings, y, fill_rule, pull_comp_mm);
        if !covers.is_empty() && !segs.is_empty() {
            segs = subtract_cover_masks_at_y(segs, y, covers, overlap_margin_mm);
        }
        if !segs.is_empty() {
            scanline_rows.push((row_idx, y, segs));
        }
        y += row_spacing_mm;
        row_idx += 1;
    }

    if scanline_rows.is_empty() {
        return Vec::new();
    }

    let mut sections = build_monotone_sections(&scanline_rows);
    if sections.is_empty() {
        return Vec::new();
    }

    let graph = build_solid_travel_graph(rings, fill_rule, &mut sections);

    if !underpath {
        let mut sewn = vec![false; sections.len()];
        let mut moves: Vec<EmittedMove> = Vec::new();

        let first_sec = 0usize;
        let mut cur_node = sew_section(
            &sections[first_sec],
            Corner::TopLeft,
            stitch_length_mm,
            min_stitch_mm,
            &mut moves,
        );
        sewn[first_sec] = true;
        let mut remaining = sections.len() - 1;

        while remaining > 0 {
            let dists = dijkstra(&graph, cur_node, None, None);
            let mut best: Option<(f64, usize, Corner)> = None;

            for (sec_idx, sec) in sections.iter().enumerate() {
                if sewn[sec_idx] {
                    continue;
                }
                for corner in Corner::ALL {
                    let node_id = corner.node_of(sec);
                    let d = dists.dist[node_id];
                    if best.is_none_or(|(best_d, _, _)| d < best_d) {
                        best = Some((d, sec_idx, corner));
                    }
                }
            }

            let Some((_, next_sec, entry_corner)) = best else {
                break;
            };

            let target_node = entry_corner.node_of(&sections[next_sec]);
            let path_nodes = reconstruct_path(&dists.prev, cur_node, target_node);
            let euclid_len: f64 = path_nodes
                .windows(2)
                .map(|w| graph.coords[w[0]].dist(graph.coords[w[1]]))
                .sum();
            if dists.dist[target_node].is_finite() && euclid_len <= 180.0 {
                if path_nodes.len() >= 2 {
                    emit_graph_travel(&graph.coords, &path_nodes, 2.2, min_stitch_mm, &mut moves);
                }
            } else {
                let entry_pt = entry_corner.stitch_pt_of(&sections[next_sec]);
                let cur_pt = moves
                    .iter()
                    .rev()
                    .find_map(|m| match m {
                        EmittedMove::Stitch(p) => Some(*p),
                        _ => None,
                    })
                    .unwrap_or(entry_pt);
                if cur_pt.dist(entry_pt) > trim_distance_mm {
                    moves.push(EmittedMove::Trim(entry_pt));
                }
            }

            cur_node = sew_section(
                &sections[next_sec],
                entry_corner,
                stitch_length_mm,
                min_stitch_mm,
                &mut moves,
            );
            sewn[next_sec] = true;
            remaining -= 1;
        }

        return moves;
    }

    let mut moves = route_sections_tree_underpath(
        &sections,
        &graph,
        stitch_length_mm,
        min_stitch_mm,
        trim_distance_mm,
        start_hint,
        end_hint,
    );

    // When there is no contour underlay, reach the first row through
    // unsewn fabric. Never join a pin across a hole or a disconnected island.
    if pin_start
        && let Some(target) = start_hint
        && let Some(EmittedMove::Stitch(first)) = moves.first()
        && let Some(goal) = graph.coords.iter().position(|p| p.dist(*first) < 1e-4)
    {
        let paths = dijkstra(&graph, goal, None, None);
        let entry = (0..graph.coords.len())
            .filter(|&i| graph.node_owner[i].is_none() && paths.dist[i].is_finite())
            .min_by(|&a, &b| {
                graph.coords[a]
                    .dist(target)
                    .total_cmp(&graph.coords[b].dist(target))
            });
        if let Some(entry) = entry {
            let mut nodes = reconstruct_path(&paths.prev, goal, entry);
            nodes.reverse();
            let mut lead = vec![EmittedMove::Stitch(graph.coords[entry])];
            emit_graph_travel(&graph.coords, &nodes, 2.2, min_stitch_mm, &mut lead);
            lead.append(&mut moves);
            return lead;
        }
    }
    moves
}

fn slice_rings_at_y(
    rings: &[Vec<Pt>],
    y: f64,
    fill_rule: FillRule,
    pull_comp_mm: f64,
) -> Vec<ScanSegment> {
    let mut hits: Vec<BoundaryHit> = Vec::new();
    for (ring_idx, ring) in rings.iter().enumerate() {
        let n = ring.len();
        for edge_idx in 0..n {
            let a = ring[edge_idx];
            let b = ring[(edge_idx + 1) % n];
            let (y_lo, y_hi) = if a.y <= b.y { (a.y, b.y) } else { (b.y, a.y) };
            if (b.y - a.y).abs() < 1e-10 || y < y_lo || y >= y_hi {
                continue;
            }
            let t = ((y - a.y) / (b.y - a.y)).clamp(0.0, 1.0);
            let x = a.x + t * (b.x - a.x);
            let winding = if b.y > a.y { 1 } else { -1 };
            hits.push(BoundaryHit {
                x_raw: x,
                ring_idx,
                edge_idx,
                edge_t: t,
                winding,
            });
        }
    }

    hits.sort_by(|a, b| a.x_raw.total_cmp(&b.x_raw));

    let mut raw_segs: Vec<ScanSegment> = Vec::new();
    match fill_rule {
        FillRule::EvenOdd => {
            for pair in hits.chunks_exact(2) {
                if pair[1].x_raw - pair[0].x_raw >= 0.25 {
                    raw_segs.push(ScanSegment {
                        x_l: pair[0].x_raw,
                        x_r: pair[1].x_raw,
                        hit_l: pair[0],
                        hit_r: pair[1],
                    });
                }
            }
        }
        FillRule::NonZero => {
            let mut wind = 0i32;
            let mut enter_hit: Option<BoundaryHit> = None;
            for hit in hits {
                let prev_wind = wind;
                wind += hit.winding;
                if prev_wind == 0 && wind != 0 {
                    enter_hit = Some(hit);
                } else if prev_wind != 0 && wind == 0 {
                    if let Some(start) = enter_hit.take()
                        && hit.x_raw - start.x_raw >= 0.25
                    {
                        raw_segs.push(ScanSegment {
                            x_l: start.x_raw,
                            x_r: hit.x_raw,
                            hit_l: start,
                            hit_r: hit,
                        });
                    }
                }
            }
        }
    }

    // Merge touching segments separated by < 0.05 mm.
    let mut merged: Vec<ScanSegment> = Vec::with_capacity(raw_segs.len());
    for seg in raw_segs {
        if let Some(prev) = merged.last_mut()
            && seg.x_l - prev.x_r < 0.05
        {
            prev.x_r = seg.x_r;
            prev.hit_r = seg.hit_r;
        } else {
            merged.push(seg);
        }
    }

    // Apply directional pull compensation while keeping at least 0.25 mm clearance across holes.
    if pull_comp_mm > 1e-4 && !merged.is_empty() {
        let len = merged.len();
        for i in 0..len {
            let max_left = if i == 0 {
                pull_comp_mm
            } else {
                let gap = merged[i].x_l - merged[i - 1].x_r;
                ((gap - 0.25) * 0.5).clamp(0.0, pull_comp_mm)
            };
            let max_right = if i + 1 == len {
                pull_comp_mm
            } else {
                let gap = merged[i + 1].x_l - merged[i].x_r;
                ((gap - 0.25) * 0.5).clamp(0.0, pull_comp_mm)
            };
            merged[i].x_l -= max_left;
            merged[i].x_r += max_right;
        }
    }

    merged
}

fn point_deep_inside_covers(p: Pt, covers: &[CoverMask], margin_mm: f64) -> bool {
    let m = margin_mm.max(0.05);
    covers.iter().any(|c| {
        point_in_fill(p, &c.rings, c.fill_rule)
            && point_in_fill(Pt::new(p.x - m, p.y), &c.rings, c.fill_rule)
            && point_in_fill(Pt::new(p.x + m, p.y), &c.rings, c.fill_rule)
            && point_in_fill(Pt::new(p.x, p.y - m), &c.rings, c.fill_rule)
            && point_in_fill(Pt::new(p.x, p.y + m), &c.rings, c.fill_rule)
    })
}

fn slice_raw_intervals(rings: &[Vec<Pt>], y: f64, fill_rule: FillRule) -> Vec<(f64, f64)> {
    slice_rings_at_y(rings, y, fill_rule, 0.0)
        .into_iter()
        .map(|s| (s.x_l, s.x_r))
        .collect()
}

fn intersect_intervals(a: &[(f64, f64)], b: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    for &(al, ar) in a {
        for &(bl, br) in b {
            let l = al.max(bl);
            let r = ar.min(br);
            if r - l > 0.05 {
                out.push((l, r));
            }
        }
    }
    out
}

/// Subtract subsequent opaque tatami fills from `segs`, eroded inward by `margin_mm`
/// in both X and Y so upper layers cleanly overlap the knockout boundary without fabric gaps.
fn subtract_cover_masks_at_y(
    mut segs: Vec<ScanSegment>,
    y: f64,
    covers: &[CoverMask],
    margin_mm: f64,
) -> Vec<ScanSegment> {
    let mut cut_intervals: Vec<(f64, f64)> = Vec::new();
    for cover in covers {
        let mid = slice_raw_intervals(&cover.rings, y, cover.fill_rule);
        if mid.is_empty() {
            continue;
        }
        let eroded_y = if margin_mm > 1e-4 {
            let lo = slice_raw_intervals(&cover.rings, y - margin_mm, cover.fill_rule);
            let hi = slice_raw_intervals(&cover.rings, y + margin_mm, cover.fill_rule);
            intersect_intervals(&intersect_intervals(&mid, &lo), &hi)
        } else {
            mid
        };
        for (l, r) in eroded_y {
            let cl = l + margin_mm;
            let cr = r - margin_mm;
            if cr - cl > 0.15 {
                cut_intervals.push((cl, cr));
            }
        }
    }
    if cut_intervals.is_empty() {
        return segs;
    }

    for (cl, cr) in cut_intervals {
        let mut next = Vec::with_capacity(segs.len());
        for seg in segs {
            if cr <= seg.x_l + 1e-6 || cl >= seg.x_r - 1e-6 {
                next.push(seg);
                continue;
            }
            if cl - seg.x_l >= 0.30 {
                let mut left = seg;
                left.x_r = cl;
                left.hit_r.x_raw = cl;
                next.push(left);
            }
            if seg.x_r - cr >= 0.30 {
                let mut right = seg;
                right.x_l = cr;
                right.hit_l.x_raw = cr;
                next.push(right);
            }
        }
        segs = next;
        if segs.is_empty() {
            break;
        }
    }
    segs
}

fn build_monotone_sections(rows: &[(usize, f64, Vec<ScanSegment>)]) -> Vec<TatamiSection> {
    let mut finished: Vec<TatamiSection> = Vec::new();
    let mut active: Vec<TatamiSection> = Vec::new();

    for (pos, (row_index, y, segs)) in rows.iter().enumerate() {
        let is_consecutive_row =
            pos > 0 && *row_index == rows[pos - 1].0 + 1;

        if !is_consecutive_row || active.is_empty() {
            finished.extend(active.drain(..));
            for &seg in segs {
                active.push(TatamiSection {
                    rows: vec![TatamiRowEntry {
                        row_index: *row_index,
                        y: *y,
                        seg,
                    }],
                    tl_node: 0,
                    tr_node: 0,
                    bl_node: 0,
                    br_node: 0,
                });
            }
            continue;
        }

        // Compute 1-to-1 X-overlap matches between active sections' last segments and current segs.
        let mut active_matches = vec![Vec::new(); active.len()];
        let mut seg_matches = vec![Vec::new(); segs.len()];

        for (ai, sec) in active.iter().enumerate() {
            let prev_seg = sec.rows.last().unwrap().seg;
            for (si, cur_seg) in segs.iter().enumerate() {
                if prev_seg.x_l <= cur_seg.x_r && cur_seg.x_l <= prev_seg.x_r {
                    active_matches[ai].push(si);
                    seg_matches[si].push(ai);
                }
            }
        }

        let mut next_active: Vec<TatamiSection> = Vec::new();
        let mut consumed_active = vec![false; active.len()];

        for (si, &cur_seg) in segs.iter().enumerate() {
            if seg_matches[si].len() == 1 {
                let ai = seg_matches[si][0];
                if active_matches[ai].len() == 1 && !consumed_active[ai] {
                    consumed_active[ai] = true;
                    let mut sec = active[ai].clone();
                    sec.rows.push(TatamiRowEntry {
                        row_index: *row_index,
                        y: *y,
                        seg: cur_seg,
                    });
                    next_active.push(sec);
                    continue;
                }
            }
            next_active.push(TatamiSection {
                rows: vec![TatamiRowEntry {
                    row_index: *row_index,
                    y: *y,
                    seg: cur_seg,
                }],
                tl_node: 0,
                tr_node: 0,
                bl_node: 0,
                br_node: 0,
            });
        }

        for (ai, sec) in active.drain(..).enumerate() {
            if !consumed_active[ai] {
                finished.push(sec);
            }
        }
        active = next_active;
    }

    finished.extend(active);
    finished
}

struct TravelGraph {
    coords: Vec<Pt>,
    adj: Vec<Vec<(usize, f64)>>,
    node_owner: Vec<Option<usize>>,
}

fn push_graph_node(
    coords: &mut Vec<Pt>,
    node_owner: &mut Vec<Option<usize>>,
    adj: &mut Vec<Vec<(usize, f64)>>,
    pt: Pt,
    owner: Option<usize>,
) -> usize {
    let id = coords.len();
    coords.push(pt);
    node_owner.push(owner);
    adj.push(Vec::new());
    id
}

fn add_undirected_adj(adj: &mut [Vec<(usize, f64)>], u: usize, v: usize, weight: f64) {
    if u != v {
        let w = weight.max(1e-4);
        adj[u].push((v, w));
        adj[v].push((u, w));
    }
}

fn uf_find(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}

fn build_solid_travel_graph(
    rings: &[Vec<Pt>],
    fill_rule: FillRule,
    sections: &mut [TatamiSection],
) -> TravelGraph {
    #[derive(Clone)]
    struct EdgeSample {
        edge_idx: usize,
        t: f64,
        pt: Pt,
        node_id: usize,
    }

    let mut coords: Vec<Pt> = Vec::new();
    let mut node_owner: Vec<Option<usize>> = Vec::new();
    let mut adj: Vec<Vec<(usize, f64)>> = Vec::new();

    let mut ring_samples: Vec<Vec<EdgeSample>> = rings
        .iter()
        .map(|ring| {
            ring.iter()
                .enumerate()
                .map(|(edge_idx, &pt)| {
                    let node_id = push_graph_node(&mut coords, &mut node_owner, &mut adj, pt, None);
                    EdgeSample {
                        edge_idx,
                        t: 0.0,
                        pt,
                        node_id,
                    }
                })
                .collect()
        })
        .collect();

    let mut insert_hit = |hit: BoundaryHit, y: f64| -> usize {
        let ring = &rings[hit.ring_idx];
        let a = ring[hit.edge_idx];
        let b = ring[(hit.edge_idx + 1) % ring.len()];
        let pt = Pt::new(hit.x_raw, y);
        if let Some(existing) = ring_samples[hit.ring_idx].iter().find(|s| s.pt.dist(pt) <= 0.03) {
            return existing.node_id;
        }
        let node_id = push_graph_node(&mut coords, &mut node_owner, &mut adj, pt, None);
        let t = if a.dist_sq(b) > 1e-12 {
            hit.edge_t.clamp(0.0, 1.0)
        } else {
            0.0
        };
        ring_samples[hit.ring_idx].push(EdgeSample {
            edge_idx: hit.edge_idx,
            t,
            pt,
            node_id,
        });
        node_id
    };

    let mut sec_raw_corners: Vec<[usize; 4]> = Vec::with_capacity(sections.len());
    for sec in sections.iter_mut() {
        let first = sec.rows.first().unwrap().clone();
        let last = sec.rows.last().unwrap().clone();
        let tl_raw = insert_hit(first.seg.hit_l, first.y);
        let tr_raw = insert_hit(first.seg.hit_r, first.y);
        let bl_raw = insert_hit(last.seg.hit_l, last.y);
        let br_raw = insert_hit(last.seg.hit_r, last.y);
        sec_raw_corners.push([tl_raw, tr_raw, bl_raw, br_raw]);
    }

    // Raw perimeter ring edges (strictly fallback on pinch necks; heavy weight keeps paths inside fill).
    for mut samples in ring_samples {
        if samples.len() < 2 {
            continue;
        }
        samples.sort_by(|a, b| a.edge_idx.cmp(&b.edge_idx).then_with(|| a.t.total_cmp(&b.t)));
        for k in 0..samples.len() {
            let a = &samples[k];
            let b = &samples[(k + 1) % samples.len()];
            let d = a.pt.dist(b.pt);
            add_undirected_adj(&mut adj, a.node_id, b.node_id, d * 4.0);
        }
    }

    // Build interior inset lattice inside every section + actual sewing corner nodes.
    let mut interior_nodes: Vec<(usize, Option<usize>)> = Vec::new();
    let mut sec_first_int: Vec<[usize; 3]> = Vec::with_capacity(sections.len());
    let mut sec_last_int: Vec<[usize; 3]> = Vec::with_capacity(sections.len());

    for (sec_idx, sec) in sections.iter_mut().enumerate() {
        let first = sec.rows.first().unwrap().clone();
        let last = sec.rows.last().unwrap().clone();
        let tl_node = push_graph_node(
            &mut coords,
            &mut node_owner,
            &mut adj,
            Pt::new(first.seg.x_l, first.y),
            Some(sec_idx),
        );
        let tr_node = push_graph_node(
            &mut coords,
            &mut node_owner,
            &mut adj,
            Pt::new(first.seg.x_r, first.y),
            Some(sec_idx),
        );
        let bl_node = push_graph_node(
            &mut coords,
            &mut node_owner,
            &mut adj,
            Pt::new(last.seg.x_l, last.y),
            Some(sec_idx),
        );
        let br_node = push_graph_node(
            &mut coords,
            &mut node_owner,
            &mut adj,
            Pt::new(last.seg.x_r, last.y),
            Some(sec_idx),
        );
        sec.tl_node = tl_node;
        sec.tr_node = tr_node;
        sec.bl_node = bl_node;
        sec.br_node = br_node;

        let mut sampled_indices = Vec::new();
        let n_rows = sec.rows.len();
        for r_i in (0..n_rows).step_by(3) {
            sampled_indices.push(r_i);
        }
        if *sampled_indices.last().unwrap() != n_rows - 1 {
            sampled_indices.push(n_rows - 1);
        }

        let mut row_triples: Vec<[usize; 3]> = Vec::with_capacity(sampled_indices.len());
        for &r_i in &sampled_indices {
            let row = &sec.rows[r_i];
            let raw_l = row.seg.hit_l.x_raw;
            let raw_r = row.seg.hit_r.x_raw;
            let span = (raw_r - raw_l).max(0.0);
            let inset = 0.45_f64.min(span * 0.28);
            let p_l = Pt::new(raw_l + inset, row.y);
            let p_m = Pt::new(0.5 * (raw_l + raw_r), row.y);
            let p_r = Pt::new(raw_r - inset, row.y);
            let n_l = push_graph_node(&mut coords, &mut node_owner, &mut adj, p_l, Some(sec_idx));
            let n_m = push_graph_node(&mut coords, &mut node_owner, &mut adj, p_m, Some(sec_idx));
            let n_r = push_graph_node(&mut coords, &mut node_owner, &mut adj, p_r, Some(sec_idx));
            add_undirected_adj(&mut adj, n_l, n_m, p_l.dist(p_m) * 1.08);
            add_undirected_adj(&mut adj, n_m, n_r, p_m.dist(p_r) * 1.08);
            interior_nodes.push((n_l, Some(sec_idx)));
            interior_nodes.push((n_m, Some(sec_idx)));
            interior_nodes.push((n_r, Some(sec_idx)));
            row_triples.push([n_l, n_m, n_r]);
        }

        let first_t = row_triples[0];
        let last_t = *row_triples.last().unwrap();
        sec_first_int.push(first_t);
        sec_last_int.push(last_t);

        // Connect sewing corners along horizontal scanline row to interior lattice.
        add_undirected_adj(
            &mut adj,
            tl_node,
            first_t[0],
            coords[tl_node].dist(coords[first_t[0]]) * 1.05,
        );
        add_undirected_adj(
            &mut adj,
            tr_node,
            first_t[2],
            coords[tr_node].dist(coords[first_t[2]]) * 1.05,
        );
        add_undirected_adj(
            &mut adj,
            bl_node,
            last_t[0],
            coords[bl_node].dist(coords[last_t[0]]) * 1.05,
        );
        add_undirected_adj(
            &mut adj,
            br_node,
            last_t[2],
            coords[br_node].dist(coords[last_t[2]]) * 1.05,
        );

        // Connect raw fallback corner nodes to actual sewing corners and raw bridges.
        let [tl_raw, tr_raw, bl_raw, br_raw] = sec_raw_corners[sec_idx];
        add_undirected_adj(
            &mut adj,
            tl_node,
            tl_raw,
            (coords[tl_node].dist(coords[tl_raw]) + 0.05) * 4.0,
        );
        add_undirected_adj(
            &mut adj,
            tr_node,
            tr_raw,
            (coords[tr_node].dist(coords[tr_raw]) + 0.05) * 4.0,
        );
        add_undirected_adj(
            &mut adj,
            bl_node,
            bl_raw,
            (coords[bl_node].dist(coords[bl_raw]) + 0.05) * 4.0,
        );
        add_undirected_adj(
            &mut adj,
            br_node,
            br_raw,
            (coords[br_node].dist(coords[br_raw]) + 0.05) * 4.0,
        );
        add_undirected_adj(
            &mut adj,
            tl_raw,
            tr_raw,
            coords[tl_raw].dist(coords[tr_raw]) * 4.0,
        );
        add_undirected_adj(
            &mut adj,
            bl_raw,
            br_raw,
            coords[bl_raw].dist(coords[br_raw]) * 4.0,
        );

        // Connect consecutive interior triples along the section height.
        for w in row_triples.windows(2) {
            let mut linked_any = false;
            for &u in &w[0] {
                for &v in &w[1] {
                    if segment_inside_fill(coords[u], coords[v], rings, fill_rule) {
                        add_undirected_adj(&mut adj, u, v, coords[u].dist(coords[v]));
                        linked_any = true;
                    }
                }
            }
            if !linked_any {
                let um = w[0][1];
                let vm = w[1][1];
                add_undirected_adj(&mut adj, um, vm, coords[um].dist(coords[vm]) * 1.25);
            }
        }
    }

    // Direct inter-section bridges for consecutive overlapping scanline sections.
    for sec_a_idx in 0..sections.len() {
        let last_a = sections[sec_a_idx].rows.last().unwrap().clone();
        for sec_b_idx in 0..sections.len() {
            if sec_a_idx == sec_b_idx {
                continue;
            }
            let first_b = sections[sec_b_idx].rows.first().unwrap().clone();
            if last_a.row_index + 1 != first_b.row_index {
                continue;
            }
            let ov_l = last_a.seg.hit_l.x_raw.max(first_b.seg.hit_l.x_raw);
            let ov_r = last_a.seg.hit_r.x_raw.min(first_b.seg.hit_r.x_raw);
            if ov_l > ov_r + 1e-6 {
                continue;
            }

            let mid_y = 0.5 * (last_a.y + first_b.y);
            let span = (ov_r - ov_l).max(0.0);
            let mut bridge_pts = vec![Pt::new(0.5 * (ov_l + ov_r), mid_y)];
            if span > 1.2 {
                let ins = 0.45_f64.min(span * 0.25);
                bridge_pts.push(Pt::new(ov_l + ins, mid_y));
                bridge_pts.push(Pt::new(ov_r - ins, mid_y));
            }
            let valid_bridge_pts: Vec<Pt> = bridge_pts
                .into_iter()
                .filter(|&p| point_in_fill(p, rings, fill_rule))
                .collect();
            let valid_bridge_pts = if valid_bridge_pts.is_empty() {
                vec![Pt::new(0.5 * (ov_l + ov_r), mid_y)]
            } else {
                valid_bridge_pts
            };

            let mut bridge_nodes = Vec::with_capacity(valid_bridge_pts.len());
            for bp in valid_bridge_pts {
                let bn = push_graph_node(&mut coords, &mut node_owner, &mut adj, bp, None);
                bridge_nodes.push(bn);
                interior_nodes.push((bn, None));
            }

            for w in bridge_nodes.windows(2) {
                add_undirected_adj(
                    &mut adj,
                    w[0],
                    w[1],
                    coords[w[0]].dist(coords[w[1]]) * 1.05,
                );
            }

            let a_bot_int = sec_last_int[sec_a_idx];
            let b_top_int = sec_first_int[sec_b_idx];
            for &bn in &bridge_nodes {
                let bp = coords[bn];
                for &an in &a_bot_int {
                    if segment_inside_fill(coords[an], bp, rings, fill_rule)
                        || coords[an].dist(bp) <= 2.0
                    {
                        add_undirected_adj(&mut adj, an, bn, coords[an].dist(bp));
                    }
                }
                for &tn in &b_top_int {
                    if segment_inside_fill(bp, coords[tn], rings, fill_rule)
                        || bp.dist(coords[tn]) <= 2.0
                    {
                        add_undirected_adj(&mut adj, bn, tn, bp.dist(coords[tn]));
                    }
                }
                for ac in [sections[sec_a_idx].bl_node, sections[sec_a_idx].br_node] {
                    if segment_inside_fill(coords[ac], bp, rings, fill_rule) {
                        add_undirected_adj(&mut adj, ac, bn, coords[ac].dist(bp) * 1.05);
                    }
                }
                for bc in [sections[sec_b_idx].tl_node, sections[sec_b_idx].tr_node] {
                    if segment_inside_fill(bp, coords[bc], rings, fill_rule) {
                        add_undirected_adj(&mut adj, bn, bc, bp.dist(coords[bc]) * 1.05);
                    }
                }
            }
        }
    }

    // Inset perimeter mesh (0.38 mm inside fill boundaries) connected to nearby interior lattice nodes.
    let mut inset_ring_nodes: Vec<usize> = Vec::new();
    for ring in rings {
        let inset = inset_ring_for_underlay(ring, rings, fill_rule, 0.38);
        if inset.len() < 3 {
            continue;
        }
        let m = inset.len();
        let mut loop_nodes = Vec::new();
        for i in 0..m {
            let a = inset[i];
            let b = inset[(i + 1) % m];
            let seg_len = a.dist(b);
            let sub = (seg_len / 2.5).ceil().max(1.0) as usize;
            for k in 0..sub {
                let p = a.lerp(b, k as f64 / sub as f64);
                if point_in_fill(p, rings, fill_rule) {
                    let nid = push_graph_node(&mut coords, &mut node_owner, &mut adj, p, None);
                    loop_nodes.push(nid);
                    inset_ring_nodes.push(nid);
                }
            }
        }
        if loop_nodes.len() >= 2 {
            for k in 0..loop_nodes.len() {
                let u = loop_nodes[k];
                let v = loop_nodes[(k + 1) % loop_nodes.len()];
                if u != v
                    && coords[u].dist(coords[v]) <= 4.0
                    && segment_inside_fill(coords[u], coords[v], rings, fill_rule)
                {
                    add_undirected_adj(&mut adj, u, v, coords[u].dist(coords[v]) * 1.35);
                }
            }
        }
    }

    for &rn in &inset_ring_nodes {
        let rp = coords[rn];
        for &(in_node, _) in &interior_nodes {
            let ip = coords[in_node];
            let d = rp.dist(ip);
            if d <= 2.5 && segment_inside_fill(rp, ip, rings, fill_rule) {
                add_undirected_adj(&mut adj, rn, in_node, d * 1.35);
            }
        }
    }

    TravelGraph {
        coords,
        adj,
        node_owner,
    }
}

#[derive(Clone, Copy)]
struct SecEdge {
    to: usize,
    weight: f64,
    from_first_end: bool,
    junction: Pt,
}

#[allow(clippy::too_many_arguments)]
fn route_sections_tree_underpath(
    sections: &[TatamiSection],
    graph: &TravelGraph,
    stitch_length_mm: f64,
    min_stitch_mm: f64,
    trim_distance_mm: f64,
    start_hint: Option<Pt>,
    end_hint: Option<Pt>,
) -> Vec<EmittedMove> {
    let n_sec = sections.len();
    let mut sec_adj: Vec<Vec<SecEdge>> = vec![Vec::new(); n_sec];
    let mut direct_pairs = HashSet::new();

    for a in 0..n_sec {
        let last_a = sections[a].rows.last().unwrap();
        for b in 0..n_sec {
            if a == b {
                continue;
            }
            let first_b = sections[b].rows.first().unwrap();
            if last_a.row_index + 1 == first_b.row_index {
                let ov_l = last_a.seg.hit_l.x_raw.max(first_b.seg.hit_l.x_raw);
                let ov_r = last_a.seg.hit_r.x_raw.min(first_b.seg.hit_r.x_raw);
                if ov_l <= ov_r + 1e-6 {
                    let jpt = Pt::new(0.5 * (ov_l + ov_r), 0.5 * (last_a.y + first_b.y));
                    let mid_a = 0.5 * (last_a.seg.x_l + last_a.seg.x_r);
                    let mid_b = 0.5 * (first_b.seg.x_l + first_b.seg.x_r);
                    let w = (mid_a - jpt.x).abs() + (mid_b - jpt.x).abs() + (first_b.y - last_a.y).abs();
                    sec_adj[a].push(SecEdge {
                        to: b,
                        weight: w.max(0.2),
                        from_first_end: false,
                        junction: jpt,
                    });
                    sec_adj[b].push(SecEdge {
                        to: a,
                        weight: w.max(0.2),
                        from_first_end: true,
                        junction: jpt,
                    });
                    direct_pairs.insert((a.min(b), a.max(b)));
                }
            }
        }
    }

    // Group sections reachable through narrow cusps or overlaps via TravelGraph (euclid_len <= 180 mm).
    let mut uf_parent: Vec<usize> = (0..n_sec).collect();
    for &(u, v) in &direct_pairs {
        let ru = uf_find(&mut uf_parent, u);
        let rv = uf_find(&mut uf_parent, v);
        if ru != rv {
            uf_parent[rv] = ru;
        }
    }

    // Check remaining cross-component links via Dijkstra from each unlinked component representative.
    for a in 0..n_sec {
        let first_a = sections[a].rows.first().unwrap();
        let last_a = sections[a].rows.last().unwrap();
        let corners_a = [
            (sections[a].tl_node, true),
            (sections[a].tr_node, true),
            (sections[a].bl_node, false),
            (sections[a].br_node, false),
        ];
        for (start_node, is_first_a) in corners_a {
            let mut need_dijkstra = false;
            let ra = uf_find(&mut uf_parent, a);
            for b in 0..n_sec {
                if uf_find(&mut uf_parent, b) != ra {
                    need_dijkstra = true;
                    break;
                }
            }
            if !need_dijkstra {
                break;
            }
            let d_res = dijkstra(graph, start_node, None, None);
            for b in 0..n_sec {
                if uf_find(&mut uf_parent, b) == ra {
                    continue;
                }
                let mut best_b: Option<(f64, usize, Pt)> = None;
                for c in Corner::ALL {
                    let nb = c.node_of(&sections[b]);
                    if d_res.dist[nb].is_finite() {
                        let path = reconstruct_path(&d_res.prev, start_node, nb);
                        let elen: f64 = path
                            .windows(2)
                            .map(|w| graph.coords[w[0]].dist(graph.coords[w[1]]))
                            .sum();
                        if elen <= 180.0
                            && best_b.is_none_or(|(bd, _, _)| elen < bd)
                        {
                            best_b = Some((elen, nb, graph.coords[nb]));
                        }
                    }
                }
                if let Some((elen, nb, pt_b)) = best_b {
                    let _ = (first_a, last_a, nb);
                    let pt_a = graph.coords[start_node];
                    sec_adj[a].push(SecEdge {
                        to: b,
                        weight: elen.max(0.5),
                        from_first_end: is_first_a,
                        junction: pt_a.lerp(pt_b, 0.5),
                    });
                    let is_first_b = nb == sections[b].tl_node || nb == sections[b].tr_node;
                    sec_adj[b].push(SecEdge {
                        to: a,
                        weight: elen.max(0.5),
                        from_first_end: is_first_b,
                        junction: pt_a.lerp(pt_b, 0.5),
                    });
                    let rb = uf_find(&mut uf_parent, b);
                    uf_parent[rb] = ra;
                }
            }
        }
    }

    let mut comp_map: std::collections::BTreeMap<usize, Vec<usize>> =
        std::collections::BTreeMap::new();
    for i in 0..n_sec {
        comp_map.entry(uf_find(&mut uf_parent, i)).or_default().push(i);
    }
    let mut components: Vec<Vec<usize>> = comp_map.into_values().collect();
    let total_comps = components.len();
    let mut used_comp = vec![false; total_comps];
    let mut ordered_comps: Vec<Vec<usize>> = Vec::with_capacity(total_comps);
    let mut ref_pos = start_hint;

    for _ in 0..total_comps {
        let pick = if let Some(rp) = ref_pos {
            (0..total_comps)
                .filter(|&ci| !used_comp[ci])
                .min_by(|&a, &b| {
                    let da = component_min_corner_dist(&components[a], sections, rp);
                    let db = component_min_corner_dist(&components[b], sections, rp);
                    da.total_cmp(&db)
                })
                .unwrap()
        } else {
            (0..total_comps).find(|&ci| !used_comp[ci]).unwrap()
        };
        used_comp[pick] = true;
        let last_s = *components[pick].last().unwrap();
        ref_pos = Some(Corner::BottomRight.stitch_pt_of(&sections[last_s]));
        ordered_comps.push(std::mem::take(&mut components[pick]));
    }

    let mut sewn = vec![false; n_sec];
    let mut moves: Vec<EmittedMove> = Vec::new();
    let mut cur_node: Option<usize> = None;

    for (comp_pos, comp) in ordered_comps.into_iter().enumerate() {
        let is_last_comp = comp_pos + 1 == total_comps;
        let cur_needle = moves
            .iter()
            .rev()
            .find_map(|m| match m {
                EmittedMove::Stitch(p) => Some(*p),
                _ => None,
            })
            .or(start_hint);

        let start_sec = if let Some(cp) = cur_needle {
            *comp
                .iter()
                .min_by(|&&a, &&b| {
                    let da = Corner::ALL
                        .into_iter()
                        .map(|c| c.stitch_pt_of(&sections[a]).dist(cp))
                        .fold(f64::INFINITY, f64::min);
                    let db = Corner::ALL
                        .into_iter()
                        .map(|c| c.stitch_pt_of(&sections[b]).dist(cp))
                        .fold(f64::INFINITY, f64::min);
                    da.total_cmp(&db)
                })
                .unwrap()
        } else {
            *comp
                .iter()
                .min_by(|&&a, &&b| {
                    sections[a]
                        .rows
                        .first()
                        .unwrap()
                        .y
                        .total_cmp(&sections[b].rows.first().unwrap().y)
                })
                .unwrap()
        };

        let root_sec = if is_last_comp && let Some(eh) = end_hint {
            *comp
                .iter()
                .min_by(|&&a, &&b| {
                    let da = Corner::ALL
                        .into_iter()
                        .map(|c| c.stitch_pt_of(&sections[a]).dist(eh))
                        .fold(f64::INFINITY, f64::min);
                    let db = Corner::ALL
                        .into_iter()
                        .map(|c| c.stitch_pt_of(&sections[b]).dist(eh))
                        .fold(f64::INFINITY, f64::min);
                    da.total_cmp(&db)
                })
                .unwrap()
        } else {
            let d_from_start = section_dijkstra(n_sec, &sec_adj, start_sec);
            *comp
                .iter()
                .max_by(|&&a, &&b| {
                    d_from_start
                        .dist[a]
                        .total_cmp(&d_from_start.dist[b])
                        .then_with(|| a.cmp(&b))
                })
                .unwrap()
        };

        let tree = section_dijkstra(n_sec, &sec_adj, root_sec);
        let mut spine = Vec::new();
        let mut walk = Some(start_sec);
        while let Some(u) = walk {
            spine.push(u);
            if u == root_sec {
                break;
            }
            walk = tree.prev[u];
        }
        let on_spine: HashSet<usize> = spine.iter().copied().collect();

        let mut tree_children: Vec<Vec<usize>> = vec![Vec::new(); n_sec];
        for &u in &comp {
            if u != root_sec
                && let Some(p) = tree.prev[u]
            {
                tree_children[p].push(u);
            }
        }

        let mut ctx = TatamiPlanCtx {
            sections,
            graph,
            sec_adj: &sec_adj,
            tree_children: &tree_children,
            sewn: &mut sewn,
            moves: &mut moves,
            cur_node: &mut cur_node,
            stitch_length_mm,
            min_stitch_mm,
            trim_distance_mm,
        };

        for (m, &s_m) in spine.iter().enumerate() {
            let (exit_is_first, exit_target_pt) = if m + 1 < spine.len() {
                let s_next = spine[m + 1];
                section_connection(s_m, s_next, sections, &sec_adj)
            } else if is_last_comp && let Some(eh) = end_hint {
                let d_first = Corner::TopLeft
                    .stitch_pt_of(&sections[s_m])
                    .dist(eh)
                    .min(Corner::TopRight.stitch_pt_of(&sections[s_m]).dist(eh));
                let d_last = Corner::BottomLeft
                    .stitch_pt_of(&sections[s_m])
                    .dist(eh)
                    .min(Corner::BottomRight.stitch_pt_of(&sections[s_m]).dist(eh));
                (d_first <= d_last, eh)
            } else if let Some(cp) = ctx.current_stitch_pt() {
                let d_first = Corner::TopLeft
                    .stitch_pt_of(&sections[s_m])
                    .dist(cp)
                    .min(Corner::TopRight.stitch_pt_of(&sections[s_m]).dist(cp));
                let d_last = Corner::BottomLeft
                    .stitch_pt_of(&sections[s_m])
                    .dist(cp)
                    .min(Corner::BottomRight.stitch_pt_of(&sections[s_m]).dist(cp));
                let exit_first = d_first > d_last;
                let exit_pt = if exit_first {
                    Corner::TopRight.stitch_pt_of(&sections[s_m])
                } else {
                    Corner::BottomRight.stitch_pt_of(&sections[s_m])
                };
                (exit_first, exit_pt)
            } else {
                (false, Corner::BottomRight.stitch_pt_of(&sections[s_m]))
            };

            let off_spine: Vec<usize> = ctx.tree_children[s_m]
                .iter()
                .copied()
                .filter(|c| !on_spine.contains(c))
                .collect();
            let mut near_entry_children = Vec::new();
            let mut far_exit_children = Vec::new();
            for c in off_spine {
                let (c_at_first, _) = section_connection(s_m, c, sections, &sec_adj);
                if c_at_first == !exit_is_first {
                    near_entry_children.push(c);
                } else {
                    far_exit_children.push(c);
                }
            }

            for c in near_entry_children {
                sew_off_spine_subtree(&mut ctx, c, s_m);
            }
            for c in far_exit_children {
                sew_off_spine_subtree(&mut ctx, c, s_m);
            }

            let entry_corner =
                compute_entry_for_exit(&sections[s_m], exit_is_first, exit_target_pt);
            ctx.underpath_to_node(entry_corner.node_of(&sections[s_m]), entry_corner.stitch_pt_of(&sections[s_m]));
            let exit_node = sew_section(
                &sections[s_m],
                entry_corner,
                stitch_length_mm,
                min_stitch_mm,
                ctx.moves,
            );
            *ctx.cur_node = Some(exit_node);
            ctx.sewn[s_m] = true;
        }
    }

    moves
}

fn component_min_corner_dist(comp: &[usize], sections: &[TatamiSection], pt: Pt) -> f64 {
    let mut best = f64::INFINITY;
    for &s in comp {
        for c in Corner::ALL {
            best = best.min(c.stitch_pt_of(&sections[s]).dist(pt));
        }
    }
    best
}

fn section_connection(
    sec_a: usize,
    sec_b: usize,
    sections: &[TatamiSection],
    sec_adj: &[Vec<SecEdge>],
) -> (bool, Pt) {
    if let Some(edge) = sec_adj[sec_a].iter().find(|e| e.to == sec_b) {
        return (edge.from_first_end, edge.junction);
    }
    let pa_first = Corner::TopLeft
        .stitch_pt_of(&sections[sec_a])
        .lerp(Corner::TopRight.stitch_pt_of(&sections[sec_a]), 0.5);
    let pa_last = Corner::BottomLeft
        .stitch_pt_of(&sections[sec_a])
        .lerp(Corner::BottomRight.stitch_pt_of(&sections[sec_a]), 0.5);
    let pb_mid = Corner::TopLeft
        .stitch_pt_of(&sections[sec_b])
        .lerp(Corner::BottomRight.stitch_pt_of(&sections[sec_b]), 0.5);
    if pa_first.dist(pb_mid) <= pa_last.dist(pb_mid) {
        (true, pa_first.lerp(pb_mid, 0.5))
    } else {
        (false, pa_last.lerp(pb_mid, 0.5))
    }
}

fn compute_entry_for_exit(sec: &TatamiSection, exit_is_first: bool, exit_target_pt: Pt) -> Corner {
    let (l_exit, r_exit) = if exit_is_first {
        (Corner::TopLeft, Corner::TopRight)
    } else {
        (Corner::BottomLeft, Corner::BottomRight)
    };
    let exit_left =
        l_exit.stitch_pt_of(sec).dist(exit_target_pt) <= r_exit.stitch_pt_of(sec).dist(exit_target_pt);
    let n_rows = sec.rows.len();
    let entry_left = if n_rows % 2 == 1 {
        !exit_left
    } else {
        exit_left
    };
    let entry_is_first = !exit_is_first;
    match (entry_is_first, entry_left) {
        (true, true) => Corner::TopLeft,
        (true, false) => Corner::TopRight,
        (false, true) => Corner::BottomLeft,
        (false, false) => Corner::BottomRight,
    }
}

struct TatamiPlanCtx<'a> {
    sections: &'a [TatamiSection],
    graph: &'a TravelGraph,
    sec_adj: &'a [Vec<SecEdge>],
    tree_children: &'a [Vec<usize>],
    sewn: &'a mut [bool],
    moves: &'a mut Vec<EmittedMove>,
    cur_node: &'a mut Option<usize>,
    stitch_length_mm: f64,
    min_stitch_mm: f64,
    trim_distance_mm: f64,
}

impl TatamiPlanCtx<'_> {
    fn current_stitch_pt(&self) -> Option<Pt> {
        self.moves.last().map(|m| match m {
            EmittedMove::Stitch(p) | EmittedMove::Jump(p) | EmittedMove::Trim(p) => *p,
        })
    }

    fn underpath_to_node(&mut self, target_node: usize, target_pt: Pt) {
        let Some(start_node) = *self.cur_node else {
            return;
        };
        if start_node == target_node {
            return;
        }
        let d_res = dijkstra(self.graph, start_node, Some(self.sewn), Some(target_node));
        if d_res.dist[target_node].is_finite() {
            let path = reconstruct_path(&d_res.prev, start_node, target_node);
            let euclid_len: f64 = path
                .windows(2)
                .map(|w| self.graph.coords[w[0]].dist(self.graph.coords[w[1]]))
                .sum();
            if path.len() >= 2 && euclid_len <= 180.0 {
                emit_graph_travel(
                    &self.graph.coords,
                    &path,
                    2.2,
                    self.min_stitch_mm,
                    self.moves,
                );
                *self.cur_node = Some(target_node);
                return;
            }
        }
        if let Some(cur_pt) = self.current_stitch_pt() {
            let d = cur_pt.dist(target_pt);
            if d > self.trim_distance_mm {
                self.moves.push(EmittedMove::Trim(target_pt));
            } else if d > self.min_stitch_mm {
                self.moves.push(EmittedMove::Jump(target_pt));
            }
        }
        *self.cur_node = Some(target_node);
    }
}

fn sew_off_spine_subtree(ctx: &mut TatamiPlanCtx<'_>, v: usize, parent_u: usize) {
    let (near_is_first, junction) = section_connection(v, parent_u, ctx.sections, ctx.sec_adj);
    let mut near_children = Vec::new();
    let mut far_children = Vec::new();
    for &c in &ctx.tree_children[v] {
        let (c_at_first, _) = section_connection(v, c, ctx.sections, ctx.sec_adj);
        if c_at_first == near_is_first {
            near_children.push(c);
        } else {
            far_children.push(c);
        }
    }

    for c in near_children {
        sew_off_spine_subtree(ctx, c, v);
    }
    for c in far_children {
        sew_off_spine_subtree(ctx, c, v);
    }

    let entry_corner = compute_entry_for_exit(&ctx.sections[v], near_is_first, junction);
    ctx.underpath_to_node(
        entry_corner.node_of(&ctx.sections[v]),
        entry_corner.stitch_pt_of(&ctx.sections[v]),
    );
    let exit_node = sew_section(
        &ctx.sections[v],
        entry_corner,
        ctx.stitch_length_mm,
        ctx.min_stitch_mm,
        ctx.moves,
    );
    *ctx.cur_node = Some(exit_node);
    ctx.sewn[v] = true;
}

fn section_dijkstra(n: usize, sec_adj: &[Vec<SecEdge>], start: usize) -> DijkstraResult {
    let mut dist = vec![f64::INFINITY; n];
    let mut prev = vec![None; n];
    let mut heap = BinaryHeap::new();
    dist[start] = 0.0;
    heap.push(HeapItem {
        cost: 0.0,
        node: start,
    });
    while let Some(HeapItem { cost, node }) = heap.pop() {
        if cost > dist[node] {
            continue;
        }
        for edge in &sec_adj[node] {
            let nc = cost + edge.weight;
            if nc + 1e-9 < dist[edge.to] {
                dist[edge.to] = nc;
                prev[edge.to] = Some(node);
                heap.push(HeapItem {
                    cost: nc,
                    node: edge.to,
                });
            }
        }
    }
    DijkstraResult { dist, prev }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Corner {
    const ALL: [Self; 4] = [
        Self::TopLeft,
        Self::TopRight,
        Self::BottomLeft,
        Self::BottomRight,
    ];

    fn node_of(self, sec: &TatamiSection) -> usize {
        match self {
            Self::TopLeft => sec.tl_node,
            Self::TopRight => sec.tr_node,
            Self::BottomLeft => sec.bl_node,
            Self::BottomRight => sec.br_node,
        }
    }

    fn stitch_pt_of(self, sec: &TatamiSection) -> Pt {
        let first = sec.rows.first().unwrap();
        let last = sec.rows.last().unwrap();
        match self {
            Self::TopLeft => Pt::new(first.seg.x_l, first.y),
            Self::TopRight => Pt::new(first.seg.x_r, first.y),
            Self::BottomLeft => Pt::new(last.seg.x_l, last.y),
            Self::BottomRight => Pt::new(last.seg.x_r, last.y),
        }
    }
}

fn sew_section(
    sec: &TatamiSection,
    entry: Corner,
    stitch_length_mm: f64,
    min_stitch_mm: f64,
    moves: &mut Vec<EmittedMove>,
) -> usize {
    let from_top = matches!(entry, Corner::TopLeft | Corner::TopRight);
    let mut go_right = matches!(entry, Corner::TopLeft | Corner::BottomLeft);

    let n = sec.rows.len();
    let row_indices: Vec<usize> = if from_top {
        (0..n).collect()
    } else {
        (0..n).rev().collect()
    };

    for (step_k, &r_i) in row_indices.iter().enumerate() {
        let row = &sec.rows[r_i];
        let row_pts = build_staggered_row_points(
            row.y,
            row.seg.x_l,
            row.seg.x_r,
            go_right,
            row.row_index,
            stitch_length_mm,
            min_stitch_mm,
        );
        if let Some(&first_pt) = row_pts.first() {
            let mut start_idx = 0usize;
            if let Some(prev_pt) = moves.last().map(|m| match m {
                EmittedMove::Stitch(p) | EmittedMove::Jump(p) | EmittedMove::Trim(p) => *p,
            }) {
                let gap = prev_pt.dist(first_pt);
                if gap < 0.05 {
                    start_idx = 1;
                } else if step_k > 0 && gap > stitch_length_mm {
                    let substeps = (gap / 2.2).ceil().max(2.0) as usize;
                    for s in 1..substeps {
                        moves.push(EmittedMove::Stitch(
                            prev_pt.lerp(first_pt, s as f64 / substeps as f64),
                        ));
                    }
                }
            }
            for &p in &row_pts[start_idx..] {
                moves.push(EmittedMove::Stitch(p));
            }
        }
        go_right = !go_right;
    }

    // Exit corner: after n rows, final row ran in direction (!go_right after flip).
    let final_went_right = !go_right;
    if from_top {
        if final_went_right {
            sec.br_node
        } else {
            sec.bl_node
        }
    } else if final_went_right {
        sec.tr_node
    } else {
        sec.tl_node
    }
}

fn build_staggered_row_points(
    y: f64,
    x_l: f64,
    x_r: f64,
    go_right: bool,
    abs_row_idx: usize,
    stitch_len: f64,
    min_stitch_mm: f64,
) -> Vec<Pt> {
    if x_r <= x_l {
        return Vec::new();
    }
    const STAGGER_OFFSETS: [f64; 4] = [0.0, 0.25, 0.75, 0.50];
    let guard = (min_stitch_mm + 0.12).max(0.47);
    let phase = STAGGER_OFFSETS[abs_row_idx % 4] * stitch_len;

    let mut xs = Vec::new();
    xs.push(x_l);

    let inner_start = x_l + guard;
    let inner_end = x_r - guard;
    if inner_start <= inner_end {
        let mut k = ((inner_start - phase) / stitch_len).ceil();
        loop {
            let x = phase + k * stitch_len;
            if x > inner_end {
                break;
            }
            if x >= inner_start {
                xs.push(x);
            }
            k += 1.0;
        }
    }
    if x_r - *xs.last().unwrap() >= min_stitch_mm * 0.8 || xs.len() == 1 {
        xs.push(x_r);
    } else {
        *xs.last_mut().unwrap() = x_r;
    }

    if !go_right {
        xs.reverse();
    }
    xs.into_iter().map(|x| Pt::new(x, y)).collect()
}

struct DijkstraResult {
    dist: Vec<f64>,
    prev: Vec<Option<usize>>,
}

#[derive(Copy, Clone)]
struct HeapItem {
    cost: f64,
    node: usize,
}

impl PartialEq for HeapItem {
    fn eq(&self, other: &Self) -> bool {
        self.cost == other.cost && self.node == other.node
    }
}

impl Eq for HeapItem {}

impl PartialOrd for HeapItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for HeapItem {
    fn cmp(&self, other: &Self) -> Ordering {
        other.cost.total_cmp(&self.cost).then_with(|| self.node.cmp(&other.node))
    }
}

fn dijkstra(
    graph: &TravelGraph,
    start: usize,
    sewn_penalty: Option<&[bool]>,
    goal: Option<usize>,
) -> DijkstraResult {
    let n = graph.coords.len();
    let mut dist = vec![f64::INFINITY; n];
    let mut prev = vec![None; n];
    let mut heap = BinaryHeap::new();

    dist[start] = 0.0;
    heap.push(HeapItem {
        cost: 0.0,
        node: start,
    });

    while let Some(HeapItem { cost, node }) = heap.pop() {
        if cost > dist[node] {
            continue;
        }
        if Some(node) == goal {
            break;
        }
        for &(next, w) in &graph.adj[node] {
            let mut eff_w = w;
            if let Some(sewn) = sewn_penalty
                && Some(next) != goal
                && let Some(owner) = graph.node_owner[next]
                && sewn[owner]
            {
                eff_w = w * 12.0 + 40.0;
            }
            let next_cost = cost + eff_w;
            if next_cost + 1e-9 < dist[next] {
                dist[next] = next_cost;
                prev[next] = Some(node);
                heap.push(HeapItem {
                    cost: next_cost,
                    node: next,
                });
            }
        }
    }

    DijkstraResult { dist, prev }
}

fn reconstruct_path(prev: &[Option<usize>], start: usize, goal: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let mut cur = Some(goal);
    while let Some(node) = cur {
        out.push(node);
        if node == start {
            break;
        }
        cur = prev[node];
    }
    out.reverse();
    out
}

fn emit_graph_travel(
    coords: &[Pt],
    path_nodes: &[usize],
    step_mm: f64,
    min_stitch_mm: f64,
    moves: &mut Vec<EmittedMove>,
) {
    let mut last_emitted = moves
        .last()
        .map(|m| match m {
            EmittedMove::Stitch(p) | EmittedMove::Jump(p) | EmittedMove::Trim(p) => *p,
        })
        .unwrap_or(coords[path_nodes[0]]);

    for win in path_nodes.windows(2) {
        let a = coords[win[0]];
        let b = coords[win[1]];
        let d = a.dist(b);
        if d < 0.05 {
            continue;
        }
        let n = (d / step_mm).ceil().max(1.0) as usize;
        for k in 1..=n {
            let p = a.lerp(b, k as f64 / n as f64);
            if last_emitted.dist(p) >= min_stitch_mm {
                moves.push(EmittedMove::Stitch(p));
                last_emitted = p;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_square_with_center_hole_without_crossing_hole_interior() {
        let outer = vec![
            Pt::new(0.0, 0.0),
            Pt::new(30.0, 0.0),
            Pt::new(30.0, 30.0),
            Pt::new(0.0, 30.0),
        ];
        let hole = vec![
            Pt::new(10.0, 10.0),
            Pt::new(10.0, 20.0),
            Pt::new(20.0, 20.0),
            Pt::new(20.0, 10.0),
        ];
        let moves = generate_tatami(
            &[outer, hole],
            FillRule::NonZero,
            30.0,
            0.4,
            3.2,
            0.1,
            UnderlayMode::None,
            0.35,
            3.0,
            true,
            None,
            None,
            false,
        );
        let mut pts = Vec::new();
        for mv in &moves {
            match mv {
                EmittedMove::Stitch(p) => pts.push(*p),
                EmittedMove::Jump(_) | EmittedMove::Trim(_) => {
                    panic!("unexpected jump/trim inside single connected holed polygon");
                }
            }
        }
        assert!(pts.len() > 150);

        // Verify no stitch segment midpoint enters deep inside the unrotated hole [10.3..19.7]^2.
        for w in pts.windows(2) {
            for t in [0.25, 0.5, 0.75] {
                let sample = w[0].lerp(w[1], t);
                let in_deep_hole = sample.x > 10.3
                    && sample.x < 19.7
                    && sample.y > 10.3
                    && sample.y < 19.7;
                assert!(
                    !in_deep_hole,
                    "stitch segment ({:?} -> {:?}) crossed hole interior at {:?}",
                    w[0], w[1], sample
                );
            }
        }
    }

    #[test]
    fn underpaths_branching_u_shape_inside_unsewn_fabric_without_jumps() {
        let u_poly = vec![
            Pt::new(0.0, 0.0),
            Pt::new(30.0, 0.0),
            Pt::new(30.0, 28.0),
            Pt::new(22.0, 28.0),
            Pt::new(22.0, 8.0),
            Pt::new(8.0, 8.0),
            Pt::new(8.0, 28.0),
            Pt::new(0.0, 28.0),
        ];
        let moves = generate_tatami(
            &[u_poly],
            FillRule::NonZero,
            0.0,
            0.4,
            3.2,
            0.1,
            UnderlayMode::None,
            0.35,
            3.0,
            true,
            Some(Pt::new(4.0, 27.0)),
            Some(Pt::new(26.0, 27.0)),
            false,
        );
        let mut pts = Vec::new();
        for mv in &moves {
            match mv {
                EmittedMove::Stitch(p) => pts.push(*p),
                EmittedMove::Jump(_) | EmittedMove::Trim(_) => {
                    panic!("unexpected jump/trim in connected U-shape: {:?}", mv);
                }
            }
        }
        assert!(pts.len() > 200);

        for w in pts.windows(2) {
            for t in [0.25, 0.5, 0.75] {
                let s = w[0].lerp(w[1], t);
                let in_bay = s.x > 8.3 && s.x < 21.7 && s.y > 8.3 && s.y < 28.0;
                assert!(
                    !in_bay,
                    "stitch ({:?} -> {:?}) crossed open U bay at {:?}",
                    w[0], w[1], s
                );
            }
            // Verify steep internal travel segments (>= 1.0 mm vertical delta) stay inset inside raw borders.
            if (w[1].y - w[0].y).abs() >= 1.0 {
                let mid = w[0].lerp(w[1], 0.5);
                assert!(
                    mid.x >= 0.25 && mid.x <= 29.75,
                    "vertical travel segment touched raw outer border at {:?}",
                    mid
                );
            }
        }

        let last_pt = *pts.last().unwrap();
        assert!(
            last_pt.x > 20.0,
            "expected final stitch to exit in right arm (x > 20.0), got {:?}",
            last_pt
        );
    }
}
