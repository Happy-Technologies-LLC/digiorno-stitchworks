use crate::color::{SHV_BLACK, shv_color_by_index};
use crate::model::{Design, SignatureMode, StitchCommand, StitchPoint, Thread};
use crate::preview::render_preview_4bpp_auto;
use anyhow::{Result, bail};
use serde::Serialize;
use std::collections::BTreeMap;

pub const OFFICIAL_NOTICE: &[u8; 86] =
    b"Embroidery disk created using software licensed from Viking Sewing Machines AB, Sweden";
pub const ZERO_NOTICE: &[u8; 86] = &[0u8; 86];
pub const SUMMARY_CONSTANTS: [u8; 6] = [0xc4, 0x28, 0x00, 0x30, 0x00, 0x00];
pub const DEFAULT_BLACK_COLOR_INDEX: u8 = SHV_BLACK.index;

#[derive(Debug, Clone)]
pub struct ShvOptions {
    pub name: Option<String>,
    pub signature: SignatureMode,
}

impl Default for ShvOptions {
    fn default() -> Self {
        Self {
            name: None,
            signature: SignatureMode::Official,
        }
    }
}

#[derive(Debug, Clone)]
struct Segment {
    thread_index: usize,
    color_index: u8,
    start_x_raw: i32,
    start_y_raw: i32,
    records: Vec<u8>,
}

