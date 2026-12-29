//! Restore the JPEG entropy-coded scan and its restart markers.
//! Adapted from [unpackio](https://github.com/bwhitn/unpackio/tree/b70a5e23e75c83f045593e2106a26d9f62b2245f)
//! and [XArchive](https://github.com/horsicq/XArchive/tree/c17ca22a2ae75f1d6f97d0a56725655c49b97295),
//! MIT. See mod.rs and THIRD-PARTY-NOTICES.md.

use super::{
    Control,
    blocks::{Block, category},
    format_error,
    metadata::{HuffCode, Metadata},
    reserve_bytes, usize_to_u64,
};
use babydeer_core::Result;

pub(super) struct ScanWriter<'output> {
    output: &'output mut Vec<u8>,
    expected: u64,
    bit_string: u64,
    bit_length: u8,
    predicted: [i16; 4],
    mcu_counter: usize,
    restart_marker_index: u8,
}

impl<'output> ScanWriter<'output> {
    pub(super) fn new(output: &'output mut Vec<u8>, expected: u64) -> Self {
        Self {
            output,
            expected,
            bit_string: 0,
            bit_length: 0,
            predicted: [0; 4],
            mcu_counter: 0,
            restart_marker_index: 0,
        }
    }

    fn append_byte(&mut self, value: u8, control: &mut Control<'_>) -> Result<()> {
        let new_size = usize_to_u64(
            self.output
                .len()
                .checked_add(1)
                .ok_or_else(|| format_error("WinZip JPEG output size overflows"))?,
            "WinZip JPEG output size is not representable as u64",
        )?;
        if new_size > self.expected {
            return Err(format_error(
                "WinZip JPEG output exceeds its ZIP declaration",
            ));
        }
        control.checkpoint(1)?;
        if self.output.capacity() == self.output.len() {
            reserve_bytes(self.output, 1, self.expected)?;
        }
        self.output.push(value);
        Ok(())
    }

    fn emit_scan_byte(&mut self, value: u8, control: &mut Control<'_>) -> Result<()> {
        self.append_byte(value, control)?;
        if value == 0xff {
            self.append_byte(0, control)?;
        }
        Ok(())
    }

    fn push_bits(&mut self, bits: u32, length: u8, control: &mut Control<'_>) -> Result<()> {
        if length == 0 {
            return Ok(());
        }
        if length > 32 || self.bit_length > 7 {
            return Err(format_error("WinZip JPEG bit writer state is invalid"));
        }
        let mask = if length == 32 {
            u64::from(u32::MAX)
        } else {
            1_u64
                .checked_shl(u32::from(length))
                .and_then(|value| value.checked_sub(1))
                .ok_or_else(|| format_error("WinZip JPEG bit mask overflows"))?
        };
        self.bit_string = self
            .bit_string
            .checked_shl(u32::from(length))
            .and_then(|value| value.checked_add(u64::from(bits) & mask))
            .ok_or_else(|| format_error("WinZip JPEG bit writer overflows"))?;
        self.bit_length = self
            .bit_length
            .checked_add(length)
            .ok_or_else(|| format_error("WinZip JPEG bit length overflows"))?;
        while self.bit_length >= 8 {
            let remaining = self
                .bit_length
                .checked_sub(8)
                .ok_or_else(|| format_error("WinZip JPEG bit length underflows"))?;
            let byte = u8::try_from((self.bit_string >> u32::from(remaining)) & 0xff)
                .map_err(|_| format_error("WinZip JPEG scan byte is not representable"))?;
            self.emit_scan_byte(byte, control)?;
            self.bit_length = remaining;
            self.bit_string &= if remaining == 0 {
                0
            } else {
                1_u64
                    .checked_shl(u32::from(remaining))
                    .and_then(|value| value.checked_sub(1))
                    .ok_or_else(|| format_error("WinZip JPEG residual bit mask overflows"))?
            };
        }
        Ok(())
    }

