//! Pictures: each byte is predicted from the ones around it, and the errors are stored
//! as Golomb-Rice codes.
//!
//! ```text
//! code with 12 bits   bytes per row
//! code with 2 bits    planes, the bytes per pixel
//! rows: 1 bit, 0 if another mode follows; then for each plane, except the first:
//!     2 bits: 0 the plane stands for itself; the plane before is subtracted,
//!             1 as it is, or 2 multiplied by 11/16
//! ```
//!
//! A Golomb-Rice code with `n` bits has `n` bits, followed by ones, each worth `2^n`,
//! and a zero.
//!
//! The bytes above (A), to the left (B), above to the left (C) and above to the right
//! (D) belong to the same plane. Their differences select one of 365 contexts. A context
//! remembers which of four predictions was the best and how large the errors were, which
//! gives the number of bits of the next code. Errors are numbered 0, -1, 1, -2, 2 and so
//! on.
//!
//! Ported from acefile, see the notice in [`super`].

use std::io::{self, Read};

use super::{check_end, corrupt};
use crate::lzh::BitReader;

const MAX_WIDTH: u32 = 1 << 20;
const MAX_PLANES: u32 = 1 << 10;
/// Errors are differences of bytes. Damaged data must not cause an overflow.
const MAX_ERROR: u32 = 1 << 16;

const CONTEXTS: usize = 365;

pub(super) struct Picture {
    planes: usize,
    /// The last row, after a zero that stands for what is left of it, and with zeros for
    /// a pixel to the right of it.
    above: Vec<u8>,
    row: Vec<u8>,
    /// For the first plane and for all others.
    models: [Vec<Context>; 2],
}

#[derive(Debug, Clone)]
struct Context {
    /// How often it was used.
    count: u32,
    /// The sum of the errors.
    total: u32,
    /// The best prediction.
    best: usize,
    costs: [u32; 4],
}

/// Read a Golomb-Rice code with `bits` bits.
fn number<R: Read>(input: &mut BitReader<R>, bits: u32, max: u32) -> io::Result<u32> {
    let mut value = input.bits(bits)?;
    while input.bit()? {
        value += 1 << bits;
        if value > max {
            return Err(corrupt("a number in a picture is too large"));
        }
    }
    Ok(value)
}

fn bit_len(value: u32) -> u32 {
    u32::BITS - value.leading_zeros()
}

/// Divide differences into nine classes.
fn class(difference: i32) -> i32 {
    let class = match difference.unsigned_abs() {
        0 => 0,
        1..=2 => 1,
        3..=6 => 2,
        7..=20 => 3,
        _ => 4,
    };
    class * difference.signum()
}

impl Picture {
    pub fn new<R: Read>(input: &mut BitReader<R>) -> io::Result<Self> {
        let width = number(input, 12, MAX_WIDTH)? as usize;
        let planes = number(input, 2, MAX_PLANES)? as usize;
        check_end(input)?;
        if width == 0 || planes == 0 {
            return Err(corrupt("the size of a picture is wrong"));
        }
        let context = Context {
            count: 0,
            total: 4,
            best: 0,
            costs: [0; 4],
        };
        let model = vec![context; CONTEXTS];
        Ok(Picture {
            planes,
            above: vec![0; 1 + width + planes],
            row: vec![0; 1 + width + planes],
            models: [model.clone(), model],
        })
    }

    pub fn row<R: Read>(&mut self, input: &mut BitReader<R>) -> io::Result<&[u8]> {
        let width = self.row.len() - self.planes - 1;
        for plane in 0..self.planes {
            // What is subtracted from the plane: the one before, in sixteenths. The
            // result is stored plus 128.
            let (zero, share) = match if plane == 0 { 0 } else { input.bits(2)? } {
                0 => (0, 0),
                1 => (128, 16),
                2 => (128, 11),
                _ => return Err(corrupt("unknown kind of picture")),
            };
            let subtracted = |before: u8| ((u32::from(before) * share) >> 4) as u8;
            let above = &self.above;
            let above = |column: usize| {
                let (before, value) = (above[column], above[column + 1]);
                value.wrapping_add(zero).wrapping_sub(subtracted(before))
            };
            let model = &mut self.models[usize::from(plane > 0)];
            let (mut a, mut x) = (zero, zero);
            let mut d = above(plane);
            for column in (plane..width).step_by(self.planes) {
                let (b, c) = (x, a);
                (a, d) = (d, above(column + self.planes));
                x = model[context(a, b, c, d)].decode(a, b, c, input)?;
                let before = self.row[column];
                self.row[column + 1] = x.wrapping_add(subtracted(before)).wrapping_sub(zero);
            }
        }
        check_end(input)?;
        std::mem::swap(&mut self.above, &mut self.row);
        Ok(&self.above[1..=width])
    }
}

fn context(a: u8, b: u8, c: u8, d: u8) -> usize {
    let [a, b, c, d] = [a, b, c, d].map(i32::from);
    let number = 81 * class(d - a) + 9 * class(a - c) + class(c - b);
    number.unsigned_abs() as usize
}

impl Context {
    /// Read the byte with these neighbours.
    fn decode<R: Read>(&mut self, a: u8, b: u8, c: u8, input: &mut BitReader<R>) -> io::Result<u8> {
        let mean = (u16::from(a) + u16::from(b)) >> 1;
        let predictions = [a, b, mean as u8, a.wrapping_add(b).wrapping_sub(c)];
        self.count += 1;
        let error = number(input, bit_len(self.total / self.count), MAX_ERROR)?;
        let half = error >> 1;
        let is_negative = error & 1 != 0;
        let base = predictions[self.best];
        let value = if is_negative {
            base.wrapping_sub(half as u8).wrapping_sub(1)
        } else {
            base.wrapping_add(half as u8)
        };

        self.total += half + u32::from(is_negative);
        if self.count == 128 {
            self.count /= 2;
            self.total /= 2;
        }
        for (cost, prediction) in self.costs.iter_mut().zip(predictions) {
            let difference = value.wrapping_sub(prediction);
            *cost += match difference {
                0..128 => bit_len(2 * u32::from(difference)),
                _ => bit_len(2 * (256 - u32::from(difference)) - 1),
            };
        }
        self.best = (0..4).min_by_key(|&i| self.costs[i]).unwrap_or(0);
        if self.costs.iter().any(|&cost| cost > 127) {
            for cost in &mut self.costs {
                *cost /= 2;
            }
        }
        Ok(value)
    }
}
