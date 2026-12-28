//! LZBITMAP, used by the file system compression of Apple's newer systems.
//!
//! Apple has not published the format. This is a port of
//! [libzbitmap](https://github.com/eafer/libzbitmap) by Ernesto A. Fernández,
//! Corellium LLC (MIT), by way of the Rust version in
//! [zbitmap](https://crates.io/crates/zbitmap) by Valentino Grande (MIT).
//!
//! A stream is the magic `ZBM` 09 followed by chunks:
//!
//! ```text
//!  0 u24  length of the chunk with this header
//!  3 u24  length of its data, at most 32 KiB; 0 in the last chunk of the stream
//!  6      the data itself, if the lengths differ by 6; otherwise
//!  6 u24  where in the chunk the distances begin
//!  9 u24  where the additional bitmaps begin
//! 12 u24  where the instructions begin
//! 15      literals
//! ..      the last 17 bytes: 12 frequent bitmaps in 10 bits each, lowest bit first
//! ```
//!
//! A bitmap describes the next 8 bytes of output, starting with its lowest bit: 1
//! takes a literal, 0 repeats the byte one distance before. The two bits next to it
//! tell how many bytes of a new distance to read (0 to 2, low byte first); the
//! distance is 8 at the start of a chunk.
//!
//! Instructions are half bytes, the low half first. 3 to 14 select a frequent bitmap,
//! 0 to 2 the next additional bitmap together with that many distance bytes. A 15
//! behind it means repetition: 4 times plus the sum of the half bytes that follow, up
//! to and including the first which is not 15.

use babydeer_core::{Error, Result};

use crate::output::{Output, truncated};

const MAGIC: &[u8; 4] = b"ZBM\x09";
const MAX_CHUNK_DATA: usize = 0x8000;
const PLAIN_HEADER_LEN: usize = 6;
const PACKED_HEADER_LEN: usize = 15;

/// Unpack a complete stream of at most `max_len` bytes. Whatever follows its end is
/// ignored: the file system leaves old data there.
pub fn decompress(input: &[u8], max_len: usize) -> Result<Vec<u8>> {
    let mut rest = input.strip_prefix(MAGIC).ok_or_else(damaged)?;
    let mut out = Output::new(max_len);
    loop {
        let len = u24_at(rest, 0)?;
        let data_len = u24_at(rest, 3)?;
        if len < PLAIN_HEADER_LEN || data_len > MAX_CHUNK_DATA {
            return Err(damaged());
        }
        let (chunk, tail) = rest.split_at_checked(len).ok_or_else(truncated)?;
        if data_len == 0 {
            return Ok(out.finish());
        }
        if len == data_len + PLAIN_HEADER_LEN {
            out.literals(&chunk[PLAIN_HEADER_LEN..], data_len)?;
        } else {
            unpack(chunk, data_len, &mut out)?;
        }
        rest = tail;
    }
}

fn unpack(chunk: &[u8], data_len: usize, out: &mut Output) -> Result<()> {
    let area = |at| chunk.get(u24_at(chunk, at)?..).ok_or_else(damaged);
    let mut distances = area(6)?;
    let mut additional = area(9)?;
    let mut instructions = HalfBytes {
        bytes: area(12)?,
        low_is_used: false,
    };
    let mut literals = chunk.get(PACKED_HEADER_LEN..).ok_or_else(truncated)?;
    let frequent = chunk.last_chunk::<17>().ok_or_else(truncated)?;
    let frequent = frequent
        .first_chunk()
        .map_or(0, |b| u128::from_le_bytes(*b));

    let end = out.len() + data_len;
    let mut distance = 8;
    while out.len() < end {
        let instruction = instructions.next()?;
        let mut repeat = 1;
        // The last 8 bytes are never followed by a repetition.
        if end - out.len() > 8 && instructions.peek()? == 15 {
            instructions.next()?;
            repeat = 4;
            loop {
                let more = instructions.next()?;
                repeat += usize::from(more);
                if more != 15 {
                    break;
                }
            }
        }
        for _ in 0..repeat {
            if out.len() == end {
                break;
            }
            let (bitmap, distance_len) = match instruction {
                0..=2 => (split_first(&mut additional)?, instruction),
                3..=14 => {
                    let packed = frequent >> (10 * (instruction - 3));
                    (packed as u8, (packed >> 8) as u8 & 3)
                }
                _ => return Err(damaged()),
            };
            distance = match distance_len {
                0 => distance,
                1 => usize::from(split_first(&mut distances)?),
                2 => {
                    let low = split_first(&mut distances)?;
                    usize::from(u16::from_le_bytes([low, split_first(&mut distances)?]))
                }
                _ => return Err(damaged()),
            };
            literals = out.mix(bitmap, literals, distance, end - out.len())?;
        }
    }
    Ok(())
}

struct HalfBytes<'a> {
    bytes: &'a [u8],
    low_is_used: bool,
}

impl HalfBytes<'_> {
    fn peek(&self) -> Result<u8> {
        let byte = *self.bytes.first().ok_or_else(truncated)?;
        Ok(if self.low_is_used {
            byte >> 4
        } else {
            byte & 15
        })
    }

    fn next(&mut self) -> Result<u8> {
        let value = self.peek()?;
        if self.low_is_used {
            self.bytes = &self.bytes[1..];
        }
        self.low_is_used = !self.low_is_used;
        Ok(value)
    }
}

fn split_first(area: &mut &[u8]) -> Result<u8> {
    let (&first, rest) = area.split_first().ok_or_else(truncated)?;
    *area = rest;
    Ok(first)
}

fn u24_at(data: &[u8], at: usize) -> Result<usize> {
    match data.get(at..).and_then(|d| d.first_chunk()) {
        Some(&[a, b, c]) => Ok(u32::from_le_bytes([a, b, c, 0]) as usize),
        None => Err(truncated()),
    }
}

fn damaged() -> Error {
    Error::corrupt("LZBITMAP data is damaged")
}

#[cfg(test)]
mod tests {
    use babydeer_core::ErrorCode;

    use super::*;

    /// A test file of libzbitmap, see the README next to it.
    const PACKED: &[u8] = include_bytes!("../tests/fixtures/libzbitmap-004.zbm");

    #[test]
    fn a_stream_of_apple() {
        let plain = decompress(PACKED, 1000).unwrap();
        assert_eq!((plain.len(), crc32fast::hash(&plain)), (159, 0x6ba6_6310));
        // The file system does not tell how long the compressed data is.
        let padded = [PACKED, b"left over from before"].concat();
        assert_eq!(decompress(&padded, 159).unwrap(), plain);
    }

    #[test]
    fn a_chunk_without_compression() {
        let stream = b"ZBM\x09\x0b\x00\x00\x05\x00\x00hello\x06\x00\x00\x00\x00\x00";
        assert_eq!(decompress(stream, 5).unwrap(), b"hello");
        assert_eq!(
            decompress(stream, 4).unwrap_err().code(),
            ErrorCode::Corrupt
        );
    }

    #[test]
    fn damaged_streams_are_refused() {
        for len in 0..PACKED.len() {
            assert!(decompress(&PACKED[..len], 1000).is_err(), "{len} bytes");
        }
        assert!(decompress(PACKED, 158).is_err());
        for at in 0..PACKED.len() * 8 {
            let mut damaged = PACKED.to_vec();
            damaged[at / 8] ^= 1 << (at % 8);
            if let Ok(plain) = decompress(&damaged, 1000) {
                assert!(plain.len() <= 1000);
            }
        }
    }
}
