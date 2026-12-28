//! XZ, packing and unpacking on several threads.
//!
//! The library `lzma-rust2` takes care of LZMA2 and its checks. This module knows the
//! container around it, as described in the
//! [specification](https://tukaani.org/xz/xz-file-format.txt), because that is what
//! decides about the use of several threads:
//!
//! ```text
//! file    stream, zeros in multiples of four, stream, ...
//! stream  header | blocks | index | footer
//! header  FD "7zXZ" 00 | 00, type of the check | CRC-32 of these two bytes
//! block   header with the filters and maybe both sizes | data | 0-3 zeros | check
//! index   00 | number of blocks | sizes of each block, packed and unpacked | 0-3 zeros | CRC-32
//! footer  CRC-32 | length of the index | 00, type of the check | "YZ"
//! ```
//!
//! Blocks are independent of each other. The [`Index`] tells where they are, so the
//! [`Decoder`] gives them to different threads, each as a small stream of its own.
//! [`Encoder`] packs blocks of a fixed size, so its output is the same for any number of
//! threads. It states the sizes in the header of each block, without which the program
//! `xz` does not unpack them on several threads.

use std::{
    fmt,
    io::{self, BufReader, Read, Write},
    ops::RangeInclusive,
    sync::Arc,
};

use babydeer_core::{
    Ctx, Error, Limits, Result,
    source::{SharedSource, SourceCursor, SourceExt},
};
use lzma_rust2::{XzOptions, XzReader, XzWriter};

use crate::parts::{Packer, PartReader, threads_for};

pub const MAGIC: &[u8] = b"\xfd7zXZ\0";
const FOOTER_MAGIC: &[u8] = b"YZ";
/// Length of the header and of the footer.
const FRAME_LEN: usize = 12;

/// Larger blocks are not kept in memory as a whole.
const MAX_BLOCK_LEN: u64 = 512 << 20;

/// The dictionaries that the library can pack with. It copies up to 64 KiB of data that
/// cannot be packed out of the dictionary again, and calculates with twice the size in
/// signed numbers of 32 bits.
const DICTIONARIES: RangeInclusive<u32> = 64 << 10..=768 << 20;

/// Zeros between streams, beyond which the index is not searched any more.
const MAX_PADDING: u64 = 1 << 20;

/// The filter LZMA2 has this number, and one byte for the size of its dictionary.
const LZMA2: u8 = 0x21;

/// Where a block is and how large it is.
#[derive(Debug, Clone, Copy)]
struct Block {
    at: u64,
    /// Length of header, data and check, without the zeros in front of the check.
    unpadded: u64,
    unpacked: u64,
    check: u8,
}

/// The blocks of all streams in a file.
#[derive(Debug, Clone)]
pub struct Index {
    blocks: Vec<Block>,
    unpacked: u64,
}

impl Index {
    /// Read the indexes, beginning with the last stream. `None` if something about them
    /// is wrong; then the file has to be read from the front to find out what.
    pub fn read(source: &SharedSource) -> Option<Index> {
        let mut streams = Vec::new();
        let mut end = source.size();
        while end > 0 {
            end = skip_padding(source, end)?;
            let (blocks, start) = read_stream(source, end)?;
            streams.push(blocks);
            end = start;
        }
        let blocks: Vec<Block> = streams.into_iter().rev().flatten().collect();
        let unpacked = blocks
            .iter()
            .try_fold(0u64, |sum, block| sum.checked_add(block.unpacked))?;
        Some(Index { blocks, unpacked })
    }

    /// Size of the content.
    pub fn unpacked_size(&self) -> u64 {
        self.unpacked
    }
}

/// The end of the stream in front of the zeros that end at `end`.
fn skip_padding(source: &SharedSource, end: u64) -> Option<u64> {
    let mut at = end;
    loop {
        let len = at.min(4096);
        let data = source.read_vec_at(at - len, len as usize).ok()?;
        match data.iter().rposition(|byte| *byte != 0) {
            Some(last) => {
                // The footer has no zero at its end, and the zeros come in fours.
                let end_of_stream = at - len + last as u64 + 1;
                return (end - end_of_stream)
                    .is_multiple_of(4)
                    .then_some(end_of_stream);
            }
            None => at -= len,
        }
        if at == 0 || end - at > MAX_PADDING {
            return None;
        }
    }
}

