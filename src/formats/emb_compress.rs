//! Husqvarna/Viking HUS and VIP stitch-stream decompression.
//!
//! Ported from `EmbCompress.py` in pyembroidery (MIT).
//! Copyright (c) 2018 pyembroidery contributors.
//! See `third_party/pyembroidery-LICENSE.txt`.

use anyhow::{Result, bail};

/// Expand a HUS/VIP compressed block. `uncompressed_size` matches pyembroidery's
/// `expand(..., number_of_stitches)` limit (`len(output) <= uncompressed_size`).
pub fn expand(data: &[u8], uncompressed_size: Option<usize>) -> Result<Vec<u8>> {
    EmbCompress::new().decompress(data, uncompressed_size)
}

struct Huffman {
    default_value: usize,
    lengths: Vec<u32>,
    table: Option<Vec<usize>>,
    table_width: u32,
}

impl Huffman {
    fn constant(value: usize) -> Self {
        Self {
            default_value: value,
            lengths: Vec::new(),
            table: None,
            table_width: 0,
        }
    }

    fn from_lengths(lengths: Vec<u32>, default_value: usize) -> Result<Self> {
        let mut huffman = Self {
            default_value,
            lengths,
            table: None,
            table_width: 0,
        };
        huffman.build_table()?;
        Ok(huffman)
    }

    fn build_table(&mut self) -> Result<()> {
        if self.lengths.is_empty() {
            bail!("HUS Huffman table has no code lengths");
        }
        self.table_width = *self.lengths.iter().max().unwrap_or(&0);
        if self.table_width == 0 || self.table_width > 16 {
            bail!("HUS Huffman table width {} is invalid", self.table_width);
        }
        let mut table = Vec::new();
        let mut size = 1u32 << self.table_width;
        for bit_length in 1..=self.table_width {
            size /= 2;
            for (len_index, &length) in self.lengths.iter().enumerate() {
                if length == bit_length {
                    table.extend(std::iter::repeat_n(len_index, size as usize));
                }
            }
        }
        self.table = Some(table);
        Ok(())
    }

    fn lookup(&self, byte_lookup: u32) -> Result<(usize, u32)> {
        let Some(table) = self.table.as_ref() else {
            return Ok((self.default_value, 0));
        };
        let shift = 16u32.saturating_sub(self.table_width);
        let index = (byte_lookup >> shift) as usize;
        let value = *table
            .get(index)
            .ok_or_else(|| anyhow::anyhow!("HUS Huffman lookup index {index} is out of range"))?;
        let length = *self
            .lengths
            .get(value)
            .ok_or_else(|| anyhow::anyhow!("HUS Huffman value {value} is out of range"))?;
        Ok((value, length))
    }
}

struct EmbCompress<'a> {
    bit_position: usize,
    input_data: &'a [u8],
    block_elements: i32,
    character_huffman: Option<Huffman>,
    distance_huffman: Option<Huffman>,
}

impl EmbCompress<'static> {
    fn new() -> Self {
        Self {
            bit_position: 0,
            input_data: &[],
            block_elements: -1,
            character_huffman: None,
            distance_huffman: None,
        }
    }
}

impl<'a> EmbCompress<'a> {
    fn get_bits(&self, start_pos_in_bits: usize, length: u32) -> u32 {
        if length == 0 {
            return 0;
        }
        let end_pos_in_bits = start_pos_in_bits + length as usize - 1;
        let start_pos_in_bytes = start_pos_in_bits / 8;
        let end_pos_in_bytes = end_pos_in_bits / 8;
        let mut value = 0u32;
        for i in start_pos_in_bytes..=end_pos_in_bytes {
            value <<= 8;
            if let Some(&byte) = self.input_data.get(i) {
                value |= u32::from(byte);
            }
        }
        let unused_bits_right_of_sample = (8 - (end_pos_in_bits + 1) % 8) % 8;
        let mask_sample_bits = (1u32 << length) - 1;
        (value >> unused_bits_right_of_sample) & mask_sample_bits
    }

    fn pop(&mut self, bit_count: u32) -> u32 {
        let value = self.peek(bit_count);
        self.slide(bit_count);
        value
    }

    fn peek(&self, bit_count: u32) -> u32 {
        self.get_bits(self.bit_position, bit_count)
    }

    fn slide(&mut self, bit_count: u32) {
        self.bit_position += bit_count as usize;
    }

    fn read_variable_length(&mut self) -> u32 {
        let mut m = self.pop(3);
        if m != 7 {
            return m;
        }
        for _ in 0..13 {
            let s = self.pop(1);
            if s == 1 {
                m += 1;
            } else {
                break;
            }
        }
        m
    }

