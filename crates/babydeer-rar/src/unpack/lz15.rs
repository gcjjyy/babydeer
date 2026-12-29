//! Adaptive LZ coding of DOS RAR 1.402 and RAR 1.5.
//!
//! This independent implementation uses format facts from the [RAR 1.5
//! reader of XADMaster](https://github.com/MacPaw/XADMaster/blob/1da801bff196f70c1abab41d49580a56c9af2e8d/XADRAR15Handle.m)
//! (LGPL-2.1-or-later).
//!
//! The codes describe ranks in changing permutations. Flags select a literal,
//! a long match or a short match. A long run of literals suppresses the flags
//! and reserves rank zero for an escape. Decoding stops at the unpacked size.
//! A solid member takes over the adaptive state and dictionary of its predecessor
//! but starts a new flag byte.

use std::sync::OnceLock;

use babydeer_core::{Error, Result};

use super::{bits::BitInput, huffman::Huffman, output::Output};

type Code = Huffman<512>;

struct Codes {
    ranks: [Code; 5],
    lengths: [Code; 2],
}

impl Codes {
    fn fixed() -> Result<&'static Self> {
        static CODES: OnceLock<Result<Codes>> = OnceLock::new();
        CODES
            .get_or_init(|| {
                // Number of symbols at each bit length, beginning with the shortest.
                let canonical = |first: u8, counts: &[usize]| {
                    let mut code = Code::new();
                    let mut lengths = Vec::with_capacity(257);
                    for (i, &count) in counts.iter().enumerate() {
                        lengths.extend(std::iter::repeat_n(first + i as u8, count));
                    }
                    code.build(&lengths)?;
                    Ok::<_, Error>(code)
                };
                Ok(Self {
                    ranks: [
                        canonical(4, &[8, 8, 8, 9, 0, 0, 0, 0, 224])?,
                        canonical(5, &[4, 40, 16, 16, 4, 0, 47, 130])?,
                        canonical(5, &[2, 5, 46, 64, 116, 24])?,
                        canonical(6, &[2, 14, 202, 33, 6])?,
                        canonical(8, &[255, 2])?,
                    ],
                    lengths: [
                        canonical(2, &[2, 1, 2, 2, 4, 5, 4, 4, 8, 0, 224])?,
                        canonical(3, &[5, 2, 2, 4, 5, 4, 4, 8, 2, 220])?,
                    ],
                })
            })
            .as_ref()
            .map_err(Clone::clone)
    }
}

/// Within each group of equal frequency the item just read moves to the
/// front, where it joins the preceding group. This keeps the frequencies
/// sorted so the first position can be found by binary search.
struct Ranking {
    labels: [u8; 256],
    frequency: [u8; 256],
    ceiling: u8,
}

impl Ranking {
    fn new(ceiling: u8) -> Self {
        Self {
            labels: std::array::from_fn(|i| i as u8),
            frequency: [0; 256],
            ceiling,
        }
    }

    fn rescale(&mut self) {
        for (level, group) in self.frequency.chunks_mut(32).enumerate() {
            group.fill(7 - level as u8);
        }
    }

    fn promote(&mut self, rank: usize) -> Result<u8> {
        let Some(&symbol) = self.labels.get(rank) else {
            return Err(Error::corrupt("invalid RAR 1.5 rank"));
        };
        if self.frequency[rank] == self.ceiling {
            self.rescale();
        }
        let count = self.frequency[rank];
        let first = self.frequency[..rank].partition_point(|&f| f > count);
        self.labels.swap(rank, first);
        self.frequency[first] = count + 1;
        Ok(symbol)
    }
}

/// A recent match, independent of its place in the distance history.
#[derive(Clone, Copy, Default)]
struct Match {
    distance: usize,
    length: usize,
}

enum Token {
    Literal(u8),
    Copy(Match),
    Control,
}

pub(crate) struct Lz15 {
    flags: Ranking,
    literals: Ranking,
    high: Ranking,
    near: [u8; 256],
    // Rolling sums, used to choose a prefix code or a length adjustment.
    literal_rank: usize,
    distance_rank: usize,
    long_length: usize,
    short_length: usize,
    nearby: usize,
    far: usize,
    scores: [u16; 2],
    history: [usize; 4],
    last: Match,
    extra_distance: bool,
    literal_count: u8,
    // State local to the current member.
    flag_queue: u16,
    escaped: bool,
    repeats: u8,
}

