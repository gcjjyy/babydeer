//! The variants of bzip2 that early versions of ALZip and the installers of NSIS use.
//!
//! The compressed data is that of bzip2 without everything redundant:
//!
//! | | bzip2 | ALZip | NSIS |
//! |---|---|---|---|
//! | Header of the stream | `BZh` and the block size | none, blocks hold up to 900,000 bytes | as ALZip |
//! | Begin of a block | 48-bit number, CRC-32, 1 bit "randomised" | the 32 bits `DLZ\x01` | the 8 bits 31 (hexadecimal) |
//! | End of the stream | 48-bit number, CRC-32 | the 32 bits `DLZ\x02` | the 8 bits 17 |
//!
//! In all cases there is no padding between blocks, so markers may begin at any
//! bit. A block then consists of the following fields, most significant bit
//! first:
//!
//! | Bits | Content |
//! |---|---|
//! | 24 | index of the original text among the sorted rotations |
//! | 16 + up to 16 × 16 | which of the 256 byte values occur |
//! | 3 | number of Huffman tables, 2 to 6 |
//! | 15 | number of selectors |
//! | 1 to 6 each | selectors: which table is used for the next 50 symbols, as unary numbers, coded with move-to-front |
//! | | per table and symbol the code length: start value in 5 bits; then `10` for one more, `11` for one less, `0` for the next symbol |
//! | | the symbols |
//!
//! Symbols 0 and 1 are the digits of a repeat count in bijective base 2 for the
//! byte used last, the highest one ends the block, and any other one minus 1 is
//! the position of a byte in the list of recently used ones. The bytes thus
//! obtained are the last column of the sorted rotations of the text
//! (Burrows-Wheeler transform), in which four equal bytes are followed by a
//! count of further ones.

use std::{
    fmt,
    io::{self, Read},
};

use babydeer_core::Error;

/// Memory needed for unpacking.
pub const DECODER_MEMORY: u64 = 4 << 20;

const MAX_BLOCK: usize = 900_000;
const MAX_CODE_LEN: usize = 20;
/// Symbols decoded with the same table.
const GROUP: usize = 50;
/// More are never needed; some programs write surplus ones.
const MAX_SELECTORS: usize = 2 + MAX_BLOCK / GROUP;
/// Codes up to this length are decoded with a single look-up.
const FAST_BITS: u32 = 10;

const BLOCK: u32 = 0x444c_5a01;
const END: u32 = 0x444c_5a02;
const NSIS_BLOCK: u32 = 0x31;
const NSIS_END: u32 = 0x17;
const STANDARD_BLOCK: u64 = 0x3141_5926_5359;
const STANDARD_END: u64 = 0x1772_4538_5090;

fn corrupt() -> io::Error {
    Error::corrupt("the bzip2 data is damaged").into()
}

/// Unpacks the variants, and standard bzip2 as well.
///
/// The checksums of standard bzip2 are not verified, because the containers
/// have their own.
pub struct DlzDecoder<R> {
    bits: BitReader<R>,
    /// Unknown before the first block.
    dialect: Option<Dialect>,
    block: Block,
    failed: bool,
}

/// What surrounds the blocks.
#[derive(Debug, Clone, Copy)]
enum Dialect {
    Standard,
    Alz,
    Nsis,
}

impl<R> fmt::Debug for DlzDecoder<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DlzDecoder")
            .field("dialect", &self.dialect)
            .field("left_in_block", &self.block.left)
            .finish_non_exhaustive()
    }
}

impl<R: Read> DlzDecoder<R> {
    /// Allocates up to [`DECODER_MEMORY`] once data is read.
    pub fn new(inner: R) -> Self {
        DlzDecoder {
            bits: BitReader::new(inner),
            dialect: None,
            block: Block::default(),
            failed: false,
        }
    }

    /// For the variant of NSIS, which has no signature to recognise it by.
    pub fn nsis(inner: R) -> Self {
        DlzDecoder {
            dialect: Some(Dialect::Nsis),
            ..DlzDecoder::new(inner)
        }
    }

