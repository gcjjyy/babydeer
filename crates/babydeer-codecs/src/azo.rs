//! AZO, a compression method that ALZip uses in EGG archives for programs and
//! drivers.
//!
//! Ported from `azo_c99.c`, the decoder of FultaArc,
//! <https://github.com/rubidus-api/fultaarc_c_lib>,
//! Copyright (c) 2026 FultaArc contributors, licensed MIT OR BSD-2-Clause.
//!
//! There is a decoder only. Compressing is the subject of the Korean patent
//! KR 10-1049699 of ESTsoft, which is in force until 2029.
//!
//! # Stream
//!
//! ```text
//! '1' | flags (1) | chunk ... | 12 zero bytes
//! chunk:  unpacked size (4) | packed size (4) | both xor-ed (4) | data
//! ```
//!
//! The numbers are big-endian. ALZip makes chunks of up to 512 KiB, which do not
//! depend on each other. Data that is as long packed as unpacked is stored. Bit 0
//! of the flags says that the targets of x86 calls and jumps have been replaced
//! by absolute addresses, counted from the start of the chunk.
//!
//! # Chunk
//!
//! A chunk is a sequence of bytes and of matches, i.e. copies of earlier data:
//!
//! * Flag "match", except for the very first byte.
//! * Without it, a byte. Its model depends on the byte before it.
//! * With it, the flag "table". If set, one of the last 128 matches is repeated:
//!   the flag "recent" and one bit select one of the two used last, otherwise
//!   seven bits give the position in the table, where the last one used is first.
//!   A match is remembered by the position it was written to and its length.
//! * Without "table", the flag "repeat" and one bit select one of the last two
//!   distances, otherwise a distance slot follows. The length slot is coded with
//!   a model that depends on the distance slot.
//!
//! Slots stand for ranges that become wider in steps; the position inside the
//! range follows as an evenly distributed number.
//!
//! Every flag has 256 models, selected by its own last eight values. Bytes and
//! lengths have two sets of models: one for every context, one for a group of
//! contexts. The set that predicted better so far is used, both learn.
//!
//! All of it is written with a binary arithmetic coder working on 32-bit
//! intervals (Witten, Neal and Cleary, 1987). Bits after the end count as zero.

use std::{
    fmt,
    io::{self, Read},
};

use babydeer_core::{Error, ErrorCode};

/// Larger chunks are refused. ALZip never exceeds 512 KiB.
const CHUNK_MAX: u32 = 64 << 20;
const VERSION: u8 = b'1';
const X86_FILTER: u8 = 1;
/// So many bits after the end of a chunk may be needed to decode the last ones.
const OVERRUN: usize = 64;
const MATCHES: usize = 128;

/// The most memory needed for unpacking a stream to `size` bytes.
pub fn memory_needed(size: u64) -> u64 {
    2 * size.min(CHUNK_MAX.into()) + size_of::<Model>() as u64
}

/// Unpacks a stream up to its end mark.
pub struct AzoDecoder<R> {
    inner: R,
    filter: Option<bool>,
    model: Option<Box<Model>>,
    packed: Vec<u8>,
    chunk: Vec<u8>,
    /// How much of `chunk` has been handed out.
    given: usize,
    /// Reported after everything unpacked before it.
    failure: Option<io::Error>,
    finished: bool,
}

impl<R> fmt::Debug for AzoDecoder<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AzoDecoder")
    }
}

impl<R: Read> AzoDecoder<R> {
    pub fn new(inner: R) -> Self {
        AzoDecoder {
            inner,
            filter: None,
            model: None,
            packed: Vec::new(),
            chunk: Vec::new(),
            given: 0,
            failure: None,
            finished: false,
        }
    }

    fn next_chunk(&mut self) -> io::Result<()> {
        self.given = 0;
        self.chunk.clear();
        let filter = match self.filter {
            Some(filter) => filter,
            None => {
                let mut header = [0; 2];
                self.read_exact(&mut header)?;
                let [version, flags] = header;
                if version != VERSION {
                    return Err(Error::unsupported_method(format!(
                        "version {version:#04x} of the AZO method is not known"
                    ))
                    .into());
                }
                *self.filter.insert(flags & X86_FILTER != 0)
            }
        };
        let mut header = [0; 12];
        self.read_exact(&mut header)?;
        let mut numbers = header.as_chunks().0.iter().map(|n| u32::from_be_bytes(*n));
        let mut number = || numbers.next().unwrap_or_default();
        let (size, packed, check) = (number(), number(), number());
        if check != size ^ packed || packed > size || size > CHUNK_MAX {
            return Err(corrupt());
        }
        if packed == 0 {
            self.finished = size == 0;
            return if self.finished {
                Ok(())
            } else {
                Err(corrupt())
            };
        }
        let (size, packed) = (size as usize, packed as usize);
        self.packed.clear();
        (&mut self.inner)
            .take(packed as u64)
            .read_to_end(&mut self.packed)?;
        let complete = self.packed.len() == packed;
        let result = if size == packed {
            std::mem::swap(&mut self.packed, &mut self.chunk);
            Ok(())
        } else {
            let model = self.model.get_or_insert_with(Model::new);
            model.reset();
            decode_chunk(model, &self.packed, size, &mut self.chunk)
        };
        if filter {
            restore_x86(&mut self.chunk);
        }
        if complete { result } else { Err(truncated()) }
    }

