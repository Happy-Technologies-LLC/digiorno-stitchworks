use crate::svg::{EmittedMove, Pt, is_closed_ring};

/// Resample open or closed polylines into running or multi-pass bean stitches.
#[cfg(test)]
pub(crate) fn generate_running(
    subpaths: &[Vec<Pt>],
    closed_flags: &[bool],
    stitch_length_mm: f64,
    bean_passes: u8,
    min_stitch_mm: f64,
    trim_distance_mm: f64,
) -> Vec<EmittedMove> {
    generate_running_routed(
        subpaths,
        closed_flags,
        stitch_length_mm,
        bean_passes,
        min_stitch_mm,
        trim_distance_mm,
        None,
        None,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn generate_running_routed(
    subpaths: &[Vec<Pt>],
    closed_flags: &[bool],
    stitch_length_mm: f64,
    bean_passes: u8,
    min_stitch_mm: f64,
    trim_distance_mm: f64,
    start_hint: Option<Pt>,
    end_hint: Option<Pt>,
    auto_route: bool,
) -> Vec<EmittedMove> {
    let step_len = stitch_length_mm.clamp(0.5, 8.0);
    let min_step = min_stitch_mm.clamp(0.15, 1.0);
    let passes = bean_passes.max(1);

    let mut moves = Vec::new();
    let mut last_pos: Option<Pt> = None;

    for (idx, sp) in subpaths.iter().enumerate() {
        let is_closed = closed_flags.get(idx).copied().unwrap_or(false) || is_closed_ring(sp, 0.15);
        let mut resampled = resample_polyline_with_corners(sp, is_closed, step_len, min_step);
        if resampled.len() < 2 {
            continue;
        }

        // Compound paths retain subpath order. Pin their outer endpoints
        // independently, leaving intermediate travel to the automatic router.
        let exit = idx > 0 && idx + 1 == subpaths.len() && end_hint.is_some();
        let reference = if exit {
            end_hint
        } else if last_pos.is_none() {
            start_hint
        } else {
            last_pos.filter(|_| auto_route)
        };
        if let Some(ref_pt) = reference {
            if is_closed {
                let open_len = if resampled.len() >= 3
                    && resampled.first().unwrap().dist(*resampled.last().unwrap()) <= 1e-4
                {
                    resampled.len() - 1
                } else {
                    resampled.len()
                };
                if open_len >= 2
                    && let Some((best_i, _)) = (0..open_len)
                        .map(|i| (i, resampled[i].dist(ref_pt)))
                        .min_by(|a, b| a.1.total_cmp(&b.1))
                    && best_i > 0
                {
                    let mut rotated = Vec::with_capacity(open_len + 1);
                    rotated.extend_from_slice(&resampled[best_i..open_len]);
                    rotated.extend_from_slice(&resampled[..best_i]);
                    rotated.push(rotated[0]);
                    resampled = rotated;
                }
            } else {
                let delta = resampled[0].dist(ref_pt) - resampled.last().unwrap().dist(ref_pt);
                if (if exit { -delta } else { delta }) > 0.25 {
                    resampled.reverse();
                }
            }
        }

        let start = resampled[0];
        if let Some(prev) = last_pos {
            let gap = prev.dist(start);
            if gap > trim_distance_mm {
                moves.push(EmittedMove::Trim(start));
            }
        }

        moves.push(EmittedMove::Stitch(start));
        for pair in resampled.windows(2) {
            let a = pair[0];
            let b = pair[1];
            if a.dist(b) < min_step * 0.5 {
                continue;
            }
            if passes == 1 {
                moves.push(EmittedMove::Stitch(b));
            } else {
                // Multi-pass bean stitch: forward, back, forward, ... ending at b.
                for pass in 0..passes {
                    let target = if pass % 2 == 0 { b } else { a };
                    moves.push(EmittedMove::Stitch(target));
                }
                if passes % 2 == 0 {
                    moves.push(EmittedMove::Stitch(b));
                }
            }
        }
        last_pos = resampled.last().copied();
    }

    moves
}

/// Resample a single polyline by target stitch length while preserving sharp corners (> 35 deg).
pub(crate) fn resample_polyline_with_corners(
    raw: &[Pt],
    is_closed: bool,
    stitch_len_mm: f64,
    min_stitch_mm: f64,
) -> Vec<Pt> {
    if raw.len() < 2 {
        return raw.to_vec();
    }
    let step = stitch_len_mm.clamp(0.5, 8.0);
    let min_step = min_stitch_mm.clamp(0.15, step * 0.8);
    let corner_cos_threshold = 35.0_f64.to_radians().cos();

    // First clean out micro-jaggies shorter than half min_step, preserving start/end.
    let mut cleaned = Vec::with_capacity(raw.len());
    cleaned.push(raw[0]);
    for &p in &raw[1..raw.len() - 1] {
        if cleaned.last().unwrap().dist(p) >= min_step * 0.65 {
            cleaned.push(p);
        }
    }
    let last_pt = *raw.last().unwrap();
    if is_closed {
        if cleaned.first().unwrap().dist(last_pt) > 1e-4 {
            cleaned.push(last_pt);
        }
        if cleaned.last().unwrap().dist(cleaned[0]) > 1e-4 {
            cleaned.push(cleaned[0]);
        }
    } else if cleaned.last().unwrap().dist(last_pt) >= min_step * 0.5 || cleaned.len() == 1 {
        cleaned.push(last_pt);
    } else {
        *cleaned.last_mut().unwrap() = last_pt;
    }

    if cleaned.len() < 2 {
        return cleaned;
    }

    // Split at sharp corners into smooth chains, then evenly subdivide each chain by step.
    let mut split_indices = vec![0usize];
    for i in 1..cleaned.len() - 1 {
        let d0 = cleaned[i].sub(cleaned[i - 1]);
        let d1 = cleaned[i + 1].sub(cleaned[i]);
        let n0 = d0.norm();
        let n1 = d1.norm();
        if n0 > 1e-6 && n1 > 1e-6 {
            let cos_angle = (d0.dot(d1) / (n0 * n1)).clamp(-1.0, 1.0);
            if cos_angle < corner_cos_threshold {
                split_indices.push(i);
            }
        }
    }
    split_indices.push(cleaned.len() - 1);

    let mut out = Vec::new();
    out.push(cleaned[0]);

    for win in split_indices.windows(2) {
        let chain = &cleaned[win[0]..=win[1]];
        let chain_len: f64 = chain.windows(2).map(|w| w[0].dist(w[1])).sum();
        if chain_len < 1e-6 {
            continue;
        }
        let n_segs = (chain_len / step).ceil().max(1.0) as usize;
        let seg_step = chain_len / n_segs as f64;
        for k in 1..=n_segs {
            let target_s = if k == n_segs {
                chain_len
            } else {
                k as f64 * seg_step
            };
            let pt = crate::svg::sample_at_distance(chain, target_s);
            let is_chain_end = k == n_segs && win[1] == cleaned.len() - 1;
            if out.last().unwrap().dist(pt) >= min_step || is_chain_end {
                out.push(pt);
            }
        }
    }

    if is_closed && out.len() >= 3 && out.last().unwrap().dist(out[0]) > 1e-4 {
        out.push(out[0]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resamples_square_preserving_corners_and_bean_passes() {
        let sq = vec![
            Pt::new(0.0, 0.0),
            Pt::new(10.0, 0.0),
            Pt::new(10.0, 10.0),
            Pt::new(0.0, 10.0),
            Pt::new(0.0, 0.0),
        ];
        let run = generate_running(&[sq.clone()], &[true], 2.5, 1, 0.35, 3.0);
        let pts: Vec<Pt> = run
            .iter()
            .filter_map(|m| match m {
                EmittedMove::Stitch(p) => Some(*p),
                _ => None,
            })
            .collect();
        // 4 sides * 4 segments each + start = 17
        assert_eq!(pts.len(), 17);
        assert!(pts.contains(&Pt::new(10.0, 0.0)));
        assert!(pts.contains(&Pt::new(10.0, 10.0)));

        let bean = generate_running(&[sq], &[true], 2.5, 3, 0.35, 3.0);
        let bean_count = bean
            .iter()
            .filter(|m| matches!(m, EmittedMove::Stitch(_)))
            .count();
        assert_eq!(bean_count, 1 + 16 * 3);
    }
}
