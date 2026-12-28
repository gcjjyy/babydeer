//! The format of the program `compress`: LZW with codes that get longer.
//!
//! ```text
//! 1F 9D | flags: bits 0-4 the longest code, bit 7 whether codes may start over | codes
//! ```
//!
//! A code stands for a byte (0 to 255), for "start over" (256, if the flag says so) or for
//! a string that occurred before: the string of an earlier code and the byte that followed
//! it. Codes have nine bits at first and one more each time the numbers run out. They are
//! stored in groups of eight, the lowest bit first. Before the length changes, the group
//! is filled up with bits that mean nothing.
//!
//! There is no checksum, and nothing tells that the end is missing.

use std::io::{self, Read, Write};

use babydeer_core::{Error, Result, output::Output};

use super::{Encode, window::Window};

const MAGIC: &[u8] = &[0x1f, 0x9d];

/// Flags in the header.
const MAX_WIDTH_MASK: u8 = 0x1f;
const STARTS_OVER: u8 = 0x80;
const RESERVED: u8 = 0x60;

const MIN_WIDTH: u32 = 9;
const MAX_WIDTH: u32 = 16;
const CLEAR: usize = 256;

/// Whether this is the beginning of such data, as far as three bytes can tell.
pub(super) fn is_header(data: &[u8]) -> bool {
    matches!(data, [0x1f, 0x9d, flags, ..]
        if flags & RESERVED == 0
            && (MIN_WIDTH..=MAX_WIDTH).contains(&u32::from(flags & MAX_WIDTH_MASK)))
}

/// Unpack about this much at a time.
const PORTION: usize = 32 << 10;

pub(super) struct Decoder<R> {
    input: Window<R>,
    /// Zero before the header has been read.
    max_width: u32,
    starts_over: bool,
    codes: Group,
    /// For each string the code of the one it begins with, and its last byte.
    strings: Vec<(u16, u8)>,
    /// The code that the next string will get.
    next: usize,
    previous: Option<u16>,
    /// The first byte of the previous string.
    first: u8,
    /// Unpacked data, of which `given` bytes were handed out.
    data: Vec<u8>,
    given: usize,
    /// Comes after the data.
    error: Option<Error>,
    is_over: bool,
}

/// Eight codes of the same length, fewer at the end of the data.
#[derive(Default)]
struct Group {
    width: u32,
    codes: [u16; 8],
    len: usize,
    used: usize,
}

impl<R: Read> Decoder<R> {
    pub fn new(source: R) -> Self {
        Decoder {
            input: Window::new(source),
            max_width: 0,
            starts_over: false,
            codes: Group::default(),
            strings: Vec::new(),
            next: 0,
            previous: None,
            first: 0,
            data: Vec::new(),
            given: 0,
            error: None,
            is_over: false,
        }
    }

    fn read_header(&mut self) -> Result<()> {
        let head = self.input.peek(3)?;
        if head.len() < 3 {
            return Err(Error::truncated("the compressed data ends too early"));
        }
        if !is_header(head) {
            return Err(match head.starts_with(MAGIC) {
                true => Error::unsupported_method("the settings of the LZW data are unknown"),
                false => Error::corrupt("this is not LZW data"),
            });
        }
        self.max_width = u32::from(head[2] & MAX_WIDTH_MASK);
        self.starts_over = head[2] & STARTS_OVER != 0;
        self.strings = vec![(0, 0); 1 << self.max_width];
        self.input.consume(3);
        self.start_over();
        Ok(())
    }

    fn start_over(&mut self) {
        self.next = match self.starts_over {
            true => CLEAR + 1,
            false => CLEAR,
        };
        self.previous = None;
        // The rest of the group means nothing.
        self.codes = Group {
            width: MIN_WIDTH,
            ..Group::default()
        };
    }

    fn next_code(&mut self) -> Result<Option<usize>> {
        let group = &mut self.codes;
        if self.next >= 1 << group.width && group.width < self.max_width {
            *group = Group {
                width: group.width + 1,
                ..Group::default()
            };
        }
        if group.used == group.len {
            let width = group.width as usize;
            let data = self.input.peek(width)?;
            let data = &data[..width.min(data.len())];
            let mut bytes = [0; 16];
            bytes[..data.len()].copy_from_slice(data);
            let bits = u128::from_le_bytes(bytes);
            group.len = data.len() * 8 / width;
            group.used = 0;
            let mask = (1 << width) - 1;
            for (i, code) in group.codes[..group.len].iter_mut().enumerate() {
                *code = (bits >> (i * width) & mask) as u16;
            }
            let len = data.len();
            self.input.consume(len);
        }
        let code = group.codes[..group.len].get(group.used);
        group.used += 1;
        Ok(code.map(|code| usize::from(*code)))
    }

