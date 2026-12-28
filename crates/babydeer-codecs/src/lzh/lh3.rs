//! `-lh3-`, a predecessor of the block methods that hardly any archive uses.
//!
//! It has the window and the symbols of `-lh2-`, but Huffman codes per block. The
//! 16 bit number of symbols is followed by the lengths of the 286 words of the
//! first code, each as a zero bit or as a one bit and four bits for length - 1.
//! For the 128 words of the second code, which stands for the upper seven bits of
//! a distance, one bit tells whether they are stored with four bits each or have
//! fixed lengths. If the first three lengths of a code are all 1, which is
//! impossible, the number of its only symbol follows.

use std::io::{self, Read};

use super::{bits::BitReader, prefix::PrefixCode, truncated, window::Window};

const SYMBOLS: usize = 286;
const DISTANCES: usize = 128;

/// The word lengths of the fixed code for distances grow behind these symbols.
const FIXED_STEPS: [usize; 7] = [1, 1, 3, 6, 0x0d, 0x1f, 0x4e];

pub(super) struct Lh3 {
    /// Symbols left in the current block.
    left: u32,
    symbols: PrefixCode,
    distance: PrefixCode,
}

impl Lh3 {
    pub const WINDOW: usize = 8192;

    pub fn new() -> Self {
        Lh3 {
            left: 0,
            symbols: PrefixCode::new(),
            distance: PrefixCode::new(),
        }
    }

    pub fn run<R: Read>(
        &mut self,
        input: &mut BitReader<R>,
        window: &mut Window,
    ) -> io::Result<()> {
        while !window.is_full() {
            if self.left == 0 {
                self.begin_block(input)?;
            }
            self.left -= 1;
            input.refill()?;
            let mut symbol = self.symbols.decode(input)?;
            if symbol < 256 {
                if input.is_exhausted() {
                    return Err(truncated());
                }
                window.push(symbol as u8);
                continue;
            }
            if symbol == 285 {
                symbol += input.take(8) as usize;
            }
            let upper = self.distance.decode(input)?;
            let distance = upper << 6 | input.take(6) as usize;
            if input.is_exhausted() {
                return Err(truncated());
            }
            window.copy(distance + 1, symbol - 253);
        }
        Ok(())
    }

    fn begin_block<R: Read>(&mut self, input: &mut BitReader<R>) -> io::Result<()> {
        self.left = match input.bits(16)? {
            0 => 1 << 16,
            count => count,
        };
        read_code(input, &mut self.symbols, SYMBOLS, 9, |input| {
            Ok(if input.bit()? { input.bits(4)? + 1 } else { 0 })
        })?;
        if input.bit()? {
            read_code(input, &mut self.distance, DISTANCES, 7, |input| {
                input.bits(4)
            })?;
        } else {
            let mut length = 2;
            let lengths: Vec<u8> = (0..DISTANCES)
                .map(|symbol| {
                    length += FIXED_STEPS.iter().filter(|&&s| s == symbol).count() as u8;
                    length
                })
                .collect();
            self.distance.build(&lengths, 9)?;
        }
        if input.is_exhausted() {
            return Err(truncated());
        }
        Ok(())
    }
}

fn read_code<R: Read>(
    input: &mut BitReader<R>,
    code: &mut PrefixCode,
    symbols: usize,
    symbol_bits: u32,
    mut length: impl FnMut(&mut BitReader<R>) -> io::Result<u32>,
) -> io::Result<()> {
    let mut lengths = Vec::with_capacity(symbols);
    while lengths.len() < symbols {
        lengths.push(length(input)? as u8);
        if lengths == [1, 1, 1] {
            let symbol = input.bits(symbol_bits)? as usize;
            if symbol >= symbols {
                return Err(super::corrupt("a code of the compressed data is invalid"));
            }
            code.set_constant(symbol as u16);
            return Ok(());
        }
    }
    code.build(&lengths, 10)?;
    Ok(())
}