    fn read_exact(&mut self, buf: &mut [u8]) -> io::Result<()> {
        self.inner.read_exact(buf).map_err(|e| match e.kind() {
            io::ErrorKind::UnexpectedEof => truncated(),
            _ => e,
        })
    }
}

impl<R: Read> Read for AzoDecoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            let ready = &self.chunk[self.given..];
            if !ready.is_empty() {
                let n = ready.len().min(buf.len());
                buf[..n].copy_from_slice(&ready[..n]);
                self.given += n;
                return Ok(n);
            }
            if let Some(failure) = self.failure.take() {
                self.finished = true;
                return Err(failure);
            }
            if self.finished {
                return Ok(0);
            }
            self.failure = self.next_chunk().err();
        }
    }
}

fn corrupt() -> io::Error {
    Error::corrupt("the AZO data is damaged").into()
}

fn truncated() -> io::Error {
    Error::new(ErrorCode::Truncated, "the AZO data ends too early").into()
}

/// Reads an arithmetic-coded chunk. `low <= code <= high` always holds.
struct Coder<'a> {
    data: &'a [u8],
    /// In bits.
    position: usize,
    low: u32,
    high: u32,
    code: u32,
    corrupt: bool,
}

impl<'a> Coder<'a> {
    fn new(data: &'a [u8]) -> Self {
        let mut coder = Coder {
            data,
            position: 0,
            low: 0,
            high: u32::MAX,
            code: 0,
            corrupt: false,
        };
        coder.code = coder.take(32);
        coder
    }

    /// The next 1 to 32 bits of the data.
    fn take(&mut self, count: u32) -> u32 {
        let start = self.position / 8;
        let word = match self.data.get(start..).and_then(|d| d.first_chunk()) {
            Some(bytes) => u64::from_be_bytes(*bytes),
            None => {
                let mut bytes = [0; 8];
                for (byte, &there) in bytes.iter_mut().zip(self.data.iter().skip(start)) {
                    *byte = there;
                }
                u64::from_be_bytes(bytes)
            }
        };
        let word = word << (self.position % 8);
        self.position += count as usize;
        self.corrupt |= self.position > 8 * self.data.len() + OVERRUN;
        (word >> (64 - count)) as u32
    }

    /// Drop leading bits on which both ends of the interval agree, and those
    /// that keep it apart around the middle.
    fn normalize(&mut self) {
        let same = (self.low ^ self.high).leading_zeros();
        if same == 32 {
            (self.low, self.high) = (0, u32::MAX);
            self.code = self.take(32);
        } else if same > 0 {
            self.low <<= same;
            self.high = self.high << same | ((1 << same) - 1);
            self.code = self.code << same | self.take(same);
        }
        let apart = ((self.low & !self.high) << 1).leading_ones();
        if apart > 0 {
            const TOP: u32 = 1 << 31;
            self.low = self.low << apart & !TOP;
            self.high = self.high << apart | TOP | ((1 << apart) - 1);
            self.code = self.code & TOP | self.code << apart & !TOP | self.take(apart);
        }
    }

    /// Size of the interval, more than a quarter of the number range.
    fn range(&self) -> u64 {
        u64::from(self.high - self.low) + 1
    }

    /// One bit that is zero with the probability `zero / 2^scale`.
    fn bit(&mut self, zero: u16, scale: u32) -> usize {
        let split = ((self.range() >> scale) * u64::from(zero)) as u32;
        let bit = if self.code - self.low < split {
            self.high = self.low + (split - 1);
            0
        } else {
            self.low += split;
            1
        };
        self.normalize();
        bit
    }

