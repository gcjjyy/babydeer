//! Finding repetitions.
//!
//! Positions with the same four bytes are linked to each other, the newest first.
//! Repetitions of only three bytes are not worth following such a chain, so just
//! the newest one is remembered.

use super::blocks::{MAIN_SYMBOLS, MIN_COPY};

/// Longest copy the methods can express.
pub(super) const MAX_COPY: usize = MAIN_SYMBOLS - 256 + MIN_COPY - 1;

/// An earlier occurrence of the data at some position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Match {
    pub len: usize,
    pub distance: usize,
}

/// How much effort to spend.
#[derive(Debug, Clone, Copy)]
pub(super) struct Effort {
    /// Number of earlier positions to look at.
    pub depth: u32,
    /// A repetition of this length is good enough to stop searching.
    pub nice_len: usize,
}

pub(super) struct MatchFinder {
    /// Positions are stored plus one, because zero means none.
    newest3: Vec<u32>,
    newest4: Vec<u32>,
    /// For each position in the window the one before with the same four bytes.
    /// The place of a position is given by its lowest bits.
    previous: Vec<u32>,
    max_distance: usize,
    hash_bits: u32,
}

impl MatchFinder {
    const MAX_HASH_BITS: u32 = 16;

    /// The size of the window has to be a power of two.
    pub fn new(window_size: usize) -> Self {
        debug_assert!(window_size.is_power_of_two() && window_size > MAX_COPY);
        MatchFinder {
            newest3: Vec::new(),
            newest4: Vec::new(),
            previous: vec![0; window_size],
            // The original programs never refer to the very end of the window.
            max_distance: window_size - MAX_COPY,
            hash_bits: 0,
        }
    }

    /// Forget everything and get ready for this amount of data.
    pub fn reset(&mut self, len: usize) {
        // Clearing large tables would take longer than packing a small file.
        self.hash_bits = len.max(256).ilog2().min(Self::MAX_HASH_BITS);
        for table in [&mut self.newest3, &mut self.newest4] {
            table.clear();
            table.resize(1 << self.hash_bits, 0);
        }
    }

    fn hash(&self, word: u32) -> usize {
        (word.wrapping_mul(0x9e37_79b1) >> (32 - self.hash_bits)) as usize
    }

    /// Remember a position. Returns the newest ones with the same three and four
    /// bytes, plus one.
    #[inline(always)]
    fn link(&mut self, word: u32, pos: usize) -> (u32, u32) {
        let new = pos as u32 + 1;
        let (hash3, hash4) = (self.hash(word << 8), self.hash(word));
        let newest3 = std::mem::replace(&mut self.newest3[hash3], new);
        let newest4 = std::mem::replace(&mut self.newest4[hash4], new);
        let place = pos & (self.previous.len() - 1);
        self.previous[place] = newest4;
        (newest3, newest4)
    }

    /// Remember a position without looking for its repetitions.
    #[inline]
    pub fn insert(&mut self, data: &[u8], pos: usize) {
        if let Some(word) = data[pos..].first_chunk::<4>() {
            self.link(u32::from_le_bytes(*word), pos);
        }
    }

    /// Remember a position and find repetitions longer than `min_len`. Each one
    /// passed to `found` is longer and farther away than the one before.
    #[inline(always)]
    pub fn search(
        &mut self,
        data: &[u8],
        pos: usize,
        min_len: usize,
        effort: Effort,
        mut found: impl FnMut(Match),
    ) {
        let ahead = &data[pos..];
        let Some(word) = ahead.first_chunk::<4>() else {
            return;
        };
        let word = u32::from_le_bytes(*word);
        let (newest3, mut candidate) = self.link(word, pos);
        let ahead = &ahead[..ahead.len().min(MAX_COPY)];
        let oldest = pos.saturating_sub(self.max_distance) as u32;
        let mut best = min_len.max(MIN_COPY - 1);

        if best < MIN_COPY && newest3 > oldest && newest3 != candidate {
            let start = newest3 as usize - 1;
            if data[start..].starts_with(&ahead[..MIN_COPY]) {
                best = common_len(&data[start..], ahead);
                found(Match {
                    len: best,
                    distance: pos - start,
                });
            }
        }
        for _ in 0..effort.depth {
            if candidate <= oldest || best >= ahead.len() {
                break;
            }
            let start = candidate as usize - 1;
            let behind = &data[start..];
            // A longer repetition has to continue where the best one ended.
            if behind[best] == ahead[best] && behind[..4] == ahead[..4] {
                let len = common_len(behind, ahead);
                if len > best {
                    best = len;
                    found(Match {
                        len,
                        distance: pos - start,
                    });
                    if len >= effort.nice_len {
                        break;
                    }
                }
            }
            candidate = self.previous[start & (self.previous.len() - 1)];
        }
    }
}

/// How many bytes two slices have in common at the start.
#[inline(always)]
fn common_len(a: &[u8], b: &[u8]) -> usize {
    let (a_words, _) = a.as_chunks::<8>();
    let (b_words, _) = b.as_chunks::<8>();
    let mut len = 0;
    for (x, y) in a_words.iter().zip(b_words) {
        let difference = u64::from_le_bytes(*x) ^ u64::from_le_bytes(*y);
        if difference != 0 {
            return len + (difference.trailing_zeros() / 8) as usize;
        }
        len += 8;
    }
    let rest = a[len..].iter().zip(&b[len..]);
    len + rest.take_while(|(x, y)| x == y).count()
}

#[cfg(test)]
mod tests {
    use babydeer_core::testing::Rng;

    use super::*;

    const EFFORT: Effort = Effort {
        depth: 1000,
        nice_len: MAX_COPY,
    };

    #[test]
    fn repetitions_are_the_longest_and_nearest() {
        let mut rng = Rng(7);
        // Few different bytes make many repetitions.
        let data: Vec<u8> = (0..3000).map(|_| rng.below(4) as u8).collect();
        let mut finder = MatchFinder::new(1024);
        finder.reset(data.len());
        for pos in 0..data.len() {
            let mut matches = Vec::new();
            finder.search(&data, pos, 0, EFFORT, |found| matches.push(found));
            let nearest = pos.saturating_sub(1024 - MAX_COPY)..pos;
            let expected = nearest
                .rev()
                .map(|start| Match {
                    len: common_len(&data[start..], &data[pos..][..(data.len() - pos).min(256)]),
                    distance: pos - start,
                })
                .max_by_key(|found| (found.len, std::cmp::Reverse(found.distance)))
                .filter(|found| found.len >= 4);
            let longest = matches.last().copied().filter(|found| found.len >= 4);
            assert_eq!(longest, expected, "at {pos}");
            assert!(matches.is_sorted_by(|a, b| a.len < b.len && a.distance < b.distance));
        }
    }

    #[test]
    fn long_runs_are_limited() {
        let data = [7; 1000];
        let mut finder = MatchFinder::new(8192);
        finder.reset(data.len());
        finder.insert(&data, 0);
        let mut matches = Vec::new();
        finder.search(&data, 1, 0, EFFORT, |found| matches.push(found));
        let longest = Match {
            len: MAX_COPY,
            distance: 1,
        };
        assert_eq!(matches, [longest]);
    }
}
