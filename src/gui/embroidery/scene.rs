//! Turn the decoded machine path into one GPU instance per piece of top thread.
//! Positions and heights are in millimetres, with +Y up and the cloth at Z = 0.

use crate::model::Design;
use crate::shv::{ShvStep, ShvStepKind};
use egui::{Pos2, Rect, Vec2, pos2};

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct Stitch {
    pub(super) ends: [f32; 4],
    pub(super) lift: [f32; 3],
    pub(super) color: [u8; 4],
    pub(super) source_thread: u32,
}

pub(super) struct Scene {
    pub bounds: Rect,
    pub stitches: Vec<Stitch>,
    /// Includes the empty frame and every non-sewing step, for exact playback.
    pub counts: Vec<u32>,
}

impl Scene {
    /// `travel` also lays down the untrimmed thread carried between two parts
    /// of the same color stop. It keeps its place in the sewing order, so
    /// later stitches bury it.
    pub fn build(
        design: &Design,
        steps: &[ShvStep],
        thread_indices: &[usize],
        travel: bool,
    ) -> Self {
        let colors: Vec<_> = (0..design.threads.len())
            .map(|idx| crate::gui::thread_color(design, idx, true).to_array())
            .collect();
        let mut scene = Self {
            bounds: Rect::NOTHING,
            stitches: Vec::with_capacity(steps.len()),
            counts: Vec::with_capacity(steps.len() + 1),
        };
        scene.counts.push(0);
        let mut last_sewn: Option<(usize, Pos2)> = None;
        for step in steps {
            let end = step.point_end;
            // A jump positions the needle for the *next* stitch. A color stop
            // breaks the path, just as it does in the 2D inspector.
            if step.kind == ShvStepKind::Stitch && end >= 2 {
                let a = &design.points[end - 2];
                let b = &design.points[end - 1];
                let start = pos2(a.x as f32, a.y as f32) * 0.1;
                let finish = pos2(b.x as f32, b.y as f32) * 0.1;
                let mut lay = |from: Pos2, to: Pos2| {
                    if from != to {
                        scene.bounds.extend_with(from);
                        scene.bounds.extend_with(to);
                        scene.stitches.push(Stitch {
                            ends: [from.x, from.y, to.x, to.y],
                            lift: [0.0; 3],
                            color: colors[step.stop_index],
                            source_thread: thread_indices[step.stop_index] as u32,
                        });
                    }
                };
                if a.command.is_positioning_move() {
                    // The moves from and back to the origin, and between
                    // color stops, leave no thread across the design.
                    if travel
                        && let Some((stop, from)) = last_sewn
                        && stop == step.stop_index
                    {
                        lay(from, start);
                    }
                    lay(start, finish);
                }
                last_sewn = Some((step.stop_index, finish));
            }
            scene.counts.push(scene.stitches.len() as u32);
        }
        if scene.stitches.is_empty() {
            scene.bounds = Rect::from_center_size(Pos2::ZERO, Vec2::splat(10.0));
        }
        scene
    }

