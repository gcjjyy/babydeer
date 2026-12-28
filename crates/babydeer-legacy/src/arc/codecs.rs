//! The packing methods that only ARC and PAK have.
//!
//! Squeezing and crunching are described in "ARC-FILE.INF" by Keith Petersen and in the
//! MIT licensed deark by Jason Summers (<https://github.com/jsummers/deark>), whose
//! documentation also covers crushing and distilling, the methods of PAK.

use std::{
    collections::VecDeque,
    io::{self, BufReader, Read},
};

use crate::unpack::{Bits, NONE, Step, Strings, corrupt, next_byte};

/// "Squeezed" data: a Huffman tree and the codes of the bytes.
pub(super) struct Squeezed<R> {
    bits: Bits<R>,
    /// The two children of each node. Negative ones are leaves with the byte -(n + 1).
    nodes: Vec<[i16; 2]>,
}

/// More nodes than for 256 bytes and an end are not possible.
pub(super) const MAX_NODES: u32 = 256;
const END_OF_SQUEEZED: usize = 256;

impl<R: Read> Squeezed<R> {
    pub fn new(input: R) -> io::Result<Self> {
        let mut bits = Bits::new(input);
        let count = bits.need(16)?;
        if count > MAX_NODES {
            return Err(corrupt("the Huffman tree is too large"));
        }
        let mut nodes = Vec::new();
        for _ in 0..count {
            let mut child = || bits.need(16).map(|child| (child as u16).cast_signed());
            nodes.push([child()?, child()?]);
        }
        Ok(Squeezed { bits, nodes })
    }
}

impl<R: Read> Step for Squeezed<R> {
    fn step(&mut self, out: &mut Vec<u8>) -> io::Result<bool> {
        if self.nodes.is_empty() {
            return Ok(false);
        }
        let mut node = 0;
        for _ in 0..=self.nodes.len() {
            let Some(children) = self.nodes.get(node) else {
                break;
            };
            let child = children[self.bits.need(1)? as usize];
            match usize::try_from(child) {
                Ok(child) => node = child,
                Err(_) => {
                    let symbol = usize::from(child.unsigned_abs()) - 1;
                    let Ok(byte) = u8::try_from(symbol) else {
                        return match symbol {
                            END_OF_SQUEEZED => Ok(false),
                            _ => Err(corrupt("the Huffman tree has an unknown symbol")),
                        };
                    };
                    out.push(byte);
                    return Ok(true);
                }
            }
        }
        Err(corrupt("the Huffman tree is invalid"))
    }
}

/// How the early versions of ARC computed the place of a string.
#[derive(Debug, Clone, Copy)]
pub(super) enum Hash {
    /// The middle bits of the square, until ARC 4.5.
    MidSquare,
    /// A multiplication, only in ARC 4.6.
    Product,
}

/// "Crunched" data of early versions of ARC: LZW with codes of 12 bits.
///
/// The code of a string is the place that it gets in a hash table, so the decoder has to
/// fill the same table in the same way.
pub(super) struct OldCrunched<R> {
    input: BufReader<R>,
    /// Four bits that were read together with the last code.
    half: Option<u8>,
    hash: Hash,
    strings: Strings,
    used: Vec<bool>,
    /// The next place with the same hash value, 0 at the end.
    next: Vec<u16>,
    count: usize,
    last: Option<(u16, u8)>,
}

const PLACES: usize = 4096;

impl<R: Read> OldCrunched<R> {
    pub fn new(input: R, hash: Hash) -> Self {
        let mut decoder = OldCrunched {
            input: BufReader::new(input),
            half: None,
            hash,
            strings: Strings::new(PLACES),
            used: vec![false; PLACES],
            next: vec![0; PLACES],
            count: 0,
            last: None,
        };
        for byte in 0..=255 {
            decoder.add(NONE, byte);
        }
        decoder
    }

