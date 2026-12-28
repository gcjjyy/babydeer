//! Canonical prefix (Huffman) codes.
//!
//! A code is described by the length of each symbol's code word alone. Words are
//! numbered in the order of their length and, within a length, of their symbol;
//! going to the next length appends a zero bit.

use std::io::{self, Read};

use babydeer_core::Error;

use super::bits::BitReader;

/// Longest code word of all methods.
pub(super) const MAX_LENGTH: usize = 16;

/// Marks table entries whose word is longer than the table can tell, and those
/// that belong to no word at all.
const LONG: u16 = u16::MAX;

/// A code ready for decoding.
///
/// Short words are found with a single lookup; the few long ones by comparing
/// with the last word of each length, which works because canonical words grow
/// with their length when seen as left-aligned numbers.
#[derive(Debug)]
pub(super) struct PrefixCode {
    /// Indexed by the next `table_bits` bits: symbol << 5 | length.
    table: Vec<u16>,
    table_bits: u32,
    /// Symbols ordered by their code word.
    sorted: Vec<u16>,
    /// For each length the first word, and the position of its symbol in `sorted`.
    first: [(u32, u32); MAX_LENGTH + 2],
}

impl PrefixCode {
    /// A code without any words; decoding fails.
    pub fn new() -> Self {
        PrefixCode {
            table: vec![LONG],
            table_bits: 0,
            sorted: Vec::new(),
            first: [(0, 0); MAX_LENGTH + 2],
        }
    }

    /// Always decode to `symbol` without consuming anything.
    pub fn set_constant(&mut self, symbol: u16) {
        self.table.clear();
        self.table.push(symbol << 5);
        self.table_bits = 0;
    }

    /// Build the code from the lengths of all words, 0 for symbols that are not
    /// used. The table answers words of up to `max_table_bits` directly.
    ///
    /// Codes that leave words unused are accepted, since some archivers write
    /// them; meeting such a word is an error.
    pub fn build(&mut self, lengths: &[u8], max_table_bits: u32) -> Result<(), Error> {
        let mut count = [0u32; MAX_LENGTH + 2];
        for &length in lengths {
            match count.get_mut(usize::from(length)) {
                Some(count) if usize::from(length) <= MAX_LENGTH => *count += 1,
                _ => return Err(Error::corrupt("a code word is too long")),
            }
        }
        count[0] = 0;
        let (mut word, mut position) = (0u32, 0u32);
        for length in 1..=MAX_LENGTH {
            self.first[length] = (word, position);
            word += count[length];
            position += count[length];
            if word > 1 << length {
                return Err(Error::corrupt("a code has more words than are possible"));
            }
            word <<= 1;
        }
        self.first[MAX_LENGTH + 1] = (u32::MAX, position);

        self.sorted.clear();
        self.sorted.resize(position as usize, 0);
        let mut next = self.first.map(|(_, position)| position as usize);
        for (symbol, &length) in lengths.iter().enumerate() {
            if length > 0 {
                let at = &mut next[usize::from(length)];
                self.sorted[*at] = symbol as u16;
                *at += 1;
            }
        }

        let longest = (1..=MAX_LENGTH).rev().find(|&l| count[l] > 0);
        self.table_bits = (longest.unwrap_or(0) as u32).min(max_table_bits);
        self.table.clear();
        let mut symbols = self.sorted.iter();
        for length in 1..=self.table_bits {
            let copies = 1 << (self.table_bits - length);
            for &symbol in symbols.by_ref().take(count[length as usize] as usize) {
                let entry = symbol << 5 | length as u16;
                self.table.extend(std::iter::repeat_n(entry, copies));
            }
        }
        self.table.resize(1 << self.table_bits, LONG);
        Ok(())
    }

    /// Decode a symbol from bits that are already available, 16 at most.
    #[inline(always)]
    pub fn decode<R: Read>(&self, input: &mut BitReader<R>) -> io::Result<usize> {
        let bits = input.peek();
        let index = bits >> 1 >> (63 - self.table_bits);
        let entry = self.table[index as usize];
        if entry != LONG {
            input.skip(u32::from(entry & 31));
            return Ok(usize::from(entry >> 5));
        }
        self.decode_long(input)
    }

    #[cold]
    fn decode_long<R: Read>(&self, input: &mut BitReader<R>) -> io::Result<usize> {
        let bits = (input.peek() >> (64 - MAX_LENGTH)) as u32;
        for length in self.table_bits as usize + 1..=MAX_LENGTH {
            let word = bits >> (MAX_LENGTH - length);
            let (first, position) = self.first[length];
            let count = self.first[length + 1].1 - position;
            if let Some(offset) = word.checked_sub(first)
                && offset < count
            {
                input.skip(length as u32);
                return Ok(usize::from(self.sorted[(position + offset) as usize]));
            }
        }
        Err(Error::corrupt("the compressed data contains an unknown code word").into())
    }
}

