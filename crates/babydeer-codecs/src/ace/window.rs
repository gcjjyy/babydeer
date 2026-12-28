//! The data unpacked last, to which copies refer.

use std::fmt;

/// How far copies can reach back. The size that archives declare for each file is
/// ignored: there are archives with copies that go up to six times as far.
const HISTORY: usize = 1 << 22;

/// How much may be added at once.
const PART: usize = 1 << 20;

/// For the longest copy (259 bytes), which may begin just before the goal, and what is
/// written in excess of it.
const MARGIN: usize = 288;

/// Behind the history there is room for as much again, before it has to be moved to the
/// front.
const MAX_LEN: usize = 2 * HISTORY + MARGIN;

/// Bytes copied in one go.
const STEP: usize = 16;

/// The data unpacked last. The files of a solid archive share it.
#[derive(Default)]
pub struct Window {
    buf: Vec<u8>,
    position: usize,
    /// How many bytes were moved out. Damaged archives state sizes that make this
    /// wrap around, which does no harm: only differences are of interest.
    dropped: u64,
}

impl fmt::Debug for Window {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Window")
            .field("total", &self.total())
            .finish_non_exhaustive()
    }
}

impl Window {
    /// What it needs for large files.
    pub const MAX_MEMORY: u64 = MAX_LEN as u64;

    pub fn new() -> Self {
        Self::default()
    }

    /// Number of all bytes so far, which may have wrapped around.
    pub(super) fn total(&self) -> u64 {
        self.dropped.wrapping_add(self.position as u64)
    }

    /// Where the next byte will be.
    #[inline(always)]
    pub(super) fn position(&self) -> usize {
        self.position
    }

    /// Make room for up to [`PART`] bytes. Returns the position.
    pub(super) fn reserve(&mut self, len: usize) -> usize {
        debug_assert!(len <= PART);
        if self.position + len + MARGIN > MAX_LEN {
            let start = self.position - HISTORY;
            self.buf.copy_within(start..self.position, 0);
            self.position = HISTORY;
            self.dropped = self.dropped.wrapping_add(start as u64);
        }
        let needed = self.position + len + MARGIN;
        if needed > self.buf.len() {
            // Small files do not need all of it.
            let len = needed.max(2 * self.buf.len()).min(MAX_LEN);
            self.buf.resize(len, 0);
        }
        self.position
    }

    /// Everything after a position.
    pub(super) fn since(&self, start: usize) -> &[u8] {
        &self.buf[start..self.position]
    }

    #[inline(always)]
    pub(super) fn push(&mut self, byte: u8) {
        self.buf[self.position] = byte;
        self.position += 1;
    }

    /// Repeat `len` bytes starting `distance` bytes back. Overlapping is fine and
    /// repeats what was just copied. Returns `false` if there is not so much.
    #[inline(always)]
    pub(super) fn copy(&mut self, distance: usize, len: usize) -> bool {
        let Some(from) = self.position.checked_sub(distance) else {
            return false;
        };
        let end = self.position + len;
        if distance >= STEP {
            let (mut from, mut to) = (from, self.position);
            while to < end {
                self.buf.copy_within(from..from + STEP, to);
                from += STEP;
                to += STEP;
            }
        } else if distance == 1 {
            let byte = self.buf[from];
            self.buf[self.position..end].fill(byte);
        } else {
            for i in 0..len {
                self.buf[self.position + i] = self.buf[from + i];
            }
        }
        self.position = end;
        true
    }

    /// Add data that was not unpacked by LZ77.
    pub(super) fn append(&mut self, data: &[u8]) {
        for part in data.chunks(PART) {
            let start = self.reserve(part.len());
            self.position += part.len();
            self.buf[start..self.position].copy_from_slice(part);
        }
    }

    /// Put zeros in place of `count` bytes that are not known.
    pub fn skip(&mut self, count: u64) {
        let kept = count.min(HISTORY as u64) as usize;
        self.dropped = self.dropped.wrapping_add(count - kept as u64);
        let zeros = vec![0; kept.min(PART)];
        let mut left = kept;
        while left > 0 {
            let len = left.min(zeros.len());
            self.append(&zeros[..len]);
            left -= len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_reach_back_as_far_as_they_may() {
        let mut window = Window::new();
        let numbers = 0..HISTORY as u32 + 1000;
        let data: Vec<u8> = numbers.map(|i| (i.wrapping_mul(i) >> 9) as u8).collect();
        let start = window.position();
        assert!(!window.copy(1, 1));
        window.append(&data);
        let mut expected = data;
        let mut end = start + expected.len();
        for i in 0..200_000 {
            if i % 100 == 0 {
                end = window.reserve(100 * 259);
            }
            let distance = 1 + (i * i * 37) % HISTORY;
            let len = 2 + i % 258;
            assert!(window.copy(distance, len));
            for _ in 0..if i < 5000 { len } else { 0 } {
                expected.push(expected[expected.len() - distance]);
            }
            if i == 4999 {
                let tail = window.since(end);
                assert!(expected.ends_with(tail) && !tail.is_empty());
            }
        }
        assert!(window.buf.len() as u64 == Window::MAX_MEMORY);
    }

    #[test]
    fn lost_data_keeps_its_place() {
        let mut window = Window::new();
        window.append(b"0123456789");
        window.skip(5);
        window.append(b"abcde");
        assert!(window.buf.len() < 1000);
        assert_eq!(window.since(0), b"0123456789\0\0\0\0\0abcde");
        window.skip(1 << 40);
        assert_eq!(window.total(), 20 + (1 << 40));
        assert!(window.copy(HISTORY, 1));

        let before = window.total();
        window.skip(u64::MAX);
        window.append(b"abc");
        window.skip(u64::MAX - 1);
        assert_eq!(window.total().wrapping_sub(before), 0);
        assert!(window.copy(HISTORY, 1));
    }
}
