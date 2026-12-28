//! Turning decoded bytes back into the original data.
//!
//! The decoded data of a block starts with a byte that is 0 if nothing else has
//! to be done, or 1 if a PCOMP program with a 16 bit length follows. The program
//! gets every further byte and finally, at the end of each segment, a -1.
//!
//! Interpreting a program costs dozens of steps per byte. The programs written
//! by zpaq are therefore recognised and replaced by the functions below, which do
//! the same.

use babydeer_core::{Error, Result};

use super::{
    coder::{Decoder, Input},
    method::{Kind, Transform, recognise},
    vm::{Budget, Machine, Stop},
};

/// The decoded bytes of a segment, fetched in chunks.
#[derive(Debug)]
pub struct Coded {
    pub input: Input,
    pub decoder: Decoder,
    pub budget: Budget,
    buf: Vec<u8>,
    at: usize,
    ended: bool,
}

impl Coded {
    pub fn new(input: Input, decoder: Decoder, budget: Budget) -> Self {
        Coded {
            input,
            decoder,
            budget,
            buf: Vec::new(),
            at: 0,
            ended: false,
        }
    }

    pub fn start_segment(&mut self) {
        self.buf.clear();
        self.at = 0;
        self.ended = false;
    }

    /// The bytes at hand, at least one unless the segment has ended.
    fn chunk(&mut self) -> Result<&[u8]> {
        if self.at == self.buf.len() && !self.ended {
            // A model needs a while for each byte, copying is quick.
            let count = match self.decoder {
                Decoder::Stored { .. } => 1 << 16,
                Decoder::Modelled { .. } => 1 << 12,
            };
            self.buf.clear();
            self.at = 0;
            self.ended =
                !self
                    .decoder
                    .read(&mut self.input, &mut self.buf, count, &mut self.budget)?;
            self.budget.earn(self.buf.len() as u64);
        }
        Ok(&self.buf[self.at..])
    }

    fn consume(&mut self, count: usize) {
        self.at += count;
    }

    fn next(&mut self) -> Result<Option<u8>> {
        if let Some(&byte) = self.buf.get(self.at) {
            self.at += 1;
            return Ok(Some(byte));
        }
        let byte = self.chunk()?.first().copied();
        self.at += usize::from(byte.is_some());
        Ok(byte)
    }
}

#[derive(Debug)]
pub enum PostProcessor {
    Pass,
    BitLz(BitLz),
    ByteLz(ByteLz),
    Bwt(Bwt),
    E8e9(E8e9),
    Program(Box<Machine>, Phase),
}

/// What an interpreted program is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Waiting,
    /// Interrupted while it was working on a byte.
    Running,
    /// The same, but the byte was the end of the segment.
    Ending,
}

impl PostProcessor {
    /// Read what precedes the data in the first segment of a block. The header of
    /// the block gives the sizes of the memory a program uses.
    pub fn new(coded: &mut Coded, h_bits: u8, m_bits: u8) -> Result<Self> {
        let end = || Error::corrupt("a segment has no post-processing type");
        match coded.next()?.ok_or_else(end)? {
            0 => return Ok(PostProcessor::Pass),
            1 => {}
            _ => return Err(Error::corrupt("unknown post-processing type")),
        }
        let mut len = [0; 2];
        for byte in &mut len {
            *byte = coded.next()?.ok_or_else(end)?;
        }
        let mut program = Vec::new();
        for _ in 0..u16::from_le_bytes(len) {
            program.push(coded.next()?.ok_or_else(end)?);
        }
        if program.is_empty() {
            return Err(Error::corrupt("a post-processing program is empty"));
        }
        let Some(Transform { kind, e8e9 }) = recognise(&program) else {
            let machine = Box::new(Machine::new(&program, h_bits, m_bits)?);
            return Ok(PostProcessor::Program(machine, Phase::Waiting));
        };
        let max = 1usize.checked_shl(m_bits.into()).unwrap_or(usize::MAX);
        Ok(match kind {
            Kind::None => PostProcessor::E8e9(E8e9::default()),
            Kind::BitLz { low_bits } => PostProcessor::BitLz(BitLz {
                low_bits: low_bits.into(),
                e8e9,
                max,
                ..BitLz::default()
            }),
            Kind::ByteLz { min } => PostProcessor::ByteLz(ByteLz {
                min: min.into(),
                e8e9,
                max,
                ..ByteLz::default()
            }),
            Kind::Bwt { .. } => PostProcessor::Bwt(Bwt {
                e8e9,
                max,
                ..Bwt::default()
            }),
        })
    }

