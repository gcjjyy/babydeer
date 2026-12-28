//! LZFSE and LZVN, the compression methods Apple uses for disk images and for files
//! that are compressed by the file system.
//!
//! The format is defined by Apple's reference implementation,
//! <https://github.com/lzfse/lzfse> (BSD-3-Clause), whose tables are repeated here.
//! All numbers are little-endian. A stream is a sequence of blocks, each of which may
//! refer to data of the blocks before it:
//!
//! ```text
//! "bvx-"  u32 length; the bytes themselves
//! "bvxn"  u32 length, u32 packed length; LZVN data
//! "bvx1"  LZFSE with a plain header of 772 bytes
//! "bvx2"  LZFSE with a packed header
//! "bvx$"  end of the stream
//! ```
//!
//! An LZFSE block is a list of up to 10,000 instructions `L, M, D`: take the next `L`
//! literals, then repeat `M` bytes from distance `D`, where `D` = 0 stands for the
//! distance used before. Literals and instructions are two separate bit streams, both
//! entropy coded with finite state machines (tANS) and both read from their *end*
//! towards the beginning. The header holds the frequency of every symbol, from which
//! the machines are built, and the states in which they start:
//!
//! ```text
//! bvx2:  4 u32 length
//!        8 u64  bits 0-19 number of literals (a multiple of 4), 20-39 length of their
//!               stream, 40-59 number of instructions, 60-62 unused bits + 7
//!       16 u64  bits 0-9, 10-19, 20-29, 30-39 states for literals, 40-59 length of the
//!               instruction stream, 60-62 unused bits + 7
//!       24 u64  bits 0-31 length of the header, 32-41 state for L, 42-51 for M, 52-61 for D
//!       32 the frequencies of 20 symbols for L, 20 for M, 64 for D and 256 literals,
//!          each in 2 to 14 bits
//! bvx1:  4 u32 length, u32 length of both streams, u32 literals, u32 instructions,
//!       20 u32 length of the literal stream, u32 length of the instruction stream,
//!       28 i32 unused bits (0 to -7), 4 u16 states for literals,
//!       40 i32 unused bits, u16 state for L, u16 for M, u16 for D
//!       50 the 360 frequencies, u16 each, and 2 bytes of padding
//! ```
//!
//! LZVN is a simpler byte-oriented code, see [`decompress_lzvn`].

use babydeer_core::{Error, Result};

use crate::output::{Output, SLACK, truncated};

const L_SYMBOLS: usize = 20;
const M_SYMBOLS: usize = 20;
const D_SYMBOLS: usize = 64;
const SYMBOLS: usize = L_SYMBOLS + M_SYMBOLS + D_SYMBOLS + 256;

/// Numbers of states; the header limits them all to 10 bits.
const L_STATES: usize = 64;
const M_STATES: usize = 64;
const D_STATES: usize = 256;
const LITERAL_STATES: usize = 1024;

const MAX_INSTRUCTIONS: usize = 10_000;
const MAX_LITERALS: usize = 4 * MAX_INSTRUCTIONS;

const PLAIN_HEADER_LEN: usize = 772;
const PACKED_HEADER_LEN: usize = 32;

/// What each symbol for L, M and D stands for: the number of additional bits and the
/// smallest value.
const L_VALUES: [(u8, u32); L_SYMBOLS] = with_direct_values([(2, 16), (3, 20), (5, 28), (8, 60)]);
const M_VALUES: [(u8, u32); M_SYMBOLS] = with_direct_values([(3, 16), (5, 24), (8, 56), (11, 312)]);
const D_VALUES: [(u8, u32); D_SYMBOLS] = {
    let mut values = [(0, 0); D_SYMBOLS];
    let mut symbol = 0;
    while symbol < D_SYMBOLS {
        let bits = symbol as u32 / 4;
        values[symbol] = (bits as u8, ((4 + symbol as u32 % 4) << bits) - 4);
        symbol += 1;
    }
    values
};

