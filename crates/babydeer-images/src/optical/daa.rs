//! DAA, compressed images of PowerISO.
//!
//! There is no official description. The layout is known from the work of Luigi Auriemma
//! and of the CDEmu project, of which no code was used; the checksums were found by
//! comparing images that PowerISO 1.6 for Linux had made with what they were made from.
//! Numbers are little-endian:
//!
//! | Header | |
//! |---|---|
//! | 0 | `DAA` and zeros up to 16 bytes |
//! | 16 u32 | place of the table of blocks |
//! | 20 u32 | version: 0x100, or 0x110 for larger blocks |
//! | 24 u32 | place of the data, in version 0x110 only its lower 24 bits |
//! | 36 u32 | length of a block; in version 0x110 its lower 12 bits count units of 16 KiB, and the others are flags |
//! | 40 u64, 48 u64 | size of the image and of all volumes |
//! | 61 u8 | how many bits the table has for the kind of a block, 3 bits, and for its length minus 10, 5 bits; 0 for just as many as are needed |
//! | 62 u8 | 1 if blocks with LZMA went through the filter for x86 programs |
//! | 63 | properties of LZMA, 5 bytes |
//! | 72 u32 | CRC-32 of what precedes |
//!
//! Between the header and the table are descriptions, each with its kind and its length as
//! u32: 2 has the number of volumes (8 u32) and their sizes (from 16 on, 5 bytes each), 3
//! belongs to an encrypted image.
//!
//! In version 0x100 the table has 3 bytes for the length of each block, the highest one
//! first and the lowest one next, and all blocks are deflated. In version 0x110 it is a
//! stream of bits, beginning with the lowest one of each byte: the length minus 5, then the
//! kind, 0 for LZMA and 1 for Deflate. A block that is as long as its content is stored as
//! it is. Every block ends with the CRC-32 of its packed form.
//!
//! Later volumes begin with `DAA VOL`, the place where the data goes on (16 u32), the
//! CRC-32 of the first 36 bytes, and a description with their number (52 u32), counted from
//! 0.

use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};

use babydeer_core::{
    Ctx, Error, ErrorCode, Result,
    format::Input,
    mapped::{Blocks, Extents, Piece},
    source::{ConcatSource, SharedSource, SourceExt},
};
use flate2::bufread::DeflateDecoder;
use lzma_rust2::{LzmaReader, filter::bcj::BcjReader};

use super::volumes::Names;
use crate::fields::Fields;

const MAGIC: &[u8] = b"DAA\0\0\0\0\0\0\0\0\0\0\0\0\0";
const LATER_MAGIC: &[u8] = b"DAA VOL\0\0\0\0\0\0\0\0\0";
const HEADER_LEN: usize = 76;
/// The header of a later volume with the description that has its number.
const LATER_HEADER_LEN: usize = 100;
/// Far more than the list of 99 volumes, a password and a comment need.
const MAX_DESCRIPTIONS: u32 = 1 << 20;
/// The bits of a position in version 0x110. The others are used for something else.
const POSITION: u32 = 0xff_ffff;

const NAMES: Names = Names {
    extension: "daa",
    letter: 'd',
    second: 0,
};

#[derive(Clone, Copy)]
enum Kind {
    Stored,
    Deflate,
    Lzma,
}

pub(super) fn is_daa(head: &[u8]) -> bool {
    head.starts_with(MAGIC) || head.starts_with(LATER_MAGIC)
}

/// The volume to open instead of a later one.
pub(super) fn first_volume(path: &Path) -> Option<PathBuf> {
    let mut head = [0; LATER_MAGIC.len()];
    let mut file = std::fs::File::open(path).ok()?;
    file.read_exact(&mut head).ok()?;
    (head == LATER_MAGIC).then(|| NAMES.first(path))?
}

fn damaged() -> Error {
    Error::corrupt("the header of the DAA image is damaged")
}

/// Whether the data ends with its checksum.
fn is_intact(data: &[u8]) -> bool {
    let data = data.split_last_chunk();
    data.is_some_and(|(data, checksum)| crc32fast::hash(data).to_le_bytes() == *checksum)
}

