//! Decryption.
//!
//! The cipher is Blowfish with blocks of two little-endian words, chained to the one
//! before (CBC), over all packed data of a file. A mistake in the original program has
//! become part of the format: three numbers in the first S-box are wrong.
//!
//! The key are the 160 bits of a hash of the first 50 bytes of the password. It is the
//! original SHA of 1993, without the rotation that was added in SHA-1, but with
//! little-endian words.
//!
//! Nothing in the archive tells whether a password is right.
//!
//! Ported from acefile 0.6.15 by Daniel Roethlisberger,
//! <https://github.com/droe/acefile>. The licence is in the file `ace/mod.rs` of
//! `babydeer-codecs`.

use std::{
    io::{self, Read},
    sync::Arc,
};

use babydeer_core::error::Error;
use zeroize::Zeroizing;

use super::pi::PI;

type Block = [u32; 2];

/// What the original program has instead of the digits of pi, by their place in the
/// first S-box.
const MISTAKES: [(usize, u32); 3] = [(48, 0x2da9_c55d), (51, 0x9b87_901e), (139, 0x412c_7279)];

/// The number of 64-bit blocks decrypted in one go.
const BLOCKS: usize = 1024;

/// A password, prepared for decryption.
pub(super) struct Cipher {
    keys: Zeroizing<[u32; 18]>,
    boxes: Zeroizing<Vec<[u32; 256]>>,
}

impl Cipher {
    pub fn new(password: &[u8]) -> Self {
        let (keys, boxes) = PI.split_at(18);
        let (boxes, _) = boxes.as_chunks::<256>();
        let mut cipher = Cipher {
            keys: Zeroizing::new([0; 18]),
            boxes: Zeroizing::new(boxes.to_vec()),
        };
        for (place, number) in MISTAKES {
            cipher.boxes[0][place] = number;
        }
        let secret = hash(password);
        let secret = secret.iter().cycle();
        for ((key, digits), secret) in cipher.keys.iter_mut().zip(keys).zip(secret) {
            *key = digits ^ secret;
        }
        // Everything is replaced by what the cipher makes of zeros.
        let mut block = [0; 2];
        for i in (0..18).step_by(2) {
            block = cipher.encrypt(block);
            cipher.keys[i..i + 2].copy_from_slice(&block);
        }
        for number in 0..4 {
            for i in (0..256).step_by(2) {
                block = cipher.encrypt(block);
                cipher.boxes[number][i..i + 2].copy_from_slice(&block);
            }
        }
        cipher
    }

    #[inline(always)]
    fn mix(&self, word: u32) -> u32 {
        let [a, b, c, d] = word.to_be_bytes().map(usize::from);
        let sum = self.boxes[0][a].wrapping_add(self.boxes[1][b]);
        (sum ^ self.boxes[2][c]).wrapping_add(self.boxes[3][d])
    }

    fn encrypt(&self, [mut left, mut right]: Block) -> Block {
        for key in &self.keys[..16] {
            left ^= key;
            right ^= self.mix(left);
            (left, right) = (right, left);
        }
        [right ^ self.keys[17], left ^ self.keys[16]]
    }

    fn decrypt(&self, [mut left, mut right]: Block) -> Block {
        for key in self.keys[2..].iter().rev() {
            left ^= key;
            right ^= self.mix(left);
            (left, right) = (right, left);
        }
        [right ^ self.keys[0], left ^ self.keys[1]]
    }
}