/// The blocks of the stream that ends at `end`, and where it begins.
fn read_stream(source: &SharedSource, end: u64) -> Option<(Vec<Block>, u64)> {
    let footer_at = end.checked_sub(FRAME_LEN as u64)?;
    let footer = source.read_vec_at(footer_at, FRAME_LEN).ok()?;
    let (flags, magic) = footer[8..].split_at(2);
    let is_intact = magic == FOOTER_MAGIC && le32(&footer) == crc32fast::hash(&footer[4..10]);
    if !is_intact {
        return None;
    }
    let index_len = (u64::from(le32(&footer[4..])) + 1) * 4;
    let index_at = footer_at.checked_sub(index_len)?;
    let index = source.read_vec_at(index_at, index_len as usize).ok()?;
    let (content, checksum) = index.split_at(index.len() - 4);
    if le32(checksum) != crc32fast::hash(content) || content[0] != 0 {
        return None;
    }

    let mut rest = &content[1..];
    let count = number(&mut rest)?;
    // Every record takes up two bytes at least.
    let mut blocks = Vec::with_capacity(usize::try_from(count).ok()?.min(rest.len() / 2));
    let mut at = 0u64;
    for _ in 0..count {
        let unpadded = number(&mut rest)?;
        let unpacked = number(&mut rest)?;
        blocks.push(Block {
            at,
            unpadded,
            unpacked,
            check: flags[1],
        });
        at = at.checked_add(unpadded.checked_next_multiple_of(4)?)?;
    }
    let first = index_at.checked_sub(at)?;
    let start = first.checked_sub(FRAME_LEN as u64)?;
    let header = source.read_vec_at(start, FRAME_LEN).ok()?;
    for block in &mut blocks {
        block.at += first;
    }
    (header == stream_header(flags[1])).then_some((blocks, start))
}

fn le32(data: &[u8]) -> u32 {
    data.iter()
        .take(4)
        .rev()
        .fold(0, |word, byte| word << 8 | u32::from(*byte))
}

/// A number in groups of seven bits, the lowest one first.
fn number(data: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for i in 0..9 {
        let (byte, rest) = data.split_first()?;
        *data = rest;
        value |= u64::from(byte & 0x7f) << (7 * i);
        if byte & 0x80 == 0 {
            // The shortest form is the only one allowed.
            return (*byte != 0 || i == 0).then_some(value);
        }
    }
    None
}

fn push_number(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// Fill up with zeros to a multiple of four.
fn pad(out: &mut Vec<u8>) {
    out.resize(out.len().next_multiple_of(4), 0);
}

fn push_checksum(out: &mut Vec<u8>) {
    let checksum = crc32fast::hash(out);
    out.extend(checksum.to_le_bytes());
}

fn stream_header(check: u8) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    out.extend([0, check]);
    out.extend(crc32fast::hash(&[0, check]).to_le_bytes());
    out
}

/// Index and footer for blocks with these sizes, unpadded and unpacked.
fn stream_end(sizes: &[(u64, u64)], check: u8) -> Vec<u8> {
    let mut index = vec![0];
    push_number(&mut index, sizes.len() as u64);
    for (unpadded, unpacked) in sizes {
        push_number(&mut index, *unpadded);
        push_number(&mut index, *unpacked);
    }
    pad(&mut index);
    push_checksum(&mut index);
    let mut footer = ((index.len() / 4 - 1) as u32).to_le_bytes().to_vec();
    footer.extend([0, check]);
    index.extend(crc32fast::hash(&footer).to_le_bytes());
    index.extend(footer);
    index.extend(FOOTER_MAGIC);
    index
}

/// Unpacks all streams of a file and verifies their checks.
///
/// Errors of the library are passed on as they are.
pub struct Decoder(Inner);

enum Inner {
    Whole(Box<XzReader<BufReader<SourceCursor>>>),
    Blocks(PartReader<std::vec::IntoIter<Block>, Block>),
}

impl fmt::Debug for Decoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Decoder")
            .field("is_divided", &self.is_divided())
            .finish_non_exhaustive()
    }
}

