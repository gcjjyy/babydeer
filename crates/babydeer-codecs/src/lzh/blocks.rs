//! The methods with Huffman codes per block: `-lh4-` to `-lh7-`, `-lhx-`, the
//! variant of LHARK, methods 1 to 3 of ARJ, and method 2 of ZOO.
//!
//! The data is a sequence of blocks:
//!
//! ```text
//! 16 bits   number of symbols in the block
//! code T    prefix code for the lengths of code C (19 symbols, 5 bit count)
//! code C    prefix code for bytes and copy lengths (510 symbols, 9 bit count)
//! code P    prefix code for the size of distances (4 or 5 bit count)
//! symbols
//! ```
//!
//! **Codes T and P** start with the number of symbols they define, followed by the
//! length of each word: three bits for 0 to 6, and 7 plus the number of following
//! one bits for more. In code T, two bits after the third length say how many
//! further lengths are zero. **Code C** has its lengths coded with T: symbols 0, 1
//! and 2 stand for 1, 3 + 4 bits, and 20 + 9 bits zeros, `n` for the length
//! `n - 2`. If the number of symbols is zero, the number of the only symbol
//! follows, which then needs no bits at all.
//!
//! **Symbols** below 256 are bytes. Symbol `256 + n` copies `n + 3` bytes; the
//! distance follows as a symbol `p` of code P and, for `p > 1`, `p - 1` more bits
//! under a leading one: distance - 1 is 0, 1, 2 + 1 bit, 4 + 2 bits and so on.
//!
//! The format was designed by Haruhiko Okumura for `ar002` and is described by its
//! public domain source code. LHARK's variant is documented by Jason Summers in
//! <https://entropymine.wordpress.com/2020/12/24/notes-on-lhark-compression-format/>.

use std::io::{self, Read};

use babydeer_core::Error;

use super::{bits::BitReader, prefix::PrefixCode, truncated, window::Window};

/// Symbols of code T: 16 lengths and three kinds of gaps.
pub(super) const LENGTH_SYMBOLS: usize = 19;
/// Symbols of code C: 256 bytes and the copy lengths 3 to 256.
pub(super) const MAIN_SYMBOLS: usize = 510;
pub(super) const MIN_COPY: usize = 3;

/// Table sizes: most symbols are found with one lookup, and the tables still fit
/// into the first level cache.
const MAIN_TABLE_BITS: u32 = 12;
const SMALL_TABLE_BITS: u32 = 8;

/// Parameters in which the methods differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockFormat {
    /// The largest distance is `1 << window_bits`.
    pub(super) window_bits: u32,
    /// Width of the symbol count of code P.
    pub(super) distance_count_bits: u32,
    /// Lengths and distances above a limit have extra bits, as in Deflate.
    lhark: bool,
    /// A block without symbols ends the data instead of standing for 65536.
    zero_ends: bool,
}

impl BlockFormat {
    const fn new(window_bits: u32, distance_count_bits: u32) -> Self {
        BlockFormat {
            window_bits,
            distance_count_bits,
            lhark: false,
            zero_ends: false,
        }
    }

    /// `-lh4-` has a window of 4 KiB and is otherwise the same as `-lh5-`.
    pub const LH5: BlockFormat = BlockFormat::new(13, 4);
    pub const LH6: BlockFormat = BlockFormat::new(15, 5);
    pub const LH7: BlockFormat = BlockFormat::new(16, 5);
    /// Of UNLHA32, with a window of 512 KiB.
    pub const LHX: BlockFormat = BlockFormat::new(19, 5);
    /// LHARK calls this `-lh7-` too.
    pub const LHARK: BlockFormat = BlockFormat {
        lhark: true,
        ..BlockFormat::new(16, 6)
    };
    /// ARJ itself uses distances up to 26624, but ARJZ up to 65536.
    pub const ARJ: BlockFormat = BlockFormat::LH7;
    pub const ZOO: BlockFormat = BlockFormat {
        zero_ends: true,
        ..BlockFormat::LH5
    };

    /// How far copies can reach back.
    pub fn window_size(self) -> usize {
        1 << self.window_bits
    }

    /// Symbols that code P can have.
    pub(super) fn distance_symbols(self) -> usize {
        if self.lhark {
            2 * self.window_bits as usize
        } else {
            self.window_bits as usize + 1
        }
    }

    fn main_symbols(self) -> usize {
        // 8 lengths without extra bits, 24 with, and the longest one.
        if self.lhark { 289 } else { MAIN_SYMBOLS }
    }
}

pub(super) struct BlockDecoder {
    format: BlockFormat,
    /// Symbols left in the current block.
    left: u32,
    main: PrefixCode,
    distance: PrefixCode,
    ended: bool,
}

impl BlockDecoder {
    pub fn new(format: BlockFormat) -> Self {
        BlockDecoder {
            format,
            left: 0,
            main: PrefixCode::new(),
            distance: PrefixCode::new(),
            ended: false,
        }
    }

