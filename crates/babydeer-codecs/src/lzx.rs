//! LZX, the strongest method of CAB files, the only one of CHM files, and one of three in
//! WIM images.
//!
//! Matches (repetitions of earlier data) and literal bytes are written with Huffman codes.
//! The data consists of blocks, each with codes of its own. Sources: the documentation in
//! Microsoft's Cabinet SDK and [MS-PATCH], section 2
//! (<https://learn.microsoft.com/openspecs/exchange_server_protocols/ms-patch>).
//! Where they are wrong, the notes below say what real files look like.
//!
//! Bits come from 16-bit little-endian words, the highest one first.
//!
//! | Bits | Stream (CAB, CHM) |
//! |---|---|
//! | 1 | 1 if calls in x86 code have been translated, then followed by |
//! | 32 | the size of the translated file as two words, the high one first |
//! | | blocks |
//!
//! | Bits | Block |
//! |---|---|
//! | 3 | type: 1 verbatim, 2 aligned, 3 uncompressed |
//! | 24 | size of the unpacked block (CAB, CHM) |
//! | 1 | (WIM) 1 if the block has 32768 bytes; otherwise there follow |
//! | 16 or 24 | (WIM) its size; 24 bits if chunks have 64 KiB or more |
//! | 8 × 3 | only aligned blocks: lengths of the aligned code |
//! | 20 × 4, … | lengths for the first 256 symbols of the main code, compressed |
//! | 20 × 4, … | lengths for its other symbols, compressed |
//! | 20 × 4, … | lengths of the 249 symbols of the length code, compressed |
//! | | symbols |
//!
//! The documentation puts the aligned code after the main code, but all files have it in
//! front.
//!
//! Lengths are compressed with a code of their own, whose 20 lengths come first with 4 bits
//! each. Its symbols 0 to 16 stand for the length at the same place in the *previous*
//! block (0 in the first one) less that number, modulo 17. Symbol 17 stands for 4 zeros and
//! as many more as the next 4 bits say, 18 for 20 zeros and as many more as the next 5
//! bits say, 19 for 4 or, if the next bit is set, 5 equal lengths; one more symbol tells
//! which.
//!
//! The main code has the 256 literal bytes, followed by 8 symbols for each *slot*, a range
//! of distances. The lower three bits of these symbols are the length of the match less 2;
//! 7 means that a symbol of the length code has to be added. The slots 0 to 2 stand for
//! the last three different distances R0, R1 and R2 (all 1 in the beginning); the chosen
//! one changes places with R0. The others stand for distances from 1 upwards. As many bits
//! as belong to the slot complete the distance, which becomes R0, and the others move up. In
//! aligned blocks the last 3 bits are replaced by a symbol of the aligned code if the slot
//! has 3 bits or more.
//!
//! An uncompressed block begins with the next word. If its header ends with one, a word is
//! left out. R0, R1 and R2 follow with 4 bytes each, then the data, and one more byte if the
//! size is odd.
//!
//! **CAB** folders are cut into *frames* of 32 KiB. No match crosses the end of a frame, and
//! the next one begins with a new word. Blocks can span several frames.
//!
//! **CHM** files work the same way, but begin all over again at regular intervals, so that
//! data in the middle can be read without unpacking everything before it.
//!
//! **WIM** chunks are independent of each other and have neither the first bit nor frames.
//!
//! **Calls:** the operand of an x86 call (byte E8) is the distance to the target. Compressors
//! replace it by the address of the target, because that is the same for all calls of a
//! function. A frame, or a WIM chunk, is searched for the byte E8 and the 4 bytes that follow
//! are changed back if they can be such an address. The last 10 bytes are left alone (not 6 as
//! documented). In CAB files this ends after 32768 frames. In WIM chunks it is always done,
//! as if every chunk was a file of 12,000,000 bytes.

use babydeer_core::{Error, Result};

