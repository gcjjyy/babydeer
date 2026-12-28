//! Canonical Huffman codes of up to 16 bits that are read from the highest bit down.
//!
//! Shorter codes come before longer ones, and codes of the same length are in the order
//! of their symbols, so that the lengths say everything.

/// Longest possible code.
const MAX_LEN: usize = 16;

/// Lengths that do not describe a code: some bits would be ambiguous, or without meaning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BadLengths;

/// A code for up to 4096 symbols. `TABLE`, a power of two, is the size of the table in
/// which short codes are looked up at once.
#[derive(Debug, Clone)]
pub(crate) struct PrefixCode<const TABLE: usize> {
    /// Symbol and length (the lowest four bits) of the code that these bits begin with,
    /// or 0 if it is longer.
    table: [u16; TABLE],
    /// First code that is longer than so many bits, as the beginning of 16 bits.
    ends: [u32; MAX_LEN + 1],
    /// How many symbols have a shorter code than that.
    ranks: [u16; MAX_LEN + 1],
    /// In the order of their codes. Those without a code follow.
    symbols: Vec<u16>,
}

impl<const TABLE: usize> PrefixCode<TABLE> {
    const TABLE_BITS: usize = TABLE.trailing_zeros() as usize;

    /// A code without any symbol.
    pub fn new() -> Self {
        PrefixCode {
            table: [0; TABLE],
            ends: [0; MAX_LEN + 1],
            ranks: [0; MAX_LEN + 1],
            symbols: Vec::new(),
        }
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.ends[MAX_LEN] == 0
    }

    /// Take the code with these lengths, one for each symbol and 0 for those that do not
    /// occur. Without any symbol the code is empty, which is no error yet.
    pub fn set(&mut self, lengths: &[u8]) -> Result<(), BadLengths> {
        let mut counts = [0u16; MAX_LEN + 1];
        for &len in lengths {
            *counts.get_mut(usize::from(len)).ok_or(BadLengths)? += 1;
        }
        let mut end = 0;
        let mut rank = 0;
        for len in 1..=MAX_LEN {
            self.ranks[len] = rank;
            rank += counts[len];
            end += u32::from(counts[len]) << (MAX_LEN - len);
            self.ends[len] = end;
        }
        if end != 0 && end != 1 << MAX_LEN {
            self.ends[MAX_LEN] = 0;
            self.table.fill(0);
            return Err(BadLengths);
        }

        let mut next = self.ranks;
        next[0] = rank;
        self.symbols.resize(lengths.len(), 0);
        for (symbol, &len) in lengths.iter().enumerate() {
            let next = &mut next[usize::from(len)];
            self.symbols[usize::from(*next)] = symbol as u16;
            *next += 1;
        }

        let mut table = &mut self.table[..];
        let mut symbols = &self.symbols[..];
        let counts = counts.iter().enumerate();
        for (len, &count) in counts.take(Self::TABLE_BITS + 1).skip(1) {
            let these;
            (these, symbols) = symbols.split_at(count.into());
            let width = TABLE >> len;
            let part;
            (part, table) = table.split_at_mut(width * these.len());
            match width {
                1 => fill::<1>(part, these, len),
                2 => fill::<2>(part, these, len),
                4 => fill::<4>(part, these, len),
                8 => fill::<8>(part, these, len),
                _ => {
                    for (part, symbol) in part.chunks_exact_mut(width).zip(these) {
                        part.fill(symbol << 4 | len as u16);
                    }
                }
            }
        }
        table.fill(0);
        Ok(())
    }

    /// The symbol that `bits` begin with, and the length of its code. `None` only if the
    /// code is empty.
    #[inline(always)]
    pub fn find(&self, bits: u64) -> Option<(usize, u32)> {
        let entry = self.table[(bits >> (64 - Self::TABLE_BITS)) as usize];
        if entry & 15 == 0 {
            return self.find_long(bits);
        }
        Some((usize::from(entry >> 4), u32::from(entry & 15)))
    }

    #[cold]
    #[inline(never)]
    fn find_long(&self, bits: u64) -> Option<(usize, u32)> {
        let start = (bits >> 48) as u32;
        let len = (1..=MAX_LEN).find(|&len| start < self.ends[len])?;
        let rank = (start - self.ends[len - 1]) >> (MAX_LEN - len);
        let symbol = self
            .symbols
            .get(usize::from(self.ranks[len]) + rank as usize)?;
        Some((usize::from(*symbol), len as u32))
    }
}

/// Give each symbol `WIDTH` entries.
fn fill<const WIDTH: usize>(table: &mut [u16], symbols: &[u16], len: usize) {
    for (entries, symbol) in table.as_chunks_mut::<WIDTH>().0.iter_mut().zip(symbols) {
        *entries = [symbol << 4 | len as u16; WIDTH];
    }
}

#[cfg(test)]
mod tests {
    use babydeer_core::testing::Rng;

    use super::*;

    /// The codes of all symbols, as the beginning of 64 bits.
    fn codes(lengths: &[u8]) -> Vec<(usize, u64, u32)> {
        let mut symbols: Vec<usize> = (0..lengths.len()).filter(|&s| lengths[s] > 0).collect();
        symbols.sort_by_key(|&symbol| lengths[symbol]);
        let mut next = 0u128;
        let codes = symbols.into_iter().map(|symbol| {
            let code = next as u64;
            next += 1 << (64 - lengths[symbol]);
            (symbol, code, lengths[symbol].into())
        });
        codes.collect()
    }

    fn check(lengths: &[u8]) {
        let mut small = PrefixCode::<8>::new();
        let mut large = PrefixCode::<2048>::new();
        small.set(lengths).unwrap();
        large.set(lengths).unwrap();
        for (symbol, code, len) in codes(lengths) {
            for rest in [0, u64::MAX >> 1 >> (len - 1)] {
                assert_eq!(small.find(code | rest), Some((symbol, len)));
                assert_eq!(large.find(code | rest), Some((symbol, len)));
            }
        }
    }

    #[test]
    fn every_code_is_found() {
        check(&[1, 1]);
        check(&[0, 0, 2, 1, 0, 2]);
        check(&[4; 16]);
        let longest: Vec<u8> = (1..=16).chain([16]).collect();
        check(&longest);
        let mut rng = Rng(1);
        for _ in 0..50 {
            // Split random codes until there are enough.
            let mut lengths = vec![1, 1];
            for _ in 0..rng.below(1000) {
                let at = rng.below(lengths.len());
                if (1..16).contains(&lengths[at]) {
                    lengths[at] += 1;
                    lengths.push(lengths[at]);
                } else {
                    lengths.push(0);
                }
            }
            check(&lengths);
        }
    }

    #[test]
    fn impossible_lengths_are_refused() {
        let mut code = PrefixCode::<8>::new();
        for lengths in [&[1u8][..], &[1, 1, 1], &[2, 2, 2], &[17, 1, 1], &[1, 2, 16]] {
            assert_eq!(code.set(lengths), Err(BadLengths), "{lengths:?}");
            assert!(code.is_empty() && code.find(0).is_none());
        }
        code.set(&[0; 5]).unwrap();
        assert!(code.is_empty() && code.find(0).is_none());
        code.set(&[1, 1]).unwrap();
        assert!(!code.is_empty());
        code.set(&[]).unwrap();
        assert!(code.is_empty());
    }
}
