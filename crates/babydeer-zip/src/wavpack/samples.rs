//! Restore the exact sample bits before copying them to the WAV. Adapted from
//! David Bryant's [WavPack 5.9.0](https://github.com/dbry/WavPack/tree/5803634a030e2a11dba602ba057b89cc34486c67/src),
//! unpack.c, unpack_floats.c and open_utils.c, BSD-3-Clause.

use babydeer_core::{Ctx, Error, Result};

use super::{
    Fields, damaged,
    predict::Pass,
    words::{Bits, Words},
};

pub(super) const FLOAT: u32 = 1 << 7;
const INT32: u32 = 1 << 8;
const MONO: u32 = 4;
const DUPLICATE: u32 = 1 << 30;
const JOINT: u32 = 16;

pub(super) struct Audio<'a> {
    pub flags: u32,
    pub frames: u32,
    pub crc: u32,
    pub terms: &'a [u8],
    pub weights: &'a [u8],
    pub history: &'a [u8],
    pub entropy: &'a [u8],
    pub words: &'a [u8],
    pub integers: Option<[u8; 4]>,
    pub floats: Option<[u8; 4]>,
    pub extra: Option<&'a [u8]>,
    pub reduced: bool,
}

impl Audio<'_> {
    pub fn width(&self) -> u32 {
        (self.flags & 3) + 1
    }

    pub fn channels(&self) -> u32 {
        if self.flags & MONO != 0 { 1 } else { 2 }
    }

    pub fn decode(&self, output: &mut Vec<u8>, ctx: &Ctx) -> Result<()> {
        let mono = self.flags & (MONO | DUPLICATE) != 0;
        if (self.flags & MONO != 0 && self.flags & DUPLICATE != 0)
            || (self.flags & FLOAT != 0) != self.floats.is_some()
            || (self.flags & INT32 != 0) != self.integers.is_some()
            || (self.floats.is_some() && (self.integers.is_some() || self.width() != 4))
            || (self.extra.is_some() && self.integers.is_none() && self.floats.is_none())
        {
            return Err(damaged());
        }
        let mut words = Words::new(self.words, self.entropy, mono)?;
        let mut passes = Pass::read(self.terms, self.weights, self.history, mono)?;
        let mut extension = Extension::new(self)?;
        let mut crc = u32::MAX;
        for frame in 0..self.frames as usize {
            if frame.is_multiple_of(4096) {
                ctx.check_cancelled()?;
            }
            let mut pair = [words.next(false)?, if mono { 0 } else { words.next(true)? }];
            for pass in &mut passes {
                pair = pass.undo(pair, frame, mono);
            }
            let [mut left, mut right] = pair;
            if !mono && self.flags & JOINT != 0 {
                right = right.wrapping_sub(left >> 1);
                left = left.wrapping_add(right);
            }
            // The first checksum covers the predicted samples, before
            // expanding low bits, floats or an identical second channel.
            crc = crc.wrapping_mul(3).wrapping_add(left as u32);
            extension.write(left, output)?;
            if !mono {
                crc = crc.wrapping_mul(3).wrapping_add(right as u32);
                extension.write(right, output)?;
            } else if self.flags & DUPLICATE != 0 {
                let start = output
                    .len()
                    .checked_sub(self.width() as usize)
                    .ok_or_else(damaged)?;
                output.extend_from_within(start..);
            }
        }
        words.finish()?;
        if crc != self.crc
            || extension
                .expected
                .is_some_and(|expected| expected != extension.crc)
        {
            return Err(Error::checksum("the WavPack sample checksum is wrong"));
        }
        Ok(())
    }
}

/// In addition to the predicted samples the file can have a second
/// bitstream, WVX, checked separately.
struct Extension<'a> {
    width: u32,
    shift: u32,
    bits: Bits<'a>,
    expected: Option<u32>,
    crc: u32,
    integers: [u8; 4],
    floats: Option<[u8; 4]>,
    max_width: u32,
    min_zeros: u32,
    max_ones: u32,
}

