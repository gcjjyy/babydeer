//! ISZ, compressed images of UltraISO.
//!
//! Based on the [specification](http://www.ezbsystems.com/isz/iszspec.txt) of EZB Systems.
//! Numbers are little-endian:
//!
//! | Header | |
//! |---|---|
//! | 0 | `IsZ!` |
//! | 4 u8, 5 u8 | length of the header, version 1 |
//! | 6 u32 | number that all volumes have in common |
//! | 10 u16, 12 u32 | length of a sector, number of sectors |
//! | 16 u8 | encryption: 0 none, 1 password only, 2 to 4 AES |
//! | 25 u32, 29 u32 | number of blocks, length of a block |
//! | 33 u8 | length of a block pointer |
//! | 34 u8 | number of the volume, beginning with 0 |
//! | 35 u32 | place of the block pointers; 0 if nothing is compressed |
//! | 39 u32 | place of the list of volumes; 0 if there is only one |
//! | 43 u32 | place of the data |
//! | 48 u32 | in headers of 64 bytes: inverted CRC-32 of the image |
//!
//! The highest two bits of a block pointer tell how the block is stored: as zeros, as it
//! is, with zlib or with bzip2 (without its signature). The others are its length. A
//! volume has 24 bytes in the list: u64 size, u32 number of blocks, u32 first block, u32
//! place of the first block that begins in it, and u32 how many bytes of its last block
//! are in the next volume, in front of that place. Both lists are disguised with an XOR.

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
use flate2::read::ZlibDecoder;

use super::{split, volumes::Names};
use crate::fields::Fields;

pub(super) const MAGIC: &[u8] = b"IsZ!";
const HEADER_LEN: usize = 64;

const NAMES: Names = Names {
    extension: "isz",
    letter: 'i',
    second: 1,
};

fn plain(mut table: Vec<u8>) -> Vec<u8> {
    let key = MAGIC.iter().map(|&b| !b).cycle();
    table
        .iter_mut()
        .zip(key)
        .for_each(|(byte, key)| *byte ^= key);
    table
}

/// The beginning of a plain ISO part can be arbitrary file contents, including
/// the four magic bytes. Check the header size, version and geometry as well.
pub(super) fn is_header(head: &[u8]) -> bool {
    head.starts_with(MAGIC)
        && head.byte(4) >= 47
        && head.byte(5) == 1
        && head.u16_le(10) != 0
        && head.u32_le(12) != 0
}

/// The volume to open instead of a later one.
pub(super) fn first_volume(path: &Path) -> Option<PathBuf> {
    let mut head = [0; HEADER_LEN];
    let mut file = std::fs::File::open(path).ok()?;
    file.read_exact(&mut head).ok()?;
    if !head.starts_with(MAGIC)
        || head[34] == 0
        || split::number(path).is_some() && !is_header(&head)
    {
        return None;
    }
    NAMES.first(path)
}

