//! bzip2, packing and unpacking on several threads.
//!
//! # Format
//!
//! There is no official specification; the facts are those of the
//! [reference implementation](https://sourceware.org/bzip2/). Everything is a string
//! of bits, the most significant one of a byte first:
//!
//! | bits | |
//! |---|---|
//! | 32 | `BZh` and a digit from 1 to 9, the block size in units of 100,000 |
//! | ... | blocks |
//! | 48 | `17 72 45 38 50 90`, the end of the stream |
//! | 32 | checksum of the checksums of all blocks |
//! | 0-7 | zeros up to the next whole byte |
//!
//! A file may consist of several such streams. Every block stands on its own:
//!
//! | bits | |
//! |---|---|
//! | 48 | `31 41 59 26 53 59`, the start of a block |
//! | 32 | CRC-32 of the unpacked block, most significant bit first |
//! | 1 | whether the block was "randomised", as version 0.9.0 did |
//! | 24 | row of the sorted matrix that holds the original text |
//! | 16 + n × 16 | which byte values occur, in groups of 16 |
//! | 3, 15 | number of Huffman tables and of selectors |
//! | ... | selectors: the table for each group of 50 symbols, as unary numbers after a move-to-front transform |
//! | ... | Huffman code lengths, each as the difference to the one before |
//! | ... | the symbols |
//!
//! The symbols came about in four steps. Runs of four or more equal bytes are cut
//! to four and a byte with the number of further ones. All rotations of the result
//! are sorted, which leaves the last column of the matrix, the Burrows-Wheeler
//! transform. Then follow a move-to-front transform and a second run-length coding,
//! in which the symbols 0 and 1 are the digits of the length of a run of zeros.
//!
//! # Threads
//!
//! Blocks begin at any bit, and nothing says where. But 48 bits do not appear by
//! chance, so [`Decoder`] searches for the marks and has every block unpacked by
//! itself. If one of them was part of the data after all, the block before does not
//! end there and is unpacked again together with what follows.
//!
//! [`Encoder`] cuts the input exactly where the program `bzip2` begins a new block,
//! compresses the pieces independently, and joins the bits. The result is the one that
//! `bzip2` gives, whatever the number of threads.

mod block;
mod decode;
mod encode;

pub use decode::Decoder;
pub use encode::Encoder;

/// Marks the beginning of a block.
const BLOCK_MAGIC: u64 = 0x3141_5926_5359;
/// Takes its place behind the last block.
const END_MAGIC: u64 = 0x1772_4538_5090;
const MAGIC_BITS: u64 = 48;

/// Bytes per block and level.
const LEVEL_SIZE: usize = 100_000;

/// The checksum of a stream after another block.
fn combine(stream: u32, block: u32) -> u32 {
    stream.rotate_left(1) ^ block
}

/// CRC-32 with the most significant bit first. `crc32fast` computes the mirrored
/// one, so everything is turned around on the way in and out.
struct Checksum(crc32fast::Hasher);

impl Checksum {
    fn of(data: &[u8]) -> u32 {
        let mut checksum = Checksum(crc32fast::Hasher::new());
        let mut mirrored = [0; 4096];
        for part in data.chunks(mirrored.len()) {
            let mirrored = &mut mirrored[..part.len()];
            for (to, from) in mirrored.iter_mut().zip(part) {
                *to = from.reverse_bits();
            }
            checksum.0.update(mirrored);
        }
        checksum.0.finalize().reverse_bits()
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use babydeer_core::{Error, ErrorCode};

    use super::*;
    use crate::test_support::unhex;

    fn noise(len: usize) -> Vec<u8> {
        let mut state = 1u32;
        std::iter::repeat_with(|| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (state >> 16) as u8
        })
        .take(len)
        .collect()
    }

    /// Text, runs of every length up to 700, noise and a lot of zeros.
    fn mixture() -> Vec<u8> {
        let mut data = noise(120_000);
        for byte in &mut data {
            *byte = b"etaoin shrdlu\n"[usize::from(*byte) % 14];
        }
        for len in 1..=700 {
            data.resize(data.len() + len, (len % 251) as u8);
        }
        data.extend(noise(150_000));
        data.resize(data.len() + 6_000_000, 0);
        data
    }

    fn encode(data: &[u8], level: u8, threads: usize) -> Vec<u8> {
        let mut encoder = Encoder::new(Vec::new(), level, threads);
        for part in data.chunks(7001) {
            encoder.write_all(part).unwrap();
        }
        encoder.finish().unwrap()
    }

