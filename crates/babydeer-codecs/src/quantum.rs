//! Quantum, a method of CAB files from the nineties.
//!
//! Source: the description by Matthew Russotto
//! (<http://www.russotto.net/quantumcomp.html>), corrected where real files differ.
//!
//! Everything is written with arithmetic coding, as numbers from adaptive models, except for the
//! low bits of distances and lengths, which stand between them as they are. Bits are read from
//! bytes, the highest one first. After each *frame* of 32 KiB of output, the arithmetic
//! decoder starts again with new data; models and window stay.
//!
//! The first number of every item, the selector, says what it is:
//!
//! | Selector | Item |
//! |---|---|
//! | 0 to 3 | a byte whose upper two bits are the selector; the others follow |
//! | 4 | a match of 3 bytes: slot of the distance (up to 24), more bits |
//! | 5 | a match of 4 bytes: slot of the distance (up to 36), more bits |
//! | 6 | a match of 5 or more bytes: slot of the length (27), more bits, slot of the distance (up to 42), more bits |
//!
//! There are twice as many slots for distances as the window has bits, if that is less.
//!
//! A model has the frequencies of its symbols, which begin with 1 and grow by 8 whenever the
//! symbol is used. When their sum exceeds 3800, they are halved. At the fourth time, and then at
//! every 50th, the symbols are also sorted by their frequencies. The way of sorting is
//! part of the format, because it decides about the order of equally frequent symbols.

use babydeer_core::{Error, Result};

use crate::history::{FRAME_LEN, History, repeat};

const MAX_WINDOW_BITS: u32 = 21;
const MAX_SYMBOLS: usize = 64;

/// How much a symbol gains when it is used, and when the sum has become too large.
const GAIN: u16 = 8;
const MAX_SUM: u16 = 3800;

fn damaged() -> Error {
    Error::corrupt("the Quantum data is damaged")
}

#[derive(Debug, Clone)]
struct Model {
    len: usize,
    symbols: [u8; MAX_SYMBOLS],
    /// The frequencies of the symbol at the same place and all that follow, added up.
    sums: [u16; MAX_SYMBOLS + 1],
    /// How many times until the symbols are sorted.
    until_sorting: u32,
}

impl Model {
    fn new(first: u8, len: usize) -> Self {
        let mut model = Model {
            len,
            symbols: [0; MAX_SYMBOLS],
            sums: [0; MAX_SYMBOLS + 1],
            until_sorting: 4,
        };
        for (i, symbol) in model.symbols[..len].iter_mut().enumerate() {
            *symbol = first + i as u8;
            model.sums[i] = (len - i) as u16;
        }
        model
    }

    /// Count the symbol at `place`.
    fn count(&mut self, place: usize) {
        for sum in &mut self.sums[..=place] {
            *sum += GAIN;
        }
        if self.sums[0] > MAX_SUM {
            self.shrink();
        }
    }

    #[cold]
    fn shrink(&mut self) {
        let len = self.len;
        self.until_sorting -= 1;
        if self.until_sorting > 0 {
            for i in (0..len).rev() {
                // No symbol may become impossible.
                self.sums[i] = (self.sums[i] / 2).max(self.sums[i + 1] + 1);
            }
            return;
        }
        self.until_sorting = 50;
        let mut frequencies = [0; MAX_SYMBOLS];
        for i in 0..len {
            frequencies[i] = (self.sums[i] - self.sums[i + 1]).div_ceil(2);
        }
        for i in 0..len {
            for j in i + 1..len {
                if frequencies[i] < frequencies[j] {
                    frequencies.swap(i, j);
                    self.symbols.swap(i, j);
                }
            }
        }
        for i in (0..len).rev() {
            self.sums[i] = self.sums[i + 1] + frequencies[i];
        }
    }
}

/// The arithmetic decoder, which reads a frame.
struct Numbers<'a> {
    data: &'a [u8],
    pos: usize,
    /// The next bits, beginning with the highest.
    bits: u64,
    count: u32,
    /// The current range, and where in it the data points to: `low <= code <= high`.
    low: u32,
    high: u32,
    code: u32,
}

