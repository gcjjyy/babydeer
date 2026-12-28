//! Packing on several threads.

use std::{
    fmt,
    io::{self, Write},
};

use babydeer_core::{Error, Result, parallel::OrderedPool};
use bzip2::{Action, Compress, Compression, Status};

use super::{BLOCK_MAGIC, END_MAGIC, LEVEL_SIZE, MAGIC_BITS, combine};

/// Unused space at the end of the blocks that the program `bzip2` makes.
const RESERVE: usize = 19;

/// How hard to try before switching to the slower but steady sorting algorithm. The
/// default of the program `bzip2`, whose results depend on it.
const WORK_FACTOR: u32 = 30;

/// A single block has this in front of it when it is packed on its own.
const HEADER_LEN: usize = 4;

/// Writes one bzip2 stream to `output`, packing on up to `threads` threads. Nothing is
/// complete before [`finish`](Encoder::finish).
///
/// The output is the same as that of the program `bzip2`.
pub struct Encoder<W> {
    output: BitWriter<W>,
    level: usize,
    threads: usize,
    /// Started with the second block; most files have only one.
    pool: Option<OrderedPool<Vec<u8>, Packed>>,
    block: Vec<u8>,
    cutter: Cutter,
    checksum: u32,
}

/// The bits of a block, beginning with a whole byte.
struct Packed {
    data: Vec<u8>,
    bits: u64,
    checksum: u32,
}

impl<W> fmt::Debug for Encoder<W> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Encoder")
            .field("level", &self.level)
            .field("threads", &self.threads)
            .finish_non_exhaustive()
    }
}

impl<W: Write> Encoder<W> {
    /// `level` is the size of the blocks in units of 100,000 bytes, from 1 to 9.
    pub fn new(output: W, level: u8, threads: usize) -> Self {
        let level = level.clamp(1, 9);
        let mut output = BitWriter::new(output);
        output.data.extend([b'B', b'Z', b'h', b'0' + level]);
        Encoder {
            output,
            level: level.into(),
            threads,
            pool: None,
            block: Vec::new(),
            cutter: Cutter::new(level.into()),
            checksum: 0,
        }
    }

    /// Pack what is left and return the output.
    pub fn finish(mut self) -> Result<W> {
        if !self.block.is_empty() {
            self.end_block(true)?;
        }
        while let Some(packed) = self.pool.as_mut().and_then(OrderedPool::next) {
            self.join(&packed?)?;
        }
        self.output.write(END_MAGIC, MAGIC_BITS as u32);
        self.output.write(self.checksum.into(), 32);
        self.output.finish()
    }

    fn end_block(&mut self, is_last: bool) -> Result<()> {
        let block = std::mem::take(&mut self.block);
        let level = self.level;
        if self.threads <= 1 || (is_last && self.pool.is_none()) {
            let packed = pack(&block, level)?;
            return self.join(&packed);
        }
        let pool = self.pool.get_or_insert_with(|| {
            OrderedPool::new(self.threads, move |block: Vec<u8>| pack(&block, level))
        });
        let mut done = Vec::new();
        while pool.is_full() {
            done.extend(pool.next().transpose()?);
        }
        pool.submit(block);
        while let Some(packed) = pool.try_next() {
            done.push(packed?);
        }
        done.iter().try_for_each(|packed| self.join(packed))
    }

    fn join(&mut self, packed: &Packed) -> Result<()> {
        self.checksum = combine(self.checksum, packed.checksum);
        self.output.append(&packed.data, packed.bits)
    }
}

impl<W: Write> Write for Encoder<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let (taken, is_full) = self.cutter.take(buf);
        self.block.extend_from_slice(&buf[..taken]);
        if is_full {
            self.end_block(false)?;
        }
        if taken == 0 && is_full {
            // The first byte begins a new block. Taking nothing would mean that nothing
            // can be written any more.
            return self.write(buf);
        }
        Ok(taken)
    }

    /// Does nothing: flushing would make the output depend on when it happens.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Finds out where the program `bzip2` begins a new block: as soon as the bytes are
/// too many after the first run-length coding. A run counts when it is over, which
/// becomes clear with the next byte, and that one belongs to the next block.
struct Cutter {
    max: usize,
    /// Size of the block after the run-length coding, without the current run.
    len: usize,
    last: u8,
    run: usize,
}

/// After four bytes of a run follows the number of further ones, in one byte.
const LONGEST_RUN: usize = 255;

