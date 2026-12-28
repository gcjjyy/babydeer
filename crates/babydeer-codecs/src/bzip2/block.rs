//! Unpacking a single block.

use super::{BLOCK_MAGIC, Checksum, LEVEL_SIZE};

/// Symbols that share a Huffman table.
const GROUP: usize = 50;
/// The longest Huffman code.
const MAX_CODE: usize = 20;
/// 256 values, the additional digit of run lengths and the end mark.
const MAX_SYMBOLS: usize = 258;
/// More selectors than a block of 900,000 symbols needs are ignored.
const MAX_SELECTORS: usize = 18_002;

/// Why a block cannot be unpacked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Failure {
    /// The bits end within the block.
    Incomplete,
    Corrupt(&'static str),
    Checksum,
}

/// An unpacked block.
#[derive(Debug, Default)]
pub(super) struct Block {
    pub data: Vec<u8>,
    pub checksum: u32,
    /// Its length in the stream.
    pub bits: u64,
}

/// Reads bits, the most significant one first.
struct Bits<'a> {
    data: &'a [u8],
    next: usize,
    /// Unread bits, beginning with the most significant one.
    window: u64,
    count: u32,
    /// Zeros that were made up behind the end of the data.
    invented: u64,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8], skip: u32) -> Self {
        let mut bits = Bits {
            data,
            next: 0,
            window: 0,
            count: 0,
            invented: 0,
        };
        bits.refill();
        bits.consume(skip);
        bits
    }

    /// Have at least 56 bits in the window.
    #[inline(always)]
    fn refill(&mut self) {
        let next = self.data.get(self.next..).and_then(<[u8]>::first_chunk);
        if let Some(word) = next {
            self.window |= u64::from_be_bytes(*word) >> self.count;
            let bytes = (63 - self.count) / 8;
            self.next += bytes as usize;
            self.count += bytes * 8;
        } else {
            self.refill_at_end();
        }
    }

    #[cold]
    fn refill_at_end(&mut self) {
        while self.count <= 56 {
            match self.data.get(self.next) {
                Some(byte) => {
                    self.window |= u64::from(*byte) << (56 - self.count);
                    self.next += 1;
                }
                None => self.invented += 8,
            }
            self.count += 8;
        }
    }

    #[inline(always)]
    fn peek(&self, count: u32) -> u32 {
        (self.window >> (64 - count)) as u32
    }

    #[inline(always)]
    fn consume(&mut self, count: u32) {
        self.window <<= count;
        self.count -= count;
    }

    /// Up to 32 bits.
    fn take(&mut self, count: u32) -> u32 {
        if self.count < count {
            self.refill();
        }
        let value = self.peek(count);
        self.consume(count);
        value
    }

    fn position(&self) -> u64 {
        self.next as u64 * 8 + self.invented - u64::from(self.count)
    }

    fn check_end(&self) -> Result<(), Failure> {
        if self.invented > u64::from(self.count) {
            return Err(Failure::Incomplete);
        }
        Ok(())
    }
}

/// Codes up to this length are found with a single look into a table.
const QUICK: u32 = 11;

/// A Huffman code. The shorter codes come first, and those of the same length are in
/// the order of their symbols, so the lengths say everything.
struct Code {
    /// `symbol << 5 | length`, or 0 for longer codes.
    quick: [u16; 1 << QUICK],
    /// By length: the end of the range of codes, on the scale of the longest ones.
    ends: [u32; MAX_CODE + 1],
    /// By length: what to add to a code to get the place in `symbols`.
    offsets: [i32; MAX_CODE + 1],
    symbols: [u16; MAX_SYMBOLS],
    len: usize,
}

impl Code {
    fn new(lengths: &[u8]) -> Self {
        let mut code = Code {
            quick: [0; 1 << QUICK],
            ends: [0; MAX_CODE + 1],
            offsets: [0; MAX_CODE + 1],
            symbols: [0; MAX_SYMBOLS],
            len: lengths.len(),
        };
        let mut placed = 0;
        let mut next = 0u32;
        for length in 1..=MAX_CODE {
            next <<= 1;
            code.offsets[length] = placed as i32 - next as i32;
            for (symbol, _) in lengths
                .iter()
                .enumerate()
                .filter(|(_, l)| usize::from(**l) == length)
            {
                code.symbols[placed] = symbol as u16;
                placed += 1;
                if length <= QUICK as usize {
                    let free = QUICK as usize - length;
                    let range = (next as usize) << free..(next as usize + 1) << free;
                    // Nothing prevents a damaged table from having too many codes.
                    if let Some(entries) = code.quick.get_mut(range) {
                        entries.fill((symbol << 5 | length) as u16);
                    }
                }
                next += 1;
            }
            code.ends[length] = next << (MAX_CODE - length);
        }
        code
    }

