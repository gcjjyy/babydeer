//! PPMd variant H by Dmitry Shkarin with the range coder used by RAR.
//!
//! The model predicts the next byte from the bytes before it, up to a given
//! number of them (the order). For every sequence of bytes that has occurred,
//! a *context*, it knows how often which bytes followed. If a byte is new in the
//! longest known context, an escape is coded and the next shorter one is used.
//!
//! The decoder has to do exactly the same as the encoder, including the use of
//! memory, because the model starts anew when the memory is full. So everything
//! lives in one block of memory, with 32-bit offsets instead of pointers:
//!
//! ```text
//! | text, growing up | free | states and contexts, growing down | up | free | down |
//! 0                  text   units_start                          low    high    size
//! ```
//!
//! The *text* holds bytes seen while the context was not of the highest order.
//! The rest consists of units of 12 bytes. A context is one unit:
//!
//! | offset | size | content                                                   |
//! |--------|------|-----------------------------------------------------------|
//! | 0      | 2    | number of states                                          |
//! | 2      | 2    | sum of frequencies                                        |
//! | 4      | 4    | place of the states                                       |
//! | 8      | 4    | the context without its first byte                        |
//!
//! and a state has 6 bytes: symbol, frequency and the context that follows, or a
//! place in the text if that has not been created yet. A context with a single
//! state holds it in place of the sum and the pointer.
//!
//! This is a port of the version in ppmd-rust
//! (<https://github.com/hasenbanck/ppmd-rust>, CC0-1.0 or MIT-0) of Igor Pavlov's
//! `Ppmd7.c` (public domain; also in libarchive as `archive_ppmd7.c`), which is
//! based on Dmitry Shkarin's PPMd var.H (public domain).

use babydeer_core::{Error, Result};

use super::bits::BitInput;

const MAX_FREQUENCY: u32 = 124;
const UNIT: u32 = 12;
const STATE: u32 = 6;
/// No context, state or block of memory.
const NONE: u32 = 0;

/// Binary logarithm of the sum of the probabilities of a bit.
const BIT_SCALE: u32 = 14;
const PERIOD_BITS: u32 = 7;

/// Sizes in which memory is given out, in units.
const SIZES: [u8; 38] = [
    1, 2, 3, 4, 6, 8, 10, 12, 15, 18, 21, 24, 28, 32, 36, 40, 44, 48, 52, 56, 60, 64, 68, 72, 76,
    80, 84, 88, 92, 96, 100, 104, 108, 112, 116, 120, 124, 128,
];

/// For a number of units less one the number of the smallest size that is large
/// enough.
const SIZE_NUMBERS: [u8; 128] = {
    let mut numbers = [0; 128];
    let (mut units, mut number) = (0, 0);
    while units < 128 {
        if units >= SIZES[number] as usize {
            number += 1;
        }
        numbers[units] = number as u8;
        units += 1;
    }
    numbers
};

/// Classes of numbers of states, for escapes.
const ESCAPE_CLASSES: [u8; 256] = {
    let mut classes = [0; 256];
    let (mut i, mut class, mut left) = (0, 0, 1);
    while i < 256 {
        classes[i] = class;
        left -= 1;
        if left == 0 {
            class += 1;
            left = if class < 3 { 1 } else { class as usize - 2 };
        }
        i += 1;
    }
    classes
};

/// Classes of numbers of states, for contexts with a single state.
const fn binary_class(states: u32) -> u32 {
    match states {
        0..=1 => 0,
        2 => 2,
        3..=11 => 4,
        _ => 6,
    }
}

/// An estimate of the probability of an escape that adapts itself.
#[derive(Clone, Copy, Default)]
struct Escape {
    sum: u16,
    shift: u8,
    count: u8,
}

impl Escape {
    fn update(&mut self) {
        if u32::from(self.shift) < PERIOD_BITS {
            self.count = self.count.wrapping_sub(1);
            if self.count == 0 {
                self.sum = self.sum.wrapping_shl(1);
                self.count = (3u32 << self.shift) as u8;
                self.shift += 1;
            }
        }
    }
}

