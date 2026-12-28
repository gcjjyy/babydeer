//! "Obfuscated" deflate, which a few unofficial versions of ALZip wrote.
//!
//! It is deflate (RFC 1951) with a single change: the lengths of the codes that
//! describe the Huffman tables of a block come in an order that depends on the
//! size of the file, not in the order `16 17 18 0 8 7 9...`. A normal decoder
//! therefore stumbles over the first block with its own Huffman tables.

use std::{
    fmt,
    io::{self, Read},
};

use babydeer_core::Error;

const WINDOW: usize = 32 << 10;
/// Decode this much at a time.
const OUTPUT: usize = 64 << 10;
const MAX_CODE_LEN: usize = 15;
const END_OF_BLOCK: u16 = 256;

/// Smallest length and number of extra bits for the symbols from 257 on.
const LENGTHS: [(u16, u8); 29] = [
    (3, 0),
    (4, 0),
    (5, 0),
    (6, 0),
    (7, 0),
    (8, 0),
    (9, 0),
    (10, 0),
    (11, 1),
    (13, 1),
    (15, 1),
    (17, 1),
    (19, 2),
    (23, 2),
    (27, 2),
    (31, 2),
    (35, 3),
    (43, 3),
    (51, 3),
    (59, 3),
    (67, 4),
    (83, 4),
    (99, 4),
    (115, 4),
    (131, 5),
    (163, 5),
    (195, 5),
    (227, 5),
    (258, 0),
];

/// Smallest distance and number of extra bits.
const DISTANCES: [(u16, u8); 30] = [
    (1, 0),
    (2, 0),
    (3, 0),
    (4, 0),
    (5, 1),
    (7, 1),
    (9, 2),
    (13, 2),
    (17, 3),
    (25, 3),
    (33, 4),
    (49, 4),
    (65, 5),
    (97, 5),
    (129, 6),
    (193, 6),
    (257, 7),
    (385, 7),
    (513, 8),
    (769, 8),
    (1025, 9),
    (1537, 9),
    (2049, 10),
    (3073, 10),
    (4097, 11),
    (6145, 11),
    (8193, 12),
    (12289, 12),
    (16385, 13),
    (24577, 13),
];

fn corrupt() -> io::Error {
    Error::corrupt("the deflate data is damaged").into()
}

/// The order of the code lengths in files of this size.
fn code_length_order(unpacked_size: u64) -> [u8; 19] {
    let shift = (unpacked_size % 16) as usize;
    let mut order: [u8; 19] = std::array::from_fn(|i| i as u8);
    for i in 0..order.len() {
        let other = i % 6 * 3 + shift;
        // Not a misprint: the last position is never the result of this.
        order.swap(i, if other > 18 { other % 18 } else { other });
    }
    order
}

/// Unpacks obfuscated deflate.
pub struct ObfuscatedDecoder<R> {
    bits: BitReader<R>,
    order: [u8; 19],
    state: State,
    /// The last block has begun.
    last: bool,
    /// Up to `WINDOW` bytes of history followed by new output.
    window: Vec<u8>,
    /// Start of the output that has not been read yet.
    unread: usize,
}

enum State {
    Header,
    /// Bytes left in a stored block.
    Stored(usize),
    Coded {
        symbols: Table,
        distances: Table,
    },
    Done,
    Failed,
}

impl<R> fmt::Debug for ObfuscatedDecoder<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ObfuscatedDecoder").finish_non_exhaustive()
    }
}

impl<R: Read> ObfuscatedDecoder<R> {
    pub fn new(inner: R, unpacked_size: u64) -> Self {
        ObfuscatedDecoder {
            bits: BitReader::new(inner),
            order: code_length_order(unpacked_size),
            state: State::Header,
            last: false,
            window: Vec::new(),
            unread: 0,
        }
    }

    /// Produce more output. None is produced only at the end.
    fn decode(&mut self) -> io::Result<()> {
        let surplus = self.window.len().saturating_sub(WINDOW);
        self.window.drain(..surplus);
        self.unread = self.window.len();
        let full = self.unread + OUTPUT;
        while self.window.len() < full {
            match &mut self.state {
                State::Header if self.last => self.state = State::Done,
                State::Header => self.state = self.header()?,
                State::Stored(0) => self.state = State::Header,
                State::Stored(left) => {
                    let start = self.window.len();
                    let len = (full - start).min(*left);
                    self.window.resize(start + len, 0);
                    self.bits.read_bytes(&mut self.window[start..])?;
                    *left -= len;
                }
                State::Coded { symbols, distances } => {
                    let end =
                        decode_symbols(&mut self.bits, symbols, distances, &mut self.window, full)?;
                    if end {
                        self.state = State::Header;
                    }
                }
                State::Done => break,
                State::Failed => return Err(corrupt()),
            }
        }
        Ok(())
    }

