//! Unpacking whole streams.
//!
//! [`Decoder`] works through the input step by step, as any other implementation
//! does. With several threads it also looks ahead: it searches for the marks of the
//! following blocks and lets workers unpack what lies between. If the result does not
//! fit together, it throws it away and takes the usual way.

use std::{
    collections::VecDeque,
    fmt,
    io::{self, Read},
    sync::{Arc, Mutex, PoisonError},
};

use babydeer_core::{Error, Result, parallel::OrderedPool};

use super::{
    BLOCK_MAGIC, END_MAGIC, LEVEL_SIZE, MAGIC_BITS,
    block::{Block, BlockDecoder, Failure},
    combine,
};
use crate::{PADDING_LEN, is_padding};

/// How much is read at once.
const PORTION: usize = 256 << 10;

/// `BZh` and the level.
const HEADER_LEN: usize = 4;

/// Unpacks all streams of the input and verifies their checksums. If anything else
/// follows, this is the end, and [`has_rest`](Decoder::has_rest) tells about it.
pub struct Decoder<R> {
    input: Input<R>,
    /// Where to go on, in bits from the beginning of the input.
    at: u64,
    place: Place,
    /// The checksum of the blocks delivered since the beginning of the stream.
    checksum: u32,
    decoder: BlockDecoder,
    threads: usize,
    pool: Option<OrderedPool<Job, std::result::Result<Block, Failure>>>,
    /// What lies between the last block delivered and `at`.
    ahead: VecDeque<Part>,
    /// Looking ahead got stuck at `at`.
    is_stuck: bool,
    lenient: bool,
    /// Something is missing in this stream, so its checksum cannot be right.
    is_damaged: bool,
    has_rest: bool,
    current: Vec<u8>,
    given: usize,
    error: Option<Error>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// Before the first stream.
    Start,
    /// Behind a stream; there may be another one.
    Between,
    /// Before a block or the end of a stream of this level.
    Stream(usize),
    /// Behind everything.
    End,
}

/// Something found by looking ahead.
#[derive(Debug, Clone, Copy)]
enum Part {
    /// A block between two marks.
    Block { at: u64, end: u64, level: usize },
    /// The end of a stream and maybe the beginning of the next one.
    Stream { checksum: u32, end: u64 },
}

struct Job {
    data: Vec<u8>,
    skip: u32,
    level: usize,
}

impl<R> fmt::Debug for Decoder<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Decoder")
            .field("place", &self.place)
            .field("threads", &self.threads)
            .finish_non_exhaustive()
    }
}

impl<R: Read> Decoder<R> {
    /// Takes about 6 MB of memory, and as much again for every further thread.
    pub fn new(source: R, threads: usize) -> Self {
        Decoder {
            input: Input::new(source),
            at: 0,
            place: Place::Start,
            checksum: 0,
            decoder: BlockDecoder::default(),
            threads: threads.clamp(1, 64),
            pool: None,
            ahead: VecDeque::new(),
            is_stuck: false,
            lenient: false,
            is_damaged: false,
            has_rest: false,
            current: Vec::new(),
            given: 0,
            error: None,
        }
    }

    /// Report damage only once: whoever reads on after the error gets the next intact
    /// block.
    #[must_use]
    pub fn lenient(mut self, lenient: bool) -> Self {
        self.lenient = lenient;
        self
    }

    /// Whether the input goes on behind the end, and not only with a few zeros. This is
    /// known once the end has been reached.
    pub fn has_rest(&self) -> bool {
        self.has_rest
    }

    /// The content of the next block, or `None` at the end.
    fn next_block(&mut self) -> Result<Option<Vec<u8>>> {
        loop {
            if self.threads > 1 {
                self.look_ahead()?;
            }
            let Some(part) = self.ahead.pop_front() else {
                match self.step()? {
                    Some(data) => return Ok(Some(data)),
                    None if self.place == Place::End => return Ok(None),
                    None => continue,
                }
            };
            match part {
                Part::Block { at, end, level } => {
                    let block = match self.pool.as_mut().and_then(OrderedPool::next) {
                        Some(result) => result?,
                        None => return Err(Error::internal("a block got lost")),
                    };
                    match block {
                        Ok(block) if at + block.bits == end => {
                            self.checksum = combine(self.checksum, block.checksum);
                            self.input.release(end);
                            return Ok(Some(block.data));
                        }
                        // Either the block is damaged, or one of the marks belongs
                        // to its data. Look at it more closely.
                        _ => {
                            self.ahead.clear();
                            self.pool = None;
                            self.at = at;
                            self.place = Place::Stream(level);
                            // One step without help, then all is well again.
                            if let Some(data) = self.step()? {
                                return Ok(Some(data));
                            }
                        }
                    }
                }
                Part::Stream { checksum, end } => {
                    self.end_stream(checksum)?;
                    self.input.release(end);
                }
            }
        }
    }