    fn add(&mut self, prefix: u16, byte: u8) {
        if self.count == PLACES {
            return;
        }
        self.count += 1;
        let sum = u32::from(prefix.wrapping_add(byte.into()));
        let hash = match self.hash {
            Hash::MidSquare => {
                let odd = sum | 0x800;
                odd.wrapping_mul(odd) >> 6
            }
            Hash::Product => sum.wrapping_mul(15073),
        };
        let mut place = hash as usize % PLACES;
        if self.used[place] {
            while self.next[place] != 0 {
                place = self.next[place].into();
            }
            let mut free = (place + 101) % PLACES;
            while self.used[free] {
                free = (free + 1) % PLACES;
            }
            self.next[place] = free as u16;
            place = free;
        }
        self.used[place] = true;
        self.strings.set(place, prefix, byte);
    }

    /// Codes are stored with the highest bit first, two of them in three bytes.
    fn code(&mut self) -> io::Result<Option<u16>> {
        let Some(byte) = next_byte(&mut self.input)? else {
            return Ok(None);
        };
        if let Some(high) = self.half.take() {
            return Ok(Some(u16::from(high) << 8 | u16::from(byte)));
        }
        let Some(second) = next_byte(&mut self.input)? else {
            return Ok(None);
        };
        self.half = Some(second & 15);
        Ok(Some(u16::from(byte) << 4 | u16::from(second >> 4)))
    }
}

impl<R: Read> Step for OldCrunched<R> {
    fn step(&mut self, out: &mut Vec<u8>) -> io::Result<bool> {
        let Some(code) = self.code()? else {
            return Ok(false);
        };
        let is_known = self.used.get(usize::from(code)) == Some(&true);
        let first = match self.last {
            _ if is_known => self.strings.write(code, out)?,
            None => return Err(corrupt("the packed data contains an unknown code")),
            Some((last, first)) => {
                self.strings.write(last, out)?;
                out.push(first);
                first
            }
        };
        if let Some((last, _)) = self.last {
            self.add(last, first);
        }
        self.last = Some((code, first));
        Ok(true)
    }
}

/// "Crushed" data of PAK: LZW whose table goes on changing when it is full.
///
/// Codes are written in one of two ways, depending on how many of the last 500 stood for
/// strings. Strings that have not been used for a long time are replaced.
pub(super) struct Crushed<R> {
    bits: Bits<R>,
    strings: Strings,
    /// How valuable a string is.
    age: Vec<u8>,
    count: usize,
    /// Where the search for a string to replace goes on.
    scan: usize,
    width: u32,
    /// Strings to go until the codes get longer.
    limit: usize,
    /// Whether a bit in front of each code tells bytes from strings.
    prefixed: bool,
    recent: VecDeque<bool>,
    recent_strings: usize,
    last: Option<u16>,
}

const CODES: usize = 8192;
const END_OF_CRUSHED: u16 = 256;
const FIRST_STRING: usize = 257;

impl<R: Read> Crushed<R> {
    pub fn new(input: R) -> Self {
        Crushed {
            bits: Bits::new(input),
            strings: Strings::new(CODES),
            age: vec![0; CODES],
            count: FIRST_STRING,
            scan: FIRST_STRING,
            width: 1,
            limit: 2,
            prefixed: true,
            recent: VecDeque::from(vec![false; 500]),
            recent_strings: 0,
            last: None,
        }
    }

    fn code(&mut self) -> io::Result<u16> {
        Ok(if self.prefixed {
            if self.bits.need(1)? == 0 {
                self.bits.need(8)? as u16
            } else {
                256 + self.bits.need(self.width)? as u16
            }
        } else {
            let code = self.bits.need(self.width)? as u16;
            // Bytes are inverted.
            if code < 256 { code ^ 0xff } else { code }
        })
    }

    fn update_limit(&mut self) {
        self.limit = (1 << self.width) - if self.prefixed { 0 } else { 256 };
    }

    /// The place for a new string when the table is full.
    fn oldest(&mut self) -> usize {
        let (mut best, mut least) = (self.scan, u8::MAX);
        let mut at = self.scan;
        loop {
            at = if at + 1 < CODES { at + 1 } else { FIRST_STRING };
            if self.age[at] < least {
                (best, least) = (at, self.age[at]);
            }
            self.age[at] = self.age[at].wrapping_sub(1);
            if self.age[at] == 0 || at == self.scan {
                break;
            }
        }
        self.scan = at;
        best
    }
}