impl Decoder {
    /// With an `index` and several blocks of moderate size up to `threads` of them are
    /// unpacked at a time.
    pub fn new(
        source: SharedSource,
        index: Option<Index>,
        threads: usize,
        limits: &Limits,
    ) -> Self {
        let max_memory = match limits.max_decoder_memory {
            Some(max) => u32::try_from(max >> 10).unwrap_or(u32::MAX),
            None => u32::MAX,
        };
        let blocks = index.map(|index| index.blocks).unwrap_or_default();
        let largest = blocks.iter().map(|block| block.unpacked).max();
        if blocks.len() > 1 && largest.is_some_and(|len| len <= MAX_BLOCK_LEN) {
            let threads = threads_for(largest.unwrap_or(0), threads.min(blocks.len()));
            let unpack = move |block: Block| unpack(&source, &block, max_memory);
            let reader = PartReader::new(blocks.into_iter(), threads, unpack);
            return Decoder(Inner::Blocks(reader));
        }
        let source = BufReader::with_capacity(256 << 10, source.cursor());
        let reader = XzReader::new_mem_limit(source, true, max_memory);
        Decoder(Inner::Whole(Box::new(reader)))
    }

    /// Whether blocks are unpacked independently of each other. An error then concerns
    /// a single one, and reading may go on with the next.
    pub fn is_divided(&self) -> bool {
        matches!(self.0, Inner::Blocks(_))
    }
}

impl Read for Decoder {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // The library takes no progress for the end of a block.
        if buf.is_empty() {
            return Ok(0);
        }
        match &mut self.0 {
            Inner::Whole(reader) => reader.read(buf),
            Inner::Blocks(reader) => reader.read(buf),
        }
    }
}

/// Unpack a single block, by making a stream of it.
fn unpack(source: &SharedSource, block: &Block, max_memory: u32) -> Result<Vec<u8>> {
    let len = usize::try_from(block.unpadded.next_multiple_of(4))
        .map_err(|_| Error::limit("a block of the xz data is too large"))?;
    let data = source.read_vec_at(block.at, len)?;
    let header = stream_header(block.check);
    let end = stream_end(&[(block.unpadded, block.unpacked)], block.check);
    let stream = header.chain(&data[..]).chain(&end[..]);
    let mut out = Vec::new();
    // Nothing gets smaller than this, so larger sizes are wrong.
    if block.unpacked / 8000 <= len as u64 {
        out.reserve_exact(block.unpacked as usize);
    }
    XzReader::new_mem_limit(stream, false, max_memory)
        .take(block.unpacked + 1)
        .read_to_end(&mut out)?;
    if out.len() as u64 != block.unpacked {
        return Err(Error::corrupt(
            "a block of the xz data has not the size that the index states",
        ));
    }
    Ok(out)
}

/// The block encoder gets its input in portions of this size, whoever calls it.
const PORTION: usize = 64 << 10;

/// Memory for packing with several threads.
const BUDGET: u64 = 3 << 30;

/// Writes one xz stream to `output`, packing blocks on several threads. Nothing is
/// complete before [`finish`](Encoder::finish).
///
/// The output does not depend on the number of threads.
pub struct Encoder<W> {
    output: W,
    settings: Settings,
    block_len: usize,
    threads: usize,
    ctx: Ctx,
    /// Started with the second block.
    packer: Option<Packer<Vec<u8>, Packed>>,
    /// The block being collected for another thread.
    waiting: Vec<u8>,
    /// The block being packed by this thread, which gets its input at once.
    current: Option<BlockEncoder>,
    sizes: Vec<(u64, u64)>,
}

#[derive(Clone)]
struct Settings(Arc<XzOptions>);

impl<W> fmt::Debug for Encoder<W> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Encoder")
            .field("block_len", &self.block_len)
            .field("threads", &self.threads)
            .finish_non_exhaustive()
    }
}

/// The preset of LZMA for a level on the common scale from 0 to 9.
pub fn preset(level: u8) -> u32 {
    match level {
        // The normal level is the default of the program `xz`.
        4 | 5 => u32::from(level) + 1,
        _ => u32::from(level.min(9)),
    }
}

/// The smallest size of a dictionary not below `len` that the header of a block can express.
pub fn dictionary_size(len: u32) -> u32 {
    let len = len.max(4096);
    let power = len.checked_next_power_of_two();
    match power {
        // Three quarters of a power of two are possible as well.
        Some(power) if len <= power / 4 * 3 => power / 4 * 3,
        Some(power) => power,
        None if len <= 3 << 30 => 3 << 30,
        None => u32::MAX,
    }
}

