//! The output of a decoder, kept for as long as later data may refer to it.

/// How much is unpacked before it is handed out. Together with the history this
/// still fits into the second level cache of most processors.
const CHUNK: usize = 128 * 1024;

/// Room behind the point where a decoder has to stop, so that it need not check
/// the length of a copy: the longest copy of any method (LHARK, 514 bytes) plus
/// the bytes [`Window::copy`] writes in excess.
const MARGIN: usize = 544;

/// Bytes copied in one go.
const STEP: usize = 16;

/// A buffer that starts with the history copies may refer to, followed by new
/// data. When it is full, the newest data moves to the front as the next history.
pub(super) struct Window {
    buf: Vec<u8>,
    history: usize,
    /// End of the data.
    pos: usize,
    /// Everything before this has been handed out.
    taken: usize,
    /// Decoders stop when `pos` gets here.
    goal: usize,
    /// How many bytes lie behind the ones in `buf`.
    dropped: u64,
}

impl Window {
    /// `history` is what copies see that reach before the first byte. `size` is
    /// the total amount of data, to save memory for small files.
    pub fn new(history: Vec<u8>, size: u64) -> Self {
        let room = usize::try_from(size).map_or(CHUNK, |size| size.min(CHUNK));
        let mut buf = history;
        let history = buf.len();
        buf.resize(history + room + MARGIN, 0);
        Window {
            buf,
            history,
            pos: history,
            taken: history,
            goal: history,
            dropped: 0,
        }
    }

    /// Number of bytes unpacked so far.
    pub fn produced(&self) -> u64 {
        self.dropped + (self.pos - self.history) as u64
    }

    /// Whether the decoder has to stop.
    #[inline(always)]
    pub fn is_full(&self) -> bool {
        self.pos >= self.goal
    }

    #[inline(always)]
    pub fn push(&mut self, byte: u8) {
        self.buf[self.pos] = byte;
        self.pos += 1;
    }

    /// The byte `distance` bytes back; 1 is the most recent one.
    #[inline(always)]
    pub fn back(&self, distance: usize) -> u8 {
        self.buf[self.pos - distance]
    }

    /// Repeat `len` bytes starting `distance` bytes back, which has to lie within
    /// the history. Overlapping is fine and repeats what was just copied.
    #[inline(always)]
    pub fn copy(&mut self, distance: usize, len: usize) {
        let from = self.pos - distance;
        let end = self.pos + len;
        if distance >= STEP {
            let (mut from, mut to) = (from, self.pos);
            while to < end {
                self.buf.copy_within(from..from + STEP, to);
                from += STEP;
                to += STEP;
            }
        } else if distance == 1 {
            let byte = self.buf[from];
            self.buf[self.pos..end].fill(byte);
        } else {
            for i in 0..len {
                self.buf[self.pos + i] = self.buf[from + i];
            }
        }
        self.pos = end;
    }

    /// Move finished data to `out`.
    pub fn take(&mut self, out: &mut [u8]) -> usize {
        let ready = &self.buf[self.taken..self.pos];
        let n = ready.len().min(out.len());
        out[..n].copy_from_slice(&ready[..n]);
        self.taken += n;
        n
    }

    /// Prepare for up to `left` further bytes after everything was taken.
    pub fn make_room(&mut self, left: u64) {
        let room = self.buf.len() - MARGIN;
        if self.pos >= room {
            let start = self.pos - self.history;
            self.dropped += start as u64;
            self.buf.copy_within(start..self.pos, 0);
            self.pos = self.history;
        }
        self.taken = self.pos;
        let left = usize::try_from(left).unwrap_or(usize::MAX);
        self.goal = self.pos.saturating_add(left).min(room);
    }

    /// Forget what lies behind the last [`make_room`](Self::make_room)'s limit: a
    /// copy may go beyond the end of the file. Returns how much was unpacked.
    pub fn cut_excess(&mut self, left: u64) -> u64 {
        let new = (self.pos - self.taken) as u64;
        if new > left {
            self.pos = self.taken + left as usize;
        }
        new.min(left)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_reach_across_buffer_ends() {
        let mut window = Window::new(vec![b' '; 300], u64::MAX);
        let mut expected = vec![b' '; 300];
        let mut out = Vec::new();
        let mut part = vec![0; 50_000];
        for i in 0..4000usize {
            if window.is_full() {
                loop {
                    let n = window.take(&mut part);
                    if n == 0 {
                        break;
                    }
                    out.extend_from_slice(&part[..n]);
                }
                window.make_room(u64::MAX);
            }
            window.push(i as u8);
            expected.push(i as u8);
            let (distance, len) = (1 + i % 300, 3 + i % 512);
            window.copy(distance, len);
            for _ in 0..len {
                expected.push(expected[expected.len() - distance]);
            }
            assert_eq!(window.back(distance), expected[expected.len() - distance]);
        }
        assert_eq!(window.produced(), expected.len() as u64 - 300);
        while let n @ 1.. = window.take(&mut part) {
            out.extend_from_slice(&part[..n]);
        }
        assert!(out == expected[300..], "wrong data");
    }

    #[test]
    fn small_files_need_little_memory() {
        let window = Window::new(vec![0; 100], 10);
        assert!(window.buf.len() < 1000);
    }
}
