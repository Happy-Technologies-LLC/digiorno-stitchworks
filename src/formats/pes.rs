//! Brother / Babylock `.PES` (and raw `.PEC`) binary reader and `#PES0001` writer.
//!
//! Reading any PES version (v1–v6+) jumps cleanly to the embedded PEC section via the
//! 32-bit `pec_offset` header field, decoding Brother's 65-color palette, 7-bit/12-bit
//! stitches, trims, jumps, and color changes. Writing emits a standards-compliant
//! `#PES0001` container with Oklab-matched Brother thread colors and 48×38 1bpp thumbnails.

use crate::color::{Rgb, rgb_to_oklab};
use crate::formats::ensure_end_point;
use crate::model::{Design, StitchCommand, StitchPoint, Thread};
use anyhow::{Result, bail};

/// Official 65-entry Brother PEC palette `(catalog_number, name, Rgb)`.
/// Index `0` is unused/unknown; valid PEC palette bytes are `1..=64`.
pub const BROTHER_PEC_PALETTE: [(&str, &str, Rgb); 65] = [
    ("000", "Unknown", Rgb::new(0, 0, 0)),
    ("017", "Prussian Blue", Rgb::new(26, 10, 148)),
    ("019", "Blue", Rgb::new(15, 117, 255)),
    ("029", "Teal Green", Rgb::new(0, 147, 76)),
    ("030", "Corn Flower Blue", Rgb::new(186, 189, 254)),
    ("800", "Red", Rgb::new(236, 51, 101)),
    ("817", "Reddish Brown", Rgb::new(228, 25, 50)),
    ("614", "Magenta", Rgb::new(223, 107, 173)),
    ("507", "Light Lilac", Rgb::new(228, 134, 152)),
    ("612", "Lilac", Rgb::new(154, 148, 200)),
    ("509", "Mint Green", Rgb::new(152, 214, 189)),
    ("208", "Deep Gold", Rgb::new(243, 147, 0)),
    ("205", "Orange", Rgb::new(237, 109, 31)),
    ("202", "Yellow", Rgb::new(240, 240, 0)),
    ("513", "Lime Green", Rgb::new(172, 226, 73)),
    ("502", "Moss Green", Rgb::new(78, 123, 39)),
    ("085", "Flesh Pink", Rgb::new(247, 190, 179)),
    ("086", "Pink", Rgb::new(246, 146, 172)),
    ("209", "Tangerine", Rgb::new(245, 165, 81)),
    ("058", "Dark Brown", Rgb::new(88, 52, 23)),
    ("900", "Black", Rgb::new(0, 0, 0)),
    ("070", "Sky Blue", Rgb::new(131, 186, 224)),
    ("420", "Electric Blue", Rgb::new(41, 121, 255)),
    ("534", "Emerald Green", Rgb::new(0, 166, 81)),
    ("620", "Violet", Rgb::new(112, 48, 160)),
    ("330", "Warm Gray", Rgb::new(152, 143, 132)),
    ("010", "Cream Brown", Rgb::new(212, 188, 146)),
    ("079", "Salmon Pink", Rgb::new(252, 132, 118)),
    ("124", "Crimson", Rgb::new(178, 23, 56)),
    ("001", "White", Rgb::new(255, 255, 255)),
    ("323", "Light Brown", Rgb::new(186, 131, 78)),
    ("337", "Tan", Rgb::new(199, 166, 118)),
    ("515", "Dark Olive", Rgb::new(72, 92, 34)),
    ("405", "Blue", Rgb::new(20, 74, 168)),
    ("214", "Deep Orange", Rgb::new(224, 92, 16)),
    ("519", "Olive Green", Rgb::new(124, 146, 48)),
    ("328", "Brass", Rgb::new(166, 125, 42)),
    ("810", "Light Blue", Rgb::new(105, 190, 238)),
    ("307", "Linen", Rgb::new(214, 199, 168)),
    ("807", "Carmine", Rgb::new(194, 24, 91)),
    ("406", "Ultra Marine", Rgb::new(35, 62, 152)),
    ("613", "Violet", Rgb::new(108, 43, 145)),
    ("707", "Dark Gray", Rgb::new(76, 80, 86)),
    ("509", "Leaf Green", Rgb::new(92, 178, 72)),
    ("542", "Seacrest", Rgb::new(82, 181, 164)),
    ("339", "Clay Brown", Rgb::new(138, 86, 52)),
    ("869", "Royal Purple", Rgb::new(92, 36, 131)),
    ("005", "Silver", Rgb::new(184, 190, 198)),
    ("019", "Sky Blue", Rgb::new(92, 166, 224)),
    ("206", "Harvest Gold", Rgb::new(234, 184, 34)),
    ("027", "Dark Blue", Rgb::new(18, 36, 112)),
    ("517", "Dark Olive", Rgb::new(62, 82, 38)),
    ("507", "Emerald Green", Rgb::new(24, 142, 74)),
    ("205", "Yellow", Rgb::new(255, 228, 32)),
    ("126", "Pumpkin", Rgb::new(235, 112, 36)),
    ("209", "Tangerine", Rgb::new(242, 156, 56)),
    ("804", "Crimson", Rgb::new(198, 28, 56)),
    ("307", "Ash Gray", Rgb::new(132, 138, 144)),
    ("348", "Khaki", Rgb::new(166, 148, 96)),
    ("333", "Amber Red", Rgb::new(168, 58, 32)),
    ("812", "Cream Yellow", Rgb::new(252, 236, 148)),
    ("808", "Deep Rose", Rgb::new(198, 56, 108)),
    ("534", "Green", Rgb::new(28, 134, 62)),
    ("337", "Charcoal Brown", Rgb::new(94, 68, 52)),
    ("007", "Prussian Blue", Rgb::new(26, 48, 118)),
];