impl<W: Write> Encoder<W> {
    /// `level` is on the common scale from 0 to 9. The context says how many threads there
    /// are, and stops them when the operation is cancelled.
    pub fn new(mut output: W, level: u8, dictionary: Option<u32>, ctx: &Ctx) -> Result<Self> {
        let mut options = XzOptions::with_preset(preset(level));
        if let Some(size) = dictionary {
            if !DICTIONARIES.contains(&size) {
                return Err(Error::invalid_argument(
                    "the dictionary of xz can have from 64K to 768M",
                ));
            }
            options.lzma_options.dict_size = dictionary_size(size);
        }
        let dictionary = u64::from(options.lzma_options.dict_size);
        // The program `xz` takes three times the dictionary, too. For large ones that
        // would leave most threads without work.
        let block_len = (3 * dictionary).min(dictionary.max(128 << 20)).max(1 << 20);
        let memory = u64::from(options.lzma_options.get_memory_usage()) << 10;
        let threads = (BUDGET / (memory + 3 * block_len)).max(1) as usize;
        output.write_all(&stream_header(options.check_type as u8))?;
        Ok(Encoder {
            output,
            block_len: block_len as usize,
            threads: threads.min(ctx.threads()),
            settings: Settings(Arc::new(options)),
            ctx: ctx.clone(),
            packer: None,
            waiting: Vec::new(),
            current: None,
            sizes: Vec::new(),
        })
    }

    /// Pack what is left and return the output.
    pub fn finish(mut self) -> Result<W> {
        let block = std::mem::take(&mut self.waiting);
        if !block.is_empty() {
            match &mut self.packer {
                Some(packer) => {
                    let (output, sizes) = (&mut self.output, &mut self.sizes);
                    packer.push(block, |packed| join(output, sizes, &packed))?;
                }
                None => {
                    let packed = self.settings.pack(&block, &self.ctx)?;
                    join(&mut self.output, &mut self.sizes, &packed)?;
                }
            }
        }
        if let Some(packer) = self.packer {
            let (output, sizes) = (&mut self.output, &mut self.sizes);
            packer.finish(|packed| join(output, sizes, &packed))?;
        }
        if let Some(current) = self.current {
            let packed = current.finish()?;
            join(&mut self.output, &mut self.sizes, &packed)?;
        }
        let check = self.settings.0.check_type as u8;
        self.output.write_all(&stream_end(&self.sizes, check))?;
        Ok(self.output)
    }

    fn submit(&mut self) -> Result<()> {
        let block = std::mem::take(&mut self.waiting);
        let packer = self.packer.get_or_insert_with(|| {
            let (settings, ctx) = (self.settings.clone(), self.ctx.clone());
            Packer::new(self.threads, move |block: Vec<u8>| {
                settings.pack(&block, &ctx)
            })
        });
        let (output, sizes) = (&mut self.output, &mut self.sizes);
        packer.push(block, |packed| join(output, sizes, &packed))
    }
}

fn join<W: Write>(output: &mut W, sizes: &mut Vec<(u64, u64)>, packed: &Packed) -> Result<()> {
    output.write_all(&packed.header)?;
    output.write_all(&packed.data)?;
    sizes.push((packed.unpadded, packed.unpacked));
    Ok(())
}

impl<W: Write> Write for Encoder<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.threads > 1 {
            // A full block waits for more, so that a single one needs no other thread.
            if self.waiting.len() == self.block_len && !buf.is_empty() {
                self.submit()?;
            }
            let n = buf.len().min(self.block_len - self.waiting.len());
            self.waiting.extend_from_slice(&buf[..n]);
            return Ok(n);
        }
        let mut current = match self.current.take() {
            Some(current) => current,
            None => self.settings.start()?,
        };
        let n = buf.len().min(self.block_len - current.len);
        current.write(&buf[..n])?;
        if current.len == self.block_len {
            join(&mut self.output, &mut self.sizes, &current.finish()?)?;
        } else {
            self.current = Some(current);
        }
        Ok(n)
    }

    /// Does nothing: flushing would make the output depend on when it happens.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A finished block.
struct Packed {
    header: Vec<u8>,
    /// Data, zeros and check.
    data: Vec<u8>,
    unpadded: u64,
    unpacked: u64,
}

impl Settings {
    fn start(&self) -> Result<BlockEncoder> {
        Ok(BlockEncoder {
            writer: XzWriter::new(Vec::new(), XzOptions::clone(&self.0))?,
            portion: Vec::with_capacity(PORTION),
            len: 0,
        })
    }