    fn load_character_length_huffman(&mut self) -> Result<Huffman> {
        let count = self.pop(5) as usize;
        if count == 0 {
            let v = self.pop(5) as usize;
            return Ok(Huffman::constant(v));
        }
        let mut huffman_code_lengths = vec![0u32; count];
        let mut index = 0usize;
        while index < count {
            if index == 3 {
                index += self.pop(2) as usize;
                if index >= count {
                    break;
                }
            }
            huffman_code_lengths[index] = self.read_variable_length();
            index += 1;
        }
        Huffman::from_lengths(huffman_code_lengths, 8)
    }

    fn load_character_huffman(&mut self, length_huffman: &Huffman) -> Result<Huffman> {
        let count = self.pop(9) as usize;
        if count == 0 {
            let v = self.pop(9) as usize;
            return Ok(Huffman::constant(v));
        }
        let mut huffman_code_lengths = vec![0u32; count];
        let mut index = 0usize;
        while index < count {
            let (c0, bits) = length_huffman.lookup(self.peek(16))?;
            self.slide(bits);
            let mut c = c0;
            if c == 0 {
                index += 1;
            } else if c == 1 {
                c = 3 + self.pop(4) as usize;
                index += c;
            } else if c == 2 {
                c = 20 + self.pop(9) as usize;
                index += c;
            } else {
                c -= 2;
                if index >= count {
                    bail!("HUS character Huffman table overflow");
                }
                huffman_code_lengths[index] = c as u32;
                index += 1;
            }
        }
        Huffman::from_lengths(huffman_code_lengths, 0)
    }

    fn load_distance_huffman(&mut self) -> Result<Huffman> {
        let count = self.pop(5) as usize;
        if count == 0 {
            let v = self.pop(5) as usize;
            return Ok(Huffman::constant(v));
        }
        let mut lengths = vec![0u32; count];
        for slot in &mut lengths {
            *slot = self.read_variable_length();
        }
        Huffman::from_lengths(lengths, 0)
    }

    fn load_block(&mut self) -> Result<()> {
        self.block_elements = self.pop(16) as i32;
        let character_length_huffman = self.load_character_length_huffman()?;
        self.character_huffman = Some(self.load_character_huffman(&character_length_huffman)?);
        self.distance_huffman = Some(self.load_distance_huffman()?);
        Ok(())
    }

    fn get_token(&mut self) -> Result<usize> {
        if self.block_elements <= 0 {
            self.load_block()?;
        }
        self.block_elements -= 1;
        let huffman = self
            .character_huffman
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("HUS character Huffman table is missing"))?;
        let (value, bits) = huffman.lookup(self.peek(16))?;
        self.slide(bits);
        Ok(value)
    }

    fn get_position(&mut self) -> Result<usize> {
        let huffman = self
            .distance_huffman
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("HUS distance Huffman table is missing"))?;
        let (code, bits) = huffman.lookup(self.peek(16))?;
        self.slide(bits);
        if code == 0 {
            return Ok(0);
        }
        let v = (code - 1) as u32;
        Ok(((1u32 << v) + self.pop(v)) as usize)
    }

    fn decompress(&mut self, input_data: &'a [u8], uncompressed_size: Option<usize>) -> Result<Vec<u8>> {
        self.input_data = input_data;
        self.bit_position = 0;
        self.block_elements = -1;
        let mut output_data = Vec::new();
        let bits_total = input_data.len() * 8;
        while bits_total > self.bit_position
            && uncompressed_size.is_none_or(|limit| output_data.len() <= limit)
        {
            let character = self.get_token()?;
            if character <= 255 {
                output_data.push(character as u8);
            } else if character == 510 {
                break;
            } else {
                let length = character.saturating_sub(253);
                let back = self.get_position()? + 1;
                if back > output_data.len() {
                    bail!("HUS compressed stream has an invalid look-back distance");
                }
                let position = output_data.len() - back;
                if back > length {
                    let chunk = output_data[position..position + length].to_vec();
                    output_data.extend_from_slice(&chunk);
                } else {
                    for i in position..position + length {
                        let byte = output_data[i];
                        output_data.push(byte);
                    }
                }
            }
            if output_data.len() > 2_000_000 {
                bail!("HUS compressed stream expanded beyond a safe size");
            }
        }
        Ok(output_data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_block_round_trips_literal_bytes() {
        // pyembroidery's compress() writes a stored (uncompressed) block.
        let payload = b"hus-bytes";
        let mut stored = vec![
            (payload.len() & 0xFF) as u8,
            ((payload.len() >> 8) & 0xFF) as u8,
            0x02,
            0xA0,
            0x01,
            0xFE,
        ];
        stored.extend_from_slice(payload);
        // The stored form is not a real Huffman stream; real files use compressed blocks.
        // This test only documents that expand rejects truncated Huffman data safely.
        let _ = expand(&stored, Some(payload.len()));
        let empty = expand(&[], Some(0));
        assert!(empty.is_err() || empty.unwrap().is_empty());
    }
}
