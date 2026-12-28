//! zisofs, files that Linux unpacks while they are read.
//!
//! `mkisofs -z` and `mkzftree` compress the blocks of a file separately, so that any of
//! them can be found quickly. All numbers are little-endian.
//!
//! | | version 1 | version 2 |
//! |---|---|---|
//! | signature | `37 E4 53 96 C9 DB D6 07` | `EF 22 55 A1 BC 1B 95 A0` |
//! | 8 | u32 size of the file | u8 0 |
//! | 9 | | u8 length of the header in units of four bytes |
//! | 10 | | u8 method: 1 zlib, 2 XZ, 3 LZ4, 4 Zstandard, 5 bzip2 |
//! | 11 | | u8 logarithm of the length of a block |
//! | 12 | u8 length of the header in units of four bytes | u64 size of the file |
//! | 13 | u8 logarithm of the length of a block | |
//!
//! The header is followed by the place of every block and that of the end, as u32 or, in
//! version 2, as u64. A block without any bytes is full of zeros.

use std::{io::Read, sync::Arc};

use babydeer_core::{
    Error, Result,
    mapped::Blocks,
    source::{SharedSource, SourceExt},
};
use flate2::read::ZlibDecoder;

use crate::fields::Fields;

/// The content of a compressed file of which the unpacked size is known.
pub(super) fn unpacked(packed: SharedSource, size: u64) -> Result<SharedSource> {
    let head = packed.read_up_to_at(0, 24)?;
    let (header_len, log, stated_size, pointer_len) = match head.part(0, 8) {
        [0x37, 0xe4, 0x53, 0x96, 0xc9, 0xdb, 0xd6, 0x07] => {
            (head.byte(12), head.byte(13), head.u32_le(8).into(), 4)
        }
        [0xef, 0x22, 0x55, 0xa1, 0xbc, 0x1b, 0x95, 0xa0] => {
            let method = match head.byte(10) {
                1 => None,
                2 => Some("XZ"),
                3 => Some("LZ4"),
                4 => Some("Zstandard"),
                5 => Some("bzip2"),
                _ => Some("an unknown method"),
            };
            if let Some(method) = method {
                let message = format!("zisofs with {method} is not supported");
                return Err(Error::unsupported_method(message));
            }
            (head.byte(9), head.byte(11), head.u64_le(12), 8)
        }
        _ => return Err(Error::corrupt("a compressed file has no header")),
    };
    if !(12..=20).contains(&log) || stated_size != size {
        return Err(Error::corrupt("the header of a compressed file is damaged"));
    }
    let block_len = 1usize << log;
    let table = u64::from(header_len) * 4;
    let decode = move |index: usize| {
        let place = table + index as u64 * pointer_len;
        let pointers = packed.read_vec_at(place, 2 * pointer_len as usize)?;
        let pointer = |at: usize| match pointer_len {
            4 => u64::from(pointers.u32_le(at * 4)),
            _ => pointers.u64_le(at * 8),
        };
        let (start, end) = (pointer(0), pointer(1));
        let len = (size - index as u64 * block_len as u64).min(block_len as u64) as usize;
        if start == end {
            return Ok(vec![0; len]);
        }
        let broken = || Error::corrupt("the data of a compressed file is damaged");
        // Data that does not shrink grows by a few bytes only.
        let packed_len = end
            .checked_sub(start)
            .filter(|&len| len <= 2 * block_len as u64)
            .ok_or_else(broken)?;
        let block = packed.read_vec_at(start, packed_len as usize)?;
        let mut content = Vec::with_capacity(len);
        ZlibDecoder::new(&block[..])
            .take(len as u64)
            .read_to_end(&mut content)
            .map_err(|e| broken().with_source(e))?;
        Ok(content)
    };
    Ok(Arc::new(Blocks::new(size, block_len, decode)))
}