#[derive(Default)]
struct RangeDecoder {
    low: u32,
    code: u32,
    range: u32,
}

impl RangeDecoder {
    const TOP: u32 = 1 << 24;
    const BOTTOM: u32 = 1 << 15;

    fn start(&mut self, input: &mut BitInput) -> Result<()> {
        self.low = 0;
        self.range = u32::MAX;
        for _ in 0..4 {
            self.code = self.code << 8 | u32::from(input.byte()?);
        }
        Ok(())
    }

    /// Where in `0..total` the next symbol lies. For damaged data it can be
    /// larger.
    fn threshold(&mut self, total: u32) -> u32 {
        self.range /= total;
        self.code
            .wrapping_sub(self.low)
            .checked_div(self.range)
            .unwrap_or(u32::MAX)
    }

    /// Continue with the part from `start` for `size`.
    fn narrow(&mut self, start: u32, size: u32) {
        self.low = self.low.wrapping_add(start.wrapping_mul(self.range));
        self.range = self.range.wrapping_mul(size);
    }

    #[inline(always)]
    fn normalize(&mut self, input: &mut BitInput) -> Result<()> {
        loop {
            if self.low ^ self.low.wrapping_add(self.range) >= Self::TOP {
                if self.range >= Self::BOTTOM {
                    return Ok(());
                }
                self.range = self.low.wrapping_neg() & (Self::BOTTOM - 1);
            }
            self.code = self.code << 8 | u32::from(input.byte()?);
            self.range <<= 8;
            self.low <<= 8;
        }
    }
}

pub(crate) struct Ppmd {
    memory: Vec<u8>,
    max_order: u32,

    /// The context of the last byte, and the longest one it could have been.
    context: u32,
    max_context: u32,
    /// The state of the last byte.
    found: u32,
    /// How much shorter than the highest order the context is.
    order_fall: u32,
    initial_escape: u32,
    was_likely: bool,
    is_high: bool,
    run_length: i32,

    /// Allocations until free blocks are joined again.
    glue_count: u32,
    text: u32,
    units_start: u32,
    low_unit: u32,
    high_unit: u32,
    /// The first free block of each size.
    free: [u32; SIZES.len()],

    escapes: [[Escape; 16]; 25],
    binary: [[u16; 64]; 128],
    coder: RangeDecoder,
}

impl Ppmd {
    pub const MIN_ORDER: u32 = 2;

    pub fn new() -> Box<Self> {
        Box::new(Ppmd {
            memory: Vec::new(),
            max_order: 0,
            context: NONE,
            max_context: NONE,
            found: NONE,
            order_fall: 0,
            initial_escape: 0,
            was_likely: false,
            is_high: false,
            run_length: 0,
            glue_count: 0,
            text: 0,
            units_start: 0,
            low_unit: 0,
            high_unit: 0,
            free: [NONE; SIZES.len()],
            escapes: [[Escape::default(); 16]; 25],
            binary: [[0; 64]; 128],
            coder: RangeDecoder::default(),
        })
    }

    /// Prepare a new model with `size` bytes of memory, at least one megabyte
    /// and at most 256.
    pub fn reset(&mut self, order: u32, size: usize) {
        if self.memory.len() != size {
            self.memory = Vec::new();
            self.memory = vec![0; size];
        }
        self.max_order = order;
        self.restart();
    }

    pub fn is_ready(&self) -> bool {
        !self.memory.is_empty()
    }

    /// Begin with the code at the current position.
    pub fn start(&mut self, input: &mut BitInput) -> Result<()> {
        self.coder.start(input)
    }