/// Lengths of an optimal prefix code for symbols with the given frequencies,
/// none longer than [`MAX_LENGTH`]. A single used symbol gets length 1.
pub(super) fn code_lengths(frequencies: &[u32], lengths: &mut [u8]) {
    lengths.fill(0);
    let mut leaves: Vec<(u32, u16)> = frequencies
        .iter()
        .enumerate()
        .filter(|&(_, &frequency)| frequency > 0)
        .map(|(symbol, &frequency)| (frequency, symbol as u16))
        .collect();
    leaves.sort_unstable();
    let count = leaves.len();
    if count < 2 {
        for (_, symbol) in leaves {
            lengths[usize::from(symbol)] = 1;
        }
        return;
    }

    // Join the two lightest trees until one is left. Joined trees come up in the
    // order of their weight, so two queues replace a priority queue.
    let nodes = 2 * count - 1;
    let mut weight: Vec<u32> = leaves.iter().map(|&(frequency, _)| frequency).collect();
    let mut parent = vec![0; nodes];
    let (mut leaf, mut joined) = (0, count);
    for node in count..nodes {
        let mut sum = 0;
        for _ in 0..2 {
            let lightest = if leaf < count && (joined == node || weight[leaf] <= weight[joined]) {
                &mut leaf
            } else {
                &mut joined
            };
            sum += weight[*lightest];
            parent[*lightest] = node;
            *lightest += 1;
        }
        weight.push(sum);
    }
    let mut depth = vec![0; nodes];
    let mut per_length = [0u32; MAX_LENGTH + 1];
    for node in (0..nodes - 1).rev() {
        depth[node] = depth[parent[node]] + 1;
        if node < count {
            per_length[MAX_LENGTH.min(depth[node])] += 1;
        }
    }

    // Cutting off long words left too few for all symbols. Lengthen the longest
    // word that is not yet at the limit: that makes room for one more next to it.
    let used: u32 = (1..=MAX_LENGTH)
        .map(|length| per_length[length] << (MAX_LENGTH - length))
        .sum();
    for _ in 1 << MAX_LENGTH..used {
        per_length[MAX_LENGTH] -= 1;
        if let Some(length) = (1..MAX_LENGTH).rev().find(|&l| per_length[l] > 0) {
            per_length[length] -= 1;
            per_length[length + 1] += 2;
        }
    }

    let mut symbols = leaves.iter();
    for length in (1..=MAX_LENGTH).rev() {
        for &(_, symbol) in symbols.by_ref().take(per_length[length] as usize) {
            lengths[usize::from(symbol)] = length as u8;
        }
    }
}

/// The code words belonging to `lengths`.
pub(super) fn code_words(lengths: &[u8], words: &mut [u16]) {
    let mut word = 0;
    for length in 1..=MAX_LENGTH as u8 {
        for (symbol, _) in lengths.iter().enumerate().filter(|&(_, &l)| l == length) {
            words[symbol] = word;
            word = word.wrapping_add(1);
        }
        word <<= 1;
    }
}

#[cfg(test)]
mod tests {
    use babydeer_core::testing::Rng;

    use super::{super::bits::BitWriter, *};

    /// Sum of 2^-length over all words, scaled so that 1.0 becomes 1 << 16.
    fn kraft(lengths: &[u8]) -> u32 {
        let used = lengths.iter().filter(|&&l| l > 0);
        used.map(|&l| 1 << (MAX_LENGTH - usize::from(l))).sum()
    }

    fn round_trip(frequencies: &[u32], table_bits: u32) {
        let mut lengths = vec![0; frequencies.len()];
        let mut words = vec![0; frequencies.len()];
        code_lengths(frequencies, &mut lengths);
        code_words(&lengths, &mut words);
        let mut writer = BitWriter::new();
        let used = || (0..frequencies.len()).filter(|&s| frequencies[s] > 0);
        for symbol in used() {
            assert!(lengths[symbol] > 0, "symbol {symbol} has no code");
            writer.put(u32::from(words[symbol]), u32::from(lengths[symbol]));
        }
        if used().count() > 1 {
            assert_eq!(kraft(&lengths), 1 << MAX_LENGTH, "the code has gaps");
        }
        let bits = writer.finish();
        let mut code = PrefixCode::new();
        code.build(&lengths, table_bits).unwrap();
        let mut reader = BitReader::new(bits.bytes.as_slice());
        for symbol in used() {
            reader.refill().unwrap();
            assert_eq!(code.decode(&mut reader).unwrap(), symbol);
        }
    }

    #[test]
    fn codes_of_all_shapes_can_be_decoded() {
        let mut rng = Rng(1);
        for size in [1, 2, 3, 19, 510] {
            for table_bits in [4, 12] {
                let random: Vec<u32> = (0..size).map(|_| rng.below(1000) as u32).collect();
                round_trip(&random, table_bits);
                round_trip(&vec![1; size], table_bits);
                // Some very frequent symbols make the others' words long.
                let skewed: Vec<u32> = random.iter().map(|f| f.pow(3) / 1000).collect();
                round_trip(&skewed, table_bits);
            }
        }
    }

    #[test]
    fn lengths_are_optimal_and_limited() {
        let mut lengths = [0; 6];
        code_lengths(&[5, 9, 12, 13, 16, 45], &mut lengths);
        assert_eq!(lengths, [4, 4, 3, 3, 3, 1]);

        // Fibonacci numbers give the deepest possible tree.
        let mut fibonacci = vec![1u32, 1];
        while fibonacci.len() < 30 {
            fibonacci.push(fibonacci[fibonacci.len() - 1] + fibonacci[fibonacci.len() - 2]);
        }
        let mut lengths = [0; 30];
        code_lengths(&fibonacci, &mut lengths);
        assert_eq!(lengths.iter().max(), Some(&16));
        assert_eq!(kraft(&lengths), 1 << 16);
        assert!(lengths.is_sorted_by(|a, b| a >= b));
        round_trip(&fibonacci, 12);
    }

    #[test]
    fn invalid_codes_are_refused() {
        let mut code = PrefixCode::new();
        assert!(code.build(&[1, 1, 1], 12).is_err());
        assert!(code.build(&[17], 12).is_err());
        // Incomplete: only the words 0 and 10 exist.
        code.build(&[1, 2], 12).unwrap();
        let mut reader = BitReader::new(&[0b0101_1000][..]);
        reader.refill().unwrap();
        assert_eq!(code.decode(&mut reader).unwrap(), 0);
        assert_eq!(code.decode(&mut reader).unwrap(), 1);
        assert!(code.decode(&mut reader).is_err());
    }
}
