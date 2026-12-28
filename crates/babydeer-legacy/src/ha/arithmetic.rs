//! Sixteen-bit arithmetic decoder shared by HA's ASC and HSC methods.
//! Witten, Neal and Cleary, Arithmetic Coding for Data Compression (1987).
//! HA conventions from [unarc-rs](https://github.com/mkrueger/unarc-rs)
//! 0.7.2, MIT, Mike Krüger. The input is limited to one member.

use std::io::{self, BufReader, Read};

use crate::unpack::{corrupt, next_byte};

pub(super) struct Decoder<R> {
    input: BufReader<R>,
    bits: u8,
    left: u8,
    padding: u8,
    low: u32,
    high: u32,
    value: u32,
}

impl<R: Read> Decoder<R> {
    pub fn new(input: R) -> io::Result<Self> {
        let mut input = BufReader::new(input);
        let mut bytes = [0; 2];
        input.read_exact(&mut bytes)?;
        Ok(Self {
            input,
            bits: 0,
            left: 0,
            padding: 2,
            low: 0,
            high: 65535,
            value: u16::from_be_bytes(bytes).into(),
        })
    }

    fn bit(&mut self) -> io::Result<u32> {
        if self.left == 0 {
            self.bits = match next_byte(&mut self.input)? {
                Some(b) => b,
                // The writer need not store the final lookahead bits.
                None if self.padding > 0 => {
                    self.padding -= 1;
                    0
                }
                None => return Err(corrupt("missing HA end marker")),
            };
            self.left = 8;
        }
        self.left -= 1;
        Ok(u32::from((self.bits >> self.left) & 1))
    }

    /// Position in a distribution of 'total' units, starting at 0.
    pub fn threshold(&self, total: u32) -> io::Result<u32> {
        if !(1..=16384).contains(&total) {
            return Err(corrupt("invalid HA probability total"));
        }
        Ok(((self.value - self.low + 1) * total - 1) / (self.high - self.low + 1))
    }

    /// Keep the half-open interval containing that position, then expand
    /// around the left edge, right edge or centre until it spans half the range.
    pub fn take(&mut self, start: u32, end: u32, total: u32) -> io::Result<()> {
        if start >= end || end > total || total > 16384 {
            return Err(corrupt("invalid HA probability interval"));
        }
        let width = self.high - self.low + 1;
        self.high = self.low + end * width / total - 1;
        self.low += start * width / total;
        if !(self.low..=self.high).contains(&self.value) {
            return Err(corrupt("inconsistent HA arithmetic code"));
        }
        loop {
            let base = if self.high < 32768 {
                0
            } else if self.low >= 32768 {
                32768
            } else if self.low >= 16384 && self.high < 49152 {
                16384
            } else {
                break;
            };
            self.low = 2 * (self.low - base);
            self.high = 2 * (self.high - base) + 1;
            self.value = 2 * (self.value - base) + self.bit()?;
        }
        Ok(())
    }

    pub fn uniform(&mut self, count: u32) -> io::Result<u32> {
        let value = self.threshold(count)?;
        self.take(value, value + 1, count)?;
        Ok(value)
    }
}