    /// Decode the next block. `false` at the end of the stream.
    fn next_block(&mut self) -> io::Result<bool> {
        let has_block = match self.dialect {
            Some(Dialect::Standard) => {
                let marker = self.bits.take(32)?;
                self.standard_block(marker)?
            }
            Some(Dialect::Alz) => is_block(self.bits.take(32)?, BLOCK, END)?,
            Some(Dialect::Nsis) => is_block(self.bits.take(8)?, NSIS_BLOCK, NSIS_END)?,
            None => {
                let marker = self.bits.take(32)?;
                if marker >> 8 == u32::from_be_bytes(*b"\0BZh") {
                    self.dialect = Some(Dialect::Standard);
                    let marker = self.bits.take(32)?;
                    self.standard_block(marker)?
                } else {
                    self.dialect = Some(Dialect::Alz);
                    is_block(marker, BLOCK, END)?
                }
            }
        };
        if !has_block {
            return Ok(false);
        }
        self.block.decode(&mut self.bits)?;
        Ok(true)
    }

    /// Whether another block follows in standard bzip2, where `marker` was found.
    fn standard_block(&mut self, marker: u32) -> io::Result<bool> {
        let marker = u64::from(marker) << 16 | u64::from(self.bits.take(16)?);
        self.bits.take(32)?;
        match marker {
            STANDARD_BLOCK => {}
            STANDARD_END => return Ok(false),
            _ => return Err(corrupt()),
        }
        // Randomising was given up in 1999.
        if self.bits.take(1)? == 1 {
            return Err(Error::unsupported_method("randomised bzip2 data").into());
        }
        Ok(true)
    }
}

fn is_block(marker: u32, block: u32, end: u32) -> io::Result<bool> {
    match marker {
        _ if marker == block => Ok(true),
        _ if marker == end => Ok(false),
        _ => Err(corrupt()),
    }
}

impl<R: Read> Read for DlzDecoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.failed {
            return Err(corrupt());
        }
        loop {
            let n = self.block.read(buf);
            if n > 0 || buf.is_empty() || self.block.finished {
                return Ok(n);
            }
            match self.next_block() {
                Ok(true) => {}
                Ok(false) => self.block.finished = true,
                Err(e) => {
                    self.failed = true;
                    return Err(e);
                }
            }
        }
    }
}

/// Bits of the input, most significant one first.
struct BitReader<R> {
    inner: R,
    buf: Vec<u8>,
    pos: usize,
    len: usize,
    /// The next bits, beginning with the highest one. Those after the first
    /// `count` are either zero or correct.
    next: u64,
    count: u32,
}

impl<R: Read> BitReader<R> {
    fn new(inner: R) -> Self {
        BitReader {
            inner,
            buf: Vec::new(),
            pos: 0,
            len: 0,
            next: 0,
            count: 0,
        }
    }

    /// Have at least 56 bits unless the input ends.
    fn refill(&mut self) -> io::Result<()> {
        if let Some(bytes) = self.buf[self.pos..self.len].first_chunk() {
            self.next |= u64::from_be_bytes(*bytes) >> self.count;
            let taken = (63 - self.count) / 8;
            self.pos += taken as usize;
            self.count += taken * 8;
            return Ok(());
        }
        while self.count <= 56 {
            if self.pos == self.len && !self.fill()? {
                break;
            }
            self.next |= u64::from(self.buf[self.pos]) << (56 - self.count);
            self.pos += 1;
            self.count += 8;
        }
        Ok(())
    }

    fn fill(&mut self) -> io::Result<bool> {
        self.buf.resize(32 << 10, 0);
        self.pos = 0;
        self.len = loop {
            match self.inner.read(&mut self.buf) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                result => break result?,
            }
        };
        Ok(self.len > 0)
    }

    /// Remove `count` bits that have been looked at.
    fn skip(&mut self, count: u32) -> io::Result<()> {
        self.count = self
            .count
            .checked_sub(count)
            .ok_or_else(|| Error::truncated("the bzip2 data breaks off"))?;
        self.next <<= count;
        Ok(())
    }

    /// Between 1 and 32 bits.
    fn take(&mut self, count: u32) -> io::Result<u32> {
        if self.count < count {
            self.refill()?;
        }
        let value = (self.next >> (64 - count)) as u32;
        self.skip(count)?;
        Ok(value)
    }
}

/// A canonical Huffman code.
struct Table {
    /// Symbol × 32 + length for all codes up to `FAST_BITS`, 0 for others.
    fast: [u16; 1 << FAST_BITS],
    /// Per length: the number after the last code of this length, and what to
    /// add to a code to get the position of its symbol in `symbols`.
    long: [(u32, i32); MAX_CODE_LEN + 1],
    symbols: [u16; 258],
}

