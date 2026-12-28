//! Implode: repetitions within 4 or 8 KiB and up to three Shannon-Fano codes.
//!
//! The stream begins with the codes for literals (left out if a flag of the ZIP entry
//! says so), lengths and distances. Each is stored as the number of bytes minus one
//! and a byte for every run of equal code lengths: the upper half is the number of
//! symbols, the lower one the length, both minus one.
//!
//! Then a bit 1 announces a literal and 0 a repetition: 6 or 7 low bits of the
//! distance, the code for its high bits, and the code for the length. If that is the
//! longest one, 8 more bits are added.

use std::io::{self, BufRead, Read};

use super::{Bits, Unpacked, corrupt};

/// Unpacks a stream of known size.
#[derive(Debug)]
pub struct Decoder<R> {
    bits: Bits<R>,
    out: Unpacked,
    /// Bits of the distance that are not part of the code.
    low_bits: u32,
    has_literals: bool,
    /// Read from the stream when it is started.
    codes: Option<Codes>,
}

#[derive(Debug)]
struct Codes {
    literals: Option<Code>,
    lengths: Code,
    distances: Code,
}

impl<R: BufRead> Decoder<R> {
    /// `large_window` and `literal_code` are bits 1 and 2 of the flags of the entry.
    pub fn new(source: R, large_window: bool, literal_code: bool, size: u64) -> Self {
        Decoder {
            bits: Bits::new(source),
            out: Unpacked::new(size),
            low_bits: if large_window { 7 } else { 6 },
            has_literals: literal_code,
            codes: None,
        }
    }
}

impl<R: BufRead> Read for Decoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let Decoder {
            bits,
            out,
            low_bits,
            has_literals,
            codes,
        } = self;
        let codes = match codes {
            Some(codes) => codes,
            None => codes.insert(Codes {
                literals: has_literals.then(|| Code::read(bits, 256)).transpose()?,
                lengths: Code::read(bits, 64)?,
                distances: Code::read(bits, 64)?,
            }),
        };
        let shortest = if codes.literals.is_some() { 3 } else { 2 };
        out.read(buf, |out| {
            if bits.take(1)? == 1 {
                out.push(match &codes.literals {
                    Some(literals) => literals.symbol(bits)?,
                    None => bits.byte()?,
                });
                return Ok(());
            }
            let low = bits.take(*low_bits)? as usize;
            let high = usize::from(codes.distances.symbol(bits)?);
            let mut len = usize::from(codes.lengths.symbol(bits)?);
            if len == 63 {
                len += usize::from(bits.byte()?);
            }
            out.repeat((high << *low_bits | low) + 1, len + shortest);
            Ok(())
        })
    }
}

/// A Shannon-Fano code. The longest code words come first in numerical order, and
/// among those of equal length the one of the last symbol.
#[derive(Debug)]
struct Code {
    /// First code word of each length.
    first: [u32; 17],
    /// Symbols in the order of their code words, one list per length.
    symbols: [Vec<u8>; 17],
}

impl Code {
    fn read(bits: &mut Bits<impl BufRead>, size: usize) -> io::Result<Self> {
        let mut symbols: [Vec<u8>; 17] = Default::default();
        let mut count = 0;
        for _ in 0..=bits.take(8)? {
            let len = bits.take(4)? as usize + 1;
            for _ in 0..=bits.take(4)? {
                if count == size {
                    return Err(corrupt("a code of imploded data has too many symbols"));
                }
                symbols[len].push(count as u8);
                count += 1;
            }
        }
        if count < size {
            return Err(corrupt("a code of imploded data has too few symbols"));
        }
        let mut first = [0; 17];
        // As if all code words had 16 bits.
        let mut next = 0;
        for len in (1..=16).rev() {
            symbols[len].reverse();
            first[len] = next >> (16 - len);
            next += (symbols[len].len() as u32) << (16 - len);
        }
        if next > 1 << 16 {
            return Err(corrupt("a code of imploded data is ambiguous"));
        }
        Ok(Code { first, symbols })
    }

    fn symbol(&self, bits: &mut Bits<impl BufRead>) -> io::Result<u8> {
        let mut word = 0;
        for (&first, symbols) in self.first.iter().zip(&self.symbols).skip(1) {
            word = word << 1 | bits.take(1)?;
            let place = word.checked_sub(first);
            if let Some(symbol) = place.and_then(|place| symbols.get(place as usize)) {
                return Ok(*symbol);
            }
        }
        Err(corrupt("imploded data has an unknown code word"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example of section 5.3.8, which has 8 symbols.
    #[test]
    fn code_words_of_the_specification() {
        let stream = [0x02, 0x42, 0x01, 0x13];
        let code = Code::read(&mut Bits::new(&stream[..]), 8).unwrap();
        // As they are stored, the first bit to be read being the lowest.
        let words = [
            (0b101, 3),
            (0b001, 3),
            (0b110, 3),
            (0b010, 3),
            (0b100, 3),
            (0b11, 2),
            (0b1000, 4),
            (0b0000, 4),
        ];
        for (symbol, (word, len)) in words.into_iter().enumerate() {
            let stream = [word, 0];
            let mut bits = Bits::new(&stream[..]);
            assert_eq!(usize::from(code.symbol(&mut bits).unwrap()), symbol);
            assert_eq!(bits.count, 8 - len, "length of the word for {symbol}");
        }
    }

    #[test]
    fn impossible_codes_are_refused() {
        let read = |stream: &[u8], size| Code::read(&mut Bits::new(stream), size);
        assert!(read(&[0x00, 0x72], 9).is_err(), "too few symbols");
        assert!(read(&[0x00, 0x72], 7).is_err(), "too many symbols");
        assert!(read(&[0x00, 0x80], 9).is_err(), "nine words of one bit");
        assert!(read(&[0x01, 0x80], 9).is_err(), "cut off");
        assert!(read(&[0x00, 0x72], 8).is_ok());
    }
}
