//! Non-destructive design transforms, removable basting box generation, and stitch cleanup.
//!
//! Works uniformly across every supported input format (`.shv`, `.pes`, `.dst`, `.vp3`,
//! `.jef`, `.exp`, `.json`, and compiled `.svg`).

use crate::model::{Design, StitchCommand, StitchPoint, Thread};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

/// Parameters for generating a removable hoop basting box as Stop #1.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BastingBoxOptions {
    /// Clearance outside the design's bounding box, in mm.
    pub margin_mm: f64,
    /// Running stitch length along the basting perimeter, in mm (typically 5–8 mm for easy removal).
    pub stitch_length_mm: f64,
}

impl Default for BastingBoxOptions {
    fn default() -> Self {
        Self {
            margin_mm: 5.0,
            stitch_length_mm: 6.0,
        }
    }
}

/// Non-destructive geometric transform and stitch-cleanup configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignTransform {
    /// Clockwise rotation in degrees (e.g. `90.0` rotates a landscape design upright for the 150×240 hoop).
    pub rotate_deg: f64,
    pub mirror_x: bool,
    pub mirror_y: bool,
    pub scale: f64,
    pub offset_x_mm: f64,
    pub offset_y_mm: f64,
    pub recenter: bool,
    pub basting_box: Option<BastingBoxOptions>,
    pub merge_adjacent_shv_stops: bool,
    pub filter_short_stitches_mm: Option<f64>,
    pub split_long_stitches_mm: Option<f64>,
}

impl Default for DesignTransform {
    fn default() -> Self {
        Self {
            rotate_deg: 0.0,
            mirror_x: false,
            mirror_y: false,
            scale: 1.0,
            offset_x_mm: 0.0,
            offset_y_mm: 0.0,
            recenter: false,
            basting_box: None,
            merge_adjacent_shv_stops: false,
            filter_short_stitches_mm: None,
            split_long_stitches_mm: None,
        }
    }
}

impl DesignTransform {
    pub fn is_identity(&self) -> bool {
        self.rotate_deg.rem_euclid(360.0).abs() < 1e-6
            && !self.mirror_x
            && !self.mirror_y
            && (self.scale - 1.0).abs() < 1e-6
            && self.offset_x_mm.abs() < 1e-6
            && self.offset_y_mm.abs() < 1e-6
            && !self.recenter
            && self.basting_box.is_none()
            && !self.merge_adjacent_shv_stops
            && self.filter_short_stitches_mm.is_none()
            && self.split_long_stitches_mm.is_none()
    }

    pub fn has_geometry_change(&self) -> bool {
        self.rotate_deg.rem_euclid(360.0).abs() >= 1e-6
            || self.mirror_x
            || self.mirror_y
            || (self.scale - 1.0).abs() >= 1e-6
            || self.offset_x_mm.abs() >= 1e-6
            || self.offset_y_mm.abs() >= 1e-6
            || self.recenter
    }
}

/// Summary of modifications applied by [`apply_design_transform`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransformSummary {
    pub original_stitches: usize,
    pub final_stitches: usize,
    pub removed_short_stitches: usize,
    pub split_long_stitches: usize,
    pub merged_stops: usize,
    pub added_basting_stitches: usize,
}