    /// Whether earlier output of the segment has to stay in the buffer.
    pub fn needs_history(&self) -> bool {
        matches!(self, PostProcessor::BitLz(_) | PostProcessor::ByteLz(_))
    }

    /// Append to `out`, which holds the output of the segment from `start` on,
    /// until its length reaches `goal` or the segment ends (`false`).
    pub fn read(
        &mut self,
        coded: &mut Coded,
        out: &mut Vec<u8>,
        start: usize,
        goal: usize,
    ) -> Result<bool> {
        match self {
            PostProcessor::Pass => {
                while out.len() < goal {
                    let chunk = coded.chunk()?;
                    if chunk.is_empty() {
                        return Ok(false);
                    }
                    out.extend_from_slice(chunk);
                    let n = chunk.len();
                    coded.consume(n);
                }
                Ok(true)
            }
            PostProcessor::BitLz(lz) => lz.read(coded, out, start, goal),
            PostProcessor::ByteLz(lz) => lz.read(coded, out, start, goal),
            PostProcessor::Bwt(bwt) => bwt.read(coded, out),
            PostProcessor::E8e9(filter) => filter.read(coded, out, goal),
            PostProcessor::Program(machine, phase) => loop {
                if *phase != Phase::Waiting {
                    let before = out.len();
                    let stop = machine.run(out, goal, &mut coded.budget)?;
                    coded.budget.earn((out.len() - before) as u64);
                    if stop == Stop::Paused {
                        return Ok(true);
                    }
                    if std::mem::replace(phase, Phase::Waiting) == Phase::Ending {
                        return Ok(false);
                    }
                }
                if out.len() >= goal {
                    return Ok(true);
                }
                let byte = coded.next()?;
                machine.start(byte.map_or(u32::MAX, u32::from));
                *phase = match byte {
                    Some(_) => Phase::Running,
                    None => Phase::Ending,
                };
            },
        }
    }
}

fn damaged() -> Error {
    Error::corrupt("the compressed data is damaged")
}

/// Repeat `len` bytes from `distance` bytes before the end of `out`.
fn copy_match(
    out: &mut Vec<u8>,
    start: usize,
    distance: usize,
    len: usize,
    max: usize,
) -> Result<()> {
    let produced = out.len() - start;
    if distance == 0 || distance > produced || len > max - produced {
        return Err(damaged());
    }
    let from = out.len() - distance;
    let mut left = len;
    while left > 0 {
        // What has been copied extends the source of overlapping matches.
        let n = left.min(out.len() - from);
        out.extend_from_within(from..from + n);
        left -= n;
    }
    Ok(())
}

/// LZ77 with codes of variable length, packed from the lowest bit up:
///
/// ```text
/// 00  n  literals             n uncompressed bytes
/// mm mmm n ll r q  (mm > 0)   match of length 4n + ll
/// ```
///
/// `n` is written as an interleaved Elias gamma code: the leading 1 is implied,
/// each further bit is preceded by a 1, and a 0 ends the number. `q` has
/// `8 mm + mmm - 8` bits and an implied leading 1, `r` has as many bits as the
/// block size exceeds 16 MiB. The distance is `(q << bits of r) + r - 2^bits + 1`.
#[derive(Debug, Default)]
pub struct BitLz {
    low_bits: u32,
    e8e9: bool,
    max: usize,
    bits: u64,
    count: u32,
    literals: usize,
}

impl BitLz {
    /// Have at least 56 bits, or all there are.
    #[inline]
    fn fill(&mut self, coded: &mut Coded) -> Result<()> {
        if let Some(word) = coded.buf.get(coded.at..).and_then(<[u8]>::first_chunk) {
            self.bits |= u64::from_le_bytes(*word) << self.count;
            let bytes = (63 - self.count) / 8;
            coded.at += bytes as usize;
            self.count += bytes * 8;
            return Ok(());
        }
        while self.count < 56 {
            let Some(byte) = coded.next()? else { break };
            self.bits |= u64::from(byte) << self.count;
            self.count += 8;
        }
        Ok(())
    }

    /// `None` at the end of the data; bits that are left over do not matter.
    #[inline]
    fn take(&mut self, coded: &mut Coded, bits: u32) -> Result<Option<u32>> {
        if self.count < bits {
            self.fill(coded)?;
            if self.count < bits {
                return Ok(None);
            }
        }
        let value = self.bits & ((1 << bits) - 1);
        self.bits >>= bits;
        self.count -= bits;
        Ok(Some(value as u32))
    }

