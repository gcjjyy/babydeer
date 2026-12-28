//! Bit streams of 16-bit little-endian words whose bits are used from the highest one
//! down, as LZX and the Huffman variant of XPRESS have them.

/// Reads bits, and lets go of them again where a format switches to whole bytes.
///
/// [`refill`](Self::refill) makes sure of [`READY`](Self::READY) bits. Taking them does not
/// check anything, so callers have to keep account of how many they may still use.
#[derive(Debug, Clone)]
pub(crate) struct WordBits<'a> {
    data: &'a [u8],
    /// Where the first word begins that `count` does not include.
    pos: usize,
    /// The next bits, beginning with the highest. What follows the first `count` is
    /// either zero or already right.
    bits: u64,
    count: u32,
}

impl<'a> WordBits<'a> {
    /// How many bits there are at least after a refill.
    pub const READY: u32 = 48;

    pub fn new(data: &'a [u8]) -> Self {
        WordBits {
            data,
            pos: 0,
            bits: 0,
            count: 0,
        }
    }

    /// Behind the end of the data there are zeros, see [`is_overrun`](Self::is_overrun).
    #[inline(always)]
    pub fn refill(&mut self) {
        let next = self.data.get(self.pos..).and_then(<[u8]>::first_chunk);
        let Some(next) = next else {
            return self.refill_at_end();
        };
        // The first word has to become the highest one.
        let next = u64::from_le_bytes(*next).rotate_left(32);
        let next = next >> 16 & 0x0000_ffff_0000_ffff | (next & 0x0000_ffff_0000_ffff) << 16;
        self.bits |= next >> self.count;
        let words = (63 - self.count) / 16;
        self.count += 16 * words;
        self.pos += 2 * words as usize;
    }

    #[cold]
    fn refill_at_end(&mut self) {
        while self.count < Self::READY {
            let word = match self.data.get(self.pos..) {
                Some([low, high, ..]) => u16::from_le_bytes([*low, *high]),
                Some([low]) => (*low).into(),
                _ => 0,
            };
            self.bits |= u64::from(word) << (48 - self.count);
            self.count += 16;
            self.pos += 2;
        }
    }

    /// The next bits, left-aligned.
    #[inline(always)]
    pub fn peek(&self) -> u64 {
        self.bits
    }

    #[inline(always)]
    pub fn skip(&mut self, count: u32) {
        self.bits <<= count;
        self.count -= count;
    }

    /// The next `count` bits (at most 32) as a number.
    #[inline(always)]
    pub fn take(&mut self, count: u32) -> u32 {
        let value = self.bits >> 1 >> (63 - count);
        self.skip(count);
        value as u32
    }

    /// Continue at the next word, if this one has been begun.
    pub fn align(&mut self) {
        self.skip(self.count % 16);
    }

    /// The first byte behind the words that have been used, at least in part.
    pub fn byte_position(&self) -> usize {
        self.pos - 2 * (self.count / 16) as usize
    }

    /// Go on with the word that begins at `position`.
    pub fn seek(&mut self, position: usize) {
        *self = WordBits {
            pos: position,
            ..WordBits::new(self.data)
        };
    }

    /// Bytes from `position`, regardless of what has been read of them as words.
    pub fn bytes(&self, position: usize, len: usize) -> Option<&'a [u8]> {
        self.data.get(position..)?.get(..len)
    }

    /// Take whole bytes that the compressor has put behind the word that follows the one in
    /// use, because its decoder always holds that one, too. Only right after a
    /// [`refill`](Self::refill) and no more than 16 bits.
    pub fn take_bytes<const N: usize>(&mut self) -> Option<[u8; N]> {
        let position = self.byte_position() + 2;
        let bytes = *self.data.get(position..)?.first_chunk()?;
        let kept = self.count % 16 + 16;
        self.bits = self.bits >> (64 - kept) << (64 - kept);
        self.count = kept;
        self.pos = position + N;
        Some(bytes)
    }

    /// Whether more has been read than there is.
    pub fn is_overrun(&self) -> bool {
        self.byte_position() > self.data.len().next_multiple_of(2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The slow but obvious way.
    fn bit(data: &[u8], index: usize) -> u32 {
        let byte = (index / 8) ^ 1;
        u32::from(data.get(byte).copied().unwrap_or(0)) >> (7 - index % 8) & 1
    }

    #[test]
    fn bits_come_in_the_order_of_the_format() {
        let data: Vec<u8> = (0..41u32).map(|i| (i * 151 + 7) as u8).collect();
        for first in 0..=16 {
            let mut bits = WordBits::new(&data);
            let mut index = 0;
            let mut count = first;
            while index < 8 * data.len() + 40 {
                bits.refill();
                let expected = (0..count).fold(0, |n, _| {
                    index += 1;
                    n << 1 | bit(&data, index - 1)
                });
                assert_eq!(bits.take(count as u32), expected, "{count} bits at {index}");
                count = (count + 5) % 33;
            }
        }
    }

    #[test]
    fn whole_bytes_follow_the_word_in_use() {
        let data: Vec<u8> = (0..32).collect();
        let mut bits = WordBits::new(&data);
        assert_eq!(bits.byte_position(), 0);
        for (count, position) in [(1, 2), (15, 2), (1, 4), (16, 6), (32, 10)] {
            bits.refill();
            bits.skip(count);
            assert_eq!(bits.byte_position(), position);
        }
        bits.align();
        assert_eq!(bits.byte_position(), 10);
        assert_eq!(bits.bytes(10, 3), Some(&[10, 11, 12][..]));
        assert_eq!(bits.bytes(30, 3), None);
        bits.seek(13);
        bits.refill();
        assert_eq!(bits.take(16), 0x0e0d);
    }

    #[test]
    fn bytes_can_stand_between_the_words() {
        // The words are 0x0100, 0x0302, 0x0605, 0x0807 and 0x0b0a; 4 and 9 are bytes.
        let data: Vec<u8> = (0..16).collect();
        let mut bits = WordBits::new(&data);
        bits.refill();
        assert_eq!(bits.take(8), 0x01);
        assert_eq!(bits.take_bytes(), Some([4]));
        bits.refill();
        assert_eq!(bits.take(24), 0x00_0302);
        bits.refill();
        assert_eq!(bits.take(16), 0x0605);
        assert_eq!(bits.take_bytes(), Some([9]));
        bits.refill();
        assert_eq!(bits.take(32), 0x0807_0b0a);
        assert_eq!(bits.take_bytes::<3>(), None);
        assert_eq!(bits.take_bytes(), Some([14, 15]));
    }

    #[test]
    fn reading_too_far_is_noticed() {
        for len in 0..12 {
            let data = vec![0xff; len];
            let mut bits = WordBits::new(&data);
            for _ in 0..len.div_ceil(2) {
                bits.refill();
                bits.skip(16);
                assert!(!bits.is_overrun(), "{len} bytes");
            }
            bits.refill();
            bits.skip(1);
            assert!(bits.is_overrun(), "{len} bytes");
        }
    }
}
