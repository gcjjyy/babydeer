//! The methods of PMarc, an archiver for CP/M: `-pm1-` and `-pm2-`.
//!
//! Both store a byte as its place in a list of all byte values that is ordered by
//! last use. Bytes that were copied count as used, too. Copies refer to a distance
//! in a window filled with blanks at first.
//!
//! Many numbers are stored as a class followed by some more bits. Tables give the
//! first number of each class and how many bits there are.
//!
//! `-pm2-` has two prefix codes that are replaced at certain positions of the
//! output. `-pm1-` has one of 32 fixed codes for bytes, while the way copies are
//! stored depends on how much has been unpacked. It relies on zero bits following
//! the end of the data.
//!
//! The decoders are written after the ISC licensed ones of Lhasa,
//! <https://github.com/fragglet/lhasa>, (c) Simon Howard, which also explain where
//! the knowledge about the undocumented format comes from.

use std::io::{self, Read};

use super::{bits::BitReader, corrupt, prefix::PrefixCode, truncated, window::Window};

/// First number of a class and how many bits follow.
type Range = (usize, u32);

fn read_range<R: Read>(input: &mut BitReader<R>, (first, bits): Range) -> io::Result<usize> {
    Ok(first + input.bits(bits)? as usize)
}

/// All byte values, the most recently used one first; a ring of linked entries.
struct RecentBytes {
    /// The neighbour used longer ago.
    older: [u8; 256],
    /// The neighbour used more recently.
    newer: [u8; 256],
    first: u8,
}

impl RecentBytes {
    fn new() -> Self {
        let order = (0x20..=0x7f)
            .chain(0x00..=0x1f)
            .chain(0xa0..=0xdf)
            .chain(0x80..=0x9f)
            .chain(0xe0..=0xff);
        let mut list = RecentBytes {
            older: [0; 256],
            newer: [0; 256],
            first: 0x20,
        };
        let mut previous = 0xff;
        for byte in order {
            list.link(previous, byte);
            previous = byte;
        }
        list
    }

    fn link(&mut self, newer: u8, older: u8) {
        self.older[usize::from(newer)] = older;
        self.newer[usize::from(older)] = newer;
    }

    /// The byte at a place in the list, which must be less than 256.
    fn at(&self, place: usize) -> u8 {
        let mut byte = self.first;
        if place <= 128 {
            for _ in 0..place {
                byte = self.older[usize::from(byte)];
            }
        } else {
            for _ in place..256 {
                byte = self.newer[usize::from(byte)];
            }
        }
        byte
    }

    fn mark_used(&mut self, byte: u8) {
        if byte == self.first {
            return;
        }
        let at = usize::from(byte);
        self.link(self.newer[at], self.older[at]);
        // In front of the first one, which in a ring means behind the last one.
        let last = self.newer[usize::from(self.first)];
        self.link(last, byte);
        self.link(byte, self.first);
        self.first = byte;
    }
}

/// Places of literal bytes in `-pm2-`, by symbol.
const PM2_LITERALS: [Range; 8] = [
    (0, 3),
    (8, 3),
    (16, 4),
    (32, 5),
    (64, 5),
    (96, 5),
    (128, 6),
    (192, 6),
];

/// Lengths of long copies in `-pm2-`.
const PM2_LENGTHS: [Range; 6] = [(17, 3), (25, 3), (33, 5), (65, 6), (129, 7), (256, 0)];

/// `-pm2-`
pub(super) struct Pm2 {
    recent: RecentBytes,
    symbols: PrefixCode,
    /// For the size of a distance; only needed if there are longer copies.
    distance: PrefixCode,
    has_distance: bool,
    /// The rest of a copy that was interrupted by new codes: distance and length.
    copying: (usize, usize),
    started: bool,
    /// Position in the output at which the codes change next.
    next_codes: u64,
}

impl Pm2 {
    pub const WINDOW: usize = 8192;

    pub fn new() -> Self {
        Pm2 {
            recent: RecentBytes::new(),
            symbols: PrefixCode::new(),
            distance: PrefixCode::new(),
            has_distance: false,
            copying: (0, 0),
            started: false,
            next_codes: 0,
        }
    }

