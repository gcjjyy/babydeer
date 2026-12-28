//! Method 4 of ARJ, "fastest": copies and bytes without any Huffman codes.
//!
//! Lengths and distances are written as numbers of variable size. One bits, up to a
//! certain number and otherwise ended by a zero bit, say how many bits follow. With
//! `n` ones, `max` at most, and `base` bits that are always there, the value is
//!
//! ```text
//! 2^(base + n) - 2^base + (the next base + n bits)
//! ```
//!
//! | number   | max | base | meaning                                             |
//! |----------|-----|------|-----------------------------------------------------|
//! | length   | 7   | 0    | 0: a byte follows (8 bits); otherwise a copy of value + 2 bytes |
//! | distance | 4   | 9    | follows the length of a copy; 0 is the last byte    |

use std::io::{self, Read};

use super::{bits::BitReader, truncated, window::Window};

/// Distances go up to 2^9 + 2^10 + ... + 2^13.
pub(super) const WINDOW: usize = 1 << 14;

#[inline(always)]
fn number<R: Read>(input: &mut BitReader<R>, max: u32, base: u32) -> usize {
    let ones = (!input.peek()).leading_zeros().min(max);
    input.skip(ones + u32::from(ones < max));
    let bits = base + ones;
    (1 << bits) - (1 << base) + input.take(bits) as usize
}

pub(super) fn run<R: Read>(input: &mut BitReader<R>, window: &mut Window) -> io::Result<()> {
    while !window.is_full() {
        // Covers a length (14 bits at most) and a distance (17) or a byte.
        input.refill()?;
        match number(input, 7, 0) {
            0 => {
                let byte = input.take(8) as u8;
                if input.is_exhausted() {
                    return Err(truncated());
                }
                window.push(byte);
            }
            len => {
                let distance = number(input, 4, 9) + 1;
                if input.is_exhausted() {
                    return Err(truncated());
                }
                window.copy(distance, len + 2);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        super::{BitWriter, Decoder, Method},
        *,
    };

    fn put_number(out: &mut BitWriter, value: u32, max: u32, base: u32) {
        let ones = (0..=max)
            .rev()
            .find(|n| value >= (1 << (base + n)) - (1 << base))
            .unwrap();
        out.put((1 << ones) - 1, ones);
        if ones < max {
            out.put(0, 1);
        }
        let bits = base + ones;
        out.put(value + (1 << base) - (1 << bits), bits);
    }

    #[test]
    fn all_lengths_and_distances_are_understood() {
        let mut out = BitWriter::new();
        let mut expected: Vec<u8> = Vec::new();
        for i in 0..16_000u32 {
            let byte = ((i * i) >> 7) as u8;
            put_number(&mut out, 0, 7, 0);
            out.put(byte.into(), 8);
            expected.push(byte);
        }
        for i in 0..3000u32 {
            let (len, distance) = (3 + i % 254, 1 + i * 7919 % 15_872);
            put_number(&mut out, len - 2, 7, 0);
            put_number(&mut out, distance - 1, 4, 9);
            for _ in 0..len {
                expected.push(expected[expected.len() - distance as usize]);
            }
        }
        let packed: Vec<u8> = out.finish().into();
        let unpack = |packed: &[u8], size: usize| {
            let mut data = Vec::new();
            let result = Decoder::new(Method::ArjFastest, packed, size as u64)
                .read_to_end(&mut data)
                .map(drop);
            (data, result)
        };
        let (data, result) = unpack(&packed, expected.len());
        result.unwrap();
        assert!(data == expected);

        let (data, result) = unpack(&packed[..packed.len() - 100], expected.len());
        assert!(result.is_err());
        assert!(expected.starts_with(&data) && data.len() > expected.len() / 2);
    }
}