    #[inline]
    fn number(&mut self, coded: &mut Coded) -> Result<Option<u32>> {
        let mut number = 1u32;
        loop {
            let Some(pair) = self.take(coded, 1)? else {
                return Ok(None);
            };
            if pair == 0 {
                return Ok(Some(number));
            }
            let Some(bit) = self.take(coded, 1)? else {
                return Ok(None);
            };
            if number >= 1 << 28 {
                return Err(damaged());
            }
            number = number * 2 + bit;
        }
    }

    /// A match as distance and length.
    fn code(&mut self, coded: &mut Coded, kind: u32) -> Result<Option<(usize, usize)>> {
        let Some(low) = self.take(coded, 3)? else {
            return Ok(None);
        };
        let Some(len) = self.number(coded)? else {
            return Ok(None);
        };
        self.fill(coded)?;
        let bits = kind * 8 + low - 8;
        let Some(rest) = self.take(coded, 2)? else {
            return Ok(None);
        };
        let Some(r) = self.take(coded, self.low_bits)? else {
            return Ok(None);
        };
        let Some(q) = self.take(coded, bits)? else {
            return Ok(None);
        };
        let q = (1 << bits | q) << self.low_bits;
        let distance = q + r + 1 - (1 << self.low_bits);
        Ok(Some((distance as usize, len as usize * 4 + rest as usize)))
    }

    fn read(
        &mut self,
        coded: &mut Coded,
        out: &mut Vec<u8>,
        start: usize,
        goal: usize,
    ) -> Result<bool> {
        while self.e8e9 || out.len() < goal {
            self.fill(coded)?;
            while self.literals > 0 {
                let n = self.literals.min(self.count as usize / 8);
                if n == 0 {
                    return Ok(self.end(out, start));
                }
                if n > self.max - (out.len() - start) {
                    return Err(damaged());
                }
                out.extend_from_slice(&self.bits.to_le_bytes()[..n]);
                // At most seven bytes are complete.
                self.bits >>= n * 8;
                self.count -= n as u32 * 8;
                self.literals -= n;
                self.fill(coded)?;
            }
            match self.take(coded, 2)? {
                None => return Ok(self.end(out, start)),
                Some(0) => match self.number(coded)? {
                    None => return Ok(self.end(out, start)),
                    Some(n) => self.literals = n as usize,
                },
                Some(kind) => match self.code(coded, kind)? {
                    None => return Ok(self.end(out, start)),
                    Some((distance, len)) => copy_match(out, start, distance, len, self.max)?,
                },
            }
        }
        Ok(true)
    }

    fn end(&mut self, out: &mut [u8], start: usize) -> bool {
        (self.bits, self.count, self.literals) = (0, 0, 0);
        if self.e8e9 {
            undo_e8e9(&mut out[start..], 0);
        }
        false
    }
}

/// LZ77 with codes made of bytes. The upper two bits of the first byte tell what
/// follows: 0 means one literal more than the lower six bits say, otherwise a
/// distance of 2 to 4 bytes, highest first and one less than it is, and the lower
/// six bits plus a minimum are the length of a match.
#[derive(Debug, Default)]
pub struct ByteLz {
    min: usize,
    e8e9: bool,
    max: usize,
    literals: usize,
}

impl ByteLz {
    fn read(
        &mut self,
        coded: &mut Coded,
        out: &mut Vec<u8>,
        start: usize,
        goal: usize,
    ) -> Result<bool> {
        while self.e8e9 || out.len() < goal {
            if self.literals > 0 {
                let chunk = coded.chunk()?;
                let n = chunk.len().min(self.literals);
                if n == 0 {
                    return Ok(self.end(out, start));
                }
                if n > self.max - (out.len() - start) {
                    return Err(damaged());
                }
                out.extend_from_slice(&chunk[..n]);
                coded.consume(n);
                self.literals -= n;
                continue;
            }
            let Some(code) = coded.next()? else {
                return Ok(self.end(out, start));
            };
            let len = usize::from(code & 63);
            if code < 64 {
                self.literals = len + 1;
                continue;
            }
            let mut distance = 0u32;
            for _ in 0..=code >> 6 {
                let Some(byte) = coded.next()? else {
                    return Ok(self.end(out, start));
                };
                distance = distance << 8 | u32::from(byte);
            }
            copy_match(out, start, distance as usize + 1, len + self.min, self.max)?;
        }
        Ok(true)
    }

    fn end(&mut self, out: &mut [u8], start: usize) -> bool {
        self.literals = 0;
        if self.e8e9 {
            undo_e8e9(&mut out[start..], 0);
        }
        false
    }
}

