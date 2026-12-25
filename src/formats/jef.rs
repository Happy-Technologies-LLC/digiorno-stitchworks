//! Janome `.JEF` binary reader.
//!
//! Decodes the JEF header, 78-color Janome thread table, and 2-byte relative stitch
//! stream (`0.1 mm`, `+X` right, `+Y` up).

use crate::color::Rgb;
use crate::formats::ensure_end_point;
use crate::model::{Design, StitchCommand, StitchPoint, Thread};
use anyhow::{Result, bail};

/// Standard Janome JEF thread palette `(name, Rgb)` indexed by 1-based JEF color code.
const JANOME_PALETTE: [(&str, Rgb); 79] = [
    ("Unknown", Rgb::new(0, 0, 0)),
    ("Black", Rgb::new(0, 0, 0)),
    ("White", Rgb::new(255, 255, 255)),
    ("Sunflower", Rgb::new(255, 255, 23)),
    ("Hazel", Rgb::new(250, 160, 96)),
    ("Green", Rgb::new(92, 118, 73)),
    ("Medium Green", Rgb::new(64, 192, 48)),
    ("Pale Green", Rgb::new(101, 194, 147)),
    ("Purple", Rgb::new(172, 100, 186)),
    ("Pink", Rgb::new(240, 128, 160)),
    ("Vermilion", Rgb::new(249, 103, 107)),
    ("Ivory White", Rgb::new(227, 203, 179)),
    ("Pale Yellow", Rgb::new(229, 224, 127)),
    ("Yellow", Rgb::new(255, 242, 0)),
    ("Dark Brown", Rgb::new(112, 68, 34)),
    ("Brick Red", Rgb::new(156, 36, 44)),
    ("Pale Blue", Rgb::new(152, 204, 240)),
    ("Light Blue", Rgb::new(72, 148, 220)),
    ("Bright Blue", Rgb::new(24, 88, 196)),
    ("Dark Blue", Rgb::new(20, 44, 122)),
    ("Dark Gray", Rgb::new(92, 96, 102)),
    ("Coral", Rgb::new(244, 124, 104)),
    ("Light Pink", Rgb::new(250, 188, 204)),
    ("Deep Pink", Rgb::new(212, 68, 126)),
    ("Sky Blue", Rgb::new(112, 184, 228)),
    ("Ocean Blue", Rgb::new(36, 118, 178)),
    ("Peacock Green", Rgb::new(24, 134, 124)),
    ("Yellow Green", Rgb::new(156, 206, 72)),
    ("Bright Green", Rgb::new(36, 164, 68)),
    ("Forest Green", Rgb::new(34, 104, 52)),
    ("Dark Green", Rgb::new(24, 72, 40)),
    ("Light Orange", Rgb::new(252, 172, 84)),
    ("Orange", Rgb::new(242, 118, 36)),
    ("Deep Orange", Rgb::new(216, 78, 24)),
    ("Red", Rgb::new(220, 28, 36)),
    ("Crimson", Rgb::new(168, 20, 48)),
    ("Burgundy", Rgb::new(118, 24, 48)),
    ("Lavender", Rgb::new(186, 152, 214)),
    ("Violet", Rgb::new(124, 64, 168)),
    ("Dark Purple", Rgb::new(76, 32, 114)),
    ("Cream", Rgb::new(246, 236, 202)),
    ("Beige", Rgb::new(216, 194, 158)),
    ("Tan", Rgb::new(186, 146, 98)),
    ("Brown", Rgb::new(136, 86, 46)),
    ("Sienna", Rgb::new(152, 74, 42)),
    ("Silver Gray", Rgb::new(186, 190, 196)),
    ("Medium Gray", Rgb::new(136, 140, 146)),
    ("Charcoal", Rgb::new(62, 66, 72)),
    ("Gold", Rgb::new(212, 166, 42)),
    ("Mustard", Rgb::new(188, 148, 38)),
    ("Olive", Rgb::new(118, 124, 48)),
    ("Teal", Rgb::new(26, 126, 132)),
    ("Turquoise", Rgb::new(64, 198, 204)),
    ("Aqua", Rgb::new(128, 218, 224)),
    ("Navy", Rgb::new(22, 34, 88)),
    ("Royal Blue", Rgb::new(32, 76, 176)),
    ("Periwinkle", Rgb::new(116, 136, 206)),
    ("Magenta", Rgb::new(208, 42, 136)),
    ("Fuchsia", Rgb::new(232, 56, 148)),
    ("Rose", Rgb::new(216, 102, 124)),
    ("Salmon", Rgb::new(246, 142, 124)),
    ("Peach", Rgb::new(252, 196, 162)),
    ("Apricot", Rgb::new(246, 164, 104)),
    ("Lemon", Rgb::new(252, 244, 112)),
    ("Chartreuse", Rgb::new(196, 224, 68)),
    ("Mint", Rgb::new(152, 224, 184)),
    ("Sage", Rgb::new(134, 166, 132)),
    ("Moss", Rgb::new(86, 112, 58)),
    ("Slate Blue", Rgb::new(88, 114, 148)),
    ("Steel Gray", Rgb::new(114, 126, 138)),
    ("Taupe", Rgb::new(148, 132, 118)),
    ("Chestnut", Rgb::new(118, 62, 42)),
    ("Mahogany", Rgb::new(98, 38, 34)),
    ("Plum", Rgb::new(112, 42, 86)),
    ("Orchid", Rgb::new(206, 124, 196)),
    ("Lilac", Rgb::new(204, 172, 226)),
    ("Warm White", Rgb::new(250, 246, 236)),
    ("Dark Teal", Rgb::new(18, 86, 94)),
    ("Copper", Rgb::new(184, 104, 56)),
];

