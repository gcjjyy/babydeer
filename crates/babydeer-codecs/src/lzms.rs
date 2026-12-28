//! LZMS, the method of the images from which Windows installs itself (ESD files).
//!
//! Microsoft has not documented it. What follows was found out by the authors of wimlib
//! and 7-Zip and agrees with real files.
//!
//! A chunk, usually of 64 MiB, consists of 16-bit little-endian words and is read from both
//! ends. From the beginning come yes-or-no decisions, written with arithmetic coding, from
//! the end symbols in Huffman codes and plain numbers, with the highest bit of every word
//! first. Nothing in it says how a chunk is coded: all statistics begin with fixed
//! values and follow what has been unpacked.
//!
//! **Decisions.** `range` begins with all bits set and `code` with the first two words, the
//! first one being the upper half. Whenever `range` is below 65536, both move up by 16 bits,
//! and the next word completes `code`. 0 has a probability of *p*/64, where *p* is how often it
//! was the answer in the last 64 decisions of the same kind in the same situation, but at least
//! 1 and at most 63; in the beginning it is as if these had been 32 zeros and then 0101…
//! The situation is what the last 4 to 6 decisions of this kind were.
//!
//! **Symbols.** The codes are made from how often every symbol has occurred, plus 1. They are
//! renewed after a number of symbols; then all counts are halved, and 1 is added. There can be
//! several best codes for the same counts, so the way to make them matters, see
//! `code_lengths`.
//!
//! | Items | Decisions |
//! |---|---|
//! | literal | 0 |
//! | match | 1, 0 |
//! | delta match | 1, 1 |
//!
//! A *match* repeats earlier data. Next comes the distance: decision 0 stands for a new one,
//! which is written as the symbol of a slot (a range of distances) and as many bits as
//! belong to the slot. 1 stands for one of the last three, with 0, 10 or 11 to tell which. A
//! distance joins them only after the item that follows its match, and leaves its old place
//! when it is used again. The length is written like a distance, with slots of its own.
//!
//! A *delta match* does the same for the differences between bytes that stand 1, 2, 4 … or 128
//! bytes apart, as in tables and in uncompressed sound. The power of two is a symbol in
//! front of the distance, which counts such steps, and is remembered with it.
//!
//! **Programs.** After unpacking, the whole chunk is searched for x86 instructions that contain
//! addresses, see `restore_addresses`. Compressors do the opposite with every chunk,
//! whatever it contains.

use babydeer_core::{Error, Result};

use crate::{history::repeat, prefix::PrefixCode};

/// Largest chunk of the known compressors.
pub const MAX_CHUNK_LEN: usize = 1 << 30;

/// How many bytes at the end are not reliable when only the beginning of a chunk is unpacked.
pub const MARGIN: usize = 16;

/// Symbols of the largest code.
const MAX_SYMBOLS: usize = 799;

/// After how many symbols codes are renewed.
const OFTEN: u32 = 512;
const SELDOM: u32 = 1024;

/// A range of numbers: the first one, and how many bits tell which one it is.
#[derive(Debug, Clone, Copy)]
struct Slot {
    first: u32,
    bits: u32,
}

/// Slots that follow each other from 1 on, so many for every number of bits.
const fn slots<const COUNT: usize>(counts: &[u8]) -> [Slot; COUNT] {
    let mut slots = [Slot { first: 1, bits: 0 }; COUNT];
    let mut first = 1;
    let mut slot = 0;
    let mut bits = 0;
    while bits < counts.len() {
        let mut left = counts[bits];
        while left > 0 {
            slots[slot] = Slot {
                first,
                bits: bits as u32,
            };
            first += 1 << bits;
            slot += 1;
            left -= 1;
        }
        bits += 1;
    }
    assert!(slot == COUNT);
    slots
}

const DISTANCES: [Slot; MAX_SYMBOLS] = slots(&[
    8, 0, 9, 7, 10, 15, 15, 20, 20, 30, 33, 40, 42, 45, 60, 73, 80, 85, 95, 105, 6, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 1,
]);
const LENGTHS: [Slot; 54] = slots(&[
    26, 4, 6, 4, 5, 2, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1,
]);

fn damaged() -> Error {
    Error::corrupt("the LZMS data is damaged")
}

fn too_short() -> Error {
    Error::truncated("the LZMS data ends too early")
}

/// Answers of one kind of decision.
#[derive(Debug, Clone, Copy)]
struct Kind<const SITUATIONS: usize> {
    /// The latest answers. Only as many count as there are situations for.
    answers: usize,
    situations: [Situation; SITUATIONS],
}

