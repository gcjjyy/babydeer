//! The methods of ACE 1.0 and 2.0.
//!
//! | number | name    | what it does                                           |
//! |--------|---------|--------------------------------------------------------|
//! | 0      | stored  | nothing                                                |
//! | 1      | LZ77    | ACE 1.0: copies and bytes with Huffman codes, see [`lz77`] |
//! | 2      | blocked | ACE 2.0: changes between eight modes within a file     |
//!
//! Compressed data is a sequence of little-endian words of 32 bits, whose bits are used
//! from the highest to the lowest.
//!
//! **Modes.** Method 2 begins with LZ77. All modes use the same stream of bits, and each
//! has a symbol that announces another one:
//!
//! ```text
//! 8 bits   number of the mode
//! mode 1:  8 bits distance, 17 bits length
//! mode 2:  8 bits, 0 if instructions have operands of 16 bits
//! ```
//!
//! | mode   | data                                                              |
//! |--------|-------------------------------------------------------------------|
//! | 0      | LZ77                                                              |
//! | 1      | LZ77, then differences are added up and the bytes put in order: the original is a table with rows of `distance` bytes, stored column after column |
//! | 2      | LZ77, then the targets of x86 calls and jumps are made relative   |
//! | 3 to 6 | sound with 8 or 16 bits, or with 32 bits in two ways, see [`sound`] |
//! | 7      | pictures, see [`picture`]                                         |
//!
//! Copies refer to what LZ77 has produced, before the changes of modes 1 and 2, and to
//! the content of stored files, sound and pictures. In a solid archive they reach back
//! into the files before. Everything else starts again with each file.
//!
//! This is a port of the decompression engine of acefile 0.6.15 by Daniel Roethlisberger,
//! <https://github.com/droe/acefile>, which has the following licence.

// Copyright (c) 2017-2026, Daniel Roethlisberger and contributors.
// All rights reserved.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions
// are met:
//
// 1. Redistributions of source code must retain the above copyright
//    notice, this list of conditions, and the following disclaimer.
//
// 2. Redistributions in binary form must reproduce the above copyright
//    notice, this list of conditions and the following disclaimer in the
//    documentation and/or other materials provided with the distribution.
//
// THIS SOFTWARE IS PROVIDED BY THE AUTHOR ``AS IS'' AND ANY EXPRESS OR
// IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES
// OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED.
// IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY DIRECT, INDIRECT,
// INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT
// NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
// THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF
// THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

mod lz77;
mod picture;
mod sound;
mod tree;
mod window;

use std::{
    fmt,
    io::{self, Read},
    mem,
};

use babydeer_core::Error;

pub use self::window::Window;
use self::{lz77::Lz77, picture::Picture, sound::Sound, tree::Tree};
use crate::lzh::BitReader;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Stored,
    Lz77,
    Blocked,
}

/// How much is unpacked before it is handed out. Rows of pictures and tables may be
/// longer.
const PIECE: usize = 64 * 1024;

fn corrupt(message: &'static str) -> io::Error {
    Error::corrupt(message).into()
}

/// An error if more bits were used than there are.
#[inline(always)]
fn check_end<R: Read>(input: &BitReader<R>) -> io::Result<()> {
    if input.is_exhausted() {
        return Err(Error::truncated("the compressed data ends too early").into());
    }
    Ok(())
}

/// Turns words of 32 bits around, so that their highest bits come first.
struct Words<R> {
    inner: R,
    /// Comes after the words that were read before it.
    error: Option<io::Error>,
}

impl<R: Read> Read for Words<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(error) = self.error.take() {
            return Err(error);
        }
        let (words, _) = buf.as_chunks_mut::<4>();
        let bytes = words.as_flattened_mut();
        let mut filled = 0;
        while filled < bytes.len() {
            match self.inner.read(&mut bytes[filled..]) {
                Ok(0) => {
                    // The last word may be incomplete.
                    let end = filled.next_multiple_of(4);
                    bytes[filled..end].fill(0);
                    filled = end;
                    break;
                }
                Ok(n) => filled += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if filled < 4 => return Err(e),
                Err(e) => {
                    self.error = Some(e);
                    break;
                }
            }
        }
        let count = filled / 4;
        for word in &mut words[..count] {
            word.reverse();
        }
        Ok(count * 4)
    }
}

