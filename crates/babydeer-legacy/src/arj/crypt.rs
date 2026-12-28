//! Decryption.
//!
//! ARJ has two ciphers. Both begin anew for each member and each volume.
//!
//! * **Garbling**, the only one for a long time: each byte is combined with a byte of
//!   the password, to which a modifier from the header has been added. It protects
//!   nothing.
//! * **GOST 28147-89**, a block cipher with blocks of 64 bits, used as cipher feedback:
//!   the encrypted form of a block, encrypted again, hides the next one. The S-boxes are
//!   those of RFC 4357, section 11.2 (id-GostR3411-94-TestParamSet).
//!
//! The key of the block cipher is derived from the password: up to 32 bytes of it, or
//! only 40 bits in the variant for export, are encrypted 2048 times with themselves.
//! The start value consists of the time and the modifier in the header.

use std::io::{self, Read};

use babydeer_core::error::{Error, Result};

/// The cipher of an archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Cipher {
    Garble,
    /// GOST with the whole password, of which the first 32 bytes count, or with
    /// `long`, the first 64.
    Gost {
        long: bool,
    },
    /// GOST with a key of 40 bits.
    WeakGost,
}

impl Cipher {
    /// The kind of encryption according to the main header.
    pub fn new(number: u8) -> Result<Cipher> {
        match number {
            0 | 1 => Ok(Cipher::Garble),
            2 => Ok(Cipher::Gost { long: false }),
            3 => Ok(Cipher::Gost { long: true }),
            4 => Ok(Cipher::WeakGost),
            _ => Err(Error::unsupported_method(format!(
                "unknown encryption {number} of ARJ"
            ))),
        }
    }
}

/// Decrypts what it reads.
pub(super) struct DecryptReader<R> {
    inner: R,
    state: State,
}

enum State {
    Garble {
        /// One byte for each byte of the password.
        key: Vec<u8>,
        position: usize,
    },
    Gost(Box<Feedback>),
}

impl<R: Read> DecryptReader<R> {
    /// `time` and `modifier` come from the header of the member.
    pub fn new(inner: R, cipher: Cipher, password: &[u8], time: u32, modifier: u8) -> Self {
        let state = match cipher {
            Cipher::Garble => State::Garble {
                key: password.iter().map(|b| b.wrapping_add(modifier)).collect(),
                position: 0,
            },
            Cipher::Gost { .. } | Cipher::WeakGost => {
                // The modifier is a signed number.
                let start = [time, i32::from(modifier as i8) as u32];
                State::Gost(Box::new(Feedback::new(cipher, password, start)))
            }
        };
        DecryptReader { inner, state }
    }
}

impl<R: Read> Read for DecryptReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        let Some(data) = buf.get_mut(..n) else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        match &mut self.state {
            State::Garble { key, position } => {
                for byte in data {
                    if let Some(k) = key.get(*position) {
                        *byte ^= k;
                    }
                    *position += 1;
                    if *position >= key.len() {
                        *position = 0;
                    }
                }
            }
            State::Gost(feedback) => feedback.decrypt(data),
        }
        Ok(n)
    }
}

type Block = [u32; 2];
type Key = [u32; 8];

/// Cipher feedback, continued at any byte.
struct Feedback {
    key: Key,
    /// Hides the block at hand.
    mask: [u8; 8],
    /// Its encrypted form as far as it has been read.
    encrypted: [u8; 8],
    used: usize,
}

impl Feedback {
    fn new(cipher: Cipher, password: &[u8], start: Block) -> Self {
        const ROUNDS: usize = 2048;
        const FIRST_KEY: Key = [3, 10, 6, 12, 5, 9, 0, 7];
        let part = |range: std::ops::Range<usize>| {
            let mut bytes = [0; 32];
            let part = password.get(range.start..).unwrap_or_default();
            for (to, from) in bytes.iter_mut().zip(part) {
                *to = *from;
            }
            bytes
        };
        let mut secrets = vec![part(0..32)];
        match cipher {
            Cipher::WeakGost => {
                let mut bytes = [0u8; 32];
                for (i, byte) in password.iter().cycle().take(64).enumerate() {
                    bytes[i % 5] = bytes[i % 5].wrapping_add(byte << (i % 7));
                }
                secrets = vec![bytes];
            }
            Cipher::Gost { long: true } if password.len() > 32 => secrets.push(part(32..64)),
            _ => {}
        }
        let mut feedback = encrypt(start, &FIRST_KEY);
        let mut key = to_words(&secrets[0]);
        for secret in &secrets {
            let secret = to_words(secret);
            for _ in 0..ROUNDS {
                for block in key.as_chunks_mut::<2>().0 {
                    let mask = encrypt(feedback, &secret);
                    feedback = [block[0] ^ mask[0], block[1] ^ mask[1]];
                    *block = feedback;
                }
            }
        }
        Feedback {
            key,
            // The first mask is the start value encrypted twice.
            mask: to_bytes(encrypt(encrypt(start, &key), &key)),
            encrypted: [0; 8],
            used: 0,
        }
    }

