//! The compression of RAR 5 and RAR 7.
//!
//! The packed data of a file is a sequence of blocks. Each begins at a byte
//! boundary with a header:
//!
//! | size   | content                                                          |
//! |--------|------------------------------------------------------------------|
//! | 1      | flags: 0x80 new Huffman tables follow, 0x40 last block of the    |
//! |        | file, 0x18 length of the size less one (0 to 2), 0x07 number of  |
//! |        | bits used in the last byte less one                              |
//! | 1      | exclusive or of 0x5a, the flags and the bytes of the size        |
//! | 1 to 3 | number of bytes after the header                                 |
//!
//! **Tables.** The [lengths](super::huffman::read_lengths) of the codes of four
//! alphabets: 306 main symbols, 64 (since RAR 7 optionally 80) distance slots, 16
//! values for the lowest bits of a distance, 44 length slots.
//!
//! **Main symbols**
//!
//! | symbol     | meaning                                                      |
//! |------------|--------------------------------------------------------------|
//! | 0 to 255   | a byte                                                       |
//! | 256        | a filter record                                              |
//! | 257        | repeat with the last length and distance                     |
//! | 258 to 261 | repeat with one of the last four distances, which becomes    |
//! |            | the most recent one; a length slot follows                   |
//! | 262 to 305 | repeat; length slot `symbol - 262`, a distance slot follows  |
//!
//! A slot `s` for a length means `s + 2` if it is less than 8. Otherwise
//! `n = s / 4 - 1` bits follow and are added to `((4 + s % 4) << n) + 2`.
//!
//! A slot `s` for a distance means `s + 1` if it is less than 4. Otherwise it
//! has `n = s / 2 - 1` lower bits, which are added to `((2 + s % 2) << n) + 1`. If
//! `n` is at least 4, the lowest four of them come last and are Huffman coded.
//! As short repetitions of distant data are not worthwhile, one is added to
//! the length for each of 0x100, 0x2000 and 0x40000 that is less than the
//! distance.
//!
//! **Filter records** consist of the distance from the present end of the output
//! to the region, the length of the region (2 bits for the number of bytes less
//! one, and the bytes, the lowest first) and 3 bits for the kind: 0 differences,
//! followed by 5 bits for the number of channels less one, 1 x86 calls, 2 x86
//! calls and jumps, 3 ARM.
//!
//! Solid files continue with the tables, the distances and the last length of
//! the file before.
//!
//! This is a port of the decoder of rardecode
//! (<https://github.com/nwaples/rardecode>, Copyright (c) 2015 Nicholas Waples,
//! BSD-2-Clause) with facts from libarchive's `archive_read_support_format_rar5.c`
//! (<https://github.com/libarchive/libarchive>, Copyright (c) 2018 Grzegorz
//! Antoniak, BSD-2-Clause). That RAR 7 reads data with 80 distance slots, but not
//! with 64, was tried out with an archive made by hand.

use babydeer_core::{Error, Result};

use super::{
    bits::{BitInput, load, top},
    filters::Filter,
    huffman::{Huffman, invalid_code, read_lengths},
    output::Output,
    window::{self, Window},
};

const MAIN: usize = 306;
const DISTANCES: usize = 64;
const MORE_DISTANCES: usize = 80;
const LOW_DISTANCES: usize = 16;
const LENGTHS: usize = 44;

pub(crate) struct Lz50 {
    main: Huffman<4096>,
    distances: Huffman<1024>,
    low_distances: Huffman<1024>,
    lengths: Huffman<1024>,
    /// Number of distance slots.
    slots: usize,
    /// The last distances, the most recent one first.
    history: [usize; 4],
    last_length: usize,
    /// Number of the first bit after the block.
    block_end: u64,
    is_last_block: bool,
}

/// Why the main loop was left.
enum Stop {
    /// More input or more room for output is needed.
    Pause,
    Filter,
    InvalidCode,
}

