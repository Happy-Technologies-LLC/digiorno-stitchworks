//! Spatial needle-penetration density analysis for embroidery preflight & 2D heatmaps.
//!
//! Uses a `0.5 mm` sub-grid with a `2×2` (`1.0 mm × 1.0 mm`) sliding window so dense
//! needle clusters straddling integer millimetre boundaries are never under-counted.

use crate::model::{Design, StitchCommand};
use serde::{Deserialize, Serialize};

/// Thresholds (needle penetrations per `1.0 mm × 1.0 mm` window).
pub const DENSITY_WARNING_PER_MM2: u32 = 18;
pub const DENSITY_CRITICAL_PER_MM2: u32 = 28;

const SUBCELL_MM: f64 = 0.5;
const MAX_GRID_DIM: usize = 900;

/// One localized high-density hotspot on the design.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DensityHotspot {
    pub x_mm: f64,
    pub y_mm: f64,
    pub penetrations_per_mm2: u32,
    pub distinct_stops: u32,
    pub sample_point_index: usize,
}

/// Spatial needle-penetration density grid + hotspot summary.
#[derive(Debug, Clone)]
pub struct DensityMap {
    /// Lower-left corner `(min_x_mm, min_y_mm)` of the grid in centered Cartesian mm.
    pub origin_mm: (f64, f64),
    /// Sub-cell step in mm (normally `0.5 mm`, larger only for gigantic designs).
    pub cell_mm: f64,
    pub cols: usize,
    pub rows: usize,
    /// `cols * rows` 1 mm² sliding-window needle counts (row-major, `+Y` up).
    pub window_counts: Vec<u16>,
    pub peak_per_mm2: u32,
    pub peak_at_mm: Option<(f64, f64)>,
    pub peak_point_index: Option<usize>,
    pub warning_cells: usize,
    pub critical_cells: usize,
    pub multi_stop_overlap_mm2: f64,
    pub hotspots: Vec<DensityHotspot>,
}

impl DensityMap {
    /// Analyze needle penetrations across `design`.
    pub fn from_design(design: &Design) -> Self {
        let mut min_x = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        let mut stitch_count = 0usize;

        for pt in &design.points {
            if matches!(pt.command, StitchCommand::End) {
                break;
            }
            if pt.command.is_drawn_stitch() {
                let x = pt.x as f64 * 0.1;
                let y = pt.y as f64 * 0.1;
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
                stitch_count += 1;
            }
        }

        if stitch_count == 0 || !min_x.is_finite() {
            return Self {
                origin_mm: (0.0, 0.0),
                cell_mm: SUBCELL_MM,
                cols: 0,
                rows: 0,
                window_counts: Vec::new(),
                peak_per_mm2: 0,
                peak_at_mm: None,
                peak_point_index: None,
                warning_cells: 0,
                critical_cells: 0,
                multi_stop_overlap_mm2: 0.0,
                hotspots: Vec::new(),
            };
        }

        let span_x = (max_x - min_x).max(SUBCELL_MM);
        let span_y = (max_y - min_y).max(SUBCELL_MM);
        let cell_mm = SUBCELL_MM
            .max(span_x / (MAX_GRID_DIM as f64 - 2.0))
            .max(span_y / (MAX_GRID_DIM as f64 - 2.0));
        let origin_x = min_x - cell_mm;
        let origin_y = min_y - cell_mm;
        let cols = ((span_x / cell_mm).ceil() as usize + 3).min(MAX_GRID_DIM);
        let rows = ((span_y / cell_mm).ceil() as usize + 3).min(MAX_GRID_DIM);
        let total_cells = cols * rows;

        let mut counts = vec![0u16; total_cells];
        let mut stop_masks = vec![0u64; total_cells];
        let mut sample_idx = vec![usize::MAX; total_cells];

        let mut stop_idx = 0usize;
        for (pt_idx, pt) in design.points.iter().enumerate() {
            match pt.command {
                StitchCommand::End => break,
                StitchCommand::ColorChange | StitchCommand::Stop => {
                    stop_idx = stop_idx.saturating_add(1);
                }
                StitchCommand::Stitch => {
                    let x = pt.x as f64 * 0.1;
                    let y = pt.y as f64 * 0.1;
                    let col = (((x - origin_x) / cell_mm).floor() as isize)
                        .clamp(0, cols as isize - 1) as usize;
                    let row = (((y - origin_y) / cell_mm).floor() as isize)
                        .clamp(0, rows as isize - 1) as usize;
                    let idx = row * cols + col;
                    counts[idx] = counts[idx].saturating_add(1);
                    stop_masks[idx] |= 1u64 << (stop_idx % 64);
                    sample_idx[idx] = pt_idx;
                }
                _ => {}
            }
        }

        // Compute 1.0 mm² window counts (2×2 sub-cells when cell_mm == 0.5 mm; normalized otherwise).
        let window_area_mm2 = (2.0 * cell_mm) * (2.0 * cell_mm);
        let norm_scale = 1.0 / window_area_mm2;
        let mut window_counts = vec![0u16; total_cells];
        let mut peak_per_mm2 = 0u32;
        let mut peak_at_mm = None;
        let mut peak_point_index = None;
        let mut warning_cells = 0usize;
        let mut critical_cells = 0usize;
        let mut multi_stop_cells = 0usize;
        let mut candidates: Vec<DensityHotspot> = Vec::new();

        for row in 0..rows {
            let r1 = (row + 1).min(rows - 1);
            for col in 0..cols {
                let c1 = (col + 1).min(cols - 1);
                let idx = row * cols + col;
                if stop_masks[idx].count_ones() >= 2 {
                    multi_stop_cells += 1;
                }
                let raw_sum = if r1 != row && c1 != col {
                    counts[idx] as u32
                        + counts[row * cols + c1] as u32
                        + counts[r1 * cols + col] as u32
                        + counts[r1 * cols + c1] as u32
                } else {
                    counts[idx] as u32
                };
                let density = if (norm_scale - 1.0).abs() < 1e-6 {
                    raw_sum
                } else {
                    (raw_sum as f64 * norm_scale).round() as u32
                };
                window_counts[idx] = density.min(u16::MAX as u32) as u16;

                if density == 0 {
                    continue;
                }
                let cx = origin_x + (col as f64 + 1.0) * cell_mm;
                let cy = origin_y + (row as f64 + 1.0) * cell_mm;
                let pt_sample = [
                    sample_idx[idx],
                    sample_idx[row * cols + c1],
                    sample_idx[r1 * cols + col],
                    sample_idx[r1 * cols + c1],
                ]
                .into_iter()
                .find(|&s| s != usize::MAX)
                .unwrap_or(0);

                if density > peak_per_mm2 {
                    peak_per_mm2 = density;
                    peak_at_mm = Some((cx, cy));
                    peak_point_index = Some(pt_sample);
                }
                if density >= DENSITY_WARNING_PER_MM2 {
                    warning_cells += 1;
                    if density >= DENSITY_CRITICAL_PER_MM2 {
                        critical_cells += 1;
                    }
                    let mask = stop_masks[idx]
                        | stop_masks[row * cols + c1]
                        | stop_masks[r1 * cols + col]
                        | stop_masks[r1 * cols + c1];
                    candidates.push(DensityHotspot {
                        x_mm: cx,
                        y_mm: cy,
                        penetrations_per_mm2: density,
                        distinct_stops: mask.count_ones(),
                        sample_point_index: pt_sample,
                    });
                }
            }
        }

        // Non-maximum suppression: keep the strongest distinct hotspots separated by >= 2.5 mm.
        candidates.sort_by(|a, b| b.penetrations_per_mm2.cmp(&a.penetrations_per_mm2));
        let mut hotspots: Vec<DensityHotspot> = Vec::new();
        for cand in candidates {
            let too_close = hotspots.iter().any(|h| {
                let dx = h.x_mm - cand.x_mm;
                let dy = h.y_mm - cand.y_mm;
                dx * dx + dy * dy < 2.5 * 2.5
            });
            if !too_close {
                hotspots.push(cand);
                if hotspots.len() >= 16 {
                    break;
                }
            }
        }

        let multi_stop_overlap_mm2 = multi_stop_cells as f64 * (cell_mm * cell_mm);

        Self {
            origin_mm: (origin_x, origin_y),
            cell_mm,
            cols,
            rows,
            window_counts,
            peak_per_mm2,
            peak_at_mm,
            peak_point_index,
            warning_cells,
            critical_cells,
            multi_stop_overlap_mm2,
            hotspots,
        }
    }