use crate::{
    history::{History, repeat},
    prefix::PrefixCode,
    words::WordBits,
};

/// How much is unpacked at a time in CAB and CHM files.
pub const FRAME_LEN: usize = crate::history::FRAME_LEN;

/// Largest window, which is what matches can reach.
const MAX_WINDOW_BITS: u32 = 21;
const MAX_SLOTS: usize = 50;
const LENGTHS: usize = 249;

/// Size of the file that calls in a WIM chunk are translated for.
const IMAGE_FILE_SIZE: i32 = 12_000_000;

/// How many bits complete a distance, for every slot.
const EXTRA_BITS: [u8; MAX_SLOTS + 14] = {
    let mut extra = [0; MAX_SLOTS + 14];
    let mut slot = 4;
    while slot < MAX_SLOTS {
        extra[slot] = if slot < 38 { slot as u8 / 2 - 1 } else { 17 };
        slot += 1;
    }
    extra
};

/// The smallest distance of every slot, plus 2.
const DISTANCES: [u32; MAX_SLOTS + 14] = {
    let mut distances = [0; MAX_SLOTS + 14];
    let mut slot = 1;
    while slot < MAX_SLOTS {
        distances[slot] = distances[slot - 1] + (1 << EXTRA_BITS[slot - 1]);
        slot += 1;
    }
    distances
};

/// The number of slots for the size of a window.
fn slots(window_bits: u32) -> Result<usize> {
    match window_bits {
        15..=19 => Ok(2 * window_bits as usize),
        20 => Ok(42),
        21 => Ok(MAX_SLOTS),
        _ => Err(Error::unsupported_method(format!(
            "LZX with a window of {window_bits} bits"
        ))),
    }
}

