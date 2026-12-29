//! Tajima `.DST` binary reader and writer.
//!
//! DST uses a 512-byte ASCII header followed by 3-byte balanced-ternary stitch
//! records in `0.1 mm` Cartesian units (`+X` right, `+Y` up).

use crate::formats::{default_palette_threads, ensure_end_point};
use crate::model::{Design, StitchCommand, StitchPoint};
use anyhow::{Result, bail};

const DST_HEADER_LEN: usize = 512;
const DST_MAX_DELTA: i32 = 121;

/// Parse a Tajima `.DST` byte slice into a [`Design`].
pub fn read_dst(bytes: &[u8], fallback_name: &str) -> Result<Design> {
    if bytes.len() < DST_HEADER_LEN + 3 {
        bail!("DST file is too short ({} bytes)", bytes.len());
    }
    let header_str = String::from_utf8_lossy(&bytes[..DST_HEADER_LEN]);
    let name = header_str
        .split(['\r', '\n'])
        .find_map(|line| line.strip_prefix("LA:"))
        .map(|s| s.trim_matches(|c: char| c.is_whitespace() || c == '\x1a' || c == '\0'))
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| fallback_name.to_owned());

    let mut points = Vec::new();
    let mut x = 0i32;
    let mut y = 0i32;
    let mut color_stops = 1usize;
    let mut consecutive_jumps = 0usize;

    for chunk in bytes[DST_HEADER_LEN..].chunks_exact(3) {
        let [b0, b1, b2] = [chunk[0], chunk[1], chunk[2]];
        if b0 == 0x00 && b1 == 0x00 && b2 == 0xF3 {
            break;
        }
        // A lone 0x1A can follow the last record. Inside a 3-byte record, 0x1A is
        // ordinary stitch data and must not stop the read.
        let (dx, dy) = decode_dst_delta(b0, b1, b2);
        x += dx;
        y += dy;

        let ctrl = b2 & 0xC3;
        match ctrl {
            0xC3 => {
                // Color change / stop.
                consecutive_jumps = 0;
                points.push(StitchPoint {
                    x,
                    y,
                    command: StitchCommand::ColorChange,
                });
                color_stops += 1;
            }
            0x83 => {
                consecutive_jumps += 1;
                // Tajima convention: 3+ consecutive jumps signal a hardware trim.
                let command = if consecutive_jumps >= 3 {
                    StitchCommand::Trim
                } else {
                    StitchCommand::Jump
                };
                points.push(StitchPoint { x, y, command });
            }
            0xF3 => break,
            _ => {
                consecutive_jumps = 0;
                points.push(StitchPoint {
                    x,
                    y,
                    command: StitchCommand::Stitch,
                });
            }
        }
    }

    if !points.iter().any(|p| p.command.is_drawn_stitch()) {
        bail!("DST file contains no stitches");
    }
    ensure_end_point(&mut points);

    Ok(Design {
        name,
        threads: default_palette_threads(color_stops),
        points,
    })
}