    pub fn run<R: Read>(
        &mut self,
        input: &mut BitReader<R>,
        window: &mut Window,
    ) -> io::Result<()> {
        if !self.started {
            // One bit without a known meaning.
            input.bit()?;
            self.started = true;
        }
        while !window.is_full() {
            if window.produced() == self.next_codes {
                self.change_codes(input, window.produced())?;
            }
            let (distance, len) = self.copying;
            if len > 0 {
                let byte = window.back(distance);
                self.copying.1 -= 1;
                self.put(window, byte);
                continue;
            }
            input.refill()?;
            let symbol = self.symbols.decode(input)?;
            if let Some(&range) = PM2_LITERALS.get(symbol) {
                let place = read_range(input, range)?;
                if input.is_exhausted() {
                    return Err(truncated());
                }
                self.put(window, self.recent.at(place));
                continue;
            }
            let kind = symbol - PM2_LITERALS.len();
            let len = match kind {
                0..15 => kind + 2,
                _ => match PM2_LENGTHS.get(kind - 15) {
                    Some(&range) => read_range(input, range)?,
                    None => return Err(corrupt("the compressed data contains an invalid symbol")),
                },
            };
            let distance = match kind {
                0 => input.bits(6)? as usize,
                1..20 => match self.distance.decode(input)? as u32 {
                    0 => input.bits(6)? as usize,
                    size => (1 << (size + 5)) + input.bits(size + 5)? as usize,
                },
                _ => 0,
            };
            if input.is_exhausted() {
                return Err(truncated());
            }
            self.copying = (distance + 1, len);
        }
        Ok(())
    }

    fn put(&mut self, window: &mut Window, byte: u8) {
        window.push(byte);
        self.recent.mark_used(byte);
    }

    fn change_codes<R: Read>(&mut self, input: &mut BitReader<R>, position: u64) -> io::Result<()> {
        // The more data there is, the more sizes a distance can have.
        match position {
            0 => {
                self.read_symbols(input)?;
                self.read_distance(input, 5)?;
                self.next_codes = 1024;
            }
            1024 => {
                self.read_distance(input, 6)?;
                self.next_codes = 2048;
            }
            2048 => {
                self.read_distance(input, 7)?;
                self.next_codes = 4096;
            }
            4096 => {
                if input.bit()? {
                    self.read_symbols(input)?;
                }
                self.read_distance(input, 8)?;
                self.next_codes = 8192;
            }
            _ => {
                if input.bit()? {
                    self.read_symbols(input)?;
                    self.read_distance(input, 8)?;
                }
                self.next_codes = position + 4096;
            }
        }
        if input.is_exhausted() {
            return Err(truncated());
        }
        Ok(())
    }

    fn read_symbols<R: Read>(&mut self, input: &mut BitReader<R>) -> io::Result<()> {
        let count = input.bits(5)? as usize;
        let shortest = input.bits(3)?;
        let mut lengths = [0u8; 29];
        let Some(lengths) = lengths.get_mut(..count) else {
            return Err(corrupt(
                "a code of the compressed data has too many symbols",
            ));
        };
        self.has_distance = count >= 10 && !(count == 29 && shortest == 0);
        if shortest == 0 {
            match count.checked_sub(1) {
                Some(symbol) => self.symbols.set_constant(symbol as u16),
                None => return Err(corrupt("a code of the compressed data has no symbols")),
            }
            return Ok(());
        }
        let width = input.bits(3)?;
        for length in lengths.iter_mut() {
            *length = match input.bits(width)? {
                0 => 0,
                more => (shortest + more - 1) as u8,
            };
        }
        self.symbols.build(lengths, 10)?;
        Ok(())
    }

    fn read_distance<R: Read>(
        &mut self,
        input: &mut BitReader<R>,
        symbols: usize,
    ) -> io::Result<()> {
        if !self.has_distance {
            return Ok(());
        }
        let mut lengths = [0u8; 8];
        for length in &mut lengths[..symbols] {
            *length = input.bits(3)? as u8;
        }
        let mut used = (0..symbols).filter(|&s| lengths[s] > 0);
        if let (Some(symbol), None) = (used.next(), used.next()) {
            self.distance.set_constant(symbol as u16);
            return Ok(());
        }
        self.distance.build(&lengths[..symbols], 7)?;
        Ok(())
    }
}