    #[inline(always)]
    fn symbol(&self, bits: &mut Bits<'_>) -> Result<u16, Failure> {
        if bits.count < MAX_CODE as u32 {
            bits.refill();
        }
        let entry = self.quick[bits.peek(QUICK) as usize];
        if entry != 0 {
            bits.consume(u32::from(entry & 31));
            return Ok(entry >> 5);
        }
        self.long_symbol(bits)
    }

    #[inline(never)]
    fn long_symbol(&self, bits: &mut Bits<'_>) -> Result<u16, Failure> {
        let code = bits.peek(MAX_CODE as u32);
        for length in 1..=MAX_CODE {
            if code < self.ends[length] {
                bits.consume(length as u32);
                let place = (code >> (MAX_CODE - length)) as i32 + self.offsets[length];
                let symbol = usize::try_from(place)
                    .ok()
                    .and_then(|place| self.symbols[..self.len].get(place));
                return symbol.copied().ok_or(BAD_CODE);
            }
        }
        Err(BAD_CODE)
    }
}

const BAD_CODE: Failure = Failure::Corrupt("an invalid Huffman code");

/// Unpacks blocks. Keep it for the next one, as it has large tables.
#[derive(Default)]
pub(super) struct BlockDecoder {
    /// First the transformed text; then also, in the upper 24 bits, the row that
    /// follows each one.
    rows: Vec<u32>,
    /// The text before the first run-length coding is undone.
    text: Vec<u8>,
}

impl BlockDecoder {
    /// Unpack the block that begins at bit `skip` (0 to 7) of `data`, with its mark.
    /// `level` is the block size of the stream.
    pub fn decode(&mut self, data: &[u8], skip: u32, level: usize) -> Result<Block, Failure> {
        let mut bits = Bits::new(data, skip);
        if u64::from(bits.take(24)) << 24 | u64::from(bits.take(24)) != BLOCK_MAGIC {
            bits.check_end()?;
            return Err(Failure::Corrupt("there is no block where one should begin"));
        }
        let checksum = bits.take(32);
        let randomised = bits.take(1) == 1;
        let origin = bits.take(24) as usize;
        let len = self.transformed(&mut bits, level * LEVEL_SIZE);
        // Before anything else: zeros made up behind the end may look like damage.
        bits.check_end()?;
        let len = len?;
        if origin >= len {
            return Err(Failure::Corrupt("a block begins outside of itself"));
        }
        self.restore(len, origin);
        if randomised {
            unmask(&mut self.text);
        }
        let mut data = Vec::new();
        expand_runs(&self.text, &mut data);
        if Checksum::of(&data) != checksum {
            return Err(Failure::Checksum);
        }
        Ok(Block {
            data,
            checksum,
            bits: bits.position() - u64::from(skip),
        })
    }

    /// Decode the symbols and undo everything up to the Burrows-Wheeler transform.
    /// Returns the length of the block; the bytes are in the lower part of `rows`.
    fn transformed(&mut self, bits: &mut Bits<'_>, max: usize) -> Result<usize, Failure> {
        let (mut front, values) = used_values(bits);
        if values == 0 {
            return Err(Failure::Corrupt("a block without any byte value"));
        }
        let end = values as u16 + 1;
        let (codes, selectors) = codes(bits, values + 2)?;

        let mut len = 0;
        // The run being read: its length so far and the value of the next digit.
        let (mut run, mut digit) = (0usize, 1usize);
        for selector in selectors {
            let code = &codes[usize::from(selector)];
            for _ in 0..GROUP {
                let symbol = code.symbol(bits)?;
                if symbol < 2 {
                    run += digit << symbol;
                    digit <<= 1;
                    if run > max {
                        return Err(TOO_LONG);
                    }
                    continue;
                }
                if run > 0 {
                    self.room_for(len + run, max)?;
                    self.rows[len..len + run].fill(front[0].into());
                    len += run;
                    (run, digit) = (0, 1);
                }
                if symbol == end {
                    return Ok(len);
                }
                if len >= self.rows.len() {
                    self.room_for(len + 1, max)?;
                }
                let place = usize::from(symbol - 1) & 0xff;
                let value = front[place];
                if place < 16 {
                    for i in (1..=place).rev() {
                        front[i] = front[i - 1];
                    }
                } else {
                    front.copy_within(..place, 1);
                }
                front[0] = value;
                self.rows[len] = value.into();
                len += 1;
            }
            bits.check_end()?;
        }
        Err(Failure::Corrupt("a block has no end"))
    }

