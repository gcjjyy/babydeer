//! The context mixing model of a ZPAQ block.
//!
//! A model is a list of components. Each predicts the next bit from a context
//! or from the predictions of earlier components, and the last one has the final
//! word. The contexts are computed once per byte by the HCOMP program of the
//! block. Predictions are "stretched" probabilities, `64 ln(p / (1 - p))`, in
//! the range -2048 to 2047.
//!
//! | Type | Name  | Arguments                | Predicts from                     |
//! |------|-------|--------------------------|-----------------------------------|
//! | 1    | CONST | c                        | nothing                           |
//! | 2    | CM    | bits limit               | context → probability             |
//! | 3    | ICM   | bits                     | context → bit history → probability |
//! | 4    | MATCH | bits, bufbits            | what followed the last time       |
//! | 5    | AVG   | j k weight               | fixed average of two components   |
//! | 6    | MIX2  | bits j k rate mask       | adaptive average of two           |
//! | 7    | MIX   | bits j m rate mask       | adaptive sum of m components      |
//! | 8    | ISSE  | bits j                   | bit history adjusts component j   |
//! | 9    | SSE   | bits j start limit       | context and component j           |
//!
//! Encoder and decoder have to compute exactly the same predictions, so every
//! rounding below is part of the format. Ported from `Predictor` and
//! `StateTable` of libzpaq by Matt Mahoney (public domain,
//! <https://mattmahoney.net/zpaq/>); see also section 3 of the specification
//! (<https://mattmahoney.net/dc/zpaq206.pdf>).

use std::sync::OnceLock;

use babydeer_core::{Error, Result};

use super::vm::{Budget, Machine};

/// Length of a component description including its type; 0 if there is no such
/// component.
pub fn component_len(kind: u8) -> usize {
    match kind {
        1 | 3 => 2,
        2 | 4 | 8 => 3,
        5 => 4,
        6 | 7 => 6,
        9 => 5,
        _ => 0,
    }
}

/// Memory for the tables of one component.
pub fn component_memory(spec: &[u8]) -> u64 {
    let arg = |i: usize| spec.get(i).copied().unwrap_or(0);
    let size = 1u64.checked_shl(arg(1).into()).unwrap_or(u64::MAX);
    let times = |n: u64| size.saturating_mul(n);
    match arg(0) {
        2 => times(4),
        3 | 8 => times(64),
        4 => times(4).saturating_add(1u64.checked_shl(arg(2).into()).unwrap_or(u64::MAX)),
        6 => times(2),
        7 => times(4 * u64::from(arg(3))),
        9 => times(128),
        _ => 0,
    }
}

struct Tables {
    /// Logistic function: stretched prediction + 2048 → probability in 1/32768.
    squash: [u16; 4096],
    /// Its inverse.
    stretch: [i16; 32768],
    /// Learning rate of a probability that has seen this many bits.
    rate: [i32; 1024],
    /// How much a match of this length is trusted.
    trust: [i32; 256],
    /// Bit history → successors after a 0 and a 1.
    next: [[u8; 2]; 256],
    /// Bit history → initial probability in 1/2^23.
    initial: [u32; 256],
}

