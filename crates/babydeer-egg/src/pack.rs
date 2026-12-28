//! From the content of files to packed blocks.

use std::{
    fs::File,
    io::{self, BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::Path,
    sync::Arc,
};

use babydeer_codecs::{
    bzip2,
    deflate::{self, Compressors, DeflateWriter},
    incompressible::looks_incompressible,
};
use babydeer_core::{Ctx, Error, Result, writer::ProgressReader};
use lzma_rust2::{LzmaOptions, LzmaWriter};

use crate::{record::Method, scan::Block, unpack::LzmaHeader};

/// Most data in one block. ALZip cuts files at the same places, although the sizes
/// of blocks could be a little larger.
pub const BLOCK_MAX: u64 = if cfg!(test) { 300 << 10 } else { 0xc000_0000 };
/// Data in one block if several are packed next to each other: four times the default
/// dictionary, so that starting again with an empty one hardly matters.
pub const PART: u64 = if cfg!(test) { 200 << 10 } else { 64 << 20 };
/// The same if a larger dictionary was asked for. All of it has to fit into memory.
const PART_MAX: u64 = if cfg!(test) { PART } else { 256 << 20 };
/// How much is read at once.
pub const STEP: usize = 256 << 10;

/// ALZip always writes this size and has not been seen with others.
pub const DICTIONARY: u32 = 16 << 20;
const DICTIONARY_MIN: u32 = 4 << 10;

/// How to pack a file.
#[derive(Debug, Clone, Copy)]
pub struct Packing {
    pub method: Method,
    /// From 1 to 9, the same scale for all methods.
    pub level: u8,
    /// Only for LZMA.
    pub dictionary: u32,
    /// Keep data as it is that looks as if it was compressed already.
    pub skip_incompressible: bool,
    /// The data is only a part of a file. Bandizip unpacks all blocks of a file with the
    /// method of the first one, so the method must not depend on the part.
    pub is_part: bool,
}

impl Packing {
    pub const STORE: Packing = Packing {
        method: Method::Store,
        level: 0,
        dictionary: DICTIONARY,
        skip_incompressible: true,
        is_part: false,
    };

    /// How to pack all parts of a file. `data` is the first one, or samples from all over
    /// the file.
    pub fn for_parts(self, data: &[u8]) -> Self {
        if self.is_slow() && self.skip_incompressible && looks_incompressible(data) {
            return Self::STORE;
        }
        Packing {
            is_part: true,
            ..self
        }
    }

    /// Whether packing takes much longer than reading, even on several threads.
    pub fn is_slow(&self) -> bool {
        self.method == Method::Lzma
    }

    /// If only one thread can work on a block: how much of a file to put into each, so
    /// that others can work on the next ones.
    pub fn part_len(&self) -> Option<u64> {
        let len = (u64::from(self.dictionary) * 4).clamp(PART, PART_MAX);
        self.is_slow().then_some(len)
    }

    /// ALZip notes the level in every block, on the scale of the method. Nobody
    /// uses this information, so only values that ALZip writes are used here.
    fn hint(&self) -> u8 {
        match self.method {
            Method::Store => 0,
            Method::Deflate => match deflate::zlib_level(self.level).level() {
                ..=3 => 2,
                4 => 4,
                5 => 5,
                _ => 6,
            },
            Method::Bzip2 => 4,
            Method::Azo => 1,
            Method::Lzma => match self.level {
                ..=6 => 6,
                _ => 8,
            },
        }
    }

    /// Size of the blocks within bzip2 data in units of 100 kB. ALZip always uses 4.
    fn bzip2_block(&self) -> u8 {
        match self.level {
            ..=5 => 4,
            level => level.min(9),
        }
    }

    /// Data of the given size needs no larger dictionary, and a smaller one takes
    /// less memory.
    fn lzma(&self, size: Option<u64>) -> LzmaOptions {
        let mut options = LzmaOptions::with_preset(self.level.into());
        options.nice_len = match self.level {
            ..=4 => options.nice_len,
            5 => 32,
            6 | 7 => 64,
            8 => 128,
            _ => LzmaOptions::NICE_LEN_MAX,
        };
        let size = size.and_then(|s| u32::try_from(s).ok()).unwrap_or(u32::MAX);
        options.dict_size = self.dictionary.min(size).max(DICTIONARY_MIN);
        options
    }

    /// Memory needed for packing a file on one thread.
    pub fn memory(&self, size: u64) -> u64 {
        match self.method {
            Method::Lzma => u64::from(self.lzma(Some(size)).get_memory_usage()) << 10,
            _ => 8 << 20,
        }
    }
}

/// Counts what is written, and collects it: LZMA hands over one byte at a time.
struct Counter<W: Write> {
    inner: BufWriter<W>,
    count: u64,
}

impl<W: Write> Write for Counter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(data)?;
        self.count += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

enum Encoder<W: Write> {
    Store(W),
    Deflate(DeflateWriter<W>),
    Bzip2(bzip2::Encoder<W>),
    Lzma(Box<LzmaWriter<W>>),
}

impl<W: Write> Encoder<W> {
    fn new(packing: &Packing, size: Option<u64>, threads: usize, mut output: W) -> Result<Self> {
        Ok(match packing.method {
            Method::Store => Encoder::Store(output),
            Method::Deflate => Encoder::Deflate(DeflateWriter::new(output, packing.level, threads)),
            Method::Bzip2 => {
                Encoder::Bzip2(bzip2::Encoder::new(output, packing.bzip2_block(), threads))
            }
            Method::Lzma => {
                let options = packing.lzma(size);
                let header = LzmaHeader {
                    properties: options.get_props(),
                    dictionary: packing.dictionary,
                };
                output.write_all(&header.to_bytes())?;
                Encoder::Lzma(Box::new(LzmaWriter::new_no_header(
                    output, &options, false,
                )?))
            }
            Method::Azo => {
                return Err(Error::unsupported_method("AZO data can only be unpacked"));
            }
        })
    }

    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        match self {
            Encoder::Store(output) => output.write_all(data),
            Encoder::Deflate(encoder) => encoder.write_all(data),
            Encoder::Bzip2(encoder) => encoder.write_all(data),
            Encoder::Lzma(encoder) => encoder.write_all(data),
        }
    }

    fn finish(self) -> Result<W> {
        Ok(match self {
            Encoder::Store(output) => output,
            Encoder::Deflate(encoder) => encoder.finish()?,
            Encoder::Bzip2(encoder) => encoder.finish()?,
            Encoder::Lzma(encoder) => encoder.finish()?,
        })
    }
}