/// The first 16 symbols mean themselves.
const fn with_direct_values(others: [(u8, u32); 4]) -> [(u8, u32); 20] {
    let mut values = [(0, 0); 20];
    let mut symbol = 0;
    while symbol < 20 {
        values[symbol] = if symbol < 16 {
            (0, symbol as u32)
        } else {
            others[symbol - 16]
        };
        symbol += 1;
    }
    values
}

/// Unpack a complete LZFSE stream of at most `max_len` bytes.
pub fn decompress(input: &[u8], max_len: usize) -> Result<Vec<u8>> {
    let mut out = Output::new(max_len);
    let mut literals = Vec::new();
    let mut at = 0;
    loop {
        let block = input.get(at..).unwrap_or_default();
        let magic = block.first_chunk().ok_or_else(truncated)?;
        at += match magic {
            b"bvx$" => return Ok(out.finish()),
            b"bvx-" => {
                let len = u32::from_le_bytes(array_at(block, 4)?) as usize;
                out.literals(block.get(8..).unwrap_or_default(), len)?;
                8 + len
            }
            b"bvxn" => {
                let len = u32::from_le_bytes(array_at(block, 4)?) as usize;
                let packed = u32::from_le_bytes(array_at(block, 8)?) as usize;
                let payload = block.get(12..).and_then(|b| b.get(..packed));
                let end = out.len().saturating_add(len);
                let used = lzvn(payload.ok_or_else(truncated)?, &mut out)?;
                if used != packed || out.len() != end {
                    return Err(damaged());
                }
                12 + packed
            }
            b"bvx1" | b"bvx2" => lzfse(block, &mut literals, &mut out)?,
            _ => return Err(Error::corrupt("LZFSE data has a block of an unknown kind")),
        };
    }
}

/// Unpack LZVN data of at most `max_len` bytes.
///
/// ```text
/// llmmmddd dddddddd                l literals follow, then m + 3 bytes from distance d
/// llmmm111 dddddddd dddddddd       the same with a longer distance (low byte first)
/// llmmm110                         the same with the distance used before
/// 101llmmm ddddddmm dddddddd       longer match: its two low bits are in the second byte
/// 11100000 llllllll                l + 16 literals
/// 1110llll                         l literals, not 0
/// 11110000 mmmmmmmm                m + 16 bytes from the distance used before
/// 1111mmmm                         m bytes from there, not 0
/// 00001110, 00010110               nothing
/// 00000110 and seven zeros         end of the data
/// ```
///
/// All other patterns are undefined. Whatever follows the end is ignored: the file
/// system leaves old data there.
pub fn decompress_lzvn(input: &[u8], max_len: usize) -> Result<Vec<u8>> {
    let mut out = Output::new(max_len);
    lzvn(input, &mut out)?;
    Ok(out.finish())
}

