//! The lossless word stream of WavPack. Ported from David Bryant's
//! [WavPack 5.9.0](https://github.com/dbry/WavPack/tree/5803634a030e2a11dba602ba057b89cc34486c67/src),
//! read_words.c and entropy_utils.c, BSD-3-Clause.

use babydeer_core::Result;

use super::{Fields, damaged};

/// The least significant bit comes first in both streams.
#[derive(Default)]
pub(super) struct Bits<'a> {
    rest: &'a [u8],
    value: u64,
    available: u32,
}

impl<'a> Bits<'a> {
    pub fn new(rest: &'a [u8]) -> Self {
        Self {
            rest,
            ..Self::default()
        }
    }

    pub fn take(&mut self, count: u32) -> Result<u32> {
        if count > 32 {
            return Err(damaged());
        }
        while self.available < count {
            let (&next, rest) = self.rest.split_first().ok_or_else(damaged)?;
            self.rest = rest;
            self.value |= u64::from(next) << self.available;
            self.available += 8;
        }
        self.available -= count;
        let result = self.value & ((1u64 << count) - 1);
        self.value >>= count;
        Ok(result as u32)
    }

    fn unary(&mut self, limit: u32) -> Result<u32> {
        for n in 0..=limit {
            if self.take(1)? == 0 {
                return Ok(n);
            }
        }
        Err(damaged())
    }

    /// Runs and escapes store the length in bits, then all but the top bit.
    fn run(&mut self) -> Result<u32> {
        match self.unary(32)? {
            0 => Ok(0),
            count => Ok((1 << (count - 1)) | self.take(count - 1)?),
        }
    }

    /// Truncated binary code for the offset within one interval.
    fn offset(&mut self, width: u32) -> Result<u32> {
        if width == 1 {
            return Ok(0);
        }
        let bits = (width - 1).ilog2();
        let short = (2 << bits) - width;
        let code = self.take(bits)?;
        if code < short {
            return Ok(code);
        }
        Ok(2 * code - short + self.take(1)?)
    }
}

/// Rounded fractional part of 256 × 2^(i/256), the WavPack inverse log table.
#[rustfmt::skip]
const EXP: [u8; 256] = [
    0, 1, 1, 2, 3, 3, 4, 5, 6, 6, 7, 8, 8, 9, 10, 11,
    11, 12, 13, 14, 14, 15, 16, 16, 17, 18, 19, 19, 20, 21, 22, 22,
    23, 24, 25, 25, 26, 27, 28, 29, 29, 30, 31, 32, 32, 33, 34, 35,
    36, 36, 37, 38, 39, 40, 40, 41, 42, 43, 44, 44, 45, 46, 47, 48,
    48, 49, 50, 51, 52, 53, 53, 54, 55, 56, 57, 58, 58, 59, 60, 61,
    62, 63, 64, 65, 65, 66, 67, 68, 69, 70, 71, 72, 72, 73, 74, 75,
    76, 77, 78, 79, 80, 81, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90,
    91, 92, 93, 94, 94, 95, 96, 97, 98, 99, 100, 101, 102, 103, 104, 105,
    106, 107, 108, 109, 110, 111, 112, 113, 114, 115, 116, 117, 118, 119, 120, 121,
    122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 132, 133, 135, 136, 137, 138,
    139, 140, 141, 142, 143, 144, 145, 146, 147, 149, 150, 151, 152, 153, 154, 155,
    156, 157, 159, 160, 161, 162, 163, 164, 165, 166, 168, 169, 170, 171, 172, 173,
    175, 176, 177, 178, 179, 180, 182, 183, 184, 185, 186, 188, 189, 190, 191, 192,
    194, 195, 196, 197, 198, 200, 201, 202, 203, 205, 206, 207, 208, 210, 211, 212,
    214, 215, 216, 217, 219, 220, 221, 222, 224, 225, 226, 228, 229, 230, 232, 233,
    234, 236, 237, 238, 240, 241, 242, 244, 245, 246, 248, 249, 250, 252, 253, 255,
];