/// Places of literal bytes in `-pm1-`, by class.
const PM1_LITERALS: [Range; 6] = [(0, 4), (16, 4), (32, 5), (64, 6), (128, 6), (192, 6)];

/// The codes for the class of a literal in `-pm1-`, as binary trees. Each byte is
/// a node with the branch for a zero bit in the upper half and that for a one bit
/// in the lower half: a class + 10, or the distance to another node.
///
/// The 18th tree cannot express class 5 but class 3 twice; the original program
/// has the same flaw.
const PM1_TREES: [&[u8]; 32] = [
    &[0x12, 0x2d, 0xef, 0x1c, 0xab],
    &[0x12, 0x23, 0xde, 0xab, 0xcf],
    &[0x12, 0x2c, 0xd2, 0xab, 0xef],
    &[0x12, 0xa2, 0xd2, 0xbc, 0xef],
    &[0x12, 0xa2, 0xc2, 0xbd, 0xef],
    &[0x12, 0xa2, 0xcd, 0xb1, 0xef],
    &[0x12, 0xab, 0x12, 0xcd, 0xef],
    &[0x12, 0xab, 0x1d, 0xc1, 0xef],
    &[0x12, 0xab, 0xc1, 0xd1, 0xef],
    &[0xa1, 0x12, 0x2c, 0xde, 0xbf],
    &[0xa1, 0x1d, 0x1c, 0xb1, 0xef],
    &[0xa1, 0x12, 0x2d, 0xef, 0xbc],
    &[0xa1, 0x12, 0xb2, 0xde, 0xcf],
    &[0xa1, 0x12, 0xbc, 0xd1, 0xef],
    &[0xa1, 0x1c, 0xb1, 0xd1, 0xef],
    &[0xa1, 0xb1, 0x12, 0xcd, 0xef],
    &[0xa1, 0xb1, 0xc1, 0xd1, 0xef],
    &[0x12, 0x1c, 0xde, 0xab],
    &[0x12, 0xa2, 0xcd, 0xbe],
    &[0x12, 0xab, 0xc1, 0xde],
    &[0xa1, 0x1d, 0x1c, 0xbe],
    &[0xa1, 0x12, 0xbc, 0xde],
    &[0xa1, 0x1c, 0xb1, 0xde],
    &[0xa1, 0xb1, 0xc1, 0xde],
    &[0x1d, 0x1c, 0xab],
    &[0x1c, 0xa1, 0xbd],
    &[0x12, 0xab, 0xcd],
    &[0xa1, 0x1c, 0xbd],
    &[0xa1, 0xb1, 0xcd],
    &[0xa1, 0xbc],
    &[0xab],
    // Only class 0, which then needs no bits.
    &[],
];

/// `-pm1-`
pub(super) struct Pm1 {
    recent: RecentBytes,
    tree: Option<&'static [u8]>,
    /// Whether the next item is a copy without a bit saying so.
    copy_follows: bool,
}

impl Pm1 {
    pub const WINDOW: usize = 16384;

    /// Only literals in this number may be followed by further ones.
    const MAX_LITERALS: usize = 216;

    /// How many zero bits may be missing at the end of the data. There is no
    /// natural limit, but one is needed to stop at some point.
    const MAX_EXCESS: u64 = 8 * 1024;

    pub fn new() -> Self {
        Pm1 {
            recent: RecentBytes::new(),
            tree: None,
            copy_follows: false,
        }
    }

    pub fn run<R: Read>(
        &mut self,
        input: &mut BitReader<R>,
        window: &mut Window,
    ) -> io::Result<()> {
        let tree = match self.tree {
            Some(tree) => tree,
            None => PM1_TREES[input.bits(5)? as usize],
        };
        self.tree = Some(tree);
        while !window.is_full() {
            if input.excess() > Self::MAX_EXCESS {
                return Err(truncated());
            }
            if !self.copy_follows && input.bit()? {
                let count = literal_count(input)?;
                for _ in 0..count {
                    let class = literal_class(input, tree)?;
                    let place = read_range(input, class)?;
                    self.put(window, self.recent.at(place));
                }
                self.copy_follows = count < Self::MAX_LITERALS;
            } else {
                self.copy(input, window)?;
                self.copy_follows = false;
            }
        }
        Ok(())
    }