/// Returns the length of the data including its end mark.
fn lzvn(input: &[u8], out: &mut Output) -> Result<usize> {
    let mut rest = input;
    let mut distance = 0;
    loop {
        let (&first, tail) = rest.split_first().ok_or_else(truncated)?;
        let op = usize::from(first);
        let (literals, repeated, tail) = match op {
            0x06 => {
                let end = input.len() - rest.len() + 8;
                return if end <= input.len() {
                    Ok(end)
                } else {
                    Err(truncated())
                };
            }
            0x0e | 0x16 => (0, 0, tail),
            0x1e | 0x26 | 0x2e | 0x36 | 0x3e | 0x70..=0x7f | 0xd0..=0xdf => {
                return Err(Error::corrupt("LZVN data has an undefined instruction"));
            }
            0xa0..=0xbf => {
                let (&bytes, tail) = tail.split_first_chunk().ok_or_else(truncated)?;
                let more = usize::from(u16::from_le_bytes(bytes));
                distance = more >> 2;
                (op >> 3 & 3, ((op & 7) << 2 | more & 3) + 3, tail)
            }
            0xe0 => {
                let (&len, tail) = tail.split_first().ok_or_else(truncated)?;
                (usize::from(len) + 16, 0, tail)
            }
            0xe1..=0xef => (op & 15, 0, tail),
            0xf0 => {
                let (&len, tail) = tail.split_first().ok_or_else(truncated)?;
                (0, usize::from(len) + 16, tail)
            }
            0xf1..=0xff => (0, op & 15, tail),
            _ => {
                let tail = match op & 7 {
                    6 => tail,
                    7 => {
                        let (&bytes, tail) = tail.split_first_chunk().ok_or_else(truncated)?;
                        distance = usize::from(u16::from_le_bytes(bytes));
                        tail
                    }
                    high => {
                        let (&low, tail) = tail.split_first().ok_or_else(truncated)?;
                        distance = high << 8 | usize::from(low);
                        tail
                    }
                };
                (op >> 6, (op >> 3 & 7) + 3, tail)
            }
        };
        rest = out.literals(tail, literals)?;
        if repeated > 0 {
            out.repeat(distance, repeated)?;
        }
    }
}

/// The header of an LZFSE block, whichever way it was stored.
struct Header {
    /// Length of the header. The literal stream follows, then the instructions.
    len: usize,
    unpacked_len: usize,
    literal_count: usize,
    literal_stream_len: usize,
    /// Bits at the end of the stream that do not belong to it.
    literal_unused: usize,
    literal_states: [usize; 4],
    instruction_count: usize,
    instruction_stream_len: usize,
    instruction_unused: usize,
    l_state: usize,
    m_state: usize,
    d_state: usize,
    frequencies: [u16; SYMBOLS],
}

impl Header {
    fn read(block: &[u8]) -> Result<Self> {
        let header = if block.starts_with(b"bvx1") {
            Self::read_plain(block)?
        } else {
            Self::read_packed(block)?
        };
        let valid = header.literal_count <= MAX_LITERALS
            && header.literal_count.is_multiple_of(4)
            && header.instruction_count <= MAX_INSTRUCTIONS
            && header.literal_unused < 8
            && header.instruction_unused < 8
            && header.literal_states.iter().all(|&s| s < LITERAL_STATES)
            && header.l_state < L_STATES
            && header.m_state < M_STATES
            && header.d_state < D_STATES;
        if valid { Ok(header) } else { Err(damaged()) }
    }

    /// Length of the whole block.
    fn packed_len(&self) -> usize {
        self.len + self.literal_stream_len + self.instruction_stream_len
    }

    fn read_plain(block: &[u8]) -> Result<Self> {
        let number = |at| Ok::<_, Error>(u32::from_le_bytes(array_at(block, at)?) as usize);
        // Stored as a negative number.
        let unused = |at| Ok::<_, Error>(i32::from_le_bytes(array_at(block, at)?).unsigned_abs());
        let state = |at| Ok::<_, Error>(usize::from(u16::from_le_bytes(array_at(block, at)?)));
        let mut frequencies = [0; SYMBOLS];
        let table = block.get(50..PLAIN_HEADER_LEN).ok_or_else(truncated)?;
        for (frequency, bytes) in frequencies.iter_mut().zip(table.as_chunks().0) {
            *frequency = u16::from_le_bytes(*bytes);
        }
        Ok(Header {
            len: PLAIN_HEADER_LEN,
            unpacked_len: number(4)?,
            literal_count: number(12)?,
            literal_stream_len: number(20)?,
            literal_unused: unused(28)? as usize,
            literal_states: [state(32)?, state(34)?, state(36)?, state(38)?],
            instruction_count: number(16)?,
            instruction_stream_len: number(24)?,
            instruction_unused: unused(40)? as usize,
            l_state: state(44)?,
            m_state: state(46)?,
            d_state: state(48)?,
            frequencies,
        })
    }

