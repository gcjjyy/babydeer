//! Shrink: Lempel-Ziv-Welch with codes that are recycled.
//!
//! Codes below 256 stand for themselves. Every other one stands for the string of an
//! earlier code plus one byte. After each code of the stream the decoder learns a new
//! one: the string before, extended by the first byte of the current string. Code 256
//! announces a command: 1 makes all following codes one bit longer (from 9 up to 13
//! bits), 2 forgets all strings that no other string is based on, so that their codes
//! can be given to new ones, beginning with the lowest.

use std::io::{self, BufRead, Read};

use super::{Bits, Unpacked, corrupt};

const CODES: usize = 1 << 13;
const COMMAND: u16 = 256;
/// Marks a code without a string.
const FREE: u16 = u16::MAX;

/// Unpacks a stream of known size.
#[derive(Debug)]
pub struct Decoder<R> {
    bits: Bits<R>,
    out: Unpacked,
    table: Table,
    code_len: u32,
    /// The code before this one and its string.
    last: Option<u16>,
    string: Vec<u8>,
}

impl<R: BufRead> Decoder<R> {
    pub fn new(source: R, size: u64) -> Self {
        Decoder {
            bits: Bits::new(source),
            out: Unpacked::new(size),
            table: Table {
                base: vec![FREE; CODES],
                byte: vec![0; CODES],
                next: COMMAND + 1,
            },
            code_len: 9,
            last: None,
            string: Vec::new(),
        }
    }
}

impl<R: BufRead> Read for Decoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let Decoder {
            bits,
            out,
            table,
            code_len,
            last,
            string,
        } = self;
        out.read(buf, |out| {
            let mut code = bits.take(*code_len)? as u16;
            while code == COMMAND {
                match bits.take(*code_len)? {
                    1 if *code_len < 13 => *code_len += 1,
                    2 => table.forget_ends(),
                    _ => return Err(corrupt("unknown command in shrunk data")),
                }
                code = bits.take(*code_len)? as u16;
            }
            if let Some(last) = *last {
                // The code may be the one that is learnt only now. Its string begins
                // like the one before.
                let is_new = code > COMMAND && table.base[usize::from(code)] == FREE;
                if is_new {
                    let first = string.first().copied().unwrap_or(0);
                    string.push(first);
                } else {
                    table.look_up(code, string)?;
                }
                table.learn(last, string.first().copied().unwrap_or(0));
            } else {
                table.look_up(code, string)?;
            }
            for &byte in string.iter() {
                out.push(byte);
            }
            *last = Some(code);
            Ok(())
        })
    }
}

#[derive(Debug)]
struct Table {
    /// The code whose string is extended.
    base: Vec<u16>,
    byte: Vec<u8>,
    /// Where to look for the next free code.
    next: u16,
}

impl Table {
    /// Write the string of `code` to `string`.
    fn look_up(&self, mut code: u16, string: &mut Vec<u8>) -> io::Result<()> {
        string.clear();
        while code > COMMAND {
            // A string can be based on a code that was forgotten and then given to that
            // same string. Such a code is never used.
            let base = self.base[usize::from(code)];
            if base == FREE || string.len() >= CODES {
                return Err(corrupt("shrunk data uses a code without meaning"));
            }
            string.push(self.byte[usize::from(code)]);
            code = base;
        }
        string.push(code as u8);
        string.reverse();
        Ok(())
    }

    fn learn(&mut self, base: u16, byte: u8) {
        while let Some(slot) = self.base.get_mut(usize::from(self.next)) {
            let code = usize::from(self.next);
            self.next += 1;
            if *slot == FREE {
                *slot = base;
                self.byte[code] = byte;
                break;
            }
        }
    }

    fn forget_ends(&mut self) {
        let mut is_base = vec![false; CODES];
        for &base in self.base.iter().filter(|&&base| base != FREE) {
            is_base[usize::from(base)] = true;
        }
        for (slot, is_base) in self.base.iter_mut().zip(is_base) {
            if !is_base {
                *slot = FREE;
            }
        }
        self.next = COMMAND + 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pack codes given with their length.
    fn stream(codes: &[(u32, u32)]) -> Vec<u8> {
        let (mut out, mut waiting, mut count) = (Vec::new(), 0u64, 0);
        for &(code, len) in codes {
            waiting |= u64::from(code) << count;
            count += len;
            while count >= 8 {
                out.push(waiting as u8);
                waiting >>= 8;
                count -= 8;
            }
        }
        out.push(waiting as u8);
        out
    }

    fn unshrink(codes: &[(u32, u32)], size: u64) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        Decoder::new(&stream(codes)[..], size).read_to_end(&mut out)?;
        Ok(out)
    }

    #[test]
    fn strings_grow_and_codes_get_longer() {
        let [a, b] = [97, 98];
        // Learnt: 257 = ab, 258 = ba, 259 = aba. The last one is used immediately.
        let codes = [
            (a, 9),
            (b, 9),
            (257, 9),
            (259, 9),
            (256, 9),
            (1, 9),
            (258, 10),
        ];
        assert_eq!(unshrink(&codes, 9).unwrap(), b"ababababa");
    }

    #[test]
    fn forgotten_codes_are_given_out_again() {
        let [a, b, c] = [97, 98, 99];
        // 257 = ab, 258 = bc, 259 = ca, 260 = abc (based on 257). Forgetting leaves
        // only 257, so that 258 becomes what follows: c + a.
        let codes = [
            (a, 9),
            (b, 9),
            (c, 9),
            (257, 9),
            (c, 9),
            (256, 9),
            (2, 9),
            (a, 9),
            (258, 9),
            (257, 9),
        ];
        assert_eq!(unshrink(&codes, 10).unwrap(), b"abcabcacaab"[..10]);
    }

    #[test]
    fn nonsense_is_an_error() {
        assert!(unshrink(&[(300, 9), (0, 9)], 5).is_err());
        assert!(unshrink(&[(97, 9), (256, 9), (3, 9), (97, 9)], 5).is_err());
        assert!(unshrink(&[(97, 9)], 5).is_err());
    }
}
