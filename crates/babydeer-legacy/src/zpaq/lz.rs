//! The transforms a block goes through before it is modelled or stored. The
//! formats are described where they are undone, in [`super::post`].
//!
//! Ported from `LZBuffer` in libzpaq by Matt Mahoney (public domain,
//! <https://mattmahoney.net/zpaq/>). The search for matches, their evaluation
//! and thereby the output are the same.

use babydeer_core::Result;

use super::{
    method::{Kind, Method},
    sort::sort_suffixes,
    vm::Budget,
};

const MAX_MATCH: usize = 3 << 14;
const MAX_LITERALS: usize = 1 << 12;

/// Prepare a block for compression with `method`.
pub fn transform(mut data: Vec<u8>, method: &Method, budget: &Budget) -> Result<Vec<u8>> {
    if method.transform.e8e9 {
        e8e9(&mut data);
    }
    let coded = match method.transform.kind {
        Kind::None => return Ok(data),
        Kind::Bwt { .. } => return Ok(bwt(&data)),
        Kind::BitLz { low_bits } => {
            let mut codes = BitCodes {
                low_bits: low_bits.into(),
                ..BitCodes::default()
            };
            find_matches(&data, method, &mut codes, budget)?;
            codes.finish()
        }
        Kind::ByteLz { min } => {
            let mut codes = ByteCodes {
                min: min.into(),
                out: Vec::new(),
            };
            find_matches(&data, method, &mut codes, budget)?;
            codes.out
        }
    };
    Ok(coded)
}

/// Make the operands of x86 calls and jumps absolute, last one first.
fn e8e9(data: &mut [u8]) {
    for at in (0..data.len().saturating_sub(4)).rev() {
        if let Some([op, a, b, c, d]) = data.get_mut(at..at + 5)
            && *op & 0xfe == 0xe8
            && d.wrapping_add(1) & 0xfe == 0
        {
            let target = u32::from_le_bytes([*a, *b, *c, 0]).wrapping_add(at as u32);
            [*a, *b, *c, _] = target.to_le_bytes();
        }
    }
}

fn bwt(data: &[u8]) -> Vec<u8> {
    let order = sort_suffixes(data);
    let mut out = Vec::with_capacity(data.len() + 5);
    // The empty suffix comes first.
    out.push(data.last().copied().unwrap_or(255));
    let mut index = 0u32;
    for (i, &start) in order.iter().enumerate() {
        out.push(match start {
            0 => {
                index = i as u32 + 1;
                255
            }
            _ => data[start as usize - 1],
        });
    }
    out.extend(index.to_le_bytes());
    out
}

/// Writes LZ77 codes.
trait Codes {
    fn literals(&mut self, bytes: &[u8]);
    fn copy(&mut self, len: usize, distance: usize);
    /// How much longer matches at this distance have to be to be worthwhile.
    fn extra_cost(&self, distance: usize) -> usize;
}

#[derive(Debug, Default)]
struct BitCodes {
    low_bits: u32,
    out: Vec<u8>,
    bits: u64,
    count: u32,
}

impl BitCodes {
    /// Up to 32 bits.
    #[inline]
    fn put(&mut self, value: u32, count: u32) {
        self.bits |= u64::from(value) << self.count;
        self.count += count;
        if self.count >= 32 {
            self.out
                .extend_from_slice(&(self.bits as u32).to_le_bytes());
            self.bits >>= 32;
            self.count -= 32;
        }
    }

    /// The bits of `value` below its highest one, down to `lowest`.
    #[inline]
    fn number(&mut self, value: u32, lowest: u32) {
        for shift in (lowest..value.ilog2()).rev() {
            self.put(1 | (value >> shift & 1) << 1, 2);
        }
        self.put(0, 1);
    }

    fn finish(mut self) -> Vec<u8> {
        let bytes = self.count.div_ceil(8) as usize;
        self.out
            .extend_from_slice(&self.bits.to_le_bytes()[..bytes]);
        self.out
    }
}

impl Codes for BitCodes {
    fn literals(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.put(0, 2);
        self.number(bytes.len() as u32, 0);
        let (words, rest) = bytes.as_chunks();
        for word in words {
            self.put(u32::from_le_bytes(*word), 32);
        }
        for &byte in rest {
            self.put(byte.into(), 8);
        }
    }

    fn copy(&mut self, len: usize, distance: usize) {
        let value = distance as u32 + (1 << self.low_bits) - 1;
        let high = value >> self.low_bits;
        let bits = high.ilog2();
        self.put(((bits + 8) / 8) | ((bits % 8) << 2), 5);
        self.number(len as u32, 2);
        self.put(len as u32 & 3, 2);
        self.put(value & ((1 << self.low_bits) - 1), self.low_bits);
        self.put(high & ((1 << bits) - 1), bits);
    }