/// Samples and medians in the metadata are logarithms with eight fractional bits.
pub(super) fn expand(log: u16) -> Result<u32> {
    let [fraction, exponent] = log.to_le_bytes();
    let value = 256 + u32::from(*EXP.get(usize::from(fraction)).ok_or_else(damaged)?);
    match exponent {
        0..=9 => Ok(value >> (9 - exponent)),
        10..=32 => Ok(value << (exponent - 9)),
        _ => Err(damaged()),
    }
}

/// A unary prefix selects an interval. Each channel has its own three
/// adaptive widths. Past the third interval its width repeats.
#[derive(Default)]
struct Medians {
    first: u32,
    second: u32,
    third: u32,
}

impl Medians {
    fn read(fields: &mut Fields<'_>) -> Result<Self> {
        let mut next = || expand(fields.u16().ok_or_else(damaged)?);
        Ok(Self {
            first: next()?,
            second: next()?,
            third: next()?,
        })
    }

    fn interval(&mut self, mut skip: u32) -> Result<(u32, u32)> {
        let mut start = 0u32;
        let widths = [
            (&mut self.first, 128),
            (&mut self.second, 64),
            (&mut self.third, 32),
        ];
        for (median, divisor) in widths {
            let width = (*median >> 4) + 1;
            if skip == 0 {
                let decrease = (median.checked_add(divisor - 2).ok_or_else(damaged)? / divisor) * 2;
                *median = median.checked_sub(decrease).ok_or_else(damaged)?;
                return Ok((start, width));
            }
            *median = median
                .checked_add((*median / divisor + 1) * 5)
                .ok_or_else(damaged)?;
            if divisor == 32 {
                let extra = skip.checked_mul(width).ok_or_else(damaged)?;
                return Ok((start.checked_add(extra).ok_or_else(damaged)?, width));
            }
            start = start.checked_add(width).ok_or_else(damaged)?;
            skip -= 1;
        }
        Err(damaged())
    }
}

pub(super) struct Words<'a> {
    bits: Bits<'a>,
    left: Medians,
    right: Medians,
    zeros: u32,
    carry: Option<bool>,
}

impl<'a> Words<'a> {
    pub fn new(data: &'a [u8], metadata: &[u8], mono: bool) -> Result<Self> {
        let mut fields = Fields(metadata);
        let left = Medians::read(&mut fields)?;
        let right = if mono {
            Medians::default()
        } else {
            Medians::read(&mut fields)?
        };
        if !fields.0.is_empty() || data.is_empty() || !data.len().is_multiple_of(2) {
            return Err(damaged());
        }
        Ok(Self {
            bits: Bits::new(data),
            left,
            right,
            zeros: 0,
            carry: None,
        })
    }

    pub fn next(&mut self, right: bool) -> Result<i32> {
        // A non-empty zero run is followed by a regular code. Leave a
        // count of one on its last zero to bypass the next run check.
        if self.zeros > 0 {
            self.zeros -= 1;
            if self.zeros != 0 {
                return Ok(0);
            }
        } else if self.carry.is_none() && self.left.first < 2 && self.right.first < 2 {
            let run = self.bits.run()?;
            if run != 0 {
                self.left = Medians::default();
                self.right = Medians::default();
                self.zeros = run;
                return Ok(0);
            }
        }
        // A prefix codes one quotient and the first bit of the next
        // (possibly in a different channel).
        let previous = self.carry.take();
        let quotient = if previous == Some(false) {
            0
        } else {
            let mut prefix = self.bits.unary(16)?;
            if prefix == 16 {
                prefix = prefix.checked_add(self.bits.run()?).ok_or_else(damaged)?;
            }
            self.carry = Some(prefix & 1 != 0);
            (prefix >> 1) + u32::from(previous == Some(true))
        };
        let channel = if right {
            &mut self.right
        } else {
            &mut self.left
        };
        let (start, width) = channel.interval(quotient)?;
        let magnitude = start
            .checked_add(self.bits.offset(width)?)
            .ok_or_else(damaged)?;
        let value = i32::try_from(magnitude).map_err(|_| damaged())?;
        Ok(if self.bits.take(1)? != 0 {
            !value
        } else {
            value
        })
    }

    pub fn finish(self) -> Result<()> {
        if self.zeros <= 1 {
            Ok(())
        } else {
            Err(damaged())
        }
    }
}