fn hash(password: &[u8]) -> Zeroizing<[u32; 5]> {
    const START: [u32; 5] = [
        0x6745_2301,
        0xefcd_ab89,
        0x98ba_dcfe,
        0x1032_5476,
        0xc3d2_e1f0,
    ];
    let password = &password[..password.len().min(50)];
    let mut message = Zeroizing::new([0u8; 60]);
    message[..password.len()].copy_from_slice(password);
    message[password.len()] = 0x80;
    let mut words = Zeroizing::new([0u32; 80]);
    for (word, bytes) in words.iter_mut().zip(message.as_chunks::<4>().0) {
        *word = u32::from_le_bytes(*bytes);
    }
    words[15] = 8 * password.len() as u32;
    for i in 16..80 {
        words[i] = words[i - 3] ^ words[i - 8] ^ words[i - 14] ^ words[i - 16];
    }
    let [mut a, mut b, mut c, mut d, mut e] = START;
    for (i, word) in words.iter().enumerate() {
        let (mixed, number) = match i / 20 {
            0 => (b & c | !b & d, 0x5a82_7999),
            1 => (b ^ c ^ d, 0x6ed9_eba1),
            2 => (b & c | b & d | c & d, 0x8f1b_bcdc),
            _ => (b ^ c ^ d, 0xca62_c1d6_u32),
        };
        let sum = [mixed, e, number, *word]
            .into_iter()
            .fold(a.rotate_left(5), u32::wrapping_add);
        (a, b, c, d, e) = (sum, a, b.rotate_left(30), c, d);
    }
    let mut result = Zeroizing::new(START);
    for (start, end) in result.iter_mut().zip([a, b, c, d, e]) {
        *start = start.wrapping_add(end);
    }
    result
}

/// Decrypts the packed data of a file.
pub(super) struct DecryptReader<R> {
    inner: R,
    cipher: Arc<Cipher>,
    /// The encrypted form of the block before.
    last: Block,
    buf: Vec<[u8; 8]>,
    /// The part of `buf` that was not handed out yet, in bytes.
    start: usize,
    end: usize,
}

impl<R: Read> DecryptReader<R> {
    pub fn new(inner: R, cipher: Arc<Cipher>) -> Self {
        DecryptReader {
            inner,
            cipher,
            last: [0; 2],
            buf: vec![[0; 8]; BLOCKS],
            start: 0,
            end: 0,
        }
    }

    fn fill(&mut self) -> io::Result<()> {
        let buf = self.buf.as_flattened_mut();
        self.start = 0;
        self.end = 0;
        // Keep going until there is a whole number of blocks.
        while self.end == 0 || !self.end.is_multiple_of(8) {
            match self.inner.read(&mut buf[self.end..]) {
                Ok(0) if self.end == 0 => return Ok(()),
                Ok(0) => {
                    let message = "the encrypted data has an incomplete block";
                    return Err(Error::truncated(message).into());
                }
                Ok(n) => self.end += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        for bytes in &mut self.buf[..self.end / 8] {
            let number = u64::from_le_bytes(*bytes);
            let encrypted = [number as u32, (number >> 32) as u32];
            let [left, right] = self.cipher.decrypt(encrypted);
            let [left, right] = [left ^ self.last[0], right ^ self.last[1]];
            self.last = encrypted;
            *bytes = (u64::from(right) << 32 | u64::from(left)).to_le_bytes();
        }
        Ok(())
    }
}

impl<R: Read> Read for DecryptReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.start == self.end {
            self.fill()?;
        }
        let ready = &self.buf.as_flattened()[self.start..self.end];
        let n = ready.len().min(buf.len());
        buf[..n].copy_from_slice(&ready[..n]);
        self.start += n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// From the tests of acefile.
    #[test]
    fn known_answers() {
        let expected = [
            3_071_200_156,
            3_325_860_325,
            4_058_316_933,
            1_308_772_094,
            896_611_998,
        ];
        assert_eq!(*hash(b"123456789"), expected);
        let cipher = Arc::new(Cipher::new(b"123456789"));
        let decrypt = |data: &[u8]| {
            let mut result = Vec::new();
            let read = DecryptReader::new(data, Arc::clone(&cipher)).read_to_end(&mut result);
            (result, read.is_ok())
        };
        let plain = b"\t_\xd0a}\x1dh\xdd>h\xe7VJ*_\xea".to_vec();
        assert_eq!(decrypt(&[b'7'; 16]), (plain, true));
        assert_eq!(decrypt(&[]), (Vec::new(), true));
        assert!(!decrypt(&[b'7'; 17]).1);
        let mixed = [[0xff; 8], [0xc7; 8]].concat();
        let plain = b"\xb7wF@5.ereE\x05\xc4\xa5\x85)\xbc".to_vec();
        assert_eq!(decrypt(&mixed), (plain, true));
    }
}
