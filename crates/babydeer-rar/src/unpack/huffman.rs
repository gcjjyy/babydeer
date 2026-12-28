//! Canonical Huffman codes of up to 15 bits, given by the lengths of the codes.
//!
//! Codes of the same length are consecutive numbers in the order of their
//! symbols, and shorter codes come before longer ones.

use babydeer_core::{Error, Result};

use super::bits::{BitInput, top};

pub(crate) const MAX_BITS: usize = 15;

/// Decodes symbols of an alphabet. Codes of up to `FAST` bits take a single look
/// into a table with 2^`FAST` items (`ITEMS`).
pub(crate) struct Huffman<const ITEMS: usize> {
    /// For every combination of the next `FAST` bits the symbol, shifted by four
    /// bits, and the length of its code. Zero if the code is longer or invalid.
    fast: Box<[u16; ITEMS]>,
    /// For every length the first 16-bit value that is too large for it.
    limits: [u32; MAX_BITS + 1],
    /// What to subtract from a code to get the position of its symbol.
    offsets: [u32; MAX_BITS + 1],
    symbols: Vec<u16>,
}

impl<const ITEMS: usize> Huffman<ITEMS> {
    const FAST: u32 = ITEMS.ilog2();

    pub fn new() -> Self {
        Huffman {
            fast: Box::new([0; ITEMS]),
            limits: [0; MAX_BITS + 1],
            offsets: [0; MAX_BITS + 1],
            symbols: Vec::new(),
        }
    }

    /// Prepare for a code. Lengths of zero belong to unused symbols. Codes may
    /// be incomplete, for example if there is just one symbol.
    pub fn build(&mut self, lengths: &[u8]) -> Result<()> {
        let mut counts = [0u32; MAX_BITS + 1];
        for &length in lengths {
            counts[usize::from(length) & MAX_BITS] += 1;
        }
        counts[0] = 0;

        let mut starts = [0u32; MAX_BITS + 1];
        let mut code = 0u32;
        let mut start = 0u32;
        for length in 1..=MAX_BITS {
            code <<= 1;
            starts[length] = start;
            self.offsets[length] = code.wrapping_sub(start);
            code += counts[length];
            start += counts[length];
            if code > 1 << length {
                return Err(Error::corrupt("a Huffman table is invalid"));
            }
            self.limits[length] = code << (16 - length);
        }

        self.symbols.clear();
        self.symbols.resize(start as usize, 0);
        let mut next = starts;
        for (symbol, &length) in lengths.iter().enumerate() {
            let length = usize::from(length) & MAX_BITS;
            if length != 0 {
                self.symbols[next[length] as usize] = symbol as u16;
                next[length] += 1;
            }
        }

        let mut filled = 0;
        for length in 1..=Self::FAST as usize {
            let span = ITEMS >> length;
            let end = (starts[length] + counts[length]) as usize;
            for &symbol in &self.symbols[starts[length] as usize..end] {
                self.fast[filled..filled + span].fill(symbol << 4 | length as u16);
                filled += span;
            }
        }
        self.fast[filled..].fill(0);
        Ok(())
    }

    /// The symbol whose code is at the top of `word`, and the length of the
    /// code; a length of zero means that there is no such code.
    #[inline(always)]
    pub fn decode(&self, word: u64) -> (usize, u32) {
        let item = self.fast[top(word, Self::FAST) as usize % ITEMS];
        if item != 0 {
            return (usize::from(item >> 4), u32::from(item & 15));
        }
        self.decode_long(word)
    }

    #[cold]
    fn decode_long(&self, word: u64) -> (usize, u32) {
        let head = top(word, 16) as u32;
        for length in Self::FAST as usize + 1..=MAX_BITS {
            if head < self.limits[length] {
                let code = head >> (16 - length);
                let position = code.wrapping_sub(self.offsets[length]) as usize;
                let symbol = self.symbols.get(position).copied().unwrap_or(0);
                return (usize::from(symbol), length as u32);
            }
        }
        (0, 0)
    }

    /// Forget the code; there are no valid symbols until the next one is built.
    pub fn clear(&mut self) {
        self.fast.fill(0);
        self.limits = [0; MAX_BITS + 1];
        self.symbols.clear();
    }

