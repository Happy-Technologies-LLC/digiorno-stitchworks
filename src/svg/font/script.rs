//! Night Court's editable masters use SVG coordinates with the baseline at 0.
//! Group transforms arrange the specimen sheet only. Letter positions use the
//! local paths, with a default lowercase join at (0, -26).
use super::{GlyphDef, GlyphStroke};
use crate::svg::parse::flatten_bezpath;
use kurbo::{Affine, BezPath, CubicBez, ParamCurve, PathEl};
use std::collections::BTreeMap;
use std::sync::LazyLock;

const UNIT: f64 = 10.0 / 92.0;

struct Master {
    advance: f64,
    entry: Option<BezPath>,
    columns: Vec<(BezPath, bool)>,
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
                        Some("exit") => Some((path, true)),
                        None => Some((path, false)),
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

// Replace the overlapping last/first curves with one tangent-matched cubic
// per rail. The entry's first rung and the rest of its rails stay attached.
fn connect(exit: &BezPath, entry: &BezPath) -> BezPath {
    let mut from = exit.subpaths();
    let mut to = entry.subpaths();
    let tails = [from.next().unwrap(), from.next().unwrap()];
    let mut heads = [to.next().unwrap(), to.next().unwrap()];

    // The two glyphs need not list their rails in the same order.
    let [a, b] = tails.map(|rail| rail.last().unwrap().end_point().unwrap());
    let [c, d] = heads.map(|rail| rail[1].end_point().unwrap());
    if (b - a).dot(d - c) < 0.0 {
        heads.swap(0, 1);
    }

    let mut joined = BezPath::new();
    let [left, right] = [0, 1].map(|i| {
        let (tail, head) = (tails[i], heads[i]);
        let [.., PathEl::CurveTo(_, before, start), PathEl::CurveTo(..)] = *tail else {
            panic!("script exit needs two final cubic curves");
        };
        let [
            PathEl::MoveTo(_),
            PathEl::CurveTo(_, _, end),
            PathEl::CurveTo(after, ..),
            ..,
        ] = *head
        else {
            panic!("script entry needs two initial cubic curves");
        };
        let handle = start.distance(end) / 3.0;
        let bridge = CubicBez::new(
            start,
            start + (start - before).normalize() * handle,
            end - (after - end).normalize() * handle,
            end,
        );
        joined.extend(tail[..tail.len() - 1].iter().copied());
        joined.curve_to(bridge.p1, bridge.p2, end);
        joined.extend(head[2..].iter().copied());
        bridge.eval(0.5)
    });
    // Cross both rails at the bend. This also avoids Ink/Stitch's ambiguous
    // two-rung case when each original column had a single rung.
    joined.extend(from.flatten().copied());
    joined.move_to(left.lerp(right, -0.25));
    joined.line_to(left.lerp(right, 1.25));
    joined.extend(to.flatten().copied());
    joined
}

pub(super) fn glyph(ch: char, next: Option<char>, gap: f64) -> GlyphDef {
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
        .map(|(path, join)| {
            if *join && let Some(entry) = &entry {
                return GlyphStroke::Satin(flatten_bezpath(&connect(path, entry), 0.025).0);
            }
            let mut path = path.clone();
            if *join && tracking != 0.0 {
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
    use crate::svg::{Pt, satin};

    #[test]
    fn entry_is_only_sewn_as_part_of_a_matching_exit() {
        // The standalone s has its body and outgoing stroke, with no lead-in.
        assert_eq!(glyph('s', None, 0.0).strokes.len(), 2);
        for ch in [' ', '.', ',', 'T', 'F'] {
            let before_s = glyph(ch, Some('s'), 0.0);
            let alone = glyph(ch, None, 0.0);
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
    fn generated_joins_reach_the_s_body_with_rails_in_order() {
        for (&ch, master) in MASTERS.iter() {
            let Some(idx) = master.columns.iter().position(|(_, exit)| *exit) else {
                continue;
            };
            for gap in [-0.6, 0.0, 1.44] {
                let joined = glyph(ch, Some('s'), gap);
                assert_eq!(joined.strokes.len(), master.columns.len());
                let GlyphStroke::Satin(paths) = &joined.strokes[idx] else {
                    panic!("non-satin {ch}");
                };
                assert!(paths.len() >= 5, "expected at least three rungs for {ch}s");
                let rails = satin::detect_rails_and_rungs(paths).unwrap();
                assert_eq!((rails.rail_a, rails.rail_b), (0, 1), "{ch} {gap}");
                let a = *paths[0].last().unwrap();
                let b = *paths[1].last().unwrap();
                let target = Pt::new(joined.advance + gap + 11.0 * UNIT, 46.0 * UNIT);
                assert!(a.lerp(b, 0.5).dist(target) < 0.01, "{ch} {gap}");
                // Crossed rails would reverse the direction of the final stitch.
                let original = flatten_bezpath(&master.columns[idx].0, 0.025).0;
                let across = original[1]
                    .last()
                    .unwrap()
                    .sub(*original[0].last().unwrap());
                assert!(b.sub(a).dot(across) > 0.0, "{ch} {gap}");
            }
        }
    }

    #[test]
    fn every_letter_has_satin_rails_and_the_lowercase_exits_track_spacing() {
        for ch in ('a'..='z').chain('A'..='Z').chain([',', '.']) {
            assert!(MASTERS.contains_key(&ch), "fallback for {ch}");
            for gap in [-0.6, 0.0, 1.44] {
                let glyph = glyph(ch, Some('e'), gap);
                assert!(!glyph.strokes.is_empty());
                let mut joins = 0;
                for (stroke, (_, join)) in glyph.strokes.iter().zip(&MASTERS[&ch].columns) {
                    let GlyphStroke::Satin(paths) = stroke else {
                        panic!("non-satin {ch}")
                    };
                    assert!(paths.len() >= 3, "missing rungs for {ch}");
                    let rails = satin::detect_rails_and_rungs(paths).unwrap();
                    assert_eq!((rails.rail_a, rails.rail_b), (0, 1), "{ch} {gap}");
                    if *join {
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