    fn pack(&self, block: &[u8], ctx: &Ctx) -> Result<Packed> {
        let mut encoder = self.start()?;
        for portion in block.chunks(PORTION) {
            ctx.check_cancelled()?;
            encoder.write(portion)?;
        }
        encoder.finish()
    }
}

/// Packs a block as a stream of its own, from which it is taken out afterwards.
struct BlockEncoder {
    writer: XzWriter<Vec<u8>>,
    /// Collected until there is enough, so that the encoder always sees the same.
    portion: Vec<u8>,
    len: usize,
}

impl BlockEncoder {
    fn write(&mut self, mut data: &[u8]) -> Result<()> {
        self.len += data.len();
        while !data.is_empty() {
            let (now, later) = data.split_at(data.len().min(PORTION - self.portion.len()));
            self.portion.extend_from_slice(now);
            data = later;
            if self.portion.len() == PORTION {
                self.writer.write_all(&self.portion)?;
                self.portion.clear();
            }
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Packed> {
        self.writer.write_all(&self.portion)?;
        let mut stream = self.writer.finish()?;
        let unexpected = || Error::internal("unexpected output of the xz library");

        // The library does not state the sizes in the header, but everything else that
        // is needed for a new one is there.
        let old = stream.get(FRAME_LEN..FRAME_LEN + 8);
        let &[len, 0, LZMA2, 1, dictionary, ..] = old.ok_or_else(unexpected)? else {
            return Err(unexpected());
        };
        let start = FRAME_LEN + (usize::from(len) + 1) * 4;
        let source: SharedSource = Arc::new(stream);
        let index = Index::read(&source).ok_or_else(unexpected)?;
        let &[block] = &index.blocks[..] else {
            return Err(unexpected());
        };
        let end = FRAME_LEN + block.unpadded.next_multiple_of(4) as usize;
        stream = source.read_vec_at(start as u64, end - start)?;

        let check_len = 8;
        let packed = FRAME_LEN as u64 + block.unpadded - start as u64 - check_len;
        let mut header = vec![0, 0xc0];
        push_number(&mut header, packed);
        push_number(&mut header, block.unpacked);
        header.extend([LZMA2, 1, dictionary]);
        pad(&mut header);
        header[0] = (header.len() / 4) as u8;
        push_checksum(&mut header);
        Ok(Packed {
            unpadded: header.len() as u64 + packed + check_len,
            unpacked: block.unpacked,
            header,
            data: stream,
        })
    }
}

#[cfg(test)]
mod tests {
    use babydeer_core::ErrorCode;

    use super::*;

    const TWO_STREAMS: &[u8] = include_bytes!("../tests/fixtures/two-streams.xz");
    /// Makes blocks of one megabyte.
    const SMALLEST: Option<u32> = Some(*DICTIONARIES.start());

    /// Text-like data without long repetitions.
    fn sample(len: usize) -> Vec<u8> {
        let mut state = 1u32;
        std::iter::repeat_with(|| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            b"etaoin shrdlu\n"[(state >> 16) as usize % 14]
        })
        .take(len)
        .collect()
    }

    fn encode(data: &[u8], level: u8, dictionary: Option<u32>, threads: usize) -> Vec<u8> {
        let ctx = Ctx::builder().threads(threads).build();
        let mut encoder = Encoder::new(Vec::new(), level, dictionary, &ctx).unwrap();
        // Other portions for every number of threads.
        for part in data.chunks(50_000 + threads) {
            encoder.write_all(part).unwrap();
        }
        encoder.finish().unwrap()
    }

    fn decode(data: &[u8], threads: usize) -> Result<Vec<u8>> {
        let source: SharedSource = Arc::new(data.to_vec());
        let index = Index::read(&source).filter(|_| threads > 1);
        let mut out = Vec::new();
        Decoder::new(source, index, threads, &Limits::default()).read_to_end(&mut out)?;
        Ok(out)
    }

    #[test]
    fn only_dictionaries_that_work_are_accepted() {
        // Data that cannot be packed is copied out of the memory of the encoder again.
        let mut state = 1u32;
        let noise = std::iter::repeat_with(|| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (state >> 16) as u8
        });
        let mut data: Vec<u8> = noise.take(300_000).collect();
        data.extend(sample(100_000));
        for size in [64 << 10, 70_000, 1 << 20] {
            let packed = encode(&data, 5, Some(size), 1);
            assert!(decode(&packed, 1).unwrap() == data, "{size}");
        }
        for size in [4096, (64 << 10) - 1, (768 << 20) + 1, u32::MAX] {
            let result = Encoder::new(Vec::new(), 5, Some(size), &Ctx::default());
            assert_eq!(result.unwrap_err().code(), ErrorCode::InvalidArgument);
        }
    }

