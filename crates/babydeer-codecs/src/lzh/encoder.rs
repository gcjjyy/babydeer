//! Compression with the block methods `-lh5-` to `-lh7-`.
//!
//! The data is cut into pieces that can be packed at the same time. Each one is
//! packed in three steps:
//!
//! 1. All repetitions worth considering are found (see `matches`).
//! 2. A sequence of bytes and copies is chosen. Fast levels take the best copy at
//!    hand unless a better one starts at the next byte. Higher levels look for the
//!    sequence with the fewest bits; since these depend on the prefix codes, which
//!    in turn depend on the sequence, this is repeated with better and better codes.
//! 3. The sequence is divided into blocks, each with codes of its own. Neighbouring
//!    parts share a block if that takes less space than separate codes.
//!
//! Some freedoms of the format are avoided, because the decoder of libarchive, which
//! Windows and macOS use, rejects valid data that ends with a very short block.

use super::{
    bits::{BitString, BitWriter},
    blocks::{BlockFormat, LENGTH_SYMBOLS, MAIN_SYMBOLS, MIN_COPY},
    matches::{Effort, Match, MatchFinder},
    prefix::{code_lengths, code_words},
};

/// Size of the pieces that large data should be cut into. The gain of larger ones
/// is negligible.
pub const PIECE_LEN: usize = 512 * 1024;

/// The last one of several pieces must not be shorter than this, to have enough
/// symbols for a proper block.
pub const MIN_LAST_PIECE_LEN: usize = 32 * 1024;

/// Symbols that code P can have: the size of distance - 1 in bits.
const DISTANCE_SYMBOLS: usize = 17;

/// The count of symbols in a block has 16 bits.
const MAX_BLOCK_LEN: u32 = 65535;

/// A byte or a copy.
///
/// The symbol of code C is in the lowest nine bits, distance - 1 above.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Token(u32);

impl Token {
    fn byte(byte: u8) -> Self {
        Token(byte.into())
    }

    fn copy(found: Match) -> Self {
        let symbol = found.len - MIN_COPY + 256;
        Token((found.distance as u32 - 1) << 9 | symbol as u32)
    }

    fn symbol(self) -> usize {
        (self.0 & 511) as usize
    }

    /// Distance - 1 if this is a copy.
    fn offset(self) -> Option<u32> {
        (self.symbol() >= 256).then_some(self.0 >> 9)
    }

    /// Number of bytes it stands for.
    fn len(self) -> usize {
        self.symbol()
            .checked_sub(256 - MIN_COPY)
            .filter(|&len| len >= MIN_COPY)
            .unwrap_or(1)
    }
}

/// The symbol of code P. The same number minus one is that of the extra bits.
fn distance_symbol(offset: u32) -> usize {
    (u32::BITS - offset.leading_zeros()) as usize
}

fn extra_bits(distance_symbol: usize) -> u32 {
    (distance_symbol as u32).saturating_sub(1)
}

/// What a level does.
#[derive(Debug, Clone, Copy)]
struct Plan {
    effort: Effort,
    /// How often to look for the shortest sequence.
    passes: u32,
    /// Smallest part of a block in symbols.
    part_len: usize,
}

impl Plan {
    fn new(level: u8) -> Self {
        let (depth, nice_len, passes, part_len) = match level {
            0 | 1 => (4, 32, 0, 16384),
            2 => (8, 64, 0, 16384),
            3 => (24, 128, 0, 8192),
            4 => (64, 256, 0, 8192),
            5 => (32, 96, 1, 8192),
            6 => (64, 128, 2, 4096),
            7 => (128, 256, 2, 4096),
            8 => (384, 256, 3, 2048),
            _ => (2048, 256, 5, 2048),
        };
        Plan {
            effort: Effort { depth, nice_len },
            passes,
            part_len,
        }
    }
}

/// Packs data piece by piece. Can be used for any number of files.
pub struct Encoder {
    format: BlockFormat,
    plan: Plan,
    finder: MatchFinder,
    matches: MatchTable,
    /// The cheapest way to each position: its cost and last step.
    costs: Vec<u32>,
    steps: Vec<Token>,
    tokens: Vec<Token>,
}

