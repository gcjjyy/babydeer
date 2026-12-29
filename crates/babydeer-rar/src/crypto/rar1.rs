//! The byte streams used in DOS RAR.
//!
//! Format facts from the independent [RAR 1.3] and [RAR 1.5] readers of
//! XADMaster (LGPL-2.1-or-later). Verified with files made by RAR 1.402
//! and 1.55. Both start afresh at each member, without block padding.
//!
//! [RAR 1.3]: https://github.com/MacPaw/XADMaster/blob/1da801bff196f70c1abab41d49580a56c9af2e8d/XADRAR13CryptHandle.m
//! [RAR 1.5]: https://github.com/MacPaw/XADMaster/blob/1da801bff196f70c1abab41d49580a56c9af2e8d/XADRAR15CryptHandle.m

use zeroize::{Zeroize, ZeroizeOnDrop};

use super::crc;

#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub(crate) enum Rar1 {
    Additive([u8; 3]),
    Xor([u16; 4]),
}

impl Rar1 {
    pub fn early(password: &[u8]) -> Self {
        // Constant second difference, with three password checksums as seeds.
        let initial = password
            .iter()
            .fold([0u8; 3], |[sum, parity, rolling], &b| {
                [
                    sum.wrapping_add(b),
                    parity ^ b,
                    rolling.wrapping_add(b).rotate_left(1),
                ]
            });
        Self::Additive(initial)
    }

    pub fn later(password: &[u8]) -> Self {
        let start = !crc32fast::hash(password);
        let [lo, hi] = password.iter().fold([0u16; 2], |[lo, hi], &b| {
            let adjust = crc(b);
            [
                lo ^ (adjust as u16) ^ u16::from(b),
                hi.wrapping_add((adjust >> 16) as u16)
                    .wrapping_add(u16::from(b)),
            ]
        });
        Self::Xor([start as u16, (start >> 16) as u16, lo, hi])
    }

    pub fn decrypt(&mut self, data: &mut [u8]) {
        match self {
            Self::Additive([value, delta, step]) => {
                for byte in data {
                    *delta = delta.wrapping_add(*step);
                    *value = value.wrapping_add(*delta);
                    *byte = byte.wrapping_sub(*value);
                }
            }
            Self::Xor(state) => {
                for byte in data {
                    let [a, b, c, d] = *state;
                    let counter = a.wrapping_add(0x1234);
                    let adjust = crc((counter >> 1) as u8);
                    let parity = b ^ adjust as u16;
                    let sum = c.wrapping_sub((adjust >> 16) as u16);
                    let roll = d.rotate_right(2) ^ parity.rotate_right(1);
                    let mask = counter ^ sum ^ roll;
                    *state = [mask, parity, sum, roll];
                    *byte ^= (mask >> 8) as u8;
                }
            }
        }
    }
}