    fn read_packed(block: &[u8]) -> Result<Self> {
        let word = |at| Ok::<_, Error>(u64::from_le_bytes(array_at(block, at)?));
        let (a, b, c) = (word(8)?, word(16)?, word(24)?);
        let bits =
            |word: u64, first: u32, count: u32| (word >> first) as usize & ((1 << count) - 1);
        let len = c as u32 as usize;
        let table = block.get(PACKED_HEADER_LEN..len).ok_or_else(truncated)?;
        Ok(Header {
            len,
            unpacked_len: u32::from_le_bytes(array_at(block, 4)?) as usize,
            literal_count: bits(a, 0, 20),
            literal_stream_len: bits(a, 20, 20),
            literal_unused: 7 - bits(a, 60, 3),
            literal_states: [0, 10, 20, 30].map(|first| bits(b, first, 10)),
            instruction_count: bits(a, 40, 20),
            instruction_stream_len: bits(b, 40, 20),
            instruction_unused: 7 - bits(b, 60, 3),
            l_state: bits(c, 32, 10),
            m_state: bits(c, 42, 10),
            d_state: bits(c, 52, 10),
            frequencies: unpack_frequencies(table)?,
        })
    }
}

/// Frequencies are stored in a fixed prefix code, starting with the lowest bit:
///
/// ```text
/// 00 -> 0,  01 -> 1,  1x0 -> 2 + x,  110xx -> 4 + x,  1110xxxx -> 8 + x,
/// 1111 and 10 bits -> 24 + x
/// ```
///
/// where `x` is a number whose lowest bit comes first.
fn unpack_frequencies(mut table: &[u8]) -> Result<[u16; SYMBOLS]> {
    let mut frequencies = [0; SYMBOLS];
    if table.is_empty() {
        return Ok(frequencies);
    }
    let (mut word, mut available) = (0u32, 0);
    for frequency in &mut frequencies {
        while available <= 24
            && let Some((&byte, rest)) = table.split_first()
        {
            word |= u32::from(byte) << available;
            available += 8;
            table = rest;
        }
        let (value, len) = match word & 0b1111 {
            0b1111 => (24 + (word >> 4 & 0x3ff), 14),
            0b0111 => (8 + (word >> 4 & 0xf), 8),
            0b0011 | 0b1011 => (4 + (word >> 3 & 3), 5),
            0b0001 | 0b0101 | 0b1001 | 0b1101 => (2 + (word >> 2 & 1), 3),
            other => (other >> 1 & 1, 2),
        };
        if len > available {
            return Err(damaged());
        }
        *frequency = value as u16;
        word >>= len;
        available -= len;
    }
    if available >= 8 || !table.is_empty() {
        return Err(damaged());
    }
    Ok(frequencies)
}

/// What a state means, and how to get to the next one: `base` plus the number formed
/// by the next `bits` bits.
#[derive(Clone, Copy, Default)]
struct State {
    base: u16,
    bits: u8,
    symbol: u8,
}

/// Every symbol gets as many of the `N` states as its frequency says.
fn states<const N: usize>(frequencies: &[u16]) -> Result<[State; N]> {
    let mut states = [State::default(); N];
    let mut at = 0;
    for (symbol, &frequency) in frequencies.iter().enumerate() {
        let frequency = usize::from(frequency);
        if frequency == 0 {
            continue;
        }
        let group = states.get_mut(at..at + frequency).ok_or_else(damaged)?;
        at += frequency;
        // The states are reached from all N states; `bits` is chosen so that each of
        // them has either 2^bits or half as many predecessors.
        let bits = N.ilog2() - frequency.ilog2();
        let wide = ((2 * N) >> bits) - frequency;
        for (i, state) in group.iter_mut().enumerate() {
            let (base, bits) = if i < wide {
                (((frequency + i) << bits) - N, bits)
            } else {
                ((i - wide) << (bits - 1), bits - 1)
            };
            *state = State {
                base: base as u16,
                bits: bits as u8,
                symbol: symbol as u8,
            };
        }
    }
    if at == N { Ok(states) } else { Err(damaged()) }
}