impl std::fmt::Debug for Encoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Encoder")
            .field("format", &self.format)
            .field("plan", &self.plan)
            .finish_non_exhaustive()
    }
}

impl Encoder {
    /// `level` goes from 1 to 9.
    pub fn new(format: BlockFormat, level: u8) -> Self {
        Encoder {
            format,
            plan: Plan::new(level),
            finder: MatchFinder::new(format.window_size()),
            matches: MatchTable::default(),
            costs: Vec::new(),
            steps: Vec::new(),
            tokens: Vec::new(),
        }
    }

    /// Pack `data` from `start` on. Copies refer to what is in front of it, too;
    /// more than the size of the window is of no use there.
    ///
    /// The results for all pieces of a file have to be joined.
    pub fn encode(&mut self, data: &[u8], start: usize, is_last: bool) -> BitString {
        self.finder.reset(data.len());
        for pos in 0..start {
            self.finder.insert(data, pos);
        }
        if self.plan.passes == 0 {
            self.choose_quickly(data, start);
        } else {
            self.find_matches(data, start);
            self.choose_from_table(data, start);
            for _ in 0..self.plan.passes {
                self.choose_cheapest(data, start);
            }
        }
        let mut out = BitWriter::new();
        let blocks = divide(&self.tokens, self.plan.part_len);
        let mut tokens = self.tokens.as_slice();
        for (i, block) in blocks.iter().enumerate() {
            let is_last = is_last && i + 1 == blocks.len();
            let (own, others) = tokens.split_at(block.count as usize);
            write_block(own, &block.usage, self.format, is_last, &mut out);
            tokens = others;
        }
        out.finish()
    }

    /// Take the best copy at each position, but leave it out if there is a better
    /// one at the next position.
    fn choose_quickly(&mut self, data: &[u8], start: usize) {
        let Effort { depth, nice_len } = self.plan.effort;
        self.tokens.clear();
        let find = |finder: &mut MatchFinder, pos: usize, current: usize| {
            let effort = Effort {
                // Improving a long copy is not worth much time.
                depth: if current >= 16 { depth / 4 + 1 } else { depth },
                nice_len,
            };
            let mut longest = None;
            finder.search(data, pos, current.saturating_sub(1), effort, |found| {
                longest = Some(found);
            });
            longest.filter(is_useful)
        };
        let mut pos = start;
        let mut current = None;
        while pos < data.len() {
            let Some(found) = current.take().or_else(|| find(&mut self.finder, pos, 0)) else {
                self.tokens.push(Token::byte(data[pos]));
                pos += 1;
                continue;
            };
            let mut inserted = pos + 1;
            if found.len < nice_len && inserted < data.len() {
                let next = find(&mut self.finder, inserted, found.len);
                inserted += 1;
                if next.is_some_and(|next| benefit(next) > benefit(found)) {
                    self.tokens.push(Token::byte(data[pos]));
                    pos += 1;
                    current = next;
                    continue;
                }
            }
            self.tokens.push(Token::copy(found));
            pos += found.len;
            for pos in inserted..pos {
                self.finder.insert(data, pos);
            }
        }
    }

    /// Fill the table with the repetitions at all positions.
    fn find_matches(&mut self, data: &[u8], start: usize) {
        self.matches.clear();
        let mut skip = 0;
        for pos in start..data.len() {
            if skip > 0 {
                skip -= 1;
                self.finder.insert(data, pos);
            } else {
                let matches = &mut self.matches.all;
                let known = matches.len();
                self.finder.search(data, pos, 0, self.plan.effort, |found| {
                    matches.push(Token::copy(found));
                });
                // Nothing better than a long copy will start in the middle of it.
                let longest = matches[known..].last().map_or(0, |m| m.len());
                if longest >= self.plan.effort.nice_len {
                    skip = longest - 1;
                }
            }
            self.matches.ends.push(self.matches.all.len() as u32);
        }
    }