impl<R: Read> Step for Crushed<R> {
    fn step(&mut self, out: &mut Vec<u8>) -> io::Result<bool> {
        let code = self.code()?;
        if code == END_OF_CRUSHED {
            return Ok(false);
        }
        let mut used = code;
        for _ in 0..CODES {
            let Some(age) = self.age.get_mut(usize::from(used)) else {
                break;
            };
            *age = 4;
            used = self.strings.prefix(used);
        }

        let is_string = code > 255;
        self.recent.push_back(is_string);
        self.recent_strings += usize::from(is_string);
        self.recent_strings -= usize::from(self.recent.pop_front() == Some(true));
        let prefixed = self.recent_strings < 375;
        if prefixed != self.prefixed {
            self.prefixed = prefixed;
            self.update_limit();
        }

        let start = out.len();
        if let Some(last) = self.last {
            let is_known = usize::from(code) < self.count;
            if usize::from(code) > self.count {
                return Err(corrupt("the packed data contains an unknown code"));
            }
            let first = self
                .strings
                .write(if is_known { code } else { last }, out)?;
            if !is_known {
                out.push(first);
            }
            let place = if self.count < CODES {
                self.count += 1;
                self.count - 1
            } else {
                self.oldest()
            };
            self.strings.set(place, last, first);
            self.age[place] = 2;
        } else {
            if is_string {
                return Err(corrupt("the first code is not a byte"));
            }
            self.strings.write(code, out)?;
        }
        debug_assert!(out.len() > start);
        self.last = Some(code);
        if self.count - FIRST_STRING >= self.limit {
            self.width += 1;
            self.update_limit();
        }
        Ok(true)
    }
}

/// "Distilled" data of PAK 2: a tree of Huffman codes for bytes and lengths, and copies
/// from the last 8 KiB.
pub(super) struct Distilled<R> {
    bits: Bits<R>,
    nodes: Vec<u16>,
    /// The last 8 KiB, which begin with blanks.
    window: Vec<u8>,
    /// How much was unpacked.
    done: usize,
}

const WINDOW: usize = 8192;
const END_OF_DISTILLED: u16 = 256;

/// The largest size of the tree: 256 bytes, the end, and lengths up to 60.
pub(super) const MAX_TREE: u32 = 2 * 314;

/// The codes for the upper bits of a distance, with the bit that is read first in the
/// highest place. Their lengths are 3 to 8.
const DISTANCE_CODES: [u8; 64] = [
    0x00, 0x04, 0x02, 0x03, 0x10, 0x0c, 0x0a, 0x0e, 0x11, 0x0d, 0x0b, 0x0f, 0x28, 0x24, 0x2c, 0x2a,
    0x26, 0x2e, 0x29, 0x25, 0x2d, 0x2b, 0x27, 0x2f, 0x60, 0x70, 0x68, 0x64, 0x74, 0x6c, 0x62, 0x72,
    0x6a, 0x66, 0x76, 0x6e, 0x61, 0x71, 0x69, 0x65, 0x75, 0x6d, 0x63, 0x73, 0x6b, 0x67, 0x77, 0x6f,
    0xf0, 0xf8, 0xf4, 0xfc, 0xf2, 0xfa, 0xf6, 0xfe, 0xf1, 0xf9, 0xf5, 0xfd, 0xf3, 0xfb, 0xf7, 0xff,
];
/// The first code of each length from 3 on, and one behind the last code.
const DISTANCE_LENGTHS: [usize; 7] = [0, 1, 4, 12, 24, 48, 64];

impl<R: Read> Distilled<R> {
    pub fn new(input: R) -> io::Result<Self> {
        let mut bits = Bits::new(input);
        let count = bits.need(16)?;
        let width = bits.need(8)?;
        if !(2..=MAX_TREE).contains(&count) || count % 2 != 0 || !(1..=16).contains(&width) {
            return Err(corrupt("the Huffman tree is invalid"));
        }
        let mut nodes = Vec::new();
        for _ in 0..count {
            nodes.push(bits.need(width)? as u16);
        }
        Ok(Distilled {
            bits,
            nodes,
            window: vec![b' '; WINDOW],
            done: 0,
        })
    }

