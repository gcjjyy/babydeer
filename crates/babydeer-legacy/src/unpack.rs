//! What the decoders of ARC, PAK and ZOO have in common.
//!
//! These programs come from a time when a file had a few hundred KB, so the decoders
//! are written for clarity and not for speed.

use std::io::{self, BufReader, Read};

use babydeer_core::error::Error;

/// A decoder that is asked for more output again and again.
pub(crate) trait Step {
    /// Append a bit of output. Returns `false` at the end of the data.
    fn step(&mut self, out: &mut Vec<u8>) -> io::Result<bool>;
}

/// The output of a decoder. Everything in front of damaged data is delivered before
/// the error.
pub(crate) struct Unpacked<D> {
    decoder: D,
    out: Vec<u8>,
    /// How much of `out` has been handed over.
    taken: usize,
    done: bool,
    error: Option<io::Error>,
}

impl<D: Step> Unpacked<D> {
    pub fn new(decoder: D) -> Self {
        Unpacked {
            decoder,
            out: Vec::new(),
            taken: 0,
            done: false,
            error: None,
        }
    }
}

impl<D: Step> Read for Unpacked<D> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        const ENOUGH: usize = 16 * 1024;
        if self.taken == self.out.len() {
            self.out.clear();
            self.taken = 0;
            while !self.done && self.error.is_none() && self.out.len() < ENOUGH {
                match self.decoder.step(&mut self.out) {
                    Ok(more) => self.done = !more,
                    Err(e) => self.error = Some(e),
                }
            }
            if self.out.is_empty()
                && let Some(error) = self.error.take()
            {
                self.done = true;
                return Err(error);
            }
        }
        let ready = &self.out[self.taken..];
        let n = ready.len().min(buf.len());
        buf[..n].copy_from_slice(&ready[..n]);
        self.taken += n;
        Ok(n)
    }
}

pub(crate) fn corrupt(message: &'static str) -> io::Error {
    Error::corrupt(message).into()
}