    /// A first choice in the manner of the quick levels.
    fn choose_from_table(&mut self, data: &[u8], start: usize) {
        self.tokens.clear();
        let longest = |i: usize| {
            let found = self.matches.at(i).last()?;
            let found = Match {
                len: found.len(),
                distance: found.offset()? as usize + 1,
            };
            Some(found).filter(is_useful)
        };
        let mut pos = start;
        while pos < data.len() {
            let i = pos - start;
            let next = longest(i + 1).map_or(0, benefit);
            match longest(i).filter(|&found| benefit(found) >= next) {
                Some(found) => {
                    self.tokens.push(Token::copy(found));
                    pos += found.len;
                }
                None => {
                    self.tokens.push(Token::byte(data[pos]));
                    pos += 1;
                }
            }
        }
    }

    /// Find the sequence that takes the least space with the codes for the
    /// present one.
    fn choose_cheapest(&mut self, data: &[u8], start: usize) {
        let new = &data[start..];
        self.costs.clear();
        self.costs.resize(new.len() + 1, u32::MAX);
        self.costs[0] = 0;
        self.steps.clear();
        self.steps.resize(new.len() + 1, Token::byte(0));
        let mut tokens = self.tokens.as_slice();
        let mut pos = 0;
        let mut end = 0;
        for block in divide(&self.tokens, self.plan.part_len) {
            let prices = Prices::new(&block.usage);
            let (own, others) = tokens.split_at(block.count as usize);
            tokens = others;
            // A long copy may have led beyond the end of the block already.
            end += own.iter().map(|token| token.len()).sum::<usize>();
            while pos < end {
                let cost = self.costs[pos];
                let mut offer = |token: Token, len: usize, price: u32| {
                    let cost = cost + price;
                    if cost < self.costs[pos + len] {
                        self.costs[pos + len] = cost;
                        self.steps[pos + len] = token;
                    }
                };
                let matches = self.matches.at(pos);
                let longest = matches.last().map_or(0, |m| m.len());
                if longest >= self.plan.effort.nice_len {
                    if let Some(&token) = matches.last() {
                        offer(token, longest, prices.of(token));
                    }
                    pos += longest;
                    continue;
                }
                let byte = new[pos];
                offer(Token::byte(byte), 1, prices.main[usize::from(byte)]);
                let mut len = MIN_COPY;
                for found in matches {
                    let offset = found.offset().unwrap_or(0);
                    let price = prices.distance[distance_symbol(offset)];
                    let copies = &prices.main[len - MIN_COPY + 256..=found.symbol()];
                    for &len_price in copies {
                        let copy = Token(offset << 9 | (len - MIN_COPY + 256) as u32);
                        offer(copy, len, price + len_price);
                        len += 1;
                    }
                }
                pos += 1;
            }
        }
        // Go back along the cheapest way.
        self.tokens.clear();
        let mut pos = new.len();
        while pos > 0 {
            let step = self.steps[pos];
            self.tokens.push(step);
            pos -= step.len();
        }
        self.tokens.reverse();
    }
}

/// Bits saved by a copy, not counting what all copies have in common. A byte takes
/// about six bits.
fn benefit(found: Match) -> usize {
    6 * found.len - distance_symbol(found.distance as u32 - 1)
}

/// Three bytes are often shorter than a copy from far away.
fn is_useful(found: &Match) -> bool {
    found.len > MIN_COPY || found.distance <= 2048
}

/// The repetitions at each position of a piece.
#[derive(Debug, Default)]
struct MatchTable {
    /// As copies, the shortest and nearest of each position first.
    all: Vec<Token>,
    /// For each position the end of its part of `all`.
    ends: Vec<u32>,
}

impl MatchTable {
    fn clear(&mut self) {
        self.all.clear();
        self.ends.clear();
    }

    fn at(&self, i: usize) -> &[Token] {
        let Some(&end) = self.ends.get(i) else {
            return &[];
        };
        let start = i.checked_sub(1).map_or(0, |before| self.ends[before]);
        &self.all[start as usize..end as usize]
    }
}