/// Map an sRGB color to the perceptually nearest Brother PEC palette index (`1..=64`).
pub fn nearest_brother_pec_index(rgb: Rgb) -> u8 {
    let (l, a, b) = rgb_to_oklab(rgb);
    (1usize..BROTHER_PEC_PALETTE.len())
        .min_by(|&lhs, &rhs| {
            let dist = |idx: usize| {
                let (lb, ab, bb) = rgb_to_oklab(BROTHER_PEC_PALETTE[idx].2);
                (l - lb).powi(2) + 2.2 * ((a - ab).powi(2) + (b - bb).powi(2))
            };
            dist(lhs).total_cmp(&dist(rhs))
        })
        .unwrap_or(20) as u8
}

/// Read a Brother `.PES` or raw `.PEC` file into a [`Design`].
pub fn read_pes(bytes: &[u8], fallback_name: &str) -> Result<Design> {
    let pec_offset = if bytes.starts_with(b"#PES") {
        if bytes.len() < 12 {
            bail!("PES header is truncated");
        }
        u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize
    } else if bytes.starts_with(b"#PEC0001") {
        8usize
    } else {
        bail!("invalid PES/PEC header (missing #PES or #PEC0001 magic)");
    };

    if pec_offset + 532 > bytes.len() {
        bail!(
            "PEC section at offset {pec_offset:#x} is truncated (file is {} bytes)",
            bytes.len()
        );
    }
    let pec = &bytes[pec_offset..];

    let name = if pec.starts_with(b"LA:") {
        String::from_utf8_lossy(&pec[3..19]).trim().to_owned()
    } else {
        String::new()
    };
    let name = if name.is_empty() {
        fallback_name.to_owned()
    } else {
        name
    };

    let num_colors = pec[48] as usize + 1;
    let color_end = (49 + num_colors).min(512);
    let mut threads = Vec::with_capacity(num_colors);
    for &idx in &pec[49..color_end] {
        let entry = BROTHER_PEC_PALETTE
            .get(idx as usize)
            .copied()
            .unwrap_or(BROTHER_PEC_PALETTE[20]);
        threads.push(Thread::from_parts(
            Some(entry.2.to_hex()),
            Some(entry.1.to_owned()),
            Some(entry.0.to_owned()),
            Some("Brother".to_owned()),
        ));
    }
    if threads.is_empty() {
        threads.push(Thread::from_parts(
            Some("#000000".to_owned()),
            Some("Black".to_owned()),
            Some("900".to_owned()),
            Some("Brother".to_owned()),
        ));
    }

    let stream = &pec[532..];
    let mut points = Vec::new();
    let mut i = 0usize;
    let mut x = 0i32;
    let mut y = 0i32;

    while i < stream.len() {
        let b0 = stream[i];
        if b0 == 0xFF {
            break;
        }
        if b0 == 0xFE && i + 2 < stream.len() && stream[i + 1] == 0xB0 {
            points.push(StitchPoint {
                x,
                y: -y,
                command: StitchCommand::ColorChange,
            });
            i += 3;
            continue;
        }

        let (dx, x_flags, step_x) = decode_pec_axis(stream, i)?;
        i += step_x;
        if i >= stream.len() {
            break;
        }
        let (dy, y_flags, step_y) = decode_pec_axis(stream, i)?;
        i += step_y;

        x += dx;
        y += dy;
        let flags = x_flags | y_flags;
        let command = if flags & 0x20 != 0 {
            StitchCommand::Trim
        } else if flags & 0x10 != 0 {
            StitchCommand::Jump
        } else {
            StitchCommand::Stitch
        };
        points.push(StitchPoint {
            x,
            y: -y, // PEC uses +Y down; Design uses Cartesian +Y up.
            command,
        });
    }

    if !points.iter().any(|p| p.command.is_drawn_stitch()) {
        bail!("PES/PEC file contains no stitches");
    }
    ensure_end_point(&mut points);

    Ok(Design {
        name,
        threads,
        points,
    })
}