/// Read a Janome `.JEF` byte slice into a [`Design`].
pub fn read_jef(bytes: &[u8], fallback_name: &str) -> Result<Design> {
    if bytes.len() < 116 {
        bail!("JEF header is truncated ({} bytes)", bytes.len());
    }
    let stitch_offset = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let thread_count = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]) as usize;
    if stitch_offset < 116 || stitch_offset >= bytes.len() {
        bail!("invalid JEF stitch offset {stitch_offset:#x}");
    }

    let mut threads = Vec::with_capacity(thread_count.max(1));
    let color_table_end = (116 + thread_count.saturating_mul(4)).min(stitch_offset);
    for chunk in bytes[116..color_table_end].chunks_exact(4) {
        let code = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as usize;
        let (name, rgb) = JANOME_PALETTE
            .get(code)
            .copied()
            .unwrap_or(JANOME_PALETTE[1]);
        threads.push(Thread::from_parts(
            Some(rgb.to_hex()),
            Some(name.to_owned()),
            Some(format!("{code:03}")),
            Some("Janome".to_owned()),
        ));
    }
    if threads.is_empty() {
        threads.push(Thread::from_parts(
            Some("#000000".to_owned()),
            Some("Black".to_owned()),
            None,
            Some("Janome".to_owned()),
        ));
    }

    let stream = &bytes[stitch_offset..];
    let mut points = Vec::new();
    let mut x = 0i32;
    let mut y = 0i32;
    let mut i = 0usize;

    while i + 1 < stream.len() {
        let b0 = stream[i];
        let b1 = stream[i + 1];
        i += 2;
        if b0 == 0x80 {
            match b1 {
                0x01 => {
                    // Color change (usually followed by 0x00, 0x00).
                    if i + 1 < stream.len() && stream[i] == 0x00 && stream[i + 1] == 0x00 {
                        i += 2;
                    }
                    points.push(StitchPoint {
                        x,
                        y,
                        command: StitchCommand::ColorChange,
                    });
                }
                0x02 | 0x04 => {
                    // Jump / Trim followed by (dx, dy).
                    if i + 1 >= stream.len() {
                        break;
                    }
                    let dx = stream[i] as i8 as i32;
                    let dy = stream[i + 1] as i8 as i32;
                    i += 2;
                    x += dx;
                    y += dy;
                    points.push(StitchPoint {
                        x,
                        y,
                        command: if dx == 0 && dy == 0 {
                            StitchCommand::Trim
                        } else {
                            StitchCommand::Jump
                        },
                    });
                }
                0x10 => break, // End of design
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
        bail!("JEF file contains no stitches");
    }
    ensure_end_point(&mut points);

    Ok(Design {
        name: fallback_name.to_owned(),
        threads,
        points,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_minimal_jef_with_palette_and_color_change() {
        let mut blob = vec![0u8; 116 + 8]; // 2 threads
        let stitch_offset = blob.len() as u32;
        blob[0..4].copy_from_slice(&stitch_offset.to_le_bytes());
        blob[24..28].copy_from_slice(&2u32.to_le_bytes()); // 2 threads
        blob[116..120].copy_from_slice(&34u32.to_le_bytes()); // Red
        blob[120..124].copy_from_slice(&18u32.to_le_bytes()); // Bright Blue
        // Stitches: (20, 10), color change, jump (30, -10), stitch (10, 10), end
        blob.extend_from_slice(&[
            20, 10,
            0x80, 0x01, 0x00, 0x00,
            0x80, 0x02, 30, (-10i8) as u8,
            10, 10,
            0x80, 0x10,
        ]);

        let design = read_jef(&blob, "JanomeSample").unwrap();
        assert_eq!(design.name, "JanomeSample");
        assert_eq!(design.threads.len(), 2);
        assert_eq!(design.threads[0].description.as_deref(), Some("Red"));
        assert_eq!(design.threads[1].description.as_deref(), Some("Bright Blue"));
        let stitched: Vec<(i32, i32)> = design
            .points
            .iter()
            .filter(|p| p.command.is_drawn_stitch())
            .map(|p| (p.x, p.y))
            .collect();
        assert_eq!(stitched, vec![(20, 10), (60, 10)]);
    }
}
