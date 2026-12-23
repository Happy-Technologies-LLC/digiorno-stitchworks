//! Night Court's editable masters use SVG coordinates with the baseline at 0.
//! Group transforms arrange the specimen sheet only. Letter positions use the
//! local paths, with a default lowercase join at (0, -26).
use super::{GlyphDef, GlyphStroke};
use crate::svg::parse::flatten_bezpath;
use kurbo::{Affine, BezPath, CubicBez, ParamCurve, ParamCurveDeriv, PathEl, Point, Vec2};
use std::collections::BTreeMap;
use std::sync::LazyLock;

const UNIT: f64 = 10.0 / 92.0;

#[derive(Clone, Copy, PartialEq)]
enum Role {
    Body,
    /// Sewn as drawn at the start of a word, otherwise blended into the
    /// preceding exit.
    Start,
    Exit,
}

struct Master {
    advance: f64,
    /// What a preceding exit continues into: a lead-in or a start stroke.
    entry: Option<BezPath>,
    columns: Vec<(BezPath, Role)>,
}

fn has_exit(ch: char) -> bool {
    MASTERS
        .get(&ch)
        .is_some_and(|m| m.columns.iter().any(|(_, role)| *role == Role::Exit))
}

static MASTERS: LazyLock<BTreeMap<char, Master>> = LazyLock::new(|| {
    let svg = include_str!("../../../assets/fonts/night-court.svg");
    let doc = roxmltree::Document::parse(svg).expect("embedded script font");
    doc.root_element()
        .children()
        .filter_map(|g| {
            let ch = g.attribute("data-char")?.chars().next()?;
            let advance = g.attribute("data-advance").unwrap().parse::<f64>().unwrap() * UNIT;
            let mut entry = None;
            let columns = g
                .children()
                .filter_map(|p| {
                    let mut path = BezPath::from_svg(p.attribute("d")?).unwrap();
                    path.apply_affine(Affine::scale_non_uniform(UNIT, -UNIT));
                    match p.attribute("data-join") {
                        // An entry belongs to the preceding exit, never to a standalone glyph.
                        Some("entry") => {
                            assert!(entry.replace(path).is_none(), "duplicate entry for {ch}");
                            None
                        }
                        Some("start") => {
                            let first = entry.replace(path.clone()).is_none();
                            assert!(first, "duplicate entry for {ch}");
                            Some((path, Role::Start))
                        }
                        Some("exit") => Some((path, Role::Exit)),
                        None => Some((path, Role::Body)),
                        Some(role) => panic!("unknown join {role} for {ch}"),
                    }
                })
                .collect();
            Some((
                ch,
                Master {
                    advance,
                    entry,
                    columns,
                },
            ))
        })
        .collect()
});

// Replace the overlapping last/first curves with one smooth centerline and
// build both rails from it, easing the width between the two strokes. Bending
// the rails separately would pinch the column in a tight turn. The entry's
// first rung and the rest of its rails stay attached.
fn connect(exit: &BezPath, entry: &BezPath) -> BezPath {
    let mut from = exit.subpaths();
    let mut to = entry.subpaths();
    let tails = [from.next().unwrap(), from.next().unwrap()];
    let mut heads = [to.next().unwrap(), to.next().unwrap()];

    let starts = tails.map(|tail| {
        let [.., PathEl::CurveTo(_, before, start), PathEl::CurveTo(..)] = *tail else {
            panic!("script exit needs two final cubic curves");
        };
        (start, (start - before).normalize())
    });
    let mut ends = heads.map(|head| {
        let [
            PathEl::MoveTo(_),
            PathEl::CurveTo(_, _, end),
            PathEl::CurveTo(after, ..),
            ..,
        ] = *head
        else {
            panic!("script entry needs two initial cubic curves");
        };
        (end, (after - end).normalize())
    });
    // The two glyphs need not list their rails in the same order. Match them
    // by the side of travel, which holds however far the stroke turns.
    let side = |[(a, u), (b, v)]: [(Point, Vec2); 2]| (u + v).cross(b - a);
    if side(starts) * side(ends) < 0.0 {
        heads.swap(0, 1);
        ends.swap(0, 1);
    }
    // Center, heading, and the half-width vector relative to that heading.
    let [(p0, t0, h0), (p1, t1, h1)] = [starts, ends].map(|[(a, u), (b, v)]| {
        let heading = (u + v).normalize();
        let half = (b - a) * 0.5;
        let across = Vec2::new(heading.dot(half), heading.cross(half));
        (a.midpoint(b), heading, across)
    });
    // Handle length of a circular arc with the same turn: a third of the
    // distance when straight, and fuller as the stroke doubles back.
    let turn = t0.dot(t1).clamp(-1.0, 1.0).acos().clamp(0.01, 2.8);
    let handle = p0.distance(p1) * (turn / 4.0).tan() / (turn / 2.0).sin() * (2.0 / 3.0);
    let center = CubicBez::new(p0, p0 + t0 * handle, p1 - t1 * handle, p1);
    let slope = center.deriv();
    let rail = |side: f64, t: f64| {
        let u = slope.eval(t).to_vec2().normalize();
        let h = h0.lerp(h1, t) * side;
        center.eval(t) + u * h.x + Vec2::new(-u.y, u.x) * h.y
    };

    const PIECES: usize = 4;
    let mut joined = BezPath::new();
    for (side, tail, head) in [(-1.0, tails[0], heads[0]), (1.0, tails[1], heads[1])] {
        joined.extend(tail[..tail.len() - 1].iter().copied());
        let step = 1.0 / PIECES as f64;
        let velocity = |t: f64| {
            let (lo, hi) = ((t - 1e-4).max(0.0), (t + 1e-4).min(1.0));
            (rail(side, hi) - rail(side, lo)) / (hi - lo)
        };
        for k in 0..PIECES {
            let (lo, hi) = (k as f64 * step, (k + 1) as f64 * step);
            let (a, b) = (rail(side, lo), rail(side, hi));
            joined.curve_to(
                a + velocity(lo) * (step / 3.0),
                b - velocity(hi) * (step / 3.0),
                b,
            );
        }
        joined.extend(head[2..].iter().copied());
    }
    // Cross both rails at the bend. This also avoids Ink/Stitch's ambiguous
    // two-rung case when each original column had a single rung.
    joined.extend(from.flatten().copied());
    let (left, right) = (rail(-1.0, 0.5), rail(1.0, 0.5));
    joined.move_to(left.lerp(right, -0.25));
    joined.line_to(left.lerp(right, 1.25));
    joined.extend(to.flatten().copied());
    joined
}