/// Apply `tx` to `design`, returning a new [`Design`] and a [`TransformSummary`].
pub fn apply_design_transform(
    design: &Design,
    tx: &DesignTransform,
) -> Result<(Design, TransformSummary)> {
    if !tx.scale.is_finite() || tx.scale <= 0.0 {
        bail!("transform scale must be finite and positive");
    }
    if !tx.rotate_deg.is_finite() || !tx.offset_x_mm.is_finite() || !tx.offset_y_mm.is_finite() {
        bail!("transform parameters must be finite");
    }

    let original_stitches = design
        .points
        .iter()
        .filter(|p| p.command.is_drawn_stitch())
        .count();

    if tx.is_identity() {
        return Ok((
            design.clone(),
            TransformSummary {
                original_stitches,
                final_stitches: original_stitches,
                ..Default::default()
            },
        ));
    }

    let mut out = design.clone();
    let mut summary = TransformSummary {
        original_stitches,
        ..Default::default()
    };

    // 1. Geometric transform around design center.
    if tx.has_geometry_change() {
        let stats = out.stats();
        let cx = (stats.left + stats.right) as f64 * 0.5;
        let cy = (stats.bottom + stats.top) as f64 * 0.5;
        let rad = tx.rotate_deg.to_radians();
        let (sin_a, cos_a) = rad.sin_cos();

        for pt in &mut out.points {
            let mut x = (pt.x as f64 - cx) * tx.scale;
            let mut y = (pt.y as f64 - cy) * tx.scale;
            if tx.mirror_x {
                x = -x;
            }
            if tx.mirror_y {
                y = -y;
            }
            // Clockwise rotation in Cartesian (+X right, +Y up):
            let rx = x * cos_a + y * sin_a;
            let ry = -x * sin_a + y * cos_a;
            let base_x = if tx.recenter { 0.0 } else { cx };
            let base_y = if tx.recenter { 0.0 } else { cy };
            pt.x = (base_x + rx + tx.offset_x_mm * 10.0).round() as i32;
            pt.y = (base_y + ry + tx.offset_y_mm * 10.0).round() as i32;
        }
    }

    // 2. Merge adjacent stops that map to the same Designer 1 SHV palette index.
    if tx.merge_adjacent_shv_stops {
        summary.merged_stops = merge_adjacent_shv_stops(&mut out);
    }

    // 3. Filter micro-stitches below threshold (preserving endpoints & run starts).
    if let Some(min_mm) = tx.filter_short_stitches_mm
        && min_mm.is_finite()
        && min_mm > 0.0
    {
        summary.removed_short_stitches = filter_short_stitches(&mut out, min_mm.clamp(0.1, 2.0));
    }

    // 4. Split overly long stitches to avoid snagging / SHV auto-splits.
    if let Some(max_mm) = tx.split_long_stitches_mm
        && max_mm.is_finite()
        && max_mm >= 1.5
    {
        summary.split_long_stitches = split_long_stitches(&mut out, max_mm.clamp(1.5, 12.5));
    }

    // 5. Optional removable basting box as Stop #1.
    if let Some(basting) = tx.basting_box {
        summary.added_basting_stitches = prepend_basting_box(&mut out, basting);
    }

    summary.final_stitches = out
        .points
        .iter()
        .filter(|p| p.command.is_drawn_stitch())
        .count();

    Ok((out, summary))
}

fn merge_adjacent_shv_stops(design: &mut Design) -> usize {
    if design.threads.len() <= 1 {
        return 0;
    }

    // Group points by stop index.
    let mut stop_blocks: Vec<(usize, Vec<StitchPoint>)> = Vec::new();
    let mut cur_stop = 0usize;
    let mut cur_pts: Vec<StitchPoint> = Vec::new();
    let mut end_point: Option<StitchPoint> = None;

    for pt in std::mem::take(&mut design.points) {
        match pt.command {
            StitchCommand::End => {
                end_point = Some(pt);
                break;
            }
            StitchCommand::ColorChange | StitchCommand::Stop => {
                stop_blocks.push((cur_stop, std::mem::take(&mut cur_pts)));
                cur_stop = (cur_stop + 1).min(design.threads.len().saturating_sub(1));
            }
            _ => cur_pts.push(pt),
        }
    }
    if !cur_pts.is_empty() {
        stop_blocks.push((cur_stop, cur_pts));
    }

    let mut new_threads: Vec<Thread> = Vec::new();
    let mut new_points: Vec<StitchPoint> = Vec::new();
    let mut merged = 0usize;
    let mut prev_shv_idx: Option<u8> = None;

    for (t_idx, pts) in stop_blocks {
        let has_stitch = pts.iter().any(|p| p.command.is_drawn_stitch());
        if !has_stitch {
            continue;
        }
        let thread = design
            .threads
            .get(t_idx)
            .or_else(|| design.threads.first())
            .cloned()
            .unwrap_or_default();
        let shv_idx = thread.shv_color().index;

        if prev_shv_idx == Some(shv_idx) {
            merged += 1;
            // Insert a Trim/Jump transition if the next block doesn't already start with one.
            if let Some(first) = pts.first()
                && first.command.is_drawn_stitch()
            {
                new_points.push(StitchPoint {
                    x: first.x,
                    y: first.y,
                    command: StitchCommand::Trim,
                });
            }
            new_points.extend(pts);
        } else {
            if !new_threads.is_empty() {
                let cc_pos = new_points.last().map(|p| (p.x, p.y)).unwrap_or((0, 0));
                new_points.push(StitchPoint {
                    x: cc_pos.0,
                    y: cc_pos.1,
                    command: StitchCommand::ColorChange,
                });
            }
            new_threads.push(thread);
            prev_shv_idx = Some(shv_idx);
            new_points.extend(pts);
        }
    }

    if let Some(end) = end_point {
        new_points.push(end);
    } else if let Some(last) = new_points.last().cloned() {
        new_points.push(StitchPoint {
            x: last.x,
            y: last.y,
            command: StitchCommand::End,
        });
    }

    if !new_threads.is_empty() {
        design.threads = new_threads;
    }
    design.points = new_points;
    merged
}

