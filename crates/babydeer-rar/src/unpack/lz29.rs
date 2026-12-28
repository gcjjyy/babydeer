//! The compression of RAR 3 and 4. RAR 2.9 was the first version that could unpack
//! it, which is why archives call it 2.9.
//!
//! The packed data of a file is a sequence of blocks, each of which begins at a
//! byte boundary. If the first bit is set, the block is compressed with PPMd,
//! otherwise with repetitions and Huffman codes. Solid files continue with
//! everything the file before has left behind; that file may even leave a block
//! open that goes on in the next one, though at a new byte.
//!
//! **Repetitions.** The second bit tells whether the lengths of codes that follow
//! are to be added to the present ones. There are four alphabets, whose
//! [lengths](super::huffman::read_lengths) follow each other: 299 main symbols, 60
//! distance slots, 17 values for the lowest bits of a distance, 28 length slots.
//!
//! | main symbol | meaning                                                     |
//! |-------------|-------------------------------------------------------------|
//! | 0 to 255    | a byte                                                      |
//! | 256         | the block ends: bit 1 if another follows, otherwise the     |
//! |             | file ends as well and a second bit tells whether the next   |
//! |             | solid file begins with a new block                          |
//! | 257         | a filter record                                             |
//! | 258         | repeat with the last length and distance                    |
//! | 259 to 262  | repeat with one of the last four distances, which becomes   |
//! |             | the most recent one; a length slot follows, 2 is added      |
//! | 263 to 270  | repeat two bytes with a short distance                      |
//! | 271 to 298  | repeat; length slot `symbol - 271`, 3 is added; a distance  |
//! |             | slot follows                                                |
//!
//! Slots have a base value and a number of further bits. If there are four or
//! more for a distance, the lowest four come last as a symbol of their own, of
//! which 16 means that the last value applies here and the next 15 times. The
//! length grows by one for distances from 0x2000 and again from 0x40000.
//!
//! **PPMd.** The remaining 7 bits of the first byte are flags: with 0x20 a new
//! [model](super::ppmd) is created, whose memory in megabytes less one is in the
//! next byte; with 0x40 follows a new escape character; the lower 5 bits hold the
//! order less one, where values above 16 count threefold. The escape character is
//! followed by a code:
//!
//! | code | meaning                                                            |
//! |------|--------------------------------------------------------------------|
//! | 0    | the block ends                                                     |
//! | 2    | the block and the file end                                         |
//! | 3    | a filter record                                                    |
//! | 4    | repeat; distance less 2 (3 bytes, the highest first), length less  |
//! |      | 32                                                                 |
//! | 5    | repeat the last byte; count less 4                                 |
//! | else | the escape character itself                                        |
//!
//! **Filter records** begin with a byte of flags. Its lower three bits are the
//! length of the [rest](super::programs) less one; 6 means that a byte with the
//! length less 7 follows, 7 that two bytes with the length follow.
//!
//! This is a port of the decoder of rardecode
//! (<https://github.com/nwaples/rardecode>, Copyright (c) 2015 Nicholas Waples,
//! BSD-2-Clause).

use babydeer_core::{Error, Limits, Result};

use super::{
    bits::{BitInput, load, top},
    huffman::{Huffman, invalid_code, read_lengths},
    output::Output,
    ppmd::Ppmd,
    programs::Programs,
    window::{self, Window},
};

const MAIN: usize = 299;
const DISTANCES: usize = 60;
const LOW_DISTANCES: usize = 17;
const LENGTHS: usize = 28;

pub(super) const LENGTH_BASE: [u8; LENGTHS] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 12, 14, 16, 20, 24, 28, 32, 40, 48, 56, 64, 80, 96, 112, 128,
    160, 192, 224,
];
pub(super) const LENGTH_BITS: [u8; LENGTHS] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5,
];
pub(super) const DISTANCE_BITS: [u8; DISTANCES] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13, 14, 14, 15, 15, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 18, 18, 18, 18, 18,
    18, 18, 18, 18, 18, 18, 18,
];
pub(super) const DISTANCE_BASE: [u32; DISTANCES] = {
    let mut bases = [0; DISTANCES];
    let mut slot = 1;
    while slot < DISTANCES {
        bases[slot] = bases[slot - 1] + (1 << DISTANCE_BITS[slot - 1]);
        slot += 1;
    }
    bases
};
pub(super) const SHORT_DISTANCE_BASE: [u8; 8] = [0, 4, 8, 16, 32, 64, 128, 192];
pub(super) const SHORT_DISTANCE_BITS: [u8; 8] = [2, 2, 3, 4, 5, 6, 6, 6];

