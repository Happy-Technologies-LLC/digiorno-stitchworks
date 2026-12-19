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
    pub fn build(design: &Design, steps: &[ShvStep], thread_indices: &[usize]) -> Self {
        let colors: Vec<_> = (0..design.threads.len())
            .map(|idx| crate::gui::thread_color(design, idx, true).to_array())
            .collect();
        let mut scene = Self {
            bounds: Rect::NOTHING,
            stitches: Vec::with_capacity(steps.len()),
            counts: Vec::with_capacity(steps.len() + 1),
        };
        scene.counts.push(0);
        for step in steps {
            let end = step.point_end;
            // A jump positions the needle for the *next* stitch. A color stop
            // breaks the path, just as it does in the 2D inspector.
            if step.kind == ShvStepKind::Stitch && end >= 2 {
                let a = &design.points[end - 2];
                let b = &design.points[end - 1];
                if a.command.is_positioning_move() && (a.x != b.x || a.y != b.y) {
                    let start = pos2(a.x as f32, a.y as f32) * 0.1;
                    let finish = pos2(b.x as f32, b.y as f32) * 0.1;
                    scene.bounds.extend_with(start);
                    scene.bounds.extend_with(finish);
                    scene.stitches.push(Stitch {
                        ends: [start.x, start.y, finish.x, finish.y],
                        lift: [0.0; 3],
                        color: colors[step.stop_index],
                        source_thread: thread_indices[step.stop_index] as u32,
                    });
                }
            }
            scene.counts.push(scene.stitches.len() as u32);
        }
        if scene.stitches.is_empty() {
            scene.bounds = Rect::from_center_size(Pos2::ZERO, Vec2::splat(10.0));
        } else {
            layer_stitches(&mut scene.stitches, scene.bounds);
        }
        scene
    }
}

/// Approximate the pile of compressed thread under each third of a stitch.
/// Count a crossing once per cell and skip shared needle holes. The grid is
/// bounded even for a file with very long jumps between embroidered regions.
fn layer_stitches(stitches: &mut [Stitch], bounds: Rect) {
    let cell = 0.2_f32.max(bounds.size().max_elem() / 2048.0);
    let width = (bounds.width() / cell).ceil() as usize + 1;
    let height = (bounds.height() / cell).ceil() as usize + 1;
    let mut layers = vec![0u8; width * height];
    for stitch in stitches {
        let [x, y, u, v] = stitch.ends;
        let start = pos2(x, y) - bounds.min;
        let delta = Vec2::new(u - x, v - y);
        let samples = (delta.length() / (cell * 0.6)).ceil() as usize;
        let mut last = None;
        for i in 1..samples {
            let t = i as f32 / samples as f32;
            let p = (start + delta * t) / cell;
            let index = p.y.round() as usize * width + p.x.round() as usize;
            if last == Some(index) {
                continue;
            }
            last = Some(index);
            let n = &mut layers[index];
            let lift = &mut stitch.lift[i * 3 / samples];
            *lift = lift.max(*n as f32 * 0.115);
            *n = (*n + 1).min(5);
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
        let scene = Scene::build(&design, &steps, &[2, 4]);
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
    fn empty_path_still_has_a_finite_cloth_view() {
        let scene = Scene::build(
            &Design {
                name: String::new(),
                points: vec![],
                threads: vec![],
            },
            &[],
            &[],
        );
        assert_eq!(scene.counts, [0]);
        assert!(scene.stitches.is_empty());
        assert!(scene.bounds.is_finite() && scene.bounds.is_positive());
    }
}
