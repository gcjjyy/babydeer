//! WinZip JPEG (method 96). Recreate the original sequential JPEG bitstream,
//! including metadata and entropy coding, without converting it to pixels.
//!
//! Adapted from unpackio (MIT), copyright 2026 unpackio contributors,
//! <https://github.com/bwhitn/unpackio/tree/b70a5e23e75c83f045593e2106a26d9f62b2245f>.
//! The arithmetic model, predictions and tables are from XArchive (MIT),
//! copyright 2026 hors, <https://github.com/horsicq/XArchive/tree/c17ca22a2ae75f1d6f97d0a56725655c49b97295>.
//! See THIRD-PARTY-NOTICES.md. Memory accounting, cancellation, LZMA metadata
//! and incremental buffer growth use Baby Deer's limits and existing codecs.
//! Scan layout and metadata follow WinZip's method 96 specification, §5,
//! <https://www.winzip.com/static/wz/docs/wz-jpg-comp.pdf> and T.81 Annex A.

mod arithmetic;
mod blocks;
mod metadata;
mod scan;
mod tables;

use arithmetic::{ArithmeticDecoder, Bin};
use babydeer_core::{Ctx, Error, Limits, Result};
use blocks::{Block, Models, decode_block, sign_contexts};
use lzma_rust2::LzmaReader;
use metadata::{Metadata, MetadataResult, parse_metadata};
use scan::{ScanWriter, encode_slice};
use std::{
    io::{Cursor, Read},
    mem::size_of,
};

struct Control<'a> {
    ctx: &'a Ctx,
    work: u64,
}

impl Control<'_> {
    fn checkpoint(&mut self, n: u64) -> Result<()> {
        self.work = self.work.saturating_add(n);
        if self.work >= 32 << 10 || n == 0 {
            self.ctx.check_cancelled()?;
            self.work = 0;
        }
        Ok(())
    }
}

fn format_error(message: &'static str) -> Error {
    Error::corrupt(message)
}

fn usize_to_u64(n: usize, reason: &'static str) -> Result<u64> {
    u64::try_from(n).map_err(|_| format_error(reason))
}

fn try_reserve<T>(buf: &mut Vec<T>, n: usize) -> Result<()> {
    buf.try_reserve_exact(n)
        .map_err(|_| Error::limit("not enough memory to decode WinZip JPEG"))
}

fn reserve_bytes(buf: &mut Vec<u8>, n: usize, limit: u64) -> Result<()> {
    let end = buf
        .len()
        .checked_add(n)
        .ok_or_else(|| format_error("WinZip JPEG size overflows"))?;
    if end > buf.capacity() {
        let bound = usize::try_from(limit).unwrap_or(usize::MAX);
        let capacity = buf
            .capacity()
            .saturating_mul(2)
            .max(end)
            .max(4096)
            .min(bound);
        if capacity < end {
            return Err(format_error("WinZip JPEG output exceeds its size"));
        }
        try_reserve(buf, capacity - buf.len())?;
    }
    Ok(())
}

pub(super) fn open(input: impl Read, size: u64, ctx: &Ctx) -> Result<Cursor<Vec<u8>>> {
    let (bytes, limits) = crate::methods::media_input(input, size, ctx)?;
    let mut control = Control { ctx, work: 0 };
    decode(&bytes, size, limits, &mut control).map(Cursor::new)
}

fn decompress_metadata(
    compressed: &[u8],
    dictionary: u32,
    size: u64,
    ctx: &Ctx,
    limits: Limits,
) -> Result<Vec<u8>> {
    // WinZip fixes lc=3, lp=0 and pb=2. The bundle gives the exact output length.
    let memory = lzma_rust2::lzma_get_memory_usage_by_props(dictionary, 93)
        .map_err(|_| format_error("invalid WinZip JPEG metadata dictionary"))?;
    limits.check_decoder_memory((u64::from(memory) << 10) + size)?;
    let mut reader = LzmaReader::new_with_props(compressed, size, 93, dictionary, None)
        .map_err(|_| format_error("invalid WinZip JPEG metadata stream"))?;
    let mut output = Vec::new();
    let mut scratch = [0; 16384];
    while (output.len() as u64) < size {
        ctx.check_cancelled()?;
        let n = reader
            .read(&mut scratch)
            .map_err(|_| format_error("damaged WinZip JPEG metadata"))?;
        if n == 0 {
            return Err(Error::truncated("incomplete WinZip JPEG metadata"));
        }
        reserve_bytes(&mut output, n, size)?;
        output.extend_from_slice(&scratch[..n]);
    }
    if !reader.into_inner().is_empty() {
        return Err(format_error(
            "trailing data in compressed WinZip JPEG metadata",
        ));
    }
    Ok(output)
}

