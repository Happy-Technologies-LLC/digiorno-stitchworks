//! Husqvarna Viking `.VIP` binary reader.
//!
//! Ported from `format-vip.c` in libembroidery (zlib).
//! Copyright (c) 2018-2026 The Embroidermodder Team and Josh Varga.
//! See `third_party/libembroidery-LICENCE.txt`.
//!
//! VIP shares HUS compression. The header stores an extra color-block length, and
//! thread colors are XOR-decoded with `vipDecodingTable`. Command bytes match HUS
//! (`0x81` jump, `0x88` trim). libembroidery's reader labels `0x81` as a trim; the
//! sample files use the HUS command set, so jumps stay jumps.

use crate::formats::emb_compress::expand;
use crate::formats::ensure_end_point;
use crate::model::{Design, StitchCommand, StitchPoint, Thread};
use anyhow::{Result, bail};

const VIP_HEADER_LEN: usize = 0x2E;

/// XOR table used to decode VIP thread colors. Copied from libembroidery `format-vip.c`.
const VIP_DECODING_TABLE: [u8; 400] = [
    0x2E, 0x82, 0xE4, 0x6F, 0x38, 0xA9, 0xDC, 0xC6, 0x7B, 0xB6, 0x28, 0xAC, 0xFD, 0xAA, 0x8A, 0x4E,
    0x76, 0x2E, 0xF0, 0xE4, 0x25, 0x1B, 0x8A, 0x68, 0x4E, 0x92, 0xB9, 0xB4, 0x95, 0xF0, 0x3E, 0xEF,
    0xF7, 0x40, 0x24, 0x18, 0x39, 0x31, 0xBB, 0xE1, 0x53, 0xA8, 0x1F, 0xB1, 0x3A, 0x07, 0xFB, 0xCB,
    0xE6, 0x00, 0x81, 0x50, 0x0E, 0x40, 0xE1, 0x2C, 0x73, 0x50, 0x0D, 0x91, 0xD6, 0x0A, 0x5D, 0xD6,
    0x8B, 0xB8, 0x62, 0xAE, 0x47, 0x00, 0x53, 0x5A, 0xB7, 0x80, 0xAA, 0x28, 0xF7, 0x5D, 0x70, 0x5E,
    0x2C, 0x0B, 0x98, 0xE3, 0xA0, 0x98, 0x60, 0x47, 0x89, 0x9B, 0x82, 0xFB, 0x40, 0xC9, 0xB4, 0x00,
    0x0E, 0x68, 0x6A, 0x1E, 0x09, 0x85, 0xC0, 0x53, 0x81, 0xD1, 0x98, 0x89, 0xAF, 0xE8, 0x85, 0x4F,
    0xE3, 0x69, 0x89, 0x03, 0xA1, 0x2E, 0x8F, 0xCF, 0xED, 0x91, 0x9F, 0x58, 0x1E, 0xD6, 0x84, 0x3C,
    0x09, 0x27, 0xBD, 0xF4, 0xC3, 0x90, 0xC0, 0x51, 0x1B, 0x2B, 0x63, 0xBC, 0xB9, 0x3D, 0x40, 0x4D,
    0x62, 0x6F, 0xE0, 0x8C, 0xF5, 0x5D, 0x08, 0xFD, 0x3D, 0x50, 0x36, 0xD7, 0xC9, 0xC9, 0x43, 0xE4,
    0x2D, 0xCB, 0x95, 0xB6, 0xF4, 0x0D, 0xEA, 0xC2, 0xFD, 0x66, 0x3F, 0x5E, 0xBD, 0x69, 0x06, 0x2A,
    0x03, 0x19, 0x47, 0x2B, 0xDF, 0x38, 0xEA, 0x4F, 0x80, 0x49, 0x95, 0xB2, 0xD6, 0xF9, 0x9A, 0x75,
    0xF4, 0xD8, 0x9B, 0x1D, 0xB0, 0xA4, 0x69, 0xDB, 0xA9, 0x21, 0x79, 0x6F, 0xD8, 0xDE, 0x33, 0xFE,
    0x9F, 0x04, 0xE5, 0x9A, 0x6B, 0x9B, 0x73, 0x83, 0x62, 0x7C, 0xB9, 0x66, 0x76, 0xF2, 0x5B, 0xC9,
    0x5E, 0xFC, 0x74, 0xAA, 0x6C, 0xF1, 0xCD, 0x93, 0xCE, 0xE9, 0x80, 0x53, 0x03, 0x3B, 0x97, 0x4B,
    0x39, 0x76, 0xC2, 0xC1, 0x56, 0xCB, 0x70, 0xFD, 0x3B, 0x3E, 0x52, 0x57, 0x81, 0x5D, 0x56, 0x8D,
    0x51, 0x90, 0xD4, 0x76, 0xD7, 0xD5, 0x16, 0x02, 0x6D, 0xF2, 0x4D, 0xE1, 0x0E, 0x96, 0x4F, 0xA1,
    0x3A, 0xA0, 0x60, 0x59, 0x64, 0x04, 0x1A, 0xE4, 0x67, 0xB6, 0xED, 0x3F, 0x74, 0x20, 0x55, 0x1F,
    0xFB, 0x23, 0x92, 0x91, 0x53, 0xC8, 0x65, 0xAB, 0x9D, 0x51, 0xD6, 0x73, 0xDE, 0x01, 0xB1, 0x80,
    0xB7, 0xC0, 0xD6, 0x80, 0x1C, 0x2E, 0x3C, 0x83, 0x63, 0xEE, 0xBC, 0x33, 0x25, 0xE2, 0x0E, 0x7A,
    0x67, 0xDE, 0x3F, 0x71, 0x14, 0x49, 0x9C, 0x92, 0x93, 0x0D, 0x26, 0x9A, 0x0E, 0xDA, 0xED, 0x6F,
    0xA4, 0x89, 0x0C, 0x1B, 0xF0, 0xA1, 0xDF, 0xE1, 0x9E, 0x3C, 0x04, 0x78, 0xE4, 0xAB, 0x6D, 0xFF,
    0x9C, 0xAF, 0xCA, 0xC7, 0x88, 0x17, 0x9C, 0xE5, 0xB7, 0x33, 0x6D, 0xDC, 0xED, 0x8F, 0x6C, 0x18,
    0x1D, 0x71, 0x06, 0xB1, 0xC5, 0xE2, 0xCF, 0x13, 0x77, 0x81, 0xC5, 0xB7, 0x0A, 0x14, 0x0A, 0x6B,
    0x40, 0x26, 0xA0, 0x88, 0xD1, 0x62, 0x6A, 0xB3, 0x50, 0x12, 0xB9, 0x9B, 0xB5, 0x83, 0x9B, 0x37,
];

