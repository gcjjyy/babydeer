//! XPRESS with Huffman codes, the fast one of the three methods of WIM images. NTFS uses it
//! for the files of compressed Windows installations.
//!
//! Source: [MS-XCA], sections 2.1 and 2.2
//! (<https://learn.microsoft.com/openspecs/windows_protocols/ms-xca>).
//!
//! Every chunk of up to 64 KiB is independent of the others. It begins with 256 bytes that
//! hold the lengths of the codes for 512 symbols, 4 bits each and the lower half of a byte
//! first. Then there are bits, which come from 16-bit little-endian words, the highest one
//! first:
//!
//! | Symbol | |
//! |---|---|
//! | 0 to 255 | a literal byte |
//! | 256 + 16 *d* + *l* | a match of *l* + 3 bytes |
//!
//! The next *d* bits of a match, with a 1 in front, are the distance. If *l* is 15, the length
//! is longer, and is given by whole bytes among the words: one that is added to *l* or, if
//! it is 255, two with the complete *l*, and if these are 0 as well, four with it. These
//! bytes stand where the decoder of Microsoft happens to be with its reading: it is always one
//! word ahead of the one whose bits are being used.
//!
//! Compressors write the symbol 256 at the end. It would be a match, so what counts is
//! that all of the output is there.

use babydeer_core::{Error, Result};

use crate::{history::repeat, prefix::PrefixCode, words::WordBits};

/// How much a chunk can hold.
pub const MAX_CHUNK_LEN: usize = 64 << 10;

const TABLE_LEN: usize = 256;

fn damaged() -> Error {
    Error::corrupt("the XPRESS data is damaged")
}

fn too_short() -> Error {
    Error::truncated("the XPRESS data ends too early")
}

/// Unpacks chunks.
#[derive(Debug)]
pub struct ChunkDecoder(PrefixCode<2048>);

impl Default for ChunkDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl ChunkDecoder {
    pub fn new() -> Self {
        ChunkDecoder(PrefixCode::new())
    }

    /// Unpack a chunk, which has to fill `out`.
    pub fn unpack(&mut self, input: &[u8], out: &mut [u8]) -> Result<()> {
        if out.len() > MAX_CHUNK_LEN {
            return Err(Error::unsupported_method(
                "XPRESS with chunks of over 64 KiB",
            ));
        }
        let table = input.first_chunk::<TABLE_LEN>().ok_or_else(too_short)?;
        let mut lengths = [0; 2 * TABLE_LEN];
        for (lengths, byte) in lengths.as_chunks_mut().0.iter_mut().zip(table) {
            *lengths = [byte & 15, byte >> 4];
        }
        self.0.set(&lengths).map_err(|_| damaged())?;

        let mut bits = WordBits::new(input);
        bits.seek(TABLE_LEN);
        let mut at = 0;
        while at < out.len() {
            bits.refill();
            let mut symbol = self.symbol(&mut bits)?;
            if symbol < 256 {
                out[at] = symbol as u8;
                at += 1;
                // There are at least 33 bits left, enough for two more codes.
                if at == out.len() {
                    break;
                }
                symbol = self.symbol(&mut bits)?;
                if symbol < 256 {
                    out[at] = symbol as u8;
                    at += 1;
                    continue;
                }
                bits.refill();
            }

            let mut len = symbol % 16;
            if len == 15 {
                len = long_match(&mut bits)?;
                bits.refill();
            }
            len += 3;
            let distance_bits = (symbol - 256) as u32 / 16;
            let distance = (1 << distance_bits) + bits.take(distance_bits) as usize;
            if distance > at || len > out.len() - at {
                return Err(damaged());
            }
            repeat(out, at, distance, len);
            at += len;
        }
        if bits.is_overrun() {
            return Err(too_short());
        }
        Ok(())
    }

    #[inline(always)]
    fn symbol(&self, bits: &mut WordBits<'_>) -> Result<usize> {
        let (symbol, len) = self.0.find(bits.peek()).ok_or_else(damaged)?;
        bits.skip(len);
        Ok(symbol)
    }
}