    /// Forget all contexts.
    fn restart(&mut self) {
        let size = self.memory.len() as u32;
        self.free = [NONE; SIZES.len()];
        self.text = 0;
        self.units_start = size - size / 8 / UNIT * 7 * UNIT;
        self.low_unit = self.units_start;
        self.high_unit = size - UNIT;
        self.glue_count = 0;

        self.order_fall = self.max_order;
        self.run_length = self.initial_run_length();
        self.was_likely = false;
        self.is_high = false;

        let states = self.low_unit;
        self.low_unit += 256 / 2 * UNIT;
        self.context = self.high_unit;
        self.max_context = self.context;
        self.found = states;
        self.set_count(self.context, 256);
        self.set_sum(self.context, 256 + 1);
        self.set_states(self.context, states);
        self.set_suffix(self.context, NONE);
        for symbol in 0..=255u8 {
            let state = states + u32::from(symbol) * STATE;
            self.set_symbol(state, symbol);
            self.set_frequency(state, 1);
            self.set_successor(state, NONE);
        }

        const ESCAPES: [u32; 8] = [
            0x3cdd, 0x1f3f, 0x59bf, 0x48f3, 0x64a1, 0x5abc, 0x6632, 0x6051,
        ];
        for (i, row) in self.binary.iter_mut().enumerate() {
            for (k, value) in row.iter_mut().enumerate() {
                *value = ((1 << BIT_SCALE) - ESCAPES[k % 8] / (i as u32 + 2)) as u16;
            }
        }
        for (i, row) in self.escapes.iter_mut().enumerate() {
            row.fill(Escape {
                sum: (5 * i as u16 + 10) << (PERIOD_BITS - 4),
                shift: (PERIOD_BITS - 4) as u8,
                count: 4,
            });
        }
    }

    fn initial_run_length(&self) -> i32 {
        -(self.max_order.min(12) as i32) - 1
    }

    fn array<const N: usize>(&self, at: u32) -> [u8; N] {
        let at = at as usize;
        let mut array = [0; N];
        array.copy_from_slice(&self.memory[at..at + N]);
        array
    }

    fn set_array<const N: usize>(&mut self, at: u32, array: [u8; N]) {
        let at = at as usize;
        self.memory[at..at + N].copy_from_slice(&array);
    }

    fn u16(&self, at: u32) -> u32 {
        u16::from_le_bytes(self.array(at)).into()
    }

    fn set_u16(&mut self, at: u32, value: u32) {
        self.set_array(at, (value as u16).to_le_bytes());
    }

    fn u32(&self, at: u32) -> u32 {
        u32::from_le_bytes(self.array(at))
    }

    fn set_u32(&mut self, at: u32, value: u32) {
        self.set_array(at, value.to_le_bytes());
    }

    fn count(&self, context: u32) -> u32 {
        self.u16(context)
    }

    fn set_count(&mut self, context: u32, count: u32) {
        self.set_u16(context, count);
    }

    fn sum(&self, context: u32) -> u32 {
        self.u16(context + 2)
    }

    fn set_sum(&mut self, context: u32, sum: u32) {
        self.set_u16(context + 2, sum);
    }

    fn states(&self, context: u32) -> u32 {
        self.u32(context + 4)
    }

    fn set_states(&mut self, context: u32, states: u32) {
        self.set_u32(context + 4, states);
    }

    fn suffix(&self, context: u32) -> u32 {
        self.u32(context + 8)
    }

    fn set_suffix(&mut self, context: u32, suffix: u32) {
        self.set_u32(context + 8, suffix);
    }

    fn symbol(&self, state: u32) -> u8 {
        self.memory[state as usize]
    }

    fn set_symbol(&mut self, state: u32, symbol: u8) {
        self.memory[state as usize] = symbol;
    }

    fn frequency(&self, state: u32) -> u32 {
        self.memory[state as usize + 1].into()
    }

    fn set_frequency(&mut self, state: u32, frequency: u32) {
        self.memory[state as usize + 1] = frequency as u8;
    }

    fn successor(&self, state: u32) -> u32 {
        self.u32(state + 2)
    }

    fn set_successor(&mut self, state: u32, successor: u32) {
        self.set_u32(state + 2, successor);
    }

    fn state(&self, state: u32) -> [u8; STATE as usize] {
        self.array(state)
    }

    fn set_state(&mut self, state: u32, value: [u8; STATE as usize]) {
        self.set_array(state, value);
    }

    fn swap_states(&mut self, a: u32, b: u32) {
        let (x, y) = (self.state(a), self.state(b));
        self.set_state(a, y);
        self.set_state(b, x);
    }