impl Tables {
    fn get() -> &'static Tables {
        static TABLES: OnceLock<Box<Tables>> = OnceLock::new();
        TABLES.get_or_init(|| {
            let mut tables = Box::new(Tables {
                squash: [0; 4096],
                stretch: [0; 32768],
                rate: std::array::from_fn(|i| (1 << 17) / (i as i32 * 2 + 3) * 2),
                trust: std::array::from_fn(|i| 2048i32.checked_div(i as i32).unwrap_or(0)),
                next: [[0; 2]; 256],
                initial: [0; 256],
            });
            tables.fill_logistic();
            tables.fill_histories();
            tables
        })
    }

    /// `squash(x) = 32768 / (1 + e^(-x/64))`, rounded down, and `stretch(p)`, the
    /// rounded inverse. Only basic arithmetic is used, because `exp` and `ln`
    /// differ in the last digit from one system library to the next.
    fn fill_logistic(&mut self) {
        let exp = |x: f64| {
            let mut term = 1.0;
            let mut sum = term;
            for k in 1..20 {
                term = term * x / f64::from(k);
                sum += term;
            }
            sum
        };
        let step = exp(1.0 / 64.0);
        let mut odds = 1.0;
        for x in 0..=2048 {
            self.squash[2048 - x] = (32768.0 / (1.0 + odds)) as u16;
            if x < 2048 {
                self.squash[2048 + x] = (32768.0 / (1.0 + 1.0 / odds)) as u16;
            }
            odds *= step;
        }
        // The odds at which the result rounds to the next integer.
        let mut boundary = exp(0.5 / 64.0);
        let mut value = 0;
        for p in 16384..32768 {
            let (for_one, for_zero) = (p as f64 + 0.5, 32767.5 - p as f64);
            while for_one >= boundary * for_zero {
                value += 1;
                boundary *= step;
            }
            self.stretch[p] = value;
            self.stretch[32767 - p] = -value;
        }
    }

    /// Bit histories are approximate counts of zeros and ones in a context and,
    /// while there are few of them, which came last.
    fn fill_histories(&mut self) {
        /// The number of histories with these counts.
        fn variants(zeros: usize, ones: usize) -> usize {
            const MAX_OF_MORE_FREQUENT: [usize; 6] = [20, 48, 15, 8, 6, 5];
            let (many, few) = (zeros.max(ones), zeros.min(ones));
            match MAX_OF_MORE_FREQUENT.get(few) {
                Some(&max) if many <= max => 1 + usize::from(few > 0 && many + few <= 17),
                _ => 0,
            }
        }
        /// Seeing one symbol makes earlier evidence for the other less relevant.
        fn discount(count: usize) -> usize {
            [1, 2, 3, 4, 5, 7, 8]
                .iter()
                .filter(|&&n| count >= n)
                .count()
        }
        fn successor(zeros: usize, ones: usize, bit: usize) -> (usize, usize) {
            if zeros < ones {
                let (ones, zeros) = successor(ones, zeros, 1 - bit);
                return (zeros, ones);
            }
            let (mut many, mut few) = match bit {
                0 => (zeros + 1, discount(ones)),
                _ => (discount(zeros), ones + 1),
            };
            // Reduce to counts that exist while keeping their proportion.
            while variants(many, few) == 0 {
                if few < 2 {
                    many -= 1;
                } else {
                    many = (many * (few - 1) + few / 2) / few;
                    few -= 1;
                }
            }
            (many, few)
        }

        const MAX: usize = 50;
        // Numbered by the total count: rarely seen contexts are replaced first.
        let mut numbers = [[[0u8; 2]; MAX]; MAX];
        let mut number = 0;
        for total in 0..MAX {
            for zeros in (0..=total).rev() {
                let ones = total - zeros;
                let count = variants(zeros, ones);
                if count > 0 {
                    numbers[zeros][ones] = [number, number + count as u8 - 1];
                    number += count as u8;
                }
            }
        }
        for zeros in 0..MAX {
            for ones in 0..MAX {
                for variant in 0..variants(zeros, ones) {
                    let state = usize::from(numbers[zeros][ones][variant]);
                    for bit in 0..2 {
                        let (zeros, ones) = successor(zeros, ones, bit);
                        self.next[state][bit] = numbers[zeros][ones][bit];
                    }
                    self.initial[state] = ((ones as u32 * 2 + 1) << 22) / (zeros + ones + 1) as u32;
                }
            }
        }
        // Not a state that can be reached.
        self.initial[255] = 1 << 22;
    }

    fn squash(&self, x: i32) -> i32 {
        i32::from(self.squash[(x + 2048) as usize & 4095])
    }

    fn stretch(&self, p: u32) -> i32 {
        i32::from(self.stretch[p as usize & 32767])
    }
}

fn clamp_prediction(x: i32) -> i32 {
    x.clamp(-2048, 2047)
}

fn clamp_weight(x: i32) -> i32 {
    x.clamp(-(1 << 19), (1 << 19) - 1)
}

/// A hash table with one row of 16 bytes per context and nibble: a check byte
/// and the bit histories of the 15 possible beginnings of the nibble.
struct Rows {
    cells: Vec<u8>,
    bits: u32,
    row: usize,
}

