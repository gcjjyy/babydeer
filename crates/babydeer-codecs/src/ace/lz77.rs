//! Copies and bytes with Huffman codes.
//!
//! The data is a sequence of blocks: a code for the main symbols, one for lengths, the
//! number of main symbols (15 bits), and the symbols.
//!
//! | symbol     | meaning                                                         |
//! |------------|-----------------------------------------------------------------|
//! | 0 to 255   | a byte                                                          |
//! | 256 to 259 | a copy with one of the last four distances, the latest first    |
//! | 260 to 282 | a copy; the distance has (symbol - 260) bits, of which the first is not stored because it is always 1 |
//! | 283        | another mode follows                                            |
//!
//! Distances are stored minus 1. The length follows as a symbol of the second code. It
//! is stored minus 2, 3 or 4, depending on the symbol and the distance.
//!
//! Ported from acefile, see the notice in [`super`].

use std::io::{self, Read};

use super::{Record, check_end, corrupt, tree::Tree, window::Window};
use crate::lzh::BitReader;

pub(super) const MAX_BITS: u32 = 11;

/// The highest symbols, one more than has a meaning.
pub(super) const MAIN_SYMBOLS: usize = 284;
const LENGTH_SYMBOLS: usize = 255;

const RECORD: usize = 283;

pub(super) struct Lz77 {
    main: Tree,
    length: Tree,
    /// Symbols until the next codes.
    left: u32,
    /// The last distances, the latest first.
    distances: [usize; 4],
}

impl Lz77 {
    pub fn new() -> Self {
        Lz77 {
            main: Tree::new(),
            length: Tree::new(),
            left: 0,
            distances: [0; 4],
        }
    }

    /// Unpack until the window has reached `goal` or another mode is announced. The last
    /// copy may go beyond the goal, but not beyond `limit`.
    pub fn run<R: Read>(
        &mut self,
        input: &mut BitReader<R>,
        window: &mut Window,
        goal: usize,
        limit: usize,
    ) -> io::Result<Option<Record>> {
        while window.position() < goal {
            if self.left == 0 {
                self.main = Tree::read(input, MAX_BITS, MAIN_SYMBOLS)?;
                self.length = Tree::read(input, MAX_BITS, LENGTH_SYMBOLS)?;
                self.left = input.bits(15)?;
            }
            self.left = self.left.wrapping_sub(1);
            // Enough for a symbol, a distance and a length.
            input.refill()?;
            let symbol = self.main.decode(input)?;
            if let Ok(byte) = u8::try_from(symbol) {
                check_end(input)?;
                window.push(byte);
                continue;
            }
            let (distance, len) = match symbol {
                256..=259 => {
                    let number = symbol - 256;
                    let len = self.length.decode(input)?;
                    self.distances[..=number].rotate_right(1);
                    (self.distances[0], len + 2 + usize::from(number > 1))
                }
                260..RECORD => {
                    let bits = symbol as u32 - 260;
                    let distance = match bits.checked_sub(1) {
                        Some(bits) => (1 << bits) + input.take(bits) as usize,
                        None => 0,
                    };
                    let len = self.length.decode(input)?;
                    self.distances.rotate_right(1);
                    self.distances[0] = distance;
                    let min_len = match distance {
                        0..256 => 2,
                        256..8192 => 3,
                        _ => 4,
                    };
                    (distance, len + min_len)
                }
                RECORD => return Record::read(input).map(Some),
                _ => return Err(corrupt("the compressed data has an unknown symbol")),
            };
            check_end(input)?;
            if len > limit - window.position() {
                return Err(corrupt("a copy goes beyond the end of the data"));
            }
            if !window.copy(distance + 1, len) {
                return Err(corrupt("a copy begins before the start of the data"));
            }
        }
        Ok(None)
    }
}
