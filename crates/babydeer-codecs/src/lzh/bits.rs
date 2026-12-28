//! Bit streams with the most significant bit of each byte first.

use std::io::{self, Read};

const INPUT_LEN: usize = 32 * 1024;

/// Reads bits from a byte stream.
///
/// The end of the input is followed by zero bits, because prefix codes are looked
/// up with more bits than they may turn out to have.
/// [`is_exhausted`](Self::is_exhausted) tells whether such bits were really used.
pub(crate) struct BitReader<R> {
    inner: R,
    buf: Box<[u8]>,
    /// Unread part of `buf`.
    pos: usize,
    end: usize,
    /// The next bits, left-aligned. Bits beyond `count` may already be set, but
    /// only to what will be there.
    bits: u64,
    count: u32,
    /// How many zero bits were added at the end. They are the last ones in
    /// `bits`.
    padding: u64,
    ended: bool,
}

impl<R: Read> BitReader<R> {
    pub fn new(inner: R) -> Self {
        BitReader {
            inner,
            buf: vec![0; INPUT_LEN].into_boxed_slice(),
            pos: 0,
            end: 0,
            bits: 0,
            count: 0,
            padding: 0,
            ended: false,
        }
    }

    /// Make at least 56 bits available to [`peek`](Self::peek) and
    /// [`skip`](Self::skip).
    #[inline(always)]
    pub fn refill(&mut self) -> io::Result<()> {
        if let Some(next) = self.buf[self.pos..self.end].first_chunk::<8>() {
            self.bits |= u64::from_be_bytes(*next) >> self.count;
            self.pos += ((63 - self.count) >> 3) as usize;
            self.count |= 56;
            return Ok(());
        }
        self.refill_bytewise()
    }

    #[cold]
    #[inline(never)]
    fn refill_bytewise(&mut self) -> io::Result<()> {
        while self.count < 56 {
            if self.pos == self.end && !self.ended {
                self.fill_buffer()?;
            }
            if self.pos < self.end {
                self.bits |= u64::from(self.buf[self.pos]) << (56 - self.count);
                self.pos += 1;
            } else {
                self.padding += 8;
            }
            self.count += 8;
        }
        Ok(())
    }

    fn fill_buffer(&mut self) -> io::Result<()> {
        self.pos = 0;
        self.end = 0;
        loop {
            match self.inner.read(&mut self.buf) {
                Ok(0) => self.ended = true,
                Ok(n) => self.end = n.min(self.buf.len()),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
            return Ok(());
        }
    }

    /// All available bits, left-aligned.
    #[inline(always)]
    pub fn peek(&self) -> u64 {
        self.bits
    }

    /// Consume bits that [`refill`](Self::refill) made available.
    #[inline(always)]
    pub fn skip(&mut self, count: u32) {
        self.bits <<= count;
        self.count -= count;
    }

    /// The next `count` bits as a number. Together with everything else consumed
    /// since the last [`refill`](Self::refill) not more than 56.
    #[inline(always)]
    pub fn take(&mut self, count: u32) -> u32 {
        // Two steps, because shifting by all 64 bits is not possible.
        let value = self.bits >> 1 >> (63 - count);
        self.skip(count);
        value as u32
    }

    /// Read up to 32 bits.
    pub fn bits(&mut self, count: u32) -> io::Result<u32> {
        self.refill()?;
        Ok(self.take(count))
    }

    pub fn bit(&mut self) -> io::Result<bool> {
        Ok(self.bits(1)? != 0)
    }

    /// Whether more bits were consumed than the input has.
    #[inline(always)]
    pub fn is_exhausted(&self) -> bool {
        self.excess() > 0
    }

    /// Number of whole bytes that were not consumed, up to the end of the input.
    pub fn count_unused(&mut self) -> io::Result<u64> {
        let mut unused = u64::from(self.count).saturating_sub(self.padding) / 8;
        loop {
            unused += (self.end - self.pos) as u64;
            if self.ended {
                return Ok(unused);
            }
            self.fill_buffer()?;
        }
    }

    /// How many bits were consumed beyond the end of the input.
    #[inline(always)]
    pub fn excess(&self) -> u64 {
        self.padding.saturating_sub(u64::from(self.count))
    }
}

/// A sequence of bits; unused bits of the last byte are zero.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BitString {
    pub(super) bytes: Vec<u8>,
    pub(super) len: u64,
}

