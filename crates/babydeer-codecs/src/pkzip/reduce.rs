//! Reduce: repetitions, and for each byte a list of those that often follow it.
//!
//! The stream begins with 256 sets of up to 32 bytes, that of byte 255 first. The size
//! of a set takes 6 bits. After a byte with an empty set the next one follows as it
//! is. Otherwise a bit tells whether it does (1) or whether there is only its place in
//! the set.
//!
//! In the resulting bytes 144 announces a repetition, `144, V, [extra length], C`, or
//! means itself if a zero follows. Depending on the compression factor from 1 to 4 the
//! upper 1 to 4 bits of V belong to the distance and the rest to the length.

use std::io::{self, BufRead, Read};

use super::{Bits, Unpacked};

const ESCAPE: u8 = 144;

/// Unpacks a stream of known size.
#[derive(Debug)]
pub struct Decoder<R> {
    bits: Bits<R>,
    out: Unpacked,
    /// Number of bits for the length in the byte after the escape.
    length_bits: u32,
    /// What follows each byte. Empty until the stream has been started.
    followers: Vec<Vec<u8>>,
    last: u8,
}

impl<R: BufRead> Decoder<R> {
    /// `factor` is the compression factor from 1 to 4.
    pub fn new(source: R, factor: u8, size: u64) -> Self {
        Decoder {
            bits: Bits::new(source),
            out: Unpacked::new(size),
            length_bits: 8 - u32::from(factor.clamp(1, 4)),
            followers: Vec::new(),
            last: 0,
        }
    }
}

impl<R: BufRead> Read for Decoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let Decoder {
            bits,
            out,
            length_bits,
            followers,
            last,
        } = self;
        if followers.is_empty() {
            *followers = read_sets(bits)?;
        }
        let mut next = || -> io::Result<u8> {
            let set = &followers[usize::from(*last)];
            let byte = if set.is_empty() || bits.take(1)? == 1 {
                bits.byte()?
            } else {
                let place = bits.take(place_bits(set.len()))?;
                let byte = set.get(place as usize);
                *byte.ok_or_else(|| super::corrupt("reduced data points behind a list"))?
            };
            *last = byte;
            Ok(byte)
        };
        out.read(buf, |out| {
            let byte = next()?;
            if byte != ESCAPE {
                out.push(byte);
                return Ok(());
            }
            let first = usize::from(next()?);
            if first == 0 {
                out.push(ESCAPE);
                return Ok(());
            }
            let longest = (1 << *length_bits) - 1;
            let mut len = first & longest;
            if len == longest {
                len += usize::from(next()?);
            }
            let distance = (first >> *length_bits) * 256 + usize::from(next()?) + 1;
            out.repeat(distance, len + 3);
            Ok(())
        })
    }
}

fn read_sets(bits: &mut Bits<impl BufRead>) -> io::Result<Vec<Vec<u8>>> {
    let mut sets = vec![Vec::new(); 256];
    for set in sets.iter_mut().rev() {
        for _ in 0..bits.take(6)? {
            set.push(bits.byte()?);
        }
    }
    Ok(sets)
}

/// Bits needed for a place in a set. A single follower takes one as well.
fn place_bits(len: usize) -> u32 {
    (len.max(2) - 1).ilog2() + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_of_places() {
        let widths = [1, 2, 3, 4, 5, 8, 9, 16, 17, 32].map(place_bits);
        assert_eq!(widths, [1, 1, 2, 2, 3, 3, 4, 4, 5, 5]);
    }

    /// Without followers the bytes stand as they are behind 256 empty sets.
    fn expand(factor: u8, bytes: &[u8], size: u64) -> io::Result<Vec<u8>> {
        let mut stream = vec![0; 256 * 6 / 8];
        stream.extend(bytes);
        let mut out = Vec::new();
        Decoder::new(&stream[..], factor, size).read_to_end(&mut out)?;
        Ok(out)
    }

    #[test]
    fn repetitions_and_escapes() {
        let plain = expand(1, &[b'a', b'b', 144, 0, b'c'], 4).unwrap();
        assert_eq!(plain, [b'a', b'b', 144, b'c']);
        // Length 1 + 3 from distance 2.
        assert_eq!(expand(1, &[b'a', b'b', 144, 1, 1], 6).unwrap(), b"ababab");
        // The longest value for factor 4 is 15; a further byte is added to it.
        let long = expand(4, &[b'x', 144, 15, 10, 0], 29).unwrap();
        assert_eq!(long, [b'x'; 29]);
        // Distance 256 + 0 + 1 reaches before the beginning, where there are zeros.
        assert_eq!(expand(2, &[b'x', 144, 0x41, 0], 5).unwrap(), b"x\0\0\0\0");
        assert!(expand(1, b"ab", 3).is_err());
    }
}