    fn put(&mut self, window: &mut Window, byte: u8) {
        window.push(byte);
        self.recent.mark_used(byte);
    }

    fn copy<R: Read>(&mut self, input: &mut BitReader<R>, window: &mut Window) -> io::Result<()> {
        // Distances have several ranges. As long as there is little data to refer
        // to, bits that could only have one value are left out.
        let position = window.produced();
        let mut choice = |start: u64, default: bool| {
            if position < start {
                Ok(default)
            } else {
                input.bit()
            }
        };
        let bits = |limits: &[u64]| 8 + limits.partition_point(|&limit| limit <= position) as u32;
        let (range, is_pair) = if !choice(0, false)? {
            if choice(576, false)? {
                ((576, bits(&[832, 1088, 1600])), false)
            } else if choice(64, false)? {
                ((64, 8), true)
            } else {
                ((0, 6), true)
            }
        } else if !choice(64, true)? {
            ((64, bits(&[320])), false)
        } else if choice(2624, true)? {
            ((0, 6), false)
        } else {
            ((2624, bits(&[2880, 3136, 3648, 4672, 6720])), false)
        };
        let len = if is_pair { 2 } else { copy_length(input)? };
        let distance = read_range(input, range)?;
        if distance as u64 >= position {
            return Err(corrupt(
                "the compressed data refers to a place before its start",
            ));
        }
        for _ in 0..len {
            let byte = window.back(distance + 1);
            self.put(window, byte);
        }
        Ok(())
    }
}

fn literal_class<R: Read>(input: &mut BitReader<R>, tree: &[u8]) -> io::Result<Range> {
    let mut node = 0;
    while let Some(&branches) = tree.get(node) {
        let branch = if input.bit()? {
            branches & 15
        } else {
            branches >> 4
        };
        match branch.checked_sub(10) {
            Some(class) => return Ok(PM1_LITERALS[usize::from(class)]),
            None => node += usize::from(branch),
        }
    }
    Ok(PM1_LITERALS[0])
}

/// How many literals follow each other: 1 to 216.
fn literal_count<R: Read>(input: &mut BitReader<R>) -> io::Result<usize> {
    Ok(match input.bits(2)? as usize {
        n @ 0..3 => n + 1,
        _ => match input.bits(3)? as usize {
            n @ 0..7 => n + 4,
            _ => match input.bits(4)? as usize {
                n @ 0..14 => n + 11,
                14 => read_range(input, (25, 6))?,
                _ => read_range(input, (89, 7))?,
            },
        },
    })
}

/// Length of a copy: 3 to 244.
fn copy_length<R: Read>(input: &mut BitReader<R>) -> io::Result<usize> {
    Ok(match input.bits(2)? as usize {
        n @ 0..3 => n + 3,
        _ => match input.bits(3)? as usize {
            n @ 0..5 => n + 6,
            5 => read_range(input, (11, 2))?,
            6 => read_range(input, (15, 3))?,
            _ => match input.bits(6)? as usize {
                n @ 0..62 => n + 23,
                62 => read_range(input, (85, 5))?,
                _ => read_range(input, (117, 7))?,
            },
        },
    })
}

#[cfg(test)]
mod tests {
    use babydeer_core::testing::Rng;

    use super::*;

    #[test]
    fn list_of_recent_bytes_matches_a_simple_model() {
        let mut model: Vec<u8> = (0x20..=0x7f)
            .chain(0x00..=0x1f)
            .chain(0xa0..=0xdf)
            .chain(0x80..=0x9f)
            .chain(0xe0..=0xff)
            .collect();
        let mut list = RecentBytes::new();
        let mut rng = Rng(5);
        for _ in 0..2000 {
            let place = rng.below(256);
            let byte = list.at(place);
            assert_eq!(byte, model[place]);
            list.mark_used(byte);
            model.remove(place);
            model.insert(0, byte);
        }
    }
}
