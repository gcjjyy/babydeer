//! The compression of RAR 2.0.
//!
//! The packed data of a file is a sequence of blocks, whose ends are marked by a
//! symbol. Nothing marks the end of the file: it is where the size has been
//! reached. Solid files continue in the block in which the file before has
//! ended, though at a new byte. If that block ends together with the file, the
//! mark and the beginning of the next block are still in the data of the file.
//! So even an empty file can have packed data that matters.
//!
//! A block begins with two bits. The first one tells whether it is an audio
//! block, the second one whether the lengths of codes that follow are to be
//! added to the present ones. In an audio block two bits come next, the number
//! of channels less one.
//!
//! **Lengths of codes** are Huffman coded; first come 19 lengths of 4 bits for
//! this code. Its symbols are
//!
//! | symbol  | meaning                                                      |
//! |---------|--------------------------------------------------------------|
//! | 0 to 15 | how much the next length has grown, modulo 16                |
//! | 16      | the previous length 3 to 6 times (2 bits)                    |
//! | 17, 18  | zero 3 to 10 (3 bits) or 11 to 138 times (7 bits)            |
//!
//! **Other blocks** have three alphabets: 298 main symbols, 48 distance slots, 28
//! length slots. The slots are those of [RAR 2.9](super::lz29), but the lowest
//! bits of a distance are not coded.
//!
//! | main symbol | meaning                                                     |
//! |-------------|-------------------------------------------------------------|
//! | 0 to 255    | a byte                                                      |
//! | 256         | repeat with the last length and distance                    |
//! | 257 to 260  | repeat with one of the last four distances; a length slot   |
//! |             | follows, 2 is added                                         |
//! | 261 to 268  | repeat two bytes with a short distance                      |
//! | 269         | the block ends                                              |
//! | 270 to 297  | repeat; length slot `symbol - 270`, 3 is added; a distance  |
//! |             | slot follows                                                |
//!
//! Every repetition adds its distance to the list of the last four, even if it
//! came from there. The length grows by one for distances from 0x2000 and again
//! from 0x40000; for symbols 257 to 260 also for those from 0x101.
//!
//! **Audio blocks** have an alphabet of 257 symbols for each channel: how much
//! the next sample of 8 bits is below its prediction, or 256 for the end of the
//! block. The prediction is the last sample plus a weighted sum of the last
//! change, how this change has changed, two older values of the same kind and
//! the last change of the channel before. Every 32 samples the weight is
//! adjusted whose change would have improved the predictions most.
//!
//! This is a port of the decoder of rardecode
//! (<https://github.com/nwaples/rardecode>, Copyright (c) 2015 Nicholas Waples,
//! BSD-2-Clause). What is said about blocks that end together with a file comes
//! from looking at archives made by RAR 2.90.

use babydeer_core::{Error, Result};

use super::{
    bits::BitInput,
    filters::adjust,
    huffman::Huffman,
    lz29::{
        DISTANCE_BASE, DISTANCE_BITS, LENGTH_BASE, LENGTH_BITS, SHORT_DISTANCE_BASE,
        SHORT_DISTANCE_BITS,
    },
    output::Output,
    window::Window,
};

const MAIN: usize = 298;
const DISTANCES: usize = 48;
const LENGTHS: usize = 28;
const SAMPLES: usize = 257;
const MAX_CHANNELS: usize = 4;

/// The main symbol for the end of a block.
const BLOCK_END: usize = 269;
/// The symbol for the end of an audio block.
const AUDIO_END: usize = 256;

pub(crate) struct Lz20 {
    /// Lengths of all codes, because later blocks may tell only the changes.
    code_lengths: [u8; SAMPLES * MAX_CHANNELS],
    /// The current block, `None` if a new one begins.
    block: Option<Block>,

    main: Huffman<4096>,
    distances: Huffman<1024>,
    lengths: Huffman<1024>,
    /// The last distances, the most recent one first.
    history: [usize; 4],
    last_length: usize,