impl Rows {
    fn new(bits: u8) -> Result<Self> {
        Ok(Rows {
            cells: vec![0; table_size(bits, 64)?],
            bits: u32::from(bits) + 2,
            row: 0,
        })
    }

    /// Find the row of a context. If it is in none of three places it replaces
    /// the one whose first history has seen least.
    fn select(&mut self, context: u32) {
        let check = (context.checked_shr(self.bits).unwrap_or(0)) as u8;
        let first = (context as usize).wrapping_mul(16) & (self.cells.len() - 16);
        let places = [first, first ^ 16, first ^ 32];
        for place in places {
            if self.cells[place] == check {
                self.row = place;
                return;
            }
        }
        let [a, b, c] = places.map(|place| self.cells[place + 1]);
        self.row = if a <= b && a <= c {
            places[0]
        } else if b < c {
            places[1]
        } else {
            places[2]
        };
        let row = &mut self.cells[self.row..self.row + 16];
        row.fill(0);
        row[0] = check;
    }

    fn history(&self, nibble: u32) -> u8 {
        self.cells[self.row + (nibble & 15) as usize]
    }

    fn update(&mut self, nibble: u32, history: u8) {
        self.cells[self.row + (nibble & 15) as usize] = history;
    }
}

enum Component {
    Const {
        prediction: i32,
    },
    Cm {
        /// 22 bits of probability and a 10 bit count.
        cells: Vec<u32>,
        limit: u32,
        at: usize,
    },
    Icm {
        rows: Rows,
        history: u8,
        /// Probability in 1/2^23 for each history.
        cells: Box<[u32; 256]>,
    },
    Match {
        /// Context → position behind its last occurrence.
        index: Vec<u32>,
        buffer: Vec<u8>,
        pos: usize,
        /// Length of the current match, up to 255.
        len: usize,
        distance: usize,
        expected: u32,
        /// Number of bits of the current byte seen.
        bit: u32,
    },
    Average {
        j: usize,
        k: usize,
        weight: i32,
    },
    Mix2 {
        weights: Vec<u16>,
        at: usize,
        j: usize,
        k: usize,
        rate: i32,
        mask: u32,
    },
    Mix {
        /// One row of `count` weights per context.
        weights: Vec<i32>,
        contexts: usize,
        at: usize,
        first: usize,
        count: usize,
        rate: i32,
        mask: u32,
    },
    Isse {
        rows: Rows,
        history: u8,
        /// Factor and offset for each history.
        weights: Box<[[i32; 2]; 256]>,
        input: usize,
    },
    Sse {
        cells: Vec<u32>,
        limit: u32,
        at: usize,
        input: usize,
    },
}

/// Size of a table with `unit` elements for each of 2^`bits` contexts.
fn table_size(bits: u8, unit: usize) -> Result<usize> {
    1usize
        .checked_shl(bits.into())
        .filter(|_| bits <= 32)
        .and_then(|size| size.checked_mul(unit))
        .ok_or_else(|| Error::corrupt("a component of the model is too large"))
}