    fn decrypt(&mut self, data: &mut [u8]) {
        for byte in data {
            if self.used == 8 {
                let [a, b] = [0, 4].map(|at| {
                    let bytes = self.encrypted[at..].first_chunk();
                    u32::from_le_bytes(*bytes.unwrap_or(&[0; 4]))
                });
                self.mask = to_bytes(encrypt([a, b], &self.key));
                self.used = 0;
            }
            self.encrypted[self.used] = *byte;
            *byte ^= self.mask[self.used];
            self.used += 1;
        }
    }
}

fn to_words(bytes: &[u8; 32]) -> Key {
    let mut words = [0; 8];
    for (word, bytes) in words.iter_mut().zip(bytes.as_chunks::<4>().0) {
        *word = u32::from_le_bytes(*bytes);
    }
    words
}

fn to_bytes([a, b]: Block) -> [u8; 8] {
    (u64::from(a) | u64::from(b) << 32).to_le_bytes()
}

/// GOST 28147-89 in its basic mode.
fn encrypt([mut a, mut b]: Block, key: &Key) -> Block {
    for _ in 0..3 {
        for pair in key.as_chunks::<2>().0 {
            b ^= substitute(a.wrapping_add(pair[0]));
            a ^= substitute(b.wrapping_add(pair[1]));
        }
    }
    for pair in key.as_chunks::<2>().0.iter().rev() {
        b ^= substitute(a.wrapping_add(pair[1]));
        a ^= substitute(b.wrapping_add(pair[0]));
    }
    [b, a]
}

/// Replace all groups of four bits and rotate by eleven bits.
fn substitute(x: u32) -> u32 {
    let [a, b, c, d] = x.to_le_bytes().map(usize::from);
    SUBSTITUTES[0][a] | SUBSTITUTES[1][b] | SUBSTITUTES[2][c] | SUBSTITUTES[3][d]
}

/// The results for each byte, already rotated.
static SUBSTITUTES: [[u32; 256]; 4] = {
    /// The box for the lowest four bits comes first.
    const BOXES: [[u8; 16]; 8] = [
        [4, 10, 9, 2, 13, 8, 0, 14, 6, 11, 1, 12, 7, 15, 5, 3],
        [14, 11, 4, 12, 6, 13, 15, 10, 2, 3, 8, 1, 0, 7, 5, 9],
        [5, 8, 1, 13, 10, 3, 4, 2, 14, 15, 12, 7, 6, 0, 9, 11],
        [7, 13, 10, 1, 0, 8, 9, 15, 14, 4, 6, 12, 11, 2, 5, 3],
        [6, 12, 7, 1, 5, 15, 13, 8, 4, 10, 9, 14, 0, 3, 11, 2],
        [4, 11, 10, 0, 7, 2, 1, 13, 3, 6, 8, 5, 9, 12, 15, 14],
        [13, 11, 4, 1, 3, 15, 5, 9, 0, 10, 14, 7, 6, 8, 2, 12],
        [1, 15, 13, 0, 5, 7, 10, 4, 9, 2, 3, 14, 6, 11, 8, 12],
    ];
    let mut tables = [[0; 256]; 4];
    let mut i = 0;
    while i < 4 {
        let mut byte = 0;
        while byte < 256 {
            let low = BOXES[2 * i][byte & 15];
            let high = BOXES[2 * i + 1][byte >> 4];
            let result = (low as u32 | (high as u32) << 4) << (8 * i);
            tables[i][byte] = result.rotate_left(11);
            byte += 1;
        }
        i += 1;
    }
    tables
};

#[cfg(test)]
mod tests {
    use super::*;

    /// Yields one, two, three ... bytes at a time.
    struct Portions<'a>(&'a [u8], usize);

    impl Read for Portions<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.1 = self.1 % 11 + 1;
            let n = self.1.min(buf.len());
            self.0.read(&mut buf[..n])
        }
    }

    #[test]
    fn decryption_does_not_depend_on_how_data_is_read() {
        // The known answer was computed with two other implementations.
        let input: Vec<u8> = (0..29u32).map(|i| (i * 37 + 11) as u8).collect();
        let expected = [
            0x39, 0xb2, 0xa0, 0x07, 0xa6, 0xc6, 0x64, 0x71, 0x2d, 0x58, 0x69, 0x69, 0xbd, 0x14,
            0x00, 0x88, 0x5e, 0x97, 0x54, 0xe7, 0x3f, 0x3f, 0x80, 0x41, 0x3c, 0xbf, 0x15, 0xa4,
            0x39,
        ];
        let password = "pässwörd".as_bytes();
        let portions = Portions(&input, 0);
        let mut reader =
            DecryptReader::new(portions, Cipher::WeakGost, password, 0x5a3c_1234, 0x9c);
        let mut output = Vec::new();
        reader.read_to_end(&mut output).unwrap();
        assert_eq!(output, expected);
    }

    #[test]
    fn garbling_repeats_the_password() {
        let input = [b'a' + 3, b'b' + 3, b'a' + 3, b'b' + 3, b'a' + 3];
        let mut output = [0xff; 5];
        DecryptReader::new(&input[..], Cipher::Garble, b"ab", 0, 3)
            .read_exact(&mut output)
            .unwrap();
        assert_eq!(output, [0; 5]);
    }
}
