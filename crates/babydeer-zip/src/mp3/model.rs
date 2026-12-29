//! The 31-bit arithmetic coder and adaptive models of WinZip method 94.
//! Adapted from wzmp3_core, wzmp3_binary and wzmp3_ppm (MIT-0, see mod.rs).
//! [WZ-MP3 source](https://github.com/johnsonjh/infozip-av/tree/dbaf78b0ab418e5174264764c49ed044733cb1de/unzip60/wzmp3-src)

use super::{bad, memory};
use babydeer_core::{Ctx, Error, Limits, Result};
use std::collections::HashMap;

pub(super) struct Range<'a> {
    bytes: &'a [u8],
    pos: u64,
    lo: u32,
    hi: u32,
    tag: u32,
    ctx: &'a Ctx,
    limits: Limits,
    used: u64,
    calls: u8,
}

impl<'a> Range<'a> {
    pub fn new(bytes: &'a [u8], ctx: &'a Ctx, limits: Limits) -> Result<Self> {
        if bytes.is_empty() {
            return Err(bad());
        }
        let mut r = Self {
            bytes,
            pos: 0,
            lo: 0,
            hi: 0x7fffffff,
            tag: 0,
            ctx,
            limits,
            used: 0,
            calls: 0,
        };
        for _ in 0..31 {
            r.tag = (r.tag << 1) | r.bit()?;
        }
        Ok(r)
    }

    pub fn charge(&mut self, n: u64) -> Result<()> {
        self.used = self.used.checked_add(n).ok_or_else(memory)?;
        self.limits.check_decoder_memory(self.used)
    }

    pub fn checkpoint(&self) -> Result<()> {
        self.ctx.check_cancelled()
    }

    pub fn finish(&self) -> Result<()> {
        if self.pos.div_ceil(8) < self.bytes.len() as u64 {
            return Err(bad());
        }
        self.checkpoint()
    }

    // The tag may read ahead by at most its own width in zero bits.
    fn bit(&mut self) -> Result<u32> {
        let i = self.pos;
        self.pos = i.checked_add(1).ok_or_else(bad)?;
        match self.bytes.get(usize::try_from(i / 8).map_err(|_| bad())?) {
            Some(&b) => Ok(u32::from((b >> (7 - i % 8)) & 1)),
            None if i.saturating_sub((self.bytes.len() as u64).saturating_mul(8)) < 31 => Ok(0),
            None => Err(Error::truncated("incomplete WinZip MP3 range stream")),
        }
    }

    fn count(&mut self, scale: u32) -> Result<u32> {
        self.calls = self.calls.wrapping_add(1);
        if self.calls & 63 == 0 {
            self.checkpoint()?;
        }
        if scale == 0 || scale >= 1 << 29 || !(self.lo..=self.hi).contains(&self.tag) {
            return Err(bad());
        }
        let q = (self.hi - self.lo + 1) / scale;
        let n = (self.tag - self.lo).checked_div(q).ok_or_else(bad)?;
        if n >= scale {
            return Err(bad());
        }
        Ok(n)
    }

    fn remove(&mut self, scale: u32, low: u32, high: u32) -> Result<()> {
        if low >= high || high > scale {
            return Err(bad());
        }
        // count() checked the scale. The new interval lies inside the old
        // one, whose upper endpoint never exceeds 2^31 - 1.
        let q = (self.hi - self.lo + 1) / scale;
        self.hi = self.lo + q * high - 1;
        self.lo += q * low;
        if !(self.lo..=self.hi).contains(&self.tag) {
            return Err(bad());
        }
        loop {
            let offset = if self.hi < 1 << 30 {
                0
            } else if self.lo >= 1 << 30 {
                1 << 30
            } else if self.lo >= 1 << 29 && self.hi < 3 << 29 {
                1 << 29
            } else {
                return Ok(());
            };
            self.lo = (self.lo - offset) << 1;
            self.hi = ((self.hi - offset) << 1) | 1;
            self.tag = ((self.tag - offset) << 1) | self.bit()?;
        }
    }
}

pub(super) struct Binary<const N: usize>([[u16; 2]; N]);

impl<const N: usize> Default for Binary<N> {
    fn default() -> Self {
        Self([[1; 2]; N])
    }
}

fn halve(pair: &mut [u16; 2]) {
    for n in pair {
        *n = (*n / 2).max(1);
    }
}

