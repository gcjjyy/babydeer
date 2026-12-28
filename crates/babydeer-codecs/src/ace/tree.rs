//! Huffman codes.
//!
//! A code is stored as the number of bits of each symbol:
//!
//! ```text
//! 9 bits   number of symbols - 1
//! 4 bits   low, 4 bits high
//! 3 bits   high + 1 times: bits of the symbols of a second code
//! symbols of the second code:
//!     below high: this is (the number - low), minus the one before, modulo high
//!     high: 4 bits, that many zeros plus 4
//! ```
//!
//! Zeros mean that a symbol is not used, and are left alone by `low`.
//!
//! Which of the symbols with the same number of bits comes first is a result of the way
//! the original program sorts them.
//!
//! Ported from acefile, see the notice in [`super`].

use std::io::{self, Read};

use super::{check_end, corrupt};
use crate::lzh::BitReader;

/// Of the second code.
const WIDTH_BITS: u32 = 7;

pub(super) struct Tree {
    /// For each sequence of `bits` bits the symbol it begins with, times 16, plus the
    /// number of bits this symbol has. Zero if there is none.
    table: Vec<u16>,
    bits: u32,
}

impl Tree {
    /// A code without symbols.
    pub fn new() -> Self {
        Tree {
            table: vec![0],
            bits: 0,
        }
    }

    fn from_widths(widths: &[u8], bits: u32) -> io::Result<Self> {
        let mut symbols: Vec<(u8, u16)> = widths.iter().copied().zip(0..).collect();
        sort(&mut symbols);
        let used = symbols.iter().take_while(|(width, _)| *width > 0).count();
        // A single symbol always has one bit, whatever its place in the table says.
        let is_single = used < 2;
        symbols.truncate(used.max(1));
        let size = 1 << bits;
        let mut table = Vec::with_capacity(size);
        for (width, symbol) in symbols.into_iter().rev() {
            let width = u32::from(width);
            if width > bits {
                return Err(corrupt("a Huffman code is too long"));
            }
            let end = table.len() + (1 << (bits - width));
            if end > size {
                return Err(corrupt("a Huffman code has too many symbols"));
            }
            let width = if is_single { 1 } else { width as u16 };
            table.resize(end, symbol << 4 | width);
        }
        table.resize(size, 0);
        Ok(Tree { table, bits })
    }

    /// Read a code whose highest symbol is `last` or a lower one. No symbol has more
    /// than `bits` bits.
    pub fn read<R: Read>(input: &mut BitReader<R>, bits: u32, last: usize) -> io::Result<Self> {
        let count = (input.bits(9)? as usize).min(last) + 1;
        let low = input.bits(4)? as u8;
        let high = input.bits(4)? as u8;
        let widths = (0..=high).map(|_| Ok(input.bits(3)? as u8));
        let widths: Vec<u8> = widths.collect::<io::Result<_>>()?;
        let code = Tree::from_widths(&widths, WIDTH_BITS)?;

        let mut widths = Vec::with_capacity(count);
        while widths.len() < count {
            input.refill()?;
            let symbol = code.decode(input)?;
            if symbol < usize::from(high) {
                widths.push(symbol as u8);
            } else {
                let zeros = input.take(4) as usize + 4;
                widths.resize((widths.len() + zeros).min(count), 0);
            }
        }
        check_end(input)?;
        let mut last = 0;
        for width in &mut widths {
            if high > 0 {
                last = (*width + last) % high;
                *width = last;
            }
            if *width > 0 {
                *width += low;
            }
        }
        Tree::from_widths(&widths, bits)
    }

    /// The next symbol. Needs [`BitReader::refill`] before.
    #[inline(always)]
    pub fn decode<R: Read>(&self, input: &mut BitReader<R>) -> io::Result<usize> {
        // Two steps, because shifting by all 64 bits is not possible.
        let entry = self.table[(input.peek() >> 1 >> (63 - self.bits)) as usize];
        if entry == 0 {
            return Err(corrupt("the compressed data has an unknown symbol"));
        }
        input.skip(u32::from(entry & 15));
        Ok(usize::from(entry >> 4))
    }
}

/// Sort by falling width. This is the Quicksort of the original program. The order of
/// symbols with the same width is part of the format.
fn sort(symbols: &mut [(u8, u16)]) {
    let Some(&(pivot, _)) = symbols.last() else {
        return;
    };
    let (mut left, mut right) = (0, symbols.len());
    // Both sides stop at the latest where symbols were exchanged before.
    loop {
        while symbols[left].0 > pivot {
            left += 1;
        }
        while symbols[right - 1].0 < pivot {
            right -= 1;
        }
        if left < right {
            symbols.swap(left, right - 1);
            left += 1;
            right -= 1;
        }
        if left + 1 >= right {
            break;
        }
    }
    let end = symbols.len();
    // The parts may have a symbol in common.
    for part in [0..right, left..end] {
        match &mut symbols[part] {
            [a, b] if a.0 < b.0 => std::mem::swap(a, b),
            [_, _] => {}
            part if part.len() > 2 => sort(part),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbols_are_sorted_as_in_the_original_program() {
        // From the tests of acefile.
        let mut symbols: Vec<(u8, u16)> = [1, 0, 0, 1, 2, 0, 0].into_iter().zip(0..).collect();
        sort(&mut symbols);
        let expected = [(2, 4), (1, 0), (1, 3), (0, 5), (0, 6), (0, 2), (0, 1)];
        assert_eq!(symbols, expected);
        sort(&mut []);
        sort(&mut [(0, 0)]);
    }

    #[test]
    fn damaged_codes_are_noticed() {
        assert!(Tree::from_widths(&[1, 1, 1], 7).is_err());
        assert!(Tree::from_widths(&[8, 1], 7).is_err());
        let decode = |tree: &Tree, first: u8| {
            let data = [first, 0, 0, 0];
            let mut input = BitReader::new(&data[..]);
            input.refill().unwrap();
            tree.decode(&mut input).ok()
        };
        let incomplete = Tree::from_widths(&[2, 0, 2], 7).unwrap();
        assert_eq!(decode(&incomplete, 0), Some(0));
        assert_eq!(decode(&incomplete, 0x40), Some(2));
        assert_eq!(decode(&incomplete, 0x80), None);
        assert_eq!(decode(&Tree::new(), 0), None);
    }
}