fn decode_pec_axis(stream: &[u8], idx: usize) -> Result<(i32, u8, usize)> {
    let b0 = stream[idx];
    if b0 & 0x80 == 0 {
        let val = if b0 >= 64 { b0 as i32 - 128 } else { b0 as i32 };
        Ok((val, 0, 1))
    } else {
        if idx + 1 >= stream.len() {
            bail!("truncated 12-bit PEC coordinate at offset {idx}");
        }
        let b1 = stream[idx + 1];
        let raw = (((b0 & 0x0F) as i32) << 8) | (b1 as i32);
        let val = if raw >= 2048 { raw - 4096 } else { raw };
        let flags = b0 & 0x70;
        Ok((val, flags, 2))
    }
}

/// Encode a [`Design`] as a Brother `#PES0001` file with embedded PEC stitch data
/// and 48×38 monochrome thumbnails.
pub fn write_pes(design: &Design) -> Result<Vec<u8>> {
    let mut pec_indices: Vec<u8> = Vec::new();
    let mut stitch_bytes: Vec<u8> = Vec::new();
    let mut x = 0i32;
    let mut y = 0i32;
    let mut min_x = i32::MAX;
    let mut max_x = i32::MIN;
    let mut min_y = i32::MAX;
    let mut max_y = i32::MIN;
    let mut thread_idx = 0usize;
    let mut current_stop_has_stitches = false;
    let mut color_toggle = 0x02u8;

    let push_color = |indices: &mut Vec<u8>, idx: usize| {
        let rgb = design
            .threads
            .get(idx)
            .or_else(|| design.threads.first())
            .map(|t| t.effective_rgb())
            .unwrap_or(Rgb::new(0, 0, 0));
        indices.push(nearest_brother_pec_index(rgb));
    };

    push_color(&mut pec_indices, 0);

    for pt in &design.points {
        let tx = pt.x;
        let ty = -pt.y; // Design +Y up -> PEC +Y down.
        match &pt.command {
            StitchCommand::End => break,
            StitchCommand::ColorChange | StitchCommand::Stop => {
                if current_stop_has_stitches {
                    stitch_bytes.extend_from_slice(&[0xFE, 0xB0, color_toggle]);
                    color_toggle = if color_toggle == 0x02 { 0x01 } else { 0x02 };
                    thread_idx = (thread_idx + 1).min(design.threads.len().saturating_sub(1));
                    push_color(&mut pec_indices, thread_idx);
                    current_stop_has_stitches = false;
                }
            }
            StitchCommand::Jump | StitchCommand::Trim => {
                let flag = if matches!(pt.command, StitchCommand::Trim) {
                    0x20u8
                } else {
                    0x10u8
                };
                for (dx, dy) in split_pec_delta(tx - x, ty - y, 2047) {
                    encode_pec_axis_long(dx, flag, &mut stitch_bytes);
                    encode_pec_axis_long(dy, flag, &mut stitch_bytes);
                    x += dx;
                    y += dy;
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
            }
            StitchCommand::Stitch => {
                let dx = tx - x;
                let dy = ty - y;
                if (-63..=63).contains(&dx) && (-63..=63).contains(&dy) {
                    stitch_bytes.push((dx as i8 as u8) & 0x7F);
                    stitch_bytes.push((dy as i8 as u8) & 0x7F);
                    x = tx;
                    y = ty;
                } else {
                    for (sx, sy) in split_pec_delta(dx, dy, 127) {
                        if (-63..=63).contains(&sx) && (-63..=63).contains(&sy) {
                            stitch_bytes.push((sx as i8 as u8) & 0x7F);
                            stitch_bytes.push((sy as i8 as u8) & 0x7F);
                        } else {
                            encode_pec_axis_long(sx, 0x00, &mut stitch_bytes);
                            encode_pec_axis_long(sy, 0x00, &mut stitch_bytes);
                        }
                        x += sx;
                        y += sy;
                    }
                }
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
                current_stop_has_stitches = true;
            }
            StitchCommand::Other(_) => {}
        }
    }

    if min_x > max_x {
        bail!("cannot write PES for a design with no stitches");
    }
    // If trailing ColorChange added an empty color, trim the redundant trailing FE B0 + palette slot.
    if !current_stop_has_stitches && pec_indices.len() > 1 && stitch_bytes.len() >= 3 {
        let len = stitch_bytes.len();
        if stitch_bytes[len - 3] == 0xFE && stitch_bytes[len - 2] == 0xB0 {
            stitch_bytes.truncate(len - 3);
            pec_indices.pop();
        }
    }
    stitch_bytes.push(0xFF);

    let width_u16 = (max_x - min_x).clamp(0, u16::MAX as i32) as u16;
    let height_u16 = (max_y - min_y).clamp(0, u16::MAX as i32) as u16;

    // Minimal #PES0001 header (22 bytes) pointing directly to the PEC block.
    let pec_offset: u32 = 22;
    let mut out = Vec::new();
    out.extend_from_slice(b"#PES0001");
    out.extend_from_slice(&pec_offset.to_le_bytes());
    let hoop_code: u16 = if width_u16 <= 1000 && height_u16 <= 1000 { 0 } else { 1 };
    out.extend_from_slice(&hoop_code.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // sub-version
    out.extend_from_slice(&0u16.to_le_bytes()); // 0 PES objects (PEC-only container)
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&0x0000u16.to_le_bytes());
    debug_assert_eq!(out.len(), pec_offset as usize);

    // 512-byte PEC header
    let mut pec_header = vec![b' '; 512];
    pec_header[0..3].copy_from_slice(b"LA:");
    let label: String = design
        .name
        .chars()
        .map(|c| if c.is_ascii_graphic() || c == ' ' { c } else { '_' })
        .take(16)
        .collect();
    let lb = label.as_bytes();
    pec_header[3..3 + lb.len()].copy_from_slice(lb);
    pec_header[19] = 0x0D;
    pec_header[32] = 0xFF;
    pec_header[33] = 0x00;
    pec_header[34] = 0x06; // 48 px / 8 = 6 bytes per row
    pec_header[35] = 0x26; // 38 rows
    let clamped_colors = pec_indices.len().clamp(1, 255);
    pec_header[48] = (clamped_colors - 1) as u8;
    for (k, &idx) in pec_indices.iter().take(clamped_colors).enumerate() {
        pec_header[49 + k] = idx;
    }
    out.extend_from_slice(&pec_header);

    // 20-byte PEC stitch-stream header (bytes 512..532 of PEC block)
    let graphic_offset = (20 + stitch_bytes.len()) as u32;
    out.extend_from_slice(&[0x00, 0x00]);
    out.push((graphic_offset & 0xFF) as u8);
    out.push(((graphic_offset >> 8) & 0xFF) as u8);
    out.push(((graphic_offset >> 16) & 0xFF) as u8);
    out.extend_from_slice(&[0x31, 0xFF, 0xF0]);
    out.extend_from_slice(&width_u16.to_le_bytes());
    out.extend_from_slice(&height_u16.to_le_bytes());
    out.extend_from_slice(&[0xE0, 0x01, 0xB0, 0x01]);
    let x_org = (0x9000u16).wrapping_add((-min_x).clamp(-2047, 2047) as i16 as u16);
    let y_org = (0x9000u16).wrapping_add((-min_y).clamp(-2047, 2047) as i16 as u16);
    out.extend_from_slice(&x_org.to_be_bytes());
    out.extend_from_slice(&y_org.to_be_bytes());

    out.extend_from_slice(&stitch_bytes);

    // PEC 48x38 1bpp thumbnails: 1 composite + 1 per color stop (228 bytes each).
    let thumb = render_pec_thumbnail(design, min_x, max_x, min_y, max_y);
    out.extend_from_slice(&thumb);
    for _ in 0..clamped_colors {
        out.extend_from_slice(&thumb);
    }

    Ok(out)
}

fn encode_pec_axis_long(delta: i32, flags: u8, out: &mut Vec<u8>) {
    let clamped = delta.clamp(-2047, 2047);
    let raw = (clamped & 0x0FFF) as u16;
    out.push(0x80 | (flags & 0x70) | ((raw >> 8) as u8 & 0x0F));
    out.push((raw & 0xFF) as u8);
}

fn split_pec_delta(dx: i32, dy: i32, max_step: i32) -> Vec<(i32, i32)> {
    let max_abs = (dx as i64).abs().max((dy as i64).abs());
    let n = ((max_abs + max_step as i64 - 1) / max_step as i64).max(1) as i32;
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

fn render_pec_thumbnail(
    design: &Design,
    min_x: i32,
    max_x: i32,
    min_y_down: i32,
    max_y_down: i32,
) -> [u8; 228] {
    let mut buf = [0u8; 228]; // 6 bytes/row * 38 rows
    let span_x = (max_x - min_x).max(1) as f64;
    let span_y = (max_y_down - min_y_down).max(1) as f64;
    let scale = (45.0 / span_x).min(35.0 / span_y);
    let ox = 1.5 + (45.0 - span_x * scale) * 0.5;
    let oy = 1.5 + (35.0 - span_y * scale) * 0.5;
    for pt in &design.points {
        if pt.command.is_drawn_stitch() {
            let px = ((pt.x - min_x) as f64 * scale + ox).round().clamp(0.0, 47.0) as usize;
            let py = (((-pt.y) - min_y_down) as f64 * scale + oy)
                .round()
                .clamp(0.0, 37.0) as usize;
            buf[py * 6 + px / 8] |= 1 << (px % 8);
        }
    }
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pes_write_and_read_round_trips_colors_and_stitches() {
        let design = Design {
            name: "HeartBadge".to_owned(),
            threads: vec![
                Thread::from_parts(Some("#ec3365".to_owned()), Some("Red".to_owned()), None, None),
                Thread::from_parts(Some("#0f75ff".to_owned()), Some("Blue".to_owned()), None, None),
            ],
            points: vec![
                StitchPoint { x: 0, y: 0, command: StitchCommand::Stitch },
                StitchPoint { x: 40, y: 20, command: StitchCommand::Stitch },
                StitchPoint { x: 80, y: -15, command: StitchCommand::Stitch },
                StitchPoint { x: 80, y: -15, command: StitchCommand::ColorChange },
                StitchPoint { x: -120, y: 90, command: StitchCommand::Trim },
                StitchPoint { x: -120, y: 90, command: StitchCommand::Stitch },
                StitchPoint { x: -90, y: 120, command: StitchCommand::Stitch },
                StitchPoint { x: -90, y: 120, command: StitchCommand::End },
            ],
        };
        let bytes = write_pes(&design).unwrap();
        assert!(bytes.starts_with(b"#PES0001"));
        let loaded = read_pes(&bytes, "fallback").unwrap();
        assert_eq!(loaded.name, "HeartBadge");
        assert_eq!(loaded.threads.len(), 2);
        assert_eq!(loaded.threads[0].brand.as_deref(), Some("Brother"));
        let stitched: Vec<(i32, i32)> = loaded
            .points
            .iter()
            .filter(|p| p.command.is_drawn_stitch())
            .map(|p| (p.x, p.y))
            .collect();
        assert_eq!(stitched, vec![(0, 0), (40, 20), (80, -15), (-120, 90), (-90, 120)]);
    }
}
