//! Reading many small pieces of a file one after the other.

use babydeer_core::{
    error::Result,
    source::{SharedSource, SourceExt},
};

/// Keeps a stretch of the file in memory, so that neighbouring records need not
/// be read one by one.
#[derive(Debug)]
pub(crate) struct Peeker {
    source: SharedSource,
    start: u64,
    buf: Vec<u8>,
    /// How many bytes were read or handed out so far, as a measure of work.
    work: u64,
}

impl Peeker {
    /// Enough for the headers of several small members.
    const READ_LEN: usize = 4096;

    pub fn new(source: SharedSource) -> Self {
        Peeker {
            source,
            start: 0,
            buf: Vec::new(),
            work: 0,
        }
    }

    pub fn source(&self) -> &SharedSource {
        &self.source
    }

    /// How many bytes were read or handed out so far.
    pub fn work(&self) -> u64 {
        self.work
    }

    /// The `len` bytes at `offset`; fails if the file is shorter.
    pub fn get(&mut self, offset: u64, len: usize) -> Result<&[u8]> {
        if self.position(offset, len).is_none() {
            // Bounds are checked before anything is allocated.
            let available = usize::try_from(self.source.size().saturating_sub(offset));
            let len = len.max(Self::READ_LEN.min(available.unwrap_or(usize::MAX)));
            self.buf = self.source.read_vec_at(offset, len)?;
            self.start = offset;
            self.work += self.buf.len() as u64;
        }
        self.work += len as u64;
        let at = self.position(offset, len).unwrap_or_default();
        Ok(&self.buf[at..at + len])
    }

    fn position(&self, offset: u64, len: usize) -> Option<usize> {
        let at = usize::try_from(offset.checked_sub(self.start)?).ok()?;
        (at.checked_add(len)? <= self.buf.len()).then_some(at)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn pieces_are_the_same_as_in_the_file() {
        let data: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        let mut peeker = Peeker::new(Arc::new(data.clone()));
        for (offset, len) in [(0, 5), (4090, 20), (3, 7000), (9990, 10), (10_000, 0)] {
            let piece = peeker.get(offset as u64, len).unwrap();
            assert_eq!(piece, &data[offset..offset + len]);
        }
        assert!(peeker.get(9991, 10).is_err());
        assert!(peeker.get(u64::MAX, 1).is_err());
        assert_eq!(peeker.get(10, 2).unwrap(), &data[10..12]);
    }
}