/// Unpacks a file of known size.
///
/// Everything that comes before damaged data is delivered before the error.
pub struct Decoder<R> {
    source: Source<R>,
    window: Window,
    /// The number of bytes in `window` before those of this file.
    start: u64,
    size: u64,
    /// How much is still to be unpacked.
    left: u64,
    /// Finished data, of which `taken` bytes were handed out.
    out: Vec<u8>,
    taken: usize,
    /// What stopped the decoder.
    error: Option<io::Error>,
    stopped: bool,
}

enum Source<R> {
    Stored(R),
    Packed(BitReader<Words<R>>, Box<Unpacker>),
}

impl<R> fmt::Debug for Decoder<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Decoder")
            .field("size", &self.size)
            .field("left", &self.left)
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl<R: Read> Decoder<R> {
    /// The `window` is that of the file before in a solid archive, otherwise a new one.
    pub fn new(method: Method, input: R, size: u64, window: Window) -> Self {
        let source = match method {
            Method::Stored => Source::Stored(input),
            Method::Lz77 | Method::Blocked => {
                let words = Words {
                    inner: input,
                    error: None,
                };
                let unpacker = Unpacker {
                    is_blocked: method == Method::Blocked,
                    mode: Mode::Lz77,
                    next: None,
                    lz77: Lz77::new(),
                    sum: 0,
                    held: Vec::new(),
                };
                Source::Packed(BitReader::new(words), Box::new(unpacker))
            }
        };
        Decoder {
            source,
            start: window.total(),
            window,
            size,
            left: size,
            out: Vec::new(),
            taken: 0,
            error: None,
            stopped: false,
        }
    }

    /// The window for the next file. If this one was not unpacked to its end, there are
    /// zeros in place of the rest. A later file will still be correct unless it refers
    /// to them, which its checksum shows.
    pub fn into_window(mut self) -> Window {
        let done = self.window.total().wrapping_sub(self.start);
        self.window.skip(self.size.saturating_sub(done));
        self.window
    }

    /// Unpack a piece to `out`.
    fn unpack(&mut self) -> io::Result<()> {
        match &mut self.source {
            Source::Stored(input) => {
                self.out.resize(self.left.min(PIECE as u64) as usize, 0);
                let result = input.read(&mut self.out);
                let n = *result.as_ref().unwrap_or(&0);
                self.out.truncate(n);
                self.window.append(&self.out);
                match result {
                    Ok(0) => Err(Error::truncated("the stored data ends too early").into()),
                    Err(e) if e.kind() != io::ErrorKind::Interrupted => Err(e),
                    _ => Ok(()),
                }
            }
            Source::Packed(input, unpacker) => {
                let position = self.size - self.left;
                unpacker.run(input, &mut self.window, position, self.left, &mut self.out)
            }
        }
    }
}

impl<R: Read> Read for Decoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            let ready = &self.out[self.taken..];
            if !ready.is_empty() {
                let n = ready.len().min(buf.len());
                buf[..n].copy_from_slice(&ready[..n]);
                self.taken += n;
                return Ok(n);
            }
            if let Some(error) = self.error.take() {
                self.stopped = true;
                return Err(error);
            }
            if self.left == 0 || self.stopped {
                return Ok(0);
            }
            self.out.clear();
            self.taken = 0;
            self.error = self.unpack().err();
            // Differences may be stored for more than the rest of the file.
            let len = self.left.min(self.out.len() as u64);
            self.out.truncate(len as usize);
            self.left -= len;
        }
    }
}

