//! LEA, a lightweight block cipher standardised in Korea (KS X 3246) and by
//! ISO/IEC 29192-2. EGG archives may be encrypted with it.
//!
//! A block consists of four little-endian 32-bit words. Every round adds,
//! rotates and exclusive-ors them with six words of its round key:
//!
//! ```text
//! (a, b, c, d)  →  ((a ^ k0) + (b ^ k1)) <<< 9
//!                  ((b ^ k2) + (c ^ k3)) >>> 5
//!                  ((c ^ k4) + (d ^ k5)) >>> 3
//!                  a
//! ```
//!
//! There are 24, 28 or 32 rounds for keys of 128, 192 or 256 bits. Only
//! encryption is implemented, which is all that counter mode needs.
//!
//! Source: Hong et al., "LEA: A 128-Bit Block Cipher for Fast Encryption on
//! Common Processors", <https://doi.org/10.1007/978-3-319-05149-9_1>.

use zeroize::Zeroizing;

use crate::winzip_aes::{BlockEncrypt, Counter};

const DELTA: [u32; 8] = [
    0xc3ef_e9db,
    0x4462_6b02,
    0x79e2_7c8a,
    0x78df_30ec,
    0x715e_a49e,
    0xc785_da0a,
    0xe04e_f22a,
    0xe5c4_0957,
];

/// How far the words of the key schedule are rotated.
const ROTATION: [u32; 6] = [1, 3, 6, 11, 13, 17];

/// Blocks processed side by side, so that the compiler can use vector
/// instructions.
const LANES: usize = 8;

/// The LEA cipher for [`crate::winzip_aes`], counting blocks the way EGG does.
/// The key has 16, 24 or 32 bytes.
pub fn lea(key: &[u8]) -> Box<dyn BlockEncrypt> {
    Box::new(Lea::new(key))
}

struct Lea {
    round_keys: Zeroizing<Vec<[u32; 6]>>,
}

impl Lea {
    fn new(key: &[u8]) -> Self {
        let mut state: Zeroizing<Vec<u32>> = Zeroizing::new(
            key.as_chunks()
                .0
                .iter()
                .map(|word| u32::from_le_bytes(*word))
                .collect(),
        );
        let words = state.len();
        let round_key = |round: usize| {
            // With 256 bits, the six words used by a round move on through the
            // eight words of the state.
            let start = if words > 6 { 6 * round } else { 0 };
            let mut fresh = [0; 6];
            for (i, fresh) in fresh.iter_mut().enumerate().take(words) {
                let word = &mut state[(start + i) % words];
                let delta = DELTA[round % words].rotate_left((round + i) as u32);
                *word = word.wrapping_add(delta).rotate_left(ROTATION[i]);
                *fresh = *word;
            }
            if words == 4 {
                let [a, b, c, d, ..] = fresh;
                fresh = [a, b, c, b, d, b];
            }
            fresh
        };
        Lea {
            round_keys: Zeroizing::new((0..16 + 2 * words).map(round_key).collect()),
        }
    }

    fn encrypt_lanes(&self, words: &mut [[u32; LANES]; 4]) {
        for k in self.round_keys.iter() {
            let [a, b, c, d] = *words;
            for i in 0..LANES {
                words[0][i] = (a[i] ^ k[0]).wrapping_add(b[i] ^ k[1]).rotate_left(9);
                words[1][i] = (b[i] ^ k[2]).wrapping_add(c[i] ^ k[3]).rotate_right(5);
                words[2][i] = (c[i] ^ k[4]).wrapping_add(d[i] ^ k[5]).rotate_right(3);
            }
            words[3] = a;
        }
    }
}

impl BlockEncrypt for Lea {
    fn encrypt_blocks(&self, blocks: &mut [[u8; 16]]) {
        for blocks in blocks.chunks_mut(LANES) {
            let mut words = [[0; LANES]; 4];
            for (lane, block) in blocks.iter().enumerate() {
                for (word, bytes) in words.iter_mut().zip(block.as_chunks().0) {
                    word[lane] = u32::from_le_bytes(*bytes);
                }
            }
            self.encrypt_lanes(&mut words);
            for (lane, block) in blocks.iter_mut().enumerate() {
                for (word, bytes) in words.iter().zip(block.as_chunks_mut().0) {
                    *bytes = word[lane].to_le_bytes();
                }
            }
        }
    }

    fn counter(&self) -> Counter {
        Counter::BigEndianFromZero
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::unhex;

    /// Key, plaintext and ciphertext from the specification of LEA.
    const OFFICIAL: [(&str, &str, &str); 3] = [
        (
            "0f1e2d3c4b5a69788796a5b4c3d2e1f0",
            "101112131415161718191a1b1c1d1e1f",
            "9fc84e3528c6c6185532c7a704648bfd",
        ),
        (
            "0f1e2d3c4b5a69788796a5b4c3d2e1f0f0e1d2c3b4a59687",
            "202122232425262728292a2b2c2d2e2f",
            "6fb95e325aad1b878cdcf5357674c6f2",
        ),
        (
            "0f1e2d3c4b5a69788796a5b4c3d2e1f0f0e1d2c3b4a5968778695a4b3c2d1e0f",
            "303132333435363738393a3b3c3d3e3f",
            "d651aff647b189c13a8900ca27f9e197",
        ),
    ];

    #[test]
    fn official_vectors() {
        for (key, plain, expected) in OFFICIAL {
            let mut block = [unhex(plain).try_into().unwrap()];
            lea(&unhex(key)).encrypt_blocks(&mut block);
            assert_eq!(block[0], *unhex(expected), "{} bit", key.len() * 4);
        }
    }

    #[test]
    fn key_schedule() {
        let rounds = |key| Lea::new(&unhex(key)).round_keys.to_vec();
        let short = rounds(OFFICIAL[0].0);
        assert_eq!(short.len(), 24);
        assert_eq!(
            short[23],
            [
                0x0bf6_adba,
                0xdf69_029d,
                0x5b72_305a,
                0xdf69_029d,
                0xcb47_c19f,
                0xdf69_029d
            ]
        );
        let long = rounds(OFFICIAL[2].0);
        assert_eq!(long.len(), 32);
        assert_eq!(
            long[31],
            [
                0x71c6_83e8,
                0x8069_dfd0,
                0x6c1a_501d,
                0x0069_9418,
                0x2621_42f0,
                0xa91a_7393
            ]
        );
    }

    #[test]
    fn blocks_do_not_influence_each_other() {
        let cipher = lea(&unhex(OFFICIAL[2].0));
        let mut together: Vec<[u8; 16]> = (0..21).map(|i| [i; 16]).collect();
        cipher.encrypt_blocks(&mut together);
        for (i, expected) in together.iter().enumerate() {
            let mut alone = [[i as u8; 16]];
            cipher.encrypt_blocks(&mut alone);
            assert_eq!(alone[0], *expected);
        }
    }
}