impl Component {
    /// `index` is the number of the component; it may only refer to earlier ones.
    fn new(spec: &[u8], index: usize, tables: &Tables) -> Result<Self> {
        let earlier = |arg: u8| {
            Some(usize::from(arg))
                .filter(|&arg| arg < index)
                .ok_or_else(|| Error::corrupt("a component of the model refers to a later one"))
        };
        Ok(match *spec {
            [1, c] => Component::Const {
                prediction: (i32::from(c) - 128) * 4,
            },
            [2, bits, limit] => Component::Cm {
                cells: vec![1 << 31; table_size(bits, 1)?],
                limit: u32::from(limit) * 4,
                at: 0,
            },
            [3, bits] => Component::Icm {
                rows: Rows::new(bits)?,
                history: 0,
                cells: Box::new(tables.initial),
            },
            [4, bits, buffer_bits] => {
                let mut buffer = vec![0; table_size(buffer_bits, 1)?];
                buffer[0] = 1;
                Component::Match {
                    index: vec![0; table_size(bits, 1)?],
                    buffer,
                    pos: 0,
                    len: 0,
                    distance: 0,
                    expected: 0,
                    bit: 0,
                }
            }
            [5, j, k, weight] => Component::Average {
                j: earlier(j)?,
                k: earlier(k)?,
                weight: weight.into(),
            },
            [6, bits, j, k, rate, mask] => Component::Mix2 {
                weights: vec![1 << 15; table_size(bits, 1)?],
                at: 0,
                j: earlier(j)?,
                k: earlier(k)?,
                rate: rate.into(),
                mask: mask.into(),
            },
            [7, bits, first, count, rate, mask] => {
                let count = usize::from(count);
                if count == 0 || usize::from(first) + count > index {
                    return Err(Error::corrupt("a mixer of the model has invalid inputs"));
                }
                Component::Mix {
                    weights: vec![65536 / count as i32; table_size(bits, count)?],
                    contexts: table_size(bits, 1)?,
                    at: 0,
                    first: first.into(),
                    count,
                    rate: rate.into(),
                    mask: mask.into(),
                }
            }
            [8, bits, input] => Component::Isse {
                rows: Rows::new(bits)?,
                history: 0,
                weights: Box::new(
                    tables
                        .initial
                        .map(|p| [1 << 15, clamp_weight(tables.stretch(p >> 8) * 1024)]),
                ),
                input: earlier(input)?,
            },
            [9, bits, input, start, limit] => {
                let limit = u32::from(limit) * 4;
                if u32::from(start) > limit {
                    return Err(Error::corrupt("a component of the model is invalid"));
                }
                let mut cells = vec![0; table_size(bits, 32)?];
                for row in cells.as_chunks_mut::<32>().0 {
                    for (cell, x) in row.iter_mut().zip(0..) {
                        *cell = (tables.squash(x * 64 - 992) as u32) << 17 | u32::from(start);
                    }
                }
                Component::Sse {
                    cells,
                    limit,
                    at: 0,
                    input: earlier(input)?,
                }
            }
            _ => return Err(Error::corrupt("the model has an unknown component")),
        })
    }
}

/// Move a probability towards the bit, more slowly the more it has seen.
fn train(cell: &mut u32, bit: u32, limit: u32, tables: &Tables) {
    let count = *cell & 0x3ff;
    let error = bit as i32 * 32767 - (*cell >> 17) as i32;
    let change = error.wrapping_mul(tables.rate[count as usize]) & !0x3ff;
    *cell = cell
        .wrapping_add_signed(change)
        .wrapping_add(u32::from(count < limit));
}

pub struct Predictor {
    components: Vec<Component>,
    /// Context of each component, taken from H after each byte.
    contexts: [u32; 256],
    predictions: [i32; 256],
    /// The bits of the current byte with a leading 1.
    partial: u32,
    /// The same split into nibbles: position in a [`Rows`] row in the low four
    /// bits, the first nibble above.
    nibbles: u32,
    program: Machine,
    /// Programs that compute contexts have nothing to write.
    discarded: Vec<u8>,
    tables: &'static Tables,
}

impl std::fmt::Debug for Predictor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Predictor")
            .field("components", &self.components.len())
            .finish_non_exhaustive()
    }
}

impl Predictor {
    /// `specs` holds the descriptions of the components, at least one. The caller
    /// has checked that the memory may be used.
    pub fn new(specs: &[u8], program: Machine) -> Result<Self> {
        let tables = Tables::get();
        let mut components = Vec::new();
        let mut rest = specs;
        while let Some(&kind) = rest.first() {
            let Some((spec, tail)) = rest.split_at_checked(component_len(kind).max(1)) else {
                return Err(Error::corrupt("the description of the model is too short"));
            };
            components.push(Component::new(spec, components.len(), tables)?);
            rest = tail;
        }
        if components.is_empty() || components.len() > 255 {
            return Err(Error::corrupt("the model has no components"));
        }
        Ok(Predictor {
            components,
            contexts: [0; 256],
            predictions: [0; 256],
            partial: 1,
            nibbles: 1,
            program,
            discarded: Vec::new(),
            tables,
        })
    }