/// How often each symbol occurs.
#[derive(Debug, Clone)]
struct Usage {
    main: [u32; MAIN_SYMBOLS],
    distance: [u32; DISTANCE_SYMBOLS],
}

impl Usage {
    fn new(tokens: &[Token]) -> Self {
        let mut usage = Usage {
            main: [0; MAIN_SYMBOLS],
            distance: [0; DISTANCE_SYMBOLS],
        };
        for token in tokens {
            usage.main[token.symbol()] += 1;
            if let Some(offset) = token.offset() {
                usage.distance[distance_symbol(offset)] += 1;
            }
        }
        usage
    }

    fn join(&self, other: &Usage) -> Usage {
        let mut sum = self.clone();
        for (a, b) in sum.main.iter_mut().zip(&other.main) {
            *a += b;
        }
        for (a, b) in sum.distance.iter_mut().zip(&other.distance) {
            *a += b;
        }
        sum
    }
}

/// Estimated bits per symbol, in units of 1/16 bit.
struct Prices {
    main: [u32; MAIN_SYMBOLS],
    /// Including the extra bits.
    distance: [u32; DISTANCE_SYMBOLS],
}

impl Prices {
    fn new(usage: &Usage) -> Self {
        let mut prices = Prices {
            main: [0; MAIN_SYMBOLS],
            distance: [0; DISTANCE_SYMBOLS],
        };
        set_prices(&usage.main, &mut prices.main);
        set_prices(&usage.distance, &mut prices.distance);
        for (symbol, price) in prices.distance.iter_mut().enumerate() {
            *price += extra_bits(symbol) * 16;
        }
        prices
    }

    fn of(&self, token: Token) -> u32 {
        let distance = token.offset().map(|o| self.distance[distance_symbol(o)]);
        self.main[token.symbol()] + distance.unwrap_or(0)
    }
}

fn set_prices(usage: &[u32], prices: &mut [u32]) {
    // Symbols that did not occur may turn out to be useful all the same, so treat
    // them like very rare ones.
    let total = log2(usage.iter().sum::<u32>() * 4 + 4);
    for (price, &count) in prices.iter_mut().zip(usage) {
        *price = (total - log2((count * 4).max(1))).max(16);
    }
}

/// The logarithm in units of 1/16. Not computed with floating point numbers, whose
/// results may differ between computers.
fn log2(n: u32) -> u32 {
    let n = n.max(1);
    let mut result = n.ilog2();
    // The factor between that power of two and the number, 1 being 1 << 31.
    let mut rest = u64::from(n) << (31 - result);
    for _ in 0..4 {
        result <<= 1;
        rest = (rest * rest) >> 31;
        if rest >= 1 << 32 {
            rest >>= 1;
            result += 1;
        }
    }
    result
}

/// A part of the tokens that gets its own codes.
struct Block {
    usage: Usage,
    count: u32,
    /// Size in bits.
    size: u64,
}

impl Block {
    fn new(usage: Usage, count: u32) -> Self {
        let size = Codes::new(&usage, false).block_size(&usage);
        Block { usage, count, size }
    }
}

/// Divide the tokens into blocks: start with small parts and join neighbours as
/// long as that saves space.
fn divide(tokens: &[Token], part_len: usize) -> Vec<Block> {
    let parts = (tokens.len() / part_len).max(1);
    let part_len = tokens.len().div_ceil(parts).max(1);
    let mut blocks: Vec<Block> = tokens
        .chunks(part_len)
        .map(|part| Block::new(Usage::new(part), part.len() as u32))
        .collect();
    let join = |a: &Block, b: &Block| {
        let count = a.count + b.count;
        if count > MAX_BLOCK_LEN {
            return None;
        }
        let joined = Block::new(a.usage.join(&b.usage), count);
        let saved = (a.size + b.size).checked_sub(joined.size)?;
        Some((saved, joined))
    };
    // For each block but the last one what joining it with the next one gives.
    let mut joined: Vec<Option<(u64, Block)>> = blocks
        .windows(2)
        .map(|pair| join(&pair[0], &pair[1]))
        .collect();
    loop {
        let savings = joined.iter().enumerate();
        let best = savings
            .filter_map(|(i, j)| Some((j.as_ref()?.0, std::cmp::Reverse(i))))
            .max();
        let Some((_, std::cmp::Reverse(i))) = best else {
            return blocks;
        };
        if let Some((_, block)) = joined.remove(i) {
            blocks[i] = block;
            blocks.remove(i + 1);
        }
        if let Some(next) = blocks.get(i + 1) {
            joined[i] = join(&blocks[i], next);
        }
        if let Some(before) = i.checked_sub(1) {
            joined[before] = join(&blocks[before], &blocks[i]);
        }
    }
}