impl Table {
    fn new(lengths: &[u8]) -> io::Result<Self> {
        let mut table = Table {
            fast: [0; 1 << FAST_BITS],
            long: [(0, 0); MAX_CODE_LEN + 1],
            symbols: [0; 258],
        };
        let mut position = 0;
        let mut code = 0u32;
        for len in 1..=MAX_CODE_LEN as u32 {
            code <<= 1;
            let offset = position as i32 - code as i32;
            for (symbol, _) in lengths
                .iter()
                .enumerate()
                .filter(|&(_, &l)| u32::from(l) == len)
            {
                table.symbols[position] = symbol as u16;
                position += 1;
                if code >> len != 0 {
                    return Err(corrupt());
                }
                if len <= FAST_BITS {
                    let start = (code as usize) << (FAST_BITS - len);
                    let slots = 1 << (FAST_BITS - len);
                    table.fast[start..start + slots].fill((symbol as u16) << 5 | len as u16);
                }
                code += 1;
            }
            table.long[len as usize] = (code, offset);
        }
        Ok(table)
    }

    fn decode<R: Read>(&self, bits: &mut BitReader<R>) -> io::Result<u16> {
        if bits.count < MAX_CODE_LEN as u32 {
            bits.refill()?;
        }
        let entry = self.fast[(bits.next >> (64 - FAST_BITS)) as usize];
        if entry != 0 {
            bits.skip(u32::from(entry & 31))?;
            return Ok(entry >> 5);
        }
        for len in FAST_BITS + 1..=MAX_CODE_LEN as u32 {
            let (end, offset) = self.long[len as usize];
            let code = (bits.next >> (64 - len)) as u32;
            // Whatever is below the first code of this length begins with a
            // shorter one, which would have been found.
            if code < end {
                let position = code as i32 + offset;
                bits.skip(len)?;
                let symbol = usize::try_from(position)
                    .ok()
                    .and_then(|p| self.symbols.get(p));
                return symbol.copied().ok_or_else(corrupt);
            }
        }
        // Not a code, unless this is the padding after the end.
        bits.skip(MAX_CODE_LEN as u32)?;
        Err(corrupt())
    }
}

/// A decoded block on its way to the consumer.
#[derive(Default)]
struct Block {
    /// The last column of the sorted rotations in the lowest byte, and above it
    /// the position from which to go on.
    text: Vec<u32>,
    next: u32,
    /// Bytes not taken from `text` yet.
    left: usize,
    last: u8,
    /// How often `last` was repeated at the end of the output, up to 4.
    equal: u8,
    /// Copies of `last` still to be produced.
    pending: usize,
    finished: bool,
}

impl Block {
    fn decode<R: Read>(&mut self, bits: &mut BitReader<R>) -> io::Result<()> {
        let origin = bits.take(24)? as usize;

        let mut recent = [0u8; 256];
        let mut used = 0;
        let groups = bits.take(16)?;
        for group in (0..16u32).filter(|g| groups & 0x8000 >> g != 0) {
            let members = bits.take(16)?;
            for member in (0..16u32).filter(|m| members & 0x8000 >> m != 0) {
                recent[used] = (group << 4 | member) as u8;
                used += 1;
            }
        }
        if used == 0 {
            return Err(corrupt());
        }

        let table_count = bits.take(3)? as usize;
        let selector_count = bits.take(15)? as usize;
        if !(2..=6).contains(&table_count) || selector_count == 0 {
            return Err(corrupt());
        }
        let mut order: [u8; 6] = [0, 1, 2, 3, 4, 5];
        let mut selectors = Vec::with_capacity(selector_count.min(MAX_SELECTORS));
        for _ in 0..selector_count {
            let mut position = 0;
            while bits.take(1)? == 1 {
                position += 1;
                if position == table_count {
                    return Err(corrupt());
                }
            }
            order[..=position].rotate_right(1);
            if selectors.len() < MAX_SELECTORS {
                selectors.push(order[0]);
            }
        }

        let end_of_block = used as u16 + 1;
        let mut tables = Vec::with_capacity(table_count);
        for _ in 0..table_count {
            let mut lengths = [0u8; 258];
            let mut len = bits.take(5)?;
            for length in &mut lengths[..used + 2] {
                loop {
                    if !(1..=MAX_CODE_LEN as u32).contains(&len) {
                        return Err(corrupt());
                    }
                    if bits.take(1)? == 0 {
                        break;
                    }
                    // Zero is caught by the check above.
                    len = if bits.take(1)? == 0 { len + 1 } else { len - 1 };
                }
                *length = len as u8;
            }
            tables.push(Table::new(&lengths[..used + 2])?);
        }

        let mut counts = [0u32; 256];
        self.text.clear();
        self.text.reserve(MAX_BLOCK);
        let mut run = 0;
        let mut weight = 1;
        'block: {
            for &selector in &selectors {
                let table = tables.get(usize::from(selector)).ok_or_else(corrupt)?;
                for _ in 0..GROUP {
                    let symbol = table.decode(bits)?;
                    if symbol <= 1 {
                        run += weight << symbol;
                        weight <<= 1;
                        if run > MAX_BLOCK {
                            return Err(corrupt());
                        }
                        continue;
                    }
                    if run > 0 {
                        let byte = recent[0];
                        if self.text.len() + run > MAX_BLOCK {
                            return Err(corrupt());
                        }
                        counts[usize::from(byte)] += run as u32;
                        self.text.resize(self.text.len() + run, u32::from(byte));
                        (run, weight) = (0, 1);
                    }
                    if symbol == end_of_block {
                        break 'block;
                    }
                    if self.text.len() == MAX_BLOCK {
                        return Err(corrupt());
                    }
                    let position = usize::from(symbol - 1);
                    let byte = recent[position];
                    recent.copy_within(..position, 1);
                    recent[0] = byte;
                    counts[usize::from(byte)] += 1;
                    self.text.push(u32::from(byte));
                }
            }
            return Err(corrupt());
        }

