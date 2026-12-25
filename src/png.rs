//! Minimal zero-dependency RGBA PNG encoder backed by the existing `flate2` crate.
//!
//! Used for exporting high-resolution photorealistic 3D embroidery renders from
//! both Designer 1 Studio and the `designer1 render-3d` CLI subcommand.

use anyhow::{Result, bail};
use flate2::Compression;
use flate2::write::ZlibEncoder;
use std::io::Write;

const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];

/// Encode raw tightly-packed 8-bit `RGBA` pixels (`width * height * 4` bytes) as a valid PNG.
pub fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>> {
    if width == 0 || height == 0 {
        bail!("PNG dimensions must be non-zero");
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| anyhow::anyhow!("PNG dimensions overflow"))?;
    if rgba.len() != expected {
        bail!(
            "RGBA buffer length {} does not match {}×{}×4 ({expected})",
            rgba.len(),
            width,
            height
        );
    }

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // RGBA
    ihdr[10] = 0; // deflate compression
    ihdr[11] = 0; // adaptive filtering
    ihdr[12] = 0; // no interlace

    let row_bytes = width as usize * 4;
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    let mut filtered = vec![0u8; 1 + row_bytes];
    filtered[0] = 1; // PNG Sub filter (fast and effective on smooth embroidery images)
    for row in rgba.chunks_exact(row_bytes) {
        filtered[1..5].copy_from_slice(&row[0..4]);
        for i in 4..row_bytes {
            filtered[1 + i] = row[i].wrapping_sub(row[i - 4]);
        }
        encoder.write_all(&filtered)?;
    }
    let idat = encoder.finish()?;

    let mut out = Vec::with_capacity(PNG_SIGNATURE.len() + 25 + idat.len() + 24);
    out.extend_from_slice(&PNG_SIGNATURE);
    write_chunk(&mut out, *b"IHDR", &ihdr);
    write_chunk(&mut out, *b"IDAT", &idat);
    write_chunk(&mut out, *b"IEND", &[]);
    Ok(out)
}

fn write_chunk(out: &mut Vec<u8>, chunk_type: [u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(&chunk_type);
    out.extend_from_slice(data);
    let mut crc = crc32_update(0xFFFF_FFFF, &chunk_type);
    crc = crc32_update(crc, data);
    out.extend_from_slice(&(!crc).to_be_bytes());
}

fn crc32_update(mut crc: u32, bytes: &[u8]) -> u32 {
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::ZlibDecoder;
    use std::io::Read;

    #[test]
    fn encodes_valid_rgba_png_with_round_trip_sub_filter() {
        let w = 4u32;
        let h = 3u32;
        let mut rgba = Vec::new();
        for y in 0..h {
            for x in 0..w {
                rgba.extend_from_slice(&[(x * 60) as u8, (y * 80) as u8, 128, 255]);
            }
        }
        let png = encode_rgba_png(w, h, &rgba).unwrap();
        assert_eq!(&png[..8], &PNG_SIGNATURE);
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), w);
        assert_eq!(u32::from_be_bytes(png[20..24].try_into().unwrap()), h);

        // Locate IDAT and verify zlib payload reconstructs exact RGBA pixels.
        let idat_len = u32::from_be_bytes(png[33..37].try_into().unwrap()) as usize;
        assert_eq!(&png[37..41], b"IDAT");
        let mut raw = Vec::new();
        ZlibDecoder::new(&png[41..41 + idat_len])
            .read_to_end(&mut raw)
            .unwrap();
        let row_bytes = (w * 4) as usize;
        assert_eq!(raw.len(), h as usize * (1 + row_bytes));
        let mut decoded = Vec::new();
        for scanline in raw.chunks_exact(1 + row_bytes) {
            assert_eq!(scanline[0], 1);
            let mut row = vec![0u8; row_bytes];
            for i in 0..row_bytes {
                let left = if i >= 4 { row[i - 4] } else { 0 };
                row[i] = scanline[1 + i].wrapping_add(left);
            }
            decoded.extend_from_slice(&row);
        }
        assert_eq!(decoded, rgba);
        assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");
    }
}