    /// Blocks are often much smaller than they may be.
    fn room_for(&mut self, len: usize, max: usize) -> Result<(), Failure> {
        if len > max {
            return Err(TOO_LONG);
        }
        if len > self.rows.len() {
            let size = len.max(self.rows.len() * 2).clamp(4096, max);
            self.rows.resize(size, 0);
        }
        Ok(())
    }

    /// Undo the Burrows-Wheeler transform of the first `len` rows.
    fn restore(&mut self, len: usize, origin: usize) {
        let rows = &mut self.rows[..len];
        let mut next = [0u32; 256];
        for row in rows.iter_mut() {
            // Remove what the previous block may have left in the upper bits.
            *row &= 0xff;
            next[*row as usize] += 1;
        }
        let mut sum = 0;
        for place in &mut next {
            (*place, sum) = (sum, sum + *place);
        }
        for i in 0..len {
            let place = &mut next[(rows[i] & 0xff) as usize];
            rows[*place as usize] |= (i as u32) << 8;
            *place += 1;
        }
        self.text.resize(len, 0);
        let mut at = rows[origin] >> 8;
        for byte in &mut self.text {
            let row = rows[at as usize];
            *byte = row as u8;
            at = row >> 8;
        }
    }
}

const TOO_LONG: Failure = Failure::Corrupt("a block is longer than the stream allows");

/// The byte values that occur, in ascending order, and their number.
fn used_values(bits: &mut Bits<'_>) -> ([u8; 256], usize) {
    let mut values = [0; 256];
    let mut count = 0;
    let groups = bits.take(16);
    for group in (0..16).filter(|group| groups & 0x8000 >> group != 0) {
        let members = bits.take(16);
        for member in (0..16).filter(|member| members & 0x8000 >> member != 0) {
            values[count] = (group << 4 | member) as u8;
            count += 1;
        }
    }
    (values, count)
}

/// The Huffman codes, and which of them applies to each group of symbols.
fn codes(bits: &mut Bits<'_>, symbols: usize) -> Result<(Vec<Code>, Vec<u8>), Failure> {
    let tables = bits.take(3) as usize;
    let count = bits.take(15) as usize;
    if !(2..=6).contains(&tables) || count == 0 {
        return Err(Failure::Corrupt("a block has no Huffman tables"));
    }
    let mut recent = [0, 1, 2, 3, 4, 5];
    let mut selectors = Vec::with_capacity(count.min(MAX_SELECTORS));
    for _ in 0..count {
        let mut place = 0;
        while bits.take(1) == 1 {
            place += 1;
            if place >= tables {
                return Err(Failure::Corrupt("a Huffman table that does not exist"));
            }
        }
        recent[..=place].rotate_right(1);
        if selectors.len() < MAX_SELECTORS {
            selectors.push(recent[0]);
        }
    }
    bits.check_end()?;

    let mut codes = Vec::with_capacity(tables);
    for _ in 0..tables {
        let mut lengths = [0; MAX_SYMBOLS];
        let mut length = bits.take(5) as usize;
        for entry in &mut lengths[..symbols] {
            loop {
                if !(1..=MAX_CODE).contains(&length) {
                    return Err(Failure::Corrupt("a Huffman code of impossible length"));
                }
                if bits.take(1) == 0 {
                    break;
                }
                match bits.take(1) {
                    0 => length += 1,
                    _ => length -= 1,
                }
            }
            *entry = length as u8;
        }
        bits.check_end()?;
        codes.push(Code::new(&lengths[..symbols]));
    }
    Ok((codes, selectors))
}

/// Undo the run-length coding: after four equal bytes comes the number of further
/// ones.
fn expand_runs(text: &[u8], out: &mut Vec<u8>) {
    out.reserve(text.len());
    // Up to here everything has been copied.
    let mut done = 0;
    let mut run = 1;
    let mut i = 1;
    while i < text.len() {
        if text[i] != text[i - 1] {
            run = 1;
            i += 1;
            continue;
        }
        run += 1;
        i += 1;
        if run == 4 {
            out.extend_from_slice(&text[done..i]);
            // The count may be missing at the end of a damaged block.
            if let Some(more) = text.get(i) {
                out.resize(out.len() + usize::from(*more), text[i - 1]);
            }
            done = (i + 1).min(text.len());
            i += 2;
            run = 1;
        }
    }
    out.extend_from_slice(&text[done..]);
}