/// The next byte, or `None` at the end.
pub(crate) fn next_byte(input: &mut impl Read) -> io::Result<Option<u8>> {
    let mut byte = [0];
    loop {
        match input.read(&mut byte) {
            Ok(0) => return Ok(None),
            Ok(_) => return Ok(Some(byte[0])),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// Reads numbers whose lowest bit comes first.
pub(crate) struct Bits<R> {
    input: BufReader<R>,
    /// Bits that were read but not used yet.
    ready: u64,
    count: u32,
}

impl<R: Read> Bits<R> {
    pub fn new(input: R) -> Self {
        Bits {
            input: BufReader::new(input),
            ready: 0,
            count: 0,
        }
    }

    /// A number of up to 32 bits, `None` if there are not that many left.
    pub fn get(&mut self, bits: u32) -> io::Result<Option<u32>> {
        while self.count < bits {
            let Some(byte) = next_byte(&mut self.input)? else {
                return Ok(None);
            };
            self.ready |= u64::from(byte) << self.count;
            self.count += 8;
        }
        let value = self.ready & ((1 << bits) - 1);
        self.ready >>= bits;
        self.count -= bits;
        Ok(Some(value as u32))
    }

    /// Like `get`, where the data must not end.
    pub fn need(&mut self, bits: u32) -> io::Result<u32> {
        let value = self.get(bits)?;
        value.ok_or_else(|| Error::truncated("the packed data ends too early").into())
    }
}

/// Undoes the run-length coding with the marker 0x90 that many programs of the time
/// apply before anything else: `x 90 n` stands for n times x, `90 00` for a single 0x90.
pub(crate) struct Rle90<R> {
    input: BufReader<R>,
    last: u8,
}

impl<R: Read> Rle90<R> {
    pub fn new(input: R) -> Self {
        Rle90 {
            input: BufReader::new(input),
            last: 0,
        }
    }
}

impl<R: Read> Step for Rle90<R> {
    fn step(&mut self, out: &mut Vec<u8>) -> io::Result<bool> {
        const MARKER: u8 = 0x90;
        let Some(byte) = next_byte(&mut self.input)? else {
            return Ok(false);
        };
        if byte != MARKER {
            self.last = byte;
            out.push(byte);
            return Ok(true);
        }
        match next_byte(&mut self.input)? {
            // The data may have been cut at the size of the file.
            None => return Ok(false),
            Some(0) => {
                self.last = MARKER;
                out.push(MARKER);
            }
            Some(count) => {
                let len = out.len() + usize::from(count) - 1;
                out.resize(len, self.last);
            }
        }
        Ok(true)
    }
}

/// The table of an LZW decoder: every string is an earlier one plus a byte.
pub(crate) struct Strings {
    /// The code of the string without its last byte, and that byte.
    entries: Vec<(u16, u8)>,
}

/// No earlier string, for single bytes.
pub(crate) const NONE: u16 = u16::MAX;

impl Strings {
    /// A table for `size` codes, of which the first 256 are single bytes.
    pub fn new(size: usize) -> Self {
        let bytes = (0..=255).map(|byte| (NONE, byte));
        let mut entries: Vec<_> = bytes.collect();
        entries.resize(size, (NONE, 0));
        Strings { entries }
    }

    pub fn set(&mut self, code: usize, prefix: u16, byte: u8) {
        if let Some(entry) = self.entries.get_mut(code) {
            *entry = (prefix, byte);
        }
    }

    pub fn prefix(&self, code: u16) -> u16 {
        self.entries
            .get(usize::from(code))
            .map_or(NONE, |entry| entry.0)
    }

    /// Append the string of a code. Returns its first byte.
    pub fn write(&self, code: u16, out: &mut Vec<u8>) -> io::Result<u8> {
        let start = out.len();
        let mut code = code;
        while code != NONE {
            let Some(&(prefix, byte)) = self.entries.get(usize::from(code)) else {
                return Err(corrupt("the packed data contains an unknown code"));
            };
            // In damaged data strings can go round in circles.
            if out.len() - start >= self.entries.len() {
                return Err(corrupt("a string of the packed data contains itself"));
            }
            out.push(byte);
            code = prefix;
        }
        out[start..].reverse();
        Ok(out.get(start).copied().unwrap_or(0))
    }
}

/// How the variants of LZW with growing codes differ.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LzwFormat {
    pub max_bits: u32,
    /// Whether code 257 ends the data.
    pub has_end: bool,
    /// The program `compress` packs eight codes at a time, and when the codes change
    /// their width, the rest of the eight is left empty.
    pub in_groups: bool,
}

/// LZW with codes that start with 9 bits. Code 256 makes the decoder start anew.
pub(crate) struct Lzw<R> {
    format: LzwFormat,
    bits: Bits<R>,
    strings: Strings,
    width: u32,
    free: u16,
    last: Option<(u16, u8)>,
    /// Codes read of the present group.
    in_group: u32,
}

const RESTART: u16 = 256;
const END: u16 = 257;

impl<R: Read> Lzw<R> {
    /// `max_bits` has to be between 9 and 15.
    pub fn new(input: R, format: LzwFormat) -> Self {
        Lzw {
            format,
            bits: Bits::new(input),
            strings: Strings::new(1 << format.max_bits),
            width: 9,
            free: Self::first_free(format),
            last: None,
            in_group: 0,
        }
    }

    fn first_free(format: LzwFormat) -> u16 {
        if format.has_end { END + 1 } else { END }
    }

    fn code(&mut self) -> io::Result<Option<u16>> {
        let code = self.bits.get(self.width)?;
        self.in_group = (self.in_group + 1) % 8;
        Ok(code.map(|code| code as u16))
    }

    fn set_width(&mut self, width: u32) -> io::Result<()> {
        while self.format.in_groups && self.in_group != 0 {
            if self.code()?.is_none() {
                break;
            }
        }
        self.in_group = 0;
        self.width = width;
        Ok(())
    }
}

impl<R: Read> Step for Lzw<R> {
    fn step(&mut self, out: &mut Vec<u8>) -> io::Result<bool> {
        let Some(code) = self.code()? else {
            return Ok(false);
        };
        if code == RESTART {
            self.set_width(9)?;
            self.free = Self::first_free(self.format);
            self.last = None;
            return Ok(true);
        }
        if code == END && self.format.has_end {
            return Ok(false);
        }
        let Some((last, first)) = self.last else {
            let byte = u8::try_from(code).map_err(|_| corrupt("the first code is not a byte"))?;
            out.push(byte);
            self.last = Some((code, byte));
            return Ok(true);
        };
        let first = match code.cmp(&self.free) {
            std::cmp::Ordering::Less => self.strings.write(code, out)?,
            std::cmp::Ordering::Equal => {
                self.strings.write(last, out)?;
                out.push(first);
                first
            }
            std::cmp::Ordering::Greater => {
                return Err(corrupt("the packed data contains an unknown code"));
            }
        };
        if usize::from(self.free) < 1 << self.format.max_bits {
            self.strings.set(self.free.into(), last, first);
            self.free += 1;
            if usize::from(self.free) >= 1 << self.width && self.width < self.format.max_bits {
                self.set_width(self.width + 1)?;
            }
        }
        self.last = Some((code, first));
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unpack(decoder: impl Step) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        Unpacked::new(decoder).read_to_end(&mut out)?;
        Ok(out)
    }

    #[test]
    fn runs_are_repeated() {
        let packed = [1, 0x90, 3, 0x90, 0, 0x90, 2, 7, 0x90, 1, 8, 0x90];
        let expected = [1, 1, 1, 0x90, 0x90, 7, 8];
        assert_eq!(unpack(Rle90::new(&packed[..])).unwrap(), expected);
    }

    #[test]
    fn data_in_front_of_damage_is_delivered() {
        // The bytes 65 and 66, then a code that does not exist yet.
        let packed = (65u32 | 66 << 9 | 300 << 18).to_le_bytes();
        let format = LzwFormat {
            max_bits: 12,
            has_end: false,
            in_groups: true,
        };
        let mut unpacked = Unpacked::new(Lzw::new(&packed[..], format));
        let mut buf = [0; 10];
        assert_eq!(unpacked.read(&mut buf).unwrap(), 2);
        assert_eq!(&buf[..2], b"AB");
        assert!(unpacked.read(&mut buf).is_err());
    }
}