pub(crate) struct Lz29 {
    tables: Tables,
    ppmd: Option<Box<Ppmd>>,
    escape: u8,
    programs: Programs,
    /// The current block, `None` if a new one begins.
    block: Option<Block>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Block {
    Repetitions,
    Ppmd,
}

struct Tables {
    /// Lengths of all codes, because later blocks may tell only the changes.
    code_lengths: [u8; MAIN + DISTANCES + LOW_DISTANCES + LENGTHS],
    main: Huffman<4096>,
    distances: Huffman<1024>,
    low_distances: Huffman<1024>,
    lengths: Huffman<1024>,
    /// The last distances, the most recent one first.
    history: [usize; 4],
    last_length: usize,
    /// The lowest bits of the last distance and how often to use them again.
    low_distance: usize,
    low_distance_repeats: u32,
}

/// Why a decoding loop was left.
enum Stop {
    /// More input or more room for output is needed.
    Pause,
    BlockEnd,
    /// The next solid file goes on with the same block.
    FileEnd,
    FileAndBlockEnd,
    Filter,
    InvalidCode,
}

impl Lz29 {
    pub fn new() -> Box<Self> {
        Box::new(Lz29 {
            tables: Tables {
                code_lengths: [0; MAIN + DISTANCES + LOW_DISTANCES + LENGTHS],
                main: Huffman::new(),
                distances: Huffman::new(),
                low_distances: Huffman::new(),
                lengths: Huffman::new(),
                history: [0; 4],
                last_length: 0,
                low_distance: 0,
                low_distance_repeats: 0,
            },
            ppmd: None,
            escape: 2,
            programs: Programs::default(),
            block: None,
        })
    }

    /// Begin with another file.
    pub fn start(&mut self, solid: bool) {
        if !solid {
            self.tables.code_lengths.fill(0);
            self.tables.history = [0; 4];
            self.tables.last_length = 0;
            self.escape = 2;
            self.programs = Programs::default();
            self.block = None;
        }
    }

    /// Decode until the position in the window reaches `limit`. Returns whether
    /// the file has ended.
    pub fn run(
        &mut self,
        input: &mut BitInput,
        output: &mut Output,
        limit: usize,
        limits: &Limits,
    ) -> Result<bool> {
        while output.window.position() < limit {
            input.fill()?;
            let stop = match self.block {
                None => {
                    self.read_header(input, limits)?;
                    continue;
                }
                Some(Block::Repetitions) => self.tables.decode(input, &mut output.window, limit),
                Some(Block::Ppmd) => match self.decode_ppmd(input, output, limit) {
                    Ok(stop) => stop,
                    Err(error) => {
                        // The model may be in the middle of a change. Solid files
                        // that follow have to bring a new one.
                        self.ppmd = None;
                        self.block = None;
                        return Err(error);
                    }
                },
            };
            match stop {
                Stop::Pause => {}
                Stop::BlockEnd => self.block = None,
                Stop::FileEnd => return Ok(true),
                Stop::FileAndBlockEnd => {
                    self.block = None;
                    return Ok(true);
                }
                Stop::Filter => {
                    let record = read_filter(input)?;
                    self.programs.add(&record, output)?;
                }
                Stop::InvalidCode => {
                    input.check()?;
                    return Err(invalid_code());
                }
            }
        }
        Ok(false)
    }