fn update(sum: &mut usize, value: usize, shift: u32) {
    *sum += value;
    *sum -= *sum >> shift;
}

impl Lz15 {
    pub fn new() -> Box<Self> {
        let mut high = Ranking::new(255);
        high.rescale();
        Box::new(Self {
            flags: Ranking::new(255),
            literals: Ranking::new(161),
            high,
            near: std::array::from_fn(|i| i as u8),
            literal_rank: 0x3500,
            distance_rank: 0,
            long_length: 0,
            short_length: 0,
            nearby: 0,
            far: 0x2001,
            scores: [128; 2],
            history: [0; 4],
            last: Match::default(),
            extra_distance: false,
            literal_count: 0,
            flag_queue: 1,
            escaped: false,
            repeats: 0,
        })
    }

    pub fn next_member(&mut self) {
        self.flag_queue = 1;
        self.escaped = false;
        self.repeats = 0;
    }

    pub fn run(
        &mut self,
        input: &mut BitInput,
        output: &mut Output,
        limit: usize,
        size: u64,
    ) -> Result<()> {
        let codes = Codes::fixed()?;
        while output.window.position() < limit {
            let token = self.token(input, codes)?;
            input.check()?;
            match token {
                Token::Literal(b) => output.window.push(b),
                Token::Control => {}
                Token::Copy(m) => {
                    if m.distance == 0
                        || m.length == 0
                        || m.length as u64 > size.saturating_sub(output.decoded())
                    {
                        return Err(Error::corrupt("invalid RAR 1.5 match"));
                    }
                    output.window.copy(m.distance, m.length);
                }
            }
        }
        Ok(())
    }

    /// A leading 1 selects the more likely of a literal and a long match.
    /// 01 selects the other and 00 gives the short match family.
    fn token(&mut self, input: &mut BitInput, codes: &Codes) -> Result<Token> {
        if self.escaped {
            return self.literal(input, codes);
        }
        let predicted = self.flag(input, codes)?;
        if !predicted && !self.flag(input, codes)? {
            self.literal_count = 0;
            return self.short(input, codes);
        }
        let long = predicted == (self.scores[1] > self.scores[0]);
        if long {
            self.literal_count = 0;
            self.score(1);
            self.long(input, codes)
        } else {
            self.literal(input, codes)
        }
    }

    fn flag(&mut self, input: &mut BitInput, codes: &Codes) -> Result<bool> {
        // The sentinel bit tells when the flag byte has been exhausted.
        if self.flag_queue == 1 {
            let rank = codes.ranks[2].read(input)?;
            let byte = self.flags.promote(rank)?.wrapping_neg();
            self.flag_queue = 0x100 | u16::from(byte.reverse_bits());
        }
        let bit = self.flag_queue & 1;
        self.flag_queue >>= 1;
        Ok(bit != 0)
    }

    fn score(&mut self, event: usize) {
        self.scores[event] += 16;
        if self.scores[event] > 255 {
            self.scores[1 - event] /= 2;
            self.scores[event] = 144;
        }
    }

    fn literal(&mut self, input: &mut BitInput, codes: &Codes) -> Result<Token> {
        let table =
            [0xe00, 0x3600, 0x5e00, 0x7600].partition_point(|&cut| cut <= self.literal_rank);
        let symbol = codes.ranks[table].read(input)?;
        let rank = if !self.escaped {
            self.literal_count = self.literal_count.saturating_add(1);
            self.escaped = self.literal_count > 16 && self.flag_queue == 1;
            symbol & 255
        } else if let Some(rank) = symbol.checked_sub(1) {
            rank
        } else if input.bits(1)? == 1 {
            self.literal_count = 0;
            self.escaped = false;
            return Ok(Token::Control);
        } else {
            let length = 3 + input.bits(1)? as usize;
            let distance = (codes.ranks[2].read(input)? << 5) | input.bits(5)? as usize;
            return Ok(Token::Copy(Match { length, distance }));
        };
        self.score(0);
        update(&mut self.literal_rank, rank, 8);
        self.literals.promote(rank).map(Token::Literal)
    }