    fn header(&mut self) -> io::Result<State> {
        self.last = self.bits.take(1)? == 1;
        match self.bits.take(2)? {
            0 => {
                self.bits.align();
                let len = self.bits.take(16)?;
                if self.bits.take(16)? != len ^ 0xffff {
                    return Err(corrupt());
                }
                Ok(State::Stored(len as usize))
            }
            1 => {
                let mut lengths = [8; 288];
                lengths[144..256].fill(9);
                lengths[256..280].fill(7);
                Ok(State::Coded {
                    symbols: Table::new(&lengths)?,
                    distances: Table::new(&[5; 30])?,
                })
            }
            2 => self.tables(),
            _ => Err(corrupt()),
        }
    }

    fn tables(&mut self) -> io::Result<State> {
        let symbols = self.bits.take(5)? as usize + 257;
        let distances = self.bits.take(5)? as usize + 1;
        let count = self.bits.take(4)? as usize + 4;
        if symbols > 286 || distances > 30 {
            return Err(corrupt());
        }
        let mut code_lengths = [0; 19];
        for &position in &self.order[..count] {
            code_lengths[usize::from(position)] = self.bits.take(3)? as u8;
        }
        let table = Table::new(&code_lengths)?;
        let mut lengths = [0; 286 + 30];
        let total = symbols + distances;
        let mut at = 0;
        while at < total {
            let (value, repeat) = match table.decode(&mut self.bits)? {
                literal @ 0..=15 => (literal as u8, 1),
                16 => {
                    let previous = at.checked_sub(1).ok_or_else(corrupt)?;
                    (lengths[previous], 3 + self.bits.take(2)?)
                }
                17 => (0, 3 + self.bits.take(3)?),
                _ => (0, 11 + self.bits.take(7)?),
            };
            let end = at + repeat as usize;
            if end > total {
                return Err(corrupt());
            }
            lengths[at..end].fill(value);
            at = end;
        }
        if lengths[usize::from(END_OF_BLOCK)] == 0 {
            return Err(corrupt());
        }
        Ok(State::Coded {
            symbols: Table::new(&lengths[..symbols])?,
            distances: Table::new(&lengths[symbols..total])?,
        })
    }
}

/// Decode until the end of the block (`true`) or until there are `full` bytes.
fn decode_symbols<R: Read>(
    bits: &mut BitReader<R>,
    symbols: &Table,
    distances: &Table,
    window: &mut Vec<u8>,
    full: usize,
) -> io::Result<bool> {
    while window.len() < full {
        let symbol = symbols.decode(bits)?;
        if let Ok(byte) = u8::try_from(symbol) {
            window.push(byte);
            continue;
        }
        if symbol == END_OF_BLOCK {
            return Ok(true);
        }
        let &(base, extra) = LENGTHS.get(usize::from(symbol - 257)).ok_or_else(corrupt)?;
        let len = usize::from(base) + bits.take(extra.into())? as usize;
        let &(base, extra) = DISTANCES
            .get(usize::from(distances.decode(bits)?))
            .ok_or_else(corrupt)?;
        let distance = usize::from(base) + bits.take(extra.into())? as usize;
        let start = window.len().checked_sub(distance).ok_or_else(corrupt)?;
        if distance >= len {
            window.extend_from_within(start..start + len);
        } else {
            for i in start..start + len {
                window.push(window[i]);
            }
        }
    }
    Ok(false)
}

impl<R: Read> Read for ObfuscatedDecoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.unread == self.window.len() {
            self.decode().inspect_err(|_| self.state = State::Failed)?;
        }
        let output = &self.window[self.unread..];
        let len = output.len().min(buf.len());
        buf[..len].copy_from_slice(&output[..len]);
        self.unread += len;
        Ok(len)
    }
}

/// A Huffman code as one look-up table for the longest code that occurs.
struct Table {
    /// Symbol × 16 + length, indexed by the next bits; 0 if there is no code.
    entries: Vec<u16>,
    mask: usize,
}