/// Like [`State`], with the value of the symbol: `value` plus the number formed by the
/// lowest `extra` of the `bits` bits. The others lead to the next state.
#[derive(Clone, Copy, Default)]
struct ValueState {
    base: u16,
    bits: u8,
    extra: u8,
    value: u32,
}

fn value_states<const N: usize>(
    frequencies: &[u16],
    values: &[(u8, u32)],
) -> Result<[ValueState; N]> {
    let states = states::<N>(frequencies)?;
    Ok(states.map(|state| {
        let (extra, value) = values[usize::from(state.symbol)];
        ValueState {
            base: state.base,
            bits: state.bits + extra,
            extra,
            value,
        }
    }))
}

/// Reads a bit stream from its end to its beginning, the highest bits first.
struct ReverseBits<'a> {
    /// Everything up to the end of the stream. Something always precedes the stream,
    /// so that whole words can be loaded.
    data: &'a [u8],
    /// Position in bits of the start of the stream, and of what was read last.
    start: usize,
    at: usize,
}

impl<'a> ReverseBits<'a> {
    fn new(block: &'a [u8], start: usize, len: usize, unused: usize) -> Result<Self> {
        let data = block.get(..start + len).ok_or_else(truncated)?;
        let bits = ReverseBits {
            data,
            start: start * 8,
            at: (data.len() * 8).saturating_sub(unused),
        };
        if bits.at < bits.start {
            Err(damaged())
        } else {
            Ok(bits)
        }
    }

    /// The next bits, the first one in the highest place. At least 57 are valid.
    #[inline(always)]
    fn peek(&self) -> Result<u64> {
        let end = self.at.div_ceil(8);
        let word = self.data.get(end.wrapping_sub(8)..end);
        let word = word.and_then(|w| w.first_chunk()).ok_or_else(damaged)?;
        Ok(u64::from_le_bytes(*word) << (end * 8 - self.at))
    }

    #[inline(always)]
    fn skip(&mut self, bits: usize) -> Result<()> {
        // `peek` may have shown bits in front of the stream, but none may be used.
        self.at -= bits;
        if self.at < self.start {
            Err(damaged())
        } else {
            Ok(())
        }
    }
}

