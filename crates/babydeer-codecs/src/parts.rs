//! Streams that consist of independent parts, handled on several threads.

use std::{
    fmt,
    io::{self, Read},
};

use babydeer_core::{Result, parallel::OrderedPool};

/// Unpacked data that may be in memory at a time.
const BUDGET: u64 = 1 << 30;

/// How many of `threads` can work on parts of this size without taking up too much
/// memory. For each of them another part is waiting.
pub fn threads_for(part_len: u64, threads: usize) -> usize {
    let max = BUDGET / part_len.saturating_mul(2).max(1);
    threads
        .min(usize::try_from(max).unwrap_or(usize::MAX))
        .max(1)
}

/// The content of independently packed parts, one after the other.
///
/// An error concerns a single part. Reading may go on after it, with the next one.
pub struct PartReader<I, J> {
    parts: I,
    is_drained: bool,
    pool: OrderedPool<J, Vec<u8>>,
    current: Vec<u8>,
    given: usize,
}

impl<I, J> fmt::Debug for PartReader<I, J> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PartReader")
            .field("pool", &self.pool)
            .finish_non_exhaustive()
    }
}

impl<I: Iterator<Item = J>, J: Send + 'static> PartReader<I, J> {
    pub fn new(
        parts: I,
        threads: usize,
        unpack: impl Fn(J) -> Result<Vec<u8>> + Send + Sync + 'static,
    ) -> Self {
        PartReader {
            parts,
            is_drained: false,
            pool: OrderedPool::new(threads, unpack),
            current: Vec::new(),
            given: 0,
        }
    }

    /// Whatever yielded the parts.
    pub fn into_parts(self) -> I {
        self.parts
    }
}

impl<I: Iterator<Item = J>, J: Send + 'static> Read for PartReader<I, J> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.given == self.current.len() {
            if buf.is_empty() {
                return Ok(0);
            }
            while !self.is_drained && !self.pool.is_full() {
                match self.parts.next() {
                    Some(part) => self.pool.submit(part),
                    None => self.is_drained = true,
                }
            }
            match self.pool.next() {
                Some(part) => (self.current, self.given) = (part?, 0),
                None => return Ok(0),
            }
        }
        let n = buf.len().min(self.current.len() - self.given);
        buf[..n].copy_from_slice(&self.current[self.given..][..n]);
        self.given += n;
        Ok(n)
    }
}

/// Hands work to other threads and takes back the results in order.
#[derive(Debug)]
pub struct Packer<J, R> {
    pool: OrderedPool<J, R>,
}

impl<J: Send + 'static, R: Send + 'static> Packer<J, R> {
    pub fn new(threads: usize, pack: impl Fn(J) -> Result<R> + Send + Sync + 'static) -> Self {
        Packer {
            pool: OrderedPool::new(threads, pack),
        }
    }

    /// Queue another job. `take` receives the results that are ready, and waits for some
    /// if there are too many jobs already.
    pub fn push(&mut self, job: J, mut take: impl FnMut(R) -> Result<()>) -> Result<()> {
        while self.pool.is_full()
            && let Some(result) = self.pool.next()
        {
            take(result?)?;
        }
        self.pool.submit(job);
        while let Some(result) = self.pool.try_next() {
            take(result?)?;
        }
        Ok(())
    }

    /// Wait for everything that is left.
    pub fn finish(mut self, mut take: impl FnMut(R) -> Result<()>) -> Result<()> {
        while let Some(result) = self.pool.next() {
            take(result?)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use babydeer_core::Error;

    use super::*;

    #[test]
    fn a_damaged_part_does_not_affect_the_others() {
        let unpack = |n: u8| match n {
            3 => Err(Error::corrupt("broken")),
            n => Ok(vec![n; usize::from(n)]),
        };
        let mut reader = PartReader::new(0..6u8, 2, unpack);
        let mut before = Vec::new();
        assert!(reader.read_to_end(&mut before).is_err());
        assert_eq!(before, [1, 2, 2]);
        let mut behind = Vec::new();
        reader.read_to_end(&mut behind).unwrap();
        assert_eq!(behind, [4, 4, 4, 4, 5, 5, 5, 5, 5]);
    }

    #[test]
    fn large_parts_get_fewer_threads() {
        assert_eq!(threads_for(1 << 20, 8), 8);
        assert_eq!(threads_for(128 << 20, 8), 4);
        assert_eq!(threads_for(u64::MAX, 8), 1);
    }
}