fn filter_short_stitches(design: &mut Design, min_mm: f64) -> usize {
    let min_units = min_mm * 10.0;
    let pts = std::mem::take(&mut design.points);
    let len = pts.len();
    let mut out = Vec::with_capacity(len);
    let mut removed = 0usize;
    let mut last_stitch: Option<(i32, i32)> = None;
    let mut run_index = 0usize;

    for (idx, pt) in pts.iter().enumerate() {
        match pt.command {
            StitchCommand::Stitch => {
                let is_run_end = !pts
                    .get(idx + 1)
                    .is_some_and(|next| next.command.is_drawn_stitch());
                if let Some((px, py)) = last_stitch {
                    let dist = ((pt.x - px) as f64).hypot((pt.y - py) as f64);
                    // Keep the opening anchor, the closing endpoint, and anything >= min_mm.
                    if dist < min_units && run_index >= 1 && !is_run_end {
                        removed += 1;
                        continue;
                    }
                }
                last_stitch = Some((pt.x, pt.y));
                run_index += 1;
                out.push(pt.clone());
            }
            _ => {
                last_stitch = None;
                run_index = 0;
                out.push(pt.clone());
            }
        }
    }
    design.points = out;
    removed
}

fn split_long_stitches(design: &mut Design, max_mm: f64) -> usize {
    let max_units = max_mm * 10.0;
    let pts = std::mem::take(&mut design.points);
    let mut out = Vec::with_capacity(pts.len());
    let mut split_count = 0usize;
    let mut prev: Option<(i32, i32)> = None;

    for pt in pts {
        match pt.command {
            StitchCommand::Stitch => {
                if let Some((px, py)) = prev {
                    let dist = ((pt.x - px) as f64).hypot((pt.y - py) as f64);
                    if dist > max_units {
                        let pieces = (dist / max_units).ceil().max(2.0) as usize;
                        split_count += 1;
                        for k in 1..pieces {
                            let t = k as f64 / pieces as f64;
                            out.push(StitchPoint {
                                x: (px as f64 + (pt.x - px) as f64 * t).round() as i32,
                                y: (py as f64 + (pt.y - py) as f64 * t).round() as i32,
                                command: StitchCommand::Stitch,
                            });
                        }
                    }
                }
                prev = Some((pt.x, pt.y));
                out.push(pt);
            }
            StitchCommand::Jump | StitchCommand::Trim => {
                prev = Some((pt.x, pt.y));
                out.push(pt);
            }
            _ => {
                prev = None;
                out.push(pt);
            }
        }
    }
    design.points = out;
    split_count
}

