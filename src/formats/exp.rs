//! Melco / Bernina `.EXP` binary reader.
//!
//! EXP stores a headerless stream of 2-byte signed `(dx, dy)` deltas (`0.1 mm`, `+X` right,
//! `+Y` up) with `0x80`-prefixed control commands.

use crate::formats::{default_palette_threads, ensure_end_point};
use crate::model::{Design, StitchCommand, StitchPoint};
use anyhow::{Result, bail};

/// Read a Melco / Bernina `.EXP` byte slice into a [`Design`].
pub fn read_exp(bytes: &[u8], fallback_name: &str) -> Result<Design> {
    if bytes.len() < 2 {
        bail!("EXP file is empty");
    }

    let mut points = Vec::new();
    let mut x = 0i32;
    let mut y = 0i32;
    let mut color_stops = 1usize;
    let mut i = 0usize;

    while i + 1 < bytes.len() {
        let b0 = bytes[i];
        let b1 = bytes[i + 1];
        i += 2;
        if b0 == 0x80 {
            match b1 {
                0x01 => {
                    // Color change; skip trailing 0x00, 0x00 if present.
                    if i + 1 < bytes.len() && bytes[i] == 0x00 && bytes[i + 1] == 0x00 {
                        i += 2;
                    }
                    points.push(StitchPoint {
                        x,
                        y,
                        command: StitchCommand::ColorChange,
                    });
                    color_stops += 1;
                }
                0x02 => {
                    // Resume stitch / marker.
                }
                0x04 => {
                    // Jump with 2-byte delta.
                    if i + 1 >= bytes.len() {
                        break;
                    }
                    let dx = bytes[i] as i8 as i32;
                    let dy = bytes[i + 1] as i8 as i32;
                    i += 2;
                    x += dx;
                    y += dy;
                    points.push(StitchPoint {
                        x,
                        y,
                        command: StitchCommand::Jump,
                    });
                }
                0x80 => {
                    // Trim / stop sequence (often 80 80 07 00).
                    if i + 1 < bytes.len() && bytes[i] == 0x07 && bytes[i + 1] == 0x00 {
                        i += 2;
                    }
                    points.push(StitchPoint {
                        x,
                        y,
                        command: StitchCommand::Trim,
                    });
                }
                _ => {}
            }
        } else {
            x += b0 as i8 as i32;
            y += b1 as i8 as i32;
            points.push(StitchPoint {
                x,
                y,
                command: StitchCommand::Stitch,
            });
        }
    }

    if !points.iter().any(|p| p.command.is_drawn_stitch()) {
        bail!("EXP file contains no stitches");
    }
    ensure_end_point(&mut points);

    Ok(Design {
        name: fallback_name.to_owned(),
        threads: default_palette_threads(color_stops),
        points,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_exp_stitches_jumps_trims_and_color_changes() {
        let blob: Vec<u8> = vec![
            15, 0,
            0, 20,
            0x80, 0x80, 0x07, 0x00, // trim
            0x80, 0x04, 40, 0,      // jump
            0x80, 0x01, 0x00, 0x00, // color change
            10, (-5i8) as u8,
        ];
        let design = read_exp(&blob, "MelcoTest").unwrap();
        assert_eq!(design.name, "MelcoTest");
        assert_eq!(design.threads.len(), 2);
        let stitched: Vec<(i32, i32)> = design
            .points
            .iter()
            .filter(|p| p.command.is_drawn_stitch())
            .map(|p| (p.x, p.y))
            .collect();
        assert_eq!(stitched, vec![(15, 0), (15, 20), (65, 15)]);
    }
}