fn damaged() -> Error {
    Error::corrupt("the LZX data is damaged")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Block {
    Verbatim,
    Aligned,
    Stored,
}

/// What is known at some point in the middle of the data.
#[derive(Debug)]
struct State {
    window: usize,
    in_image: bool,
    /// R0, R1 and R2
    recent: [u32; 3],
    block: Block,
    /// How much is left of the block.
    remaining: usize,
    /// A byte has to be left out before the next block.
    is_odd: bool,
    main_lengths: Vec<u8>,
    length_lengths: [u8; LENGTHS],
    main: PrefixCode<2048>,
    length: PrefixCode<1024>,
    aligned: PrefixCode<128>,
}

impl State {
    fn new(window_bits: u32, in_image: bool) -> Result<Self> {
        Ok(State {
            window: 1 << window_bits,
            in_image,
            recent: [1; 3],
            block: Block::Stored,
            remaining: 0,
            is_odd: false,
            main_lengths: vec![0; 256 + 8 * slots(window_bits)?],
            length_lengths: [0; LENGTHS],
            main: PrefixCode::new(),
            length: PrefixCode::new(),
            aligned: PrefixCode::new(),
        })
    }

    /// Forget everything, for data that is independent of what came before.
    fn reset(&mut self) {
        self.recent = [1; 3];
        self.remaining = 0;
        self.is_odd = false;
        self.main_lengths.fill(0);
        self.length_lengths.fill(0);
    }

    /// Unpack as much as there is room for in `out`, whose first `at` bytes are what matches
    /// can refer to.
    fn unpack(&mut self, bits: &mut WordBits<'_>, out: &mut [u8], mut at: usize) -> Result<()> {
        while at < out.len() {
            if self.remaining == 0 {
                self.begin_block(bits)?;
            }
            let end = at + self.remaining.min(out.len() - at);
            let part = &mut out[..end];
            match self.block {
                Block::Verbatim => self.symbols::<false>(bits, part, at)?,
                Block::Aligned => self.symbols::<true>(bits, part, at)?,
                Block::Stored => {
                    let from = bits.byte_position();
                    let data = bits.bytes(from, end - at).ok_or_else(too_short)?;
                    part[at..].copy_from_slice(data);
                    bits.seek(from + data.len());
                }
            }
            if bits.is_overrun() {
                return Err(too_short());
            }
            self.remaining -= end - at;
            at = end;
        }
        Ok(())
    }

    fn begin_block(&mut self, bits: &mut WordBits<'_>) -> Result<()> {
        if self.is_odd {
            bits.seek(bits.byte_position() + 1);
            self.is_odd = false;
        }
        bits.refill();
        let block = bits.take(3);
        let len = if !self.in_image {
            bits.take(24)
        } else if bits.take(1) == 1 {
            FRAME_LEN as u32
        } else if self.window >= 1 << 16 {
            bits.take(24)
        } else {
            bits.take(16)
        };
        self.remaining = len as usize;
        self.block = match block {
            1 => Block::Verbatim,
            2 => Block::Aligned,
            3 => Block::Stored,
            _ => return Err(damaged()),
        };
        if len == 0 {
            return Err(damaged());
        }
        if self.block == Block::Stored {
            // At least one bit has to be left out.
            bits.refill();
            bits.skip(1);
            let from = bits.byte_position();
            let recent = bits.bytes(from, 12).ok_or_else(too_short)?;
            for (distance, bytes) in self.recent.iter_mut().zip(recent.as_chunks().0) {
                *distance = u32::from_le_bytes(*bytes);
            }
            bits.seek(from + 12);
            self.is_odd = len % 2 == 1;
            return Ok(());
        }

        if self.block == Block::Aligned {
            bits.refill();
            let lengths = [(); 8].map(|()| bits.take(3) as u8);
            self.aligned.set(&lengths).map_err(|_| damaged())?;
        }
        let (literals, matches) = self.main_lengths.split_at_mut(256);
        read_lengths(bits, literals)?;
        read_lengths(bits, matches)?;
        read_lengths(bits, &mut self.length_lengths)?;
        self.main.set(&self.main_lengths).map_err(|_| damaged())?;
        // This one is empty if there are only short matches.
        let length = self.length.set(&self.length_lengths);
        length.map_err(|_| damaged())
    }

    /// Unpack compressed data until `out` is full.
    fn symbols<const ALIGNED: bool>(
        &mut self,
        bits: &mut WordBits<'_>,
        out: &mut [u8],
        mut at: usize,
    ) -> Result<()> {
        let mut recent = self.recent;
        while at < out.len() {
            bits.refill();
            let (mut symbol, len) = self.main.find(bits.peek()).ok_or_else(damaged)?;
            bits.skip(len);
            if symbol < 256 {
                out[at] = symbol as u8;
                at += 1;
                // There are at least 32 bits left, enough for two more codes.
                if at == out.len() {
                    break;
                }
                let len;
                (symbol, len) = self.main.find(bits.peek()).ok_or_else(damaged)?;
                bits.skip(len);
                if symbol < 256 {
                    out[at] = symbol as u8;
                    at += 1;
                    continue;
                }
                bits.refill();
            }

            let mut len = symbol % 8 + 2;
            if len == 9 {
                let (more, code_len) = self.length.find(bits.peek()).ok_or_else(damaged)?;
                bits.skip(code_len);
                len += more;
                bits.refill();
            }
            // There are at least 32 bits, and no more than 21 are needed.
            let slot = (symbol - 256) / 8;
            let distance = if let Some(distance) = recent.get(slot) {
                let distance = *distance;
                recent[slot] = recent[0];
                distance
            } else {
                let extra = u32::from(EXTRA_BITS[slot % 64]);
                let more = if ALIGNED && extra >= 3 {
                    let high = bits.take(extra - 3) << 3;
                    let (low, code_len) = self.aligned.find(bits.peek()).ok_or_else(damaged)?;
                    bits.skip(code_len);
                    high + low as u32
                } else {
                    bits.take(extra)
                };
                recent[2] = recent[1];
                recent[1] = recent[0];
                DISTANCES[slot % 64] + more - 2
            };
            recent[0] = distance;
            let distance = distance as usize;
            if distance.wrapping_sub(1) >= at.min(self.window) || len > out.len() - at {
                return Err(damaged());
            }
            repeat(out, at, distance, len);
            at += len;
        }
        self.recent = recent;
        Ok(())
    }
}

fn too_short() -> Error {
    Error::truncated("the LZX data ends too early")
}

/// Read the lengths of a code that are given as changes.
fn read_lengths(bits: &mut WordBits<'_>, lengths: &mut [u8]) -> Result<()> {
    let mut code = PrefixCode::<64>::new();
    let mut own_lengths = [0; 20];
    for lengths in own_lengths.as_chunks_mut::<5>().0 {
        bits.refill();
        *lengths = lengths.map(|_| bits.take(4) as u8);
    }
    code.set(&own_lengths).map_err(|_| damaged())?;
    let symbol = |bits: &mut WordBits<'_>| {
        let (symbol, len) = code.find(bits.peek()).ok_or_else(damaged)?;
        bits.skip(len);
        Ok::<_, Error>(symbol)
    };

    let changed = |old: u8, change: usize| ((usize::from(old) + 17 - change) % 17) as u8;
    let mut at = 0;
    while at < lengths.len() {
        // Enough for two symbols and five more bits.
        bits.refill();
        let change = symbol(bits)?;
        let (count, value) = match change {
            0..=16 => {
                lengths[at] = changed(lengths[at], change);
                at += 1;
                continue;
            }
            17 => (4 + bits.take(4), 0),
            18 => (20 + bits.take(5), 0),
            _ => {
                let count = 4 + bits.take(1);
                let change = symbol(bits)?;
                if change > 16 {
                    return Err(damaged());
                }
                (count, changed(lengths[at], change))
            }
        };
        let end = at + count as usize;
        lengths.get_mut(at..end).ok_or_else(damaged)?.fill(value);
        at = end;
    }
    Ok(())
}

