//! Per-file encryption of RAR 2.x, before RAR adopted AES.
//!
//! Format facts, including the initial permutation and four fixed words, from
//! [The Unarchiver's XADMaster] (LGPL-2.1-or-later). This is an independent
//! implementation. The test compares two archives made by RAR 2.90.
//!
//! A block consists of two pairs of little-endian words. The 32 Feistel
//! rounds use the four words of the current key eight times. The key changes
//! after each block, depending on the ciphertext. The password first defines
//! the substitution alphabet, then acts as input in the forward direction.
//!
//! [The Unarchiver's XADMaster]: https://github.com/MacPaw/XADMaster/blob/1da801bff196f70c1abab41d49580a56c9af2e8d/XADRAR20CryptHandle.m

use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use super::{BLOCK, crc};

/// The 256 values of the RAR 2.0 substitution alphabet in byte order.
#[rustfmt::skip]
const ALPHABET: [u64; 32] = [
    0xd713952349c5c0cd, 0xf91c107730dd022a, 0xe801b1e90e58db19, 0xdfc3f45a57ef9989,
    0xffc793465c42f60d, 0xd8283e1dd9e65606, 0x4718abc46571da7b, 0x5d5ba3b2ca432ceb,
    0x6bfa4bea31a77dd3, 0x53729d9020c18f24, 0x9e7cf7bb59d68d2f, 0x79e43d82d5c2aefb,
    0x616e36e57339985e, 0x69f3d437d1f53f0b, 0xa4c81f9c51b0e315, 0x4c638bbc7f11f833,
    0xcf78bdd208e22948, 0xb7cb87a5a63c6207, 0x7a269baa45acfcee, 0x27863b80ec1bf050,
    0x830355ce914f9a8e, 0x9fdcc9854a401481, 0xe0b98a67adb62b22, 0xfe52c697e7b43a0a,
    0x761a660c328416bf, 0x886fa2b32d04946c, 0xa1384e7ef2de0faf, 0x921721f1b5be4de1,
    0x002ea9ba445fed41, 0x35d0fda809126434, 0x74b8a0606d251e6a, 0x8c689605cc757054,
];

#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub(crate) struct Rar20 {
    alphabet: [u8; 256],
    words: [u32; 4],
}

impl Rar20 {
    pub fn new(password: &[u8]) -> Self {
        let mut cipher = Self {
            words: [0xd3a3_b879, 0x3f6d_12f7, 0x7515_a235, 0xa4e7_f123],
            alphabet: [0; 256],
        };
        for (dst, word) in cipher
            .alphabet
            .as_chunks_mut::<8>()
            .0
            .iter_mut()
            .zip(ALPHABET)
        {
            *dst = word.to_be_bytes();
        }
        // The byte after an odd-length password is zero. The last block
        // of the key schedule is padded with zeros as well.
        let mut padded = Zeroizing::new([0u8; 128]);
        let len = password.len().min(127);
        padded[..len].copy_from_slice(&password[..len]);
        let pairs = padded.as_chunks::<2>().0.iter().take(len.div_ceil(2));
        for shift in 0..=u8::MAX {
            for (pair, &[a, b]) in pairs.clone().enumerate() {
                let start = crc(a.wrapping_sub(shift)) as u8;
                let end = crc(b.wrapping_add(shift)) as u8;
                // Two walks around the alphabet, one advancing twice as fast.
                let offset = (pair * 2 + 1) as u8;
                for step in 0..end.wrapping_sub(start) {
                    let i = start.wrapping_add(step);
                    let j = i.wrapping_add(offset).wrapping_add(step);
                    cipher.alphabet.swap(usize::from(i), usize::from(j));
                }
            }
        }
        for block in padded
            .as_chunks::<BLOCK>()
            .0
            .iter()
            .take(len.div_ceil(BLOCK))
        {
            let encrypted = cipher.transform(*block, cipher.words);
            cipher.advance(encrypted);
        }
        cipher
    }

    fn substitute(&self, word: u32) -> u32 {
        u32::from_le_bytes(word.to_le_bytes().map(|b| self.alphabet[usize::from(b)]))
    }

    fn round(&self, target: &mut [u32; 2], [x, y]: [u32; 2], key: u32) {
        let [first, second] = target;
        *first ^= self.substitute(x.wrapping_add(y.rotate_left(11)) ^ key);
        *second ^= self.substitute((y ^ x.rotate_left(17)).wrapping_add(key));
    }

    fn whiten(&self, [a, b, c, d]: [u32; 4]) -> [u32; 4] {
        let [w, x, y, z] = self.words;
        [a ^ w, b ^ x, c ^ y, d ^ z]
    }

    fn transform(&self, block: [u8; BLOCK], order: [u32; 4]) -> [u8; BLOCK] {
        let halves = u128::from_le_bytes(block);
        let [a, b, c, d] = self.whiten(std::array::from_fn(|i| (halves >> (32 * i)) as u32));
        let mut left = [a, b];
        let mut right = [c, d];
        for _ in 0..8 {
            for &[one, two] in order.as_chunks::<2>().0 {
                self.round(&mut left, right, one);
                self.round(&mut right, left, two);
            }
        }
        let [a, b] = right;
        let [c, d] = left;
        let words = self.whiten([a, b, c, d]);
        let mut out = [0; BLOCK];
        for (dst, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(words) {
            *dst = word.to_le_bytes();
        }
        out
    }

    fn advance(&mut self, encrypted: [u8; BLOCK]) {
        // Each key word takes the CRC table values for one column.
        for row in encrypted.as_chunks::<4>().0 {
            for (key, &byte) in self.words.iter_mut().zip(row) {
                *key ^= crc(byte);
            }
        }
    }

    pub fn decrypt(&mut self, blocks: &mut [[u8; BLOCK]]) {
        for block in blocks {
            let encrypted = *block;
            let mut order = self.words;
            order.reverse();
            *block = self.transform(encrypted, order);
            self.advance(encrypted);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both archives contain the same compressed notes.txt, with two bytes
    /// of padding in the encrypted one.
    #[test]
    fn rar_290_packed_data() {
        let encrypted = include_bytes!("../../tests/fixtures/rar2-password.rar");
        let plain = include_bytes!("../../tests/fixtures/rar2.rar");
        let mut data = encrypted[61..].to_owned();
        let mut cipher = Rar20::new(b"pw");
        for chunk in data.as_chunks_mut::<BLOCK>().0.chunks_mut(3) {
            cipher.decrypt(chunk);
        }
        assert_eq!(&data[..2446], &plain[228..228 + 2446]);
    }
}
