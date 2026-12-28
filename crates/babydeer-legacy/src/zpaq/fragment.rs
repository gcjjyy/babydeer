//! Cutting files into fragments and judging what they contain.
//!
//! A fragment ends where a hash of its last bytes happens to have a certain
//! value, on average after 64 KiB. Inserting something into a file therefore
//! changes only the fragments around that place, and all others are recognised
//! as known. The hash covers the last 32 bytes that were not predicted by the
//! byte before them, which makes it depend on more bytes in redundant data.
//!
//! The predictions also serve to estimate how well a fragment compresses and
//! whether it is text or a program.
//!
//! Ported from `Jidac::add` in zpaq.cpp by Matt Mahoney (public domain,
//! <https://mattmahoney.net/zpaq/>). Doing exactly the same makes archives as
//! small as those of zpaq, and allows zpaq to recognise known fragments when it
//! updates an archive.

const MIN: usize = 4096;
const MAX: usize = 520_192;
/// Fragments end if the hash is below this.
const BOUNDARY: u32 = 1 << 16;

/// How many fragments are remembered to compare their predictions.
const REMEMBERED: usize = 4;

/// Looks for the end of the current fragment.
#[derive(Debug, Clone)]
pub struct Scanner {
    hash: u32,
    size: usize,
    /// How many bytes were what followed the same byte the last time.
    hits: u32,
    last: u8,
    /// Byte → its last successor.
    successors: [u8; 256],
}

impl Default for Scanner {
    fn default() -> Self {
        Scanner {
            hash: 0,
            size: 0,
            hits: 0,
            last: 0,
            successors: [0; 256],
        }
    }
}

impl Scanner {
    /// Take bytes up to the end of the fragment, which is reached if fewer than
    /// all are taken or if the second result is `true`.
    pub fn scan(&mut self, data: &[u8]) -> (usize, bool) {
        for (i, &byte) in data.iter().enumerate() {
            let successor = &mut self.successors[usize::from(self.last)];
            let hit = *successor == byte;
            *successor = byte;
            self.last = byte;
            self.hits += u32::from(hit);
            let factor = if hit { 314_159_265 } else { 271_828_182 };
            self.hash = self
                .hash
                .wrapping_add(u32::from(byte) + 1)
                .wrapping_mul(factor);
            self.size += 1;
            if self.size >= MIN && (self.hash < BOUNDARY || self.size >= MAX) {
                return (i + 1, true);
            }
        }
        (data.len(), false)
    }

    pub fn size(&self) -> usize {
        self.size
    }

    fn judge(&self, previous: &[[u8; 256]; REMEMBERED]) -> Verdict {
        let size = self.size as i64;
        let next = &self.successors;
        // Bytes that follow many others say little about the redundancy.
        let mut counts = [0u32; 256];
        let mut unusual = size;
        let mut text = 0;
        let mut x86 = 0;
        for (byte, &successor) in next.iter().enumerate() {
            let count = &mut counts[usize::from(successor)];
            if *count < 255 {
                unusual -= (size * i64::from(32768 / ((*count + 1) * 204))) >> 15;
                *count += 1;
            }
            let byte = byte as u8;
            if successor == b' ' && (byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b',')) {
                text += 1;
            }
            if successor != 0 && matches!(byte, 0..=8 | 11 | 12 | 14..=31 | 240..) {
                text -= 1;
            }
            // Invalid UTF-8.
            if matches!(byte, 192..240) && matches!(successor, 1..128 | 192..) {
                text -= 1;
            }
            // The most common instruction, in front of everything.
            x86 += u32::from(successor == 139);
        }
        if size > 0 {
            unusual = unusual * unusual / size;
        }
        let unseen = i64::from(counts[0]) * size / 256;
        let same: usize = previous
            .iter()
            .map(|other| other.iter().zip(next).filter(|(a, b)| a == b).count())
            .sum();
        let same = same as i64 * size / (256 * REMEMBERED as i64);
        let hits = i64::from(self.hits).max(unusual).max(unseen).max(same);
        Verdict {
            redundancy: hits.min(size) as u32,
            text: text >= 3,
            x86: x86 >= 5,
        }
    }
}

struct Verdict {
    /// Estimate of how many bytes can be saved.
    redundancy: u32,
    text: bool,
    x86: bool,
}

/// What a block under construction contains.
#[derive(Debug, Clone, Default)]
pub struct Contents {
    pub fragments: u32,
    redundancy: u32,
    text: u32,
    x86: u32,
    previous: Remembered,
}

#[derive(Debug, Clone)]
struct Remembered([[u8; 256]; REMEMBERED]);

impl Default for Remembered {
    fn default() -> Self {
        Remembered([[0; 256]; REMEMBERED])
    }
}

impl Contents {
    /// Whether a file starting with this fragment goes better into a new block.
    /// `size` is that of the block so far, `file` that of the file.
    pub fn is_unrelated(&self, scanner: &Scanner, size: usize, file: u64, max: usize) -> bool {
        let size = size as u64;
        let max = max as u64;
        let needed = file
            .saturating_add(size + (file >> 14) + 4096)
            .saturating_add(u64::from(self.fragments) * 4);
        if needed >= max {
            return true;
        }
        if needed <= max / 4 || u64::from(self.redundancy) >= size / 128 {
            return false;
        }
        let common: usize = self
            .previous
            .0
            .iter()
            .map(|other| {
                let pairs = other.iter().zip(&scanner.successors);
                pairs.filter(|(a, b)| **a != 0 && a == b).count()
            })
            .sum();
        common <= REMEMBERED * 2
    }

    /// Whether another fragment and the list of all of them do not fit in.
    pub fn is_full(&self, scanner: &Scanner, size: usize, max: usize) -> bool {
        size + scanner.size + 80 + self.fragments as usize * 4 >= max
    }

    pub fn add(&mut self, scanner: &Scanner) {
        let verdict = scanner.judge(&self.previous.0);
        self.fragments += 1;
        self.redundancy += verdict.redundancy;
        self.text += u32::from(verdict.text) * 2;
        self.x86 += u32::from(verdict.x86) * 4;
        if scanner.size >= MIN {
            self.previous.0.rotate_left(1);
            self.previous.0[REMEMBERED - 1] = scanner.successors;
        }
    }

    /// The properties deciding about the compression of a block of `size` bytes.
    pub fn traits(&self, size: usize) -> super::method::Traits {
        super::method::Traits {
            redundancy: self.redundancy / (size as u32 / 256 + 1),
            text: self.text > self.fragments,
            x86: self.x86 > self.fragments,
        }
    }
}