    /// Move the state at `from` to `to`, a place before it, and those in between
    /// up by one.
    fn move_state(&mut self, from: u32, to: u32) {
        let (first, end) = (to as usize, (from + STATE) as usize);
        self.memory[first..end].rotate_right(STATE as usize);
    }

    /// The state for a symbol that the context is known to have.
    fn find(&self, context: u32, symbol: u8) -> u32 {
        let mut state = self.states(context);
        while self.symbol(state) != symbol {
            state += STATE;
        }
        state
    }

    // Free blocks begin with the place of the next one of the same size. While
    // they are joined they hold a mark (16 bits, 0 for free ones; contexts and
    // states never begin with 0), their size in units (16 bits) and the place of
    // the next one.

    fn free_block(&mut self, block: u32, size: usize) {
        self.set_u32(block, self.free[size]);
        self.free[size] = block;
    }

    fn take_block(&mut self, size: usize) -> u32 {
        let block = self.free[size];
        self.free[size] = self.u32(block);
        block
    }

    /// Free `units` units, which may not be one of the sizes.
    fn free_units(&mut self, block: u32, units: u32) {
        let mut size = size_number(units);
        let mut first = u32::from(SIZES[size]);
        if first != units {
            size -= 1;
            first = SIZES[size].into();
            self.free_block(block + first * UNIT, (units - first - 1) as usize);
        }
        self.free_block(block, size);
    }

    /// Free what a block of one size has more than the other.
    fn shrink_block(&mut self, block: u32, old: usize, new: usize) {
        let (old, new) = (u32::from(SIZES[old]), u32::from(SIZES[new]));
        self.free_units(block + new * UNIT, old - new);
    }

    fn join_free_blocks(&mut self) {
        self.glue_count = 255;
        if self.low_unit != self.high_unit {
            self.set_u16(self.low_unit, 1);
        }
        let mut first = NONE;
        for size in 0..SIZES.len() {
            let mut next = std::mem::replace(&mut self.free[size], NONE);
            while next != NONE {
                let block = next;
                next = self.u32(block);
                self.set_u16(block, 0);
                self.set_u16(block + 2, SIZES[size].into());
                self.set_u32(block + 4, first);
                first = block;
            }
        }

        // Joined blocks get size 0 and leave the list when it is their turn.
        let mut previous = NONE;
        let mut next = first;
        while next != NONE {
            let block = next;
            let mut units = self.u16(block + 2);
            next = self.u32(block + 4);
            if units == 0 {
                match previous {
                    NONE => first = next,
                    _ => self.set_u32(previous + 4, next),
                }
                continue;
            }
            previous = block;
            loop {
                let neighbour = block + units * UNIT;
                units += self.u16(neighbour + 2);
                if self.u16(neighbour) != 0 || units >= 0x10000 {
                    break;
                }
                self.set_u16(block + 2, units);
                self.set_u16(neighbour + 2, 0);
            }
        }

        next = first;
        while next != NONE {
            let mut block = next;
            let mut units = self.u16(block + 2);
            next = self.u32(block + 4);
            if units == 0 {
                continue;
            }
            while units > 128 {
                self.free_block(block, SIZES.len() - 1);
                block += 128 * UNIT;
                units -= 128;
            }
            self.free_units(block, units);
        }
    }

    /// Memory for at least the given size, or `None` if there is no more.
    fn allocate(&mut self, size: usize) -> Option<u32> {
        if self.free[size] != NONE {
            return Some(self.take_block(size));
        }
        let bytes = u32::from(SIZES[size]) * UNIT;
        if self.high_unit - self.low_unit >= bytes {
            let block = self.low_unit;
            self.low_unit += bytes;
            return Some(block);
        }
        self.allocate_rare(size)
    }

    fn allocate_context(&mut self) -> Option<u32> {
        if self.high_unit != self.low_unit {
            self.high_unit -= UNIT;
            return Some(self.high_unit);
        }
        if self.free[0] != NONE {
            return Some(self.take_block(0));
        }
        self.allocate_rare(0)
    }