    /// Probability that the next bit is a 1, in 1/32768.
    pub fn predict(&mut self) -> u32 {
        let tables = self.tables;
        let (partial, nibbles) = (self.partial, self.nibbles);
        let new_nibble = partial == 1 || partial & 0xf0 == 16;
        let p = &mut self.predictions;
        let mut last = 0;
        for (i, (component, &context)) in self.components.iter_mut().zip(&self.contexts).enumerate()
        {
            last = match component {
                Component::Const { prediction } => *prediction,
                Component::Cm { cells, at, .. } => {
                    *at = (context ^ nibbles) as usize & (cells.len() - 1);
                    tables.stretch(cells[*at] >> 17)
                }
                Component::Icm {
                    rows,
                    history,
                    cells,
                } => {
                    if new_nibble {
                        rows.select(context.wrapping_add(partial * 16));
                    }
                    *history = rows.history(nibbles);
                    tables.stretch(cells[usize::from(*history)] >> 8)
                }
                Component::Match {
                    buffer,
                    pos,
                    len,
                    distance,
                    expected,
                    bit,
                    ..
                } => {
                    if *len == 0 {
                        0
                    } else {
                        let source = pos.wrapping_sub(*distance) & (buffer.len() - 1);
                        *expected = u32::from(buffer[source]) >> (7 - *bit) & 1;
                        let trust = tables.trust[*len & 255];
                        let p = if *expected == 1 { -trust } else { trust };
                        tables.stretch(p as u32)
                    }
                }
                Component::Average { j, k, weight } => {
                    (p[*j & 255] * *weight + p[*k & 255] * (256 - *weight)) >> 8
                }
                Component::Mix2 {
                    weights,
                    at,
                    j,
                    k,
                    mask,
                    ..
                } => {
                    *at = context.wrapping_add(partial & *mask) as usize & (weights.len() - 1);
                    let weight = i32::from(weights[*at]);
                    (weight * p[*j & 255] + (65536 - weight) * p[*k & 255]) >> 16
                }
                Component::Mix {
                    weights,
                    contexts,
                    at,
                    first,
                    count,
                    mask,
                    ..
                } => {
                    *at =
                        (context.wrapping_add(partial & *mask) as usize & (*contexts - 1)) * *count;
                    let inputs = &p[*first..*first + *count];
                    let row = &weights[*at..*at + *count];
                    let sum: i32 = row.iter().zip(inputs).map(|(w, p)| (w >> 8) * p).sum();
                    clamp_prediction(sum >> 8)
                }
                Component::Isse {
                    rows,
                    history,
                    weights,
                    input,
                } => {
                    if new_nibble {
                        rows.select(context.wrapping_add(partial * 16));
                    }
                    *history = rows.history(nibbles);
                    let [factor, offset] = weights[usize::from(*history)];
                    clamp_prediction((factor * p[*input & 255] + offset * 64) >> 16)
                }
                Component::Sse {
                    cells, at, input, ..
                } => {
                    let x = (p[*input & 255] + 992).clamp(0, 1983) as usize;
                    let (column, weight) = (x >> 6, x as u32 & 63);
                    let row = context.wrapping_add(partial) as usize * 32;
                    let mask = cells.len() - 1;
                    let (low, high) = ((row + column) & mask, (row + column + 1) & mask);
                    // Learn at the closer one.
                    *at = if weight < 32 { low } else { high };
                    let p = (cells[low] >> 10) * (64 - weight) + (cells[high] >> 10) * weight;
                    tables.stretch(p >> 13)
                }
            };
            p[i & 255] = last;
        }
        tables.squash(last) as u32
    }