    samples: [Huffman<1024>; MAX_CHANNELS],
    channels: [Channel; MAX_CHANNELS],
    channel_count: usize,
    /// The channel of the next sample.
    channel: usize,
    /// The last change of the channel before.
    last_change: i32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Block {
    Repetitions,
    Audio,
}

/// What the prediction of an audio channel is based on.
#[derive(Default, Clone, Copy)]
struct Channel {
    last: i32,
    /// How the sample has changed last, how this has changed, and two older
    /// values of the latter.
    changes: [i32; 4],
    last_change: i32,
    weights: [i32; 5],
    /// The sum of errors as it is, and with each weight one less or one more.
    errors: [i32; 11],
    count: u32,
}

impl Channel {
    /// The next sample if it is `difference` below the prediction. `other` is
    /// the last change of the channel before.
    fn next(&mut self, difference: u8, other: &mut i32) -> u8 {
        let [first, second, third, _] = self.changes;
        self.changes = [self.last_change, self.last_change - first, second, third];
        let [a, b, c, d] = self.changes;
        let inputs = [a, b, c, d, *other];
        let sum: i32 = self.weights.iter().zip(inputs).map(|(w, x)| w * x).sum();
        let predicted = (8 * self.last + sum) >> 3 & 0xff;
        let sample = predicted - i32::from(difference);

        let error = i32::from(difference as i8) << 3;
        self.errors[0] += error.abs();
        let pairs = self.errors[1..].as_chunks_mut().0;
        for ([less, more], input) in pairs.iter_mut().zip(inputs) {
            *less += (error - input).abs();
            *more += (error + input).abs();
        }
        self.last_change = i32::from((sample - self.last) as i8);
        *other = self.last_change;
        self.last = sample;
        self.count = self.count.wrapping_add(1);
        if self.count.is_multiple_of(32) {
            adjust(&mut self.weights, &mut self.errors);
        }
        sample as u8
    }
}

impl Lz20 {
    pub fn new() -> Box<Self> {
        Box::new(Lz20 {
            code_lengths: [0; SAMPLES * MAX_CHANNELS],
            block: None,
            main: Huffman::new(),
            distances: Huffman::new(),
            lengths: Huffman::new(),
            history: [0; 4],
            last_length: 0,
            samples: std::array::from_fn(|_| Huffman::new()),
            channels: [Channel::default(); MAX_CHANNELS],
            channel_count: 1,
            channel: 0,
            last_change: 0,
        })
    }

    /// Begin with another file.
    pub fn start(&mut self, solid: bool) {
        if !solid {
            self.code_lengths.fill(0);
            self.block = None;
            self.history = [0; 4];
            self.last_length = 0;
            self.channels = [Channel::default(); MAX_CHANNELS];
            self.channel_count = 1;
            self.channel = 0;
            self.last_change = 0;
        }
    }

    /// Decode until the position in the window reaches `limit`.
    pub fn run(&mut self, input: &mut BitInput, output: &mut Output, limit: usize) -> Result<()> {
        let window = &mut output.window;
        while window.position() < limit {
            match self.block {
                None => self.read_header(input)?,
                Some(Block::Repetitions) => self.decode(input, window, limit)?,
                Some(Block::Audio) => self.decode_audio(input, window, limit)?,
            }
        }
        input.check()
    }

    /// All bytes of the file have been decoded. If the block has ended too, get
    /// ready for the next file.
    pub fn finish(&mut self, input: &mut BitInput) -> Result<()> {
        if !input.has_byte()? {
            return Ok(());
        }
        let has_ended = match self.block {
            None => true,
            Some(Block::Repetitions) => self.main.read(input)? == BLOCK_END,
            Some(Block::Audio) => self.samples[self.channel].read(input)? == AUDIO_END,
        };
        if has_ended {
            self.block = None;
            self.read_header(input)?;
        }
        Ok(())
    }