#[derive(Debug, Clone, Copy)]
struct Situation {
    /// How many of the last 64 answers were 0.
    zeros: u32,
    /// These answers, the latest one in the lowest bit.
    answers: u64,
}

impl<const SITUATIONS: usize> Kind<SITUATIONS> {
    fn new() -> Self {
        let situation = Situation {
            zeros: 48,
            answers: 0x5555_5555,
        };
        Kind {
            answers: 0,
            situations: [situation; SITUATIONS],
        }
    }
}

/// The decisions from the beginning of a chunk.
struct Decisions<'a> {
    data: &'a [u8],
    pos: usize,
    range: u32,
    code: u32,
}

impl<'a> Decisions<'a> {
    fn new(data: &'a [u8]) -> Self {
        let mut decisions = Decisions {
            data,
            pos: 0,
            range: u32::MAX,
            code: 0,
        };
        decisions.code = decisions.word() << 16 | decisions.word();
        decisions
    }

    /// Behind the end of the data there are zeros.
    #[inline(always)]
    fn word(&mut self) -> u32 {
        let word = self.data.get(self.pos..).and_then(<[u8]>::first_chunk);
        self.pos += 2;
        word.map_or(0, |word| u16::from_le_bytes(*word).into())
    }

    #[inline(always)]
    fn next<const SITUATIONS: usize>(&mut self, kind: &mut Kind<SITUATIONS>) -> bool {
        if self.range >> 16 == 0 {
            self.range <<= 16;
            self.code = self.code << 16 | self.word();
        }
        let situation = &mut kind.situations[kind.answers % SITUATIONS];
        let bound = (self.range >> 6) * situation.zeros.clamp(1, 63);
        let answer = self.code >= bound;
        if answer {
            self.range -= bound;
            self.code -= bound;
        } else {
            self.range = bound;
        }
        let oldest = (situation.answers >> 63) as u32;
        situation.zeros = situation.zeros + oldest - u32::from(answer);
        situation.answers = situation.answers << 1 | u64::from(answer);
        kind.answers = kind.answers << 1 | usize::from(answer);
        answer
    }

    /// Which one of the last three sources is used again.
    #[inline(always)]
    fn recent<const SITUATIONS: usize>(&mut self, kinds: &mut [Kind<SITUATIONS>; 2]) -> usize {
        let [first, second] = kinds;
        if !self.next(first) {
            0
        } else if !self.next(second) {
            1
        } else {
            2
        }
    }
}

/// The bits from the end of a chunk.
///
/// [`refill`](Self::refill) makes sure of 48 bits. Taking them does not check anything.
struct Bits<'a> {
    data: &'a [u8],
    /// Behind the word that is read next.
    pos: usize,
    /// The next bits, beginning with the highest. What follows the first `count` is
    /// either zero or already right.
    bits: u64,
    count: u32,
    /// Words that would have been needed in front of the data.
    missing: usize,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self {
        Bits {
            data,
            pos: data.len(),
            bits: 0,
            count: 0,
            missing: 0,
        }
    }

    #[inline(always)]
    fn refill(&mut self) {
        let words = self.data[..self.pos].last_chunk();
        let Some(words) = words else {
            return self.refill_at_end();
        };
        self.bits |= u64::from_le_bytes(*words) >> self.count;
        let words = (63 - self.count) / 16;
        self.count += 16 * words;
        self.pos -= 2 * words as usize;
    }

    #[cold]
    fn refill_at_end(&mut self) {
        while self.count < 48 {
            let word = match self.data[..self.pos].last_chunk() {
                Some(word) => {
                    self.pos -= 2;
                    u16::from_le_bytes(*word)
                }
                None => {
                    self.missing += 1;
                    0
                }
            };
            self.bits |= u64::from(word) << (48 - self.count);
            self.count += 16;
        }
    }

    #[inline(always)]
    fn skip(&mut self, count: u32) {
        self.bits <<= count;
        self.count -= count;
    }

    #[inline(always)]
    fn take(&mut self, count: u32) -> u32 {
        let value = self.bits >> 1 >> (63 - count);
        self.skip(count);
        value as u32
    }

    /// Whether bits have been used that are not there.
    fn is_overrun(&self) -> bool {
        16 * self.missing > self.count as usize
    }
}

