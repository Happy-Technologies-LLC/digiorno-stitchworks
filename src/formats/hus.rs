//! Husqvarna `.HUS` binary reader.
//!
//! Ported from `HusReader.py`, `EmbCompress.py`, and `EmbThreadHus.py` in pyembroidery (MIT).
//! Copyright (c) 2018 pyembroidery contributors.
//! See `third_party/pyembroidery-LICENSE.txt`.
//!
//! HUS stores +Y up. pyembroidery negates Y because its internal space is +Y down;
//! this crate's [`Design`] space is already +Y up, so Y is kept as decoded.

use crate::color::Rgb;
use crate::formats::emb_compress::expand;
use crate::formats::ensure_end_point;
use crate::model::{Design, StitchCommand, StitchPoint, Thread};
use anyhow::{Result, bail};

const HUS_HEADER_LEN: usize = 0x2A;

/// Husqvarna HUS thread palette: `(hex, name, catalog)`.
const HUS_THREADS: [(&str, &str, &str); 29] = [
    ("#000000", "Black", "026"),
    ("#0000e7", "Blue", "005"),
    ("#00c600", "Green", "002"),
    ("#ff0000", "Red", "014"),
    ("#840084", "Purple", "008"),
    ("#ffff00", "Yellow", "020"),
    ("#848484", "Grey", "024"),
    ("#8484e7", "Light Blue", "006"),
    ("#00ff84", "Light Green", "003"),
    ("#ff7b31", "Orange", "017"),
    ("#ff8ca5", "Pink", "011"),
    ("#845200", "Brown", "028"),
    ("#ffffff", "White", "022"),
    ("#000084", "Dark Blue", "004"),
    ("#008400", "Dark Green", "001"),
    ("#7b0000", "Dark Red", "013"),
    ("#ff6384", "Light Red", "015"),
    ("#522952", "Dark Purple", "007"),
    ("#ff00ff", "Light Purple", "009"),
    ("#ffde00", "Dark Yellow", "019"),
    ("#ffff9c", "Light Yellow", "021"),
    ("#525252", "Dark Grey", "025"),
    ("#d6d6d6", "Light Grey", "023"),
    ("#ff5208", "Dark Orange", "016"),
    ("#ff9c5a", "Light Orange", "018"),
    ("#ff52b5", "Dark Pink", "010"),
    ("#ffc6de", "Light Pink", "012"),
    ("#523100", "Dark Brown", "027"),
    ("#b5a584", "Light Brown", "029"),
];

/// Parse a Husqvarna `.HUS` byte slice into a [`Design`].
pub fn read_hus(bytes: &[u8], fallback_name: &str) -> Result<Design> {
    if bytes.len() < HUS_HEADER_LEN {
        bail!("HUS file is too short ({} bytes)", bytes.len());
    }
    let number_of_stitches = read_i32_le(bytes, 4)? as usize;
    let number_of_colors = read_i32_le(bytes, 8)? as usize;
    if number_of_stitches == 0 {
        bail!("HUS file contains no stitches");
    }
    if number_of_colors == 0 || number_of_colors > 255 {
        bail!("HUS file has an invalid color count ({number_of_colors})");
    }

    let command_offset = read_i32_le(bytes, 20)? as usize;
    let x_offset = read_i32_le(bytes, 24)? as usize;
    let y_offset = read_i32_le(bytes, 28)? as usize;
    if command_offset < HUS_HEADER_LEN
        || x_offset < command_offset
        || y_offset < x_offset
        || y_offset > bytes.len()
    {
        bail!("HUS file has invalid compressed-stream offsets");
    }

    let color_table_end = HUS_HEADER_LEN + number_of_colors * 2;
    if color_table_end > bytes.len() {
        bail!("HUS file is truncated in the color table");
    }

    let mut threads = Vec::with_capacity(number_of_colors);
    for i in 0..number_of_colors {
        let index = read_u16_le(bytes, HUS_HEADER_LEN + i * 2)? as usize;
        threads.push(hus_thread(index));
    }

    let command_compressed = &bytes[command_offset..x_offset];
    let x_compressed = &bytes[x_offset..y_offset];
    let y_compressed = &bytes[y_offset..];
    let command_decompressed = expand(command_compressed, Some(number_of_stitches))?;
    let x_decompressed = expand(x_compressed, Some(number_of_stitches))?;
    let y_decompressed = expand(y_compressed, Some(number_of_stitches))?;
    let stitch_count = command_decompressed
        .len()
        .min(x_decompressed.len())
        .min(y_decompressed.len());

    let mut points = Vec::new();
    let mut x = 0i32;
    let mut y = 0i32;
    for i in 0..stitch_count {
        let cmd = command_decompressed[i];
        let dx = signed8(x_decompressed[i]);
        let dy = signed8(y_decompressed[i]);
        x += dx;
        y += dy;
        match cmd {
            0x80 => points.push(StitchPoint {
                x,
                y,
                command: StitchCommand::Stitch,
            }),
            0x81 => points.push(StitchPoint {
                x,
                y,
                command: StitchCommand::Jump,
            }),
            0x84 => points.push(StitchPoint {
                x,
                y,
                command: StitchCommand::ColorChange,
            }),
            0x88 => {
                if dx != 0 || dy != 0 {
                    points.push(StitchPoint {
                        x,
                        y,
                        command: StitchCommand::Jump,
                    });
                }
                points.push(StitchPoint {
                    x,
                    y,
                    command: StitchCommand::Trim,
                });
            }
            0x90 => break,
            _ => break,
        }
    }

    if !points.iter().any(|p| p.command.is_drawn_stitch()) {
        bail!("HUS file contains no stitches");
    }
    ensure_end_point(&mut points);

    let name = hus_name(bytes, fallback_name);
    Ok(Design {
        name,
        threads,
        points,
    })
}