/// Parse a Husqvarna Viking `.VIP` byte slice into a [`Design`].
pub fn read_vip(bytes: &[u8], fallback_name: &str) -> Result<Design> {
    if bytes.len() < VIP_HEADER_LEN {
        bail!("VIP file is too short ({} bytes)", bytes.len());
    }
    let number_of_stitches = read_i32_le(bytes, 4)? as usize;
    let number_of_colors = read_i32_le(bytes, 8)? as usize;
    if number_of_stitches == 0 {
        bail!("VIP file contains no stitches");
    }
    if number_of_colors == 0 || number_of_colors > 64 {
        bail!("VIP file has an invalid color count ({number_of_colors})");
    }

    let attribute_offset = read_i32_le(bytes, 20)? as usize;
    let x_offset = read_i32_le(bytes, 24)? as usize;
    let y_offset = read_i32_le(bytes, 28)? as usize;
    if attribute_offset < VIP_HEADER_LEN
        || x_offset < attribute_offset
        || y_offset < x_offset
        || y_offset > bytes.len()
    {
        bail!("VIP file has invalid compressed-stream offsets");
    }

    let color_length = read_i32_le(bytes, 42)? as usize;
    if color_length < number_of_colors * 4 {
        bail!("VIP color block is shorter than the color count");
    }
    let color_start = 46usize;
    let color_end = color_start + color_length;
    if color_end > bytes.len() {
        bail!("VIP file is truncated in the color table");
    }

    let mut decoded = vec![0u8; number_of_colors * 4];
    let mut prev = 0u8;
    for i in 0..number_of_colors * 4 {
        let input = bytes[color_start + i];
        let table = VIP_DECODING_TABLE[i % VIP_DECODING_TABLE.len()];
        decoded[i] = (input ^ table) ^ prev;
        prev = input;
    }

    let mut threads = Vec::with_capacity(number_of_colors);
    for i in 0..number_of_colors {
        let start = i * 4;
        let rgb = crate::color::Rgb::new(decoded[start], decoded[start + 1], decoded[start + 2]);
        threads.push(Thread::from_parts(
            Some(rgb.to_hex()),
            None,
            None,
            Some("VIP".to_owned()),
        ));
    }

    let attribute_compressed = &bytes[attribute_offset..x_offset];
    let x_compressed = &bytes[x_offset..y_offset];
    let y_compressed = &bytes[y_offset..];
    let attributes = expand(attribute_compressed, Some(number_of_stitches))?;
    let xs = expand(x_compressed, Some(number_of_stitches))?;
    let ys = expand(y_compressed, Some(number_of_stitches))?;
    let stitch_count = attributes.len().min(xs.len()).min(ys.len());

    let mut points = Vec::new();
    let mut x = 0i32;
    let mut y = 0i32;
    for i in 0..stitch_count {
        let dx = vip_decode_byte(xs[i]);
        let dy = vip_decode_byte(ys[i]);
        x += dx;
        y += dy;
        match attributes[i] {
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
        bail!("VIP file contains no stitches");
    }
    ensure_end_point(&mut points);

    Ok(Design {
        name: fallback_name.to_owned(),
        threads,
        points,
    })
}

fn vip_decode_byte(b: u8) -> i32 {
    if b >= 0x80 {
        -i32::from((!b).wrapping_add(1))
    } else {
        i32::from(b)
    }
}

fn read_i32_le(bytes: &[u8], offset: usize) -> Result<i32> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| anyhow::anyhow!("truncated VIP header"))?;
    Ok(i32::from_le_bytes(slice.try_into().unwrap()))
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
    fn vip_decode_byte_matches_libembroidery() {
        assert_eq!(vip_decode_byte(0x00), 0);
        assert_eq!(vip_decode_byte(0x7F), 127);
        assert_eq!(vip_decode_byte(0x80), -128);
        assert_eq!(vip_decode_byte(0xFF), -1);
    }

    #[test]
    fn reads_licensed_vip_samples() {
        for name in [
            "random1-me.vip",
            "random1-premier.vip",
            "scene-me.vip",
            "spiralbox-me.vip",
        ] {
            let bytes = fs::read(fixture(name)).unwrap();
            let design = read_vip(&bytes, name).unwrap_or_else(|err| panic!("{name}: {err:#}"));
            assert!(
                design.points.iter().any(|p| p.command.is_drawn_stitch()),
                "{name} should contain stitches"
            );
            assert!(!design.threads.is_empty(), "{name} should contain threads");
        }

        // Geometry and decoded RGB match libembroidery readVip() on the same sample.
        // Command 0x81 is kept as a jump, matching the HUS command set used by these files.
        let random = read_vip(&fs::read(fixture("random1-me.vip")).unwrap(), "random1-me").unwrap();
        assert_eq!(random.threads.len(), 10);
        let first = random
            .points
            .iter()
            .find(|p| p.command.is_positioning_move())
            .unwrap();
        assert_eq!((first.x, first.y), (-77, -36));
        let stats = random.stats();
        assert_eq!((stats.left, stats.right, stats.bottom, stats.top), (-473, 474, -485, 484));
        assert_eq!(
            random
                .points
                .iter()
                .filter(|p| p.command == crate::model::StitchCommand::Jump)
                .count(),
            184
        );
    }
}
