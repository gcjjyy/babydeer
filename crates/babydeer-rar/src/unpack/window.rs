//! The most recent output, from which repetitions are copied.

use babydeer_core::{Error, Result};

/// Room after the end of the ring for the longest repetition.
const MARGIN: usize = 8192;

/// Copies are done in steps of this size, so they may write as many bytes too
/// many.
const STEP: usize = 16;

/// How much larger the ring is than the dictionary, so that what gets
/// overwritten is too old to be needed.
const SLACK: usize = 1024;

/// A ring of bytes.
///
/// Decoders write in one direction without caring about the end of the ring:
/// there is room for one more repetition, and what lies beyond the end is moved
/// to the beginning before the next run.
#[derive(Default)]
pub(crate) struct Window {
    buffer: Vec<u8>,
    /// Size of the ring.
    ring: usize,
    position: usize,
    /// The ring was filled at least once.
    wrapped: bool,
}

impl Window {
    /// The longest repetition a decoder may write at once.
    pub const MAX_LENGTH: usize = MARGIN - 2 * STEP;

    /// Bytes of memory needed to look back `dictionary` bytes.
    pub fn memory(dictionary: u64) -> u64 {
        dictionary.saturating_add((SLACK + MARGIN) as u64)
    }

    /// Forget everything and use as much memory as [`memory`](Self::memory)
    /// says.
    pub fn reset(&mut self, memory: usize) -> Result<()> {
        // Fresh memory costs nothing until it is used, so there is no need to
        // hold on to a much larger buffer.
        let len = self.buffer.len();
        if len < memory || len / 4 > memory.max(1 << 22) {
            self.buffer = Vec::new();
            // The program would end if there was not enough for `vec`.
            let is_enough = Vec::<u8>::new().try_reserve_exact(memory).is_ok();
            if !is_enough {
                return Err(Error::limit("not enough memory for the dictionary"));
            }
            self.buffer = vec![0; memory];
        }
        self.ring = memory.saturating_sub(MARGIN);
        self.position = 0;
        self.wrapped = false;
        Ok(())
    }

    /// The buffer and the position in it.
    #[inline(always)]
    pub fn parts(&mut self) -> (&mut [u8], usize) {
        (&mut self.buffer, self.position)
    }

    /// Size of the ring once all of it has been written.
    #[inline(always)]
    pub fn filled_ring(&self) -> Option<usize> {
        self.wrapped.then_some(self.ring)
    }

    /// Where a run has to end.
    pub fn end(&self) -> usize {
        self.ring
    }

    pub fn position(&self) -> usize {
        self.position
    }

    pub fn set_position(&mut self, position: usize) {
        self.position = position;
    }

    /// Begin a run. Data before the returned position may move, so it has to
    /// have been taken out.
    pub fn begin(&mut self) -> usize {
        // A single repetition can be longer than a small ring.
        while self.position >= self.ring.max(1) {
            self.buffer.copy_within(self.ring..self.position, 0);
            self.position -= self.ring;
            self.wrapped = true;
        }
        self.position
    }

    pub fn data(&self, start: usize, end: usize) -> &[u8] {
        self.buffer.get(start..end).unwrap_or_default()
    }

    pub fn push(&mut self, byte: u8) {
        if let Some(place) = self.buffer.get_mut(self.position) {
            *place = byte;
            self.position += 1;
        }
    }

    pub fn copy(&mut self, distance: usize, length: usize) {
        let length = length.min(Self::MAX_LENGTH);
        let ring = self.filled_ring();
        copy(&mut self.buffer, self.position, distance, length, ring);
        self.position += length;
    }

    /// Go on as if there had been nothing but zeros so far.
    pub fn forget(&mut self) {
        // What was never written counts as zero.
        self.position = 0;
        self.wrapped = false;
    }

    /// Move on as if `count` zeros had been written, so that what follows a
    /// damaged file still finds its data in the right place.
    pub fn skip(&mut self, count: u64) {
        let mut left = usize::try_from(count).unwrap_or(usize::MAX);
        if left >= self.ring {
            return self.forget();
        }
        while left > 0 {
            self.begin();
            let n = left.min(self.ring - self.position);
            self.buffer[self.position..self.position + n].fill(0);
            self.position += n;
            left -= n;
        }
    }
}