    fn push_huffman(
        &mut self,
        table: &[HuffCode; 256],
        symbol: usize,
        control: &mut Control<'_>,
    ) -> Result<()> {
        let code = table
            .get(symbol)
            .copied()
            .ok_or_else(|| format_error("WinZip JPEG Huffman symbol is out of range"))?;
        if code.length == 0 {
            return Err(format_error(
                "WinZip JPEG scan uses an absent Huffman symbol",
            ));
        }
        self.push_bits(u32::from(code.code), code.length, control)
    }

    fn push_encoded_value(
        &mut self,
        table: &[HuffCode; 256],
        value: i32,
        high_bits: usize,
        control: &mut Control<'_>,
    ) -> Result<()> {
        let magnitude = i64::from(value)
            .checked_abs()
            .ok_or_else(|| format_error("WinZip JPEG encoded magnitude overflows"))?;
        let category =
            category(u64::try_from(magnitude).map_err(|_| {
                format_error("WinZip JPEG encoded magnitude is not representable")
            })?)?;
        if category > 15 || high_bits > 15 {
            return Err(format_error(
                "WinZip JPEG value is not Huffman-representable",
            ));
        }
        let category_u32 = u32::try_from(category)
            .map_err(|_| format_error("WinZip JPEG category is not representable"))?;
        let mask = if category_u32 == 0 {
            0_u32
        } else {
            1_u32
                .checked_shl(category_u32)
                .and_then(|item| item.checked_sub(1))
                .ok_or_else(|| format_error("WinZip JPEG encoded-value mask overflows"))?
        };
        let bits = if value >= 0 {
            u32::try_from(value)
                .map_err(|_| format_error("WinZip JPEG encoded value is invalid"))?
                & mask
        } else {
            mask.checked_sub(
                u32::try_from(magnitude)
                    .map_err(|_| format_error("WinZip JPEG negative value is not representable"))?,
            )
            .ok_or_else(|| format_error("WinZip JPEG negative value exceeds its category"))?
        };
        let symbol = high_bits
            .checked_mul(16)
            .and_then(|item| item.checked_add(category))
            .ok_or_else(|| format_error("WinZip JPEG Huffman symbol overflows"))?;
        self.push_huffman(table, symbol, control)?;
        self.push_bits(
            bits,
            u8::try_from(category)
                .map_err(|_| format_error("WinZip JPEG category is not representable"))?,
            control,
        )
    }

    fn pad_with_ones(&mut self, control: &mut Control<'_>) -> Result<()> {
        if self.bit_length == 0 {
            return Ok(());
        }
        let padding = 8_u8
            .checked_sub(self.bit_length)
            .ok_or_else(|| format_error("WinZip JPEG padding length underflows"))?;
        let bits = 1_u32
            .checked_shl(u32::from(padding))
            .and_then(|value| value.checked_sub(1))
            .ok_or_else(|| format_error("WinZip JPEG padding bits overflow"))?;
        self.push_bits(bits, padding, control)
    }

    fn restart(&mut self, control: &mut Control<'_>) -> Result<()> {
        self.pad_with_ones(control)?;
        self.append_byte(0xff, control)?;
        self.append_byte(
            0xd0_u8
                .checked_add(self.restart_marker_index)
                .ok_or_else(|| format_error("WinZip JPEG restart marker overflows"))?,
            control,
        )?;
        self.restart_marker_index = self
            .restart_marker_index
            .checked_add(1)
            .ok_or_else(|| format_error("WinZip JPEG restart marker index overflows"))?
            & 7;
        self.mcu_counter = 0;
        self.predicted.fill(0);
        Ok(())
    }
}