impl<const N: usize> Binary<N> {
    pub fn flush(&mut self) {
        self.0.iter_mut().for_each(halve);
    }
    pub fn read(&mut self, r: &mut Range<'_>, key: usize) -> Result<usize> {
        let pair = self.0.get_mut(key).ok_or_else(bad)?;
        let [a, b] = pair.map(u32::from);
        let symbol = usize::from(r.count(a + b)? >= a);
        if symbol == 0 {
            r.remove(a + b, 0, a)?;
        } else {
            r.remove(a + b, a, a + b)?;
        }
        let n = pair.get_mut(symbol).ok_or_else(bad)?;
        *n += 1;
        if *n >= 511 {
            halve(pair);
        }
        Ok(symbol)
    }
}

impl Binary<16> {
    pub fn next(&mut self, r: &mut Range<'_>, history: &mut usize) -> Result<usize> {
        let bit = self.read(r, *history)?;
        *history = ((*history << 1) | bit) & 15;
        Ok(bit)
    }
}

/// Contexts are supplied in full with each symbol. A leading 1 distinguishes
/// a short context from a longer one with leading zeros.
pub(super) struct Model {
    alphabet: usize,
    rows: HashMap<u32, Vec<u16>>,
}

impl Model {
    pub fn new(alphabet: usize) -> Self {
        Self {
            alphabet,
            rows: HashMap::new(),
        }
    }
    pub fn flush(&mut self) {
        for row in self.rows.values_mut() {
            for n in row {
                *n /= 2;
            }
        }
    }

    pub fn read(&mut self, r: &mut Range<'_>, context: &[usize]) -> Result<usize> {
        if context.len() > 3 {
            return Err(bad());
        }
        let mut key = 0;
        for &c in context {
            if c >= 1024 {
                return Err(bad());
            }
            key = (key << 10) | c as u32;
        }
        let row_key = |order: usize| {
            let head = 1u32 << (10 * order);
            head | (key & (head - 1))
        };
        let mut excluded = [false; 289];
        let mask = excluded.get_mut(..self.alphabet).ok_or_else(bad)?;
        let mut available = self.alphabet as u32;
        let mut chosen = None;
        for order in (0..=context.len()).rev() {
            let Some(row) = self.rows.get(&row_key(order)) else {
                continue;
            };
            let before = available;
            let mut largest = 0;
            let mut total = 0;
            for (&v, &skip) in row.iter().zip(mask.iter()) {
                largest = largest.max(u32::from(v));
                if v > 0 && !skip {
                    total += u32::from(v);
                    available -= 1;
                }
            }
            if total == 0 {
                continue;
            }
            let escape = if available == 0 {
                0
            } else {
                available * (before - available) / (before * largest) + 1
            };
            let scale = total + escape;
            let count = r.count(scale)?;
            if count >= total {
                r.remove(scale, total, scale)?;
                for (&v, skip) in row.iter().zip(mask.iter_mut()) {
                    *skip |= v != 0;
                }
                continue;
            }
            let mut start = 0;
            for (sym, (&v, &skip)) in row.iter().zip(mask.iter()).enumerate().rev() {
                if skip {
                    continue;
                }
                let end = start + u32::from(v);
                if count < end {
                    r.remove(scale, start, end)?;
                    chosen = Some((sym, order));
                    break;
                }
                start = end;
            }
            break;
        }
        let (symbol, start) = if let Some(pair) = chosen {
            pair
        } else {
            let n = r.count(available)?;
            r.remove(available, n, n + 1)?;
            let (sym, _) = mask
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, v)| !**v)
                .nth(n as usize)
                .ok_or_else(bad)?;
            (sym, 0)
        };
        for order in start..=context.len() {
            let key = row_key(order);
            if !self.rows.contains_key(&key) {
                // Include hash buckets, growth and allocator overhead.
                r.charge(160 + 2 * self.alphabet as u64)?;
                self.rows.try_reserve(1).map_err(|_| memory())?;
                self.rows.insert(key, vec![0; self.alphabet]);
            }
            let row = self.rows.get_mut(&key).ok_or_else(bad)?;
            let n = row.get_mut(symbol).ok_or_else(bad)?;
            *n += 1;
            if *n >= 511 {
                for v in row {
                    *v /= 2;
                }
            }
        }
        Ok(symbol)
    }
}