/// Unpack the LZFSE block at the start of `block` and return its length.
fn lzfse(block: &[u8], literals: &mut Vec<u8>, out: &mut Output) -> Result<usize> {
    let header = Header::read(block)?;
    let (l, rest) = header.frequencies.split_at(L_SYMBOLS);
    let (m, rest) = rest.split_at(M_SYMBOLS);
    let (d, literal) = rest.split_at(D_SYMBOLS);

    // The slack lets short runs be copied as a block.
    literals.resize(header.literal_count + SLACK, 0);
    let mut bits = ReverseBits::new(
        block,
        header.len,
        header.literal_stream_len,
        header.literal_unused,
    )?;
    let mut at = header.literal_states;
    let states = match header.literal_count {
        0 => [State::default(); LITERAL_STATES],
        _ => states::<LITERAL_STATES>(literal)?,
    };
    for group in literals[..header.literal_count].as_chunks_mut::<4>().0 {
        let mut word = bits.peek()?;
        let mut used = 0;
        for (at, literal) in at.iter_mut().zip(group) {
            let state = states[*at & (LITERAL_STATES - 1)];
            *literal = state.symbol;
            *at = usize::from(state.base) + (word >> 1 >> (63 - state.bits)) as usize;
            word <<= state.bits;
            used += usize::from(state.bits);
        }
        bits.skip(used)?;
    }

    if header.instruction_count == 0 {
        // Tables that are not needed are empty.
        return if header.unpacked_len == 0 {
            Ok(header.packed_len())
        } else {
            Err(damaged())
        };
    }
    let l_states = value_states::<L_STATES>(l, &L_VALUES)?;
    let m_states = value_states::<M_STATES>(m, &M_VALUES)?;
    let d_states = value_states::<D_STATES>(d, &D_VALUES)?;
    let (mut l_at, mut m_at, mut d_at) = (header.l_state, header.m_state, header.d_state);
    let mut bits = ReverseBits::new(
        block,
        header.len + header.literal_stream_len,
        header.instruction_stream_len,
        header.instruction_unused,
    )?;
    let mut literals = literals.as_slice();
    let mut literals_left = header.literal_count;
    let end = out.len() + header.unpacked_len;
    let mut distance = 0;
    for _ in 0..header.instruction_count {
        // The three numbers have at most 14, 17 and 23 bits.
        let mut word = bits.peek()?;
        let mut used = 0;
        let mut next = |state: ValueState, at: &mut usize| {
            let raw = word >> 1 >> (63 - state.bits);
            word <<= state.bits;
            used += usize::from(state.bits);
            *at = usize::from(state.base) + (raw >> state.extra) as usize;
            state.value as usize + (raw as usize & ((1 << state.extra) - 1))
        };
        let l = next(l_states[l_at & (L_STATES - 1)], &mut l_at);
        let m = next(m_states[m_at & (M_STATES - 1)], &mut m_at);
        let d = next(d_states[d_at & (D_STATES - 1)], &mut d_at);
        bits.skip(used)?;
        literals_left = literals_left.checked_sub(l).ok_or_else(damaged)?;
        literals = out.literals(literals, l)?;
        if d != 0 {
            distance = d;
        }
        if m > 0 {
            out.repeat(distance, m)?;
        }
    }
    if out.len() != end {
        return Err(damaged());
    }
    Ok(header.packed_len())
}

fn array_at<const N: usize>(data: &[u8], at: usize) -> Result<[u8; N]> {
    let bytes = data.get(at..).and_then(|d| d.first_chunk());
    bytes.copied().ok_or_else(truncated)
}

fn damaged() -> Error {
    Error::corrupt("LZFSE data is damaged")
}

#[cfg(test)]
mod tests {
    use babydeer_core::ErrorCode;

    use super::*;

    /// Made by Apple's tool, see the README there.
    const MIXED: &[u8] = include_bytes!("../tests/fixtures/mixed.lzfse");
    const SHORT: &[u8] = include_bytes!("../tests/fixtures/short.lzvn.lzfse");

    fn mixed() -> Vec<u8> {
        let plain = decompress(MIXED, 24_300).unwrap();
        assert_eq!(
            (plain.len(), crc32fast::hash(&plain)),
            (24_300, 0x0f7f_fb8c)
        );
        plain
    }

    /// The first block of a stream with its header in the older form.
    fn with_plain_header(stream: &[u8]) -> Vec<u8> {
        let header = Header::read(stream).unwrap();
        let mut plain = b"bvx1".to_vec();
        for number in [
            header.unpacked_len as i32,
            (header.literal_stream_len + header.instruction_stream_len) as i32,
            header.literal_count as i32,
            header.instruction_count as i32,
            header.literal_stream_len as i32,
            header.instruction_stream_len as i32,
            -(header.literal_unused as i32),
        ] {
            plain.extend(number.to_le_bytes());
        }
        plain.extend(
            header
                .literal_states
                .map(|s| (s as u16).to_le_bytes())
                .concat(),
        );
        plain.extend((-(header.instruction_unused as i32)).to_le_bytes());
        for state in [header.l_state, header.m_state, header.d_state] {
            plain.extend((state as u16).to_le_bytes());
        }
        plain.extend(header.frequencies.map(u16::to_le_bytes).concat());
        plain.extend([0, 0]);
        plain.extend(&stream[header.len..header.packed_len()]);
        plain
    }