fn prepend_basting_box(design: &mut Design, opts: BastingBoxOptions) -> usize {
    let stats = design.stats();
    if stats.stitches == 0 {
        return 0;
    }
    let margin = (opts.margin_mm.clamp(1.0, 25.0) * 10.0).round() as i32;
    let step = (opts.stitch_length_mm.clamp(3.0, 10.0) * 10.0).round().max(10.0);

    let left = stats.left - margin;
    let right = stats.right + margin;
    let bottom = stats.bottom - margin;
    let top = stats.top + margin;

    let corners = [(left, top), (right, top), (right, bottom), (left, bottom), (left, top)];
    let mut box_pts: Vec<StitchPoint> = vec![
        StitchPoint {
            x: corners[0].0,
            y: corners[0].1,
            command: StitchCommand::Jump,
        },
        StitchPoint {
            x: corners[0].0,
            y: corners[0].1,
            command: StitchCommand::Stitch,
        },
        // Small 1 mm anchor back-tack so the basting thread doesn't pull loose while sewing.
        StitchPoint {
            x: corners[0].0 + 10,
            y: corners[0].1,
            command: StitchCommand::Stitch,
        },
        StitchPoint {
            x: corners[0].0,
            y: corners[0].1,
            command: StitchCommand::Stitch,
        },
    ];

    for edge in corners.windows(2) {
        let (x0, y0) = edge[0];
        let (x1, y1) = edge[1];
        let dist = ((x1 - x0) as f64).hypot((y1 - y0) as f64);
        let segs = (dist / step).ceil().max(1.0) as usize;
        for k in 1..=segs {
            let t = k as f64 / segs as f64;
            box_pts.push(StitchPoint {
                x: (x0 as f64 + (x1 - x0) as f64 * t).round() as i32,
                y: (y0 as f64 + (y1 - y0) as f64 * t).round() as i32,
                command: StitchCommand::Stitch,
            });
        }
    }
    let added = box_pts.iter().filter(|p| p.command.is_drawn_stitch()).count();

    box_pts.push(StitchPoint {
        x: corners[0].0,
        y: corners[0].1,
        command: StitchCommand::ColorChange,
    });

    // Ensure the main design starts with a Jump if it began directly with a Stitch.
    if let Some(first) = design.points.first()
        && first.command.is_drawn_stitch()
    {
        box_pts.push(StitchPoint {
            x: first.x,
            y: first.y,
            command: StitchCommand::Jump,
        });
    }

    let basting_thread = Thread::from_parts(
        Some("#94a3b8".to_owned()),
        Some("Basting Box".to_owned()),
        None,
        None,
    );
    design.threads.insert(0, basting_thread);
    box_pts.append(&mut design.points);
    design.points = box_pts;
    added
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shv::{ShvOptions, build_shv, validate_generated_shv};

    #[test]
    fn rotate_90_fits_landscape_design_into_large_hoop() {
        // 200 x 120 mm landscape design -> exceeds 150x240 & 150x360 width!
        let design = Design {
            name: "Wide".to_owned(),
            threads: vec![Thread::from_parts(Some("#0e5fbb".to_owned()), None, None, None)],
            points: vec![
                StitchPoint { x: -1000, y: -600, command: StitchCommand::Jump },
                StitchPoint { x: -1000, y: -600, command: StitchCommand::Stitch },
                StitchPoint { x: 1000, y: 600, command: StitchCommand::Stitch },
                StitchPoint { x: 1000, y: 600, command: StitchCommand::End },
            ],
        };
        let pre = design.preflight();
        assert!(!pre.fits_large_150x240);
        assert_eq!(pre.fits_rotated_90_hoop.as_deref(), Some("150x240"));

        let (rotated, _) = apply_design_transform(
            &design,
            &DesignTransform {
                rotate_deg: 90.0,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(rotated.preflight().fits_large_150x240);
        let stats = rotated.stats();
        assert_eq!(stats.width, 1200);
        assert_eq!(stats.height, 2000);
    }

    #[test]
    fn cleanup_merges_duplicate_stops_filters_micros_splits_long_and_adds_basting() {
        let design = Design {
            name: "Messy".to_owned(),
            threads: vec![
                Thread::from_parts(Some("#f20000".to_owned()), None, None, None),
                Thread::from_parts(Some("#ec1515".to_owned()), None, None, None), // same SHV Red (#3)
            ],
            points: vec![
                StitchPoint { x: 0, y: 0, command: StitchCommand::Jump },
                StitchPoint { x: 0, y: 0, command: StitchCommand::Stitch },
                StitchPoint { x: 1, y: 0, command: StitchCommand::Stitch }, // 0.1 mm micro
                StitchPoint { x: 2, y: 0, command: StitchCommand::Stitch }, // 0.1 mm micro
                StitchPoint { x: 110, y: 0, command: StitchCommand::Stitch }, // 10.8 mm long
                StitchPoint { x: 110, y: 0, command: StitchCommand::ColorChange },
                StitchPoint { x: 110, y: 40, command: StitchCommand::Jump },
                StitchPoint { x: 110, y: 40, command: StitchCommand::Stitch },
                StitchPoint { x: 0, y: 40, command: StitchCommand::Stitch }, // 11.0 mm long
                StitchPoint { x: 0, y: 40, command: StitchCommand::End },
            ],
        };
        assert_eq!(design.preflight().duplicate_adjacent_shv_stops, vec![2]);
        assert!(design.preflight().long_stitch_count_7mm >= 2);

        let (cleaned, summary) = apply_design_transform(
            &design,
            &DesignTransform {
                merge_adjacent_shv_stops: true,
                filter_short_stitches_mm: Some(0.35),
                split_long_stitches_mm: Some(6.5),
                basting_box: Some(BastingBoxOptions::default()),
                ..Default::default()
            },
        )
        .unwrap();

        assert_eq!(summary.merged_stops, 1);
        assert!(summary.removed_short_stitches >= 2);
        assert_eq!(summary.split_long_stitches, 2);
        assert!(summary.added_basting_stitches >= 12);
        assert_eq!(cleaned.threads.len(), 2); // Basting Box + merged Red
        assert_eq!(cleaned.threads[0].display_name(), "Basting Box");
        assert!(cleaned.preflight().duplicate_adjacent_shv_stops.is_empty());
        assert_eq!(cleaned.preflight().long_stitch_count_7mm, 0);

        let shv = build_shv(&cleaned, &ShvOptions::default()).unwrap();
        validate_generated_shv(&shv).unwrap();
    }
}