    fn read_header(&mut self, input: &mut BitInput) -> Result<()> {
        let is_audio = input.bits(1)? == 1;
        if input.bits(1)? == 0 {
            self.code_lengths.fill(0);
        }
        if is_audio {
            self.channel_count = input.bits(2)? as usize + 1;
            if self.channel >= self.channel_count {
                self.channel = 0;
            }
            let lengths = &mut self.code_lengths[..SAMPLES * self.channel_count];
            read_lengths(input, lengths)?;
            let lengths = lengths.as_chunks::<SAMPLES>().0;
            for (code, lengths) in self.samples.iter_mut().zip(lengths) {
                code.build(lengths)?;
            }
            self.block = Some(Block::Audio);
            return Ok(());
        }
        let lengths = &mut self.code_lengths[..MAIN + DISTANCES + LENGTHS];
        read_lengths(input, lengths)?;
        let (main, rest) = lengths.split_at(MAIN);
        let (distances, lengths) = rest.split_at(DISTANCES);
        self.main.build(main)?;
        self.distances.build(distances)?;
        self.lengths.build(lengths)?;
        self.block = Some(Block::Repetitions);
        Ok(())
    }

    fn decode(&mut self, input: &mut BitInput, window: &mut Window, limit: usize) -> Result<()> {
        while window.position() < limit {
            let symbol = self.main.read(input)?;
            let (distance, length);
            match symbol {
                0..=255 => {
                    window.push(symbol as u8);
                    continue;
                }
                256 => {
                    distance = self.history[0];
                    length = self.last_length;
                }
                257..=260 => {
                    distance = self.history[symbol - 257];
                    let slot = self.lengths.read(input)? % LENGTHS;
                    length = usize::from(LENGTH_BASE[slot])
                        + 2
                        + input.bits(LENGTH_BITS[slot].into())? as usize
                        + usize::from(distance >= 0x101)
                        + usize::from(distance >= 0x2000)
                        + usize::from(distance >= 0x40000);
                }
                261..=268 => {
                    let slot = symbol - 261;
                    distance = usize::from(SHORT_DISTANCE_BASE[slot])
                        + 1
                        + input.bits(SHORT_DISTANCE_BITS[slot].into())? as usize;
                    length = 2;
                }
                BLOCK_END => {
                    self.block = None;
                    return Ok(());
                }
                _ => {
                    let slot = (symbol - 270) % LENGTHS;
                    let extra = input.bits(LENGTH_BITS[slot].into())?;
                    let base = usize::from(LENGTH_BASE[slot]) + 3 + extra as usize;
                    let slot = self.distances.read(input)? % DISTANCES;
                    let extra = input.bits(DISTANCE_BITS[slot].into())?;
                    distance = (DISTANCE_BASE[slot] + 1 + extra) as usize;
                    length =
                        base + usize::from(distance >= 0x2000) + usize::from(distance >= 0x40000);
                }
            }
            let [first, second, third, _] = self.history;
            self.history = [distance, first, second, third];
            self.last_length = length;
            window.copy(distance, length);
        }
        Ok(())
    }

    fn decode_audio(
        &mut self,
        input: &mut BitInput,
        window: &mut Window,
        limit: usize,
    ) -> Result<()> {
        while window.position() < limit {
            let symbol = self.samples[self.channel].read(input)?;
            let Ok(difference) = u8::try_from(symbol) else {
                self.block = None;
                return Ok(());
            };
            let sample = self.channels[self.channel].next(difference, &mut self.last_change);
            window.push(sample);
            self.channel += 1;
            if self.channel >= self.channel_count {
                self.channel = 0;
            }
        }
        Ok(())
    }
}

fn read_lengths(input: &mut BitInput, lengths: &mut [u8]) -> Result<()> {
    let mut own = [0; 19];
    for length in &mut own {
        *length = input.bits(4)? as u8;
    }
    let mut code = Huffman::<256>::new();
    code.build(&own)?;
    let mut at = 0;
    while at < lengths.len() {
        let symbol = code.read(input)?;
        if symbol < 16 {
            lengths[at] = (lengths[at] + symbol as u8) & 15;
            at += 1;
            continue;
        }
        let (value, count) = match (symbol, at.checked_sub(1)) {
            (16, Some(previous)) => (lengths[previous], input.bits(2)? + 3),
            (16, None) => return Err(Error::corrupt("a Huffman table is invalid")),
            (17, _) => (0, input.bits(3)? + 3),
            _ => (0, input.bits(7)? + 11),
        };
        let end = lengths.len().min(at + count as usize);
        lengths[at..end].fill(value);
        at = end;
    }
    input.check()
}