impl Segment {
    fn record_count(&self) -> usize {
        debug_assert_eq!(self.records.len() % 2, 0);
        self.records.len() / 2
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ShvColorRowReport {
    pub records: u32,
    pub color_index: u8,
    pub color_name: String,
    pub start_x_raw: i16,
    pub start_y_raw: i16,
    pub raw_hex: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ShvReadbackReport {
    pub name: String,
    pub preview_width: u8,
    pub preview_height: u8,
    pub summary_offset: usize,
    pub color_count: u8,
    pub summary_extents: Extents,
    pub total_records: u32,
    pub color_rows: Vec<ShvColorRowReport>,
    pub stitch_offset: usize,
    pub stitch_bytes: usize,
    pub record_count_from_bytes: usize,
    pub parsed_event_count: usize,
    pub command_counts: BTreeMap<String, usize>,
    pub computed_extents: Option<Extents>,
    pub final_position: Point,
    pub preview_offset: usize,
    pub preview_length: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Extents {
    pub right: i16,
    pub top: i16,
    pub left: i16,
    pub bottom: i16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Point {
    pub x: i16,
    pub y: i16,
}

#[derive(Debug, Clone)]
struct Event {
    x_cart: i32,
    y_cart: i32,
}

pub fn build_shv(design: &Design, options: &ShvOptions) -> Result<Vec<u8>> {
    build_shv_with_threads(design, options).map(|(bytes, _)| bytes)
}

pub(crate) fn build_shv_with_threads(
    design: &Design,
    options: &ShvOptions,
) -> Result<(Vec<u8>, Vec<usize>)> {
    let name = options.name.as_deref().unwrap_or(&design.name);
    let name_bytes = safe_ascii_name(name, 32)?;
    let (segments, event_positions_cart) = build_segments(design)?;
    if segments.len() > u8::MAX as usize {
        bail!("too many color segments: {}", segments.len());
    }

    let stitch_stream: Vec<u8> = segments
        .iter()
        .flat_map(|s| s.records.iter().copied())
        .collect();
    let total_records = stitch_stream.len() / 2;
    if total_records != segments.iter().map(|s| s.record_count()).sum::<usize>() {
        bail!("internal SHV record count mismatch");
    }
    if total_records > u32::MAX as usize {
        bail!("too many SHV records");
    }

    let extents = extents_from_positions(&event_positions_cart)?;

    let prefix: &[u8] = match options.signature {
        SignatureMode::Official => OFFICIAL_NOTICE,
        SignatureMode::Zero => ZERO_NOTICE,
    };

    let (preview_width, preview_height, preview) = render_preview_4bpp_auto(design)?;
    let preview_header = [
        preview_height,
        preview_width,
        preview_height / 2,
        preview_width / 2,
        preview_height / 2,
        preview_width / 2,
    ];

    let mut out = Vec::new();
    out.extend_from_slice(prefix);
    out.push(name_bytes.len() as u8);
    out.extend_from_slice(&name_bytes);
    out.extend_from_slice(&preview_header);
    out.extend_from_slice(&preview);

    out.push(segments.len() as u8);
    out.extend_from_slice(&SUMMARY_CONSTANTS);
    out.extend_from_slice(&i16be(extents.right as i32)?);
    out.extend_from_slice(&i16be(extents.top as i32)?);
    out.extend_from_slice(&i16be(extents.left as i32)?);
    out.extend_from_slice(&i16be(extents.bottom as i32)?);
    out.extend_from_slice(&u32be(total_records as u32));

    for segment in &segments {
        out.extend_from_slice(&u32be(segment.record_count() as u32));
        out.push(segment.color_index);
        out.extend_from_slice(&[0x00, 0x00, 0x00]);
        out.extend_from_slice(&[0x00, 0x00]);
        out.extend_from_slice(&i16be(segment.start_x_raw)?);
        out.extend_from_slice(&i16be(segment.start_y_raw)?);
    }

    out.extend_from_slice(&stitch_stream);
    Ok((
        out,
        segments
            .iter()
            .map(|segment| segment.thread_index)
            .collect(),
    ))
}

fn build_segments(design: &Design) -> Result<(Vec<Segment>, Vec<(i32, i32)>)> {
    let mut thread_index = 0usize;
    let mut x_raw = 0i32;
    let mut y_raw = 0i32;
    let mut pending_jump = false;
    let mut saw_explicit_trim = false;
    let mut pending_x_raw = 0i32;
    let mut pending_y_raw = 0i32;
    let mut segments = vec![new_segment(design, thread_index, x_raw, y_raw)];
    let mut event_positions_cart = vec![(0i32, 0i32)];

    for p in &design.points {
        let target_x_raw = p.x;
        let target_y_raw = -p.y; // SHV raw stream is +Y down; Design is Cartesian +Y up.

        match &p.command {
            StitchCommand::End => break,
            StitchCommand::ColorChange | StitchCommand::Stop => {
                if segments.last().map(|s| s.record_count()).unwrap_or(0) > 0 {
                    if pending_jump && (pending_x_raw != x_raw || pending_y_raw != y_raw) {
                        add_trim_jump16(
                            &mut segments.last_mut().unwrap().records,
                            pending_x_raw - x_raw,
                            pending_y_raw - y_raw,
                        )?;
                        x_raw = pending_x_raw;
                        y_raw = pending_y_raw;
                        event_positions_cart.push((x_raw, -y_raw));
                    }
                    pending_jump = false;
                    saw_explicit_trim = false;
                    thread_index = (thread_index + 1).min(design.threads.len().saturating_sub(1));
                    segments.push(new_segment(design, thread_index, x_raw, y_raw));
                }
            }
            StitchCommand::Jump => {
                pending_jump = true;
                pending_x_raw = target_x_raw;
                pending_y_raw = target_y_raw;
            }
            StitchCommand::Trim => {
                pending_jump = true;
                saw_explicit_trim = true;
                pending_x_raw = target_x_raw;
                pending_y_raw = target_y_raw;
            }
            StitchCommand::Stitch => {
                if pending_jump {
                    let jdx = pending_x_raw - x_raw;
                    let jdy = pending_y_raw - y_raw;
                    if jdx != 0 || jdy != 0 {
                        add_trim_jump16(&mut segments.last_mut().unwrap().records, jdx, jdy)?;
                        x_raw = pending_x_raw;
                        y_raw = pending_y_raw;
                        event_positions_cart.push((x_raw, -y_raw));
                    } else if saw_explicit_trim && segments.last().unwrap().record_count() > 0 {
                        segments
                            .last_mut()
                            .unwrap()
                            .records
                            .extend_from_slice(&[0x80, 0x03]);
                    }
                    pending_jump = false;
                    saw_explicit_trim = false;
                }
                let dx_raw = target_x_raw - x_raw;
                let dy_raw = target_y_raw - y_raw;
                for (sx, sy) in split_stitch_delta(dx_raw, dy_raw) {
                    add_stitch_pair(&mut segments.last_mut().unwrap().records, sx, sy)?;
                    x_raw += sx;
                    y_raw += sy;
                    event_positions_cart.push((x_raw, -y_raw));
                }
            }
            StitchCommand::Other(_) => {}
        }
    }

    // Drop trailing empty segments (e.g., if input ended with ColorChange then End)
    // before appending the return-to-origin jump so we never emit a phantom color stop.
    while segments.len() > 1 && segments.last().is_some_and(|s| s.record_count() == 0) {
        segments.pop();
    }

    // Observed SHV samples return to origin with needle lifted.
    if x_raw != 0 || y_raw != 0 {
        add_trim_jump16(&mut segments.last_mut().unwrap().records, -x_raw, -y_raw)?;
        event_positions_cart.push((0, 0));
    }

    segments.retain(|s| s.record_count() > 0);
    if segments.is_empty() {
        bail!("no stitch records were generated");
    }
    Ok((segments, event_positions_cart))
}

fn new_segment(design: &Design, thread_index: usize, x_raw: i32, y_raw: i32) -> Segment {
    let thread = design
        .threads
        .get(thread_index)
        .or_else(|| design.threads.first());
    Segment {
        thread_index,
        color_index: thread
            .map(thread_to_color_index)
            .unwrap_or(DEFAULT_BLACK_COLOR_INDEX),
        start_x_raw: x_raw,
        start_y_raw: y_raw,
        records: Vec::new(),
    }
}

fn thread_to_color_index(thread: &Thread) -> u8 {
    thread.shv_color().index
}

fn safe_ascii_name(name: &str, max_len: usize) -> Result<Vec<u8>> {
    let cleaned: String = name
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_ascii_graphic() || ch == ' ' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = if cleaned.is_empty() {
        "design".to_owned()
    } else {
        cleaned
    };
    let mut bytes = cleaned.into_bytes();
    bytes.truncate(max_len.min(255));
    if bytes.is_empty() {
        bail!("empty SHV name");
    }
    Ok(bytes)
}

fn add_trim_jump16(records: &mut Vec<u8>, dx_raw: i32, dy_raw: i32) -> Result<()> {
    records.extend_from_slice(&[0x80, 0x03]);
    add_jump16(records, dx_raw, dy_raw)
}

fn add_jump16(records: &mut Vec<u8>, dx_raw: i32, dy_raw: i32) -> Result<()> {
    records.extend_from_slice(&[0x80, 0x01]);
    records.extend_from_slice(&i16be(dx_raw)?);
    records.extend_from_slice(&i16be(dy_raw)?);
    records.extend_from_slice(&[0x80, 0x02]);
    Ok(())
}

fn add_stitch_pair(records: &mut Vec<u8>, dx_raw: i32, dy_raw: i32) -> Result<()> {
    records.push(s8_byte(dx_raw)?);
    records.push(s8_byte(dy_raw)?);
    Ok(())
}

fn split_stitch_delta(dx: i32, dy: i32) -> Vec<(i32, i32)> {
    let max_abs = (dx as i64).abs().max((dy as i64).abs());
    let mut n = ((max_abs as f64) / 127.0).ceil().max(1.0) as i32;
    loop {
        let mut pieces = Vec::new();
        let mut px = 0i32;
        let mut py = 0i32;
        let mut ok = true;
        for i in 1..=n {
            let tx = ((dx as f64) * (i as f64) / (n as f64)).round() as i32;
            let ty = ((dy as f64) * (i as f64) / (n as f64)).round() as i32;
            let ddx = tx - px;
            let ddy = ty - py;
            if !is_legal_stitch_delta(ddx) || !is_legal_stitch_delta(ddy) {
                ok = false;
                break;
            }
            pieces.push((ddx, ddy));
            px = tx;
            py = ty;
        }
        if ok {
            return pieces;
        }
        n += 1;
    }
}

fn is_legal_stitch_delta(v: i32) -> bool {
    (-127..=127).contains(&v)
}

fn s8_byte(v: i32) -> Result<u8> {
    if !is_legal_stitch_delta(v) {
        bail!("SHV 8-bit stitch delta out of range/reserved: {v}");
    }
    Ok((v as i8) as u8)
}

fn i16be(v: i32) -> Result<[u8; 2]> {
    if v < i16::MIN as i32 || v > i16::MAX as i32 {
        bail!("SHV int16 value out of range: {v}");
    }
    Ok((v as i16).to_be_bytes())
}

fn u32be(v: u32) -> [u8; 4] {
    v.to_be_bytes()
}

fn extents_from_positions(positions: &[(i32, i32)]) -> Result<Extents> {
    if positions.is_empty() {
        return Ok(Extents {
            right: 0,
            top: 0,
            left: 0,
            bottom: 0,
        });
    }
    let right = positions.iter().map(|p| p.0).max().unwrap();
    let left = positions.iter().map(|p| p.0).min().unwrap();
    let top = positions.iter().map(|p| p.1).max().unwrap();
    let bottom = positions.iter().map(|p| p.1).min().unwrap();
    Ok(Extents {
        right: checked_i16(right)?,
        top: checked_i16(top)?,
        left: checked_i16(left)?,
        bottom: checked_i16(bottom)?,
    })
}

fn checked_i16(v: i32) -> Result<i16> {
    if v < i16::MIN as i32 || v > i16::MAX as i32 {
        bail!("SHV coordinate out of int16 range: {v}");
    }
    Ok(v as i16)
}

pub fn read_shv_name(blob: &[u8]) -> Result<String> {
    if blob.len() < 0x57 {
        bail!("SHV file too small");
    }
    let name_len = blob[0x56] as usize;
    let name_start = 0x57;
    let name_end = name_start + name_len;
    if name_len == 0 || name_end > blob.len() {
        bail!("SHV name is empty or truncated");
    }
    let name = String::from_utf8_lossy(&blob[name_start..name_end])
        .trim_matches(['\0', ' '])
        .to_owned();
    if name.is_empty() {
        bail!("SHV name is empty");
    }
    Ok(name)
}

pub fn parse_generated_shv(blob: &[u8]) -> Result<ShvReadbackReport> {
    let name = read_shv_name(blob)?;
    let name_end = 0x57 + blob[0x56] as usize;
    if name_end + 6 > blob.len() {
        bail!("SHV preview header is truncated");
    }
    let preview_header_off = name_end;
    let preview_height = blob[preview_header_off];
    let preview_width = blob[preview_header_off + 1];
    let stride = (preview_width as usize).div_ceil(2);
    let preview_len = preview_height as usize * stride;
    let preview_offset = preview_header_off + 6;
    let summary_offset = preview_offset + preview_len;
    if summary_offset + 19 > blob.len() {
        bail!("SHV summary is truncated");
    }

    let color_count = blob[summary_offset];
    let summary_extents = Extents {
        right: read_i16(blob, summary_offset + 7)?,
        top: read_i16(blob, summary_offset + 9)?,
        left: read_i16(blob, summary_offset + 11)?,
        bottom: read_i16(blob, summary_offset + 13)?,
    };
    let total_records = read_u32(blob, summary_offset + 15)?;

    let rows_offset = summary_offset + 19;
    let mut color_rows = Vec::new();
    for i in 0..color_count as usize {
        let off = rows_offset + i * 14;
        if off + 14 > blob.len() {
            bail!("SHV color table is truncated");
        }
        let color_index = blob[off + 4];
        let color_name = shv_color_by_index(color_index)
            .map(|color| color.name.to_owned())
            .unwrap_or_else(|| format!("Unknown ({color_index})"));
        color_rows.push(ShvColorRowReport {
            records: read_u32(blob, off)?,
            color_index,
            color_name,
            start_x_raw: read_i16(blob, off + 10)?,
            start_y_raw: read_i16(blob, off + 12)?,
            raw_hex: hex_bytes(&blob[off..off + 14]),
        });
    }

    let stitch_offset = rows_offset + color_count as usize * 14;
    if stitch_offset > blob.len() {
        bail!("SHV stitch stream offset beyond EOF");
    }
    let stitch_stream = &blob[stitch_offset..];
    if stitch_stream.len() % 2 != 0 {
        bail!("SHV stitch stream has odd length");
    }

    let records: Vec<&[u8]> = stitch_stream.chunks_exact(2).collect();
    let mut command_counts = BTreeMap::new();
    let mut events = Vec::new();
    let mut i = 0usize;
    let mut x_raw = 0i32;
    let mut y_raw = 0i32;

    while i < records.len() {
        let a = records[i][0];
        let b = records[i][1];
        if a == 0x80 {
            *command_counts.entry(format!("80 {b:02x}")).or_insert(0) += 1;
            if b == 0x01 && i + 3 < records.len() && records[i + 3] == [0x80, 0x02] {
                let dx = i16::from_be_bytes([records[i + 1][0], records[i + 1][1]]) as i32;
                let dy = i16::from_be_bytes([records[i + 2][0], records[i + 2][1]]) as i32;
                x_raw += dx;
                y_raw += dy;
                events.push(Event {
                    x_cart: x_raw,
                    y_cart: -y_raw,
                });
                i += 4;
                continue;
            }
            events.push(Event {
                x_cart: x_raw,
                y_cart: -y_raw,
            });
            i += 1;
            continue;
        }

        let dx = a as i8 as i32;
        let dy = b as i8 as i32;
        x_raw += dx;
        y_raw += dy;
        events.push(Event {
            x_cart: x_raw,
            y_cart: -y_raw,
        });
        i += 1;
    }

    let computed_extents = if events.is_empty() {
        None
    } else {
        let positions: Vec<(i32, i32)> = events.iter().map(|e| (e.x_cart, e.y_cart)).collect();
        Some(extents_from_positions(&positions)?)
    };

    Ok(ShvReadbackReport {
        name,
        preview_width,
        preview_height,
        summary_offset,
        color_count,
        summary_extents,
        total_records,
        color_rows,
        stitch_offset,
        stitch_bytes: stitch_stream.len(),
        record_count_from_bytes: records.len(),
        parsed_event_count: events.len(),
        command_counts,
        computed_extents,
        final_position: Point {
            x: checked_i16(x_raw)?,
            y: checked_i16(-y_raw)?,
        },
        preview_offset,
        preview_length: preview_len,
    })
}

pub fn validate_generated_shv(blob: &[u8]) -> Result<ShvReadbackReport> {
    let report = parse_generated_shv(blob)?;
    if report.total_records as usize != report.record_count_from_bytes {
        bail!(
            "record count mismatch: summary {} vs bytes {}",
            report.total_records,
            report.record_count_from_bytes
        );
    }
    let row_record_sum: usize = report.color_rows.iter().map(|r| r.records as usize).sum();
    if row_record_sum != report.total_records as usize {
        bail!(
            "color row record sum mismatch: rows {} vs summary {}",
            row_record_sum,
            report.total_records
        );
    }
    validate_color_row_boundaries(blob, &report)?;
    if Some(report.summary_extents) != report.computed_extents {
        bail!(
            "extent mismatch: summary {:?} vs computed {:?}",
            report.summary_extents,
            report.computed_extents
        );
    }
    if report.final_position != (Point { x: 0, y: 0 }) {
        bail!("final position is not origin: {:?}", report.final_position);
    }
    Ok(report)
}

fn validate_color_row_boundaries(blob: &[u8], report: &ShvReadbackReport) -> Result<()> {
    let records: Vec<&[u8]> = blob[report.stitch_offset..].chunks_exact(2).collect();
    let mut rec_idx = 0usize;
    let mut x_raw = 0i32;
    let mut y_raw = 0i32;

    for (seg_idx, row) in report.color_rows.iter().enumerate() {
        let expected_x = if seg_idx == 0 { 0 } else { x_raw };
        let expected_y = if seg_idx == 0 { 0 } else { y_raw };
        if row.start_x_raw as i32 != expected_x || row.start_y_raw as i32 != expected_y {
            bail!(
                "color row {} start ({}, {}) does not match stream position ({}, {})",
                seg_idx + 1,
                row.start_x_raw,
                row.start_y_raw,
                expected_x,
                expected_y
            );
        }

        let seg_end = rec_idx + row.records as usize;
        if seg_end > records.len() {
            bail!(
                "color row {} ends at record {} past stream end {}",
                seg_idx + 1,
                seg_end,
                records.len()
            );
        }

        while rec_idx < seg_end {
            let a = records[rec_idx][0];
            let b = records[rec_idx][1];
            if a == 0x80 {
                if b == 0x01 {
                    if rec_idx + 4 > seg_end || records[rec_idx + 3] != [0x80, 0x02] {
                        bail!(
                            "jump record at {} straddles or violates segment {} boundary",
                            rec_idx,
                            seg_idx + 1
                        );
                    }
                    let dx = i16::from_be_bytes([records[rec_idx + 1][0], records[rec_idx + 1][1]])
                        as i32;
                    let dy = i16::from_be_bytes([records[rec_idx + 2][0], records[rec_idx + 2][1]])
                        as i32;
                    x_raw += dx;
                    y_raw += dy;
                    rec_idx += 4;
                } else {
                    rec_idx += 1;
                }
            } else {
                x_raw += a as i8 as i32;
                y_raw += b as i8 as i32;
                rec_idx += 1;
            }
        }
    }

    Ok(())
}

fn read_i16(blob: &[u8], off: usize) -> Result<i16> {
    if off + 2 > blob.len() {
        bail!("int16 at {off:#x} is truncated");
    }
    Ok(i16::from_be_bytes([blob[off], blob[off + 1]]))
}

fn read_u32(blob: &[u8], off: usize) -> Result<u32> {
    if off + 4 > blob.len() {
        bail!("uint32 at {off:#x} is truncated");
    }
    Ok(u32::from_be_bytes([
        blob[off],
        blob[off + 1],
        blob[off + 2],
        blob[off + 3],
    ]))
}

fn hex_bytes(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn stitch_points_from_shv(blob: &[u8]) -> Result<Vec<(i32, i32, bool)>> {
    // Helper for external visualizers. bool=true means needle-down stitch, false means jump/command position.
    let report = parse_generated_shv(blob)?;
    let stitch_stream = &blob[report.stitch_offset..];
    let records: Vec<&[u8]> = stitch_stream.chunks_exact(2).collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut x_raw = 0i32;
    let mut y_raw = 0i32;
    let mut needle_up = false;
    while i < records.len() {
        let a = records[i][0];
        let b = records[i][1];
        if a == 0x80 {
            if b == 0x01 && i + 3 < records.len() && records[i + 3] == [0x80, 0x02] {
                let dx = i16::from_be_bytes([records[i + 1][0], records[i + 1][1]]) as i32;
                let dy = i16::from_be_bytes([records[i + 2][0], records[i + 2][1]]) as i32;
                x_raw += dx;
                y_raw += dy;
                // Bare `80 01 ... 80 02` (without preceding `80 03`) is a long satin stitch in official SHVs.
                let is_stitch = !needle_up;
                needle_up = false;
                out.push((x_raw, -y_raw, is_stitch));
                i += 4;
                continue;
            }
            if b == 0x03 {
                needle_up = true;
            }
            out.push((x_raw, -y_raw, false));
            i += 1;
        } else {
            needle_up = false;
            x_raw += a as i8 as i32;
            y_raw += b as i8 as i32;
            out.push((x_raw, -y_raw, true));
            i += 1;
        }
    }
    Ok(out)
}

/// Decode a generated or compatible SHV file back into a [`Design`] and readback report.
pub fn design_from_shv(blob: &[u8]) -> Result<(Design, ShvReadbackReport)> {
    let report = parse_generated_shv(blob)?;
    let (design, _) = decode_stitch_path(blob, &report);
    Ok((design, report))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShvStepKind {
    Stitch,
    Jump,
    Trim,
}

impl ShvStepKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Stitch => "STITCH",
            Self::Jump => "JUMP",
            Self::Trim => "TRIM",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShvStep {
    pub record_number: usize,
    pub point_end: usize,
    pub stop_index: usize,
    pub kind: ShvStepKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ColorStopBoundary {
    pub stop_index: usize,
    pub start_step: usize,
    pub end_step: usize,
    pub start_record: usize,
    pub end_record: usize,
}

/// Group decoded SHV steps into contiguous per-stop ranges using 1-based step indices.
pub fn color_stop_boundaries(steps: &[ShvStep]) -> Vec<ColorStopBoundary> {
    let mut boundaries: Vec<ColorStopBoundary> = Vec::new();
    for (idx, step) in steps.iter().enumerate() {
        let step_num = idx + 1;
        if let Some(last) = boundaries.last_mut()
            && last.stop_index == step.stop_index
        {
            last.end_step = step_num;
            last.end_record = step.record_number;
        } else {
            boundaries.push(ColorStopBoundary {
                stop_index: step.stop_index,
                start_step: step_num,
                end_step: step_num,
                start_record: step.record_number,
                end_record: step.record_number,
            });
        }
    }
    boundaries
}

pub(crate) fn decode_stitch_path(
    blob: &[u8],
    report: &ShvReadbackReport,
) -> (Design, Vec<ShvStep>) {
    let mut threads = Vec::with_capacity(report.color_rows.len());
    for row in &report.color_rows {
        let shv_color = shv_color_by_index(row.color_index).unwrap_or(SHV_BLACK);
        let mut thread = Thread::from_parts(
            Some(shv_color.rgb.to_hex()),
            Some(shv_color.name.to_owned()),
            None,
            None,
        );
        thread.shv_color_index = Some(row.color_index);
        if shv_color_by_index(row.color_index).is_none() {
            thread.shv_color_name = Some(row.color_name.clone());
            thread.description = Some(row.color_name.clone());
        }
        threads.push(thread);
    }
    if threads.is_empty() {
        threads.push(Thread::from_parts(
            Some(SHV_BLACK.rgb.to_hex()),
            Some(SHV_BLACK.name.to_owned()),
            None,
            None,
        ));
    }

    let stitch_stream = &blob[report.stitch_offset..];
    let records: Vec<&[u8]> = stitch_stream.chunks_exact(2).collect();
    let mut points = Vec::with_capacity(records.len() + 1);
    let mut steps = Vec::with_capacity(records.len());
    let mut i = 0usize;
    let mut x_raw = 0i32;
    let mut y_raw = 0i32;
    let mut needle_up = false;
    let mut seg_idx = 0usize;
    let mut seg_records_remaining = report
        .color_rows
        .first()
        .map(|row| row.records as usize)
        .unwrap_or(usize::MAX);

    while i < records.len() {
        while seg_records_remaining == 0 && seg_idx + 1 < report.color_rows.len() {
            seg_idx += 1;
            needle_up = false;
            points.push(StitchPoint {
                x: x_raw,
                y: -y_raw,
                command: StitchCommand::ColorChange,
            });
            seg_records_remaining = report.color_rows[seg_idx].records as usize;
        }

        let a = records[i][0];
        let b = records[i][1];
        let (consumed, kind) = if a == 0x80 {
            if b == 0x01 && i + 3 < records.len() && records[i + 3] == [0x80, 0x02] {
                let dx = i16::from_be_bytes([records[i + 1][0], records[i + 1][1]]) as i32;
                let dy = i16::from_be_bytes([records[i + 2][0], records[i + 2][1]]) as i32;
                x_raw += dx;
                y_raw += dy;
                // Official Husqvarna factory SHV files use bare `80 01 ... 80 02` (no `80 03`) for long satin stitches.
                let (cmd, step_kind) = if needle_up {
                    (StitchCommand::Jump, ShvStepKind::Jump)
                } else {
                    (StitchCommand::Stitch, ShvStepKind::Stitch)
                };
                needle_up = false;
                points.push(StitchPoint {
                    x: x_raw,
                    y: -y_raw,
                    command: cmd,
                });
                (4, step_kind)
            } else if b == 0x03 {
                needle_up = true;
                points.push(StitchPoint {
                    x: x_raw,
                    y: -y_raw,
                    command: StitchCommand::Trim,
                });
                (1, ShvStepKind::Trim)
            } else {
                points.push(StitchPoint {
                    x: x_raw,
                    y: -y_raw,
                    command: StitchCommand::Jump,
                });
                (1, ShvStepKind::Jump)
            }
        } else {
            needle_up = false;
            x_raw += a as i8 as i32;
            y_raw += b as i8 as i32;
            points.push(StitchPoint {
                x: x_raw,
                y: -y_raw,
                command: StitchCommand::Stitch,
            });
            (1, ShvStepKind::Stitch)
        };

        steps.push(ShvStep {
            record_number: i + 1,
            point_end: points.len(),
            stop_index: seg_idx,
            kind,
        });
        i += consumed;
        seg_records_remaining = seg_records_remaining.saturating_sub(consumed);
    }

    points.push(StitchPoint {
        x: x_raw,
        y: -y_raw,
        command: StitchCommand::End,
    });

    let design = Design {
        name: report.name.clone(),
        threads,
        points,
    };
    (design, steps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::StitchPoint;

    #[test]
    fn writes_and_reads_back_expected_shv_color_indices_and_names() {
        let hexes = [
            "#ffffff", "#000000", "#878787", "#904f1d", "#f20000", "#228b22",
        ];
        let threads: Vec<Thread> = hexes
            .iter()
            .map(|hex| Thread::from_parts(Some((*hex).to_owned()), None, None, None))
            .collect();

        let mut points = Vec::new();
        for i in 0..threads.len() {
            if i > 0 {
                points.push(StitchPoint {
                    x: (i as i32) * 10,
                    y: 0,
                    command: StitchCommand::ColorChange,
                });
            }
            points.push(StitchPoint {
                x: (i as i32) * 10,
                y: 0,
                command: StitchCommand::Jump,
            });
            points.push(StitchPoint {
                x: (i as i32) * 10 + 5,
                y: 10,
                command: StitchCommand::Stitch,
            });
            points.push(StitchPoint {
                x: (i as i32) * 10 + 10,
                y: 0,
                command: StitchCommand::Stitch,
            });
        }
        points.push(StitchPoint {
            x: 0,
            y: 0,
            command: StitchCommand::End,
        });

        let design = Design {
            name: "colors".to_owned(),
            threads,
            points,
        };

        let blob = build_shv(&design, &ShvOptions::default()).unwrap();
        let report = validate_generated_shv(&blob).unwrap();

        let got: Vec<(u8, &str)> = report
            .color_rows
            .iter()
            .map(|row| (row.color_index, row.color_name.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                (12, "White"),
                (0, "Black"),
                (6, "Gray"),
                (11, "Brown"),
                (3, "Red"),
                (34, "Dark Green"),
            ]
        );
    }

    #[test]
    fn design_from_shv_round_trips_segments_and_colors() {
        let threads = vec![
            Thread::from_parts(Some("#f20000".to_owned()), None, None, None),
            Thread::from_parts(Some("#000000".to_owned()), None, None, None),
        ];
        let points = vec![
            StitchPoint {
                x: 0,
                y: 0,
                command: StitchCommand::Jump,
            },
            StitchPoint {
                x: 10,
                y: 10,
                command: StitchCommand::Stitch,
            },
            StitchPoint {
                x: 10,
                y: 10,
                command: StitchCommand::ColorChange,
            },
            StitchPoint {
                x: 20,
                y: 20,
                command: StitchCommand::Stitch,
            },
            StitchPoint {
                x: 0,
                y: 0,
                command: StitchCommand::End,
            },
        ];
        let design = Design {
            name: "TwoTone".to_owned(),
            threads,
            points,
        };
        let blob = build_shv(&design, &ShvOptions::default()).unwrap();
        let (decoded, report) = design_from_shv(&blob).unwrap();

        assert_eq!(decoded.name, "TwoTone");
        assert_eq!(decoded.threads.len(), 2);
        assert_eq!(
            decoded.threads[0].shv_color().index,
            report.color_rows[0].color_index
        );
        assert_eq!(
            decoded.threads[1].shv_color().index,
            report.color_rows[1].color_index
        );
        let stats = decoded.stats();
        assert_eq!(stats.stitches, 2);
        assert_eq!(stats.color_changes, 1);
    }

    #[test]
    fn emits_80_03_before_initial_mid_color_change_and_return_jumps() {
        let threads = vec![
            Thread::from_parts(Some("#f20000".to_owned()), None, None, None),
            Thread::from_parts(Some("#000000".to_owned()), None, None, None),
        ];
        let points = vec![
            StitchPoint {
                x: 100,
                y: 50,
                command: StitchCommand::Jump,
            },
            StitchPoint {
                x: 100,
                y: 50,
                command: StitchCommand::Stitch,
            },
            StitchPoint {
                x: 110,
                y: 50,
                command: StitchCommand::Stitch,
            },
            StitchPoint {
                x: 150,
                y: 50,
                command: StitchCommand::Jump,
            },
            StitchPoint {
                x: 150,
                y: 50,
                command: StitchCommand::Stitch,
            },
            StitchPoint {
                x: 160,
                y: 50,
                command: StitchCommand::Stitch,
            },
            StitchPoint {
                x: 160,
                y: 50,
                command: StitchCommand::ColorChange,
            },
            StitchPoint {
                x: -40,
                y: -20,
                command: StitchCommand::Jump,
            },
            StitchPoint {
                x: -40,
                y: -20,
                command: StitchCommand::Stitch,
            },
            StitchPoint {
                x: -30,
                y: -20,
                command: StitchCommand::Stitch,
            },
            StitchPoint {
                x: 0,
                y: 0,
                command: StitchCommand::End,
            },
        ];
        let design = Design {
            name: "JumpPrefix".to_owned(),
            threads,
            points,
        };

        let blob = build_shv(&design, &ShvOptions::default()).unwrap();
        let report = validate_generated_shv(&blob).unwrap();

        let (decoded, steps) = decode_stitch_path(&blob, &report);
        let transition: Vec<_> = steps[3..7]
            .iter()
            .map(|step| {
                (
                    step.record_number,
                    &decoded.points[step.point_end - 1].command,
                )
            })
            .collect();
        assert_eq!(
            transition,
            [
                (7, &StitchCommand::Stitch),
                (8, &StitchCommand::Trim),
                (9, &StitchCommand::Jump),
                (13, &StitchCommand::Stitch),
            ]
        );

        assert_eq!(report.command_counts.get("80 03"), Some(&4));
        assert_eq!(report.command_counts.get("80 01"), Some(&4));
        assert_eq!(report.color_rows.len(), 2);
        assert_eq!(
            (
                report.color_rows[0].start_x_raw,
                report.color_rows[0].start_y_raw
            ),
            (0, 0)
        );
        assert_eq!(
            (
                report.color_rows[1].start_x_raw,
                report.color_rows[1].start_y_raw
            ),
            (160, -50)
        );

        let stream = &blob[report.stitch_offset..];
        let seg1_bytes = report.color_rows[0].records as usize * 2;
        assert_eq!(&stream[..4], &[0x80, 0x03, 0x80, 0x01]);
        assert_eq!(
            &stream[seg1_bytes..seg1_bytes + 4],
            &[0x80, 0x03, 0x80, 0x01]
        );
        assert_eq!(
            &stream[stream.len() - 10..stream.len() - 6],
            &[0x80, 0x03, 0x80, 0x01]
        );
        assert_eq!(&stream[stream.len() - 2..], &[0x80, 0x02]);
    }

    #[test]
    fn coalesces_trim_and_consecutive_jumps_and_round_trips_identically() {
        let threads = vec![
            Thread::from_parts(Some("#f20000".to_owned()), None, None, None),
            Thread::from_parts(Some("#000000".to_owned()), None, None, None),
        ];
        let points = vec![
            StitchPoint {
                x: 0,
                y: 0,
                command: StitchCommand::Jump,
            },
            StitchPoint {
                x: 20,
                y: 10,
                command: StitchCommand::Trim,
            },
            StitchPoint {
                x: 40,
                y: 20,
                command: StitchCommand::Jump,
            },
            StitchPoint {
                x: 60,
                y: 30,
                command: StitchCommand::Jump,
            },
            StitchPoint {
                x: 60,
                y: 30,
                command: StitchCommand::Stitch,
            },
            StitchPoint {
                x: 70,
                y: 30,
                command: StitchCommand::Stitch,
            },
            StitchPoint {
                x: 70,
                y: 30,
                command: StitchCommand::Trim,
            },
            StitchPoint {
                x: 80,
                y: 30,
                command: StitchCommand::Stitch,
            },
            StitchPoint {
                x: 80,
                y: 30,
                command: StitchCommand::ColorChange,
            },
            StitchPoint {
                x: 80,
                y: 30,
                command: StitchCommand::Trim,
            },
            StitchPoint {
                x: 100,
                y: 40,
                command: StitchCommand::Jump,
            },
            StitchPoint {
                x: 100,
                y: 40,
                command: StitchCommand::Stitch,
            },
            StitchPoint {
                x: 110,
                y: 40,
                command: StitchCommand::Stitch,
            },
            StitchPoint {
                x: 0,
                y: 0,
                command: StitchCommand::End,
            },
        ];
        let design = Design {
            name: "Coalesce".to_owned(),
            threads,
            points,
        };

        let blob = build_shv(&design, &ShvOptions::default()).unwrap();
        let report = validate_generated_shv(&blob).unwrap();

        assert_eq!(report.command_counts.get("80 03"), Some(&4));
        assert_eq!(report.command_counts.get("80 01"), Some(&3));
        let stream = &blob[report.stitch_offset..];
        let zero_jump = [0x80, 0x01, 0x00, 0x00, 0x00, 0x00, 0x80, 0x02];
        assert!(
            !stream.windows(zero_jump.len()).any(|w| w == zero_jump),
            "unexpected zero-delta 16-bit jump in stream"
        );

        let (decoded, _) = design_from_shv(&blob).unwrap();
        let reencoded = build_shv(&decoded, &ShvOptions::default()).unwrap();
        let reencoded_report = validate_generated_shv(&reencoded).unwrap();

        assert_eq!(
            &reencoded[reencoded_report.stitch_offset..],
            &blob[report.stitch_offset..]
        );
        let orig_rows: Vec<&str> = report
            .color_rows
            .iter()
            .map(|r| r.raw_hex.as_str())
            .collect();
        let re_rows: Vec<&str> = reencoded_report
            .color_rows
            .iter()
            .map(|r| r.raw_hex.as_str())
            .collect();
        assert_eq!(re_rows, orig_rows);
    }

    #[test]
    fn decoded_steps_preserve_stop_boundaries_and_step_kinds() {
        let threads = vec![
            Thread::from_parts(Some("#f20000".to_owned()), None, None, None),
            Thread::from_parts(Some("#0e5fbb".to_owned()), None, None, None),
        ];
        let points = vec![
            StitchPoint {
                x: 20,
                y: 10,
                command: StitchCommand::Jump,
            },
            StitchPoint {
                x: 20,
                y: 10,
                command: StitchCommand::Stitch,
            },
            StitchPoint {
                x: 40,
                y: 10,
                command: StitchCommand::Stitch,
            },
            StitchPoint {
                x: 40,
                y: 10,
                command: StitchCommand::ColorChange,
            },
            StitchPoint {
                x: -10,
                y: -10,
                command: StitchCommand::Jump,
            },
            StitchPoint {
                x: -10,
                y: -10,
                command: StitchCommand::Stitch,
            },
            StitchPoint {
                x: 0,
                y: 0,
                command: StitchCommand::End,
            },
        ];
        let design = Design {
            name: "Boundaries".to_owned(),
            threads,
            points,
        };
        let blob = build_shv(&design, &ShvOptions::default()).unwrap();
        let report = validate_generated_shv(&blob).unwrap();
        let (_, steps) = decode_stitch_path(&blob, &report);

        assert_eq!(steps[0].kind, ShvStepKind::Trim);
        assert_eq!(steps[1].kind, ShvStepKind::Jump);
        assert_eq!(steps[2].kind, ShvStepKind::Stitch);

        let boundaries = color_stop_boundaries(&steps);
        assert_eq!(boundaries.len(), 2);
        assert_eq!(boundaries[0].stop_index, 0);
        assert_eq!(boundaries[0].start_step, 1);
        assert_eq!(boundaries[0].start_record, 1);
        assert_eq!(boundaries[1].stop_index, 1);
        assert_eq!(boundaries[1].start_step, boundaries[0].end_step + 1);
        assert_eq!(boundaries[1].end_step, steps.len());
    }

    #[test]
    fn decodes_bare_factory_long_satin_as_stitch_and_drops_trailing_empty_color() {
        // Verify trailing ColorChange does not create a phantom return-to-origin stop.
        let design = Design {
            name: "TrailCC".to_owned(),
            threads: vec![
                Thread::from_parts(Some("#ff0000".to_owned()), None, None, None),
                Thread::from_parts(Some("#0000ff".to_owned()), None, None, None),
            ],
            points: vec![
                StitchPoint {
                    x: 10,
                    y: 10,
                    command: StitchCommand::Jump,
                },
                StitchPoint {
                    x: 10,
                    y: 10,
                    command: StitchCommand::Stitch,
                },
                StitchPoint {
                    x: 40,
                    y: 10,
                    command: StitchCommand::Stitch,
                },
                StitchPoint {
                    x: 40,
                    y: 10,
                    command: StitchCommand::ColorChange,
                },
                StitchPoint {
                    x: 40,
                    y: 10,
                    command: StitchCommand::End,
                },
            ],
        };
        let blob = build_shv(&design, &ShvOptions::default()).unwrap();
        let report = validate_generated_shv(&blob).unwrap();
        assert_eq!(report.color_count, 1);

        // Craft a minimal valid SHV containing a bare `80 01 dx dy 80 02` (no `80 03` prefix)
        // followed by a trimmed jump back to origin, matching official factory SHVs.
        let mut bare_blob = Vec::new();
        bare_blob.extend_from_slice(OFFICIAL_NOTICE);
        bare_blob.push(4);
        bare_blob.extend_from_slice(b"BARE");
        bare_blob.extend_from_slice(&[1, 1, 0, 0, 0, 0, 0x10]); // 1x1 preview
        bare_blob.push(1); // 1 color
        bare_blob.extend_from_slice(&SUMMARY_CONSTANTS);
        bare_blob.extend_from_slice(&150i16.to_be_bytes()); // right
        bare_blob.extend_from_slice(&0i16.to_be_bytes()); // top
        bare_blob.extend_from_slice(&0i16.to_be_bytes()); // left
        bare_blob.extend_from_slice(&0i16.to_be_bytes()); // bottom
        bare_blob.extend_from_slice(&9u32.to_be_bytes()); // 4 bare + 1 trim + 4 jump
        // color row
        bare_blob.extend_from_slice(&9u32.to_be_bytes());
        bare_blob.push(3); // Red
        bare_blob.extend_from_slice(&[0; 9]);
        // bare 80 01 +150, 0 80 02 (long satin stitch)
        bare_blob.extend_from_slice(&[0x80, 0x01]);
        bare_blob.extend_from_slice(&150i16.to_be_bytes());
        bare_blob.extend_from_slice(&0i16.to_be_bytes());
        bare_blob.extend_from_slice(&[0x80, 0x02]);
        // trimmed jump back to origin
        bare_blob.extend_from_slice(&[0x80, 0x03, 0x80, 0x01]);
        bare_blob.extend_from_slice(&(-150i16).to_be_bytes());
        bare_blob.extend_from_slice(&0i16.to_be_bytes());
        bare_blob.extend_from_slice(&[0x80, 0x02]);

        let parsed = validate_generated_shv(&bare_blob).unwrap();
        let (decoded, steps) = decode_stitch_path(&bare_blob, &parsed);
        assert_eq!(steps[0].kind, ShvStepKind::Stitch);
        assert_eq!(steps[1].kind, ShvStepKind::Trim);
        assert_eq!(steps[2].kind, ShvStepKind::Jump);
        assert_eq!(decoded.points[0].command, StitchCommand::Stitch);
        assert_eq!(decoded.points[0].x, 150);
    }
}
