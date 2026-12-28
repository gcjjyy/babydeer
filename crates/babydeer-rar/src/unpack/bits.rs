//! Reading packed data bit by bit, the highest bit of a byte first.

use std::io::{self, Read};

use babydeer_core::{Ctx, Error, Result};

use crate::packed::Packed;

/// The next 57 or more bits at a position, aligned to the top; zeros follow the
/// end of the data.
#[inline(always)]
pub(crate) fn load(data: &[u8], position: usize) -> u64 {
    let bytes = data.get(position >> 3..).and_then(|d| d.first_chunk());
    bytes.map_or(0, |bytes| u64::from_be_bytes(*bytes)) << (position & 7)
}

/// The top `count` bits of `word`; `count` is less than 64.
#[inline(always)]
pub(crate) fn top(word: u64, count: u32) -> u64 {
    // Two shifts, because one by 64 bits is not possible.
    word >> 1 >> (63 - count)
}

/// A buffered part of the packed data and a position in it.
pub(crate) struct BitInput {
    source: Option<Packed>,
    /// Asked whenever the buffer is filled, because there can be any amount of
    /// packed data that nothing comes out of.
    ctx: Ctx,
    /// Packed data and at least [`PADDING`](Self::PADDING) more bytes, which are
    /// zero after the last byte of all.
    buffer: Vec<u8>,
    filled: usize,
    /// Number of the next bit in `buffer`.
    position: usize,
    /// Number of the first bit of the buffer in the packed data.
    base: u64,
    /// No more data will come.
    at_end: bool,
    /// Why there is no more, unless the file just ends.
    error: Option<Error>,
}

impl BitInput {
    const CAPACITY: usize = 1 << 17;
    /// Decoders may look at bits that are not there and find out later.
    const PADDING: usize = 64;
    /// No single step of a decoder needs more bytes than this.
    const STEP: usize = 32;

    pub fn new() -> Self {
        BitInput {
            source: None,
            ctx: Ctx::default(),
            buffer: Vec::new(),
            filled: 0,
            position: 0,
            base: 0,
            at_end: true,
            error: None,
        }
    }

    /// Begin with the data of another file.
    pub fn start(&mut self, source: Packed) {
        self.source = Some(source);
        self.filled = 0;
        self.position = 0;
        self.base = 0;
        self.at_end = false;
        self.error = None;
    }

    /// Read on behalf of an operation, which need not be the one that has begun
    /// with the file.
    pub fn set_ctx(&mut self, ctx: &Ctx) {
        self.ctx = ctx.clone();
    }

    pub fn source(&self) -> Option<&Packed> {
        self.source.as_ref()
    }

    /// Whether there is no data at all.
    pub fn is_empty(&mut self) -> bool {
        if self.base == 0 && self.filled == 0 && !self.at_end {
            self.refill();
        }
        self.base == 0 && self.filled == 0 && self.error.is_none()
    }

    /// Make sure that one step can be decoded. Beyond the end of the data the
    /// decoder reads zeros until [`check`](Self::check) puts an end to it.
    #[inline]
    pub fn fill(&mut self) -> Result<()> {
        if self.at_end || self.filled >= self.position / 8 + Self::STEP {
            return self.check();
        }
        self.refill();
        self.check()
    }

    #[cold]
    fn refill(&mut self) {
        let used = (self.position / 8).min(self.filled);
        self.buffer.resize(Self::CAPACITY + Self::PADDING, 0);
        self.buffer.copy_within(used..self.filled, 0);
        self.filled -= used;
        self.position -= used * 8;
        self.base += used as u64 * 8;
        while self.filled < Self::STEP && !self.at_end {
            let Some(source) = &mut self.source else {
                self.at_end = true;
                break;
            };
            let space = &mut self.buffer[self.filled..Self::CAPACITY];
            let result = match self.ctx.check_cancelled() {
                Ok(()) => source.read(space),
                Err(e) => Err(e.into()),
            };
            match result {
                Ok(0) => self.at_end = true,
                Ok(n) => self.filled += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => {
                    self.at_end = true;
                    self.error = Some(e.into());
                }
            }
        }
        self.buffer[self.filled..self.filled + Self::PADDING].fill(0);
    }

    /// Fail if the decoder has used more data than there is.
    #[inline]
    pub fn check(&self) -> Result<()> {
        if self.position <= self.filled * 8 {
            return Ok(());
        }
        Err(self.failure())
    }

    /// Why there is no more data than what has been read, unless the file just
    /// ends or nothing has gone wrong so far.
    pub fn error(&self) -> Option<&Error> {
        self.error.as_ref()
    }

    /// Why there is no more data.
    #[cold]
    fn failure(&self) -> Error {
        let truncated = || Error::truncated("the packed data of the file ends too early");
        self.error.clone().unwrap_or_else(truncated)
    }

    /// The buffer, the position in it and the first one where decoders must not
    /// begin a step. After [`fill`](Self::fill) there is room for at least one.
    #[inline]
    pub fn parts(&self) -> (&[u8], usize, usize) {
        let limit = if self.at_end {
            // One bit too far is enough to notice the end.
            self.filled * 8 + 1
        } else {
            (self.filled + 1).saturating_sub(Self::STEP) * 8
        };
        (&self.buffer, self.position, limit)
    }

    pub fn set_position(&mut self, position: usize) {
        self.position = position;
    }

    /// Whether there is at least one more byte than the one the next bit is in.
    pub fn has_byte(&mut self) -> Result<bool> {
        self.fill()?;
        Ok(self.position + 8 <= self.filled * 8)
    }

    /// Number of the next bit in the packed data of the file.
    pub fn total(&self) -> u64 {
        self.base + self.position as u64
    }

    pub fn align(&mut self) {
        self.position = self.position.next_multiple_of(8);
    }

    /// Up to 32 bits.
    pub fn bits(&mut self, count: u32) -> Result<u32> {
        let word = self.peek()?;
        self.position += count as usize;
        Ok(top(word, count) as u32)
    }

    /// The next bits without using them up.
    pub fn peek(&mut self) -> Result<u64> {
        self.fill()?;
        Ok(load(&self.buffer, self.position))
    }

    pub fn skip(&mut self, count: u32) {
        self.position += count as usize;
    }

    /// Eight bits. Unlike the other functions this one fails at once if they are
    /// not there, for decoders that do not look ahead.
    #[inline]
    pub fn byte(&mut self) -> Result<u8> {
        if self.position + 8 > self.filled * 8 {
            self.fill()?;
            if self.position + 8 > self.filled * 8 {
                return Err(self.failure());
            }
        }
        let value = top(load(&self.buffer, self.position), 8);
        self.position += 8;
        Ok(value as u8)
    }
}