/// The codes of a block.
struct Codes {
    main: [u8; MAIN_SYMBOLS],
    distance: [u8; DISTANCE_SYMBOLS],
    /// The lengths in `main`, as symbols of code T with their extra bits.
    lengths: Vec<(u8, u16)>,
    /// How many of the lengths in `main` are listed.
    listed: usize,
    length: [u8; LENGTH_SYMBOLS],
    /// The only symbol of the codes that need no bits.
    only_main: Option<usize>,
    only_length: Option<usize>,
    only_distance: Option<usize>,
}

/// Number of extra bits of the symbols of code T, which stand for gaps.
fn gap_bits(symbol: u8) -> u32 {
    match symbol {
        1 => 4,
        2 => 9,
        _ => 0,
    }
}

/// The symbol if there is only one. Without any, the first one is as good.
fn only_symbol(usage: &[u32]) -> Option<usize> {
    let mut used = (0..usage.len()).filter(|&symbol| usage[symbol] > 0);
    match (used.next(), used.next()) {
        (_, Some(_)) => None,
        (first, None) => Some(first.unwrap_or(0)),
    }
}

impl Codes {
    fn new(usage: &Usage, is_last: bool) -> Self {
        let mut codes = Codes {
            main: [0; MAIN_SYMBOLS],
            distance: [0; DISTANCE_SYMBOLS],
            lengths: Vec::new(),
            listed: 0,
            length: [0; LENGTH_SYMBOLS],
            only_main: only_symbol(&usage.main),
            only_length: None,
            only_distance: only_symbol(&usage.distance),
        };
        code_lengths(&usage.distance, &mut codes.distance);
        match codes.only_main {
            // A last block without a proper code can be too short for some
            // decoders, so give it a second symbol.
            Some(symbol) if is_last => {
                codes.main[symbol] = 1;
                codes.main[symbol ^ 1] = 1;
                codes.only_main = None;
            }
            Some(_) => return codes,
            None => code_lengths(&usage.main, &mut codes.main),
        }
        codes.list_lengths();
        let mut length_usage = [0; LENGTH_SYMBOLS];
        for &(symbol, _) in &codes.lengths {
            length_usage[usize::from(symbol)] += 1;
        }
        codes.only_length = only_symbol(&length_usage);
        code_lengths(&length_usage, &mut codes.length);
        codes
    }

    /// Describe the lengths of code C with the symbols of code T.
    fn list_lengths(&mut self) {
        self.listed = MAIN_SYMBOLS - self.main.iter().rev().take_while(|&&l| l == 0).count();
        let mut lengths = &self.main[..self.listed];
        while let Some((&length, rest)) = lengths.split_first() {
            if length > 0 {
                self.lengths.push((length + 2, 0));
                lengths = rest;
                continue;
            }
            let zeros = lengths.iter().take_while(|&&l| l == 0).count();
            lengths = &lengths[zeros..];
            match zeros as u16 {
                n @ 0..3 => (0..n).for_each(|_| self.lengths.push((0, 0))),
                n @ 3..19 => self.lengths.push((1, n - 3)),
                // One too many for the first kind of gap, one too few for the
                // second.
                19 => self.lengths.extend([(0, 0), (1, 15)]),
                n => self.lengths.push((2, n - 20)),
            }
        }
    }