impl<'a> Numbers<'a> {
    fn new(data: &'a [u8]) -> Self {
        let mut numbers = Numbers {
            data,
            pos: 0,
            bits: 0,
            count: 0,
            low: 0,
            high: 0xffff,
            code: 0,
        };
        numbers.code = numbers.take(16);
        numbers
    }

    /// The next `count` bits, up to 32, as they are. Behind the end there are zeros.
    #[inline]
    fn take(&mut self, count: u32) -> u32 {
        while self.count < 32 {
            let byte = self.data.get(self.pos).copied().unwrap_or(0);
            self.pos += 1;
            self.bits |= u64::from(byte) << (56 - self.count);
            self.count += 8;
        }
        let value = self.bits >> 1 >> (63 - count);
        self.bits <<= count;
        self.count -= count;
        value as u32
    }

    #[inline]
    fn next(&mut self, model: &mut Model) -> usize {
        let sum = u32::from(model.sums[0]);
        let range = self.high - self.low + 1;
        let target = ((self.code - self.low + 1) * sum - 1) / range;
        let below = |next: &u16| u32::from(*next) > target;
        let place = model.sums[1..model.len]
            .iter()
            .take_while(|s| below(s))
            .count();
        let symbol = model.symbols[place];
        self.high = self.low + u32::from(model.sums[place]) * range / sum - 1;
        self.low += u32::from(model.sums[place + 1]) * range / sum;
        model.count(place);

        // Move all bits out that are certain.
        loop {
            if (self.low ^ self.high) & 0x8000 != 0 {
                // The range may be small and nevertheless lie on both sides of the middle.
                if self.low & 0x4000 == 0 || self.high & 0x4000 != 0 {
                    break;
                }
                self.code ^= 0x4000;
                self.low &= 0x3fff;
                self.high |= 0x4000;
            }
            self.low = self.low << 1 & 0xffff;
            self.high = (self.high << 1 | 1) & 0xffff;
            self.code = (self.code << 1 | self.take(1)) & 0xffff;
        }
        symbol.into()
    }

    /// Whether more has been read than there is. Compressors may leave out zeros at the end.
    fn is_overrun(&self) -> bool {
        self.pos > self.data.len() + 8
    }
}

/// The smallest length of a slot less 5, and how many bits complete it.
fn length_slot(slot: usize) -> (usize, u32) {
    match slot {
        0..=5 => (slot, 0),
        26 => (254, 0),
        _ => {
            let bits = (slot - 2) / 4;
            (((4 | ((slot - 2) % 4)) << bits) - 2, bits as u32)
        }
    }
}

/// The smallest distance of a slot less 1, and how many bits complete it.
fn distance_slot(slot: usize) -> (usize, u32) {
    if slot < 4 {
        return (slot, 0);
    }
    let bits = slot / 2 - 1;
    ((2 | (slot % 2)) << bits, bits as u32)
}

/// Unpacks a CAB folder.
#[derive(Debug)]
pub struct Decoder {
    window: usize,
    history: History,
    selector: Model,
    literals: [Model; 4],
    lengths: Model,
    /// For matches of 3, 4 and more bytes.
    distances: [Model; 3],
}

impl Decoder {
    /// The window has 2 to the power of `window_bits` bytes, from 10 to 21.
    pub fn new(window_bits: u32) -> Result<Self> {
        if !(10..=MAX_WINDOW_BITS).contains(&window_bits) {
            return Err(Error::unsupported_method(format!(
                "Quantum with a window of {window_bits} bits"
            )));
        }
        let slots = 2 * window_bits as usize;
        // The decoder of Microsoft always has room for a frame.
        let window = FRAME_LEN.max(1 << window_bits);
        Ok(Decoder {
            window,
            history: History::new(window),
            selector: Model::new(0, 7),
            literals: [0, 64, 128, 192].map(|first| Model::new(first, 64)),
            lengths: Model::new(0, 27),
            distances: [24, 36, 42].map(|most| Model::new(0, slots.min(most))),
        })
    }

    /// How much memory a decoder needs.
    pub fn memory(window_bits: u32) -> u64 {
        History::memory(FRAME_LEN.max(1 << window_bits.min(MAX_WINDOW_BITS)))
    }