impl Lz50 {
    pub fn new() -> Box<Self> {
        Box::new(Lz50 {
            main: Huffman::new(),
            distances: Huffman::new(),
            low_distances: Huffman::new(),
            lengths: Huffman::new(),
            slots: DISTANCES,
            history: [0; 4],
            last_length: 0,
            block_end: 0,
            is_last_block: false,
        })
    }

    /// Begin with another file. `wide` tells that it uses more distance slots.
    pub fn start(&mut self, solid: bool, wide: bool) {
        self.slots = if wide { MORE_DISTANCES } else { DISTANCES };
        self.block_end = 0;
        self.is_last_block = false;
        if !solid {
            self.main.clear();
            self.distances.clear();
            self.low_distances.clear();
            self.lengths.clear();
            self.history = [0; 4];
            self.last_length = 0;
        }
    }

    /// Decode until the position in the window reaches `limit`. Returns whether
    /// the file has ended.
    pub fn run(&mut self, input: &mut BitInput, output: &mut Output, limit: usize) -> Result<bool> {
        while output.window.position() < limit {
            input.fill()?;
            let position = input.total();
            if position > self.block_end {
                return Err(Error::corrupt("a block of the packed data is damaged"));
            }
            if position == self.block_end {
                if self.is_last_block {
                    return Ok(true);
                }
                self.read_header(input)?;
                continue;
            }
            match self.decode(input, &mut output.window, limit) {
                Stop::Pause => {}
                Stop::Filter => read_filter(input, output)?,
                Stop::InvalidCode => {
                    input.check()?;
                    return Err(invalid_code());
                }
            }
        }
        Ok(false)
    }

    fn read_header(&mut self, input: &mut BitInput) -> Result<()> {
        input.align();
        let damaged = || Error::corrupt("the header of a block of packed data is damaged");
        let flags = input.bits(8)?;
        let check = input.bits(8)?;
        let size_len = (flags >> 3 & 3) + 1;
        if size_len > 3 {
            input.check()?;
            return Err(damaged());
        }
        let mut sum = 0x5a ^ flags;
        let mut size = 0;
        for i in 0..size_len {
            let byte = input.bits(8)?;
            sum ^= byte;
            size |= byte << (8 * i);
        }
        input.check()?;
        if sum != check {
            return Err(damaged());
        }
        let bits = match size {
            0 => 0,
            _ => u64::from(size - 1) * 8 + u64::from(flags & 7) + 1,
        };
        self.block_end = input.total() + bits;
        self.is_last_block = flags & 0x40 != 0;
        if flags & 0x80 != 0 {
            self.read_tables(input)?;
        }
        Ok(())
    }

    fn read_tables(&mut self, input: &mut BitInput) -> Result<()> {
        let mut lengths = [0; MAIN + MORE_DISTANCES + LOW_DISTANCES + LENGTHS];
        let lengths = &mut lengths[..MAIN + self.slots + LOW_DISTANCES + LENGTHS];
        read_lengths(input, lengths, false)?;
        let (main, rest) = lengths.split_at(MAIN);
        let (distances, rest) = rest.split_at(self.slots);
        let (low_distances, lengths) = rest.split_at(LOW_DISTANCES);
        self.main.build(main)?;
        self.distances.build(distances)?;
        self.low_distances.build(low_distances)?;
        self.lengths.build(lengths)
    }