    fn extra_cost(&self, _distance: usize) -> usize {
        0
    }
}

#[derive(Debug)]
struct ByteCodes {
    min: usize,
    out: Vec<u8>,
}

impl Codes for ByteCodes {
    fn literals(&mut self, bytes: &[u8]) {
        for run in bytes.chunks(64) {
            self.out.push(run.len() as u8 - 1);
            self.out.extend_from_slice(run);
        }
    }

    fn copy(&mut self, len: usize, distance: usize) {
        let offset = (distance as u32 - 1).to_be_bytes();
        let skipped = match distance - 1 {
            0..=0xffff => 2,
            0x1_0000..=0xff_ffff => 1,
            _ => 0,
        };
        let mut left = len;
        while left > 0 {
            // Do not leave less than the shortest match for the end.
            let n = if left > self.min * 2 + 63 {
                self.min + 63
            } else if left > self.min + 63 {
                left - self.min
            } else {
                left
            };
            self.out
                .push((3 - skipped as u8) << 6 | (n - self.min) as u8);
            self.out.extend_from_slice(&offset[skipped..]);
            left -= n;
        }
    }

    fn extra_cost(&self, distance: usize) -> usize {
        usize::from(distance >= 1 << 16) + usize::from(distance >= 1 << 24)
    }
}

/// The best match for the current position.
#[derive(Debug, Clone, Copy)]
struct Match {
    /// Where the earlier occurrence starts.
    at: usize,
    /// Length including `literals` bytes in front that may differ.
    len: usize,
    literals: usize,
    /// Roughly how many bits it saves.
    score: i32,
}

fn find_matches(
    data: &[u8],
    method: &Method,
    codes: &mut impl Codes,
    budget: &Budget,
) -> Result<()> {
    let min = usize::from(method.min_match);
    // With a table of this size a suffix array is used instead of hashing.
    let mut finder = if method.table >= method.size + 21 {
        Finder::Sorted(Sorted::new(data, method))
    } else {
        Finder::Hashed(Hashed::new(method))
    };
    let mut at = 0;
    // Start of the literals not written yet.
    let mut pending = 0;
    let mut check = 0;
    while at < data.len() {
        if at >= check {
            budget.check_cancelled()?;
            check = at + (1 << 18);
        }
        let none = Match {
            at: 0,
            len: min - 1,
            literals: 0,
            score: 0,
        };
        let best = match &finder {
            Finder::Hashed(finder) => finder.find(data, at, at > pending, none),
            Finder::Sorted(finder) => finder.find(data, at, at > pending, none),
        };
        let distance = at - best.at.min(at);
        let len = best.len - best.literals;
        let step = if best.score > 0 && len >= min + codes.extra_cost(distance) {
            codes.literals(&data[pending..at + best.literals]);
            codes.copy(len, distance);
            pending = at + best.len;
            best.len
        } else {
            1
        };
        match &mut finder {
            Finder::Hashed(finder) => finder.advance(data, at, step),
            Finder::Sorted(finder) => finder.advance(at + step),
        }
        at += step;
        if at - pending >= MAX_LITERALS {
            codes.literals(&data[pending..at]);
            pending = at;
        }
    }
    codes.literals(&data[pending..]);
    Ok(())
}

enum Finder {
    Hashed(Hashed),
    Sorted(Sorted),
}

/// Number of bits needed to write a distance.
fn bits(distance: usize) -> i32 {
    (usize::BITS - distance.leading_zeros()) as i32
}

/// How many bytes are the same at `a` and `b`, which is behind `a`.
#[inline]
fn common_len(data: &[u8], a: usize, b: usize) -> usize {
    let max = MAX_MATCH.min(data.len() - b);
    let (a, b) = (&data[a..a + max], &data[b..b + max]);
    let (words_a, words_b) = (a.as_chunks::<8>().0, b.as_chunks::<8>().0);
    for (i, (x, y)) in words_a.iter().zip(words_b).enumerate() {
        let difference = u64::from_le_bytes(*x) ^ u64::from_le_bytes(*y);
        if difference != 0 {
            return i * 8 + difference.trailing_zeros() as usize / 8;
        }
    }
    let done = words_a.len() * 8;
    let rest = a[done..].iter().zip(&b[done..]);
    done + rest.take_while(|(x, y)| x == y).count()
}

/// Finds earlier occurrences of the next few bytes with a hash table.
struct Hashed {
    /// Positions, with some bits of the fourth byte in the low bits.
    table: Vec<u32>,
    check_bits: u32,
    min: usize,
    shift: u32,
    /// Number of candidates - 1.
    bucket: usize,
    hash: u32,
}

impl Hashed {
    fn new(method: &Method) -> Self {
        Hashed {
            table: vec![0; 1 << method.table],
            check_bits: 12 - u32::from(method.size),
            min: method.min_match.into(),
            shift: u32::from((method.table - 1) / method.min_match + 1),
            bucket: (1 << method.search) - 1,
            hash: 0,
        }
    }