/// Packs one block.
pub struct BlockPacker<W: Write> {
    encoder: Encoder<Counter<W>>,
    packing: Packing,
    size: u64,
    crc: crc32fast::Hasher,
}

impl<W: Write> BlockPacker<W> {
    /// `size` is that of the content if it is known, which saves memory.
    pub fn new(packing: Packing, size: Option<u64>, threads: usize, output: W) -> Result<Self> {
        let output = Counter {
            inner: BufWriter::with_capacity(STEP, output),
            count: 0,
        };
        Ok(BlockPacker {
            encoder: Encoder::new(&packing, size, threads, output)?,
            packing,
            size: 0,
            crc: crc32fast::Hasher::new(),
        })
    }

    pub fn is_full(&self) -> bool {
        self.size == BLOCK_MAX
    }

    /// Pack data until the input ends or the block is full. Returns how much.
    pub fn feed(&mut self, input: &mut dyn BufRead) -> Result<u64> {
        let before = self.size;
        while !self.is_full() {
            let data = fill(input)?;
            let room = usize::try_from(BLOCK_MAX - self.size).unwrap_or(usize::MAX);
            let data = &data[..data.len().min(room)];
            if data.is_empty() {
                break;
            }
            self.crc.update(data);
            self.encoder.write_all(data)?;
            let len = data.len();
            input.consume(len);
            self.size += len as u64;
        }
        Ok(self.size - before)
    }

    /// The offset in the result is 0.
    pub fn finish(self) -> Result<(Block, W)> {
        let hint = self.packing.hint();
        let Counter { inner, count } = self.encoder.finish()?;
        let too_large = |_| Error::internal("a block has become too large");
        let block = Block {
            method: self.packing.method as u8,
            hint,
            size: u32::try_from(self.size).map_err(too_large)?,
            packed: u32::try_from(count).map_err(too_large)?,
            crc: self.crc.finalize(),
            offset: 0,
        };
        let output = inner.into_inner().map_err(|e| e.into_error())?;
        Ok((block, output))
    }
}

/// The next piece of the input, empty at its end.
pub fn fill(input: &mut dyn BufRead) -> io::Result<&[u8]> {
    // Asking twice costs nothing, since the first answer is kept in a buffer.
    while let Err(e) = input.fill_buf() {
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
    input.fill_buf()
}

/// Packed data on its way to the archive.
#[derive(Debug)]
pub struct Spool {
    /// Where to put a temporary file: next to the archive, because the folder for
    /// such files is often too small.
    folder: Arc<Path>,
    data: Data,
}

#[derive(Debug)]
enum Data {
    Memory(Vec<u8>),
    Disk { file: File, len: u64 },
}

impl Spool {
    /// Beyond this, data goes to a file.
    const MEMORY_MAX: usize = if cfg!(test) { 100 << 10 } else { 8 << 20 };

    pub fn new(folder: &Arc<Path>) -> Self {
        Self::with(Vec::new(), folder)
    }

    fn with(data: Vec<u8>, folder: &Arc<Path>) -> Self {
        Spool {
            folder: Arc::clone(folder),
            data: Data::Memory(data),
        }
    }

    pub fn len(&self) -> u64 {
        match &self.data {
            Data::Memory(data) => data.len() as u64,
            Data::Disk { len, .. } => *len,
        }
    }

    /// Change all data without changing its length.
    pub fn transform(&mut self, mut change: impl FnMut(&mut [u8])) -> io::Result<()> {
        match &mut self.data {
            Data::Memory(data) => change(data),
            Data::Disk { file, len } => {
                let mut buf = vec![0; STEP];
                let mut position = 0;
                while position < *len {
                    let limit = usize::try_from(*len - position).unwrap_or(usize::MAX);
                    let piece = &mut buf[..limit.min(STEP)];
                    file.seek(SeekFrom::Start(position))?;
                    file.read_exact(piece)?;
                    change(piece);
                    file.seek(SeekFrom::Start(position))?;
                    file.write_all(piece)?;
                    position += piece.len() as u64;
                }
            }
        }
        Ok(())
    }

    /// The data of a block.
    pub fn block(&mut self, block: &Block) -> io::Result<Box<dyn Read + '_>> {
        let len = u64::from(block.packed);
        Ok(match &mut self.data {
            Data::Memory(data) => {
                let start = usize::try_from(block.offset).unwrap_or(usize::MAX);
                Box::new(data.get(start..).unwrap_or_default().take(len))
            }
            Data::Disk { file, .. } => {
                file.seek(SeekFrom::Start(block.offset))?;
                Box::new(file.take(len))
            }
        })
    }
}