/// Turn the addresses of called functions back into distances. `start` is the position
/// of the data within the file, whose size is claimed to be `file_size`.
fn restore_calls(data: &mut [u8], start: i32, file_size: i32) {
    const CALL: u8 = 0xe8;
    let end = data.len().saturating_sub(10);
    let mut at = 0;
    while let Some(found) = data[..end].get(at..).and_then(|rest| position(rest, CALL)) {
        at += found;
        let Some(operand) = data[at + 1..].first_chunk_mut::<4>() else {
            return;
        };
        let here = start + at as i32;
        let target = i32::from_le_bytes(*operand);
        if target >= -here && target < file_size {
            let distance = if target >= 0 {
                target - here
            } else {
                target + file_size
            };
            *operand = distance.to_le_bytes();
        }
        at += 5;
    }
}

/// The index of the first `wanted` byte.
fn position(data: &[u8], wanted: u8) -> Option<usize> {
    const WIDTH: usize = 32;
    let (chunks, _) = data.as_chunks::<WIDTH>();
    // Compilers turn this into a few instructions for a whole chunk.
    let is_in = |chunk: &[u8; WIDTH]| chunk.iter().fold(false, |found, &b| found | (b == wanted));
    let start = WIDTH * chunks.iter().take_while(|chunk| !is_in(chunk)).count();
    let found = data[start..].iter().position(|&byte| byte == wanted)?;
    Some(start + found)
}

/// What the header of a stream says about calls, if anything.
#[derive(Debug, Clone, Copy, Default)]
struct Calls {
    /// `None` until the header has been read, 0 if there is nothing to do.
    file_size: Option<i32>,
}

impl Calls {
    fn read_header(&mut self, bits: &mut WordBits<'_>) {
        if self.file_size.is_none() {
            bits.refill();
            let size = if bits.take(1) == 1 { bits.take(32) } else { 0 };
            self.file_size = Some(size as i32);
        }
    }