/// An announcement of another mode.
#[derive(Debug, Clone, Copy)]
enum Record {
    Lz77,
    Differences { distance: usize, len: usize },
    Program { is_32_bit: bool },
    Sound(usize),
    Picture,
}

impl Record {
    fn read<R: Read>(input: &mut BitReader<R>) -> io::Result<Record> {
        let record = match input.bits(8)? {
            0 => Record::Lz77,
            1 => {
                let distance = input.bits(8)? as usize;
                let len = input.bits(17)? as usize;
                if distance == 0 || distance > len {
                    return Err(corrupt("the size of a table is wrong"));
                }
                Record::Differences { distance, len }
            }
            2 => Record::Program {
                is_32_bit: input.bits(8)? != 0,
            },
            number @ 3..=6 => Record::Sound(number as usize - 3),
            7 => Record::Picture,
            _ => return Err(corrupt("unknown kind of compressed data")),
        };
        check_end(input)?;
        Ok(record)
    }
}

/// A mode and what it has to remember.
enum Mode {
    Lz77,
    Differences { distance: usize, len: usize },
    Program { is_32_bit: bool },
    Sound(Box<Sound>),
    Picture(Box<Picture>),
}

struct Unpacker {
    /// Whether other modes than LZ77 are allowed.
    is_blocked: bool,
    mode: Mode,
    /// What comes after the current mode.
    next: Option<Record>,
    lz77: Lz77,
    /// The sum of all differences.
    sum: u8,
    /// The last bytes of a program, which may be the beginning of an instruction.
    held: Vec<u8>,
}

impl Unpacker {
    /// Unpack a piece to `out`, which is empty. It belongs at `position` in the file, of
    /// which `left` bytes are missing.
    fn run<R: Read>(
        &mut self,
        input: &mut BitReader<R>,
        window: &mut Window,
        position: u64,
        left: u64,
        out: &mut Vec<u8>,
    ) -> io::Result<()> {
        if let Some(next) = self.next.take() {
            self.begin(next, input)?;
        }
        out.append(&mut self.held);
        let missing = usize::try_from(left).unwrap_or(usize::MAX) - out.len();
        match &mut self.mode {
            Mode::Lz77 | Mode::Program { .. } => {
                let start = window.reserve(missing.min(PIECE));
                let goal = start + missing.min(PIECE);
                let limit = start.saturating_add(missing);
                let result = self.lz77.run(input, window, goal, limit);
                out.extend_from_slice(window.since(start));
                if let Mode::Program { is_32_bit } = self.mode {
                    let done = make_relative(out, position, is_32_bit);
                    if (out.len() as u64) < left {
                        self.held.extend(out.drain(done..));
                    }
                }
                self.next = result?;
                if self.next.is_some() && !self.is_blocked {
                    return Err(corrupt("a file of ACE 1.0 has data of ACE 2.0"));
                }
            }
            &mut Mode::Differences { distance, len } => {
                let start = window.reserve(len);
                let end = start + len;
                while window.position() < end {
                    let next = self.lz77.run(input, window, end, end)?;
                    if next.is_some() {
                        if self.next.is_some() {
                            return Err(corrupt("a table has two kinds of data after it"));
                        }
                        self.next = next;
                        if window.position() == start {
                            return Ok(());
                        }
                    }
                }
                let sums: Vec<u8> = window
                    .since(start)
                    .iter()
                    .map(|&difference| {
                        self.sum = self.sum.wrapping_add(difference);
                        self.sum
                    })
                    .collect();
                let column_len = len / distance;
                for row in 0..column_len {
                    out.extend(sums[row..].iter().step_by(column_len));
                }
            }
            Mode::Sound(sound) => {
                let start = window.reserve(missing.min(PIECE));
                let goal = start + missing.min(PIECE);
                let result = sound.run(input, window, goal);
                out.extend_from_slice(window.since(start));
                self.next = result?;
            }
            Mode::Picture(picture) => {
                let goal = missing.min(PIECE);
                let mut done = 0;
                while done < goal {
                    if !input.bit()? {
                        self.next = Some(Record::read(input)?);
                        break;
                    }
                    let row = picture.row(input)?;
                    let row = &row[..row.len().min(missing - done)];
                    window.append(row);
                    out.extend_from_slice(row);
                    done += row.len();
                }
            }
        }
        Ok(())
    }