    /// Resolve crossings once before upload. Read the entire footprint
    /// before writing it so a thread can never raise itself.
    pub(super) fn layer_stitches(&mut self, radius: f32) {
        // Leave room for the crown and tube radius below the 1 mm clip plane.
        const MAX_LIFT: f32 = 0.65;
        let bounds = self.bounds;
        let cell = 0.2_f32.max(bounds.size().max_elem() / 2048.0);
        let width = (bounds.width() / cell).ceil() as usize + 1;
        let height = (bounds.height() / cell).ceil() as usize + 1;
        let mut pile = vec![0.0_f32; width * height];
        for stitch in &mut self.stitches {
            let [x, y, u, v] = stitch.ends;
            let start = pos2(x, y) - bounds.min;
            let delta = Vec2::new(u - x, v - y);
            let samples = (delta.length() / (cell * 0.6)).ceil() as usize;
            // Skip shared needle holes. Match the smooth blend between
            // lift controls in thread_vertex, including its flat ends.
            let footprint = (1..samples).map(|i| {
                let t = i as f32 / samples as f32;
                let p = (start + delta * t) / cell;
                let index = p.y.round() as usize * width + p.x.round() as usize;
                let edge = if t < 0.5 { 0 } else { 2 };
                let f = ((t.min(1.0 - t) - 0.08) / 0.42).clamp(0.0, 1.0);
                let mid = f * f * (3.0 - 2.0 * f);
                // Express the changing crown in lift units. The constant
                // tube radius cancels when comparing two thread surfaces.
                let crown = radius * 0.38 * (4.0 * t * (1.0 - t)) / 0.88;
                (index, edge, mid, crown)
            });
            let lift = &mut stitch.lift;
            for (index, edge, mid, crown) in footprint.clone() {
                let a = 1.0 - mid;
                let gap = pile[index] - (crown + a * lift[edge] + mid * lift[1]);
                if gap > 0.0 {
                    // Smallest adjustment of the two controls that clears
                    // this crossing. Limit the pile of densely packed fills.
                    let correction = gap / (a * a + mid * mid);
                    lift[edge] = (lift[edge] + a * correction).min(MAX_LIFT);
                    lift[1] = (lift[1] + mid * correction).min(MAX_LIFT);
                }
            }
            for (index, edge, mid, crown) in footprint {
                let support = (1.0 - mid) * lift[edge] + mid * lift[1];
                let clearance = 0.115_f32.min((MAX_LIFT - support) * 0.5);
                pile[index] = pile[index].max(crown + support + clearance);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{StitchCommand::*, StitchPoint, Thread};
    use crate::shv::{build_shv_with_threads, decode_stitch_path, validate_generated_shv};

    #[test]
    fn playback_omits_travel_and_uses_source_threads_and_overrides() {
        let source = Design {
            name: "Cross".into(),
            threads: vec![
                Thread::from_parts(Some("#123456".into()), None, None, None),
                Thread::from_parts(Some("#009900".into()), None, None, None)
                    .with_shv_override(3)
                    .unwrap(),
            ],
            points: [
                (-20, 0, Jump),
                (20, 0, Stitch),
                (20, 0, Stitch),
                (20, 0, ColorChange),
                (0, -20, Jump),
                (0, 20, Stitch),
                (0, 20, End),
            ]
            .into_iter()
            .map(|(x, y, command)| StitchPoint { x, y, command })
            .collect(),
        };
        let (bytes, _) = build_shv_with_threads(&source, &Default::default()).unwrap();
        let report = validate_generated_shv(&bytes).unwrap();
        let (mut design, steps) = decode_stitch_path(&bytes, &report);
        design.threads = source.threads;
        let mut scene = Scene::build(&design, &steps, &[2, 4], false);
        scene.layer_stitches(0.18);
        // Each jump includes a trim. The repeated stitch and final return
        // to the origin also advance playback without creating geometry.
        assert_eq!(scene.counts, [0, 0, 0, 1, 1, 1, 1, 2, 2, 2]);
        assert_eq!(scene.stitches.len(), 2);
        let a = scene.stitches[0];
        let b = scene.stitches[1];
        assert_eq!(a.ends, [-2.0, 0.0, 2.0, 0.0]);
        assert_eq!(b.ends, [0.0, -2.0, 0.0, 2.0]);
        assert_eq!(a.source_thread, 2);
        assert_eq!(b.source_thread, 4);
        assert_eq!(a.color, [0x12, 0x34, 0x56, 255]);
        assert_eq!(b.color, [235, 0, 0, 255]);
        assert_eq!(a.lift, [0.0; 3]);
        assert!(b.lift[1] > 0.0);
    }

    #[test]
    fn travel_connects_parts_of_one_stop_in_sewing_order() {
        let source = Design {
            name: "Travel".into(),
            threads: vec![
                Thread::from_parts(Some("#123456".into()), None, None, None),
                Thread::from_parts(Some("#009900".into()), None, None, None),
            ],
            points: [
                (-40, 0, Jump),
                (-20, 0, Stitch),
                (20, 0, Jump),
                (40, 0, Stitch),
                (40, 0, ColorChange),
                (0, -20, Jump),
                (0, 20, Stitch),
                (0, 20, End),
            ]
            .into_iter()
            .map(|(x, y, command)| StitchPoint { x, y, command })
            .collect(),
        };
        let (bytes, _) = build_shv_with_threads(&source, &Default::default()).unwrap();
        let report = validate_generated_shv(&bytes).unwrap();
        let (design, steps) = decode_stitch_path(&bytes, &report);
        let ends = |travel| -> Vec<_> {
            let scene = Scene::build(&design, &steps, &[0, 1], travel);
            assert_eq!(scene.counts.len(), steps.len() + 1);
            assert_eq!(*scene.counts.last().unwrap() as usize, scene.stitches.len());
            scene.stitches.iter().map(|s| s.ends).collect()
        };
        let first = [-4.0, 0.0, -2.0, 0.0];
        let second = [2.0, 0.0, 4.0, 0.0];
        let crossing = [0.0, -2.0, 0.0, 2.0];
        assert_eq!(ends(false), [first, second, crossing]);
        assert_eq!(ends(true), [first, [-2.0, 0.0, 2.0, 0.0], second, crossing]);
    }

    #[test]
    fn a_raised_span_supports_a_later_crossing_in_a_different_cell() {
        let line = |ends| super::Stitch {
            ends,
            lift: [0.0; 3],
            color: [0; 4],
            source_thread: 0,
        };
        let mut scene = Scene {
            bounds: Rect::from_center_size(Pos2::ZERO, Vec2::splat(6.0)),
            counts: vec![0, 1, 2, 3],
            stitches: vec![
                line([-0.2, -3.0, -0.2, 3.0]),
                line([-3.0, 0.0, 3.0, 0.0]),
                line([0.2, -3.0, 0.2, 3.0]),
            ],
        };
        scene.layer_stitches(0.18);
        let bridge = scene.stitches[1].lift[1];
        assert!(bridge > 0.1);
        assert!(scene.stitches[2].lift[1] > bridge + 0.08);
    }

    #[test]
    fn empty_path_still_has_a_finite_cloth_view() {
        let scene = Scene::build(
            &Design {
                name: String::new(),
                points: vec![],
                threads: vec![],
            },
            &[],
            &[],
            false,
        );
        assert_eq!(scene.counts, [0]);
        assert!(scene.stitches.is_empty());
        assert!(scene.bounds.is_finite() && scene.bounds.is_positive());
    }
}
