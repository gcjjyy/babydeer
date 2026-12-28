//! HA HSC, a prediction by partial matching model of order four.
//! Adapted from [unarc-rs](https://github.com/mkrueger/unarc-rs) 0.7.2,
//! MIT, Mike Krüger. Each context keeps its symbols in insertion order.
//! A bounded pool and its recycling order are part of the format.

use super::arithmetic::Decoder;
use crate::unpack::{Step, corrupt};
use std::{
    collections::HashMap,
    io::{self, Read},
};

const CONTEXTS: usize = 10_000;
const EXTRA: usize = 32_760 - CONTEXTS;
const ORDER: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    order: usize,
    suffix: u32,
}

#[derive(Default)]
struct Context {
    key: Option<Key>,
    newer: usize,
    older: usize,
    total: u32,
    symbols: Vec<(u8, u32)>,
    scale: u8,
}

impl Context {
    /// An escape drops the oldest byte of history. Symbols already tried
    /// in a longer context are excluded from the shorter ones.
    fn decode(
        &self,
        coder: &mut Decoder<impl Read>,
        excluded: &mut [bool; 256],
        bias: &mut u8,
        streak: &mut u8,
    ) -> io::Result<Option<u8>> {
        let mut rare = 0;
        let mut total = 0;
        for &(byte, count) in &self.symbols {
            if !excluded[usize::from(byte)] {
                total += count;
                rare += u32::from(count < 3);
            }
        }
        let n = self.symbols.len() as u32;
        let escape = if self.total == 1 {
            1 + u32::from(*bias >= 16)
        } else if n == 256 {
            1
        } else if n > 1 && 2 * n >= self.total {
            (rare * 2 * n / self.total + if n == self.total { n / 2 } else { 0 }).max(1)
        } else {
            rare.max(1)
        };
        let weight = match *streak {
            10 if total <= 4 => 4,
            5.. => 2,
            _ => 1,
        };
        let limit = total * weight + escape;
        let value = coder.threshold(limit)?;
        let mut low = 0;
        for &(byte, count) in &self.symbols {
            if excluded[usize::from(byte)] {
                continue;
            }
            let high = low + count * weight;
            if value < high {
                coder.take(low, high, limit)?;
                if self.total == 1 {
                    *bias = bias.saturating_sub(1);
                }
                *streak = (*streak + 1).min(10);
                return Ok(Some(byte));
            }
            low = high;
        }
        coder.take(low, limit, limit)?;
        if self.total == 1 {
            *bias = (*bias + 1).min(32);
        }
        for &(byte, _) in &self.symbols {
            excluded[usize::from(byte)] = true;
        }
        *streak = 0;
        Ok(None)
    }

    fn record(&mut self, byte: u8) {
        let count = if let Some((_, n)) = self.symbols.iter_mut().find(|(b, _)| *b == byte) {
            *n += 1;
            *n
        } else {
            self.symbols.push((byte, 1));
            1
        };
        self.total += 1;
        if 2 * count < self.total / self.symbols.len() as u32 {
            self.scale = self.scale.saturating_sub(1);
        } else if self.scale < 4 {
            self.scale += 1;
        }
        if self.scale == 0 || self.total >= 8000 {
            self.scale = self.scale.saturating_add(1);
            self.total = 0;
            for (_, freq) in &mut self.symbols {
                *freq = (*freq / 2).max(1);
                self.total += *freq;
            }
        }
    }

    /// Shrink a context by removing the rarest symbols. If none would
    /// survive in the first slot, keep the last one as its replacement.
    fn shrink(&mut self) -> usize {
        let before = self.symbols.len();
        let divisor = self
            .symbols
            .iter()
            .map(|&(_, freq)| freq)
            .min()
            .unwrap_or(0)
            + 1;
        let promoted = self
            .symbols
            .iter()
            .position(|&(_, freq)| freq >= divisor)
            .unwrap_or(before - 1);
        if promoted == before - 1 {
            self.symbols.drain(..promoted);
        } else {
            self.symbols.retain_mut(|(_, freq)| {
                *freq /= divisor;
                *freq > 0
            });
        }
        self.total = self.symbols.iter().map(|&(_, freq)| freq).sum();
        before - self.symbols.len()
    }
}

pub(super) struct Hsc<R> {
    coder: Decoder<R>,
    window: u32,
    slots: Vec<Context>,
    by_key: HashMap<Key, usize>,
    newest: usize,
    oldest: usize,
    reclaim: usize,
    spare: usize,
    order_four_left: usize,
    bias: [u8; ORDER + 1],
    streak: u8,
}