impl Write for Spool {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if let Data::Memory(before) = &mut self.data {
            if before.len() + data.len() <= Self::MEMORY_MAX {
                before.extend_from_slice(data);
                return Ok(data.len());
            }
            let mut file = tempfile::tempfile_in(&self.folder)?;
            file.write_all(before)?;
            let len = before.len() as u64;
            self.data = Data::Disk { file, len };
        }
        match &mut self.data {
            Data::Memory(_) => Ok(0),
            Data::Disk { file, len } => {
                let n = file.write(data)?;
                *len += n as u64;
                Ok(n)
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The packed content of a file.
#[derive(Debug)]
pub struct PackedFile {
    pub size: u64,
    /// Their offsets are positions in `data`.
    pub blocks: Vec<Block>,
    pub data: Spool,
}

impl PackedFile {
    pub fn new(folder: &Arc<Path>) -> Self {
        PackedFile {
            size: 0,
            blocks: Vec::new(),
            data: Spool::new(folder),
        }
    }

    /// Add what comes behind this in the same file.
    pub fn append(&mut self, mut part: PackedFile) -> Result<()> {
        for block in &part.blocks {
            let offset = self.data.len();
            io::copy(&mut part.data.block(block)?, &mut self.data)?;
            self.blocks.push(Block { offset, ..*block });
        }
        self.size += part.size;
        Ok(())
    }
}

/// Pack everything `input` yields. `size` should be how much that is.
pub fn pack(
    input: &mut dyn BufRead,
    packing: Packing,
    size: u64,
    threads: usize,
    folder: &Arc<Path>,
) -> Result<PackedFile> {
    let mut file = PackedFile::new(folder);
    while !fill(input)?.is_empty() {
        let offset = file.data.len();
        let expected = Some(size.saturating_sub(file.size)).filter(|&s| s > 0);
        let mut packer = BlockPacker::new(packing, expected, threads, file.data)?;
        file.size += packer.feed(input)?;
        let (block, data) = packer.finish()?;
        file.blocks.push(Block { offset, ..block });
        file.data = data;
    }
    Ok(file)
}

/// Pack what is in memory already, or keep it as it is where that is shorter and the
/// method may be chosen. This is progress if the method is slow; otherwise reading the
/// data was.
pub fn pack_bytes(
    bytes: Vec<u8>,
    packing: Packing,
    compressors: &Compressors,
    folder: &Arc<Path>,
    ctx: &Ctx,
) -> Result<PackedFile> {
    let size = bytes.len() as u64;
    let empty = PackedFile {
        size,
        ..PackedFile::new(folder)
    };
    if bytes.is_empty() {
        return Ok(empty);
    }
    let mut file = match packing.method {
        Method::Store => empty,
        Method::Lzma
            if packing.skip_incompressible && !packing.is_part && looks_incompressible(&bytes) =>
        {
            ctx.advance(size);
            empty
        }
        Method::Lzma => {
            let input = ProgressReader::new(&bytes[..], ctx);
            let mut input = BufReader::with_capacity(STEP, input);
            pack(&mut input, packing, size, 1, folder)?
        }
        // Setting up a compressor for every small file would take a lot of time.
        Method::Deflate if bytes.len() <= deflate::PIECE_LEN => {
            let data = compressors.piece(&[], &bytes, true)?;
            let block = Block {
                method: packing.method as u8,
                hint: packing.hint(),
                size: bytes.len() as u32,
                packed: data.len() as u32,
                crc: crc32fast::hash(&bytes),
                offset: 0,
            };
            PackedFile {
                size,
                blocks: vec![block],
                data: Spool::with(data, folder),
            }
        }
        _ => pack(&mut &bytes[..], packing, size, 1, folder)?,
    };
    if file.blocks.is_empty() || file.data.len() >= size && !packing.is_part {
        file.blocks = vec![Block {
            method: Method::Store as u8,
            hint: 0,
            size: bytes.len() as u32,
            packed: bytes.len() as u32,
            crc: crc32fast::hash(&bytes),
            offset: 0,
        }];
        file.data = Spool::with(bytes, folder);
    }
    Ok(file)
}