/// A code that follows the frequencies of its symbols.
#[derive(Debug, Clone)]
struct AdaptiveCode<const TABLE: usize> {
    code: PrefixCode<TABLE>,
    counts: Vec<u16>,
    lengths: Vec<u8>,
    interval: u32,
    /// How many symbols will still be read with this code.
    left: u32,
}

impl<const TABLE: usize> AdaptiveCode<TABLE> {
    fn new(interval: u32) -> Self {
        AdaptiveCode {
            code: PrefixCode::new(),
            counts: Vec::new(),
            lengths: Vec::new(),
            interval,
            left: 0,
        }
    }

    fn reset(&mut self, symbols: usize) {
        self.counts.clear();
        self.counts.resize(symbols, 1);
        self.lengths.resize(symbols, 0);
        self.renew();
    }

    #[inline(always)]
    fn symbol(&mut self, bits: &mut Bits<'_>) -> usize {
        // Every symbol has got a code, so there is always one.
        let (symbol, len) = self.code.find(bits.bits).unwrap_or_default();
        bits.skip(len);
        self.counts[symbol] += 1;
        self.left -= 1;
        if self.left == 0 {
            self.renew();
        }
        symbol
    }

    /// The number that a slot and some more bits stand for.
    #[inline(always)]
    fn number(&mut self, slots: &[Slot], bits: &mut Bits<'_>) -> usize {
        let slot = slots[self.symbol(bits)];
        (slot.first + bits.take(slot.bits)) as usize
    }

    #[inline(never)]
    fn renew(&mut self) {
        code_lengths(&self.counts, &mut self.lengths);
        let result = self.code.set(&self.lengths);
        debug_assert!(result.is_ok(), "{:?}", self.counts);
        for count in &mut self.counts {
            *count = *count / 2 + 1;
        }
        self.left = self.interval;
    }
}

/// The lengths of the best code for symbols that occurred `counts` times, at least once each
/// and no more than a few thousand times together.
///
/// This is the usual way of joining the two rarest things, symbols or groups made before, until
/// there is only one group. If a symbol and a group are equally rare, the symbol is taken
/// first. Of the lengths that come out, rarer symbols get the longer ones; among equally
/// frequent ones, those with smaller numbers.
fn code_lengths(counts: &[u16], lengths: &mut [u8]) {
    const LONGEST: usize = 31;
    let symbols = &by_count(counts)[..counts.len()];
    let groups = counts.len().saturating_sub(1);

    // Later groups are never rarer than earlier ones, so both lists are in order.
    let mut totals = [0u16; MAX_SYMBOLS];
    let mut parents = [0u16; MAX_SYMBOLS];
    let mut members = [0u16; MAX_SYMBOLS];
    let mut next_symbol = 0;
    let mut next_group = 0;
    for group in 0..groups {
        let mut total = 0;
        for _ in 0..2 {
            let symbol = symbols.get(next_symbol).map(|s| counts[usize::from(*s)]);
            match symbol {
                Some(count) if next_group == group || count <= totals[next_group] => {
                    total += count;
                    members[group] += 1;
                    next_symbol += 1;
                }
                _ => {
                    total += totals[next_group];
                    parents[next_group] = group as u16;
                    next_group += 1;
                }
            }
        }
        totals[group] = total;
    }

    let mut depths = [0u8; MAX_SYMBOLS];
    let mut of_length = [0u16; LONGEST + 1];
    for group in (0..groups).rev() {
        let depth = match group + 1 == groups {
            true => 1,
            false => depths[usize::from(parents[group])] + 1,
        };
        depths[group] = depth.min(LONGEST as u8);
        of_length[usize::from(depths[group])] += members[group];
    }

    let mut symbols = symbols.iter();
    for len in (1..=LONGEST).rev() {
        for symbol in symbols.by_ref().take(of_length[len].into()) {
            lengths[usize::from(*symbol)] = len as u8;
        }
    }
}

/// The symbols in the order of their counts and, where these are equal, of their numbers.
fn by_count(counts: &[u16]) -> [u16; MAX_SYMBOLS] {
    // Few symbols are more frequent than this.
    const MANY: usize = 255;
    let mut order = [0; MAX_SYMBOLS];
    // Where the symbols with a certain count begin, and those with more behind them.
    let mut starts = [0u16; MANY + 2];
    for &count in counts {
        starts[usize::from(count).min(MANY) + 1] += 1;
    }
    let mut start = 0;
    for next in &mut starts {
        start += *next;
        *next = start;
    }
    for (symbol, &count) in counts.iter().enumerate() {
        let place = &mut starts[usize::from(count).min(MANY)];
        order[usize::from(*place)] = symbol as u16;
        *place += 1;
    }
    let frequent = usize::from(starts[MANY - 1])..counts.len();
    order[frequent].sort_unstable_by_key(|&symbol| (counts[usize::from(symbol)], symbol));
    order
}

