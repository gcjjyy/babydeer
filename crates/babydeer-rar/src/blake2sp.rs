//! BLAKE2sp, the parallel variant of BLAKE2s with eight lanes.
//!
//! The input is dealt out in blocks of 64 bytes to eight BLAKE2s instances
//! ("leaves"), and a ninth one (the "root") hashes their results. All leaves do
//! the same work at the same time, so the code keeps the words of the eight
//! states side by side, which compilers turn into vector instructions.
//!
//! Specification: RFC 7693 for the compression function and
//! <https://www.blake2.net/blake2.pdf>, sections 2.8 to 2.10, for tree hashing.

const LANES: usize = 8;
const BLOCK: usize = 64;
/// One block for every leaf.
const STRIPE: usize = LANES * BLOCK;

const IV: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

const SIGMA: [[usize; 16]; 10] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
    [11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4],
    [7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8],
    [9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13],
    [2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9],
    [12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11],
    [13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10],
    [6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5],
    [10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0],
];

/// The same word of all eight states.
type Lane8 = [u32; LANES];

#[inline(always)]
fn add(a: Lane8, b: Lane8) -> Lane8 {
    std::array::from_fn(|i| a[i].wrapping_add(b[i]))
}

#[inline(always)]
fn xor_rotate<const N: u32>(a: Lane8, b: Lane8) -> Lane8 {
    std::array::from_fn(|i| (a[i] ^ b[i]).rotate_right(N))
}

#[inline(always)]
fn mix(v: &mut [Lane8; 16], [a, b, c, d]: [usize; 4], x: Lane8, y: Lane8) {
    v[a] = add(add(v[a], v[b]), x);
    v[d] = xor_rotate::<16>(v[d], v[a]);
    v[c] = add(v[c], v[d]);
    v[b] = xor_rotate::<12>(v[b], v[c]);
    v[a] = add(add(v[a], v[b]), y);
    v[d] = xor_rotate::<8>(v[d], v[a]);
    v[c] = add(v[c], v[d]);
    v[b] = xor_rotate::<7>(v[b], v[c]);
}

/// What distinguishes the blocks of a stripe from each other.
#[derive(Clone, Copy)]
struct Step {
    /// Bytes hashed by the leaf so far, including this block.
    count: [u64; LANES],
    /// All ones for the last block of a leaf.
    last_block: Lane8,
    /// All ones for the last block of the last leaf.
    last_node: Lane8,
}

fn compress(state: &mut [Lane8; 8], stripe: &[u8; STRIPE], step: &Step) {
    let (words, _) = stripe.as_chunks::<4>();
    let message: [Lane8; 16] = std::array::from_fn(|word| {
        std::array::from_fn(|lane| u32::from_le_bytes(words[lane * 16 + word]))
    });
    let mut v = [[0; LANES]; 16];
    v[..8].copy_from_slice(&*state);
    for (v, iv) in v[8..].iter_mut().zip(IV) {
        *v = [iv; LANES];
    }
    for lane in 0..LANES {
        v[12][lane] ^= step.count[lane] as u32;
        v[13][lane] ^= (step.count[lane] >> 32) as u32;
        v[14][lane] ^= step.last_block[lane];
        v[15][lane] ^= step.last_node[lane];
    }
    for s in &SIGMA {
        mix(&mut v, [0, 4, 8, 12], message[s[0]], message[s[1]]);
        mix(&mut v, [1, 5, 9, 13], message[s[2]], message[s[3]]);
        mix(&mut v, [2, 6, 10, 14], message[s[4]], message[s[5]]);
        mix(&mut v, [3, 7, 11, 15], message[s[6]], message[s[7]]);
        mix(&mut v, [0, 5, 10, 15], message[s[8]], message[s[9]]);
        mix(&mut v, [1, 6, 11, 12], message[s[10]], message[s[11]]);
        mix(&mut v, [2, 7, 8, 13], message[s[12]], message[s[13]]);
        mix(&mut v, [3, 4, 9, 14], message[s[14]], message[s[15]]);
    }
    for (i, word) in state.iter_mut().enumerate() {
        *word = xor_rotate::<0>(*word, xor_rotate::<0>(v[i], v[i + 8]));
    }
}

/// Initial state; `level` is 0 for the leaves and 1 for the root.
fn initial(level: u32) -> [Lane8; 8] {
    let mut state = IV.map(|word| [word; LANES]);
    // Digest of 32 bytes, eight leaves, two levels.
    state[0] = state[0].map(|w| w ^ 0x0208_0020);
    if level == 0 {
        for (lane, word) in state[2].iter_mut().enumerate() {
            *word ^= lane as u32;
        }
    }
    state[3] = state[3].map(|w| w ^ (0x2000_0000 | level << 16));
    state
}

/// Computes the digest of data that arrives in pieces.
#[derive(Clone)]
pub(crate) struct Blake2sp {
    state: [Lane8; 8],
    /// Stripes compressed so far.
    stripes: u64,
    /// The last block of a leaf is treated differently, so up to two stripes
    /// wait here until more data arrives.
    pending: [u8; 2 * STRIPE],
    filled: usize,
}

impl Blake2sp {
    pub fn new() -> Self {
        Blake2sp {
            state: initial(0),
            stripes: 0,
            pending: [0; 2 * STRIPE],
            filled: 0,
        }
    }

    fn compress_full(&mut self, stripe: &[u8; STRIPE]) {
        self.stripes += 1;
        let step = Step {
            count: [self.stripes * BLOCK as u64; LANES],
            last_block: [0; LANES],
            last_node: [0; LANES],
        };
        compress(&mut self.state, stripe, &step);
    }