    /// Decode bytes and repetitions within a block.
    fn decode(&mut self, input: &mut BitInput, window: &mut Window, limit: usize) -> Stop {
        /// Most bits used without looking whether the block has ended.
        const STEP: usize = 45;
        let left = usize::try_from(self.block_end - input.total()).unwrap_or(usize::MAX);
        let ring = window.filled_ring();
        let (data, mut bit, data_end) = input.parts();
        let end = data_end.min(bit.saturating_add(left));
        let (out, mut at) = window.parts();
        let mut history = self.history;
        let mut last_length = self.last_length;
        let mut stop = Stop::Pause;

        while at < limit && bit < end {
            // One load is enough for three codes and the bits of a length.
            let mut word = load(data, bit);
            let (mut symbol, mut used) = self.main.decode(word);
            if symbol < 256 && used != 0 {
                out[at] = symbol as u8;
                at += 1;
                bit += used as usize;
                if bit + STEP > end {
                    continue;
                }
                word <<= used;
                (symbol, used) = self.main.decode(word);
                if symbol < 256 && used != 0 {
                    out[at] = symbol as u8;
                    at += 1;
                    bit += used as usize;
                    word <<= used;
                    (symbol, used) = self.main.decode(word);
                    if symbol < 256 && used != 0 {
                        out[at] = symbol as u8;
                        at += 1;
                        bit += used as usize;
                        continue;
                    }
                }
            }
            if used == 0 {
                stop = Stop::InvalidCode;
                break;
            }
            bit += used as usize;
            word <<= used;
            let (distance, length);
            if symbol >= 262 {
                let (base, extra) = length_slot(symbol - 262);
                let mut len = base + top(word, extra) as usize;
                bit += extra as usize;

                word = load(data, bit);
                let (slot, used) = self.distances.decode(word);
                if used == 0 {
                    stop = Stop::InvalidCode;
                    break;
                }
                bit += used as usize;
                word <<= used;
                let mut far = slot as u64 + 1;
                if slot >= 4 {
                    let extra = slot as u32 / 2 - 1;
                    far = ((2 | slot as u64 & 1) << extra) + 1;
                    if extra < 4 {
                        far += top(word, extra);
                        bit += extra as usize;
                    } else {
                        far += top(word, extra - 4) << 4;
                        bit += extra as usize - 4;
                        let (low, used) = self.low_distances.decode(load(data, bit));
                        if used == 0 {
                            stop = Stop::InvalidCode;
                            break;
                        }
                        far += low as u64;
                        bit += used as usize;
                    }
                }
                len += usize::from(far > 0x100);
                len += usize::from(far > 0x2000);
                len += usize::from(far > 0x40000);
                distance = usize::try_from(far).unwrap_or(usize::MAX);
                history = [distance, history[0], history[1], history[2]];
                length = len;
                last_length = len;
            } else if symbol >= 258 {
                let which = symbol - 258;
                distance = history[which];
                history.copy_within(..which, 1);
                history[0] = distance;
                let (slot, used) = self.lengths.decode(load(data, bit));
                if used == 0 {
                    stop = Stop::InvalidCode;
                    break;
                }
                bit += used as usize;
                let (base, extra) = length_slot(slot);
                length = base + top(load(data, bit), extra) as usize;
                bit += extra as usize;
                last_length = length;
            } else if symbol == 257 {
                distance = history[0];
                length = last_length;
            } else {
                stop = Stop::Filter;
                break;
            }
            window::copy(out, at, distance, length, ring);
            at += length;
        }

        self.history = history;
        self.last_length = last_length;
        input.set_position(bit);
        window.set_position(at);
        stop
    }
}

/// The shortest length for a slot, and the number of bits to be added to it.
#[inline(always)]
fn length_slot(slot: usize) -> (usize, u32) {
    if slot < 8 {
        return (slot + 2, 0);
    }
    let extra = slot as u32 / 4 - 1;
    (((4 | slot & 3) << extra) + 2, extra)
}

fn read_filter(input: &mut BitInput, output: &mut Output) -> Result<()> {
    let mut number = || -> Result<u32> {
        let mut value = 0;
        for i in 0..input.bits(2)? + 1 {
            value |= input.bits(8)? << (8 * i);
        }
        Ok(value)
    };
    let offset = number()?;
    let len = number()?;
    let filter = match input.bits(3)? {
        0 => Filter::Delta {
            channels: input.bits(5)? as usize + 1,
        },
        kind @ 1..=2 => Filter::X86 {
            jumps: kind == 2,
            wraps: true,
        },
        3 => Filter::Arm,
        _ => return Err(Error::corrupt("the packed data contains an unknown filter")),
    };
    input.check()?;
    output.filter(offset.into(), len as usize, filter)
}