    fn end_stream(&mut self, checksum: u32) -> Result<()> {
        let expected = std::mem::take(&mut self.checksum);
        let is_damaged = std::mem::take(&mut self.is_damaged);
        if expected != checksum && !is_damaged {
            return Err(Error::checksum("the checksum of the bzip2 data is wrong"));
        }
        Ok(())
    }

    /// Process whatever is at the current position. Returns data if it was a block.
    fn step(&mut self) -> Result<Option<Vec<u8>>> {
        self.is_stuck = false;
        match self.place {
            Place::End => Ok(None),
            Place::Start | Place::Between => {
                self.start_stream()?;
                Ok(None)
            }
            Place::Stream(level) => {
                self.input.release(self.at);
                match self.mark()? {
                    Some(END_MAGIC) => {
                        let checksum = self.input.bits(self.at + MAGIC_BITS, 32);
                        self.at = behind_end(self.at);
                        self.place = Place::Between;
                        self.end_stream(checksum as u32)?;
                        Ok(None)
                    }
                    Some(BLOCK_MAGIC) => self.block(level),
                    Some(_) => Err(self.recover(Error::corrupt("the bzip2 data is damaged"))),
                    None => Err(self.recover(Error::truncated("the bzip2 data ends too early"))),
                }
            }
        }
    }

    fn start_stream(&mut self) -> Result<()> {
        self.input.release(self.at);
        let header = self.input.fetch(self.at, HEADER_LEN)?;
        if let &[b'B', b'Z', b'h', level @ b'1'..=b'9', ..] = header {
            self.at += 8 * HEADER_LEN as u64;
            self.place = Place::Stream(usize::from(level - b'0'));
            return Ok(());
        }
        if self.place == Place::Start {
            let is_cut = header.len() < HEADER_LEN && b"BZh".starts_with(header);
            return Err(self.recover(match is_cut {
                true => Error::truncated("the bzip2 data ends too early"),
                false => Error::corrupt("this is not bzip2 data"),
            }));
        }
        self.place = Place::End;
        self.has_rest = !is_padding(self.input.fetch(self.at, PADDING_LEN)?);
        if self.has_rest && self.lenient {
            // It may be a stream with a damaged header.
            let error = self.recover(Error::corrupt("a header of the bzip2 data is damaged"));
            if self.place != Place::End {
                return Err(error);
            }
        }
        Ok(())
    }

    /// The mark at the current position with its checksum behind it, or `None` if
    /// the input ends before.
    fn mark(&mut self) -> Result<Option<u64>> {
        let is_there = self.input.has(self.at + MAGIC_BITS + 32)?;
        Ok(is_there.then(|| self.input.bits(self.at, MAGIC_BITS)))
    }

    /// Unpack the block at the current position.
    fn block(&mut self, level: usize) -> Result<Option<Vec<u8>>> {
        let at = self.at;
        let data = self.input.fetch(at, longest(level))?;
        let is_all = data.len() < longest(level);
        let error = match self.decoder.decode(data, (at % 8) as u32, level) {
            Ok(block) => {
                self.at += block.bits;
                self.checksum = combine(self.checksum, block.checksum);
                return Ok(Some(block.data));
            }
            Err(Failure::Incomplete) if is_all => Error::truncated("the bzip2 data ends too early"),
            Err(Failure::Incomplete) => Error::corrupt("a bzip2 block has no end"),
            Err(Failure::Checksum) => Error::checksum("the checksum of a bzip2 block is wrong"),
            Err(Failure::Corrupt(what)) => {
                Error::corrupt(format!("the bzip2 data is damaged: {what}"))
            }
        };
        Err(self.recover(error))
    }

    /// Find the next block for those who want to go on after the error.
    fn recover(&mut self, error: Error) -> Error {
        if !self.lenient {
            return error;
        }
        self.is_damaged = true;
        // The header of another stream may be among what is skipped.
        self.place = Place::Stream(9);
        let mut from = self.at + 1;
        loop {
            self.input.release(from);
            match self.input.find_mark(from, PORTION) {
                Ok(Search::Found(at)) => {
                    self.at = at;
                    return error;
                }
                Ok(Search::NotBefore(end)) => from = end,
                Ok(Search::Nowhere) => {
                    self.place = Place::End;
                    return error;
                }
                Err(e) => return e,
            }
        }
    }