    /// Unpack the next `len` bytes, which are a frame or, at the end, less.
    pub fn frame(&mut self, input: &[u8], len: usize) -> Result<&[u8]> {
        if len > FRAME_LEN {
            return Err(damaged());
        }
        let mut numbers = Numbers::new(input);
        let (out, mut at) = self.history.extend(len);
        while at < out.len() {
            let selector = numbers.next(&mut self.selector);
            if let Some(literals) = self.literals.get_mut(selector) {
                out[at] = numbers.next(literals) as u8;
                at += 1;
                continue;
            }
            let kind = selector - 4;
            let mut len = kind + 3;
            if kind == 2 {
                let (first, bits) = length_slot(numbers.next(&mut self.lengths));
                len += first + numbers.take(bits) as usize;
            }
            let (first, bits) = distance_slot(numbers.next(&mut self.distances[kind]));
            let distance = first + numbers.take(bits) as usize + 1;
            if distance > at.min(self.window) || len > out.len() - at {
                return Err(damaged());
            }
            repeat(out, at, distance, len);
            at += len;
        }
        if numbers.is_overrun() {
            return Err(Error::truncated("the Quantum data ends too early"));
        }
        Ok(self.history.last(len))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use babydeer_core::{ErrorCode, testing::Rng};

    use super::*;
    use crate::test_support::unhex;

    /// The other half of [`Numbers`].
    struct Encoder {
        /// The bits of the arithmetic coder.
        bits: Vec<bool>,
        /// How many bits the decoder has looked at when it wants the plain ones that follow.
        plain: Vec<(usize, u32, u32)>,
        low: u32,
        high: u32,
        shifts: usize,
        /// Bits that are the opposite of the next certain one.
        pending: usize,
    }

    impl Encoder {
        fn new() -> Self {
            Encoder {
                bits: Vec::new(),
                plain: Vec::new(),
                low: 0,
                high: 0xffff,
                shifts: 0,
                pending: 0,
            }
        }

        fn number(&mut self, model: &mut Model, symbol: usize) {
            let place = (0..model.len).find(|&i| usize::from(model.symbols[i]) == symbol);
            let place = place.expect("the model has this symbol");
            let sum = u32::from(model.sums[0]);
            let range = self.high - self.low + 1;
            self.high = self.low + u32::from(model.sums[place]) * range / sum - 1;
            self.low += u32::from(model.sums[place + 1]) * range / sum;
            model.count(place);
            loop {
                if self.low & 0x8000 == self.high & 0x8000 {
                    self.certain(self.low & 0x8000 != 0);
                } else if self.low & 0x4000 != 0 && self.high & 0x4000 == 0 {
                    self.pending += 1;
                    self.low &= 0x3fff;
                    self.high |= 0x4000;
                } else {
                    break;
                }
                self.low = self.low << 1 & 0xffff;
                self.high = (self.high << 1 | 1) & 0xffff;
                self.shifts += 1;
            }
        }

        fn certain(&mut self, bit: bool) {
            self.bits.push(bit);
            self.bits.extend(std::iter::repeat_n(!bit, self.pending));
            self.pending = 0;
        }

        fn plain(&mut self, value: usize, count: u32) {
            self.plain.push((16 + self.shifts, value as u32, count));
        }

        fn finish(mut self) -> Vec<u8> {
            self.pending += 1;
            self.certain(self.low >= 0x4000);
            self.bits.resize(16 + self.shifts, false);
            let mut plain = self.plain.into_iter().peekable();
            let mut all = Vec::new();
            for at in 0..=self.bits.len() {
                while let Some((_, value, count)) = plain.next_if(|(place, ..)| *place == at) {
                    all.extend((0..count).rev().map(|bit| value >> bit & 1 == 1));
                }
                all.extend(self.bits.get(at));
            }
            let byte = |bits: &[bool]| {
                let bits = bits.iter().chain([&false; 8]).take(8);
                bits.fold(0, |byte, &bit| byte << 1 | u8::from(bit))
            };
            // 7-Zip wants one more.
            all.chunks(8).map(byte).chain([0]).collect()
        }
    }

    fn slot(value: usize, slots: usize, of: impl Fn(usize) -> (usize, u32)) -> (usize, u32) {
        let slot = (0..slots).rev().find(|&slot| of(slot).0 <= value).unwrap();
        (slot, of(slot).1)
    }

    /// Compress `data` to frames.
    fn pack(data: &[u8], window_bits: u32) -> Vec<Vec<u8>> {
        let mut models = Decoder::new(window_bits).unwrap();
        let mut places: HashMap<&[u8], usize> = HashMap::new();
        let mut frames = Vec::new();
        let mut at = 0;
        while at < data.len() {
            let end = data.len().min(at + FRAME_LEN);
            let mut encoder = Encoder::new();
            while at < end {
                let known = data.get(at..at + 3).and_then(|key| places.insert(key, at));
                let limit = (end - at).min(5 + 254);
                let len = known.map_or(0, |from| {
                    let same = data[from..].iter().zip(&data[at..]);
                    same.take(limit).take_while(|(a, b)| a == b).count()
                });
                let distance = at - known.unwrap_or(at);
                let kind = len.wrapping_sub(3).min(2);
                let slots = models.distances[kind].len;
                let (first, extra) = distance_slot(slots - 1);
                if len < 3 || distance > first + (1 << extra) {
                    let byte = usize::from(data[at]);
                    encoder.number(&mut models.selector, byte / 64);
                    encoder.number(&mut models.literals[byte / 64], byte);
                    at += 1;
                    continue;
                }
                encoder.number(&mut models.selector, 4 + kind);
                if kind == 2 {
                    let (number, bits) = slot(len - 5, 27, length_slot);
                    encoder.number(&mut models.lengths, number);
                    encoder.plain(len - 5 - length_slot(number).0, bits);
                }
                let (number, bits) = slot(distance - 1, slots, distance_slot);
                encoder.number(&mut models.distances[kind], number);
                encoder.plain(distance - 1 - distance_slot(number).0, bits);
                at += len;
            }
            frames.push(encoder.finish());
        }
        frames
    }

    fn unpack(frames: &[Vec<u8>], len: usize, window_bits: u32) -> Result<Vec<u8>> {
        let mut decoder = Decoder::new(window_bits)?;
        let mut data = Vec::new();
        for frame in frames {
            let len = FRAME_LEN.min(len - data.len());
            data.extend_from_slice(decoder.frame(frame, len)?);
        }
        Ok(data)
    }

    #[test]
    fn everything_comes_back() {
        let mut rng = Rng(3);
        let text = rng.text(300_000);
        let mixed = [
            &text[..50_000],
            &rng.bytes(40_000),
            &[0; 70_000],
            &text[..60_000],
        ]
        .concat();
        for data in [&[][..], b"a", &text, &mixed] {
            for window_bits in [10, 15, 18, 21] {
                let frames = pack(data, window_bits);
                let unpacked = unpack(&frames, data.len(), window_bits).unwrap();
                assert!(unpacked == data, "{} bytes, {window_bits}", data.len());
            }
        }
    }

    /// Made with the encoder above; cabextract and 7-Zip unpack it to the same text.
    #[test]
    fn known_answer() {
        let text = b"Ten green bottles hanging on the wall, ten green bottles hanging on the wall";
        let packed =
            unhex("cfbde7a7db4dd81f1637058cdbee9e213d8fe8a71170d6a9404fa4ab5b9c45f442e0100c00");
        assert_eq!(pack(text, 18), [&packed[..]]);
        assert_eq!(unpack(&[packed], text.len(), 18).unwrap(), text);
    }

    #[test]
    fn damage_is_noticed() {
        let frames = pack(&Rng(4).text(30_000), 16);
        let cut = vec![frames[0][..frames[0].len() / 2].to_vec()];
        assert!(unpack(&cut, 30_000, 16).is_err());
        let error = unpack(&[vec![0xff; 100]], 30_000, 16).unwrap_err();
        assert!(matches!(
            error.code(),
            ErrorCode::Corrupt | ErrorCode::Truncated
        ));
        let error = Decoder::new(22).unwrap_err();
        assert_eq!(error.code(), ErrorCode::UnsupportedMethod);
    }
}