    /// Unpack a little more.
    fn unpack(&mut self) -> Result<()> {
        if self.max_width == 0 {
            self.read_header()?;
        }
        while self.data.len() < PORTION {
            let Some(code) = self.next_code()? else {
                self.is_over = true;
                break;
            };
            if code == CLEAR && self.starts_over {
                self.start_over();
                continue;
            }
            let Some(previous) = self.previous else {
                // There are no strings yet.
                self.first = u8::try_from(code).map_err(|_| damaged())?;
                self.data.push(self.first);
                self.previous = Some(code as u16);
                continue;
            };
            let start = self.data.len();
            let mut current = code;
            if code >= self.next {
                // The string that gets its number only now: the previous one and its
                // own first byte.
                if code > self.next {
                    return Err(damaged());
                }
                self.data.push(self.first);
                current = usize::from(previous);
            }
            // Strings are built from the end. Each begins with an earlier one, so this
            // comes to an end.
            while let Some(&(before, last)) = self.strings.get(current).filter(|_| current > 255) {
                self.data.push(last);
                current = usize::from(before);
            }
            self.first = current as u8;
            self.data.push(self.first);
            self.data[start..].reverse();
            if let Some(string) = self.strings.get_mut(self.next) {
                *string = (previous, self.first);
                self.next += 1;
            }
            self.previous = Some(code as u16);
        }
        Ok(())
    }
}

fn damaged() -> Error {
    Error::corrupt("the LZW data is damaged")
}

impl<R: Read> Read for Decoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.given == self.data.len() && !buf.is_empty() {
            self.data.clear();
            self.given = 0;
            if !self.is_over
                && let Err(e) = self.unpack()
            {
                self.is_over = true;
                self.error = Some(e);
            }
            if self.data.is_empty()
                && let Some(error) = self.error.take()
            {
                return Err(error.into());
            }
        }
        let n = buf.len().min(self.data.len() - self.given);
        buf[..n].copy_from_slice(&self.data[self.given..][..n]);
        self.given += n;
        Ok(n)
    }
}

/// How often to look whether the strings are still of use, in bytes of input.
const CHECK_INTERVAL: u64 = 10_000;

/// Slots of the table of strings. Not more than half of them are ever used.
const SLOTS: usize = 1 << 17;

pub(super) struct Encoder {
    output: Output,
    /// Codes waiting to be written.
    packed: Vec<u8>,
    bits: u32,
    bit_count: u32,
    width: u32,
    /// How many codes there are in the current group.
    group_len: u32,
    /// Strings with their codes, found by a hash of the string.
    keys: Vec<u32>,
    codes: Vec<u16>,
    next: usize,
    /// The code of the longest known string at the end of the input.
    current: Option<u16>,
    input_len: u64,
    output_len: u64,
    next_check: u64,
    /// The best compression so far, in 256ths.
    best_ratio: u64,
}

impl Encoder {
    pub fn new(output: Output) -> Self {
        let mut packed = MAGIC.to_vec();
        packed.push(STARTS_OVER | MAX_WIDTH as u8);
        Encoder {
            output,
            packed,
            bits: 0,
            bit_count: 0,
            width: MIN_WIDTH,
            group_len: 0,
            keys: vec![0; SLOTS],
            codes: vec![0; SLOTS],
            next: CLEAR + 1,
            current: None,
            input_len: 0,
            output_len: 0,
            next_check: CHECK_INTERVAL,
            best_ratio: 0,
        }
    }

    fn put(&mut self, code: u16) {
        self.bits |= u32::from(code) << self.bit_count;
        self.bit_count += self.width;
        while self.bit_count >= 8 {
            self.packed.push(self.bits as u8);
            self.output_len += 1;
            self.bits >>= 8;
            self.bit_count -= 8;
        }
        self.group_len = (self.group_len + 1) % 8;
    }

    /// Fill up the group and go on with codes of another length.
    fn change_width(&mut self, width: u32) {
        while self.group_len != 0 {
            self.put(0);
        }
        self.width = width;
    }

    fn start_over(&mut self) {
        self.put(CLEAR as u16);
        self.change_width(MIN_WIDTH);
        self.keys.fill(0);
        self.next = CLEAR + 1;
        self.best_ratio = 0;
    }

