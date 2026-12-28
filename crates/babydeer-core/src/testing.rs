//! Test support shared by all format crates (feature `testing`).
//!
//! * [`Conformance`] checks that a format keeps everything it promises in its
//!   [`FormatInfo`](crate::format::FormatInfo).
//! * [`mutate`] feeds damaged archives to a reader, which may fail but must not
//!   panic, hang or produce unlimited output.
//! * [`TestBox`] is a trivial container used to test the engine itself. It can
//!   store any name, including hostile ones.

mod conformance;
mod damage;
mod test_box;

pub use conformance::Conformance;
pub use damage::{damaged, exercise, mutate};
pub use test_box::TestBox;

/// A small deterministic random number generator (SplitMix64).
#[derive(Debug, Clone)]
pub struct Rng(pub u64);

impl Rng {
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Uniform in `0..bound`.
    pub fn below(&mut self, bound: usize) -> usize {
        (self.next_u64() % bound.max(1) as u64) as usize
    }

    pub fn bytes(&mut self, len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len + 8);
        while out.len() < len {
            out.extend_from_slice(&self.next_u64().to_le_bytes());
        }
        out.truncate(len);
        out
    }

    /// Text-like data that compresses to roughly a quarter.
    pub fn text(&mut self, len: usize) -> Vec<u8> {
        const WORDS: &[&str] = &[
            "archive ",
            "아기사슴 ",
            "compress ",
            "the ",
            "압축 ",
            "of ",
            "stream\n",
            "0123 ",
            "folder ",
            "파일 ",
            "and ",
            "house, ",
        ];
        let mut out = Vec::with_capacity(len + 16);
        while out.len() < len {
            out.extend_from_slice(WORDS[self.below(WORDS.len())].as_bytes());
        }
        out.truncate(len);
        out
    }
}
