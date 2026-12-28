//! The methods of LArc, the first archiver of this family: `-lzs-` and `-lz5-`.
//!
//! Both are plain LZSS. Unlike all later methods they refer to repetitions by
//! their absolute position in a ring buffer.
//!
//! `-lzs-` is a bit stream with a ring of 2 KiB, filled with blanks at first and
//! written from position 2048 - 17 on: a one bit and a byte, or a zero bit, the
//! position (11 bits) and the length - 2 (4 bits).
//!
//! `-lz5-` consists of bytes. The bits of a flag byte, lowest first, tell what the
//! next eight items are: a byte (1), or two bytes with the position in the ring of
//! 4 KiB (8 low bits, then 4 high bits) and the length - 3 (4 bits). The ring is
//! filled with a pattern at first and written from position 4096 - 18 on.

use std::io::{self, Read};

use super::{bits::BitReader, truncated, window::Window};

const LZS_RING: usize = 2048;
const LZS_START: usize = LZS_RING - 17;
const LZ5_RING: usize = 4096;
const LZ5_START: usize = LZ5_RING - 18;

/// The distance to `position` in a ring of the given size.
fn distance(window: &Window, start: usize, position: usize, ring: usize) -> usize {
    let current = start as u64 + window.produced();
    let distance = (current as usize).wrapping_sub(position) % ring;
    // The byte that is about to be overwritten is the oldest one.
    if distance == 0 { ring } else { distance }
}

pub(super) fn lzs_history() -> Vec<u8> {
    vec![b' '; LZS_RING]
}

pub(super) fn run_lzs<R: Read>(input: &mut BitReader<R>, window: &mut Window) -> io::Result<()> {
    while !window.is_full() {
        input.refill()?;
        if input.take(1) != 0 {
            let byte = input.take(8) as u8;
            if input.is_exhausted() {
                return Err(truncated());
            }
            window.push(byte);
        } else {
            let position = input.take(11) as usize;
            let len = input.take(4) as usize + 2;
            if input.is_exhausted() {
                return Err(truncated());
            }
            window.copy(distance(window, LZS_START, position, LZS_RING), len);
        }
    }
    Ok(())
}

/// The initial content of the ring, starting with the oldest byte.
pub(super) fn lz5_history() -> Vec<u8> {
    let mut ring = Vec::with_capacity(LZ5_RING);
    for byte in 0..=255u8 {
        ring.extend([byte; 13]);
    }
    ring.extend(0..=255u8);
    ring.extend((0..=255u8).rev());
    ring.extend([0; 128]);
    ring.extend([b' '; 110]);
    // LArc has blanks here and LHarc zeros. Whoever wrote the archive, these are
    // the first bytes to be overwritten.
    ring.extend([0; 18]);
    ring.rotate_left(LZ5_START);
    ring
}

/// `-lz5-`
pub(super) struct Lz5 {
    /// The rest of the flag byte under a marker bit.
    flags: u32,
}

impl Lz5 {
    pub fn new() -> Self {
        Lz5 { flags: 1 }
    }

    pub fn run<R: Read>(
        &mut self,
        input: &mut BitReader<R>,
        window: &mut Window,
    ) -> io::Result<()> {
        while !window.is_full() {
            input.refill()?;
            if self.flags == 1 {
                self.flags = input.take(8) | 1 << 8;
            }
            let is_byte = self.flags & 1 != 0;
            self.flags >>= 1;
            let first = input.take(8);
            if is_byte {
                if input.is_exhausted() {
                    return Err(truncated());
                }
                window.push(first as u8);
                continue;
            }
            let second = input.take(8);
            if input.is_exhausted() {
                return Err(truncated());
            }
            let position = (first | (second & 0xf0) << 4) as usize;
            let len = (second & 0x0f) as usize + 3;
            window.copy(distance(window, LZ5_START, position, LZ5_RING), len);
        }
        Ok(())
    }
}