impl<R: Read> Hsc<R> {
    pub fn new(input: R) -> io::Result<Self> {
        let coder = Decoder::new(input)?;
        let slots = (0..CONTEXTS)
            .map(|i| Context {
                newer: i.saturating_sub(1),
                older: i + 1,
                ..Context::default()
            })
            .collect();
        Ok(Self {
            coder,
            slots,
            window: 0,
            by_key: HashMap::new(),
            newest: 0,
            oldest: CONTEXTS - 1,
            reclaim: 0,
            spare: EXTRA,
            order_four_left: CONTEXTS / 4,
            bias: [16, 15, 15, 15, 15],
            streak: 0,
        })
    }

    fn key(&self, order: usize) -> Key {
        let mask = ((1u64 << (8 * order)) - 1) as u32;
        Key {
            order,
            suffix: self.window & mask,
        }
    }

    /// Move a slot to the front of the list of most recently used contexts.
    /// Links and slot numbers are created solely by this decoder.
    fn touch(&mut self, id: usize) {
        if id == self.newest {
            return;
        }
        let newer = self.slots[id].newer;
        if id == self.oldest {
            self.oldest = newer;
        } else {
            let older = self.slots[id].older;
            self.slots[newer].older = older;
            self.slots[older].newer = newer;
        }
        self.slots[self.newest].newer = id;
        self.slots[id].older = self.newest;
        self.newest = id;
    }

    fn create(&mut self, order: usize, byte: u8) {
        let id = self.oldest;
        self.touch(id);
        let key = self.key(order);
        let context = &mut self.slots[id];
        if let Some(previous) = context.key.replace(key) {
            self.by_key.remove(&previous);
            self.spare += context.symbols.len() - 1;
            if previous.order == ORDER {
                self.order_four_left = self.order_four_left.saturating_sub(1);
            }
        }
        context.symbols = vec![(byte, 1)];
        context.total = 1;
        context.scale = 4;
        self.by_key.insert(key, id);
    }

    fn make_room(&mut self, active: &[usize]) -> io::Result<()> {
        for _ in 0..CONTEXTS {
            self.reclaim = (self.reclaim + 1) % CONTEXTS;
            let context = &mut self.slots[self.reclaim];
            if context.symbols.len() > 1 && !active.contains(&self.reclaim) {
                self.spare += context.shrink();
                return Ok(());
            }
        }
        Err(corrupt("HA HSC model exhausted"))
    }

    /// Below order zero, the remaining symbols and the end marker are
    /// equally likely, with the end marker last.
    fn uniform(&mut self, excluded: &[bool; 256]) -> io::Result<Option<u8>> {
        let choices = excluded.iter().filter(|&&skip| !skip).count() + 1;
        let pos = self.coder.uniform(choices as u32)? as usize;
        Ok((0..=255).filter(|&b| !excluded[usize::from(b)]).nth(pos))
    }
}

impl<R: Read> Step for Hsc<R> {
    fn step(&mut self, out: &mut Vec<u8>) -> io::Result<bool> {
        let mut excluded = [false; 256];
        let mut active = [0; ORDER + 1];
        let mut depth = 0;
        let mut missing = 0;
        let mut decoded = None;
        for order in (0..=ORDER).rev() {
            let Some(&id) = self.by_key.get(&self.key(order)) else {
                continue;
            };
            if depth == 0 {
                missing = order + 1;
            }
            active[depth] = id;
            depth += 1;
            decoded = self.slots[id].decode(
                &mut self.coder,
                &mut excluded,
                &mut self.bias[order],
                &mut self.streak,
            )?;
            if decoded.is_some() {
                self.touch(id);
                break;
            }
        }
        let mut known = decoded.is_some();
        let byte = match decoded {
            Some(byte) => byte,
            None => match self.uniform(&excluded)? {
                Some(byte) => byte,
                None => return Ok(false),
            },
        };
        for i in (0..depth).rev() {
            if !known {
                if self.spare == 0 {
                    self.make_room(&active[..=i])?;
                }
                self.spare -= 1;
            }
            self.slots[active[i]].record(byte);
            known = false;
        }
        let max = if self.order_four_left == 0 {
            ORDER - 1
        } else {
            ORDER
        };
        for order in (missing..=max).rev() {
            self.create(order, byte);
        }
        self.window = (self.window << 8) | u32::from(byte);
        out.push(byte);
        Ok(true)
    }
}