/// Repeat the `length` bytes that are `distance` bytes before `position`.
/// `ring` is its size if it has been filled. What was never written counts as
/// zero.
#[inline(always)]
pub(crate) fn copy(
    buffer: &mut [u8],
    position: usize,
    distance: usize,
    length: usize,
    ring: Option<usize>,
) {
    if distance > position || distance == 0 {
        return copy_from_end(buffer, position, distance, length, ring);
    }
    let Some(region) = buffer.get_mut(position - distance..position + length + STEP) else {
        return;
    };
    if distance >= length + STEP {
        let (source, target) = region.split_at_mut(distance);
        copy_steps(source, target, length);
    } else {
        repeat(region, distance, length);
    }
}

/// Copy at least `length` bytes in whole steps.
#[inline(always)]
fn copy_steps(source: &[u8], target: &mut [u8], length: usize) {
    let source = source.as_chunks::<STEP>().0;
    let target = target.as_chunks_mut::<STEP>().0;
    let steps = target.iter_mut().zip(source);
    for (target, source) in steps.take(length.div_ceil(STEP)) {
        *target = *source;
    }
}

/// Fill the region after the first `period` bytes with repetitions of them.
fn repeat(region: &mut [u8], period: usize, length: usize) {
    let region = &mut region[..period + length];
    if period == 1 {
        let byte = region[0];
        region.fill(byte);
        return;
    }
    let mut done = period;
    while done < region.len() {
        let n = done.min(region.len() - done);
        region.copy_within(..n, done);
        done += n;
    }
}

/// The source begins before the beginning of the buffer, that is, at the end of
/// the ring.
#[inline(never)]
fn copy_from_end(
    buffer: &mut [u8],
    position: usize,
    distance: usize,
    length: usize,
    ring: Option<usize>,
) {
    let ring = ring.filter(|&ring| (1..=ring).contains(&distance));
    if let Some(ring) = ring {
        let source = position + ring - distance;
        let gap = source - position;
        if source + length + STEP <= ring
            && gap >= length + STEP
            && let Some(region) = buffer.get_mut(position..source + length + STEP)
        {
            let (target, source) = region.split_at_mut(gap);
            copy_steps(source, target, length);
            return;
        }
    }
    for at in position..position + length {
        let from = match (at.checked_sub(distance.max(1)), ring) {
            // The beginning of the source is not in the buffer.
            (None, Some(ring)) => Some(at + ring - distance),
            (from, _) => from,
        };
        let byte = from.and_then(|from| buffer.get(from).copied());
        if let Some(target) = buffer.get_mut(at) {
            *target = byte.unwrap_or(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use babydeer_core::testing::Rng;

    use super::*;

    /// Compare with the obvious implementation, for a window that is much
    /// smaller than the output.
    #[test]
    fn copies_like_a_simple_one() {
        let mut rng = Rng(7);
        for dictionary in [1usize, 100, 5000, 40_000] {
            let mut window = Window::default();
            window
                .reset(Window::memory(dictionary as u64) as usize)
                .unwrap();
            let mut expected: Vec<u8> = Vec::new();
            for _ in 0..20_000 {
                let start = window.begin();
                match rng.below(3) {
                    0 => {
                        let byte = rng.next_u64() as u8;
                        window.push(byte);
                        expected.push(byte);
                    }
                    kind => {
                        let near = if kind == 1 { 40 } else { dictionary };
                        let distance = 1 + rng.below(near.min(dictionary));
                        let length = match rng.below(20) {
                            0 => rng.below(Window::MAX_LENGTH),
                            _ => rng.below(70),
                        };
                        window.copy(distance, length);
                        for _ in 0..length {
                            let at = expected.len().checked_sub(distance);
                            expected.push(at.map_or(0, |at| expected[at]));
                        }
                    }
                }
                let new = window.data(start, window.position());
                assert!(expected.ends_with(new), "dictionary {dictionary}");
            }
            assert!(window.filled_ring().is_some());
        }
    }

    #[test]
    fn skipping_keeps_older_data_in_place() {
        for skipped in [0u64, 10, 1500, 2023, 2024, 2025, 1 << 40] {
            let mut window = Window::default();
            window.reset(Window::memory(1000) as usize).unwrap();
            for i in 0..3000u32 {
                window.begin();
                window.push(i as u8);
            }
            window.skip(skipped);
            for distance in 1..=1000usize {
                window.begin();
                window.copy(distance, 1);
                let end = window.position();
                let byte = window.data(end - 1, end)[0];
                window.set_position(end - 1);
                let expected = match (distance as u64).checked_sub(skipped + 1) {
                    Some(back) => (2999 - back) as u8,
                    None => 0,
                };
                assert_eq!(byte, expected, "{skipped} {distance}");
            }
        }
    }
}