const MAX_METADATA_SIZE: u64 = 16 * 1024 * 1024;
struct Input<'input> {
    bytes: &'input [u8],
    position: usize,
}

impl<'input> Input<'input> {
    const fn new(bytes: &'input [u8]) -> Self {
        Self { bytes, position: 0 }
    }

    fn read_byte(&mut self, control: &mut Control<'_>) -> Result<u8> {
        control.checkpoint(1)?;
        let value = self
            .bytes
            .get(self.position)
            .copied()
            .ok_or_else(|| format_error("truncated WinZip JPEG stream"))?;
        self.position = self
            .position
            .checked_add(1)
            .ok_or_else(|| format_error("WinZip JPEG input position overflows"))?;
        Ok(value)
    }

    fn read_slice(&mut self, length: usize, control: &mut Control<'_>) -> Result<&'input [u8]> {
        let end = self
            .position
            .checked_add(length)
            .ok_or_else(|| format_error("WinZip JPEG input range overflows"))?;
        let value = self
            .bytes
            .get(self.position..end)
            .ok_or_else(|| format_error("truncated WinZip JPEG stream"))?;
        control.checkpoint(value.len() as u64)?;
        self.position = end;
        Ok(value)
    }

    fn is_finished(&self) -> bool {
        self.position == self.bytes.len()
    }
}

fn append_metadata(
    output: &mut Vec<u8>,
    bytes: &[u8],
    expected: u64,
    control: &mut Control<'_>,
) -> Result<()> {
    let new_size = output
        .len()
        .checked_add(bytes.len())
        .ok_or_else(|| format_error("WinZip JPEG output size overflows"))?;
    let new_size_u64 = usize_to_u64(
        new_size,
        "WinZip JPEG output size is not representable as u64",
    )?;
    if new_size_u64 > expected {
        return Err(format_error(
            "WinZip JPEG metadata exceeds the ZIP output declaration",
        ));
    }
    reserve_bytes(output, bytes.len(), expected)?;
    for chunk in bytes.chunks(64 << 10) {
        control.checkpoint(usize_to_u64(
            chunk.len(),
            "WinZip JPEG metadata chunk is not representable as u64",
        )?)?;
        output.extend_from_slice(chunk);
    }
    Ok(())
}

fn slice_height(metadata: &Metadata, slice_value: u8) -> Result<usize> {
    if metadata.horizontal_mcus == 0 || metadata.vertical_mcus == 0 {
        return Err(format_error("WinZip JPEG frame has no MCUs"));
    }
    if slice_value == 0 {
        return Ok(metadata.vertical_mcus);
    }
    let shift = u32::from(slice_value)
        .checked_add(6)
        .ok_or_else(|| format_error("WinZip JPEG slice shift overflows"))?;
    let power = 1_u64
        .checked_shl(shift)
        .ok_or_else(|| format_error("WinZip JPEG slice size overflows"))?;
    let horizontal = usize_to_u64(
        metadata.horizontal_mcus,
        "WinZip JPEG horizontal MCU count is not representable as u64",
    )?;
    let vertical = usize_to_u64(
        metadata.vertical_mcus,
        "WinZip JPEG vertical MCU count is not representable as u64",
    )?;
    let first_divisor = (power / horizontal).max(1);
    let first_rounding = first_divisor
        .checked_sub(1)
        .ok_or_else(|| format_error("WinZip JPEG slice divisor underflows"))?;
    let second_divisor = vertical
        .checked_add(first_rounding)
        .ok_or_else(|| format_error("WinZip JPEG slice divisor overflows"))?
        / first_divisor;
    let second_rounding = second_divisor
        .checked_sub(1)
        .ok_or_else(|| format_error("WinZip JPEG slice divisor underflows"))?;
    let height = vertical
        .checked_add(second_rounding)
        .ok_or_else(|| format_error("WinZip JPEG slice height overflows"))?
        / second_divisor;
    usize::try_from(height)
        .map_err(|_| format_error("WinZip JPEG slice height is not representable"))
}

fn allocate_blocks(
    metadata: &Metadata,
    slice_height: usize,
    model_bytes: u64,
    limits: Limits,
) -> Result<Vec<Vec<Block>>> {
    let mut total_blocks = 0_usize;
    for scan_index in 0..metadata.num_scan_components {
        let scan = *metadata
            .scan_components
            .get(scan_index)
            .ok_or_else(|| format_error("WinZip JPEG scan component is missing"))?;
        let component = scan.component;
        let count = metadata
            .horizontal_mcus
            .checked_mul(slice_height)
            .and_then(|value| value.checked_mul(component.horizontal_factor))
            .and_then(|value| value.checked_mul(component.vertical_factor))
            .ok_or_else(|| format_error("WinZip JPEG slice block count overflows"))?;
        if count == 0 {
            return Err(format_error("WinZip JPEG slice block count is zero"));
        }
        total_blocks = total_blocks
            .checked_add(count)
            .ok_or_else(|| format_error("WinZip JPEG aggregate block count overflows"))?;
    }
    let block_bytes = total_blocks
        .checked_mul(size_of::<Block>())
        .ok_or_else(|| format_error("WinZip JPEG slice buffer size overflows"))?;
    let aggregate = model_bytes
        .checked_add(usize_to_u64(
            block_bytes,
            "WinZip JPEG slice buffer size is not representable as u64",
        )?)
        .ok_or_else(|| format_error("WinZip JPEG decoder memory size overflows"))?;
    limits.check_decoder_memory(aggregate)?;
    let mut buffers = Vec::new();
    try_reserve(&mut buffers, metadata.num_scan_components)?;
    // The dimensions are claims. Keep the first slice sparse until each block decodes.
    buffers.resize_with(metadata.num_scan_components, Vec::new);
    Ok(buffers)
}

#[allow(clippy::too_many_arguments)]
fn decode_slice(
    input: &mut Input<'_>,
    metadata: &Metadata,
    blocks: &mut [Vec<Block>],
    models: &mut Models,
    fixed: &mut Bin,
    sign_contexts: &[usize; 64],
    slice_height: usize,
    current_height: usize,
    finished_rows: usize,
    control: &mut Control<'_>,
) -> Result<()> {
    for scan_index in 0..metadata.num_scan_components {
        let scan = *metadata
            .scan_components
            .get(scan_index)
            .ok_or_else(|| format_error("WinZip JPEG scan component is missing"))?;
        let component = scan.component;
        let quant = metadata
            .quant_tables
            .get(component.quant_index)
            .ok_or_else(|| format_error("WinZip JPEG quantization table is missing"))?;
        let blocks_per_row = metadata
            .horizontal_mcus
            .checked_mul(component.horizontal_factor)
            .ok_or_else(|| format_error("WinZip JPEG block-row width overflows"))?;
        let rows = current_height
            .checked_mul(component.vertical_factor)
            .ok_or_else(|| format_error("WinZip JPEG component row count overflows"))?;
        let previous_row = slice_height
            .checked_mul(component.vertical_factor)
            .and_then(|value| value.checked_sub(1))
            .ok_or_else(|| format_error("WinZip JPEG previous slice row underflows"))?;
        let component_blocks = blocks
            .get_mut(scan_index)
            .ok_or_else(|| format_error("WinZip JPEG component buffer is missing"))?;
        let mut decoder = ArithmeticDecoder::new(input, control)?;
        for row in 0..rows {
            control.checkpoint(0)?;
            for column in 0..blocks_per_row {
                let index = row
                    .checked_mul(blocks_per_row)
                    .and_then(|value| value.checked_add(column))
                    .ok_or_else(|| format_error("WinZip JPEG block index overflows"))?;
                let north = if row > 0 {
                    let north_index = index
                        .checked_sub(blocks_per_row)
                        .ok_or_else(|| format_error("WinZip JPEG north block index underflows"))?;
                    component_blocks.get(north_index).copied()
                } else if finished_rows > 0 {
                    let north_index = previous_row
                        .checked_mul(blocks_per_row)
                        .and_then(|value| value.checked_add(column))
                        .ok_or_else(|| format_error("WinZip JPEG north block index overflows"))?;
                    component_blocks.get(north_index).copied()
                } else {
                    None
                };
                let west = if column > 0 {
                    let west_index = index
                        .checked_sub(1)
                        .ok_or_else(|| format_error("WinZip JPEG west block index underflows"))?;
                    component_blocks.get(west_index).copied()
                } else {
                    None
                };
                let block = decode_block(
                    &mut decoder,
                    models,
                    fixed,
                    sign_contexts,
                    scan_index,
                    north.as_ref(),
                    west.as_ref(),
                    quant,
                    control,
                )?;
                if index == component_blocks.len() {
                    if index == component_blocks.capacity() {
                        let remaining = blocks_per_row
                            .checked_mul(rows)
                            .and_then(|n| n.checked_sub(index))
                            .ok_or_else(|| format_error("invalid WinZip JPEG component size"))?;
                        try_reserve(component_blocks, index.max(64).min(remaining))?;
                    }
                    component_blocks.push(block);
                } else {
                    *component_blocks
                        .get_mut(index)
                        .ok_or_else(|| format_error("WinZip JPEG block index is out of range"))? =
                        block;
                }
            }
        }
        decoder.flush(control)?;
    }
    Ok(())
}

fn read_bundle_sizes(input: &mut Input<'_>, control: &mut Control<'_>) -> Result<(u64, u64)> {
    let short = input.read_slice(4, control)?;
    let [u0, u1, c0, c1] = <[u8; 4]>::try_from(short)
        .map_err(|_| format_error("truncated WinZip JPEG bundle header"))?;
    let uncompressed = u64::from(u16::from_le_bytes([u0, u1]));
    let compressed = u64::from(u16::from_le_bytes([c0, c1]));
    if uncompressed == 0xffff && compressed == 0xffff {
        let long = input.read_slice(8, control)?;
        let [u0, u1, u2, u3, c0, c1, c2, c3] = <[u8; 8]>::try_from(long)
            .map_err(|_| format_error("truncated WinZip JPEG extended bundle header"))?;
        let uncompressed = u64::from(u32::from_le_bytes([u0, u1, u2, u3]));
        let compressed = u64::from(u32::from_le_bytes([c0, c1, c2, c3]));
        Ok((uncompressed, compressed))
    } else {
        Ok((uncompressed, compressed))
    }
}

/// Decodes one complete ZIP method-96 payload and recreates its JPEG bytes.
fn decode(
    bytes: &[u8],
    expected: u64,
    limits: Limits,
    control: &mut Control<'_>,
) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    let mut input = Input::new(bytes);
    let properties = <[u8; 4]>::try_from(input.read_slice(4, control)?)
        .map_err(|_| format_error("truncated WinZip JPEG properties header"))?;
    let [header_size, version, method, flags] = properties;
    let header_size = usize::from(header_size);
    if header_size < 4 || version != 0x10 || method != 0x01 || flags & 0xe0 != 0 {
        return Err(format_error("invalid WinZip JPEG properties header"));
    }
    if header_size > 4 {
        let extension_size = header_size
            .checked_sub(4)
            .ok_or_else(|| format_error("WinZip JPEG properties size underflows"))?;
        let _ = input.read_slice(extension_size, control)?;
    }
    let slice_value = flags & 0x1f;
    let contexts = sign_contexts()?;
    let mut metadata = Metadata::default();
    let mut fixed = Bin::fixed();
    let mut first_bundle = true;
    let mut metadata_bytes = 0_u64;