    /// Size of a block in bits.
    fn block_size(&self, usage: &Usage) -> u64 {
        let sum = |usage: &[u32], bits: &dyn Fn(usize) -> u32| -> u64 {
            let counts = usage.iter().enumerate();
            counts
                .map(|(symbol, &count)| u64::from(count) * u64::from(bits(symbol)))
                .sum()
        };
        let mut head = BitWriter::new();
        self.write_head(BlockFormat::LH7, 0, &mut head);
        head.len()
            + sum(&usage.main, &|symbol| self.main[symbol].into())
            + sum(&usage.distance, &|symbol| {
                let code = self
                    .only_distance
                    .map_or(self.distance[symbol].into(), |_| 0);
                code + extra_bits(symbol)
            })
    }

    /// Everything in front of the symbols.
    fn write_head(&self, format: BlockFormat, count: usize, out: &mut BitWriter) {
        out.put(count as u32, 16);
        if let Some(symbol) = self.only_main {
            out.put(0, 5);
            out.put(0, 5);
            out.put(0, 9);
            out.put(symbol as u32, 9);
        } else {
            write_small_code(&self.length, self.only_length, 5, true, out);
            out.put(self.listed as u32, 9);
            let mut words = [0; LENGTH_SYMBOLS];
            code_words(&self.length, &mut words);
            for &(symbol, extra) in &self.lengths {
                if self.only_length.is_none() {
                    let symbol = usize::from(symbol);
                    out.put(words[symbol].into(), self.length[symbol].into());
                }
                out.put(extra.into(), gap_bits(symbol));
            }
        }
        write_small_code(
            &self.distance,
            self.only_distance,
            format.distance_count_bits,
            false,
            out,
        );
    }
}

/// Write the lengths of code T or P.
fn write_small_code(
    lengths: &[u8],
    only: Option<usize>,
    count_bits: u32,
    gap: bool,
    out: &mut BitWriter,
) {
    if let Some(symbol) = only {
        out.put(0, count_bits);
        out.put(symbol as u32, count_bits);
        return;
    }
    let count = lengths.len() - lengths.iter().rev().take_while(|&&l| l == 0).count();
    out.put(count as u32, count_bits);
    let mut i = 0;
    while i < count {
        match lengths[i].into() {
            length @ 0..7 => out.put(length, 3),
            // 7 is 1110, 8 is 11110 and so on.
            length => out.put((1 << (length - 3)) - 2, length - 3),
        }
        i += 1;
        if gap && i == 3 {
            let zeros = lengths[3..6].iter().take_while(|&&l| l == 0).count();
            out.put(zeros as u32, 2);
            i += zeros;
        }
    }
}