    /// A number of `count` evenly distributed bits.
    fn uniform(&mut self, count: u32) -> u32 {
        let share = self.range() >> count;
        let value = u64::from(self.code - self.low) / share;
        if value >> count != 0 {
            self.corrupt = true;
            return 0;
        }
        self.low += (value * share) as u32;
        self.high = self.low + (share - 1) as u32;
        self.normalize();
        value as u32
    }
}

const FLAG_BITS: u32 = 12;
const TREE_BITS: u32 = 10;
const HALF: u16 = 1 << (TREE_BITS - 1);

/// Move a probability of zero towards the bit that was found.
fn adapt(zero: &mut u16, bit: usize, scale: u32, speed: u32) {
    if bit == 0 {
        *zero += ((1 << scale) - *zero) >> speed;
    } else {
        *zero -= *zero >> speed;
    }
}

/// A flag that is predicted from its own past.
struct Flag {
    zero: [u16; 256],
    past: u8,
}

impl Flag {
    const NEW: Flag = Flag {
        zero: [1 << (FLAG_BITS - 1); 256],
        past: 0,
    };

    fn read(&mut self, coder: &mut Coder<'_>) -> bool {
        let zero = &mut self.zero[usize::from(self.past)];
        let bit = coder.bit(*zero, FLAG_BITS);
        adapt(zero, bit, FLAG_BITS, 6);
        self.past = self.past << 1 | bit as u8;
        bit == 1
    }
}

/// The bits of a symbol, highest first, each predicted from those before it.
fn read_tree<const N: usize>(tree: &mut [u16; N], coder: &mut Coder<'_>) -> usize {
    let mut node = 1;
    while node < N {
        let zero = &mut tree[node];
        let bit = coder.bit(*zero, TREE_BITS);
        adapt(zero, bit, TREE_BITS, 4);
        node = 2 * node + bit;
    }
    node - N
}

/// Trees for symbols with a context: one per context and one per group.
struct DualTrees<const N: usize> {
    fine: [[u16; N]; N],
    coarse: [[u16; N]; 8],
    /// Positive while the group has predicted better than the context.
    balance: [i32; N],
}

impl<const N: usize> DualTrees<N> {
    const NEW: Self = DualTrees {
        fine: [[HALF; N]; N],
        coarse: [[HALF; N]; 8],
        balance: [0; N],
    };

    fn read(&mut self, context: usize, coder: &mut Coder<'_>) -> usize {
        let fine = &mut self.fine[context];
        let coarse = &mut self.coarse[context / (N / 8)];
        let balance = &mut self.balance[context];
        let use_coarse = *balance > 0;
        // Products of the probabilities that the bits found had in either tree.
        let (mut fine_score, mut coarse_score) = (1u32 << 20, 1u32 << 20);
        let mut node = 1;
        while node < N {
            let (fine, coarse) = (&mut fine[node], &mut coarse[node]);
            let bit = coder.bit(if use_coarse { *coarse } else { *fine }, TREE_BITS);
            adapt(fine, bit, TREE_BITS, 4);
            adapt(coarse, bit, TREE_BITS, 4);
            if fine_score.max(coarse_score) >= 1 << 22 {
                fine_score >>= TREE_BITS;
                coarse_score >>= TREE_BITS;
            }
            let chance = |zero: u16| match bit {
                0 => u32::from(zero),
                _ => (1 << TREE_BITS) - u32::from(zero),
            };
            fine_score *= chance(*fine);
            coarse_score *= chance(*coarse);
            node = 2 * node + bit;
        }
        *balance = match coarse_score.cmp(&fine_score) {
            std::cmp::Ordering::Greater => balance.saturating_add(1),
            std::cmp::Ordering::Equal => *balance,
            std::cmp::Ordering::Less => balance.saturating_sub(1),
        };
        node - N
    }
}

struct Model {
    is_match: Flag,
    is_table: Flag,
    is_recent: Flag,
    is_repeat: Flag,
    recent: [u16; 2],
    table: [u16; MATCHES],
    repeat: [u16; 2],
    distance: [u16; 128],
    literal: DualTrees<256>,
    length: DualTrees<128>,
}

impl Model {
    const NEW: Model = Model {
        is_match: Flag::NEW,
        is_table: Flag::NEW,
        is_recent: Flag::NEW,
        is_repeat: Flag::NEW,
        recent: [HALF; 2],
        table: [HALF; MATCHES],
        repeat: [HALF; 2],
        distance: [HALF; 128],
        literal: DualTrees::NEW,
        length: DualTrees::NEW,
    };

    fn new() -> Box<Model> {
        Box::new(Model::NEW)
    }

    fn reset(&mut self) {
        *self = Model::NEW;
    }
}

