//! What has been unpacked already, and copying from it.

/// How much is unpacked at a time by the methods of CAB files.
pub(crate) const FRAME_LEN: usize = 32 << 10;

/// The latest unpacked data of a long stream. When there is no room for another frame, all but
/// a window is thrown away.
#[derive(Debug, Clone)]
pub(crate) struct History {
    data: Vec<u8>,
    end: usize,
    window: usize,
}

impl History {
    /// `window` is how far back matches can reach.
    pub fn new(window: usize) -> Self {
        History {
            data: Vec::new(),
            end: 0,
            window,
        }
    }

    /// How much memory it needs.
    pub fn memory(window: usize) -> u64 {
        2 * window as u64 + FRAME_LEN as u64
    }

    /// Make room for `len` more bytes, no more than a frame. Returns everything up to their
    /// end, and where they begin.
    pub fn extend(&mut self, len: usize) -> (&mut [u8], usize) {
        let window = self.window;
        if self.data.len() < self.end + len {
            if self.end >= 2 * window {
                self.data.copy_within(self.end - window..self.end, 0);
                self.end = window;
            }
            // Short streams do not need all of it.
            let most = 2 * window + FRAME_LEN;
            let wanted = (2 * self.end).max(4 * FRAME_LEN).min(most);
            self.data.resize(wanted.max(self.end + len), 0);
        }
        let start = self.end;
        self.end += len;
        (&mut self.data[..self.end], start)
    }

    /// The last `len` bytes.
    pub fn last(&self, len: usize) -> &[u8] {
        &self.data[self.end - len..self.end]
    }
}

/// How much is copied at a time.
const WIDTH: usize = 16;

/// Repeat the `len` bytes that begin `distance` before `at`, there. If there are fewer,
/// they are repeated over and over.
///
/// The caller has checked that this is possible: `distance` is neither 0 nor larger than
/// `at`, and `at + len` not larger than the length of `out`. Bytes after that may be
/// overwritten.
#[inline(always)]
pub(crate) fn repeat(out: &mut [u8], at: usize, distance: usize, len: usize) {
    if distance < WIDTH || at + len + WIDTH > out.len() {
        return repeat_carefully(out, at, distance, len);
    }
    let end = at + len;
    let mut at = at;
    while at < end {
        out.copy_within(at - distance..at - distance + WIDTH, at);
        at += WIDTH;
    }
}

/// For what overlaps, and for the end of the output.
#[inline(never)]
fn repeat_carefully(out: &mut [u8], at: usize, distance: usize, len: usize) {
    let start = at - distance;
    let mut done = 0;
    while done < len {
        // All that has been copied so far can be used as well.
        let part = (distance + done).min(len - done);
        out.copy_within(start..start + part, at + done);
        done += part;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_is_kept() {
        let mut history = History::new(3 * FRAME_LEN);
        for frame in 0..20u8 {
            let (data, start) = history.extend(FRAME_LEN - 7);
            data[start..].fill(frame);
            for before in 1..=3.min(frame) {
                let at = start - usize::from(before) * (FRAME_LEN - 7);
                assert_eq!(data[at], frame - before);
                assert_eq!(data[at + FRAME_LEN - 8], frame - before);
            }
            assert_eq!(history.last(2), [frame; 2]);
            assert!(history.data.len() as u64 <= History::memory(3 * FRAME_LEN));
        }
    }

    #[test]
    fn works_like_copying_byte_by_byte() {
        let before: Vec<u8> = (1..=40).collect();
        for distance in 1..=40 {
            for len in 0..60 {
                for behind in [0, 1, 40] {
                    let mut expected = before.clone();
                    for _ in 0..len {
                        expected.push(expected[expected.len() - distance]);
                    }
                    let mut out = before.clone();
                    out.resize(40 + len + behind, 0);
                    repeat(&mut out, 40, distance, len);
                    out.truncate(40 + len);
                    assert_eq!(
                        out, expected,
                        "{len} bytes from {distance}, {behind} behind"
                    );
                }
            }
        }
    }
}