    fn are_translated(self, position: u64) -> bool {
        position < 32768 * FRAME_LEN as u64 && self.file_size.is_some_and(|size| size != 0)
    }

    /// `position` is that of `frame` within the stream.
    fn restore(self, frame: &mut [u8], position: u64) {
        if self.are_translated(position) {
            restore_calls(frame, position as i32, self.file_size.unwrap_or(0));
        }
    }
}

/// Unpacks a CAB folder.
#[derive(Debug)]
pub struct Decoder {
    state: State,
    calls: Calls,
    history: History,
    position: u64,
    /// The last frame with its calls restored.
    frame: Vec<u8>,
}

impl Decoder {
    /// The window has 2 to the power of `window_bits` bytes, from 15 to 21.
    pub fn new(window_bits: u32) -> Result<Self> {
        let state = State::new(window_bits, false)?;
        Ok(Decoder {
            calls: Calls::default(),
            history: History::new(state.window),
            state,
            position: 0,
            frame: Vec::new(),
        })
    }

    /// How much memory a decoder needs.
    pub fn memory(window_bits: u32) -> u64 {
        History::memory(1 << window_bits.min(MAX_WINDOW_BITS))
    }

    /// Unpack the next `len` bytes, which are a frame or, at the end, less. Returns them, and
    /// how much of the input has been used: some compressors leave the last byte for the next
    /// frame.
    pub fn frame(&mut self, input: &[u8], len: usize) -> Result<(&[u8], usize)> {
        if len > FRAME_LEN {
            return Err(damaged());
        }
        let mut bits = WordBits::new(input);
        self.calls.read_header(&mut bits);
        let (out, start) = self.history.extend(len);
        self.state.unpack(&mut bits, out, start)?;
        bits.align();
        let used = bits.byte_position().min(input.len());
        let position = self.position;
        self.position += len as u64;

        let frame = self.history.last(len);
        if !self.calls.are_translated(position) {
            return Ok((frame, used));
        }
        // Matches refer to the data as it was before.
        self.frame.clear();
        self.frame.extend_from_slice(frame);
        self.calls.restore(&mut self.frame, position);
        Ok((&self.frame, used))
    }
}

/// Unpack the part of a CHM section that begins at `position`, where the compressor has begun
/// all over again, and has `len` bytes.
pub fn unpack_interval(
    window_bits: u32,
    input: &[u8],
    position: u64,
    len: usize,
) -> Result<Vec<u8>> {
    let mut state = State::new(window_bits, false)?;
    let mut calls = Calls::default();
    let mut bits = WordBits::new(input);
    calls.read_header(&mut bits);
    let mut out = vec![0; len];
    let mut start = 0;
    while start < len {
        let end = len.min(start + FRAME_LEN);
        state.unpack(&mut bits, &mut out[..end], start)?;
        bits.align();
        start = end;
    }
    for (index, frame) in out.chunks_mut(FRAME_LEN).enumerate() {
        calls.restore(frame, position + (index * FRAME_LEN) as u64);
    }
    Ok(out)
}

/// Unpacks chunks of WIM images.
#[derive(Debug)]
pub struct ChunkDecoder(State);

impl ChunkDecoder {
    /// For an image with chunks of 2 to the power of `chunk_bits` bytes, from 15 to 21.
    pub fn new(chunk_bits: u32) -> Result<Self> {
        Ok(ChunkDecoder(State::new(chunk_bits, true)?))
    }

    /// Unpack a chunk, which has to fill `out`.
    pub fn unpack(&mut self, input: &[u8], out: &mut [u8]) -> Result<()> {
        self.0.reset();
        self.0.unpack(&mut WordBits::new(input), out, 0)?;
        restore_calls(out, 0, IMAGE_FILE_SIZE);
        Ok(())
    }
}