/// The image in the file, and the names of all volumes.
pub(super) fn open(input: &Input, ctx: &Ctx) -> Result<(SharedSource, Vec<PathBuf>)> {
    const VOLUME: usize = 24;
    const MAX_VOLUMES: usize = 1000;
    let damaged = || Error::corrupt("the header of the ISZ file is damaged");
    let head = input.source.read_up_to_at(0, HEADER_LEN)?;
    if head.byte(16) != 0 {
        return Err(Error::unsupported_method(
            "encrypted ISZ images are not supported",
        ));
    }
    if head.byte(34) != 0 {
        let error = "this is not the first volume of the ISZ image";
        return Err(Error::new(ErrorCode::MissingVolume, error));
    }
    let size = u64::from(head.u16_le(10)) * u64::from(head.u32_le(12));
    let (count, block_len) = (head.u32_le(25), head.u32_le(29));
    let pointer_len = usize::from(head.byte(33));
    let is_valid = size > 0
        && block_len > 0
        && size.div_ceil(block_len.into()) == u64::from(count)
        && (2..=8).contains(&pointer_len);
    if !is_valid {
        return Err(damaged());
    }
    // The pieces of blocks and their packed form.
    ctx.limits()
        .check_decoder_memory(2 * u64::from(block_len))?;

    let mut volumes = Vec::new();
    let mut at = u64::from(head.u32_le(39));
    while at > 0 && volumes.len() < MAX_VOLUMES {
        let volume = plain(input.source.read_vec_at(at, VOLUME)?);
        if volume.u64_le(0) == 0 {
            break;
        }
        at += VOLUME as u64;
        volumes.push(volume);
    }
    let mut paths: Vec<PathBuf> = input.path.iter().cloned().collect();
    let mut files = vec![Arc::clone(&input.source)];
    for index in 1..volumes.len() {
        let is_right = |other: &[u8]| {
            let is_same = other.starts_with(MAGIC) && other.u32_le(6) == head.u32_le(6);
            is_same && usize::from(other.byte(34)) == index & 0xff
        };
        let (path, file) = NAMES.open(input, index, HEADER_LEN, is_right)?;
        paths.push(path);
        files.push(file);
    }
    let starts = |files: &[SharedSource]| {
        let mut start = 0;
        let starts = files.iter().map(|file| {
            start += file.size();
            start - file.size()
        });
        starts.collect::<Vec<u64>>()
    };
    let starts = starts(&files);
    let all: SharedSource = Arc::new(ConcatSource::new(files.clone()));

    let table = u64::from(head.u32_le(35));
    let data = u64::from(head.u32_le(43));
    if table == 0 {
        // Without a table all blocks are stored as they are.
        let piece = Piece::Data {
            at: data,
            len: size,
        };
        return Ok((Arc::new(Extents::new(all, [piece])?), paths));
    }
    let table = plain(
        input
            .source
            .read_vec_at(table, count as usize * pointer_len)?,
    );
    let bits = 8 * pointer_len as u32 - 2;
    let mut blocks: Vec<(u64, u8)> = Vec::with_capacity(count as usize + 1);
    let mut end = 0u64;
    for pointer in table.chunks_exact(pointer_len) {
        let pointer = pointer.u64_le(0);
        let kind = (pointer >> bits) as u8;
        // The length of zeros is that of the block, and nothing is stored.
        let len = if kind == 0 {
            0
        } else {
            pointer & ((1 << bits) - 1)
        };
        blocks.push((end, kind));
        end = end.checked_add(len).ok_or_else(damaged)?;
    }
    blocks.push((end, 0));

    // The data of all blocks in one piece.
    let mut pieces = Vec::new();
    let mut left = end;
    for (index, volume) in volumes.iter().enumerate() {
        let before = index.checked_sub(1).and_then(|index| volumes.get(index));
        // The rest of a block from the volume before.
        let rest = before.map_or(0, |before| u64::from(before.u32_le(20)));
        let start = u64::from(volume.u32_le(16))
            .checked_sub(rest)
            .ok_or_else(damaged)?;
        let len = files[index]
            .size()
            .checked_sub(start)
            .ok_or_else(damaged)?
            .min(left);
        pieces.push(Piece::Data {
            at: starts[index] + start,
            len,
        });
        left -= len;
    }
    if volumes.is_empty() {
        pieces.push(Piece::Data { at: data, len: end });
    }
    let packed: SharedSource = Arc::new(Extents::new(all, pieces)?);

    let decode = move |index: usize| {
        let broken = || Error::corrupt("a block of the ISZ image is damaged");
        let (Some(&(start, kind)), Some(&(end, _))) = (blocks.get(index), blocks.get(index + 1))
        else {
            return Err(broken());
        };
        let len = (size - index as u64 * u64::from(block_len)).min(block_len.into()) as usize;
        if kind == 0 {
            return Ok(vec![0; len]);
        }
        let packed_len = usize::try_from(end - start).map_err(|_| broken())?;
        if packed_len > 2 * block_len as usize + 1024 {
            return Err(broken());
        }
        let mut block = packed.read_vec_at(start, packed_len)?;
        let mut content = Vec::with_capacity(len);
        let result = match kind {
            1 => return Ok(block),
            2 => ZlibDecoder::new(&block[..])
                .take(len as u64)
                .read_to_end(&mut content),
            _ => {
                // Its beginning was changed on purpose.
                block
                    .get_mut(..3)
                    .ok_or_else(broken)?
                    .copy_from_slice(b"BZh");
                let decoder = bzip2::read::BzDecoder::new(&block[..]);
                decoder.take(len as u64).read_to_end(&mut content)
            }
        };
        result.map_err(|e| broken().with_source(e))?;
        if content.len() != len {
            return Err(broken());
        }
        Ok(content)
    };
    Ok((
        Arc::new(Blocks::new(size, block_len as usize, decode)),
        paths,
    ))
}