/// The sizes of the volumes, if there are several.
fn volume_sizes(mut descriptions: &[u8]) -> Result<Option<Vec<u64>>> {
    let mut sizes = None;
    while !descriptions.is_empty() {
        let len = descriptions.u32_le(4) as usize;
        let description = descriptions.split_off(..len).filter(|_| len >= 8);
        let description = description.ok_or_else(damaged)?;
        match description.u32_le(0) {
            2 => {
                let count = description.u32_le(8) as usize;
                if count == 0 || count > len {
                    return Err(damaged());
                }
                let size = |index| {
                    let [a, b, c, d, e] = description.array(16 + 5 * index);
                    u64::from_le_bytes([a, b, c, d, e, 0, 0, 0])
                };
                sizes = Some((0..count).map(size).collect());
            }
            3 => {
                let error = "encrypted DAA images are not supported";
                return Err(Error::unsupported_method(error));
            }
            _ => {}
        }
    }
    Ok(sizes)
}

/// The image in the file, and the names of all volumes.
pub(super) fn open(input: &Input, ctx: &Ctx) -> Result<(SharedSource, Vec<PathBuf>)> {
    let head = input.source.read_vec_at(0, HEADER_LEN)?;
    if head.starts_with(LATER_MAGIC) {
        let error = "this is not the first volume of the DAA image";
        return Err(Error::new(ErrorCode::MissingVolume, error));
    }
    if !is_intact(&head) {
        return Err(damaged());
    }
    let (table_at, size) = (head.u32_le(16), head.u64_le(40));
    // Whether the image is encrypted counts more than anything that is wrong with it.
    let descriptions_len = table_at.checked_sub(HEADER_LEN as u32);
    let descriptions_len = descriptions_len.filter(|&len| len <= MAX_DESCRIPTIONS);
    let descriptions_len = descriptions_len.ok_or_else(damaged)? as usize;
    let descriptions = input
        .source
        .read_vec_at(HEADER_LEN as u64, descriptions_len)?;
    let sizes = volume_sizes(&descriptions)?;
    let sizes = sizes.unwrap_or_else(|| vec![input.source.size()]);
    let (mut data_at, mut block_len) = (head.u32_le(24), head.u32_le(36));
    // The bits that the table has for the length and the kind of a block.
    let widths = match head.u32_le(20) {
        0x100 => None,
        0x110 => {
            /// The table is compressed or disguised, in ways that differ.
            const OTHER_TABLES: u32 = 0x4000 | 0x2_0000 | 3 << 23 | 1 << 27;
            if block_len & OTHER_TABLES != 0 {
                let error = "this kind of DAA image is not supported";
                return Err(Error::unsupported_method(error));
            }
            data_at &= POSITION;
            block_len = (block_len & 0xfff) << 14;
            let kind = u32::from(head.byte(61) & 7);
            let len = match head.byte(61) >> 3 {
                0 => (0..u32::BITS).find(|len| block_len >> len <= kind),
                len => Some(u32::from(len) + 10),
            };
            Some((len.ok_or_else(damaged)?, kind))
        }
        _ => {
            let error = "this version of the DAA format is not supported";
            return Err(Error::unsupported_method(error));
        }
    };
    if size == 0 || block_len == 0 {
        return Err(damaged());
    }
    let block_len = u64::from(block_len);
    let count = size.div_ceil(block_len);
    let row_len = widths.map_or(24, |(len, kind)| len + kind);
    let table_len = count.saturating_mul(row_len.into()).div_ceil(8);
    if table_len > u64::from(data_at.saturating_sub(table_at)) {
        return Err(damaged());
    }
    // The list of blocks, and three times a block: packed, unpacked and as LZMA needs it.
    let list_len = (count + 1) * size_of::<(u64, Kind)>() as u64;
    ctx.limits()
        .check_decoder_memory(list_len + 3 * block_len)?;

    let table = input
        .source
        .read_vec_at(table_at.into(), table_len as usize)?;
    let mut blocks = Vec::with_capacity(count as usize + 1);
    let mut end = 0;
    for index in 0..count as usize {
        let (len, kind) = match widths {
            None => {
                let [high, low, middle] = table.array(3 * index);
                let len = u32::from_le_bytes([low, middle, high, 0]);
                (len.into(), Kind::Deflate)
            }
            Some((len_bits, kind_bits)) => {
                let at = index * row_len as usize;
                let row = table.u64_le(at / 8) >> (at % 8);
                let len = (row & ((1 << len_bits) - 1)) + 5;
                match row >> len_bits & ((1 << kind_bits) - 1) {
                    _ if len >= block_len => (len, Kind::Stored),
                    0 => (len, Kind::Lzma),
                    1 => (len, Kind::Deflate),
                    _ => return Err(damaged()),
                }
            }
        };
        blocks.push((end, kind));
        end = u64::checked_add(end, len).ok_or_else(damaged)?;
    }
    blocks.push((end, Kind::Stored));

    let mut paths: Vec<PathBuf> = input.path.iter().cloned().collect();
    let mut volumes = vec![(Arc::clone(&input.source), data_at)];
    for index in 1..sizes.len() {
        let is_right = |head: &[u8]| {
            let is_right = head.starts_with(LATER_MAGIC) && is_intact(head.part(0, 40));
            is_right && head.u32_le(52) as usize == index
        };
        let (path, file) = NAMES.open(input, index, LATER_HEADER_LEN, is_right)?;
        let data_at = file.read_vec_at(16, 4)?.u32_le(0) & POSITION;
        paths.push(path);
        volumes.push((file, data_at));
    }

    let files = volumes.iter().map(|(file, _)| Arc::clone(file));
    let all: SharedSource = Arc::new(ConcatSource::new(files.collect()));
    let mut pieces = Vec::new();
    let mut start = 0;
    for ((file, data_at), size) in volumes.iter().zip(sizes) {
        let (data_at, found) = (u64::from(*data_at), file.size());
        pieces.push(Piece::Data {
            at: start + data_at,
            len: found.min(size).checked_sub(data_at).ok_or_else(damaged)?,
        });
        // What a volume lacks is said to be outside of all files, where nothing can be read.
        pieces.push(Piece::Data {
            at: all.size(),
            len: size.saturating_sub(found),
        });
        start += found;
    }
    let packed: SharedSource = Arc::new(Extents::new(all, pieces)?);

    let has_filter = head.byte(62) != 0;
    let decode = move |index: usize| {
        let broken = || Error::corrupt("a block of the DAA image is damaged");
        let (Some(&(start, kind)), Some(&(end, _))) = (blocks.get(index), blocks.get(index + 1))
        else {
            return Err(broken());
        };
        let len = (size - index as u64 * block_len).min(block_len) as usize;
        if end - start > 2 * block_len + 1024 {
            return Err(broken());
        }
        let mut data = packed.read_vec_at(start, (end - start) as usize)?;
        let is_intact = is_intact(&data);
        if is_intact {
            data.truncate(data.len() - 4);
        }
        let mut content = Vec::with_capacity(len);
        match kind {
            Kind::Deflate => {
                let mut decoder = DeflateDecoder::new(&data[..]);
                let result = decoder
                    .by_ref()
                    .take(len as u64 + 1)
                    .read_to_end(&mut content);
                result.map_err(|e| broken().with_source(e))?;
                // Whether all programs wrote checksums is not known. A wrong one, however,
                // is still there behind the end.
                if decoder.total_in() != data.len() as u64 {
                    return Err(broken());
                }
            }
            _ if !is_intact => return Err(broken()),
            Kind::Stored => content = data,
            Kind::Lzma => {
                let dictionary = head.u32_le(64).min(block_len as u32).max(4096);
                let properties = head.byte(63);
                let reader =
                    LzmaReader::new_with_props(&data[..], len as u64, properties, dictionary, None);
                let mut reader = reader.map_err(|e| broken().with_source(e))?;
                let result = match has_filter {
                    true => BcjReader::new_x86(reader, 0).read_to_end(&mut content),
                    false => reader.read_to_end(&mut content),
                };
                result.map_err(|e| broken().with_source(e))?;
            }
        }
        match content.len() == len {
            true => Ok(content),
            false => Err(broken()),
        }
    };
    let image = Blocks::new(size, block_len as usize, decode);
    Ok((Arc::new(image), paths))
}