        // Link every rotation to the one that begins one character later.
        let mut sum = 0;
        for count in &mut counts {
            sum += std::mem::replace(count, sum);
        }
        for i in 0..self.text.len() {
            let start = &mut counts[(self.text[i] & 0xff) as usize];
            self.text[*start as usize] |= (i as u32) << 8;
            *start += 1;
        }
        self.next = self.text.get(origin).ok_or_else(corrupt)? >> 8;
        self.left = self.text.len();
        self.equal = 0;
        Ok(())
    }

    fn read(&mut self, buf: &mut [u8]) -> usize {
        let mut written = 0;
        while written < buf.len() {
            if self.pending > 0 {
                let len = self.pending.min(buf.len() - written);
                buf[written..written + len].fill(self.last);
                written += len;
                self.pending -= len;
                continue;
            }
            if self.left == 0 {
                break;
            }
            self.left -= 1;
            let entry = self.text[self.next as usize];
            self.next = entry >> 8;
            let byte = entry as u8;
            if self.equal == 4 {
                self.equal = 0;
                self.pending = usize::from(byte);
                continue;
            }
            self.equal = if self.equal > 0 && byte == self.last {
                self.equal + 1
            } else {
                1
            };
            self.last = byte;
            buf[written] = byte;
            written += 1;
        }
        written
    }
}

#[cfg(test)]
mod tests {
    use babydeer_core::ErrorCode;

    use super::*;
    use crate::test_support::unhex;

    // Made from the output of the bzip2 program: the variant by cutting out what
    // it lacks and joining the rest bit by bit.
    const SHORT: &str = "444c5a010000533f0080022000400800206442ba20400080a5523350334d42869a60\
                         0362e0b25b96c5c970582f45f8bb2dcb0592d172582d8b25d968bd8b45fd113168\
                         08";
    const TWO_BLOCKS: &str = "444c5a0106ddc602006000400061009a8d150844c2a1089d11316804030d720c\
                              0e00018000038004000041000284302029546ca6997229282dc8a4a0bb73e2d8\
                              d77b61fa2262d010";
    const TWO_STANDARD_BLOCKS: &str = "425a6839314159265359111f2a98036ee301003000200030804d468a84226150844e6282b24ca6b2025872\
         d000c35c83038000600000e0010000104000a10c080a551b29a65c8a4a0b7229282edcf8b635ded87e2ee4\
         8a70a1204624d8b0";

    fn short() -> Vec<u8> {
        "ALZ bzip2 variant test. ".repeat(12).into_bytes()
    }

    /// Long runs, and more than fits into a block.
    fn two_blocks() -> Vec<u8> {
        let mut text = b"ab".repeat(500_000);
        text.extend([b'x'; 1000]);
        text.extend(b"yyyyz".repeat(3));
        text
    }