    #[cold]
    fn allocate_rare(&mut self, size: usize) -> Option<u32> {
        if self.glue_count == 0 {
            self.join_free_blocks();
            if self.free[size] != NONE {
                return Some(self.take_block(size));
            }
        }
        let larger = (size + 1..SIZES.len()).find(|&s| self.free[s] != NONE);
        let Some(larger) = larger else {
            self.glue_count -= 1;
            let bytes = u32::from(SIZES[size]) * UNIT;
            if self.units_start - self.text <= bytes {
                return None;
            }
            self.units_start -= bytes;
            return Some(self.units_start);
        };
        let block = self.take_block(larger);
        self.shrink_block(block, larger, size);
        Some(block)
    }

    /// The state found last points into the text. Create the context it stands
    /// for, and those for its suffixes.
    fn create_successors(&mut self) -> Option<u32> {
        let found_symbol = self.symbol(self.found);
        let place = self.successor(self.found);
        let mut context = self.context;
        // One for each order.
        let mut states = [NONE; 64];
        let mut count = 0;
        if self.order_fall != 0 {
            states[count] = self.found;
            count += 1;
        }
        while self.suffix(context) != NONE {
            context = self.suffix(context);
            let state = match self.count(context) {
                1 => context + 2,
                _ => self.find(context, found_symbol),
            };
            let successor = self.successor(state);
            if successor != place {
                context = successor;
                if count == 0 {
                    return Some(context);
                }
                break;
            }
            states[count] = state;
            count += 1;
        }

        let symbol = self.memory[place as usize];
        let frequency = if self.count(context) == 1 {
            self.frequency(context + 2)
        } else {
            let state = self.find(context, symbol);
            let own = self.frequency(state) - 1;
            let others = self.sum(context) - self.count(context) - own;
            1 + if 2 * own <= others {
                u32::from(5 * own > others)
            } else {
                (2 * own + others - 1) / (2 * others) + 1
            }
        };
        for &state in states[..count].iter().rev() {
            let new = self.allocate_context()?;
            self.set_count(new, 1);
            self.set_symbol(new + 2, symbol);
            self.set_frequency(new + 2, frequency);
            self.set_successor(new + 2, place + 1);
            self.set_suffix(new, context);
            self.set_successor(state, new);
            context = new;
        }
        Some(context)
    }

    /// Move on to the context that includes the byte found last.
    fn next_context(&mut self) {
        let successor = self.successor(self.found);
        if self.order_fall == 0 && successor >= self.units_start {
            self.context = successor;
            self.max_context = successor;
        } else if self.update_model().is_none() {
            self.restart();
        }
    }