    #[test]
    fn streams_of_apples_tool() {
        mixed();
        let plain = decompress(SHORT, 1500).unwrap();
        assert_eq!((plain.len(), crc32fast::hash(&plain)), (1500, 0x0b05_f7c4));
    }

    #[test]
    fn a_stream_with_every_kind_of_block() {
        let end = b"bvx$";
        let without_end = |stream: &'static [u8]| stream.strip_suffix(end).unwrap();
        let stream = [
            without_end(SHORT),
            without_end(MIXED),
            b"bvx-\x05\0\0\0hello",
            &with_plain_header(MIXED),
            end,
        ]
        .concat();
        let expected = [
            decompress(SHORT, 1500).unwrap(),
            mixed(),
            b"hello".to_vec(),
            mixed(),
        ]
        .concat();
        assert!(decompress(&stream, expected.len()).unwrap() == expected);
        assert!(decompress(&stream, expected.len() - 1).is_err());
    }

    /// The expected text is what Apple's decoder makes of it.
    #[test]
    fn every_lzvn_instruction() {
        let mut packed = Vec::new();
        packed.extend(b"\xe3abc"); // a few literals
        packed.extend(b"\x40\x04d"); // short distance
        packed.extend(b"\x46e"); // the same distance again
        packed.extend(b"\x0f\x0b\x00"); // long distance
        packed.extend(b"\x0e\x16"); // nothing
        packed.extend(b"\xa9\x09\x00f"); // long match
        packed.extend(b"\xf2\xf0\x01"); // matches without a distance
        packed.extend(b"\xe0\x020123456789ABCDEFGH"); // many literals
        packed.extend(b"\xc7\x20\x00xyz");
        packed.extend(b"\x06\0\0\0\0\0\0\0");
        let expected = "abcdabceabcabcdfdfdfdfdfdfdfdfdfdfdfdfdfdfd0123456789ABCDEFGHxyzdfd";
        assert_eq!(decompress_lzvn(&packed, 67).unwrap(), expected.as_bytes());
        packed.extend(b"left over from before");
        assert_eq!(decompress_lzvn(&packed, 99).unwrap(), expected.as_bytes());
        assert!(decompress_lzvn(&packed, 66).is_err());
        assert!(decompress_lzvn(b"\xe1a\x70\x06\0\0\0\0\0\0\0", 99).is_err());
    }

    #[test]
    fn incomplete_streams_are_refused() {
        for stream in [MIXED, SHORT, &with_plain_header(MIXED)] {
            for len in (0..stream.len()).step_by(7) {
                let e = decompress(&stream[..len], 30_000).unwrap_err();
                assert!(matches!(
                    e.code(),
                    ErrorCode::Truncated | ErrorCode::Corrupt
                ));
            }
        }
        assert_eq!(decompress(b"", 9).unwrap_err().code(), ErrorCode::Truncated);
        assert_eq!(
            decompress(b"bvx", 9).unwrap_err().code(),
            ErrorCode::Truncated
        );
        assert_eq!(
            decompress(b"bvx3", 9).unwrap_err().code(),
            ErrorCode::Corrupt
        );
    }

    #[test]
    fn damaged_streams_do_no_harm() {
        let plain_header = with_plain_header(MIXED);
        for stream in [MIXED, SHORT, &plain_header] {
            // The headers bit by bit, a sample of the rest.
            let bits = (0..stream.len().min(900) * 8).chain((7200..stream.len() * 8).step_by(97));
            for at in bits {
                let mut damaged = stream.to_vec();
                damaged[at / 8] ^= 1 << (at % 8);
                if let Ok(plain) = decompress(&damaged, 30_000) {
                    assert!(plain.len() <= 30_000);
                }
            }
        }
    }
}
