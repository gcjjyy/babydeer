//! Bytes in, bits out: the lowest layer of a ZPAQ segment.
//!
//! With a model, every bit is arithmetic coded with the probability it predicts.
//! A 0 with the probability of "end" being almost nil precedes each byte, a 1
//! ends the segment, followed by four zero bytes. The coder never writes four
//! zeros in a row otherwise, so the end can be found without decoding.
//!
//! Without a model the data is stored in chunks, each preceded by its length as
//! a big-endian 32 bit number. A length of zero ends the segment.

use babydeer_core::{
    Error, Result,
    source::{SharedSource, SourceExt},
};

use super::{model::Predictor, vm::Budget};

/// Buffered bytes of a source with a position that can be moved freely.
#[derive(Debug)]
pub struct Input {
    source: SharedSource,
    /// Reading stops here.
    end: u64,
    buf: Vec<u8>,
    /// Position of the buffer in the source, and of the next byte in the buffer.
    start: u64,
    at: usize,
}

impl Input {
    const BUFFER: usize = 1 << 16;

    pub fn new(source: SharedSource, start: u64, len: u64) -> Self {
        let end = start.saturating_add(len).min(source.size());
        Input {
            source,
            end,
            buf: Vec::new(),
            start,
            at: 0,
        }
    }

    pub fn position(&self) -> u64 {
        self.start + self.at as u64
    }

    pub fn seek(&mut self, position: u64) {
        let offset = position.wrapping_sub(self.start);
        if position >= self.start && offset <= self.buf.len() as u64 {
            self.at = offset as usize;
        } else {
            self.buf.clear();
            self.start = position;
            self.at = 0;
        }
    }

    /// Bytes that can be had without waiting, at least one unless at the end.
    pub fn available(&mut self) -> Result<&[u8]> {
        if self.at == self.buf.len() {
            self.start = self.position();
            self.at = 0;
            let left = self.end.saturating_sub(self.start);
            let len = usize::try_from(left)
                .unwrap_or(usize::MAX)
                .min(Self::BUFFER);
            self.buf = self.source.read_up_to_at(self.start, len)?;
        }
        Ok(&self.buf[self.at..])
    }

    pub fn consume(&mut self, count: usize) {
        self.at = (self.at + count).min(self.buf.len());
    }

    /// The next byte, `None` at the end.
    pub fn next(&mut self) -> Result<Option<u8>> {
        if let Some(&byte) = self.buf.get(self.at) {
            self.at += 1;
            return Ok(Some(byte));
        }
        let byte = self.available()?.first().copied();
        self.consume(1);
        Ok(byte)
    }

    pub fn byte(&mut self) -> Result<u8> {
        self.next()?.ok_or_else(truncated)
    }

    pub fn take<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut out = [0; N];
        for byte in &mut out {
            *byte = self.byte()?;
        }
        Ok(out)
    }

    /// Text up to a zero byte.
    pub fn text(&mut self, max: usize) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        loop {
            match self.byte()? {
                0 => return Ok(out),
                _ if out.len() == max => return Err(Error::corrupt("a name is too long")),
                byte => out.push(byte),
            }
        }
    }
}

fn truncated() -> Error {
    Error::truncated("the archive ends in the middle of a block")
}

/// The bytes of a segment before they are turned back into the original data.
#[derive(Debug)]
pub enum Decoder {
    Stored {
        /// Rest of the current chunk.
        left: u32,
    },
    Modelled {
        model: Box<Predictor>,
        low: u32,
        high: u32,
        /// `None` between segments.
        code: Option<u32>,
    },
}

impl Decoder {
    pub fn new(model: Option<Predictor>) -> Self {
        match model {
            None => Decoder::Stored { left: 0 },
            Some(model) => Decoder::Modelled {
                model: Box::new(model),
                low: 1,
                high: u32::MAX,
                code: None,
            },
        }
    }

    /// Append up to `count` bytes to `out`. Returns `false` at the end of the
    /// segment, after which the next segment can be read.
    pub fn read(
        &mut self,
        input: &mut Input,
        out: &mut Vec<u8>,
        count: usize,
        budget: &mut Budget,
    ) -> Result<bool> {
        match self {
            Decoder::Stored { left } => {
                let mut wanted = count;
                while wanted > 0 {
                    if *left == 0 {
                        *left = u32::from_be_bytes(input.take()?);
                        if *left == 0 {
                            return Ok(false);
                        }
                    }
                    let bytes = input.available()?;
                    let n = bytes.len().min(wanted).min(*left as usize);
                    if n == 0 {
                        return Err(truncated());
                    }
                    out.extend_from_slice(&bytes[..n]);
                    input.consume(n);
                    *left -= n as u32;
                    wanted -= n;
                }
                Ok(true)
            }
            Decoder::Modelled {
                model,
                low,
                high,
                code,
            } => {
                let mut range = Range {
                    low: *low,
                    high: *high,
                    code: match *code {
                        Some(code) => code,
                        None => u32::from_be_bytes(input.take()?),
                    },
                };
                for _ in 0..count {
                    if range.decode(0, input)? == 1 {
                        if range.code != 0 {
                            return Err(Error::corrupt("a segment does not end properly"));
                        }
                        (*low, *high, *code) = (range.low, range.high, None);
                        return Ok(false);
                    }
                    let mut byte = 1;
                    while byte < 256 {
                        let bit = range.decode(model.predict() * 2 + 1, input)?;
                        model.update(bit, budget)?;
                        byte = byte * 2 + bit;
                    }
                    out.push(byte as u8);
                }
                (*low, *high, *code) = (range.low, range.high, Some(range.code));
                Ok(true)
            }
        }
    }
}