/// The sources that can be used again. The last place is only there for those that are about
/// to move up or to be forgotten.
#[derive(Debug, Clone, Copy)]
struct Recent<T> {
    sources: [T; 4],
    /// The source of the last item, which joins the others after the next one.
    latest: Option<T>,
}

impl<T: Copy> Recent<T> {
    fn new(sources: [T; 4]) -> Self {
        Recent {
            sources,
            latest: None,
        }
    }

    #[inline(always)]
    fn take(&mut self, index: usize) -> T {
        let source = self.sources[index];
        self.sources.copy_within(index + 1.., index);
        source
    }

    /// Go on to the next item. The current one had this source.
    #[inline(always)]
    fn advance(&mut self, source: Option<T>) {
        if let Some(latest) = self.latest {
            self.sources.copy_within(..3, 1);
            self.sources[0] = latest;
        }
        self.latest = source;
    }
}

/// Unpacks chunks.
#[derive(Debug)]
pub struct ChunkDecoder {
    literals: AdaptiveCode<1024>,
    distances: AdaptiveCode<2048>,
    lengths: AdaptiveCode<512>,
    delta_powers: AdaptiveCode<64>,
    delta_distances: AdaptiveCode<2048>,
    /// See [`restore_addresses`].
    targets: Vec<i32>,
}

impl Default for ChunkDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl ChunkDecoder {
    pub fn new() -> Self {
        ChunkDecoder {
            literals: AdaptiveCode::new(SELDOM),
            distances: AdaptiveCode::new(SELDOM),
            lengths: AdaptiveCode::new(OFTEN),
            delta_powers: AdaptiveCode::new(OFTEN),
            delta_distances: AdaptiveCode::new(SELDOM),
            targets: Vec::new(),
        }
    }

    /// Unpack a chunk of `size` bytes. If `out` is shorter than that, it gets only the
    /// beginning, whose last [`MARGIN`] bytes may be wrong.
    pub fn unpack(&mut self, input: &[u8], size: usize, out: &mut [u8]) -> Result<()> {
        if size > MAX_CHUNK_LEN {
            return Err(Error::unsupported_method("LZMS with chunks of over 1 GiB"));
        }
        if out.len() > size || input.len() < 4 || !input.len().is_multiple_of(2) {
            return Err(damaged());
        }
        // Slots for distances that cannot occur are left out.
        let slots = DISTANCES.partition_point(|slot| (slot.first as usize) < size);
        let slots = slots.max(2);
        self.literals.reset(256);
        self.distances.reset(slots);
        self.lengths.reset(LENGTHS.len());
        self.delta_powers.reset(8);
        self.delta_distances.reset(slots);

        self.items(input, size, out)?;
        restore_addresses(out, size, &mut self.targets);
        Ok(())
    }

    fn items(&mut self, input: &[u8], size: usize, out: &mut [u8]) -> Result<()> {
        let mut decisions = Decisions::new(input);
        let mut bits = Bits::new(input);
        let mut is_match = Kind::<16>::new();
        let mut is_delta = Kind::<32>::new();
        let mut is_recent = Kind::<64>::new();
        let mut which = [Kind::<64>::new(); 2];
        let mut is_recent_delta = Kind::<64>::new();
        let mut which_delta = [Kind::<64>::new(); 2];
        let mut recent = Recent::new([1, 2, 3, 4]);
        let mut recent_deltas = Recent::new([(0, 1), (0, 2), (0, 3), (0, 4)]);

        let mut at = 0;
        while at < out.len() {
            bits.refill();
            if !decisions.next(&mut is_match) {
                out[at] = self.literals.symbol(&mut bits) as u8;
                at += 1;
                recent.advance(None);
                recent_deltas.advance(None);
                continue;
            }

            if !decisions.next(&mut is_delta) {
                let distance = if decisions.next(&mut is_recent) {
                    recent.take(decisions.recent(&mut which))
                } else {
                    self.distances.number(&DISTANCES, &mut bits)
                };
                recent.advance(Some(distance));
                recent_deltas.advance(None);
                bits.refill();
                let len = self.lengths.number(&LENGTHS, &mut bits);
                if distance > at || len > size - at {
                    return Err(damaged());
                }
                // Only at the end of an incomplete chunk there is less room.
                let len = len.min(out.len() - at);
                repeat(out, at, distance, len);
                at += len;
                continue;
            }

            let (power, steps) = if decisions.next(&mut is_recent_delta) {
                recent_deltas.take(decisions.recent(&mut which_delta))
            } else {
                let power = self.delta_powers.symbol(&mut bits);
                bits.refill();
                (power, self.delta_distances.number(&DISTANCES, &mut bits))
            };
            recent.advance(None);
            recent_deltas.advance(Some((power, steps)));
            bits.refill();
            let len = self.lengths.number(&LENGTHS, &mut bits);
            let step = 1 << power;
            // Both numbers are below 2 to the power of 32.
            let reach = (steps as u64 + 1) << power;
            if reach > at as u64 || len > size - at {
                return Err(damaged());
            }
            let len = len.min(out.len() - at);
            repeat_differences(&mut out[at - reach as usize..at + len], step, len);
            at += len;
        }
        // Both ends may have been read a little further than they were used.
        if decisions.pos > input.len() + 4 || bits.is_overrun() {
            return Err(too_short());
        }
        Ok(())
    }
}

