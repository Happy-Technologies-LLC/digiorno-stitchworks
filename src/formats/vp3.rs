//! Husqvarna Viking `.VP3` binary reader.
//!
//! Enables Designer 1 owners to load modern Husqvarna/Viking `.VP3` designs directly
//! (preserving full 24-bit RGB thread colors, brands, catalog numbers, and descriptions)
//! and convert them straight to Designer 1 `.SHV` or Gotek floppies.

use crate::color::Rgb;
use crate::formats::ensure_end_point;
use crate::model::{Design, StitchCommand, StitchPoint, Thread};
use anyhow::{Result, bail};

/// Read a Husqvarna Viking `.VP3` byte slice into a [`Design`].
pub fn read_vp3(bytes: &[u8], fallback_name: &str) -> Result<Design> {
    if bytes.len() < 16 || &bytes[..6] != b"%vsm%\0" {
        bail!("invalid VP3 file (missing %vsm% magic)");
    }

    let mut cur = Cursor::new(bytes);
    cur.skip(6)?; // "%vsm%\0"
    let _software_id = cur.read_utf16be_pascal_str()?;

    // Outer design collection block: 0x00 0x02 0x00 + u32be length
    let tag = cur.read_bytes(3)?;
    if tag != [0x00, 0x02, 0x00] {
        bail!("unexpected VP3 top-level block tag {:02x?}", tag);
    }
    let outer_len = cur.read_u32be()? as usize;
    let outer_end = (cur.pos + outer_len).min(bytes.len());
    let file_notes = cur.read_utf16be_pascal_str()?;

    // File bounds + metadata (40 bytes):
    // 4x i32be extents (16), 3x u8 (3), 1x u8 (1), 3x i32be (12), 2x i32be width/height (8)
    // followed by 0x00 0x03 0x00 design block(s). Some variants vary slightly in header length,
    // so we advance cleanly past the fixed bounds or locate the `0x00 0x03 0x00` design block.
    let mut threads = Vec::new();
    let mut points = Vec::new();
    let mut design_name = String::new();
    let mut cur_x_microns = 0i32;
    let mut cur_y_microns = 0i32;

    // Scan forward for 0x00 0x03 0x00 design blocks inside outer_end.
    while let Some(rel) = find_subslice(&bytes[cur.pos..outer_end], &[0x00, 0x03, 0x00]) {
        cur.pos += rel + 3;
        if cur.pos + 4 > outer_end {
            break;
        }
        let design_len = cur.read_u32be()? as usize;
        let design_end = (cur.pos + design_len).min(outer_end);

        // Origin offset in 1/1000 mm (microns): center_x, center_y, unknown_b
        if cur.pos + 9 > design_end {
            cur.pos = design_end;
            continue;
        }
        let origin_x = cur.read_i32be()?;
        let origin_y = cur.read_i32be()?;
        let _u = cur.read_u8()?;

        // Skip remaining design header bytes until first color block `0x00 0x05 0x00`.
        // Note: VP3 stores `0x00 0x05 0x00` per color block inside each `0x00 0x03 0x00` design block.
        let mut color_pos = cur.pos;
        while let Some(c_rel) = find_subslice(&bytes[color_pos..design_end], &[0x00, 0x05, 0x00]) {
            let mut ccur = Cursor::new(bytes);
            ccur.pos = color_pos + c_rel + 3;
            if ccur.pos + 4 > design_end {
                break;
            }
            let color_len = ccur.read_u32be()? as usize;
            // A false `00 05 00` can appear in UTF-16 header text. Reject lengths that
            // do not fit, and on a failed parse advance by one byte so the real tag is not skipped.
            if color_len == 0 || ccur.pos + color_len > design_end {
                color_pos += c_rel + 1;
                continue;
            }
            let color_end = ccur.pos + color_len;
            if parse_vp3_color_block(
                &mut ccur,
                color_end,
                origin_x,
                origin_y,
                &mut cur_x_microns,
                &mut cur_y_microns,
                &mut threads,
                &mut points,
            )
            .is_ok()
            {
                color_pos = color_end;
            } else {
                color_pos += c_rel + 1;
            }
        }
        cur.pos = design_end;
    }

    if !points.iter().any(|p| p.command.is_drawn_stitch()) {
        bail!("VP3 file contains no decodable stitch blocks");
    }

    if design_name.is_empty() {
        let cleaned = file_notes.trim();
        if !cleaned.is_empty() && cleaned.len() <= 48 {
            design_name = cleaned.to_owned();
        } else {
            design_name = fallback_name.to_owned();
        }
    }
    ensure_end_point(&mut points);

    Ok(Design {
        name: design_name,
        threads,
        points,
    })
}