    fn symbol(&mut self) -> io::Result<u16> {
        let count = self.nodes.len();
        let mut at = count - 2;
        for _ in 0..count {
            let Some(&node) = self.nodes.get(at + self.bits.need(1)? as usize) else {
                break;
            };
            if usize::from(node) >= count {
                return Ok(node - count as u16);
            }
            at = node.into();
        }
        Err(corrupt("the Huffman tree is invalid"))
    }

    fn distance(&mut self) -> io::Result<usize> {
        let mut code = self.bits.need(1)? << 1 | self.bits.need(1)?;
        let mut upper = None;
        for range in DISTANCE_LENGTHS.windows(2) {
            code = code << 1 | self.bits.need(1)?;
            let codes = &DISTANCE_CODES[range[0]..range[1]];
            if let Some(at) = codes.iter().position(|&c| u32::from(c) == code) {
                upper = Some(range[0] + at);
                break;
            }
        }
        let upper = upper.ok_or_else(|| corrupt("the packed data has an unknown distance"))?;
        // Distances grow with the amount of data they can refer to.
        let bits = match self.done + 60 {
            4096.. => 7,
            2048.. => 6,
            1024.. => 5,
            512.. => 4,
            256.. => 3,
            128.. => 2,
            64.. => 1,
            _ => 0,
        };
        Ok((upper << bits | self.bits.need(bits)? as usize) + 1)
    }

    fn put(&mut self, byte: u8, out: &mut Vec<u8>) {
        self.window[self.done % WINDOW] = byte;
        self.done += 1;
        out.push(byte);
    }
}

impl<R: Read> Step for Distilled<R> {
    fn step(&mut self, out: &mut Vec<u8>) -> io::Result<bool> {
        let symbol = self.symbol()?;
        if let Ok(byte) = u8::try_from(symbol) {
            self.put(byte, out);
        } else if symbol == END_OF_DISTILLED {
            return Ok(false);
        } else {
            let distance = self.distance()?;
            for _ in 0..symbol - 254 {
                // Not more than the size of the window: 6 + 7 bits.
                let byte = self.window[(self.done + WINDOW - distance) % WINDOW];
                self.put(byte, out);
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unpack::Unpacked;

    /// The data was packed by a program written for this test, whose counterpart for
    /// unpacking also reads archives of 1985.
    #[test]
    fn early_methods_are_unpacked() {
        let expected = b"abracadabra abracadabra aaaaaaaaaaaa abracadabra";
        let mid_square = [
            0x89, 0x09, 0x38, 0xd0, 0x78, 0x90, 0x91, 0x68, 0x90, 0x95, 0x90, 0x79, 0xee, 0x97,
            0xcf, 0xe8, 0x30, 0xbf, 0x10, 0x76, 0xec, 0xc8, 0x98, 0x90, 0x09, 0x51, 0x96, 0xd3,
            0x18, 0x90, 0xc8, 0x95, 0x93, 0xd1, 0x0a, 0x6c, 0xac, 0x20,
        ];
        let product = [
            0x46, 0x0f, 0x41, 0xd5, 0x14, 0x60, 0xa2, 0x24, 0x60, 0x50, 0x32, 0x82, 0xd7, 0x21,
            0x3f, 0x07, 0x4d, 0x63, 0x84, 0x4d, 0x9a, 0xda, 0x04, 0x60, 0x7a, 0x1d, 0xc2, 0xac,
            0x34, 0x60, 0xda, 0x0a, 0x53, 0x14, 0x44, 0xe4, 0x03, 0x40,
        ];
        for (hash, packed) in [(Hash::MidSquare, mid_square), (Hash::Product, product)] {
            let mut out = Vec::new();
            let mut unpacked = Unpacked::new(OldCrunched::new(&packed[..], hash));
            unpacked.read_to_end(&mut out).unwrap();
            assert_eq!(&out[..expected.len()], expected);
        }
    }
}