/// Take the entry at `index` to the front.
fn move_to_front(pair: &mut [usize; 2], index: usize) -> usize {
    if index == 1 {
        pair.swap(0, 1);
    }
    pair[0]
}

/// The last matches, the one used last first, as (position, length).
struct MatchTable {
    entries: [(usize, usize); MATCHES],
    first: usize,
}

impl MatchTable {
    fn new() -> Self {
        MatchTable {
            entries: std::array::from_fn(|i| (0, i + 2)),
            first: 0,
        }
    }

    fn push(&mut self, position: usize, length: usize) {
        self.first = (self.first + MATCHES - 1) % MATCHES;
        self.entries[self.first] = (position, length);
    }

    fn move_to_front(&mut self, index: usize) -> (usize, usize) {
        let found = self.entries[(self.first + index) % MATCHES];
        for i in (1..=index).rev() {
            self.entries[(self.first + i) % MATCHES] = self.entries[(self.first + i - 1) % MATCHES];
        }
        self.entries[self.first] = found;
        found
    }
}

/// Slots with ranges that double in width after every `GROUP` slots, starting
/// after `LINEAR` slots for single values. The first slot stands for `MIN`.
struct Slots<const LINEAR: usize, const GROUP: usize, const MIN: usize>;

type DistanceSlots = Slots<16, 4, 1>;
type LengthSlots = Slots<32, 8, 2>;

impl<const LINEAR: usize, const GROUP: usize, const MIN: usize> Slots<LINEAR, GROUP, MIN> {
    fn read_value(slot: usize, coder: &mut Coder<'_>) -> usize {
        if slot < LINEAR + GROUP {
            return slot + MIN;
        }
        let bits = (slot - LINEAR) / GROUP;
        let start = LINEAR + GROUP * ((1 << bits) - 1) + (((slot - LINEAR) % GROUP) << bits);
        MIN + start + coder.uniform(bits as u32) as usize
    }

    fn slot_of(value: usize) -> usize {
        let value = value - MIN;
        if value < LINEAR + GROUP {
            return value;
        }
        // Counted from here, a range that is 2^n wide starts at GROUP * 2^n.
        let value = value - LINEAR + GROUP;
        let bits = (value / GROUP).ilog2() as usize;
        LINEAR + GROUP * bits + (value >> bits) - GROUP
    }
}

fn decode_chunk(model: &mut Model, data: &[u8], size: usize, out: &mut Vec<u8>) -> io::Result<()> {
    // A tiny chunk may claim to be huge; let the memory grow with real data.
    out.reserve(size.min(1 << 20));
    let coder = &mut Coder::new(data);
    let mut table = MatchTable::new();
    let mut recent = [0, 1];
    let mut distances = [1, 2];
    while out.len() < size {
        let position = out.len();
        let is_match = position > 0 && model.is_match.read(coder);
        if coder.corrupt {
            return Err(corrupt());
        }
        if !is_match {
            let before = usize::from(out.last().copied().unwrap_or(0));
            out.push(model.literal.read(before, coder) as u8);
            continue;
        }
        let (distance, length) = if model.is_table.read(coder) {
            let index = if model.is_recent.read(coder) {
                move_to_front(&mut recent, read_tree(&mut model.recent, coder))
            } else {
                let index = read_tree(&mut model.table, coder);
                recent = [index, recent[0]];
                index
            };
            let (source, length) = table.move_to_front(index);
            (position - source, length)
        } else {
            let (distance, slot) = if model.is_repeat.read(coder) {
                let distance = move_to_front(&mut distances, read_tree(&mut model.repeat, coder));
                (distance, DistanceSlots::slot_of(distance))
            } else {
                let slot = read_tree(&mut model.distance, coder);
                let distance = DistanceSlots::read_value(slot, coder);
                distances = [distance, distances[0]];
                (distance, slot)
            };
            let length = LengthSlots::read_value(model.length.read(slot, coder), coder);
            table.push(position, length);
            (distance, length)
        };
        if coder.corrupt || distance > position || length > size - position {
            return Err(corrupt());
        }
        copy_match(out, distance, length);
    }
    if coder.corrupt {
        Err(corrupt())
    } else {
        Ok(())
    }
}

/// Append `length` bytes from `distance` bytes ago, which may include some that
/// are only being written now.
fn copy_match(out: &mut Vec<u8>, distance: usize, length: usize) {
    let start = out.len() - distance;
    let end = out.len() + length;
    while out.len() < end {
        // Whatever has been appended so far repeats with the same period.
        let n = (out.len() - start).min(end - out.len());
        out.extend_from_within(start..start + n);
    }
}