pub(super) fn glyph(prev: Option<char>, ch: char, next: Option<char>, gap: f64) -> GlyphDef {
    let Some(master) = MASTERS.get(&ch) else {
        return super::build_satin_glyph(ch, true);
    };
    // Clear the capital swash when followed by a tall ascender.
    let kern = match (ch, next) {
        ('T' | 'F', Some('b' | 'd' | 'f' | 'h' | 'k' | 'l' | 't')) => 18.0 * UNIT,
        ('T' | 'F', Some(c)) if c.is_ascii_uppercase() => 32.0 * UNIT,
        _ => 0.0,
    };
    let tracking = if next.is_some_and(|c| c.is_ascii_lowercase()) {
        gap
    } else {
        0.0
    };
    let advance = master.advance + kern;
    let entry = next
        .and_then(|c| MASTERS.get(&c)?.entry.as_ref())
        .map(|path| Affine::translate((advance + gap, 0.0)) * path);
    let strokes = master
        .columns
        .iter()
        // The preceding letter has already sewn this as part of its exit.
        .filter(|(_, role)| *role != Role::Start || !prev.is_some_and(has_exit))
        .map(|(path, role)| {
            let join = *role == Role::Exit;
            if join && let Some(entry) = &entry {
                return GlyphStroke::Satin(flatten_bezpath(&connect(path, entry), 0.025).0);
            }
            let mut path = path.clone();
            if join && tracking != 0.0 {
                // Extend only the two exit curves. Their widths and the rest of the
                // letter stay fixed as the following letter moves left or right.
                for rail in path
                    .elements_mut()
                    .split_mut(|el| matches!(el, PathEl::MoveTo(_)))
                    .skip(1)
                    .take(2)
                {
                    if let Some(PathEl::CurveTo(_, control, end)) = rail.last_mut() {
                        control.x += tracking;
                        end.x += tracking;
                    }
                }
            }
            GlyphStroke::Satin(flatten_bezpath(&path, 0.025).0)
        })
        .collect();
    GlyphDef { advance, strokes }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::svg::{Pt, polyline_length, sample_at_distance, satin};

    /// Narrowest place across a column. Only compares the rails at similar
    /// distances along the stroke, since a loop may pass close to itself.
    fn column_width(a: &[Pt], b: &[Pt]) -> f64 {
        const N: usize = 200;
        let sample = |rail: &[Pt]| -> Vec<Pt> {
            let len = polyline_length(rail);
            (0..=N)
                .map(|i| sample_at_distance(rail, len * i as f64 / N as f64))
                .collect()
        };
        let (a, b) = (sample(a), sample(b));
        (0..=N)
            .flat_map(|i| {
                b[i.saturating_sub(N / 8)..=(i + N / 8).min(N)]
                    .iter()
                    .map(move |q| (i, q))
            })
            .map(|(i, q)| a[i].dist(*q))
            .fold(f64::INFINITY, f64::min)
    }

    #[test]
    fn entry_is_only_sewn_as_part_of_a_matching_exit() {
        // The standalone s has its body and outgoing stroke, with no lead-in.
        assert_eq!(glyph(None, 's', None, 0.0).strokes.len(), 2);
        for ch in [' ', '.', ',', 'T', 'F'] {
            let before_s = glyph(None, ch, Some('s'), 0.0);
            let alone = glyph(None, ch, None, 0.0);
            assert_eq!(before_s.strokes.len(), alone.strokes.len());
            for (before, original) in before_s.strokes.iter().zip(&alone.strokes) {
                let (GlyphStroke::Satin(a), GlyphStroke::Satin(b)) = (before, original) else {
                    panic!("non-satin {ch}");
                };
                assert_eq!(a, b);
            }
        }
    }

    #[test]
    fn start_strokes_blend_into_an_exit_but_stay_at_the_start_of_a_word() {
        for ch in ['r', 'x', 'z'] {
            let all = MASTERS[&ch].columns.len();
            for before in [None, Some(' '), Some('T'), Some(',')] {
                assert_eq!(
                    glyph(before, ch, None, 0.0).strokes.len(),
                    all,
                    "{before:?}{ch}"
                );
            }
            assert_eq!(glyph(Some('i'), ch, None, 0.0).strokes.len(), all - 1);
        }
    }

    #[test]
    fn generated_joins_reach_the_next_letter_with_rails_in_order() {
        for (&ch, master) in MASTERS.iter() {
            let Some(idx) = master
                .columns
                .iter()
                .position(|(_, role)| *role == Role::Exit)
            else {
                continue;
            };
            for (next, gap) in ['s', 'r', 'x', 'z']
                .into_iter()
                .flat_map(|next| [-0.6, 0.0, 1.44].map(|gap| (next, gap)))
            {
                let joined = glyph(None, ch, Some(next), gap);
                assert_eq!(joined.strokes.len(), master.columns.len());
                let GlyphStroke::Satin(paths) = &joined.strokes[idx] else {
                    panic!("non-satin {ch}");
                };
                assert!(
                    paths.len() >= 5,
                    "expected at least three rungs for {ch}{next}"
                );
                let rails = satin::detect_rails_and_rungs(paths).unwrap();
                assert_eq!((rails.rail_a, rails.rail_b), (0, 1), "{ch} {gap}");
                let a = *paths[0].last().unwrap();
                let b = *paths[1].last().unwrap();
                let entry = flatten_bezpath(MASTERS[&next].entry.as_ref().unwrap(), 0.025).0;
                let end = entry[0]
                    .last()
                    .unwrap()
                    .lerp(*entry[1].last().unwrap(), 0.5);
                let target = Pt::new(joined.advance + gap + end.x, end.y);
                assert!(a.lerp(b, 0.5).dist(target) < 0.01, "{ch}{next} {gap}");
                // Crossed or pinched rails would flip or bunch the stitches.
                // Hand-drawn exits are 4.8 units wide. Very tight spacing may
                // squeeze a capital's join, but must never cross it.
                let width = column_width(&paths[0], &paths[1]) / UNIT;
                let limit = if gap < 0.0 { 1.0 } else { 4.2 };
                assert!(width > limit, "{ch}{next} {gap} {width}");
            }
        }
    }

    #[test]
    fn every_letter_has_satin_rails_and_the_lowercase_exits_track_spacing() {
        for ch in ('a'..='z').chain('A'..='Z').chain([',', '.']) {
            assert!(MASTERS.contains_key(&ch), "fallback for {ch}");
            for gap in [-0.6, 0.0, 1.44] {
                let glyph = glyph(None, ch, Some('e'), gap);
                assert!(!glyph.strokes.is_empty());
                let mut joins = 0;
                for (stroke, (_, role)) in glyph.strokes.iter().zip(&MASTERS[&ch].columns) {
                    let GlyphStroke::Satin(paths) = stroke else {
                        panic!("non-satin {ch}")
                    };
                    assert!(paths.len() >= 3, "missing rungs for {ch}");
                    let rails = satin::detect_rails_and_rungs(paths).unwrap();
                    assert_eq!((rails.rail_a, rails.rail_b), (0, 1), "{ch} {gap}");
                    if *role == Role::Exit {
                        joins += 1;
                        let end = paths[0]
                            .last()
                            .unwrap()
                            .lerp(*paths[1].last().unwrap(), 0.5);
                        let target = Pt::new(glyph.advance + gap, 26.0 * UNIT);
                        assert!(end.dist(target) < 0.01, "{ch} {end:?} {target:?}");
                    }
                }
                if ch.is_ascii_lowercase() {
                    assert_eq!(joins, 1, "{ch}");
                }
            }
        }
    }
}
