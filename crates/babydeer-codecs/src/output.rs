//! The output of a dictionary coder: literal bytes, and repetitions of what has
//! been unpacked already.

use babydeer_core::{Error, Result};

/// Room behind the end of the data. Copying 16 bytes at a time is much faster than
/// copying exactly as many as needed, and may write into it.
pub(crate) const SLACK: usize = 16;

/// Unpacked data whose length is known not to exceed a limit.
pub(crate) struct Output {
    /// The limit and [`SLACK`] bytes more.
    data: Vec<u8>,
    len: usize,
}

impl Output {
    pub fn new(max_len: usize) -> Self {
        Output {
            data: vec![0; max_len + SLACK],
            len: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    /// How much still fits.
    pub fn room(&self) -> usize {
        self.data.len() - SLACK - self.len
    }

    pub fn finish(mut self) -> Vec<u8> {
        self.data.truncate(self.len);
        self.data
    }

    /// Append the first `len` bytes of `input` and return the others.
    #[inline(always)]
    pub fn literals<'a>(&mut self, input: &'a [u8], len: usize) -> Result<&'a [u8]> {
        if len > self.room() {
            return Err(too_long());
        }
        if len <= SLACK
            && let Some(block) = input.first_chunk::<SLACK>()
        {
            self.data[self.len..][..SLACK].copy_from_slice(block);
            self.len += len;
            return Ok(&input[len..]);
        }
        let (bytes, rest) = input.split_at_checked(len).ok_or_else(truncated)?;
        self.data[self.len..][..len].copy_from_slice(bytes);
        self.len += len;
        Ok(rest)
    }

    /// Append `len` bytes that begin `distance` bytes before the end.
    #[inline(always)]
    pub fn repeat(&mut self, distance: usize, len: usize) -> Result<()> {
        if distance == 0 || distance > self.len {
            return Err(too_far());
        }
        if len > self.room() {
            return Err(too_long());
        }
        let end = self.len + len;
        let mut distance = distance;
        if distance < SLACK {
            // The source and the first bytes to be written overlap. Going on from a
            // multiple of the distance gives the same result without overlap.
            let start = self.len;
            let far = distance * SLACK.div_ceil(distance);
            let near = far.min(len);
            for at in start..start + near {
                self.data[at] = self.data[at - distance];
            }
            self.len += near;
            distance = far;
        }
        while self.len < end {
            let from = self.len - distance;
            self.data.copy_within(from..from + SLACK, self.len);
            self.len += SLACK;
        }
        self.len = end;
        Ok(())
    }

    /// Append `len` bytes, but at most 8: the next one of `literals` for every bit that
    /// is set in `bitmap`, beginning with the lowest, and the byte `distance` before
    /// its place for the others. Returns the remaining literals.
    pub fn mix<'a>(
        &mut self,
        bitmap: u8,
        mut literals: &'a [u8],
        distance: usize,
        len: usize,
    ) -> Result<&'a [u8]> {
        let len = len.min(8);
        if len > self.room() {
            return Err(too_long());
        }
        for i in 0..len {
            let byte = if bitmap >> i & 1 != 0 {
                let (&first, rest) = literals.split_first().ok_or_else(truncated)?;
                literals = rest;
                first
            } else if distance == 0 || distance > self.len {
                return Err(too_far());
            } else {
                self.data[self.len - distance]
            };
            self.data[self.len] = byte;
            self.len += 1;
        }
        Ok(literals)
    }
}

pub(crate) fn truncated() -> Error {
    Error::truncated("compressed data ends too early")
}

fn too_far() -> Error {
    Error::corrupt("compressed data refers to something before its beginning")
}

fn too_long() -> Error {
    Error::corrupt("compressed data is longer than it should be")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeating_works_like_copying_byte_by_byte() {
        let start: Vec<u8> = (0..70).collect();
        for distance in 1..=70 {
            for len in 0..100 {
                let mut out = Output::new(170);
                out.literals(&start, 70).unwrap();
                out.repeat(distance, len).unwrap();
                let mut expected = start.clone();
                for _ in 0..len {
                    expected.push(expected[expected.len() - distance]);
                }
                assert_eq!(out.finish(), expected, "{len} bytes from {distance}");
            }
        }
    }

    #[test]
    fn nothing_is_written_beyond_the_limit() {
        let mut out = Output::new(20);
        assert_eq!(
            out.literals(b"0123456789abcdefgh", 10).unwrap(),
            b"abcdefgh"
        );
        out.repeat(3, 7).unwrap();
        assert_eq!((out.len(), out.room()), (17, 3));
        assert!(out.repeat(3, 4).is_err());
        assert!(out.repeat(18, 1).is_err());
        assert!(out.repeat(0, 1).is_err());
        assert!(out.literals(b"0123456789abcdefgh", 4).is_err());
        out.literals(b"xyz", 3).unwrap();
        assert_eq!(out.finish(), b"01234567897897897xyz");
    }
}
