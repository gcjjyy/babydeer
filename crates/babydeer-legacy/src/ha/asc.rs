//! HA ASC. LZ77 with arithmetic codes for literals, distances and lengths.
//! Models adapted from [unarc-rs](https://github.com/mkrueger/unarc-rs)
//! 0.7.2, MIT, Mike Krüger. Output is streamed through a bounded history.

use super::arithmetic::Decoder;
use crate::unpack::{Step, corrupt};
use std::{
    collections::VecDeque,
    io::{self, Read},
};

const WINDOW: usize = 31_200;

/// Frequencies of symbols in increasing order. The tables are small (at most 256).
struct Table<const N: usize> {
    counts: [u32; N],
    total: u32,
}

impl<const N: usize> Table<N> {
    fn new(count: u32) -> Self {
        Self {
            counts: [count; N],
            total: count * N as u32,
        }
    }

    fn symbol(
        &self,
        decoder: &mut Decoder<impl Read>,
        value: u32,
        total: u32,
    ) -> io::Result<usize> {
        let mut start = 0;
        for (i, count) in self.counts.iter().enumerate() {
            let end = start + count;
            if value < end {
                decoder.take(start, end, total)?;
                return Ok(i);
            }
            start = end;
        }
        Err(corrupt("invalid HA ASC symbol"))
    }

    fn add(&mut self, index: usize, amount: u32, limit: u32) {
        self.counts[index] += amount;
        self.total += amount;
        if self.total >= limit {
            self.total = 0;
            for count in &mut self.counts {
                if *count > 1 {
                    *count /= 2;
                }
                self.total += *count;
            }
        }
    }
}

/// Previously unseen symbols use a second alphabet reached by an escape code.
/// A new symbol makes its neighbours more likely to appear for the first time.
struct Model<const N: usize> {
    known: Table<N>,
    novel: Table<N>,
    escape: u32,
    step: u32,
    radius: usize,
    limit: u32,
}

impl<const N: usize> Model<N> {
    fn new(step: u32, radius: usize, limit: u32) -> Self {
        Self {
            known: Table::new(0),
            novel: Table::new(1),
            escape: step,
            step,
            radius,
            limit,
        }
    }

    fn next(&mut self, decoder: &mut Decoder<impl Read>) -> io::Result<usize> {
        let total = self.known.total + self.escape;
        let value = decoder.threshold(total)?;
        let symbol = if value < self.known.total {
            self.known.symbol(decoder, value, total)?
        } else {
            decoder.take(self.known.total, total, total)?;
            let choices = self.novel.total;
            let code = decoder.threshold(choices)?;
            let index = self.novel.symbol(decoder, code, choices)?;
            self.novel.total -= std::mem::take(&mut self.novel.counts[index]);
            self.escape = if self.novel.total > 0 {
                self.escape + self.step
            } else {
                0
            };
            for i in index.saturating_sub(self.radius)..(index + self.radius).min(N - 1) {
                if self.novel.counts[i] > 0 {
                    self.novel.add(i, 1, self.limit);
                }
            }
            index
        };
        self.known.add(symbol, self.step, self.limit);
        if self.known.counts[symbol] == self.step * 3 {
            // For lengths a step is eight, but the minimum weight is one.
            self.escape = self.escape.saturating_sub(self.step).max(1);
        }
        Ok(symbol)
    }
}

pub(super) struct Asc<R> {
    coder: Decoder<R>,
    history: VecDeque<u8>,
    kinds: [[u32; 2]; 4],
    recent: usize,
    literals: Model<256>,
    lengths: Model<64>,
    distances: Table<16>,
    active: usize,
}

impl<R: Read> Asc<R> {
    pub fn new(input: R) -> io::Result<Self> {
        Ok(Self {
            coder: Decoder::new(input)?,
            history: VecDeque::with_capacity(WINDOW),
            kinds: [[40; 2]; 4],
            recent: 0,
            literals: Model::new(1, 8, 1000),
            lengths: Model::new(8, 4, 6000),
            distances: Table::new(0),
            active: 0,
        })
    }

    fn emit(&mut self, byte: u8, out: &mut Vec<u8>) {
        if self.history.len() == WINDOW {
            self.history.pop_front();
        }
        self.history.push_back(byte);
        out.push(byte);
    }

    fn distance(&mut self) -> io::Result<usize> {
        let available = self.history.len();
        if available == 0 {
            return Err(corrupt("HA ASC match without history"));
        }
        while self.active < 16 && (self.active == 0 || 1 << (self.active - 1) < available) {
            self.distances.add(self.active, 24, 6000);
            self.active += 1;
        }
        let total = self.distances.total;
        let value = self.coder.threshold(total)?;
        let group = self.distances.symbol(&mut self.coder, value, total)?;
        self.distances.add(group, 24, 6000);
        if group < 2 {
            return Ok(group + 1);
        }
        let base = 1 << (group - 1);
        let count = base.min(available - base);
        Ok(base + 1 + self.coder.uniform(count as u32)? as usize)
    }
}

impl<R: Read> Step for Asc<R> {
    fn step(&mut self, out: &mut Vec<u8>) -> io::Result<bool> {
        // The two preceding choices of literal or match select this model.
        let counts = &mut self.kinds[self.recent];
        let total = counts[0] + counts[1];
        let value = self.coder.threshold(total + 1)?;
        if value == total {
            return Ok(false);
        }
        let kind = usize::from(value >= counts[0]);
        let start = if kind == 0 { 0 } else { counts[0] };
        self.coder.take(start, start + counts[kind], total + 1)?;
        counts[kind] += 40;
        if total >= 6000 {
            for count in counts {
                *count = (*count / 2).max(1);
            }
        }
        self.recent = (2 * self.recent + kind) & 3;
        if kind == 0 {
            let byte = self.literals.next(&mut self.coder)? as u8;
            self.emit(byte, out);
        } else {
            let distance = self.distance()?;
            let length = match self.lengths.next(&mut self.coder)? {
                15 => 786,
                group @ 16.. => 18 + (group - 16) * 16 + self.coder.uniform(16)? as usize,
                length => 3 + length,
            };
            for _ in 0..length {
                let byte = self
                    .history
                    .get(self.history.len() - distance)
                    .copied()
                    .ok_or_else(|| corrupt("invalid HA ASC distance"))?;
                self.emit(byte, out);
            }
        }
        Ok(true)
    }
}