    /// Add the byte found last to all contexts it is new in. `None` means that
    /// the memory is full.
    fn update_model(&mut self) -> Option<()> {
        let context = self.context;
        let symbol = self.symbol(self.found);
        let frequency = self.frequency(self.found);

        let suffix = self.suffix(context);
        if frequency < MAX_FREQUENCY / 4 && suffix != NONE {
            if self.count(suffix) == 1 {
                let state = suffix + 2;
                let frequency = self.frequency(state);
                if frequency < 32 {
                    self.set_frequency(state, frequency + 1);
                }
            } else {
                let mut state = self.find(suffix, symbol);
                if state != self.states(suffix) {
                    let previous = state - STATE;
                    if self.frequency(state) >= self.frequency(previous) {
                        self.swap_states(state, previous);
                        state = previous;
                    }
                }
                let frequency = self.frequency(state);
                if frequency < MAX_FREQUENCY - 9 {
                    self.set_frequency(state, frequency + 2);
                    self.set_sum(suffix, self.sum(suffix) + 2);
                }
            }
        }

        if self.order_fall == 0 {
            let next = self.create_successors()?;
            self.context = next;
            self.max_context = next;
            self.set_successor(self.found, next);
            return Some(());
        }

        self.memory[self.text as usize] = symbol;
        self.text += 1;
        if self.text >= self.units_start {
            return None;
        }
        let mut max_successor = self.text;
        let mut successor = self.successor(self.found);
        if successor == NONE {
            // Only the context without any bytes has such states.
            self.set_successor(self.found, max_successor);
            successor = context;
        } else {
            if successor < self.units_start {
                successor = self.create_successors()?;
            }
            self.order_fall -= 1;
            if self.order_fall == 0 {
                max_successor = successor;
                self.text -= u32::from(self.max_context != context);
            }
        }
        let mut current = std::mem::replace(&mut self.max_context, successor);
        self.context = successor;
        if current == context {
            return Some(());
        }

        let count = self.count(context);
        let frequency = self.frequency(self.found);
        let escapes = self.sum(context) - count - (frequency - 1);
        while current != context {
            let own_count = self.count(current);
            let mut sum = if own_count == 1 {
                let states = self.allocate(0)?;
                self.set_state(states, self.state(current + 2));
                self.set_states(current, states);
                let frequency = match self.frequency(states) {
                    small if small < MAX_FREQUENCY / 4 - 1 => 2 * small,
                    _ => MAX_FREQUENCY - 4,
                };
                self.set_frequency(states, frequency);
                frequency + self.initial_escape + u32::from(count > 3)
            } else {
                if own_count.is_multiple_of(2) {
                    self.grow_states(current, own_count / 2)?;
                }
                let sum = self.sum(current);
                let few = 4 * own_count <= count && sum <= 8 * own_count;
                sum + u32::from(2 * own_count < count) + 2 * u32::from(few)
            };

            let state = self.states(current) + own_count * STATE;
            let weight = 2 * (sum + 6) * frequency;
            let total = escapes + sum;
            let frequency = if weight < 6 * total {
                sum += 3;
                1 + u32::from(weight > total) + u32::from(weight >= 4 * total)
            } else {
                let frequency = 4
                    + u32::from(weight >= 9 * total)
                    + u32::from(weight >= 12 * total)
                    + u32::from(weight >= 15 * total);
                sum += frequency;
                frequency
            };
            self.set_symbol(state, symbol);
            self.set_frequency(state, frequency);
            self.set_successor(state, max_successor);
            self.set_count(current, own_count + 1);
            self.set_sum(current, sum);
            current = self.suffix(current);
        }
        Some(())
    }

    /// Make room for one more state in a full block of `units` units.
    fn grow_states(&mut self, context: u32, units: u32) -> Option<()> {
        let size = size_number(units);
        if size != size_number(units + 1) {
            let new = self.allocate(size + 1)?;
            let old = self.states(context);
            let from = old as usize;
            let len = (units * UNIT) as usize;
            self.memory.copy_within(from..from + len, new as usize);
            self.free_block(old, size);
            self.set_states(context, new);
        }
        Some(())
    }

    /// Halve all frequencies of the context and sort its states by them.
    #[cold]
    fn rescale(&mut self) {
        let context = self.context;
        let states = self.states(context);
        self.move_state(self.found, states);

        let adder = u32::from(self.order_fall != 0);
        let first = self.frequency(states);
        let mut escapes = self.sum(context) - first;
        let mut sum = (first + 4 + adder) >> 1;
        self.set_frequency(states, sum);
        let count = self.count(context);
        for i in 1..count {
            let state = states + i * STATE;
            let frequency = self.frequency(state);
            escapes -= frequency;
            let frequency = (frequency + adder) >> 1;
            sum += frequency;
            self.set_frequency(state, frequency);
            let mut place = state;
            while place != states && frequency > self.frequency(place - STATE) {
                place -= STATE;
            }
            self.move_state(state, place);
        }

        let gone = (0..count)
            .rev()
            .take_while(|i| self.frequency(states + i * STATE) == 0);
        let gone = gone.count() as u32;
        if gone > 0 {
            escapes += gone;
            let left = count - gone;
            self.set_count(context, left);
            let units = count.div_ceil(2);
            if left == 1 {
                let mut state = self.state(states);
                let mut frequency = u32::from(state[1]);
                loop {
                    escapes >>= 1;
                    frequency = (frequency + 1) >> 1;
                    if escapes <= 1 {
                        break;
                    }
                }
                state[1] = frequency as u8;
                self.set_state(context + 2, state);
                self.found = context + 2;
                self.free_block(states, size_number(units));
                return;
            }
            self.shrink_states(context, units, left.div_ceil(2));
        }
        self.set_sum(context, sum + escapes - (escapes >> 1));
        self.found = self.states(context);
    }