    fn push(&mut self, byte: u8) {
        self.input_len += 1;
        let Some(current) = self.current else {
            self.current = Some(u16::from(byte));
            return;
        };
        // Never zero, which stands for an empty slot.
        let key = (u32::from(current) << 8 | u32::from(byte)) + 1;
        let mut slot = key.wrapping_mul(0x9e37_79b1) as usize >> 15;
        while self.keys[slot] != 0 {
            if self.keys[slot] == key {
                self.current = Some(self.codes[slot]);
                return;
            }
            slot = (slot + 1) % SLOTS;
        }
        self.put(current);
        // Whoever unpacks this knows one string less at this point.
        if self.next >= 1 << self.width && self.width < MAX_WIDTH {
            self.change_width(self.width + 1);
        }
        if self.next < 1 << MAX_WIDTH {
            self.keys[slot] = key;
            self.codes[slot] = self.next as u16;
            self.next += 1;
        } else if self.input_len >= self.next_check {
            // Once the strings are fixed, they fit less and less if the content changes.
            self.next_check = self.input_len + CHECK_INTERVAL;
            let ratio = self.input_len * 256 / self.output_len.max(1);
            if ratio > self.best_ratio {
                self.best_ratio = ratio;
            } else {
                self.start_over();
            }
        }
        self.current = Some(u16::from(byte));
    }

    fn write_packed(&mut self) -> io::Result<()> {
        self.output.write_all(&self.packed)?;
        self.packed.clear();
        Ok(())
    }
}

impl Write for Encoder {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        for byte in buf {
            self.push(*byte);
        }
        if self.packed.len() >= PORTION {
            self.write_packed()?;
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Encode for Encoder {
    fn finish(mut self: Box<Self>) -> Result<Output> {
        if let Some(current) = self.current {
            self.put(current);
        }
        if self.bit_count > 0 {
            self.packed.push(self.bits as u8);
        }
        self.write_packed()?;
        Ok(self.output)
    }
}

#[cfg(test)]
mod tests {
    use babydeer_core::{ErrorCode, testing::Rng};

    use super::*;

    fn unpack(data: &[u8]) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        Decoder::new(data).read_to_end(&mut out)?;
        Ok(out)
    }

    /// Codes in groups as the format wants them, all of them with nine bits.
    fn codes(flags: u8, codes: &[u16]) -> Vec<u8> {
        let mut out = vec![0x1f, 0x9d, flags];
        let mut bits = 0u128;
        for (i, code) in codes.iter().enumerate() {
            bits |= u128::from(*code) << (i * 9);
        }
        let len = (codes.len() * 9).div_ceil(8);
        out.extend(&bits.to_le_bytes()[..len]);
        out
    }

    #[test]
    fn strings_may_contain_themselves() {
        let data = codes(0x90, &[97, 257, 258, 98]);
        assert_eq!(unpack(&data).unwrap(), b"aaaaaab");
        // Without "start over" there is one more code.
        let data = codes(0x10, &[97, 256, 257, 98]);
        assert_eq!(unpack(&data).unwrap(), b"aaaaaab");
    }

    #[test]
    fn starting_over_forgets_strings_and_the_rest_of_the_group() {
        let mut data = codes(0x90, &[97, 98, 257, 256, 511, 511, 511, 511]);
        data.extend(&codes(0x90, &[99, 257])[3..]);
        assert_eq!(unpack(&data).unwrap(), b"ababccc");
        data.truncate(3 + 9);
        data.extend(&codes(0x90, &[257])[3..]);
        assert_eq!(unpack(&data).unwrap_err().code(), ErrorCode::Corrupt);
    }

    #[test]
    fn damage_is_noticed_if_a_code_is_unknown() {
        for bad in [&[300][..], &[97, 258], &[97, 98, 400]] {
            let error = unpack(&codes(0x90, bad)).unwrap_err();
            assert_eq!(error.code(), ErrorCode::Corrupt);
        }
        // What comes before the damage is not lost.
        let mut out = Vec::new();
        let data = codes(0x90, &[97, 98, 400]);
        assert!(Decoder::new(&data[..]).read_to_end(&mut out).is_err());
        assert_eq!(out, b"ab");
        for (data, code) in [
            (&b"\x1f\x9d"[..], ErrorCode::Truncated),
            (b"\x1f\x9d\x91abc", ErrorCode::UnsupportedMethod),
            (b"\x1f\x9d\x88abc", ErrorCode::UnsupportedMethod),
            (b"something", ErrorCode::Corrupt),
        ] {
            assert_eq!(unpack(data).unwrap_err().code(), code);
        }
        assert_eq!(unpack(b"\x1f\x9d\x90").unwrap(), b"");
    }

    #[test]
    fn arbitrary_codes_do_no_harm() {
        let mut rng = Rng(1);
        for _ in 0..300 {
            let len = rng.below(3000);
            let mut data = vec![0x1f, 0x9d, (9 + rng.below(8)) as u8 | 0x80];
            data.extend(rng.bytes(len));
            let _ = unpack(&data);
        }
    }
}