    fn read_header(&mut self, input: &mut BitInput, limits: &Limits) -> Result<()> {
        input.align();
        if input.bits(1)? == 0 {
            self.tables.read(input)?;
            self.block = Some(Block::Repetitions);
            return Ok(());
        }
        const NEW_MODEL: u32 = 0x20;
        const NEW_ESCAPE: u32 = 0x40;
        let flags = input.bits(7)?;
        let ppmd = self.ppmd.get_or_insert_with(Ppmd::new);
        let mut size = None;
        if flags & NEW_MODEL != 0 {
            size = Some((input.bits(8)? as usize + 1) << 20);
        }
        if flags & NEW_ESCAPE != 0 {
            self.escape = input.bits(8)? as u8;
        }
        input.check()?;
        if let Some(size) = size {
            limits.check_decoder_memory(size as u64)?;
            let order = match (flags & 0x1f) + 1 {
                small @ ..=16 => small,
                large => 16 + (large - 16) * 3,
            };
            if order < Ppmd::MIN_ORDER {
                return Err(Error::corrupt("the packed data is damaged"));
            }
            ppmd.reset(order, size);
        } else if !ppmd.is_ready() {
            return Err(Error::corrupt("the packed data is damaged"));
        }
        ppmd.start(input)?;
        self.block = Some(Block::Ppmd);
        Ok(())
    }

    fn decode_ppmd(
        &mut self,
        input: &mut BitInput,
        output: &mut Output,
        limit: usize,
    ) -> Result<Stop> {
        let Some(ppmd) = &mut self.ppmd else {
            return Ok(Stop::BlockEnd);
        };
        let window = &mut output.window;
        while window.position() < limit {
            let byte = ppmd.decode(input)?;
            if byte != self.escape {
                window.push(byte);
                continue;
            }
            match ppmd.decode(input)? {
                0 => return Ok(Stop::BlockEnd),
                2 => return Ok(Stop::FileAndBlockEnd),
                3 => {
                    let record = read_filter_record(|| ppmd.decode(input))?;
                    self.programs.add(&record, output)?;
                    return Ok(Stop::Pause);
                }
                4 => {
                    let mut distance = 0;
                    for _ in 0..3 {
                        distance = distance << 8 | usize::from(ppmd.decode(input)?);
                    }
                    let length = usize::from(ppmd.decode(input)?);
                    window.copy(distance + 2, length + 32);
                }
                5 => {
                    let length = usize::from(ppmd.decode(input)?);
                    window.copy(1, length + 4);
                }
                _ => window.push(self.escape),
            }
        }
        Ok(Stop::Pause)
    }
}

/// Read a filter record, given a way to get its bytes.
fn read_filter_record(mut byte: impl FnMut() -> Result<u8>) -> Result<Vec<u8>> {
    let flags = byte()?;
    let len = match flags & 7 {
        6 => usize::from(byte()?) + 7,
        7 => usize::from(byte()?) << 8 | usize::from(byte()?),
        short => usize::from(short) + 1,
    };
    let mut record = Vec::with_capacity(len + 1);
    record.push(flags);
    for _ in 0..len {
        record.push(byte()?);
    }
    Ok(record)
}

fn read_filter(input: &mut BitInput) -> Result<Vec<u8>> {
    let record = read_filter_record(|| Ok(input.bits(8)? as u8))?;
    input.check()?;
    Ok(record)
}

impl Tables {
    /// Read the tables at the beginning of a block.
    fn read(&mut self, input: &mut BitInput) -> Result<()> {
        self.low_distance = 0;
        self.low_distance_repeats = 0;
        let grow = input.bits(1)? == 1;
        read_lengths(input, &mut self.code_lengths, grow)?;
        let (main, rest) = self.code_lengths.split_at(MAIN);
        let (distances, rest) = rest.split_at(DISTANCES);
        let (low_distances, lengths) = rest.split_at(LOW_DISTANCES);
        self.main.build(main)?;
        self.distances.build(distances)?;
        self.low_distances.build(low_distances)?;
        self.lengths.build(lengths)
    }