    fn unpack(data: &[u8]) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        // Damage may turn a few bytes into many megabytes.
        let mut decoder = DlzDecoder::new(data).take(4 << 20);
        decoder.read_to_end(&mut out)?;
        Ok(out)
    }

    #[test]
    fn unpacks_both_kinds() {
        assert_eq!(unpack(&unhex(SHORT)).unwrap(), short());
        for data in [TWO_BLOCKS, TWO_STANDARD_BLOCKS] {
            assert!(unpack(&unhex(data)).unwrap() == two_blocks());
        }
    }

    /// The marks are shorter, and everything else is the same.
    #[test]
    fn unpacks_the_variant_of_nsis() {
        let bits = |data: &[u8]| -> String { data.iter().map(|b| format!("{b:08b}")).collect() };
        let text = bits(&unhex(SHORT));
        let end = text.rfind(&bits(b"DLZ\x02")).unwrap();
        let mut text = format!("{:08b}{}{:08b}", 0x31, &text[32..end], 0x17);
        while !text.len().is_multiple_of(8) {
            text.push('0');
        }
        let bytes = text.as_bytes().chunks(8);
        let byte = |bits: &[u8]| bits.iter().fold(0, |byte, bit| byte << 1 | (bit & 1));
        let data: Vec<u8> = bytes.map(byte).collect();
        let mut out = Vec::new();
        DlzDecoder::nsis(&data[..]).read_to_end(&mut out).unwrap();
        assert_eq!(out, short());
        assert!(DlzDecoder::new(&data[..]).read_to_end(&mut out).is_err());
    }

    #[test]
    fn codes_longer_than_the_fast_table_are_decoded() {
        // Lengths 1, 2, 3 ... 19, 20, 20: every length occurs.
        let mut lengths: Vec<u8> = (1..=20).collect();
        lengths.push(20);
        let table = Table::new(&lengths).unwrap();
        for symbol in 0..21u32 {
            let ones = symbol.min(20);
            let code = u64::MAX.checked_shl(64 - ones).unwrap_or(0);
            let mut bits = BitReader::new(io::empty());
            (bits.next, bits.count) = (code, 40);
            assert_eq!(u32::from(table.decode(&mut bits).unwrap()), symbol);
            assert_eq!(40 - bits.count, (symbol + 1).min(20));
        }
        lengths.push(20);
        assert!(Table::new(&lengths).is_err(), "too many codes");
    }

    /// Returns its data in portions of one, two, three... bytes.
    struct Trickle<'a>(&'a [u8], usize);

    impl Read for Trickle<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.1 = self.1 % 9 + 1;
            let len = buf.len().min(self.1);
            self.0.read(&mut buf[..len])
        }
    }

    #[test]
    fn the_size_of_the_portions_does_not_matter() {
        let data = unhex(TWO_BLOCKS);
        let mut decoder = DlzDecoder::new(Trickle(&data, 0));
        let mut out = Vec::new();
        let mut buf = [0; 777];
        for len in (1..=777).cycle() {
            match decoder.read(&mut buf[..len]).unwrap() {
                0 => break,
                n => out.extend_from_slice(&buf[..n]),
            }
        }
        assert!(out == two_blocks());
    }

    #[test]
    fn data_that_ends_too_early_is_noticed() {
        for data in [SHORT, TWO_BLOCKS, TWO_STANDARD_BLOCKS].map(unhex) {
            for len in 0..data.len() {
                let e = unpack(&data[..len]).unwrap_err();
                assert_eq!(e.code(), ErrorCode::Truncated, "{len} of {}", data.len());
            }
        }
    }

    #[test]
    fn damaged_data_does_no_harm() {
        for data in [SHORT, TWO_BLOCKS, TWO_STANDARD_BLOCKS].map(unhex) {
            // The long ones take their time.
            let step = data.len().div_ceil(8);
            for bit in (0..data.len() * 8).step_by(step) {
                let mut damaged = data.clone();
                damaged[bit / 8] ^= 1 << (bit % 8);
                if let Err(e) = unpack(&damaged) {
                    let expected = [
                        ErrorCode::Corrupt,
                        ErrorCode::Truncated,
                        ErrorCode::UnsupportedMethod,
                    ];
                    assert!(expected.contains(&e.code()), "{e}");
                }
            }
        }
    }
}