    fn shrink_states(&mut self, context: u32, old_units: u32, new_units: u32) {
        let (old, new) = (size_number(old_units), size_number(new_units));
        if old == new {
            return;
        }
        let states = self.states(context);
        if self.free[new] == NONE {
            return self.shrink_block(states, old, new);
        }
        let block = self.take_block(new);
        let from = states as usize;
        let len = (new_units * UNIT) as usize;
        self.memory.copy_within(from..from + len, block as usize);
        self.set_states(context, block);
        self.free_block(states, old);
    }

    /// Decode a byte.
    pub fn decode(&mut self, input: &mut BitInput) -> Result<u8> {
        let context = self.context;
        let count = self.count(context);
        if count == 1 {
            let state = context + 2;
            let symbol = self.symbol(state);
            if self.decode_binary(input, state)? {
                return Ok(symbol);
            }
            return self.decode_escaped(input);
        }
        let sum = self.sum(context);
        let threshold = self.coder.threshold(sum);
        let states = self.states(context);
        let first = self.frequency(states);
        if threshold < first {
            self.coder.narrow(0, first);
            self.coder.normalize(input)?;
            self.found = states;
            let symbol = self.symbol(states);
            self.was_likely = 2 * first > sum;
            self.run_length += i32::from(self.was_likely);
            self.count_found(context);
            self.next_context();
            return Ok(symbol);
        }
        self.was_likely = false;
        let mut low = first;
        for i in 1..count {
            let state = states + i * STATE;
            let frequency = self.frequency(state);
            if threshold < low + frequency {
                self.coder.narrow(low, frequency);
                self.coder.normalize(input)?;
                let symbol = self.symbol(state);
                self.found = state;
                self.count_found_later(context);
                self.next_context();
                return Ok(symbol);
            }
            low += frequency;
        }
        if threshold >= sum {
            return Err(damaged());
        }
        self.coder.narrow(low, sum - low);
        self.is_high = self.symbol(self.found) >= 0x40;
        self.decode_escaped(input)
    }

    /// Decode a byte that is not one of those known in the current context.
    fn decode_escaped(&mut self, input: &mut BitInput) -> Result<u8> {
        let mut is_new = [true; 256];
        loop {
            self.coder.normalize(input)?;
            let masked = self.count(self.context);
            let states = match masked {
                1 => self.context + 2,
                _ => self.states(self.context),
            };
            for i in 0..masked {
                is_new[usize::from(self.symbol(states + i * STATE))] = false;
            }
            loop {
                self.order_fall += 1;
                self.context = self.suffix(self.context);
                if self.context == NONE {
                    // Every byte is known in the context without any bytes. The
                    // model cannot be used any more after that.
                    self.restart();
                    return Err(damaged());
                }
                if self.count(self.context) != masked {
                    break;
                }
            }
            let context = self.context;
            let states = self.states(context);
            let count = self.count(context);
            let mut known = 0;
            for i in 0..count {
                let state = states + i * STATE;
                if is_new[usize::from(self.symbol(state))] {
                    known += self.frequency(state);
                }
            }

            let class = self.escape_class(context, count, masked);
            let mut escape = 1;
            if let Some((row, column)) = class {
                let estimate = &mut self.escapes[row][column];
                let mean = estimate.sum >> estimate.shift;
                estimate.sum -= mean;
                escape = u32::from(mean).max(1);
            }
            let total = known + escape;
            let threshold = self.coder.threshold(total);
            if threshold < known {
                let mut low = 0;
                let mut state = states;
                loop {
                    if is_new[usize::from(self.symbol(state))] {
                        let frequency = self.frequency(state);
                        if threshold < low + frequency {
                            self.coder.narrow(low, frequency);
                            break;
                        }
                        low += frequency;
                    }
                    state += STATE;
                }
                self.coder.normalize(input)?;
                if let Some((row, column)) = class {
                    self.escapes[row][column].update();
                }
                let symbol = self.symbol(state);
                self.found = state;
                self.run_length = self.initial_run_length();
                self.count_found(context);
                if self.update_model().is_none() {
                    self.restart();
                }
                return Ok(symbol);
            }
            if threshold >= total {
                return Err(damaged());
            }
            self.coder.narrow(known, escape);
            if let Some((row, column)) = class {
                let estimate = &mut self.escapes[row][column];
                estimate.sum = estimate.sum.wrapping_add(total as u16);
            }
        }
    }