/// The length less 3 of a match that the symbol has no room for.
fn long_match(bits: &mut WordBits<'_>) -> Result<usize> {
    let [byte] = bits.take_bytes().ok_or_else(too_short)?;
    if byte < 255 {
        return Ok(15 + usize::from(byte));
    }
    // What has been taken from the bits did not move, so this follows directly.
    let mut more = || {
        bits.take_bytes()
            .map(u16::from_le_bytes)
            .ok_or_else(too_short)
    };
    let len = match more()? {
        0 => u32::from(more()?) | u32::from(more()?) << 16,
        len => len.into(),
    };
    // Shorter ones have a symbol. The limit keeps the sum from overflowing.
    if !(15..=MAX_CHUNK_LEN as u32).contains(&len) {
        return Err(damaged());
    }
    Ok(len as usize)
}

#[cfg(test)]
mod tests {
    use babydeer_core::ErrorCode;

    use super::*;
    use crate::test_support::unhex;

    /// A chunk with these bytes in its table, which is mostly empty.
    fn chunk(table: &[(usize, &str)], data: &str) -> Vec<u8> {
        let mut chunk = vec![0; TABLE_LEN];
        for (at, bytes) in table {
            let bytes = unhex(bytes);
            chunk[*at..][..bytes.len()].copy_from_slice(&bytes);
        }
        chunk.extend(unhex(data));
        chunk
    }

    fn unpack(input: &[u8], len: usize) -> Result<Vec<u8>> {
        let mut out = vec![0; len];
        ChunkDecoder::new().unpack(input, &mut out)?;
        Ok(out)
    }

    /// Both examples of the specification, section 3.2.
    fn examples() -> [(Vec<u8>, Vec<u8>); 2] {
        let letters = chunk(
            &[(48, "5055555555555555555555454404"), (128, "04")],
            "d8523ed794115be9195ff9d67cdf8d0400000000",
        );
        let repetition = chunk(&[(48, "3023"), (128, "02"), (143, "20")], "a8dc0000ff2601");
        [
            (letters, (b'a'..=b'z').collect()),
            (repetition, b"abc".repeat(100)),
        ]
    }

    #[test]
    fn examples_of_the_specification() {
        for (packed, plain) in examples() {
            assert_eq!(unpack(&packed, plain.len()).unwrap(), plain);
        }
    }

    #[test]
    fn length_of_four_bytes() {
        let [_, (mut packed, _)] = examples();
        packed.truncate(packed.len() - 2);
        packed.extend([0, 0, 0xfd, 0xff, 0, 0]);
        let plain = unpack(&packed, 65536 + 3);
        assert_eq!(plain.unwrap_err().code(), ErrorCode::UnsupportedMethod);
        let plain = unpack(&packed, 65536).unwrap_err();
        assert_eq!(plain.code(), ErrorCode::Corrupt, "3 letters and 65536 more");
        let last = packed.len() - 4;
        packed[last] = 0xfa;
        assert_eq!(
            unpack(&packed, 65536).unwrap(),
            b"abc".repeat(21846)[..65536]
        );
    }

    #[test]
    fn damage_is_noticed() {
        let [(letters, _), (repetition, plain)] = examples();
        let code = |input: &[u8], len| unpack(input, len).unwrap_err().code();
        assert_eq!(code(&letters[..100], 26), ErrorCode::Truncated);
        assert_eq!(code(&letters[..264], 26), ErrorCode::Truncated);
        assert_eq!(code(&repetition[..261], 300), ErrorCode::Truncated);
        assert_eq!(code(&repetition, plain.len() - 1), ErrorCode::Corrupt);
        // The first symbol is a match, but there is nothing to repeat.
        let mut early = repetition.clone();
        early[257] = 0x80;
        assert_eq!(code(&early, 300), ErrorCode::Corrupt);
        // No symbol has a code.
        assert_eq!(code(&[0; 300], 26), ErrorCode::Corrupt);
        assert_eq!(code(&[0x11; 300], 26), ErrorCode::Corrupt);
    }
}