    loop {
        control.ctx.check_cancelled()?;
        let (uncompressed_size, compressed_size) = read_bundle_sizes(&mut input, control)?;
        if uncompressed_size == 0 || uncompressed_size > MAX_METADATA_SIZE {
            return Err(format_error("WinZip JPEG metadata bundle size is invalid"));
        }
        if compressed_size > MAX_METADATA_SIZE {
            return Err(format_error(
                "WinZip JPEG compressed bundle size is invalid",
            ));
        }
        metadata_bytes = metadata_bytes
            .checked_add(uncompressed_size)
            .ok_or_else(|| format_error("WinZip JPEG aggregate metadata size overflows"))?;
        if metadata_bytes > expected {
            return Err(format_error("WinZip JPEG metadata exceeds the entry size"));
        }
        let uncompressed_length = usize::try_from(uncompressed_size)
            .map_err(|_| format_error("WinZip JPEG metadata size is not representable"))?;
        let decoded_storage;
        let bundle = if compressed_size == 0 {
            input.read_slice(uncompressed_length, control)?
        } else {
            let compressed_length = usize::try_from(compressed_size)
                .map_err(|_| format_error("WinZip JPEG compressed size is not representable"))?;
            let compressed = input.read_slice(compressed_length, control)?;
            let rounded = uncompressed_size
                .checked_add(511)
                .ok_or_else(|| format_error("WinZip JPEG dictionary size overflows"))?
                & !511_u64;
            let dictionary = rounded.clamp(1024, 512 * 1024);
            decoded_storage = decompress_metadata(
                compressed,
                dictionary as u32,
                uncompressed_size,
                control.ctx,
                limits,
            )?;
            decoded_storage.as_slice()
        };
        if bundle.len() != uncompressed_length {
            return Err(format_error(
                "WinZip JPEG metadata size differs from its declaration",
            ));
        }
        append_metadata(&mut output, bundle, expected, control)?;

        let parse_bytes = if first_bundle {
            let start = bundle
                .windows(2)
                .take(127)
                .position(|window| window == [0xff, 0xd8])
                .ok_or_else(|| format_error("WinZip JPEG first bundle has no SOI marker"))?;
            first_bundle = false;
            bundle
                .get(start..)
                .ok_or_else(|| format_error("WinZip JPEG SOI offset is out of range"))?
        } else {
            bundle
        };
        match parse_metadata(&mut metadata, parse_bytes, control)? {
            MetadataResult::End if !metadata.frame_seen => {
                return Err(format_error("missing WinZip JPEG frame"));
            }
            MetadataResult::End => break,
            MetadataResult::Scan => {
                let height = slice_height(&metadata, slice_value)?;
                let model_bytes = Models::required_bytes()?;
                let held = if compressed_size == 0 {
                    0
                } else {
                    uncompressed_size
                };
                let mut blocks = allocate_blocks(&metadata, height, model_bytes + held, limits)?;
                let mut models = Models::new(limits, control)?;
                let mut finished_rows = 0_usize;
                let mut writer = ScanWriter::new(&mut output, expected);
                while finished_rows < metadata.vertical_mcus {
                    control.ctx.check_cancelled()?;
                    let remaining = metadata
                        .vertical_mcus
                        .checked_sub(finished_rows)
                        .ok_or_else(|| format_error("WinZip JPEG remaining rows underflow"))?;
                    let current_height = height.min(remaining);
                    decode_slice(
                        &mut input,
                        &metadata,
                        &mut blocks,
                        &mut models,
                        &mut fixed,
                        &contexts,
                        height,
                        current_height,
                        finished_rows,
                        control,
                    )?;
                    finished_rows = finished_rows
                        .checked_add(current_height)
                        .ok_or_else(|| format_error("WinZip JPEG finished row count overflows"))?;
                    encode_slice(
                        &mut writer,
                        &metadata,
                        &blocks,
                        current_height,
                        finished_rows == metadata.vertical_mcus,
                        control,
                    )?;
                }
                // Section 5.2 also permits a final scan without an EOI.
                // The exact output length and ZIP integrity checks still apply.
                if input.is_finished() {
                    break;
                }
            }
        }
    }
    if !input.is_finished() {
        return Err(format_error("WinZip JPEG stream has trailing input"));
    }
    let actual = usize_to_u64(
        output.len(),
        "WinZip JPEG output size is not representable as u64",
    )?;
    if actual != expected {
        return Err(format_error(
            "WinZip JPEG output size differs from its declaration",
        ));
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_metadata_after_eoi_and_missing_end_marker() {
        let fixture = include_bytes!("../../tests/fixtures/winzip21-96.zipx");
        let packed = &fixture[59..59 + 3155];
        let ctx = Ctx::default();
        let valid = open(packed, 7823, &ctx).unwrap().into_inner();
        let scans = &packed[..packed.len() - 6];
        let without_eoi = open(scans, 7821, &ctx).unwrap().into_inner();
        assert_eq!(without_eoi, valid[..7821]);
        assert!(open(scans, 7823, &ctx).is_err());
        let mut with_tail = scans.to_vec();
        with_tail.extend_from_slice(b"\x06\x00\x00\x00\xff\xd9tail");
        let restored = open(&with_tail[..], 7827, &ctx).unwrap().into_inner();
        assert_eq!(restored[..7823], valid);
        assert_eq!(&restored[7823..], b"tail");
    }
}