    #[test]
    fn streams_of_other_programs() {
        let mut expected = Vec::new();
        for i in 0..600 {
            expected.extend(format!("{} ", i * i).into_bytes());
        }
        expected.extend(b"one more");
        for threads in [1, 3] {
            assert!(decode(TWO_STREAMS, threads).unwrap() == expected);
        }
        let source: SharedSource = Arc::new(TWO_STREAMS.to_vec());
        let index = Index::read(&source).unwrap();
        assert_eq!(index.blocks.len(), 5);
        assert_eq!(index.unpacked_size(), expected.len() as u64);
    }

    #[test]
    fn blocks_come_back_whatever_the_number_of_threads() {
        // Blocks have at least one megabyte.
        for len in [0, 1, PORTION, (2 << 20) + 77] {
            let data = sample(len);
            let packed = encode(&data, 1, SMALLEST, 1);
            assert!(encode(&data, 1, SMALLEST, 3) == packed, "{len} bytes");
            let source: SharedSource = Arc::new(packed.clone());
            let blocks = Index::read(&source).unwrap().blocks.len();
            assert_eq!(blocks, len.div_ceil(1 << 20));
            for threads in [1, 3] {
                assert!(decode(&packed, threads).unwrap() == data, "{len} bytes");
            }
        }
    }

    #[test]
    fn damage_is_an_error() {
        let packed = encode(&sample(1_500_000), 1, SMALLEST, 2);
        for threads in [1, 2] {
            for cut in [0, 5, 20, packed.len() / 2, packed.len() - 1] {
                assert!(decode(&packed[..cut], threads).is_err(), "cut at {cut}");
            }
            let mut bad = packed.clone();
            bad[packed.len() / 2] ^= 1;
            assert!(decode(&bad, threads).is_err());
        }
    }

    #[test]
    fn a_damaged_block_leaves_the_others_alone() {
        let data = sample(3 << 20);
        let mut packed = encode(&data, 1, SMALLEST, 2);
        let middle = packed.len() / 2;
        packed[middle] ^= 1;
        let source: SharedSource = Arc::new(packed);
        let index = Index::read(&source);
        let mut reader = Decoder::new(source, index, 2, &Limits::default());
        assert!(reader.is_divided());
        let (mut before, mut behind) = (Vec::new(), Vec::new());
        assert!(reader.read_to_end(&mut before).is_err());
        reader.read_to_end(&mut behind).unwrap();
        assert!(before == data[..1 << 20]);
        assert!(behind == data[2 << 20..]);
    }

    #[test]
    fn large_dictionaries_are_refused() {
        let packed = encode(&sample(1000), 5, None, 1);
        let limits = Limits {
            max_decoder_memory: Some(4 << 20),
            ..Limits::default()
        };
        let mut reader = Decoder::new(Arc::new(packed), None, 1, &limits);
        let error = reader.read_to_end(&mut Vec::new()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::OutOfMemory);
    }

    #[test]
    fn dictionary_sizes_are_rounded_up() {
        for (len, size) in [
            (1, 4096),
            (4097, 6144),
            (6145, 8192),
            (64 << 20, 64 << 20),
            (3 << 30, 3 << 30),
            (u32::MAX, u32::MAX),
        ] {
            assert_eq!(dictionary_size(len), size);
        }
    }

    #[test]
    fn cancelling_stops_the_other_threads() {
        let token = babydeer_core::CancelToken::new();
        let ctx = Ctx::builder().threads(2).cancel(token.clone()).build();
        let mut encoder = Encoder::new(Vec::new(), 1, SMALLEST, &ctx).unwrap();
        encoder.write_all(&sample(1 << 20)).unwrap();
        token.cancel();
        let data = sample(8 << 20);
        let result = encoder.write_all(&data).map_err(Error::from);
        let error = result.and_then(|()| encoder.finish().map(drop));
        assert!(error.unwrap_err().is_cancelled());
    }
}