    /// Search for the following marks and unpack what lies between.
    fn look_ahead(&mut self) -> Result<()> {
        while !self.is_stuck && !self.pool.as_ref().is_some_and(OrderedPool::is_full) {
            let Place::Stream(level) = self.place else {
                // The first header, the end, or something strange.
                self.is_stuck = true;
                break;
            };
            match self.mark()? {
                Some(BLOCK_MAGIC) => {
                    let from = self.at + MAGIC_BITS;
                    let Search::Found(end) = self.input.find_mark(from, longest(level))? else {
                        self.is_stuck = true;
                        break;
                    };
                    self.submit(self.at, end, level)?;
                    self.at = end;
                }
                Some(END_MAGIC) => {
                    let checksum = self.input.bits(self.at + MAGIC_BITS, 32) as u32;
                    let end = behind_end(self.at);
                    let header = self.input.fetch(end, HEADER_LEN)?;
                    let &[b'B', b'Z', b'h', level @ b'1'..=b'9', ..] = header else {
                        self.is_stuck = true;
                        break;
                    };
                    self.at = end + 8 * HEADER_LEN as u64;
                    self.place = Place::Stream(usize::from(level - b'0'));
                    self.ahead.push_back(Part::Stream {
                        checksum,
                        end: self.at,
                    });
                }
                _ => self.is_stuck = true,
            }
        }
        Ok(())
    }

    fn submit(&mut self, at: u64, end: u64, level: usize) -> Result<()> {
        let len = (end.div_ceil(8) - at / 8) as usize;
        let data = self.input.fetch(at, len)?.to_vec();
        let pool = self.pool.get_or_insert_with(|| {
            let idle = Arc::new(Mutex::new(Vec::<BlockDecoder>::new()));
            OrderedPool::new(self.threads, move |job: Job| {
                let idle = || idle.lock().unwrap_or_else(PoisonError::into_inner);
                let decoder = idle().pop();
                let mut decoder = decoder.unwrap_or_default();
                let result = decoder.decode(&job.data, job.skip, job.level);
                idle().push(decoder);
                Ok(result)
            })
        });
        pool.submit(Job {
            data,
            skip: (at % 8) as u32,
            level,
        });
        self.ahead.push_back(Part::Block { at, end, level });
        Ok(())
    }
}

impl<R: Read> Read for Decoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.given == self.current.len() {
            if let Some(error) = &self.error {
                return Err(error.clone().into());
            }
            match self.next_block() {
                Ok(Some(data)) => (self.current, self.given) = (data, 0),
                Ok(None) => return Ok(0),
                Err(e) if self.lenient => return Err(e.into()),
                Err(e) => self.error = Some(e),
            }
        }
        let n = buf.len().min(self.current.len() - self.given);
        buf[..n].copy_from_slice(&self.current[self.given..][..n]);
        self.given += n;
        Ok(n)
    }
}

/// More bytes than any block takes up: every symbol has at most 20 bits. The tables
/// can only be longer if they were made to annoy.
fn longest(level: usize) -> usize {
    level * LEVEL_SIZE * 20 / 8 + (64 << 10)
}

/// The next whole byte behind the end mark and the checksum.
fn behind_end(at: u64) -> u64 {
    (at + MAGIC_BITS + 32).next_multiple_of(8)
}

/// Result of searching for a mark.
enum Search {
    Found(u64),
    /// There is none before this position, but there is more input.
    NotBefore(u64),
    /// There is none.
    Nowhere,
}

/// The part of the input that is still needed. Positions are given in bits from the
/// beginning.
struct Input<R> {
    source: R,
    data: Vec<u8>,
    /// Bytes that were removed from the beginning of `data`.
    gone: u64,
    /// Bytes at the beginning of `data` that are no longer needed.
    released: usize,
    is_at_end: bool,
    marks: Marks,
}

impl<R: Read> Input<R> {
    fn new(source: R) -> Self {
        Input {
            source,
            data: Vec::new(),
            gone: 0,
            released: 0,
            is_at_end: false,
            marks: Marks::new(),
        }
    }

    fn index(&self, at: u64) -> usize {
        (at / 8 - self.gone) as usize
    }

    /// Whether the input reaches as far as `end`.
    fn has(&mut self, end: u64) -> Result<bool> {
        let needed = self.index(end + 7);
        if needed > self.data.len() {
            self.read_until(needed)?;
        }
        Ok(needed <= self.data.len())
    }

    /// The bytes from the one with bit `at` on; fewer than `len` at the end of the
    /// input.
    fn fetch(&mut self, at: u64, len: usize) -> Result<&[u8]> {
        self.has((at / 8 + len as u64) * 8)?;
        let start = self.index(at).min(self.data.len());
        let end = (start + len).min(self.data.len());
        Ok(&self.data[start..end])
    }

    /// Up to 56 bits, which have to be there.
    fn bits(&self, at: u64, count: u64) -> u64 {
        let start = self.index(at);
        let mut word = [0; 8];
        for (to, from) in word.iter_mut().zip(self.data.get(start..).unwrap_or(&[])) {
            *to = *from;
        }
        u64::from_be_bytes(word) << (at % 8) >> (64 - count)
    }