/// Turn the absolute targets of calls and jumps into relative ones again.
fn restore_x86(chunk: &mut [u8]) {
    const CALL: u8 = 0xe8;
    const JUMP: u8 = 0xe9;
    let mut at = 0;
    while let Some([opcode, target @ .., sign]) =
        chunk.get_mut(at..).and_then(|c| c.first_chunk_mut::<5>())
    {
        if !matches!(*opcode, CALL | JUMP) {
            at += 1;
            continue;
        }
        if matches!(*sign, 0 | 0xff) {
            let absolute = u32::from_le_bytes([target[0], target[1], target[2], *sign]);
            let relative = absolute.wrapping_sub(at as u32).to_le_bytes();
            target.copy_from_slice(&relative[..3]);
            *sign = if relative[3] & 1 == 0 { 0 } else { 0xff };
        }
        at += 5;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::unhex;

    fn unpack(data: &[u8]) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        AzoDecoder::new(data).read_to_end(&mut out)?;
        Ok(out)
    }

    /// The content of `azo.egg`, a sample made with ALZip by the project unegg,
    /// <https://github.com/alkegi/unegg>, and released under CC0. It uses the
    /// x86 filter.
    const DRIVER: &str = "3101000006420000001b00000659\
                          4d2d108cccce64a66622d3f1fb18377a9b5a3246ad9310df0c9030\
                          000000000000000000000000";
    const DRIVER_SIZE: usize = 1602;
    const DRIVER_CRC: u32 = 0x4a2a_b0d2;

    #[test]
    fn unpacks_data_of_alzip() {
        let out = unpack(&unhex(DRIVER)).unwrap();
        assert_eq!(out.len(), DRIVER_SIZE);
        assert_eq!(crc32fast::hash(&out), DRIVER_CRC);
    }

    #[test]
    fn long_runs_and_stored_chunks() {
        // Hundred times "a", then three bytes as they are.
        let run = "00000064000000030000006761d850";
        let stored = "00000003000000030000000078797a";
        let data = unhex(&["3100", run, stored, &"0".repeat(24)].concat());
        let expected = ["a".repeat(100), "xyz".to_owned()].concat();
        assert_eq!(unpack(&data).unwrap(), expected.as_bytes());
    }

    #[test]
    fn reports_damage_after_the_data_before_it() {
        let good = unhex(DRIVER);
        // The end mark is missing.
        let mut out = Vec::new();
        let error = AzoDecoder::new(&good[..good.len() - 12])
            .read_to_end(&mut out)
            .unwrap_err();
        assert_eq!(Error::from(error).code(), ErrorCode::Truncated);
        assert_eq!(crc32fast::hash(&out), DRIVER_CRC);

        for (position, code) in [
            (0, ErrorCode::UnsupportedMethod),
            (5, ErrorCode::Corrupt),
            (13, ErrorCode::Corrupt),
        ] {
            let mut bad = good.clone();
            bad[position] ^= 0x10;
            assert_eq!(unpack(&bad).unwrap_err().code(), code);
        }
        for len in 0..good.len() {
            assert_eq!(
                unpack(&good[..len]).unwrap_err().code(),
                ErrorCode::Truncated
            );
        }
    }

    #[test]
    fn random_chunks_do_no_harm() {
        let mut rng = babydeer_core::testing::Rng(7);
        for _ in 0..300 {
            let packed = rng.below(200) + 1;
            let size = packed as u32 + rng.below(3000) as u32 + 1;
            let mut data = vec![VERSION, rng.below(2) as u8];
            for number in [size, packed as u32, size ^ packed as u32] {
                data.extend(number.to_be_bytes());
            }
            data.extend(rng.bytes(packed));
            data.extend([0; 12]);
            let mut out = Vec::new();
            let _ = AzoDecoder::new(&data[..]).read_to_end(&mut out);
            assert!(out.len() <= size as usize);
        }
    }

    #[test]
    fn slots() {
        for value in (1..5000).chain([1 << 20, 0x4000_000c]) {
            let slot = DistanceSlots::slot_of(value);
            let mut start = DistanceSlots::read_value(slot, &mut Coder::new(&[]));
            assert!(start <= value);
            if slot < 127 {
                start = DistanceSlots::read_value(slot + 1, &mut Coder::new(&[]));
                assert!(value < start);
            }
        }
        let first = |slot| LengthSlots::read_value(slot, &mut Coder::new(&[]));
        assert_eq!(
            [0, 39, 40, 47, 48, 127].map(first),
            [2, 41, 42, 56, 58, 30746]
        );
    }
}