pub(super) fn encode_slice(
    writer: &mut ScanWriter<'_>,
    metadata: &Metadata,
    blocks: &[Vec<Block>],
    current_height: usize,
    is_last: bool,
    control: &mut Control<'_>,
) -> Result<()> {
    for mcu_row in 0..current_height {
        control.checkpoint(0)?;
        for mcu_column in 0..metadata.horizontal_mcus {
            if metadata.restart_interval != 0 && writer.mcu_counter == metadata.restart_interval {
                writer.restart(control)?;
            }
            for scan_index in 0..metadata.num_scan_components {
                let scan = *metadata
                    .scan_components
                    .get(scan_index)
                    .ok_or_else(|| format_error("WinZip JPEG scan component is missing"))?;
                let component = scan.component;
                let dc_table = metadata
                    .huff_codes
                    .first()
                    .and_then(|tables| tables.get(scan.dc_table))
                    .ok_or_else(|| format_error("WinZip JPEG DC Huffman table is missing"))?;
                let ac_table = metadata
                    .huff_codes
                    .get(1)
                    .and_then(|tables| tables.get(scan.ac_table))
                    .ok_or_else(|| format_error("WinZip JPEG AC Huffman table is missing"))?;
                let blocks_per_row = metadata
                    .horizontal_mcus
                    .checked_mul(component.horizontal_factor)
                    .ok_or_else(|| format_error("WinZip JPEG block-row width overflows"))?;
                for block_y in 0..component.vertical_factor {
                    for block_x in 0..component.horizontal_factor {
                        let x = mcu_column
                            .checked_mul(component.horizontal_factor)
                            .and_then(|value| value.checked_add(block_x))
                            .ok_or_else(|| format_error("WinZip JPEG block column overflows"))?;
                        let y = mcu_row
                            .checked_mul(component.vertical_factor)
                            .and_then(|value| value.checked_add(block_y))
                            .ok_or_else(|| format_error("WinZip JPEG block row overflows"))?;
                        let index = y
                            .checked_mul(blocks_per_row)
                            .and_then(|value| value.checked_add(x))
                            .ok_or_else(|| format_error("WinZip JPEG block index overflows"))?;
                        let block = blocks
                            .get(scan_index)
                            .and_then(|items| items.get(index))
                            .ok_or_else(|| format_error("WinZip JPEG block is missing"))?;
                        let dc = *block
                            .coefficients
                            .first()
                            .ok_or_else(|| format_error("WinZip JPEG DC coefficient is missing"))?;
                        let predicted = *writer
                            .predicted
                            .get(scan_index)
                            .ok_or_else(|| format_error("WinZip JPEG predictor is missing"))?;
                        let difference = i32::from(dc)
                            .checked_sub(i32::from(predicted))
                            .ok_or_else(|| format_error("WinZip JPEG DC difference overflows"))?;
                        writer.push_encoded_value(dc_table, difference, 0, control)?;
                        *writer
                            .predicted
                            .get_mut(scan_index)
                            .ok_or_else(|| format_error("WinZip JPEG predictor is missing"))? = dc;

                        let mut coefficient_index = 1_usize;
                        let eob = usize::from(block.eob);
                        while coefficient_index <= eob {
                            let first = coefficient_index;
                            let run_end = coefficient_index
                                .checked_add(15)
                                .ok_or_else(|| format_error("WinZip JPEG AC run overflows"))?;
                            while coefficient_index < 63
                                && coefficient_index < run_end
                                && block
                                    .coefficients
                                    .get(coefficient_index)
                                    .copied()
                                    .ok_or_else(|| {
                                        format_error("WinZip JPEG AC coefficient is missing")
                                    })?
                                    == 0
                            {
                                coefficient_index =
                                    coefficient_index.checked_add(1).ok_or_else(|| {
                                        format_error("WinZip JPEG AC coefficient index overflows")
                                    })?;
                            }
                            let zeroes = coefficient_index
                                .checked_sub(first)
                                .ok_or_else(|| format_error("WinZip JPEG AC run underflows"))?;
                            writer.push_encoded_value(
                                ac_table,
                                i32::from(*block.coefficients.get(coefficient_index).ok_or_else(
                                    || format_error("WinZip JPEG AC coefficient is missing"),
                                )?),
                                zeroes,
                                control,
                            )?;
                            coefficient_index =
                                coefficient_index.checked_add(1).ok_or_else(|| {
                                    format_error("WinZip JPEG AC coefficient index overflows")
                                })?;
                        }
                        if eob != 63 {
                            writer.push_huffman(ac_table, 0, control)?;
                        }
                    }
                }
            }
            writer.mcu_counter = writer
                .mcu_counter
                .checked_add(1)
                .ok_or_else(|| format_error("WinZip JPEG MCU counter overflows"))?;
        }
    }
    if is_last {
        writer.pad_with_ones(control)?;
    }
    Ok(())
}