fn hus_thread(index: usize) -> Thread {
    let (hex, name, catalog) = HUS_THREADS.get(index).copied().unwrap_or(HUS_THREADS[0]);
    let rgb = Rgb::parse(hex);
    Thread::from_parts(
        rgb.map(Rgb::to_hex).or_else(|| Some(hex.to_owned())),
        Some(name.to_owned()),
        Some(catalog.to_owned()),
        Some("Hus".to_owned()),
    )
}

fn hus_name(bytes: &[u8], fallback_name: &str) -> String {
    let raw = bytes.get(32..40).unwrap_or(&[]);
    let trimmed = raw
        .iter()
        .copied()
        .take_while(|&b| b != 0)
        .collect::<Vec<_>>();
    let name = String::from_utf8_lossy(&trimmed).trim().to_owned();
    if name.is_empty() {
        fallback_name.to_owned()
    } else {
        name
    }
}

fn signed8(b: u8) -> i32 {
    i32::from(b as i8)
}

fn read_i32_le(bytes: &[u8], offset: usize) -> Result<i32> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| anyhow::anyhow!("truncated HUS header"))?;
    Ok(i32::from_le_bytes(slice.try_into().unwrap()))
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Result<u16> {
    let slice = bytes
        .get(offset..offset + 2)
        .ok_or_else(|| anyhow::anyhow!("truncated HUS color table"))?;
    Ok(u16::from_le_bytes(slice.try_into().unwrap()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/hus-vip")
            .join(name)
    }

    #[test]
    fn reads_licensed_hus_samples() {
        for name in [
            "random1-me.hus",
            "random1-premier.hus",
            "scene-me.hus",
            "spiralbox-me.hus",
        ] {
            let bytes = fs::read(fixture(name)).unwrap();
            let design = read_hus(&bytes, name).unwrap_or_else(|err| panic!("{name}: {err:#}"));
            assert!(
                design.points.iter().any(|p| p.command.is_drawn_stitch()),
                "{name} should contain stitches"
            );
            assert!(!design.threads.is_empty(), "{name} should contain threads");
        }

        // Compared with pyembroidery 1.5.1 on the same MIT samples. pyembroidery uses +Y down,
        // so its Y values are the negation of this crate's +Y-up coordinates.
        let random = read_hus(&fs::read(fixture("random1-me.hus")).unwrap(), "random1-me").unwrap();
        assert_eq!(random.threads.len(), 10);
        assert_eq!(
            random
                .points
                .iter()
                .filter(|p| p.command.is_drawn_stitch())
                .count(),
            30
        );
        let first = random
            .points
            .iter()
            .find(|p| p.command.is_positioning_move())
            .unwrap();
        assert_eq!((first.x, first.y), (-77, -36));
        let stats = random.stats();
        assert_eq!((stats.left, stats.right, stats.bottom, stats.top), (-473, 474, -485, 484));
    }
}