fn write_block(
    tokens: &[Token],
    usage: &Usage,
    format: BlockFormat,
    is_last: bool,
    out: &mut BitWriter,
) {
    let codes = Codes::new(usage, is_last);
    codes.write_head(format, tokens.len(), out);
    // Without a code of its own, a symbol takes no space.
    let mut main = [(0, 0); MAIN_SYMBOLS];
    if codes.only_main.is_none() {
        let mut words = [0; MAIN_SYMBOLS];
        code_words(&codes.main, &mut words);
        for (symbol, entry) in main.iter_mut().enumerate() {
            *entry = (words[symbol].into(), codes.main[symbol].into());
        }
    }
    let mut distance = [(0, 0); DISTANCE_SYMBOLS];
    if codes.only_distance.is_none() {
        let mut words = [0; DISTANCE_SYMBOLS];
        code_words(&codes.distance, &mut words);
        for (symbol, entry) in distance.iter_mut().enumerate() {
            *entry = (words[symbol].into(), codes.distance[symbol].into());
        }
    }
    for token in tokens {
        let (word, len) = main[token.symbol()];
        out.put(word, len);
        if let Some(offset) = token.offset() {
            let symbol = distance_symbol(offset);
            let (word, len) = distance[symbol];
            // The highest bit is always set and left out.
            let extra = extra_bits(symbol);
            out.put(word << extra | offset & !(u32::MAX << extra), len + extra);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use babydeer_core::testing::Rng;

    use super::{
        super::{Decoder, Method},
        *,
    };

    const FORMATS: [BlockFormat; 3] = [BlockFormat::LH5, BlockFormat::LH6, BlockFormat::LH7];

    /// Pack in pieces of the given size.
    fn pack(data: &[u8], format: BlockFormat, level: u8, piece_len: usize) -> Vec<u8> {
        let mut encoder = Encoder::new(format, level);
        let mut out = BitWriter::new();
        let mut start = 0;
        while start < data.len() {
            let end = data.len().min(start + piece_len);
            let history = start.saturating_sub(format.window_size());
            let is_last = end == data.len();
            out.append(&encoder.encode(&data[history..end], start - history, is_last));
            start = end;
        }
        out.finish().into()
    }

    fn unpack(packed: &[u8], format: BlockFormat, size: usize) -> Vec<u8> {
        let mut data = Vec::new();
        Decoder::new(Method::Blocks(format), packed, size as u64)
            .read_to_end(&mut data)
            .unwrap();
        data
    }

    /// Data of several kinds, among them some that is hard on Huffman codes.
    fn samples() -> Vec<(&'static str, Vec<u8>)> {
        let mut rng = Rng(11);
        let text = rng.text(150_000);
        let noise = rng.bytes(100_000);
        let mut skewed: Vec<u8> = Vec::new();
        for i in 0..200_000u32 {
            // Each value is half as frequent as the one before.
            skewed.push((rng.next_u64() | 1 << 40).trailing_zeros() as u8 ^ (i >> 16) as u8);
        }
        let periodic = (0..100_000).map(|i| (i % 300 % 251) as u8).collect();
        let mixed = [
            &text[..70_000],
            &noise[..50_000],
            &[0; 90_000],
            &text[70_000..],
        ]
        .concat();
        vec![
            ("text", text),
            ("noise", noise),
            ("skewed", skewed),
            ("zeros", vec![0; 300_000]),
            ("periodic", periodic),
            ("mixed", mixed),
        ]
    }

    #[test]
    fn everything_can_be_unpacked_again() {
        for (name, data) in samples() {
            for (i, format) in FORMATS.into_iter().enumerate() {
                for level in 1..=9 {
                    // Not all combinations, to save time.
                    if (level as usize + i).is_multiple_of(3) {
                        let packed = pack(&data, format, level, 60_000);
                        let unpacked = unpack(&packed, format, data.len());
                        assert!(unpacked == data, "{name}, {format:?}, level {level}");
                    }
                }
            }
        }
    }

    #[test]
    fn short_data_can_be_unpacked_again() {
        let mut rng = Rng(12);
        for len in 1..200 {
            let noise = rng.bytes(len);
            let text = rng.text(len);
            for data in [vec![b'x'; len], noise, text[..len.min(text.len())].to_vec()] {
                for level in [1, 5, 9] {
                    let packed = pack(&data, BlockFormat::LH7, level, 1 << 20);
                    assert_eq!(unpack(&packed, BlockFormat::LH7, data.len()), data);
                }
            }
        }
    }

    #[test]
    fn higher_levels_are_smaller() {
        for (name, data) in samples() {
            let sizes = [1, 4, 6, 9].map(|level| {
                let packed = pack(&data, BlockFormat::LH7, level, PIECE_LEN);
                packed.len()
            });
            // Heuristics may be off by a little.
            let is_sorted = sizes.is_sorted_by(|a, b| *b <= a + a / 200 + 4);
            assert!(is_sorted, "{name}: {sizes:?}");
            // Without repetitions there is only a small overhead.
            assert!(sizes[0] < data.len() + data.len() / 200, "{name}");
        }
    }

    #[test]
    fn logarithms_are_close_enough() {
        for n in (1..5000).chain([1 << 20, u32::MAX]) {
            let exact = f64::from(n).log2() * 16.0;
            assert!((f64::from(log2(n)) - exact).abs() <= 1.0, "{n}");
        }
    }
}