impl Table {
    fn new(lengths: &[u8]) -> io::Result<Self> {
        let mut counts = [0u32; MAX_CODE_LEN + 1];
        for &len in lengths {
            counts[usize::from(len)] += 1;
        }
        counts[0] = 0;
        let mut starts = [0u32; MAX_CODE_LEN + 2];
        for len in 1..=MAX_CODE_LEN {
            starts[len + 1] = (starts[len] + counts[len]) << 1;
            if starts[len] + counts[len] > 1 << len {
                return Err(corrupt());
            }
        }
        let longest = counts.iter().rposition(|&count| count > 0).unwrap_or(0);
        let mut entries = vec![0; 1 << longest];
        for (symbol, &len) in lengths.iter().enumerate().filter(|(_, len)| **len > 0) {
            let code = starts[usize::from(len)];
            starts[usize::from(len)] += 1;
            // Codes come with their first bit in the lowest position.
            let first = (code.reverse_bits() >> (32 - u32::from(len))) as usize;
            for slot in entries[first..].iter_mut().step_by(1 << len) {
                *slot = (symbol as u16) << 4 | u16::from(len);
            }
        }
        Ok(Table {
            mask: entries.len() - 1,
            entries,
        })
    }

    fn decode<R: Read>(&self, bits: &mut BitReader<R>) -> io::Result<u16> {
        bits.want(MAX_CODE_LEN as u32)?;
        let entry = self.entries[bits.next as usize & self.mask];
        if entry == 0 {
            // Beyond the end there are only zeros, which may be no code.
            bits.skip(MAX_CODE_LEN as u32)?;
            return Err(corrupt());
        }
        bits.skip(u32::from(entry & 15))?;
        Ok(entry >> 4)
    }
}

/// Bits of the input, least significant one first.
struct BitReader<R> {
    inner: R,
    buf: Vec<u8>,
    pos: usize,
    next: u64,
    count: u32,
}

impl<R: Read> BitReader<R> {
    fn new(inner: R) -> Self {
        BitReader {
            inner,
            buf: Vec::new(),
            pos: 0,
            next: 0,
            count: 0,
        }
    }

    /// Have at least `count` bits unless the input ends.
    fn want(&mut self, count: u32) -> io::Result<()> {
        while self.count < count {
            if self.pos == self.buf.len() && !self.fill()? {
                break;
            }
            while self.count <= 56
                && let Some(&byte) = self.buf.get(self.pos)
            {
                self.next |= u64::from(byte) << self.count;
                self.pos += 1;
                self.count += 8;
            }
        }
        Ok(())
    }

    fn fill(&mut self) -> io::Result<bool> {
        self.buf.resize(32 << 10, 0);
        self.pos = 0;
        let len = loop {
            match self.inner.read(&mut self.buf) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                result => break result?,
            }
        };
        self.buf.truncate(len);
        Ok(len > 0)
    }

    fn skip(&mut self, count: u32) -> io::Result<()> {
        self.count = self.count.checked_sub(count).ok_or_else(truncated)?;
        self.next >>= count;
        Ok(())
    }

    /// Up to 16 bits.
    fn take(&mut self, count: u32) -> io::Result<u32> {
        self.want(count)?;
        let value = self.next & ((1 << count) - 1);
        self.skip(count)?;
        Ok(value as u32)
    }

    /// Go on at the next whole byte.
    fn align(&mut self) {
        let surplus = self.count % 8;
        self.next >>= surplus;
        self.count -= surplus;
    }

    /// Fill `out` with bytes that begin at a byte boundary.
    fn read_bytes(&mut self, out: &mut [u8]) -> io::Result<()> {
        let mut filled = 0;
        while filled < out.len() {
            if self.count > 0 {
                out[filled] = self.next as u8;
                self.skip(8)?;
                filled += 1;
                continue;
            }
            if self.pos == self.buf.len() && !self.fill()? {
                return Err(truncated());
            }
            let ready = &self.buf[self.pos..];
            let len = ready.len().min(out.len() - filled);
            out[filled..filled + len].copy_from_slice(&ready[..len]);
            self.pos += len;
            filled += len;
        }
        Ok(())
    }
}

fn truncated() -> io::Error {
    Error::truncated("the deflate data breaks off").into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_are_permutations() {
        for size in 0..16 {
            let mut order = code_length_order(size);
            assert_eq!(order, code_length_order(size + 0x1_0000_0000));
            order.sort_unstable();
            assert!(order.iter().copied().eq(0..19));
        }
        assert_eq!(
            code_length_order(210),
            [
                2, 5, 18, 11, 14, 13, 8, 17, 10, 3, 4, 15, 6, 7, 16, 1, 0, 9, 12
            ]
        );
    }
}