    #[inline]
    fn find(&self, data: &[u8], at: usize, pending: bool, mut best: Match) -> Match {
        let Some(&fourth) = data.get(at + 3) else {
            return best;
        };
        let mask = (1 << self.check_bits) - 1;
        let check = u32::from(fourth) & mask;
        let start = self.hash as usize & !self.bucket;
        let Some(candidates) = self.table.get(start..=start + self.bucket) else {
            return best;
        };
        for k in 0..=self.bucket {
            let entry = candidates[self.hash as usize & self.bucket ^ k];
            if entry == 0 || entry & mask != check {
                continue;
            }
            let candidate = (entry >> self.check_bits) as usize;
            if candidate >= at
                || at + best.len > data.len()
                || data[candidate + best.len - 1] != data[at + best.len - 1]
            {
                continue;
            }
            let len = common_len(data, candidate, at);
            let score = len as i32 * 8 - bits(at - candidate) - 2 * i32::from(pending) - 11;
            if score > best.score {
                best = Match {
                    at: candidate,
                    len,
                    literals: 0,
                    score,
                };
            }
            if best.len >= 128 {
                break;
            }
        }
        best
    }

    #[inline]
    fn advance(&mut self, data: &[u8], at: usize, step: usize) {
        let mask = (1 << self.check_bits) - 1;
        let table_mask = self.table.len() as u32 - 1;
        // The last few positions are not worth it.
        let end = (at + step).min(data.len().saturating_sub(self.min + 4));
        for i in at..end {
            let slot = ((i as u32).wrapping_mul(1_234_547) >> 19) as usize & self.bucket;
            self.table[self.hash as usize ^ slot] =
                (i as u32) << self.check_bits | u32::from(data[i + 3]) & mask;
            let next = (u32::from(data[i + self.min]) + 1).wrapping_mul(123_456_791);
            self.hash = (self.hash.wrapping_mul(5) << self.shift).wrapping_add(next) & table_mask;
        }
    }
}

/// Finds the most similar earlier strings among the neighbours of the current
/// one in the list of all suffixes.
struct Sorted {
    order: Vec<u32>,
    /// Where a part of the suffixes is in `order`, by the low bits of their
    /// positions. Covers the part of the data that is being encoded.
    places: Vec<u32>,
    look_ahead: usize,
    /// Neighbours to look at in each direction.
    reach: usize,
    min: usize,
}

impl Sorted {
    fn new(data: &[u8], method: &Method) -> Self {
        let mut sorted = Sorted {
            order: sort_suffixes(data),
            places: vec![0; 1 << 17 << method.size],
            look_ahead: method.look_ahead.into(),
            reach: (1 << method.search) - 1,
            min: method.min_match.into(),
        };
        sorted.advance(0);
        sorted
    }

    fn advance(&mut self, at: usize) {
        let mask = self.places.len() - 1;
        let place = self.places[at & mask] as usize;
        if at < self.order.len() && self.order[place] as usize != at {
            for (place, &start) in self.order.iter().enumerate() {
                if start as usize & !mask == at & !mask {
                    self.places[start as usize & mask] = place as u32;
                }
            }
        }
    }

    fn find(&self, data: &[u8], at: usize, pending: bool, mut best: Match) -> Match {
        let mask = self.places.len() - 1;
        for ahead in 0..=self.look_ahead {
            let place = self.places[(at + ahead) & mask] as usize;
            if self.order[place] as usize != at + ahead {
                continue;
            }
            for forward in [false, true] {
                for k in 1..=self.reach {
                    let neighbour = if forward {
                        place + k
                    } else {
                        place.wrapping_sub(k)
                    };
                    let Some(&start) = self.order.get(neighbour) else {
                        continue;
                    };
                    let candidate = (start as usize).wrapping_sub(ahead);
                    if candidate >= at {
                        continue;
                    }
                    let len = ahead + common_len(data, candidate + ahead, at + ahead);
                    let len = len.min(MAX_MATCH);
                    let mut literals = ahead;
                    while literals > 0 && data[candidate + literals - 1] == data[at + literals - 1]
                    {
                        literals -= 1;
                    }
                    let mut score = (len - literals) as i32 * 8
                        - bits(at - candidate)
                        - 4 * i32::from(!pending && literals > 0)
                        - 11;
                    for _ in 0..ahead {
                        score = score * 5 / 8;
                    }
                    if score > best.score {
                        best = Match {
                            at: candidate,
                            len,
                            literals,
                            score,
                        };
                    }
                    if len < best.len || len < self.min || len > 255 {
                        break;
                    }
                }
            }
            if best.score <= 0 || best.len < self.min {
                break;
            }
        }
        best
    }
}