impl BitString {
    /// Length in bits.
    pub fn bit_len(&self) -> u64 {
        self.len
    }
}

/// Collects bits and glues bit strings together.
#[derive(Debug, Default)]
pub struct BitWriter {
    bytes: Vec<u8>,
    /// Bits not yet in `bytes`, right-aligned; there may be older ones above.
    pending: u64,
    /// How many, at most 31 between calls.
    count: u32,
}

impl BitWriter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append the lowest `count` bits of `value`, which must not have others set.
    #[inline(always)]
    pub(super) fn put(&mut self, value: u32, count: u32) {
        debug_assert!(count == 32 || value >> count == 0);
        self.pending = self.pending << count | u64::from(value);
        self.count += count;
        if self.count >= 32 {
            self.count -= 32;
            let word = (self.pending >> self.count) as u32;
            self.bytes.extend_from_slice(&word.to_be_bytes());
        }
    }

    /// Number of bits written, without those that were already taken out.
    pub(super) fn len(&self) -> u64 {
        self.bytes.len() as u64 * 8 + u64::from(self.count)
    }

    pub fn append(&mut self, bits: &BitString) {
        let (words, _) = bits.bytes.as_chunks::<4>();
        let whole = ((bits.len / 32) as usize).min(words.len());
        if self.count == 0 {
            self.bytes.extend_from_slice(&bits.bytes[..whole * 4]);
        } else {
            for word in &words[..whole] {
                self.put(u32::from_be_bytes(*word), 32);
            }
        }
        let mut left = (bits.len % 32) as u32;
        for &byte in &bits.bytes[whole * 4..] {
            let count = left.min(8);
            self.put(u32::from(byte) >> (8 - count), count);
            left -= count;
        }
    }

    /// Move out all complete bytes.
    pub fn take_bytes(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.bytes)
    }

    /// End the sequence, padding the last byte with zero bits.
    pub fn finish(mut self) -> BitString {
        let len = self.len();
        if self.count > 0 {
            let word = ((self.pending << (32 - self.count)) as u32).to_be_bytes();
            let used = self.count.div_ceil(8) as usize;
            self.bytes.extend_from_slice(&word[..used]);
        }
        BitString {
            bytes: self.bytes,
            len,
        }
    }
}

impl From<BitString> for Vec<u8> {
    fn from(bits: BitString) -> Self {
        bits.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Numbers of growing width, together longer than the input buffer.
    fn samples() -> impl Iterator<Item = (u32, u32)> {
        (0..40_000u32).map(|i| {
            let count = i % 33;
            let value = i.wrapping_mul(0x9e37_79b9);
            let value = if count == 0 { 0 } else { value >> (32 - count) };
            (value, count)
        })
    }

    #[test]
    fn what_is_written_can_be_read() {
        let mut writer = BitWriter::new();
        for (value, count) in samples() {
            writer.put(value, count);
        }
        let bits = writer.finish();
        let total: u64 = samples().map(|(_, count)| u64::from(count)).sum();
        assert_eq!(bits.len, total);
        assert!(bits.bytes.len() > INPUT_LEN);

        let mut reader = BitReader::new(bits.bytes.as_slice());
        for (value, count) in samples() {
            assert_eq!(reader.bits(count).unwrap(), value);
        }
        let padding = bits.bytes.len() as u64 * 8 - bits.len;
        assert_eq!(reader.bits(padding as u32).unwrap(), 0);
        assert!(!reader.is_exhausted());
        assert_eq!(reader.bits(1).unwrap(), 0);
        assert!(reader.is_exhausted());
    }

    #[test]
    fn strings_are_joined_at_any_bit() {
        let mut whole = BitWriter::new();
        let mut joined = BitWriter::new();
        let mut part = BitWriter::new();
        for (i, (value, count)) in samples().take(5000).enumerate() {
            whole.put(value, count);
            part.put(value, count);
            if i % 7 == 0 {
                joined.append(&std::mem::take(&mut part).finish());
            }
        }
        joined.append(&part.finish());
        assert_eq!(joined.finish(), whole.finish());
    }
}