    fn decode(data: &[u8], threads: usize) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        Decoder::new(data, threads).read_to_end(&mut out)?;
        Ok(out)
    }

    #[test]
    fn checksum_of_the_usual_test_string() {
        // CRC-32/BZIP2 in the catalogue of parametrised CRC algorithms.
        assert_eq!(Checksum::of(b"123456789"), 0xfc89_1918);
        assert_eq!(Checksum::of(b""), 0);
    }

    /// Lengths and checksums are those of the output of `bzip2` 1.0.8.
    #[test]
    fn the_result_is_that_of_the_program() {
        let data = mixture();
        for (level, len, crc) in [(1, 216_008, 0x0e27_631c), (9, 216_476, 0x02a3_70e8)] {
            for threads in [1, 3] {
                let packed = encode(&data, level, threads);
                assert_eq!(packed.len(), len, "level {level}, {threads} threads");
                assert_eq!(crc32fast::hash(&packed), crc);
                assert!(decode(&packed, threads).unwrap() == data);
            }
        }
        let run = "425a68393141592653594bad946c000002c100c00020000008200020aa6d41\
                   98c5478bb9229c284825d6ca3600";
        assert_eq!(encode(&[b'a'; 259], 9, 2), unhex(run));
        assert_eq!(encode(b"", 9, 2), unhex("425a683917724538509000000000"));
    }

    /// The first block is randomised and has the marks of a block and of the end among
    /// its symbols. The program `bzip2` unpacks this file, too.
    const TRICKY: &str = "425a6831314159265359e57ec54880015e7fffffffffffffffffffff\
        fffffffffffffffffffffffffffffffffffffffffffffe200024000000000000000000000000\
        0000000000000000000000000000000000000000200000000000000000000000000000000000\
        0000000000000000000000000000000404000400040004c50564994d64245dc914e142413404\
        0400000404040004787f23fcc50564994d669e805b5c000007ffffffffffffffffffffffffff\
        fffffffffffffffffffffffffffffffffffffffff88000900000000000000000000000000000\
        0000000000000000000000000000000000008000000000000000000000000000000000000000\
        00000000000000000000000000a141e00050607ff1772453850906d5d9c460";

    #[test]
    fn data_can_come_in_any_portions() {
        let data = mixture();
        let expected = encode(&data, 1, 1);
        // With single bytes, every block begins together with a portion.
        for len in [1, 2, 512] {
            let mut encoder = Encoder::new(Vec::new(), 1, 1);
            for part in data.chunks(len) {
                encoder.write_all(part).unwrap();
            }
            assert!(encoder.finish().unwrap() == expected, "{len} bytes");
        }
    }

    #[test]
    fn marks_within_a_block_and_old_randomised_blocks() {
        let packed = unhex(TRICKY);
        for threads in [1, 4] {
            let data = decode(&packed, threads).unwrap();
            assert_eq!(data.len(), 19_134);
            assert_eq!(crc32fast::hash(&data), 0x9fd5_8ee0);
        }
    }

    #[test]
    fn streams_follow_each_other() {
        let mut packed = encode(b"first ", 1, 1);
        packed.extend(encode(b"", 5, 1));
        packed.extend(encode(b"second", 9, 1));
        for threads in [1, 3] {
            assert_eq!(decode(&packed, threads).unwrap(), b"first second");
        }
        // Whatever comes behind them does not matter.
        packed.extend([0; 100]);
        assert_eq!(decode(&packed, 2).unwrap(), b"first second");
    }

    #[test]
    fn damage_is_classified() {
        let data = &mixture()[..300_000];
        let packed = encode(data, 1, 1);
        for threads in [1, 3] {
            let code = |data: &[u8]| decode(data, threads).unwrap_err().code();
            for cut in [0, 3, 4, 9, packed.len() / 2, packed.len() - 1] {
                assert_eq!(code(&packed[..cut]), ErrorCode::Truncated, "cut at {cut}");
            }
            assert_eq!(code(b"something else"), ErrorCode::Corrupt);
            let mut bad = packed.clone();
            bad[10] ^= 1;
            assert_eq!(code(&bad), ErrorCode::ChecksumMismatch);
            let mut bad = packed.clone();
            let end = bad.len() - 2;
            bad[end] ^= 0x10;
            assert_eq!(code(&bad), ErrorCode::ChecksumMismatch);
        }
    }

    #[test]
    fn data_that_ends_too_early_is_not_called_damaged() {
        // What follows the end decides which symbols are made up there, so there have
        // to be many different ends.
        for len in [40, 700, 5000] {
            let packed = encode(&noise(len), 9, 1);
            for end in 4..packed.len() {
                let error = decode(&packed[..end], 1).unwrap_err();
                assert_eq!(error.code(), ErrorCode::Truncated, "{end}: {error}");
            }
        }
    }

    #[test]
    fn damaged_blocks_can_be_left_out() {
        let data = &mixture()[..300_000];
        let packed = encode(data, 1, 1);
        // What comes before the error, and what behind.
        let salvage = |at: usize, threads: usize| {
            let mut bad = packed.clone();
            bad[at] ^= 0x55;
            let mut decoder = Decoder::new(&bad[..], threads).lenient(true);
            let (mut before, mut behind) = (Vec::new(), Vec::new());
            let error = decoder.read_to_end(&mut before).unwrap_err();
            assert!(matches!(
                Error::from(error).code(),
                ErrorCode::Corrupt | ErrorCode::ChecksumMismatch
            ));
            decoder.read_to_end(&mut behind).unwrap();
            assert!(before.len() + behind.len() > 90_000);
            (before, behind)
        };
        for threads in [1, 3] {
            // The text takes up nearly everything, so the middle is in the first block.
            let (before, behind) = salvage(packed.len() / 2, threads);
            assert!(before.is_empty() && data.ends_with(&behind));
            let (before, behind) = salvage(packed.len() - 40, threads);
            assert!(behind.is_empty() && data.starts_with(&before));
        }
    }

    #[test]
    fn any_damage_is_survived() {
        let packed = encode(&mixture()[..120_000], 1, 1);
        let tricky = unhex(TRICKY);
        let mut places = noise(4 * 600).into_iter().map(usize::from);
        let mut next = || places.next().unwrap_or(0);
        for i in 0..600 {
            let mut data = if i % 3 == 0 {
                packed.clone()
            } else {
                tricky.clone()
            };
            let at = (next() << 8 | next()) % data.len().min(1 + i);
            data[at] ^= next() as u8;
            if i % 5 == 0 {
                data.truncate(next() * 8);
            }
            let mut out = Vec::new();
            let mut decoder = Decoder::new(&data[..], 1 + i % 2).lenient(i % 4 == 0);
            while decoder.read_to_end(&mut out).is_err() && i % 4 == 0 {}
        }
    }
}