#[allow(clippy::too_many_arguments)]
fn parse_vp3_color_block(
    cur: &mut Cursor<'_>,
    block_end: usize,
    origin_x: i32,
    origin_y: i32,
    cur_x_microns: &mut i32,
    cur_y_microns: &mut i32,
    threads: &mut Vec<Thread>,
    points: &mut Vec<StitchPoint>,
) -> Result<()> {
    // Start offset of this color block (microns, relative to design origin).
    let start_dx = cur.read_i32be()?;
    let start_dy = cur.read_i32be()?;
    let color_parts = cur.read_u8()?;
    let _transition = cur.read_u8()?;

    let mut rgb = Rgb::new(0, 0, 0);
    let mut got_rgb = false;
    for _ in 0..color_parts.max(1) {
        if cur.pos + 6 > block_end {
            bail!("truncated VP3 color entry");
        }
        let r = cur.read_u8()?;
        let g = cur.read_u8()?;
        let b = cur.read_u8()?;
        let _parts = cur.read_u8()?;
        let _color_length = cur.read_u16be()?;
        if !got_rgb {
            rgb = Rgb::new(r, g, b);
            got_rgb = true;
        }
    }

    let _thread_type = cur.read_u8()?;
    let _thread_weight = cur.read_u8()?;
    let catalog = cur.read_ascii_pascal_str()?;
    let desc = cur.read_ascii_pascal_str()?;
    let brand = cur.read_ascii_pascal_str()?;

    // Trailing displacement (8 bytes) + optional unknown metadata before `0x00 0x01 0x00` stitch block.
    let stitch_rel = find_subslice(&cur.bytes[cur.pos..block_end], &[0x00, 0x01, 0x00])
        .ok_or_else(|| anyhow::anyhow!("missing VP3 stitch sub-block"))?;
    cur.pos += stitch_rel + 3;
    let stitch_len = cur.read_u32be()? as usize;
    let stitch_end = (cur.pos + stitch_len).min(block_end);
    // Skip 3-byte stitch block header (0x0A, 0xF6, 0x00).
    if cur.pos + 3 > stitch_end {
        bail!("truncated VP3 stitch sub-block header");
    }
    cur.skip(3)?;

    if !threads.is_empty() {
        points.push(StitchPoint {
            x: (*cur_x_microns as f64 / 100.0).round() as i32,
            y: (*cur_y_microns as f64 / 100.0).round() as i32,
            command: StitchCommand::ColorChange,
        });
    }

    threads.push(Thread::from_parts(
        Some(rgb.to_hex()),
        (!desc.is_empty()).then_some(desc),
        (!catalog.is_empty()).then_some(catalog),
        (!brand.is_empty()).then_some(brand),
    ));

    // Absolute start position in 0.1 mm units (VP3 origin/start are in microns = 0.001 mm,
    // stitch deltas are in 0.1 mm = 100 microns, +Y up in design coords / -Y in stream).
    let mut x = ((origin_x + start_dx) as f64 / 100.0).round() as i32;
    let mut y = ((origin_y - start_dy) as f64 / 100.0).round() as i32;
    points.push(StitchPoint {
        x,
        y,
        command: StitchCommand::Jump,
    });

    while cur.pos + 1 < stitch_end {
        let a = cur.read_u8()?;
        let b = cur.read_u8()?;
        if a == 0x80 {
            match b {
                0x01 => {
                    // Long 16-bit stitch. pyembroidery treats these as stitches, not jumps,
                    // and always skips the two trailing bytes (usually 0x80 0x02).
                    if cur.pos + 4 > stitch_end {
                        break;
                    }
                    let dx = cur.read_i16be()? as i32;
                    let dy = cur.read_i16be()? as i32;
                    if cur.pos + 2 <= stitch_end {
                        cur.skip(2)?;
                    }
                    x += dx;
                    y -= dy;
                    points.push(StitchPoint {
                        x,
                        y,
                        command: StitchCommand::Stitch,
                    });
                }
                0x02 => {
                    // Seen after 0x80 0x01. Alone it has no effect and is not end-of-block.
                }
                0x03 => {
                    points.push(StitchPoint {
                        x,
                        y,
                        command: StitchCommand::Trim,
                    });
                }
                _ => {}
            }
        } else {
            let dx = a as i8 as i32;
            let dy = b as i8 as i32;
            x += dx;
            y -= dy;
            points.push(StitchPoint {
                x,
                y,
                command: StitchCommand::Stitch,
            });
        }
    }

    *cur_x_microns = x * 100;
    *cur_y_microns = y * 100;
    Ok(())
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn skip(&mut self, n: usize) -> Result<()> {
        if self.pos + n > self.bytes.len() {
            bail!("unexpected EOF in VP3");
        }
        self.pos += n;
        Ok(())
    }

    fn read_u8(&mut self) -> Result<u8> {
        if self.pos >= self.bytes.len() {
            bail!("unexpected EOF in VP3");
        }
        let v = self.bytes[self.pos];
        self.pos += 1;
        Ok(v)
    }

    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.pos + n > self.bytes.len() {
            bail!("unexpected EOF in VP3");
        }
        let s = &self.bytes[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    fn read_u16be(&mut self) -> Result<u16> {
        let b = self.read_bytes(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn read_i16be(&mut self) -> Result<i16> {
        let b = self.read_bytes(2)?;
        Ok(i16::from_be_bytes([b[0], b[1]]))
    }

    fn read_u32be(&mut self) -> Result<u32> {
        let b = self.read_bytes(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_i32be(&mut self) -> Result<i32> {
        let b = self.read_bytes(4)?;
        Ok(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_utf16be_pascal_str(&mut self) -> Result<String> {
        let byte_len = self.read_u16be()? as usize;
        let raw = self.read_bytes(byte_len)?;
        let units: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        Ok(String::from_utf16_lossy(&units)
            .trim_matches('\0')
            .to_owned())
    }

    fn read_ascii_pascal_str(&mut self) -> Result<String> {
        let byte_len = self.read_u16be()? as usize;
        let raw = self.read_bytes(byte_len)?;
        Ok(String::from_utf8_lossy(raw)
            .trim_matches(|c: char| c == '\0' || c.is_whitespace())
            .to_owned())
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shv::{ShvOptions, build_shv, validate_generated_shv};

    fn write_utf16be_pascal(out: &mut Vec<u8>, s: &str) {
        let units: Vec<u16> = s.encode_utf16().collect();
        out.extend_from_slice(&((units.len() * 2) as u16).to_be_bytes());
        for u in units {
            out.extend_from_slice(&u.to_be_bytes());
        }
    }

    fn write_ascii_pascal(out: &mut Vec<u8>, s: &str) {
        out.extend_from_slice(&(s.len() as u16).to_be_bytes());
        out.extend_from_slice(s.as_bytes());
    }

    #[test]
    fn reads_vp3_thread_metadata_stitches_and_converts_to_valid_shv() {
        let mut color_block = Vec::new();
        color_block.extend_from_slice(&0i32.to_be_bytes()); // start_dx
        color_block.extend_from_slice(&0i32.to_be_bytes()); // start_dy
        color_block.extend_from_slice(&[1, 0]); // 1 color, no transition
        color_block.extend_from_slice(&[14, 95, 187, 1, 0, 0]); // RGB(14, 95, 187), parts, u16 length
        color_block.extend_from_slice(&[0, 40]); // type, weight
        write_ascii_pascal(&mut color_block, "3622");
        write_ascii_pascal(&mut color_block, "Viking Blue");
        write_ascii_pascal(&mut color_block, "Isacord");
        color_block.extend_from_slice(&[0u8; 8]); // trailing dx/dy

        let stitch_payload = vec![0x0A, 0xF6, 0x00, 30, 0, 0, (-30i8) as u8, 0x80, 0x02];
        color_block.extend_from_slice(&[0x00, 0x01, 0x00]);
        color_block.extend_from_slice(&(stitch_payload.len() as u32).to_be_bytes());
        color_block.extend_from_slice(&stitch_payload);

        let mut design_block = Vec::new();
        design_block.extend_from_slice(&0i32.to_be_bytes()); // origin_x
        design_block.extend_from_slice(&0i32.to_be_bytes()); // origin_y
        design_block.push(0);
        design_block.extend_from_slice(&[0x00, 0x05, 0x00]);
        design_block.extend_from_slice(&(color_block.len() as u32).to_be_bytes());
        design_block.extend_from_slice(&color_block);

        let mut outer = Vec::new();
        write_utf16be_pascal(&mut outer, "Viking Crest");
        outer.extend_from_slice(&[0u8; 40]);
        outer.extend_from_slice(&[0x00, 0x03, 0x00]);
        outer.extend_from_slice(&(design_block.len() as u32).to_be_bytes());
        outer.extend_from_slice(&design_block);

        let mut vp3 = Vec::new();
        vp3.extend_from_slice(b"%vsm%\0");
        write_utf16be_pascal(&mut vp3, "Designer1Test");
        vp3.extend_from_slice(&[0x00, 0x02, 0x00]);
        vp3.extend_from_slice(&(outer.len() as u32).to_be_bytes());
        vp3.extend_from_slice(&outer);

        let design = read_vp3(&vp3, "fallback").unwrap();
        assert_eq!(design.name, "Viking Crest");
        assert_eq!(design.threads.len(), 1);
        assert_eq!(design.threads[0].rgb, Some(Rgb::new(14, 95, 187)));
        assert_eq!(design.threads[0].brand.as_deref(), Some("Isacord"));
        assert_eq!(design.threads[0].catalog_number.as_deref(), Some("3622"));
        assert_eq!(design.threads[0].description.as_deref(), Some("Viking Blue"));

        let shv = build_shv(&design, &ShvOptions::default()).unwrap();
        validate_generated_shv(&shv).unwrap();
    }

    #[test]
    fn long_vp3_stitches_are_kept_after_the_jump_marker() {
        let mut color_block = Vec::new();
        color_block.extend_from_slice(&0i32.to_be_bytes());
        color_block.extend_from_slice(&0i32.to_be_bytes());
        color_block.extend_from_slice(&[1, 0]);
        color_block.extend_from_slice(&[14, 95, 187, 1, 0, 0]);
        color_block.extend_from_slice(&[0, 40]);
        write_ascii_pascal(&mut color_block, "3622");
        write_ascii_pascal(&mut color_block, "Viking Blue");
        write_ascii_pascal(&mut color_block, "Isacord");
        color_block.extend_from_slice(&[0u8; 8]);

        // Two long stitches encoded as 0x80 0x01, each followed by 0x80 0x02.
        // Stopping at the first 0x80 0x02 used to drop the second stitch and fail the file.
        let stitch_payload = vec![
            0x0A, 0xF6, 0x00, 0x80, 0x01, 0x00, 0x96, 0x00, 0x32, 0x80, 0x02, 0x80, 0x01, 0x00, 0x64,
            0x00, 0x28, 0x80, 0x02,
        ];
        color_block.extend_from_slice(&[0x00, 0x01, 0x00]);
        color_block.extend_from_slice(&(stitch_payload.len() as u32).to_be_bytes());
        color_block.extend_from_slice(&stitch_payload);

        let mut design_block = Vec::new();
        design_block.extend_from_slice(&0i32.to_be_bytes());
        design_block.extend_from_slice(&0i32.to_be_bytes());
        design_block.push(0);
        design_block.extend_from_slice(&[0x00, 0x05, 0x00]);
        design_block.extend_from_slice(&(color_block.len() as u32).to_be_bytes());
        design_block.extend_from_slice(&color_block);

        let mut outer = Vec::new();
        write_utf16be_pascal(&mut outer, "Long stitches");
        outer.extend_from_slice(&[0u8; 40]);
        outer.extend_from_slice(&[0x00, 0x03, 0x00]);
        outer.extend_from_slice(&(design_block.len() as u32).to_be_bytes());
        outer.extend_from_slice(&design_block);

        let mut vp3 = Vec::new();
        vp3.extend_from_slice(b"%vsm%\0");
        write_utf16be_pascal(&mut vp3, "Designer1Test");
        vp3.extend_from_slice(&[0x00, 0x02, 0x00]);
        vp3.extend_from_slice(&(outer.len() as u32).to_be_bytes());
        vp3.extend_from_slice(&outer);

        let design = read_vp3(&vp3, "fallback").unwrap();
        let drawn: Vec<(i32, i32)> = design
            .points
            .iter()
            .filter(|p| p.command.is_drawn_stitch())
            .map(|p| (p.x, p.y))
            .collect();
        assert_eq!(drawn, vec![(150, -50), (250, -90)]);
    }

    #[test]
    fn skips_false_color_tag_inside_header_text() {
        let mut color_block = Vec::new();
        color_block.extend_from_slice(&0i32.to_be_bytes());
        color_block.extend_from_slice(&0i32.to_be_bytes());
        color_block.extend_from_slice(&[1, 0]);
        color_block.extend_from_slice(&[14, 95, 187, 1, 0, 0]);
        color_block.extend_from_slice(&[0, 40]);
        write_ascii_pascal(&mut color_block, "3622");
        write_ascii_pascal(&mut color_block, "Viking Blue");
        write_ascii_pascal(&mut color_block, "Isacord");
        color_block.extend_from_slice(&[0u8; 8]);
        let stitch_payload = vec![0x0A, 0xF6, 0x00, 30, 0, 0, (-30i8) as u8, 0x80, 0x02];
        color_block.extend_from_slice(&[0x00, 0x01, 0x00]);
        color_block.extend_from_slice(&(stitch_payload.len() as u32).to_be_bytes());
        color_block.extend_from_slice(&stitch_payload);

        let mut design_block = Vec::new();
        design_block.extend_from_slice(&0i32.to_be_bytes());
        design_block.extend_from_slice(&0i32.to_be_bytes());
        design_block.push(0);
        // UTF-16 "e" plus a stray 0x05 produces a false 00 05 00 before the real color tag.
        design_block.extend_from_slice(&[0x00, 0x65, 0x00, 0x05]);
        design_block.extend_from_slice(&[0x00, 0x05, 0x00]);
        design_block.extend_from_slice(&(color_block.len() as u32).to_be_bytes());
        design_block.extend_from_slice(&color_block);

        let mut outer = Vec::new();
        write_utf16be_pascal(&mut outer, "False tag");
        outer.extend_from_slice(&[0u8; 40]);
        outer.extend_from_slice(&[0x00, 0x03, 0x00]);
        outer.extend_from_slice(&(design_block.len() as u32).to_be_bytes());
        outer.extend_from_slice(&design_block);

        let mut vp3 = Vec::new();
        vp3.extend_from_slice(b"%vsm%\0");
        write_utf16be_pascal(&mut vp3, "Designer1Test");
        vp3.extend_from_slice(&[0x00, 0x02, 0x00]);
        vp3.extend_from_slice(&(outer.len() as u32).to_be_bytes());
        vp3.extend_from_slice(&outer);

        let design = read_vp3(&vp3, "fallback").unwrap();
        assert_eq!(design.threads.len(), 1);
        assert!(design.points.iter().any(|p| p.command.is_drawn_stitch()));
    }
}