    fn remember(&mut self, distance: usize, length: usize) -> Token {
        self.history.rotate_right(1);
        self.history[0] = distance;
        self.last = Match { distance, length };
        Token::Copy(self.last)
    }

    fn long(&mut self, input: &mut BitInput, codes: &Codes) -> Result<Token> {
        let base = match self.long_length {
            0..64 => {
                let zeros = input.peek()?.leading_zeros();
                if zeros >= 8 {
                    input.skip(8);
                    input.bits(8)? as usize
                } else {
                    input.skip(zeros + 1);
                    zeros as usize
                }
            }
            64..122 => codes.lengths[0].read(input)?,
            _ => codes.lengths[1].read(input)?,
        };
        let table = [0x700, 0x2900].partition_point(|&cut| cut <= self.distance_rank);
        let rank = codes.ranks[table].read(input)?;
        let distance = (usize::from(self.high.promote(rank)?) << 7) | input.bits(7)? as usize;
        let length =
            3 + base + usize::from(distance >= self.far) + 8 * usize::from(distance <= 256);

        // The threshold applies to the *next* match and uses the sums
        // from before this one.
        let near = distance <= self.far;
        self.far = if self.nearby > 0xb0 || (self.literal_rank >= 0x2a00 && self.long_length < 64) {
            0x7f00
        } else {
            0x2001
        };
        update(&mut self.long_length, base, 5);
        update(&mut self.distance_rank, rank, 8);
        match base {
            0 if near => update(&mut self.nearby, 1, 8),
            1 | 4 => {}
            _ => self.nearby = self.nearby.saturating_sub(1),
        }
        Ok(self.remember(distance, length))
    }

    fn short(&mut self, input: &mut BitInput, codes: &Codes) -> Result<Token> {
        if self.repeats == 2 {
            if input.bits(1)? != 0 {
                return Ok(Token::Copy(self.last));
            }
            self.repeats = 0;
        }
        let symbol = self.short_symbol(input)?;
        if symbol == 9 {
            self.repeats += 1;
            return Ok(Token::Copy(self.last));
        }
        self.repeats = 0;
        match symbol {
            0..=8 => {
                update(&mut self.short_length, symbol, 4);
                let rank = codes.ranks[2].read(input)? & 255;
                let distance = 1 + usize::from(self.near[rank]);
                self.near.swap(rank, rank.saturating_sub(1));
                Ok(self.remember(distance, symbol + 2))
            }
            10..=13 => {
                let base = codes.lengths[0].read(input)?;
                if symbol == 10 && base == 255 {
                    self.extra_distance = !self.extra_distance;
                    return Ok(Token::Control);
                }
                let distance = self.history[symbol - 10];
                let length =
                    2 + base + usize::from(distance > 256) + usize::from(distance >= self.far);
                Ok(self.remember(distance, length))
            }
            _ => {
                // The far distance is remembered for exact repeats only.
                let length = 5 + codes.lengths[1].read(input)?;
                let distance = 0x8000 + input.bits(15)? as usize;
                self.last = Match { distance, length };
                Ok(Token::Copy(self.last))
            }
        }
    }

    /// Non-canonical short-match prefixes. Codes 10 to 13 begin with
    /// 100 and name the four recent distances. Leading one bits
    /// encode longer and longer matches.
    fn short_symbol(&self, input: &mut BitInput) -> Result<usize> {
        let byte = (input.peek()? >> 56) as u8;
        let wide = self.short_length >= 37;
        let (symbol, bits) = match byte {
            0..=127 if !wide => (0, 1),
            0..=63 => (0, 2),
            64..=127 => ((byte >> 5) as usize - 1, 3),
            128..=143 => (10, 4),
            144..=151 => (11, 5),
            152..=159 => (12 + usize::from(byte >= 156), 6),
            160..=191 if !self.extra_distance => (if wide { 3 } else { 1 }, 3),
            160..=175 => (if wide { 3 } else { 1 }, 4),
            176..=191 => (14, 4),
            192..=207 => (9, 4),
            208..=223 => (if wide { 4 } else { 2 }, 4),
            _ => {
                let n = byte.leading_ones();
                let value = (n + if wide { 2 } else { 0 }).min(8);
                (value as usize, (n + 1).min(if wide { 6 } else { 8 }))
            }
        };
        input.skip(bits);
        Ok(symbol)
    }
}