/// Fill the last `len` bytes so that they differ from those `step` bytes before by as
/// much as at the beginning of `out`.
fn repeat_differences(out: &mut [u8], step: usize, len: usize) {
    let start = out.len() - len;
    for i in 0..len {
        let difference = out[i + step].wrapping_sub(out[i]);
        out[start + i] = out[start + i - step].wrapping_add(difference);
    }
}

/// Turn the absolute addresses in x86 instructions back into relative ones, in a chunk of
/// `size` bytes of which `data` is the beginning.
///
/// Compressors look for the instructions below, whose operands are relative to their own
/// position, and replace them by the address they lead to, because that is the same
/// wherever it is used. But they do so only near places that have proved to be code: where two
/// instructions less than 64 KiB apart led to the same address (its lower 16 bits, to be
/// precise). This has to be followed step by step to find the same places.
///
/// `targets` is where the last instruction ended that led to each address, kept only to save
/// memory allocations.
fn restore_addresses(data: &mut [u8], size: usize, targets: &mut Vec<i32>) {
    const NEVER: i32 = -(1 << 16);
    /// How far away proof may be, in bytes.
    const NEAR: i32 = 1023;
    const NEAR_CALL: i32 = 511;

    targets.clear();
    targets.resize(1 << 16, NEVER);
    let mut proof = -NEAR - 1;
    // The first byte and the last 16 are always left alone.
    let end = size.min(data.len() + MARGIN).saturating_sub(16);
    let mut at = 1;
    while at < end {
        let Some(&byte) = data.get(at) else { break };
        if !IS_OPCODE[usize::from(byte)] {
            at += 1;
            continue;
        }
        let Some(&[_, second, third]) = data[at..].first_chunk() else {
            break;
        };
        let (opcode_len, near) = match byte {
            // mov r, [rip + x]
            0x48 if second == 0x8b && third & 0xf7 == 5 => (3, NEAR),
            // lea r, [rip + x]
            0x48 | 0x4c if second == 0x8d && third & 7 == 5 => (3, NEAR),
            // call x
            0xe8 => (1, NEAR_CALL),
            // jmp x: left as it is
            0xe9 => {
                at += 5;
                continue;
            }
            // lock add dword [rip + x], n
            0xf0 if second == 0x83 && third == 5 => (3, NEAR),
            // call [rip + x]
            0xff if second == 0x15 => (2, NEAR),
            _ => {
                at += 1;
                continue;
            }
        };
        let Some(operand) = data[at + opcode_len..].first_chunk_mut() else {
            break;
        };
        let here = at as i32;
        let mut relative = i32::from_le_bytes(*operand);
        if here - proof <= near {
            relative = relative.wrapping_sub(here);
            *operand = relative.to_le_bytes();
        }
        let address = relative.wrapping_add(here) as u16;
        let last = here + opcode_len as i32 + 3;
        let target = &mut targets[usize::from(address)];
        if last - *target < 1 << 16 {
            proof = last;
        }
        *target = last;
        at += opcode_len + 4;
    }
}

const IS_OPCODE: [bool; 256] = {
    let mut opcodes = [false; 256];
    let list = [0x48, 0x4c, 0xe8, 0xe9, 0xf0, 0xff];
    let mut i = 0;
    while i < list.len() {
        opcodes[list[i]] = true;
        i += 1;
    }
    opcodes
};