/// Version 0.9.0 of bzip2 inverted single bits of blocks that were hard to sort.
fn unmask(text: &mut [u8]) {
    let mut start = 0;
    for distance in DISTANCES.iter().cycle() {
        let distance = usize::from(*distance);
        match text.get_mut(start + distance - 2) {
            Some(byte) => *byte ^= 1,
            None => break,
        }
        start += distance;
    }
}

/// How far apart these bits are (from `randtable.c` of bzip2; part of the format).
#[rustfmt::skip]
const DISTANCES: [u16; 512] = [
    619, 720, 127, 481, 931, 816, 813, 233, 566, 247, 985, 724, 205, 454, 863, 491, 741, 242,
    949, 214, 733, 859, 335, 708, 621, 574, 73, 654, 730, 472, 419, 436, 278, 496, 867, 210,
    399, 680, 480, 51, 878, 465, 811, 169, 869, 675, 611, 697, 867, 561, 862, 687, 507, 283,
    482, 129, 807, 591, 733, 623, 150, 238, 59, 379, 684, 877, 625, 169, 643, 105, 170, 607,
    520, 932, 727, 476, 693, 425, 174, 647, 73, 122, 335, 530, 442, 853, 695, 249, 445, 515,
    909, 545, 703, 919, 874, 474, 882, 500, 594, 612, 641, 801, 220, 162, 819, 984, 589, 513,
    495, 799, 161, 604, 958, 533, 221, 400, 386, 867, 600, 782, 382, 596, 414, 171, 516, 375,
    682, 485, 911, 276, 98, 553, 163, 354, 666, 933, 424, 341, 533, 870, 227, 730, 475, 186,
    263, 647, 537, 686, 600, 224, 469, 68, 770, 919, 190, 373, 294, 822, 808, 206, 184, 943,
    795, 384, 383, 461, 404, 758, 839, 887, 715, 67, 618, 276, 204, 918, 873, 777, 604, 560,
    951, 160, 578, 722, 79, 804, 96, 409, 713, 940, 652, 934, 970, 447, 318, 353, 859, 672, 112,
    785, 645, 863, 803, 350, 139, 93, 354, 99, 820, 908, 609, 772, 154, 274, 580, 184, 79, 626,
    630, 742, 653, 282, 762, 623, 680, 81, 927, 626, 789, 125, 411, 521, 938, 300, 821, 78, 343,
    175, 128, 250, 170, 774, 972, 275, 999, 639, 495, 78, 352, 126, 857, 956, 358, 619, 580,
    124, 737, 594, 701, 612, 669, 112, 134, 694, 363, 992, 809, 743, 168, 974, 944, 375, 748,
    52, 600, 747, 642, 182, 862, 81, 344, 805, 988, 739, 511, 655, 814, 334, 249, 515, 897, 955,
    664, 981, 649, 113, 974, 459, 893, 228, 433, 837, 553, 268, 926, 240, 102, 654, 459, 51,
    686, 754, 806, 760, 493, 403, 415, 394, 687, 700, 946, 670, 656, 610, 738, 392, 760, 799,
    887, 653, 978, 321, 576, 617, 626, 502, 894, 679, 243, 440, 680, 879, 194, 572, 640, 724,
    926, 56, 204, 700, 707, 151, 457, 449, 797, 195, 791, 558, 945, 679, 297, 59, 87, 824, 713,
    663, 412, 693, 342, 606, 134, 108, 571, 364, 631, 212, 174, 643, 304, 329, 343, 97, 430,
    751, 497, 314, 983, 374, 822, 928, 140, 206, 73, 263, 980, 736, 876, 478, 430, 305, 170,
    514, 364, 692, 829, 82, 855, 953, 676, 246, 369, 970, 294, 750, 807, 827, 150, 790, 288,
    923, 804, 378, 215, 828, 592, 281, 565, 555, 710, 82, 896, 831, 547, 261, 524, 462, 293,
    465, 502, 56, 661, 821, 976, 991, 658, 869, 905, 758, 745, 193, 768, 550, 608, 933, 378,
    286, 215, 979, 792, 961, 61, 688, 793, 644, 986, 403, 106, 366, 905, 644, 372, 567, 466,
    434, 645, 210, 389, 550, 919, 135, 780, 773, 635, 389, 707, 100, 626, 958, 165, 504, 920,
    176, 193, 713, 857, 265, 203, 50, 668, 108, 645, 990, 626, 197, 510, 357, 358, 850, 858,
    364, 936, 638,
];