impl<'a> Extension<'a> {
    fn new(audio: &Audio<'a>) -> Result<Self> {
        let mut bits = Bits::default();
        let mut expected = None;
        if let Some(extra) = audio.extra {
            let mut f = Fields(extra);
            expected = Some(f.u32().ok_or_else(damaged)?);
            if f.0.is_empty() || !f.0.len().is_multiple_of(2) {
                return Err(damaged());
            }
            bits = Bits::new(f.0);
        }
        let integers = audio.integers.unwrap_or_default();
        let [sent, zero, one, duplicate] = integers;
        let shift = (audio.flags >> 13) & 31;
        if [zero, one, duplicate].iter().filter(|v| **v > 0).count() > 1
            || integers.into_iter().map(u32::from).sum::<u32>() + shift >= audio.width() * 8
            || (sent != 0 && expected.is_none())
        {
            return Err(damaged());
        }
        if let Some([flags, amount, _, _]) = audio.floats
            && (amount > 31 || flags & 0xc0 != 0 || (flags & 7).count_ones() > 1 || shift != 0)
        {
            return Err(damaged());
        }
        let (max_width, min_zeros, max_ones) = match (audio.reduced, audio.floats) {
            (true, Some(_)) => (0, bits.take(5)?, bits.take(5)?),
            (true, None) => (bits.take(5)?, 0, 0),
            _ => (0, 0, 0),
        };
        Ok(Self {
            width: audio.width(),
            shift,
            bits,
            expected,
            crc: u32::MAX,
            integers,
            floats: audio.floats,
            max_width,
            min_zeros,
            max_ones,
        })
    }

    fn write(&mut self, sample: i32, output: &mut Vec<u8>) -> Result<()> {
        let value = match self.floats {
            Some(info) => {
                let raw = self.float(sample, info)?;
                let mantissa = raw & 0x7fffff;
                let exponent = (raw >> 23) & 255;
                self.crc = self
                    .crc
                    .wrapping_mul(27)
                    .wrapping_add(mantissa * 9 + exponent * 3 + (raw >> 31));
                raw
            }
            None => {
                let raw = self.integer(sample)?;
                self.crc = self
                    .crc
                    .wrapping_mul(9)
                    .wrapping_add((raw & 0xffff) * 3 + (raw >> 16));
                let raw = raw << self.shift;
                if self.width == 1 { raw ^ 128 } else { raw }
            }
        };
        let bytes = value.to_le_bytes();
        output.extend_from_slice(bytes.get(..self.width as usize).ok_or_else(damaged)?);
        Ok(())
    }

    fn integer(&mut self, sample: i32) -> Result<u32> {
        let [sent, zeros, ones, dups] = self.integers.map(u32::from);
        let mut value = sample as u32;
        if sent > 0 {
            let read = if self.max_width == 0 {
                sent
            } else {
                let magnitude = if sample < 0 { !value } else { value };
                self.max_width
                    .saturating_sub(32 - magnitude.leading_zeros())
                    .min(sent)
            };
            value = (value << sent) | (self.bits.take(read)? << (sent - read));
        }
        // The low bits can be a constant or copies of the least significant bit.
        let extra = if ones > 0 || (dups > 0 && value & 1 != 0) {
            1
        } else {
            0
        };
        Ok((value.wrapping_add(extra) << (zeros + ones + dups)).wrapping_sub(extra))
    }

    /// Work directly on the IEEE representation to preserve subnormals,
    /// signed zero and NaN payloads on every architecture.
    fn float(&mut self, sample: i32, [flags, shift, exponent, _]: [u8; 4]) -> Result<u32> {
        let mut exponent = u32::from(exponent);
        if sample == 0 {
            if flags & 8 == 0 {
                return Ok(0);
            }
            if self.bits.take(1)? == 0 {
                return if flags & 16 != 0 {
                    Ok(self.bits.take(1)? << 31)
                } else {
                    Ok(0)
                };
            }
            let fraction = self.bits.take(23)?;
            let exp = if exponent >= 25 {
                self.bits.take(8)?
            } else {
                0
            };
            return Ok((self.bits.take(1)? << 31) | (exp << 23) | fraction);
        }
        let sample = sample << shift;
        let sign = (sample as u32) & (1 << 31);
        let mut value = sample.unsigned_abs();
        if value == 0x1000000 {
            let fraction = if self.bits.take(1)? != 0 {
                self.bits.take(23)?
            } else {
                0
            };
            return Ok(sign | 0x7f800000 | fraction);
        }
        if value == 0 || value > 0x1000000 {
            return Err(damaged());
        }
        let amount = (value.leading_zeros() - 8).min(exponent.saturating_sub(1));
        if exponent != 0 {
            exponent = if amount < value.leading_zeros() - 8 {
                0
            } else {
                exponent - amount
            };
        }
        value <<= amount;
        if amount != 0 {
            if flags & 1 != 0 || flags & 2 != 0 && self.bits.take(1)? != 0 {
                value |= (1 << amount) - 1;
            } else if flags & 4 != 0 {
                let zeros = if self.max_ones == 0 {
                    0
                } else {
                    amount.saturating_sub(self.max_ones)
                };
                let zeros = zeros.max(self.min_zeros).min(amount);
                value |= self.bits.take(amount - zeros)? << zeros;
            }
        }
        Ok(sign | (exponent << 23) | (value & 0x7fffff))
    }
}