    /// Look up the local needle density (penetrations per mm²) at `(x_mm, y_mm)`.
    pub fn density_at_mm(&self, x_mm: f64, y_mm: f64) -> u32 {
        if self.cols == 0 || self.rows == 0 {
            return 0;
        }
        let col = ((x_mm - self.origin_mm.0) / self.cell_mm - 0.5).round() as isize;
        let row = ((y_mm - self.origin_mm.1) / self.cell_mm - 0.5).round() as isize;
        if col < 0 || row < 0 || col >= self.cols as isize || row >= self.rows as isize {
            return 0;
        }
        self.window_counts[row as usize * self.cols + col as usize] as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{StitchPoint, Thread};

    #[test]
    fn detects_stacked_needle_buildup_and_multi_stop_overlap() {
        let mut points = Vec::new();
        // 15 stitches in color 1 inside a 0.6 x 0.6 mm box around (5.0, 2.0) mm
        for i in 0..15 {
            points.push(StitchPoint {
                x: 48 + (i % 4),
                y: 18 + (i / 4),
                command: StitchCommand::Stitch,
            });
        }
        points.push(StitchPoint {
            x: 50,
            y: 20,
            command: StitchCommand::ColorChange,
        });
        // 15 more stitches in color 2 directly on top of the same patch!
        for i in 0..15 {
            points.push(StitchPoint {
                x: 48 + (i % 4),
                y: 18 + (i / 4),
                command: StitchCommand::Stitch,
            });
        }
        points.push(StitchPoint {
            x: 50,
            y: 20,
            command: StitchCommand::End,
        });
        let design = Design {
            name: "Buildup".to_owned(),
            threads: vec![
                Thread::from_parts(Some("#ff0000".to_owned()), None, None, None),
                Thread::from_parts(Some("#0000ff".to_owned()), None, None, None),
            ],
            points,
        };
        let map = DensityMap::from_design(&design);
        assert!(map.peak_per_mm2 >= 28, "peak was {}", map.peak_per_mm2);
        assert!(!map.hotspots.is_empty());
        assert_eq!(map.hotspots[0].distinct_stops, 2);
        assert!(map.multi_stop_overlap_mm2 > 0.0);
        assert!(map.density_at_mm(5.0, 2.0) >= 20);
        assert_eq!(map.density_at_mm(40.0, 40.0), 0);
    }
}