    /// Unpack until the window is full or the data ends.
    pub fn run<R: Read>(
        &mut self,
        input: &mut BitReader<R>,
        window: &mut Window,
    ) -> io::Result<()> {
        while !window.is_full() && !self.ended {
            if self.left == 0 {
                self.begin_block(input)?;
            }
            if self.format.lhark {
                self.symbols::<R, true>(input, window)?;
            } else {
                self.symbols::<R, false>(input, window)?;
            }
        }
        Ok(())
    }

    fn symbols<R: Read, const LHARK: bool>(
        &mut self,
        input: &mut BitReader<R>,
        window: &mut Window,
    ) -> io::Result<()> {
        while self.left > 0 && !window.is_full() {
            // One refill covers a symbol of at most 16 + 6 bits and a distance of
            // at most 16 + 18 bits.
            input.refill()?;
            let symbol = self.main.decode(input)?;
            self.left -= 1;
            if symbol < 256 {
                if input.is_exhausted() {
                    return Err(truncated());
                }
                window.push(symbol as u8);
                continue;
            }
            let len = if LHARK {
                lhark_length(symbol - 256, input)
            } else {
                symbol - 256 + MIN_COPY
            };
            let size = self.distance.decode(input)? as u32;
            let distance = match size {
                0 | 1 => size,
                _ if LHARK && size < 4 => size,
                _ if LHARK => {
                    let extra = (size - 2) >> 1;
                    ((2 + (size & 1)) << extra) + input.take(extra)
                }
                _ => (1 << (size - 1)) + input.take(size - 1),
            };
            if input.is_exhausted() {
                return Err(truncated());
            }
            window.copy(distance as usize + 1, len);
        }
        Ok(())
    }

    fn begin_block<R: Read>(&mut self, input: &mut BitReader<R>) -> io::Result<()> {
        self.left = input.bits(16)?;
        if input.is_exhausted() {
            return Err(truncated());
        }
        if self.left == 0 {
            if self.format.zero_ends {
                self.ended = true;
                return Ok(());
            }
            self.left = 1 << 16;
        }
        // Code T is only needed to read code C, so its place can be used twice.
        read_small_code(input, &mut self.distance, LENGTH_SYMBOLS, 5, true)?;
        read_main_code(
            input,
            &self.distance,
            &mut self.main,
            self.format.main_symbols(),
        )?;
        read_small_code(
            input,
            &mut self.distance,
            self.format.distance_symbols(),
            self.format.distance_count_bits,
            false,
        )?;
        if input.is_exhausted() {
            return Err(truncated());
        }
        Ok(())
    }
}

#[inline(always)]
fn lhark_length<R: Read>(code: usize, input: &mut BitReader<R>) -> usize {
    match code {
        0..8 => code + MIN_COPY,
        8..32 => {
            let extra = (code as u32 - 4) >> 2;
            let bits = input.take(extra) as usize;
            ((4 + (code & 3)) << extra) + bits + MIN_COPY
        }
        _ => 514,
    }
}

fn too_many_symbols() -> io::Error {
    Error::corrupt("a code of the compressed data has too many symbols").into()
}

/// Read code T, which has a `gap` after the third length, or code P.
fn read_small_code<R: Read>(
    input: &mut BitReader<R>,
    code: &mut PrefixCode,
    symbols: usize,
    count_bits: u32,
    gap: bool,
) -> io::Result<()> {
    let count = input.bits(count_bits)? as usize;
    if count == 0 {
        let symbol = input.bits(count_bits)? as usize;
        if symbol >= symbols {
            return Err(too_many_symbols());
        }
        code.set_constant(symbol as u16);
        return Ok(());
    }
    if count > symbols {
        return Err(too_many_symbols());
    }
    let mut lengths = [0u8; 64];
    let mut i = 0;
    while i < count {
        input.refill()?;
        let mut length = input.take(3);
        if length == 7 {
            let more = input.peek().leading_ones();
            // Anything longer is refused below.
            length += more.min(16);
            input.skip(more.min(16) + 1);
        }
        lengths[i] = length as u8;
        i += 1;
        if gap && i == 3 {
            i += input.take(2) as usize;
        }
    }
    code.build(&lengths[..i], SMALL_TABLE_BITS)?;
    Ok(())
}

/// Read code C, whose lengths are coded with `lengths_code`.
fn read_main_code<R: Read>(
    input: &mut BitReader<R>,
    lengths_code: &PrefixCode,
    code: &mut PrefixCode,
    symbols: usize,
) -> io::Result<()> {
    let count = input.bits(9)? as usize;
    if count == 0 {
        let symbol = input.bits(9)? as usize;
        if symbol >= symbols {
            return Err(too_many_symbols());
        }
        code.set_constant(symbol as u16);
        return Ok(());
    }
    if count > symbols {
        return Err(too_many_symbols());
    }
    let mut lengths = [0u8; MAIN_SYMBOLS];
    let mut i = 0;
    while i < count {
        input.refill()?;
        let symbol = lengths_code.decode(input)?;
        i += match symbol {
            0 => 1,
            1 => 3 + input.take(4) as usize,
            2 => 20 + input.take(9) as usize,
            _ => {
                lengths[i] = (symbol - 2) as u8;
                1
            }
        };
        if input.is_exhausted() {
            return Err(truncated());
        }
    }
    code.build(&lengths[..count], MAIN_TABLE_BITS)?;
    Ok(())
}