impl Cutter {
    fn new(level: usize) -> Self {
        Cutter {
            max: level * LEVEL_SIZE - RESERVE,
            len: 0,
            last: 0,
            run: 0,
        }
    }

    /// How many bytes of `data` go into the current block, and whether it is full
    /// then.
    fn take(&mut self, data: &[u8]) -> (usize, bool) {
        for (i, byte) in data.iter().enumerate() {
            if self.run == 0 {
                (self.last, self.run) = (*byte, 1);
            } else if *byte == self.last && self.run < LONGEST_RUN {
                self.run += 1;
            } else {
                self.len += if self.run < 4 { self.run } else { 5 };
                if self.len >= self.max {
                    (self.len, self.run) = (0, 0);
                    return (i, true);
                }
                (self.last, self.run) = (*byte, 1);
            }
        }
        (data.len(), false)
    }
}

/// Pack data that fits into a single block.
fn pack(data: &[u8], level: usize) -> Result<Packed> {
    let failed = || Error::internal("bzip2 failed");
    let mut encoder = Compress::new(Compression::new(level as u32), WORK_FACTOR);
    // Data that cannot be packed grows by less than one percent.
    let mut out = Vec::with_capacity(data.len() + data.len() / 64 + 1024);
    loop {
        let rest = &data[encoder.total_in() as usize..];
        let status = encoder.compress_vec(rest, &mut out, Action::Finish);
        match status.map_err(|_| failed())? {
            Status::StreamEnd => break,
            _ => out.reserve(data.len() / 4 + 1024),
        }
    }
    // Between the header and the end lies the block. As there is no other one, its
    // checksum is that of the stream. Up to seven bits of padding follow.
    let word = |at: usize| -> Option<u128> {
        let bytes = out.get(at..at + 11)?;
        Some(
            bytes
                .iter()
                .fold(0, |word, byte| word << 8 | u128::from(*byte)),
        )
    };
    let start = word(HEADER_LEN).ok_or_else(failed)?;
    let checksum = (start >> 8) as u32;
    let end = out
        .len()
        .checked_sub(11)
        .and_then(word)
        .ok_or_else(failed)?;
    let expected = u128::from(END_MAGIC) << 32 | u128::from(checksum);
    let is_end = |padding: &u32| end >> padding & ((1 << 80) - 1) == expected;
    let padding = (0..8).find(is_end).ok_or_else(failed)?;
    if start >> 40 != u128::from(BLOCK_MAGIC) {
        return Err(failed());
    }
    let bits = (out.len() - HEADER_LEN) as u64 * 8 - u64::from(padding) - MAGIC_BITS - 32;
    out.drain(..HEADER_LEN);
    out.truncate(bits.div_ceil(8) as usize);
    Ok(Packed {
        data: out,
        bits,
        checksum,
    })
}

/// Joins strings of bits.
struct BitWriter<W> {
    output: W,
    /// Whole bytes on their way to the output.
    data: Vec<u8>,
    /// Bits that do not fill a byte yet, in the lower part.
    rest: u8,
    count: u32,
}

impl<W: Write> BitWriter<W> {
    fn new(output: W) -> Self {
        BitWriter {
            output,
            data: Vec::new(),
            rest: 0,
            count: 0,
        }
    }

    /// Append the lower `count` bits of `value`.
    fn write(&mut self, value: u64, count: u32) {
        for i in (0..count).rev() {
            self.rest = self.rest << 1 | (value >> i & 1) as u8;
            self.count += 1;
            if self.count == 8 {
                self.data.push(self.rest);
                (self.rest, self.count) = (0, 0);
            }
        }
    }

    /// Append the first `bits` bits of `data`.
    fn append(&mut self, data: &[u8], bits: u64) -> Result<()> {
        let (whole, last) = data.split_at((bits / 8) as usize);
        let count = self.count;
        let mut before = u16::from(self.rest);
        self.data.extend(whole.iter().map(|byte| {
            let word = before << 8 | u16::from(*byte);
            before = word;
            (word >> count) as u8
        }));
        self.rest = (before & ((1 << count) - 1)) as u8;
        if let Some(last) = last.first() {
            let count = (bits % 8) as u32;
            self.write(u64::from(*last) >> (8 - count), count);
        }
        self.output.write_all(&self.data)?;
        self.data.clear();
        Ok(())
    }

    /// Fill up the last byte.
    fn finish(mut self) -> Result<W> {
        while self.count > 0 {
            self.write(0, 1);
        }
        self.output.write_all(&self.data)?;
        Ok(self.output)
    }
}