    /// Decode a symbol where speed does not matter.
    pub fn read(&self, input: &mut BitInput) -> Result<usize> {
        let (symbol, length) = self.decode(input.peek()?);
        if length == 0 {
            input.check()?;
            return Err(invalid_code());
        }
        input.skip(length);
        Ok(symbol)
    }
}

#[cold]
pub(crate) fn invalid_code() -> Error {
    Error::corrupt("the packed data contains an invalid code")
}

/// Read the lengths of the codes of several alphabets as RAR 2.9 and later
/// write them.
///
/// They are Huffman coded themselves. First come the lengths of the codes for
/// 20 symbols, 4 bits each. After 15 follows a number of 4 bits: 0 means that
/// the length really is 15, `n` stands for `n + 2` lengths of zero instead.
///
/// | symbol  | meaning                                                      |
/// |---------|--------------------------------------------------------------|
/// | 0 to 15 | the next length, or how much it has grown, modulo 16         |
/// | 16, 17  | the previous length 3 to 10 (3 bits) or 11 to 138 (7) times  |
/// | 18, 19  | zero 3 to 10 or 11 to 138 times                              |
pub(crate) fn read_lengths(input: &mut BitInput, lengths: &mut [u8], grow: bool) -> Result<()> {
    let mut own = [0; 20];
    let mut at = 0;
    while at < own.len() {
        let length = input.bits(4)? as u8;
        let zeros = if length == 15 { input.bits(4)? } else { 0 };
        if zeros > 0 {
            at += zeros as usize + 2;
        } else {
            own[at] = length;
            at += 1;
        }
    }
    let mut code = Huffman::<256>::new();
    code.build(&own)?;

    at = 0;
    while at < lengths.len() {
        let symbol = code.read(input)?;
        if symbol < 16 {
            let old = if grow { lengths[at] } else { 0 };
            lengths[at] = (old + symbol as u8) & 15;
            at += 1;
            continue;
        }
        let count = if symbol % 2 == 0 {
            input.bits(3)? + 3
        } else {
            input.bits(7)? + 11
        };
        let value = match at.checked_sub(1) {
            _ if symbol >= 18 => 0,
            Some(previous) => lengths[previous],
            None => return Err(Error::corrupt("a Huffman table is invalid")),
        };
        let end = lengths.len().min(at + count as usize);
        lengths[at..end].fill(value);
        at = end;
    }
    input.check()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(lengths: &[u8]) -> Result<Huffman<16>> {
        let mut huffman = Huffman::new();
        huffman.build(lengths)?;
        Ok(huffman)
    }

    #[test]
    fn short_and_long_codes() {
        // 0, 10, 110, ..., with the last two codes of 7 bits.
        let huffman = build(&[1, 2, 3, 4, 5, 6, 7, 7]).unwrap();
        for symbol in 0..8usize {
            let ones = symbol.min(7) as u32;
            let length = (ones + 1).min(7);
            let word = !(u64::MAX.checked_shr(ones).unwrap_or(0));
            assert_eq!(huffman.decode(word), (symbol, length));
        }
    }

    #[test]
    fn symbols_are_ordered_by_length_and_then_by_value() {
        let huffman = build(&[0, 3, 1, 3, 3, 0, 3]).unwrap();
        let decode = |bits: u64| huffman.decode(bits << 61);
        assert_eq!(decode(0b000), (2, 1));
        assert_eq!(decode(0b011), (2, 1));
        assert_eq!(decode(0b100), (1, 3));
        assert_eq!(decode(0b101), (3, 3));
        assert_eq!(decode(0b110), (4, 3));
        assert_eq!(decode(0b111), (6, 3));
    }

    #[test]
    fn unusual_codes() {
        assert!(build(&[1, 1, 1]).is_err());
        assert!(build(&[1, 2, 2, 15]).is_err());
        let single = build(&[0, 1]).unwrap();
        assert_eq!(single.decode(0), (1, 1));
        assert_eq!(single.decode(u64::MAX), (0, 0));
        assert_eq!(build(&[0; 20]).unwrap().decode(0), (0, 0));
        let long = build(&[15, 0, 15]).unwrap();
        assert_eq!(long.decode(1 << 49), (2, 15));
        assert_eq!(long.decode(1 << 50), (0, 0));
    }
}