    /// Learn the bit that was predicted last.
    pub fn update(&mut self, bit: u32, budget: &mut Budget) -> Result<()> {
        let tables = self.tables;
        let nibbles = self.nibbles;
        let p = &self.predictions;
        let target = bit as i32 * 32767;
        for (i, (component, &context)) in self.components.iter_mut().zip(&self.contexts).enumerate()
        {
            let own = p[i & 255];
            match component {
                Component::Const { .. } | Component::Average { .. } => {}
                Component::Cm { cells, limit, at }
                | Component::Sse {
                    cells, limit, at, ..
                } => {
                    train(&mut cells[*at], bit, *limit, tables);
                }
                Component::Icm {
                    rows,
                    history,
                    cells,
                } => {
                    rows.update(
                        nibbles,
                        tables.next[usize::from(*history)][bit as usize & 1],
                    );
                    let cell = &mut cells[usize::from(*history)];
                    *cell = cell.wrapping_add_signed((target - (*cell >> 8) as i32) >> 2);
                }
                Component::Match {
                    index,
                    buffer,
                    pos,
                    len,
                    distance,
                    expected,
                    bit: seen,
                } => {
                    if *expected != bit {
                        *len = 0;
                    }
                    let mask = buffer.len() - 1;
                    let byte = &mut buffer[*pos];
                    *byte = byte.wrapping_mul(2) | bit as u8;
                    *seen += 1;
                    if *seen == 8 {
                        *seen = 0;
                        *pos = (*pos + 1) & mask;
                        let found = context as usize & (index.len() - 1);
                        if *len > 0 {
                            *len = (*len + 1).min(255);
                        } else {
                            *distance = pos.wrapping_sub(index[found] as usize);
                            if *distance & mask != 0 {
                                let back = |n: usize| buffer[pos.wrapping_sub(n) & mask];
                                *len = (1..=255)
                                    .take_while(|&n| back(n) == back(n.wrapping_add(*distance)))
                                    .count();
                            }
                        }
                        index[found] = *pos as u32;
                    }
                }
                Component::Mix2 {
                    weights,
                    at,
                    j,
                    k,
                    rate,
                    ..
                } => {
                    let error = ((target - tables.squash(own)) * *rate) >> 5;
                    let change = (error * (p[*j & 255] - p[*k & 255]) + (1 << 12)) >> 13;
                    let weight = &mut weights[*at];
                    *weight = (i32::from(*weight) + change).clamp(0, 65535) as u16;
                }
                Component::Mix {
                    weights,
                    at,
                    first,
                    count,
                    rate,
                    ..
                } => {
                    let error = ((target - tables.squash(own)) * *rate) >> 4;
                    let inputs = &p[*first..*first + *count];
                    for (weight, p) in weights[*at..*at + *count].iter_mut().zip(inputs) {
                        *weight = clamp_weight(*weight + ((error * p + (1 << 12)) >> 13));
                    }
                }
                Component::Isse {
                    rows,
                    history,
                    weights,
                    input,
                } => {
                    let error = target - tables.squash(own);
                    let [factor, offset] = &mut weights[usize::from(*history)];
                    *factor = clamp_weight(*factor + ((error * p[*input & 255] + (1 << 12)) >> 13));
                    *offset = clamp_weight(*offset + ((error + 16) >> 5));
                    rows.update(
                        nibbles,
                        tables.next[usize::from(*history)][bit as usize & 1],
                    );
                }
            }
        }

        self.partial = self.partial * 2 + bit;
        if self.partial >= 256 {
            self.program.start(self.partial - 256);
            self.program.run(&mut self.discarded, usize::MAX, budget)?;
            self.discarded.clear();
            for (i, context) in self.contexts[..self.components.len()]
                .iter_mut()
                .enumerate()
            {
                *context = self.program.h(i);
            }
            self.partial = 1;
            self.nibbles = 1;
        } else if self.partial & !15 == 16 {
            self.nibbles = (nibbles & 15) << 5 | bit << 4 | 1;
        } else {
            self.nibbles = nibbles & 0x1f0 | (nibbles * 2 + bit) & 15;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The values against which libzpaq checks its own tables.
    #[test]
    fn generated_tables_are_those_of_the_format() {
        let tables = Tables::get();
        let digest = |values: &mut dyn Iterator<Item = i32>| {
            values.fold(0u32, |sum, x| sum.wrapping_mul(3).wrapping_add_signed(x))
        };
        let stretch = &mut (0..32768).rev().map(|p| tables.stretch(p));
        assert_eq!(digest(stretch), 3_887_533_746);
        let squash = &mut (0..4096).rev().map(|x| tables.squash(x - 2048));
        assert_eq!(digest(squash), 2_278_286_169);
    }

    /// Compared with a digest of the state table printed in libzpaq.
    #[test]
    fn bit_histories_are_those_of_the_format() {
        let tables = Tables::get();
        let digest = tables
            .next
            .iter()
            .zip(tables.initial)
            .flat_map(|(&[zero, one], p)| [u32::from(zero), u32::from(one), p])
            .fold(0u32, |sum, x| sum.wrapping_mul(31).wrapping_add(x));
        assert_eq!(digest, 2185849812);
    }
}