/// Encode a [`Design`] as a standard Tajima `.DST` file.
pub fn write_dst(design: &Design) -> Result<Vec<u8>> {
    let mut stream = Vec::new();
    let mut x = 0i32;
    let mut y = 0i32;
    let mut min_x = 0i32;
    let mut max_x = 0i32;
    let mut min_y = 0i32;
    let mut max_y = 0i32;
    let mut record_count = 0usize;
    let mut color_changes = 0usize;
    let mut has_stitched = false;

    for pt in &design.points {
        match &pt.command {
            StitchCommand::End => break,
            StitchCommand::ColorChange | StitchCommand::Stop => {
                if has_stitched {
                    stream.extend_from_slice(&encode_dst_record(0, 0, DstControl::ColorChange));
                    record_count += 1;
                    color_changes += 1;
                }
            }
            StitchCommand::Jump | StitchCommand::Trim => {
                let is_trim = matches!(pt.command, StitchCommand::Trim);
                let steps = split_dst_delta(pt.x - x, pt.y - y);
                if is_trim && steps.len() < 3 && has_stitched {
                    // Emit 3-jump trim sequence so Tajima machines trigger auto-trim.
                    let (dx, dy) = (pt.x - x, pt.y - y);
                    let d1x = dx / 3;
                    let d1y = dy / 3;
                    let d2x = (dx - d1x) / 2;
                    let d2y = (dy - d1y) / 2;
                    let d3x = dx - d1x - d2x;
                    let d3y = dy - d1y - d2y;
                    for (sx, sy) in [(d1x, d1y), (d2x, d2y), (d3x, d3y)] {
                        stream.extend_from_slice(&encode_dst_record(sx, sy, DstControl::Jump));
                        x += sx;
                        y += sy;
                        record_count += 1;
                    }
                } else {
                    for (sx, sy) in steps {
                        stream.extend_from_slice(&encode_dst_record(sx, sy, DstControl::Jump));
                        x += sx;
                        y += sy;
                        record_count += 1;
                    }
                }
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
            StitchCommand::Stitch => {
                let steps = split_dst_delta(pt.x - x, pt.y - y);
                let last_idx = steps.len() - 1;
                for (i, (sx, sy)) in steps.into_iter().enumerate() {
                    let ctrl = if i == last_idx {
                        DstControl::Stitch
                    } else {
                        DstControl::Jump
                    };
                    stream.extend_from_slice(&encode_dst_record(sx, sy, ctrl));
                    x += sx;
                    y += sy;
                    record_count += 1;
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
                has_stitched = true;
            }
            StitchCommand::Other(_) => {}
        }
    }

    if !has_stitched {
        bail!("cannot write DST for a design with no stitches");
    }

    stream.extend_from_slice(&[0x00, 0x00, 0xF3]);

    let clean_name: String = design
        .name
        .chars()
        .map(|c| if c.is_ascii_graphic() || c == ' ' { c } else { '_' })
        .take(16)
        .collect();
    let label = if clean_name.trim().is_empty() {
        "DESIGN".to_owned()
    } else {
        clean_name
    };

    let ax_sign = if x >= 0 { '+' } else { '-' };
    let ay_sign = if y >= 0 { '+' } else { '-' };
    let header_text = format!(
        "LA:{label:<16}\r\
         ST:{record_count:7}\r\
         CO:{color_changes:3}\r\
         +X:{pos_x:5}\r\
         -X:{neg_x:5}\r\
         +Y:{pos_y:5}\r\
         -Y:{neg_y:5}\r\
         AX:{ax_sign}{ax_abs:5}\r\
         AY:{ay_sign}{ay_abs:5}\r\
         MX:+    0\r\
         MY:+    0\r\
         PD:******\r\x1a",
        pos_x = max_x.clamp(0, 99999),
        neg_x = (-min_x).clamp(0, 99999),
        pos_y = max_y.clamp(0, 99999),
        neg_y = (-min_y).clamp(0, 99999),
        ax_abs = x.unsigned_abs().min(99999),
        ay_abs = y.unsigned_abs().min(99999),
    );

    let mut out = vec![b' '; DST_HEADER_LEN];
    let hbytes = header_text.as_bytes();
    let copy_len = hbytes.len().min(DST_HEADER_LEN);
    out[..copy_len].copy_from_slice(&hbytes[..copy_len]);
    out.extend_from_slice(&stream);
    Ok(out)
}

#[derive(Clone, Copy)]
enum DstControl {
    Stitch,
    Jump,
    ColorChange,
}

fn decode_dst_delta(b0: u8, b1: u8, b2: u8) -> (i32, i32) {
    let mut dx = 0i32;
    let mut dy = 0i32;

    if b0 & 0x01 != 0 { dx += 1; }
    if b0 & 0x02 != 0 { dx -= 1; }
    if b0 & 0x04 != 0 { dx += 9; }
    if b0 & 0x08 != 0 { dx -= 9; }
    if b0 & 0x80 != 0 { dy += 1; }
    if b0 & 0x40 != 0 { dy -= 1; }
    if b0 & 0x20 != 0 { dy += 9; }
    if b0 & 0x10 != 0 { dy -= 9; }

    if b1 & 0x01 != 0 { dx += 3; }
    if b1 & 0x02 != 0 { dx -= 3; }
    if b1 & 0x04 != 0 { dx += 27; }
    if b1 & 0x08 != 0 { dx -= 27; }
    if b1 & 0x80 != 0 { dy += 3; }
    if b1 & 0x40 != 0 { dy -= 3; }
    if b1 & 0x20 != 0 { dy += 27; }
    if b1 & 0x10 != 0 { dy -= 27; }

    if b2 & 0x04 != 0 { dx += 81; }
    if b2 & 0x08 != 0 { dx -= 81; }
    if b2 & 0x20 != 0 { dy += 81; }
    if b2 & 0x10 != 0 { dy -= 81; }

    (dx, dy)
}

fn encode_dst_record(mut dx: i32, mut dy: i32, ctrl: DstControl) -> [u8; 3] {
    let mut b0 = 0u8;
    let mut b1 = 0u8;
    let mut b2 = match ctrl {
        DstControl::Stitch => 0x03,
        DstControl::Jump => 0x83,
        DstControl::ColorChange => 0xC3,
    };

    if dx > 40 { b2 |= 0x04; dx -= 81; }
    if dx < -40 { b2 |= 0x08; dx += 81; }
    if dx > 13 { b1 |= 0x04; dx -= 27; }
    if dx < -13 { b1 |= 0x08; dx += 27; }
    if dx > 4 { b0 |= 0x04; dx -= 9; }
    if dx < -4 { b0 |= 0x08; dx += 9; }
    if dx > 1 { b1 |= 0x01; dx -= 3; }
    if dx < -1 { b1 |= 0x02; dx += 3; }
    if dx > 0 { b0 |= 0x01; }
    if dx < 0 { b0 |= 0x02; }

    if dy > 40 { b2 |= 0x20; dy -= 81; }
    if dy < -40 { b2 |= 0x10; dy += 81; }
    if dy > 13 { b1 |= 0x20; dy -= 27; }
    if dy < -13 { b1 |= 0x10; dy += 27; }
    if dy > 4 { b0 |= 0x20; dy -= 9; }
    if dy < -4 { b0 |= 0x10; dy += 9; }
    if dy > 1 { b1 |= 0x80; dy -= 3; }
    if dy < -1 { b1 |= 0x40; dy += 3; }
    if dy > 0 { b0 |= 0x80; }
    if dy < 0 { b0 |= 0x40; }

    [b0, b1, b2]
}

fn split_dst_delta(dx: i32, dy: i32) -> Vec<(i32, i32)> {
    let max_abs = (dx as i64).abs().max((dy as i64).abs());
    let n = ((max_abs + DST_MAX_DELTA as i64 - 1) / DST_MAX_DELTA as i64).max(1) as i32;
    let mut out = Vec::with_capacity(n as usize);
    let mut px = 0i32;
    let mut py = 0i32;
    for i in 1..=n {
        let tx = ((dx as i64 * i as i64) / n as i64) as i32;
        let ty = ((dy as i64 * i as i64) / n as i64) as i32;
        out.push((tx - px, ty - py));
        px = tx;
        py = ty;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tajima spec: b0 bit 7 is Y+1 and bit 6 is Y-1, with +Y up.
    #[test]
    fn y_axis_sign_matches_tajima_spec() {
        assert_eq!(decode_dst_delta(0x80, 0x00, 0x03), (0, 1));
        assert_eq!(decode_dst_delta(0x40, 0x00, 0x03), (0, -1));
        assert_eq!(decode_dst_delta(0x00, 0x00, 0x23), (0, 81));
    }

    use crate::model::Thread;

    #[test]
    fn balanced_ternary_round_trips_every_legal_delta() {
        for dx in -121..=121 {
            let rec = encode_dst_record(dx, -dx, DstControl::Stitch);
            assert_eq!(decode_dst_delta(rec[0], rec[1], rec[2]), (dx, -dx));
        }
    }

    #[test]
    fn dst_write_and_read_round_trips_stitches_jumps_and_color_changes() {
        let design = Design {
            name: "PatchLogo".to_owned(),
            threads: vec![
                Thread::from_parts(Some("#dc2626".to_owned()), None, None, None),
                Thread::from_parts(Some("#0e5fbb".to_owned()), None, None, None),
            ],
            points: vec![
                StitchPoint { x: 0, y: 0, command: StitchCommand::Stitch },
                StitchPoint { x: 50, y: 25, command: StitchCommand::Stitch },
                StitchPoint { x: 100, y: -40, command: StitchCommand::Stitch },
                StitchPoint { x: 100, y: -40, command: StitchCommand::ColorChange },
                StitchPoint { x: -200, y: 180, command: StitchCommand::Jump },
                StitchPoint { x: -200, y: 180, command: StitchCommand::Stitch },
                StitchPoint { x: -160, y: 210, command: StitchCommand::Stitch },
                StitchPoint { x: -160, y: 210, command: StitchCommand::End },
            ],
        };
        let bytes = write_dst(&design).unwrap();
        assert!(bytes.len() > DST_HEADER_LEN);
        let loaded = read_dst(&bytes, "fallback").unwrap();
        assert_eq!(loaded.name, "PatchLogo");
        assert_eq!(loaded.threads.len(), 2);
        let stitched: Vec<(i32, i32)> = loaded
            .points
            .iter()
            .filter(|p| p.command.is_drawn_stitch())
            .map(|p| (p.x, p.y))
            .collect();
        assert_eq!(stitched, vec![(0, 0), (50, 25), (100, -40), (-200, 180), (-160, 210)]);
    }

    #[test]
    fn dst_keeps_reading_when_a_stitch_record_starts_with_0x1a() {
        let design = Design {
            name: "Heart".to_owned(),
            threads: vec![Thread::from_parts(Some("#b41e1e".to_owned()), None, None, None)],
            points: vec![
                StitchPoint { x: 0, y: 0, command: StitchCommand::Stitch },
                StitchPoint { x: 40, y: 0, command: StitchCommand::Stitch },
                StitchPoint { x: 40, y: 30, command: StitchCommand::Stitch },
                StitchPoint { x: 40, y: 30, command: StitchCommand::End },
            ],
        };
        let mut bytes = write_dst(&design).unwrap();
        let record = (-121..=121)
            .flat_map(|dx| (-121..=121).map(move |dy| encode_dst_record(dx, dy, DstControl::Stitch)))
            .find(|record| record[0] == 0x1A)
            .expect("a legal stitch record can start with 0x1A");
        let (dx, dy) = decode_dst_delta(record[0], record[1], record[2]);
        let end = bytes.len() - 3;
        bytes.splice(end..end, record);
        let loaded = read_dst(&bytes, "fallback").unwrap();
        let last = loaded
            .points
            .iter()
            .rev()
            .find(|point| point.command.is_drawn_stitch())
            .unwrap();
        assert_eq!((last.x, last.y), (40 + dx, 30 + dy));
    }
}