/// Burrows-Wheeler transform: the bytes in front of all sorted suffixes, a
/// placeholder in front of the complete text, and the position of the
/// placeholder in four bytes.
#[derive(Debug, Default)]
pub struct Bwt {
    e8e9: bool,
    max: usize,
    data: Vec<u8>,
}

impl Bwt {
    /// Everything is needed before the first byte is known.
    fn read(&mut self, coded: &mut Coded, out: &mut Vec<u8>) -> Result<bool> {
        self.data.clear();
        loop {
            let chunk = coded.chunk()?;
            if chunk.is_empty() {
                break;
            }
            if chunk.len() > self.max - self.data.len() {
                return Err(damaged());
            }
            self.data.extend_from_slice(chunk);
            let n = chunk.len();
            coded.consume(n);
        }
        let start = out.len();
        self.invert(out, &mut coded.budget)?;
        if self.e8e9 {
            undo_e8e9(&mut out[start..], 0);
        }
        Ok(false)
    }

    fn invert(&self, out: &mut Vec<u8>, budget: &mut Budget) -> Result<()> {
        let (last, index) = self.data.split_last_chunk().ok_or_else(damaged)?;
        let index = u32::from_le_bytes(*index) as usize;
        if index >= last.len() {
            return Err(damaged());
        }
        // Where the suffixes beginning with each byte start. The empty suffix
        // comes first.
        let mut places = [0u32; 256];
        for (i, &byte) in last.iter().enumerate() {
            if i != index {
                places[usize::from(byte)] += 1;
            }
        }
        let mut sum = 1;
        for place in &mut places {
            sum += std::mem::replace(place, sum);
        }
        // Rank of a suffix → rank of the one that is a byte shorter. In blocks up
        // to 16 MiB there is room for the byte itself, which saves a cache miss.
        let packed = last.len() <= 1 << 24;
        let mut next = vec![0u32; last.len()];
        for (i, &byte) in last.iter().enumerate() {
            if i != index {
                let place = &mut places[usize::from(byte)];
                next[*place as usize] = i as u32;
                *place += 1;
            }
        }
        if packed {
            for (link, &byte) in next.iter_mut().zip(last) {
                *link = *link << 8 | u32::from(byte);
            }
        }
        out.reserve(last.len() - 1);
        let mut at = index;
        // Each rank but that of the empty suffix has a successor and none has two
        // predecessors, so the chain always ends.
        let mut left = 0;
        while at != 0 {
            if left == 0 {
                budget.check_cancelled()?;
                left = 1 << 18;
            }
            left -= 1;
            if packed {
                at = (next[at] >> 8) as usize;
                out.push(next[at] as u8);
            } else {
                at = next[at] as usize;
                out.push(last[at]);
            }
        }
        Ok(())
    }
}

/// The E8E9 filter on its own.
#[derive(Debug, Default)]
pub struct E8e9 {
    /// The last bytes, which may still change.
    held: Vec<u8>,
    /// How many bytes came before them.
    position: u32,
}

impl E8e9 {
    fn read(&mut self, coded: &mut Coded, out: &mut Vec<u8>, goal: usize) -> Result<bool> {
        while out.len() < goal {
            let chunk = coded.chunk()?;
            if chunk.is_empty() {
                out.append(&mut self.held);
                self.position = 0;
                return Ok(false);
            }
            let start = out.len();
            out.append(&mut self.held);
            out.extend_from_slice(chunk);
            let n = chunk.len();
            coded.consume(n);
            let done = undo_e8e9(&mut out[start..], self.position);
            self.held = out.split_off(start + done);
            self.position = self.position.wrapping_add(done as u32);
        }
        Ok(true)
    }
}

/// Make the operands of x86 calls and jumps relative again. `position` is that of
/// the first byte. Returns how many bytes are final; the last four are not if more
/// data follows.
fn undo_e8e9(data: &mut [u8], position: u32) -> usize {
    let count = data.len().saturating_sub(4);
    let mut at = 0;
    while let Some(skip) = data[at..count].iter().position(|&b| b & 0xfe == 0xe8) {
        at += skip;
        if let Some([_, a, b, c, d]) = data.get_mut(at..at + 5)
            && d.wrapping_add(1) & 0xfe == 0
        {
            let target = u32::from_le_bytes([*a, *b, *c, 0]);
            let relative = target.wrapping_sub(position.wrapping_add(at as u32));
            [*a, *b, *c, _] = relative.to_le_bytes();
        }
        at += 1;
    }
    count
}