    /// Which estimate to use for an escape from a context of which `masked`
    /// symbols are out of the question. There is none for the shortest one.
    fn escape_class(&self, context: u32, count: u32, masked: u32) -> Option<(usize, usize)> {
        if count == 256 {
            return None;
        }
        let left = count - masked;
        let suffix_count = self.count(self.suffix(context));
        let column = usize::from(left < suffix_count.wrapping_sub(count))
            + 2 * usize::from(self.sum(context) < 11 * count)
            + 4 * usize::from(masked > left)
            + 8 * usize::from(self.is_high);
        Some((usize::from(ESCAPE_CLASSES[left as usize - 1]), column))
    }

    /// Decode whether the byte is the only one known in the context.
    fn decode_binary(&mut self, input: &mut BitInput, state: u32) -> Result<bool> {
        let symbol = self.symbol(state);
        self.is_high = self.symbol(self.found) >= 0x40;
        let suffix_count = self.count(self.suffix(self.context));
        let column = u32::from(self.was_likely)
            + (self.run_length as u32 >> 26 & 0x20)
            + binary_class(suffix_count)
            + 8 * u32::from(self.is_high)
            + 16 * u32::from(symbol >= 0x40);
        let row = self.frequency(state) as usize - 1;
        let probability = &mut self.binary[row][column as usize];
        let old = u32::from(*probability);
        let less = old - ((old + (1 << (PERIOD_BITS - 2))) >> PERIOD_BITS);
        let size = (self.coder.range >> BIT_SCALE) * old;
        if self.coder.code.wrapping_sub(self.coder.low) < size {
            *probability = (less + (1 << PERIOD_BITS)) as u16;
            self.coder.range = size;
            self.coder.normalize(input)?;
            self.found = state;
            self.was_likely = true;
            self.run_length += 1;
            let frequency = self.frequency(state);
            self.set_frequency(state, frequency + u32::from(frequency < 128));
            self.next_context();
            return Ok(true);
        }
        const INITIAL_ESCAPES: [u8; 16] = [25, 14, 9, 7, 5, 5, 4, 4, 4, 3, 3, 3, 2, 2, 2, 2];
        *probability = less as u16;
        self.initial_escape = INITIAL_ESCAPES[(less >> 10) as usize].into();
        self.coder.low = self.coder.low.wrapping_add(size);
        self.coder.range = (self.coder.range & !((1 << BIT_SCALE) - 1)).wrapping_sub(size);
        self.was_likely = false;
        Ok(false)
    }

    /// Count the byte just found.
    fn count_found(&mut self, context: u32) {
        let frequency = self.frequency(self.found) + 4;
        self.set_sum(context, self.sum(context) + 4);
        self.set_frequency(self.found, frequency);
        if frequency > MAX_FREQUENCY {
            self.rescale();
        }
    }

    /// The same for a byte that was not the first in its context.
    fn count_found_later(&mut self, context: u32) {
        let frequency = self.frequency(self.found) + 4;
        self.set_sum(context, self.sum(context) + 4);
        self.set_frequency(self.found, frequency);
        let previous = self.found - STATE;
        if frequency > self.frequency(previous) {
            self.swap_states(self.found, previous);
            self.found = previous;
            if frequency > MAX_FREQUENCY {
                self.rescale();
            }
        }
    }
}

/// The number of the smallest size with at least `units` units.
fn size_number(units: u32) -> usize {
    SIZE_NUMBERS[units as usize - 1].into()
}

#[cold]
fn damaged() -> Error {
    Error::corrupt("the packed data is damaged")
}