    /// Decode bytes and repetitions up to the end of the block.
    fn decode(&mut self, input: &mut BitInput, window: &mut Window, limit: usize) -> Stop {
        let ring = window.filled_ring();
        let (data, mut bit, end) = input.parts();
        let (out, mut at) = window.parts();
        let mut history = self.history;
        let mut last_length = self.last_length;
        let mut stop = Stop::Pause;

        while at < limit && bit < end {
            // One load is enough for two bytes, a third code and the bits of a
            // length.
            let mut word = load(data, bit);
            let (mut symbol, mut used) = self.main.decode(word);
            if symbol < 256 && used != 0 {
                out[at] = symbol as u8;
                at += 1;
                bit += used as usize;
                word <<= used;
                (symbol, used) = self.main.decode(word);
                if symbol < 256 && used != 0 {
                    out[at] = symbol as u8;
                    at += 1;
                    bit += used as usize;
                    word <<= used;
                    (symbol, used) = self.main.decode(word);
                    if symbol < 256 && used != 0 {
                        out[at] = symbol as u8;
                        at += 1;
                        bit += used as usize;
                        continue;
                    }
                }
            }
            if used == 0 {
                stop = Stop::InvalidCode;
                break;
            }
            bit += used as usize;
            word <<= used;
            let (distance, length);
            match symbol {
                271.. => {
                    let slot = (symbol - 271) % LENGTHS;
                    let extra = LENGTH_BITS[slot].into();
                    let mut len = usize::from(LENGTH_BASE[slot]) + 3 + top(word, extra) as usize;
                    bit += extra as usize;

                    word = load(data, bit);
                    let (slot, used) = self.distances.decode(word);
                    if used == 0 {
                        stop = Stop::InvalidCode;
                        break;
                    }
                    bit += used as usize;
                    word <<= used;
                    let slot = slot % DISTANCES;
                    let extra = u32::from(DISTANCE_BITS[slot]);
                    let mut far = DISTANCE_BASE[slot] as usize + 1;
                    if extra < 4 {
                        far += top(word, extra) as usize;
                        bit += extra as usize;
                    } else {
                        far += (top(word, extra - 4) as usize) << 4;
                        bit += extra as usize - 4;
                        if self.low_distance_repeats > 0 {
                            self.low_distance_repeats -= 1;
                        } else {
                            let (low, used) = self.low_distances.decode(load(data, bit));
                            if used == 0 {
                                stop = Stop::InvalidCode;
                                break;
                            }
                            bit += used as usize;
                            if low < 16 {
                                self.low_distance = low;
                            } else {
                                self.low_distance_repeats = 15;
                            }
                        }
                        far += self.low_distance;
                    }
                    len += usize::from(far >= 0x2000);
                    len += usize::from(far >= 0x40000);
                    distance = far;
                    history = [far, history[0], history[1], history[2]];
                    length = len;
                    last_length = len;
                }
                263.. => {
                    let slot = symbol - 263;
                    let extra = SHORT_DISTANCE_BITS[slot].into();
                    distance =
                        usize::from(SHORT_DISTANCE_BASE[slot]) + 1 + top(word, extra) as usize;
                    bit += extra as usize;
                    history = [distance, history[0], history[1], history[2]];
                    length = 2;
                    last_length = 2;
                }
                259.. => {
                    let which = symbol - 259;
                    distance = history[which];
                    history.copy_within(..which, 1);
                    history[0] = distance;
                    word = load(data, bit);
                    let (slot, used) = self.lengths.decode(word);
                    if used == 0 {
                        stop = Stop::InvalidCode;
                        break;
                    }
                    bit += used as usize;
                    word <<= used;
                    let slot = slot % LENGTHS;
                    let extra = LENGTH_BITS[slot].into();
                    length = usize::from(LENGTH_BASE[slot]) + 2 + top(word, extra) as usize;
                    bit += extra as usize;
                    last_length = length;
                }
                258 => {
                    distance = history[0];
                    length = last_length;
                }
                257 => {
                    stop = Stop::Filter;
                    break;
                }
                _ => {
                    (stop, used) = match top(word, 2) {
                        0 => (Stop::FileEnd, 2),
                        1 => (Stop::FileAndBlockEnd, 2),
                        _ => (Stop::BlockEnd, 1),
                    };
                    bit += used as usize;
                    break;
                }
            }
            window::copy(out, at, distance, length, ring);
            at += length;
        }

        self.history = history;
        self.last_length = last_length;
        input.set_position(bit);
        window.set_position(at);
        stop
    }
}