/// Skip a segment that is stored in chunks.
pub fn skip_stored(input: &mut Input) -> Result<()> {
    loop {
        let len = u32::from_be_bytes(input.take()?);
        if len == 0 {
            return Ok(());
        }
        let next = input.position() + u64::from(len);
        if next > input.end {
            return Err(truncated());
        }
        input.seek(next);
    }
}

/// Skip arithmetic coded data, which ends with the first four zeros in a row.
pub fn skip_modelled(input: &mut Input) -> Result<()> {
    let mut zeros = 0;
    while zeros < 4 {
        let bytes = input.available()?;
        if bytes.is_empty() {
            return Err(truncated());
        }
        let mut used = 0;
        for &byte in bytes {
            used += 1;
            zeros = if byte == 0 { zeros + 1 } else { 0 };
            if zeros == 4 {
                break;
            }
        }
        input.consume(used);
    }
    // The last bytes of the code may be zero, too.
    while input.available()?.first() == Some(&0) {
        input.consume(1);
    }
    Ok(())
}

struct Range {
    low: u32,
    high: u32,
    code: u32,
}

impl Range {
    /// Decode a bit that is 1 with probability `p` / 65536.
    #[inline]
    fn decode(&mut self, p: u32, input: &mut Input) -> Result<u32> {
        if self.code < self.low || self.code > self.high {
            return Err(Error::corrupt("the compressed data is damaged"));
        }
        let middle = split(self.low, self.high, p);
        let bit = if self.code <= middle {
            self.high = middle;
            1
        } else {
            self.low = middle + 1;
            0
        };
        while (self.high ^ self.low) < 1 << 24 {
            self.high = self.high << 8 | 255;
            // Never zero, so that the code cannot contain four zeros in a row.
            self.low = (self.low << 8).max(1);
            self.code = self.code << 8 | u32::from(input.byte()?);
        }
        Ok(bit)
    }
}

fn split(low: u32, high: u32, p: u32) -> u32 {
    low + ((u64::from(high - low) * u64::from(p)) >> 16) as u32
}

/// The counterpart of [`Decoder`].
#[derive(Debug)]
pub enum Encoder {
    Stored {
        chunk: Vec<u8>,
    },
    Modelled {
        model: Box<Predictor>,
        low: u32,
        high: u32,
    },
}

impl Encoder {
    const CHUNK: usize = 1 << 16;

    pub fn new(model: Option<Predictor>) -> Self {
        match model {
            None => Encoder::Stored { chunk: Vec::new() },
            Some(model) => Encoder::Modelled {
                model: Box::new(model),
                low: 1,
                high: u32::MAX,
            },
        }
    }

    pub fn write(&mut self, data: &[u8], out: &mut Vec<u8>, budget: &mut Budget) -> Result<()> {
        match self {
            Encoder::Stored { chunk } => {
                let mut rest = data;
                while !rest.is_empty() {
                    if chunk.len() == Self::CHUNK {
                        flush_chunk(chunk, out);
                    }
                    let (now, later) = rest.split_at(rest.len().min(Self::CHUNK - chunk.len()));
                    chunk.extend_from_slice(now);
                    rest = later;
                }
            }
            Encoder::Modelled { model, low, high } => {
                for &byte in data {
                    encode(low, high, 0, 0, out);
                    for shift in (0..8).rev() {
                        let bit = u32::from(byte) >> shift & 1;
                        encode(low, high, bit, model.predict() * 2 + 1, out);
                        model.update(bit, budget)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// End the segment.
    pub fn finish(&mut self, out: &mut Vec<u8>) {
        match self {
            Encoder::Stored { chunk } => flush_chunk(chunk, out),
            Encoder::Modelled { low, high, .. } => encode(low, high, 1, 0, out),
        }
        out.extend([0; 4]);
    }
}

fn flush_chunk(chunk: &mut Vec<u8>, out: &mut Vec<u8>) {
    if !chunk.is_empty() {
        out.extend((chunk.len() as u32).to_be_bytes());
        out.append(chunk);
    }
}

#[inline]
fn encode(low: &mut u32, high: &mut u32, bit: u32, p: u32, out: &mut Vec<u8>) {
    let middle = split(*low, *high, p);
    if bit == 1 {
        *high = middle;
    } else {
        *low = middle + 1;
    }
    while (*high ^ *low) < 1 << 24 {
        out.push((*high >> 24) as u8);
        *high = *high << 8 | 255;
        *low = (*low << 8).max(1);
    }
}