    pub fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            if self.filled == 0 {
                while data.len() > 2 * STRIPE
                    && let Some((stripe, rest)) = data.split_first_chunk()
                {
                    self.compress_full(stripe);
                    data = rest;
                }
            } else if self.filled == self.pending.len() {
                let (stripe, _) = self.pending.as_chunks::<STRIPE>();
                let stripe = stripe[0];
                self.compress_full(&stripe);
                self.pending.copy_within(STRIPE.., 0);
                self.filled = STRIPE;
            }
            let space = &mut self.pending[self.filled..];
            let n = space.len().min(data.len());
            space[..n].copy_from_slice(&data[..n]);
            self.filled += n;
            data = &data[n..];
        }
    }

    pub fn finish(mut self) -> [u8; 32] {
        self.pending[self.filled..].fill(0);
        let (stripes, _) = self.pending.as_chunks::<STRIPE>();
        for (row, stripe) in stripes.iter().enumerate() {
            let before = self.stripes * BLOCK as u64;
            let mut step = Step {
                count: [0; LANES],
                last_block: [0; LANES],
                last_node: [0; LANES],
            };
            let mut active = [false; LANES];
            for lane in 0..LANES {
                let start = row * STRIPE + lane * BLOCK;
                // A leaf without any data still hashes one empty block.
                active[lane] = start < self.filled || row == 0;
                let len = self.filled.saturating_sub(start).min(BLOCK);
                step.count[lane] = before + len as u64;
                if row == 1 || self.filled <= start + STRIPE {
                    step.last_block[lane] = !0;
                    step.last_node[lane] = if lane == LANES - 1 { !0 } else { 0 };
                }
            }
            let mut next = self.state;
            compress(&mut next, stripe, &step);
            for (word, next) in self.state.iter_mut().zip(next) {
                for lane in 0..LANES {
                    if active[lane] {
                        word[lane] = next[lane];
                    }
                }
            }
            self.stripes += 1;
        }

        let mut digests = [0; LANES * 32];
        for (i, out) in digests.as_chunks_mut().0.iter_mut().enumerate() {
            *out = self.state[i % 8][i / 8].to_le_bytes();
        }
        let mut root = initial(1);
        for (i, block) in digests.as_chunks::<BLOCK>().0.iter().enumerate() {
            let mut stripe = [0; STRIPE];
            stripe[..BLOCK].copy_from_slice(block);
            let last = if i == 3 { !0 } else { 0 };
            let step = Step {
                count: [(i as u64 + 1) * BLOCK as u64; LANES],
                last_block: [last; LANES],
                last_node: [last; LANES],
            };
            compress(&mut root, &stripe, &step);
        }
        let mut digest = [0; 32];
        for (out, word) in digest.as_chunks_mut().0.iter_mut().zip(root) {
            *out = word[0].to_le_bytes();
        }
        digest
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(digest: [u8; 32]) -> String {
        digest.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The bytes 0, 1, ..., 250, 0, 1, ...
    fn sample(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    fn digest(data: &[u8], piece: usize) -> String {
        let mut hash = Blake2sp::new();
        for piece in data.chunks(piece) {
            hash.update(piece);
        }
        hex(hash.finish())
    }

    /// Computed with the tree mode of Python's `hashlib.blake2s`.
    const KNOWN: &[(usize, &str)] = &[
        (
            0,
            "dd0e891776933f43c7d032b08a917e25741f8aa9a12c12e1cac8801500f2ca4f",
        ),
        (
            1,
            "a6b9eecc25227ad788c99d3f236debc8da408849e9a5178978727a81457f7239",
        ),
        (
            64,
            "52603b6cbfad4966cb044cb267568385cf35f21e6c45cf30aed19832cb51e9f5",
        ),
        (
            65,
            "fff24d3cc729d395daf978b0157306cb495797e6c8dca1731d2f6f81b849baae",
        ),
        (
            448,
            "084f722fc814f4e5df8e34ba6945ca9489fa8e1216201a8734162c8c61306888",
        ),
        (
            449,
            "510a16c5672f80cac72b0fdc1ab07d92180060dd27fe4670738b4e5f71a34f04",
        ),
        (
            511,
            "8e1e8ee1ffa0a01028fff3bff0ae9df2565a82e55a04e9541bb78b9c4778336f",
        ),
        (
            512,
            "8d9e357863298dd8364b7caf4234317f8a49f180d788b7abffb521925f1e1ff1",
        ),
        (
            513,
            "8a4bc3330497e681f15daf24fc496044a1c32bf0a837a210399e1ae4af7e92be",
        ),
        (
            960,
            "0f2a7b6918717a0d67777cca3eefaf29726ebc1ac389b08e070d63d01137f639",
        ),
        (
            1023,
            "0db3cb64828effe5b2aa6be5e865121f03226cca6423b8841b1019cfad09ac09",
        ),
        (
            1024,
            "48467549502e2d3f422870bfb1d09bce71a065735763bf654582cf46a5112793",
        ),
        (
            1025,
            "04e03e65b8f19a5f46288802b2a515bab73363262caa300ae75c0eb29c016e5a",
        ),
        (
            1536,
            "c1ed1465d8af86129ef0edf63297b21b8382846eb8c5dd3cd1adc1f2977bf8b4",
        ),
        (
            1537,
            "d4352a7dd38affbfec4d3f5e04b7955038f15af30d21e099899080dc5ea66c32",
        ),
        (
            5000,
            "654900a5431ad42ce22176aab694c795fd0fa188b2677f70849e6ba19dd2202d",
        ),
    ];

    #[test]
    fn known_answers() {
        for &(len, expected) in KNOWN {
            for piece in [len.max(1), 1, 63, 512, 700] {
                assert_eq!(digest(&sample(len), piece), expected, "{len} by {piece}");
            }
        }
    }
}