    fn begin<R: Read>(&mut self, next: Record, input: &mut BitReader<R>) -> io::Result<()> {
        match (next, &mut self.mode) {
            // More of the same continues with what was learned.
            (Record::Sound(kind), Mode::Sound(sound)) if sound.kind() == kind => sound.restart(),
            (Record::Picture, Mode::Picture(_)) => {}

            (Record::Lz77, mode) => *mode = Mode::Lz77,
            (Record::Differences { distance, len }, mode) => {
                *mode = Mode::Differences { distance, len };
            }
            (Record::Program { is_32_bit }, mode) => *mode = Mode::Program { is_32_bit },
            (Record::Sound(kind), mode) => *mode = Mode::Sound(Box::new(Sound::new(kind))),
            (Record::Picture, mode) => *mode = Mode::Picture(Box::new(Picture::new(input)?)),
        }
        Ok(())
    }
}

/// Undo what was done to x86 programs to make them easier to compress: the targets of
/// calls (E8) and jumps (E9) were replaced by their position in the file, so that all
/// calls of a function look the same.
///
/// Returns how much is finished. At most 4 bytes are not, because an instruction may go
/// on in the next piece.
fn make_relative(data: &mut [u8], position: u64, is_32_bit: bool) -> usize {
    let mut i = 0;
    while let Some([opcode, operand @ ..]) = data[i..].first_chunk_mut::<5>() {
        // Only the lower 16 or 32 bits matter.
        let here = position.wrapping_add(i as u64) as u32;
        let [a, b, ..] = *operand;
        i += match opcode {
            0xe8 if is_32_bit => {
                *operand = u32::from_le_bytes(*operand)
                    .wrapping_sub(here)
                    .to_le_bytes();
                5
            }
            // Jumps always have 16 bits.
            0xe8 | 0xe9 => {
                let target = u16::from_le_bytes([a, b]).wrapping_sub(here as u16);
                operand[..2].copy_from_slice(&target.to_le_bytes());
                3
            }
            _ => 1,
        };
    }
    i
}

/// Unpack a comment, which has a method of its own. If it is damaged, the result is what
/// comes before the damage.
///
/// ```text
/// 15 bits  size
/// code     as in LZ77; symbols of 256 and more copy (symbol - 254) bytes
/// ```
///
/// There are no distances. A copy starts where the last two bytes had the same sum
/// before.
pub fn unpack_comment(packed: &[u8]) -> Vec<u8> {
    let mut comment = Vec::new();
    // Nobody wants to miss the archive because of its comment.
    let _ = read_comment(packed, &mut comment);
    comment
}

fn read_comment(packed: &[u8], comment: &mut Vec<u8>) -> io::Result<()> {
    let mut input = BitReader::new(Words {
        inner: packed,
        error: None,
    });
    let size = input.bits(15)? as usize;
    let code = Tree::read(&mut input, lz77::MAX_BITS, lz77::MAIN_SYMBOLS)?;
    let mut places = [0; 511];
    while comment.len() < size {
        let place = match comment[..] {
            [.., a, b] => {
                let place = &mut places[usize::from(a) + usize::from(b)];
                mem::replace(place, comment.len())
            }
            _ => 0,
        };
        input.refill()?;
        let symbol = code.decode(&mut input)?;
        check_end(&input)?;
        match u8::try_from(symbol) {
            Ok(byte) => comment.push(byte),
            Err(_) => {
                for i in place..place + symbol - 254 {
                    let byte = comment.get(i).copied();
                    comment.push(byte.ok_or_else(|| corrupt("a copy has no source"))?);
                }
            }
        }
    }
    comment.truncate(size);
    Ok(())
}