    fn read_until(&mut self, len: usize) -> Result<()> {
        // Moving the rest forward pays when it is the smaller part.
        if self.released > self.data.len() / 2 {
            self.data.drain(..self.released);
            self.gone += self.released as u64;
            let len = len - self.released;
            self.released = 0;
            return self.read_until(len);
        }
        while self.data.len() < len && !self.is_at_end {
            let wanted = (len - self.data.len()).max(PORTION) as u64;
            let limited = &mut (&mut self.source).take(wanted);
            self.is_at_end = limited.read_to_end(&mut self.data)? < wanted as usize;
        }
        Ok(())
    }

    /// Everything before `at` is no longer needed.
    fn release(&mut self, at: u64) {
        self.released = self.released.max(self.index(at).min(self.data.len()));
    }

    /// Search the first mark that begins at `from` or later, in about `len` bytes.
    fn find_mark(&mut self, from: u64, len: usize) -> Result<Search> {
        let mut from = from;
        let limit = from + 8 * len as u64;
        loop {
            // Go on in small portions, so that not more is read than necessary.
            let part = self.fetch(from, PORTION)?;
            let is_last = part.len() < PORTION;
            let part_len = part.len() as u64;
            let start = self.index(from).min(self.data.len());
            let part = &self.data[start..start + part_len as usize];
            if let Some(bit) = self.marks.find(part, (from % 8) as usize) {
                return Ok(Search::Found(from / 8 * 8 + bit as u64));
            }
            if is_last {
                return Ok(Search::Nowhere);
            }
            // A mark takes up seven bytes at most. The last six may be its start.
            from = (from / 8 + part_len - 6) * 8;
            if from >= limit {
                return Ok(Search::NotBefore(from));
            }
        }
    }
}

/// Finds the marks of blocks and of the end at any bit.
struct Marks {
    /// For every byte value, in which of the 16 cases (two marks, eight positions in
    /// the first byte) it can be the second or the third byte of a mark.
    second: [u16; 256],
    third: [u16; 256],
}

impl Marks {
    fn new() -> Self {
        let mut marks = Marks {
            second: [0; 256],
            third: [0; 256],
        };
        for case in 0..16 {
            let shifted = Self::shifted(case);
            marks.second[(shifted >> 48 & 0xff) as usize] |= 1 << case;
            marks.third[(shifted >> 40 & 0xff) as usize] |= 1 << case;
        }
        marks
    }

    /// The mark and position of a case, as the first 56 bits of eight bytes.
    fn shifted(case: usize) -> u64 {
        let magic = if case < 8 { BLOCK_MAGIC } else { END_MAGIC };
        magic << 16 >> (case % 8)
    }

    /// The first mark in `data` that begins at bit `from` (0 to 7) or later.
    fn find(&self, data: &[u8], from: usize) -> Option<usize> {
        for (i, pair) in data.get(1..)?.windows(2).enumerate() {
            let cases = self.second[usize::from(pair[0])] & self.third[usize::from(pair[1])];
            if cases == 0 {
                continue;
            }
            let mut word = [0; 8];
            for (to, from) in word.iter_mut().zip(&data[i..]) {
                *to = *from;
            }
            let word = u64::from_be_bytes(word);
            let available = (data.len() - i) * 8;
            let is_match = |case: &usize| {
                let mask = (!0 >> 16 << 16) >> (case % 8);
                cases & 1 << case != 0
                    && word & mask == Self::shifted(*case)
                    && case % 8 + MAGIC_BITS as usize <= available
                    && i * 8 + case % 8 >= from
            };
            if let Some(case) = (0..16).filter(is_match).min_by_key(|case| case % 8) {
                return Some(i * 8 + case % 8);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_are_found_at_every_bit() {
        let marks = Marks::new();
        for magic in [BLOCK_MAGIC, END_MAGIC] {
            for shift in 0..8 {
                let mut data = vec![0xff; 100];
                let bits = u128::from(magic) << (80 - shift);
                let mask = ((1u128 << 48) - 1) << (80 - shift);
                for (byte, i) in data[37..].iter_mut().zip(0..7) {
                    let (value, mask) = (bits >> (120 - 8 * i), mask >> (120 - 8 * i));
                    *byte = *byte & !(mask as u8) | value as u8;
                }
                assert_eq!(marks.find(&data, 0), Some(37 * 8 + shift));
                assert_eq!(marks.find(&data[37..], shift), Some(shift));
                assert_eq!(marks.find(&data[37..], shift + 1), None);
                let end = 37 + (shift + 48).div_ceil(8);
                assert_eq!(marks.find(&data[..end], 0), Some(37 * 8 + shift));
                assert_eq!(marks.find(&data[..end - 1], 0), None);
            }
        }
    }
}
