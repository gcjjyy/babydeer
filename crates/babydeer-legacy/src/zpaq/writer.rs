//! Writing journaling archives.
//!
//! An archive consists of a single update. Data blocks are compressed on several
//! threads and written as soon as they are ready; the tables and the list of
//! files follow at the end. Then the size of the data is filled in at the start.
//!
//! What blocks contain and how they are compressed depends only on the input, so
//! the result does not depend on the number of threads. To make it independent of
//! the current time as well, the update is dated like the newest file in it.

use std::{
    collections::HashMap,
    io::{self, Read, Seek, SeekFrom, Write},
    sync::Arc,
};

use babydeer_core::{
    Ctx, EntryKind, Error, Metadata, Result,
    output::Output,
    parallel::OrderedPool,
    reader::Selection,
    source::SourceExt,
    time::to_unix_nanos,
    writer::{
        ArchiveWriter, CreateOptions, EntryData, InputFailure, NewEntry, ProgressReader, RawEntry,
        WriteSummary,
    },
};
use sha1::{Digest, Sha1};

use super::{
    FORMAT,
    block::{Header, MARK},
    coder::Encoder,
    crypt::{Cipher, SALT_LEN},
    fragment::{Contents, Scanner},
    index::{Fragment, JOURNAL, from_decimal, to_decimal},
    lz,
    method::{Method, Traits},
    store::Store,
    vm::Budget,
};

/// Blocks must be a page smaller than a power of two.
const RESERVED: usize = 4096;
/// What zpaq puts into one block of the list of files.
const LIST_BLOCK: usize = 16000;
/// Memory for compressing blocks at the same time.
const MEMORY: u64 = if cfg!(target_pointer_width = "64") {
    5 << 29
} else {
    1 << 30
};
/// Date of an archive without any dates in it: 2000-01-01 00:00:00.
const DEFAULT_DATE: u64 = 20_000_101_000_000;

const FILE_TYPE: u32 = 0o100_000;
const DIRECTORY_TYPE: u32 = 0o040_000;

pub struct ZpaqWriter {
    output: Sink,
    level: u8,
    block_size: usize,
    /// The block being filled. It ends with the current fragment, which
    /// `contents` does not include yet.
    block: Vec<u8>,
    contents: Contents,
    /// Number i belongs to fragment i + 1.
    fragments: Vec<Fragment>,
    /// Where to find known fragments.
    known: HashMap<[u8; 20], u32>,
    /// First fragment of each data block, in the order of the archive.
    blocks: Vec<u32>,
    packed_sizes: Vec<u32>,
    pool: OrderedPool<Job, Vec<u8>>,
    /// How many blocks may be worked on at the same time.
    queue: usize,
    queued: usize,
    files: Vec<File>,
    /// Date of the newest file.
    date: u64,
    /// Archives that blocks are copied from, and the new numbers of the first
    /// fragments of those blocks.
    sources: Vec<(Arc<Store>, HashMap<usize, u32>)>,
    summary: WriteSummary,
}

impl std::fmt::Debug for ZpaqWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ZpaqWriter")
            .field("files", &self.files.len())
            .field("fragments", &self.fragments.len())
            .finish_non_exhaustive()
    }
}

/// An entry for the list of files.
struct File {
    name: Vec<u8>,
    /// Decimal, or 0 if it is not known.
    date: u64,
    attributes: Vec<u8>,
    fragments: Vec<u32>,
}

enum Job {
    Compress {
        data: Vec<u8>,
        method: Method,
        name: String,
    },
    Copy {
        store: Arc<Store>,
        block: usize,
        name: String,
    },
}

/// What [`read_raw`] hands over: a file whose blocks can be copied.
pub struct RawFile {
    store: Arc<Store>,
    entry: usize,
}

/// Pass on all entries whose blocks contain nothing but what is to be kept.
pub fn read_raw(
    store: &Arc<Store>,
    keep: &Selection,
    ctx: &Ctx,
    sink: &mut dyn FnMut(&babydeer_core::Entry, RawEntry) -> Result<()>,
) -> Result<Selection> {
    let index = &store.index;
    if !index.journaling || index.without_data {
        return Ok(keep.clone());
    }
    if index.versions > 1 {
        ctx.warn(
            "history_removed",
            "older versions of the files in the archive are not kept",
            None,
        );
    }
    let kept = || (0..index.entries.len()).filter(|&i| keep.contains(i));
    // Mark what is used, by position in the table of fragments.
    let mut used = vec![false; index.fragments.len()];
    for entry in kept() {
        for (block, piece) in index.pieces(entry) {
            if let Some(block) = block {
                used[index.positions(&index.blocks[block], piece)].fill(true);
            }
        }
    }
    let whole: Vec<bool> = index
        .blocks
        .iter()
        .map(|block| {
            let table = index.fragments_of(block);
            let used = &used[index.positions(block, block.all())];
            let mut unused = table
                .iter()
                .zip(used)
                .filter(|(f, used)| !**used && f.size > 0);
            unused.next().is_none()
        })
        .collect();
    let mut rest = Vec::new();
    for entry in kept() {
        ctx.check_cancelled()?;
        let mut pieces = index.pieces(entry);
        if pieces.any(|(block, _)| block.is_none_or(|b| !whole[b])) {
            rest.push(entry);
            continue;
        }
        let raw = RawEntry {
            format: FORMAT.id,
            size: index.entries[entry].size,
            payload: Box::new(RawFile {
                store: store.clone(),
                entry,
            }),
        };
        sink(&index.entries[entry], raw)?;
    }
    Ok(rest.into_iter().collect())
}

/// Encrypts everything on its way to the file if there is a password.
struct Sink {
    output: Output,
    cipher: Option<Cipher>,
    buf: Vec<u8>,
}

impl Sink {
    fn new(mut output: Output, options: &CreateOptions) -> Result<Self> {
        let cipher = match &options.password {
            Some(password) => {
                let mut salt = [0; SALT_LEN];
                // It must not look like the start of an archive.
                while matches!(salt[0], 0 | b'7' | b'z') {
                    babydeer_codecs::random_bytes(&mut salt)?;
                }
                output.write_all(&salt)?;
                Some(Cipher::new(password, &salt)?)
            }
            None => None,
        };
        Ok(Sink {
            output,
            cipher,
            buf: Vec::new(),
        })
    }

    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        const STEP: usize = 1 << 18;
        let Some(cipher) = &self.cipher else {
            return self.output.write_all(data);
        };
        for chunk in data.chunks(STEP) {
            self.buf.clear();
            self.buf.extend_from_slice(chunk);
            cipher.apply(self.output.position(), &mut self.buf);
            self.output.write_all(&self.buf)?;
        }
        Ok(())
    }
}

/// Compress `data` into a block with one segment.
fn compress(mut data: Vec<u8>, method: &Method, name: &str, ctx: &Ctx) -> Result<Vec<u8>> {
    ctx.check_cancelled()?;
    let sha1 = Sha1::digest(&data);
    let comment = format!("{}", data.len());
    let programs = method.compile()?;
    let mut budget = Budget::new(ctx, 0, None);
    data = lz::transform(data, method, &budget)?;

    let mut out = Vec::with_capacity(data.len() / 2 + 512);
    out.extend(MARK);
    let model = Header::parse(&programs.header[2..])
        .ok_or_else(|| Error::internal("a compiled model is invalid"))?
        .predictor()?;
    // Blocks without a model came later and need a higher version.
    out.extend([if model.is_some() { 1 } else { 2 }, 1]);
    out.extend(&programs.header);
    out.push(1);
    out.extend(name.as_bytes());
    out.push(0);
    out.extend(comment.as_bytes());
    out.extend(JOURNAL);
    out.extend([0, 0]);
    let mut encoder = Encoder::new(model);
    match programs.pcomp.len() {
        0 => encoder.write(&[0], &mut out, &mut budget)?,
        len => {
            encoder.write(&[1], &mut out, &mut budget)?;
            encoder.write(&(len as u16).to_le_bytes(), &mut out, &mut budget)?;
            encoder.write(&programs.pcomp, &mut out, &mut budget)?;
        }
    }
    for chunk in data.chunks(1 << 18) {
        budget.check_cancelled()?;
        budget.earn(chunk.len() as u64);
        encoder.write(chunk, &mut out, &mut budget)?;
    }
    encoder.finish(&mut out);
    out.push(253);
    out.extend(sha1);
    out.push(255);
    Ok(out)
}

/// Read a block of another archive and give it a new name.
fn copy_block(store: &Store, id: usize, name: &str, ctx: &Ctx) -> Result<Vec<u8>> {
    ctx.check_cancelled()?;
    let block = &store.index.blocks[id];
    let mut data = store
        .source
        .read_vec_at(block.start, block.packed as usize)?;
    let wrong = || Error::corrupt("a data block has an unexpected header");
    let start = MARK.len() + 2;
    let header = data.get(start..).and_then(<[u8]>::first_chunk);
    let len = u16::from_le_bytes(*header.ok_or_else(wrong)?);
    let at = start + 2 + usize::from(len);
    match data.get_mut(at..at + name.len() + 2) {
        Some([1, old @ .., 0]) if old.starts_with(b"jDC") => old.copy_from_slice(name.as_bytes()),
        _ => return Err(wrong()),
    }
    Ok(data)
}

impl ZpaqWriter {
    pub fn new(output: Output, options: &CreateOptions, ctx: &Ctx) -> Result<Self> {
        if options.password.is_some() && options.stub.is_some() {
            return Err(Error::unsupported_operation(
                "nothing in an encrypted ZPAQ archive tells where it begins behind a program",
            ));
        }
        let level = match options.level {
            0 => 0,
            1..=3 => 1,
            4..=6 => 2,
            _ => 3,
        };
        let block_size = (if level < 2 { 16 } else { 64 } << 20) - RESERVED;
        // The better methods sort all suffixes, which takes 4 bytes for each. The
        // rest is for input, output and tables.
        let memory = block_size as u64 * 7;
        let threads = ctx.threads().min((MEMORY / memory) as usize).max(1);
        let context = ctx.clone();
        let mut writer = ZpaqWriter {
            output: Sink::new(output, options)?,
            level,
            block_size,
            block: Vec::new(),
            contents: Contents::default(),
            fragments: Vec::new(),
            known: HashMap::new(),
            blocks: Vec::new(),
            packed_sizes: Vec::new(),
            pool: OrderedPool::new(threads, move |job| match job {
                Job::Compress { data, method, name } => compress(data, &method, &name, &context),
                Job::Copy { store, block, name } => copy_block(&store, block, &name, &context),
            }),
            queue: threads + 1,
            queued: 0,
            files: Vec::new(),
            date: 0,
            sources: Vec::new(),
            summary: WriteSummary::default(),
        };
        // Reserve the place; the size is not known yet.
        writer.write_start(0, ctx)?;
        Ok(writer)
    }

    fn name(&self, kind: char, number: u32) -> String {
        let date = if self.date == 0 {
            DEFAULT_DATE
        } else {
            self.date
        };
        format!("jDC{date:014}{kind}{number:010}")
    }

    /// The first block of the update, which always has the same length.
    fn write_start(&mut self, data_size: u64, ctx: &Ctx) -> Result<()> {
        let method = Method::choose(0, 8, Traits::default());
        let name = self.name('c', 1);
        let block = compress(data_size.to_le_bytes().to_vec(), &method, &name, ctx)?;
        self.output.write(&block)?;
        Ok(())
    }

    fn write_packed(&mut self, packed: Result<Vec<u8>>) -> Result<()> {
        let packed = packed?;
        self.queued -= 1;
        let size = u32::try_from(packed.len())
            .map_err(|_| Error::limit("a compressed block is larger than 4 GiB"))?;
        self.packed_sizes.push(size);
        self.output.write(&packed)?;
        Ok(())
    }

    fn submit(&mut self, job: Job) -> Result<()> {
        while self.queued >= self.queue
            && let Some(packed) = self.pool.next()
        {
            self.write_packed(packed)?;
        }
        self.queued += 1;
        self.pool.submit(job);
        while let Some(packed) = self.pool.try_next() {
            self.write_packed(packed)?;
        }
        Ok(())
    }

    /// Compress the block apart from the last `keep` bytes, which start the next.
    fn end_block(&mut self, keep: usize) -> Result<()> {
        let count = self.contents.fragments;
        if count == 0 {
            return Ok(());
        }
        let first = self.fragments.len() as u32 - count + 1;
        let mut next = Vec::with_capacity(self.block_size.min(1 << 24));
        let end = self.block.len() - keep;
        next.extend_from_slice(&self.block[end..]);
        self.block.truncate(end);
        let mut data = std::mem::replace(&mut self.block, next);
        for fragment in &self.fragments[first as usize - 1..] {
            data.extend(fragment.size.to_le_bytes());
        }
        // The number of the first one is left out, so that it may change.
        data.extend([0; 4]);
        data.extend(count.to_le_bytes());
        let traits = self.contents.traits(data.len());
        self.contents = Contents::default();
        self.blocks.push(first);
        self.submit(Job::Compress {
            method: Method::choose(self.level, data.len(), traits),
            data,
            name: self.name('d', first),
        })
    }

    /// The fragment at the end of the block is complete. Returns its number.
    fn end_fragment(&mut self, scanner: &Scanner, new_file: Option<u64>) -> Result<u32> {
        let size = scanner.size();
        let start = self.block.len() - size;
        let sha1 = <[u8; 20]>::from(Sha1::digest(&self.block[start..]));
        if let Some(&number) = self.known.get(&sha1) {
            self.block.truncate(start);
            return Ok(number);
        }
        let max = self.block_size;
        if self.contents.is_full(scanner, start, max)
            || new_file.is_some_and(|file| self.contents.is_unrelated(scanner, start, file, max))
        {
            self.end_block(size)?;
        }
        self.contents.add(scanner);
        self.add_fragment(Fragment {
            sha1,
            size: size as u32,
            offset: 0,
        })
    }

    fn add_fragment(&mut self, fragment: Fragment) -> Result<u32> {
        self.fragments.push(fragment);
        let number = u32::try_from(self.fragments.len())
            .map_err(|_| Error::limit("the archive has too many fragments"))?;
        if fragment.sha1 != [0; 20] {
            self.known.entry(fragment.sha1).or_insert(number);
        }
        Ok(number)
    }

    /// Read a file and return the numbers of its fragments.
    fn add_data(&mut self, data: &mut dyn Read, size: u64) -> Result<Vec<u32>> {
        const STEP: usize = 1 << 18;
        let mut numbers = Vec::new();
        let mut scanner = Scanner::default();
        let mut buf = vec![0; STEP];
        loop {
            let len = match data.read(&mut buf) {
                Ok(0) => break,
                Ok(len) => len,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            };
            let mut rest = &buf[..len];
            while !rest.is_empty() {
                let (taken, ended) = scanner.scan(rest);
                self.block.extend_from_slice(&rest[..taken]);
                rest = &rest[taken..];
                if ended {
                    let new_file = numbers.is_empty().then_some(size);
                    numbers.push(self.end_fragment(&scanner, new_file)?);
                    scanner = Scanner::default();
                }
            }
        }
        // zpaq always ends with an incomplete fragment, even if it is empty.
        let new_file = numbers.is_empty().then_some(size);
        numbers.push(self.end_fragment(&scanner, new_file)?);
        Ok(numbers)
    }

    /// Take over the blocks of a file in another archive.
    fn copy_data(&mut self, file: &RawFile) -> Result<Vec<u32>> {
        let store = &file.store;
        let known = self.sources.iter().position(|(s, _)| Arc::ptr_eq(s, store));
        let source = known.unwrap_or_else(|| {
            self.sources.push((store.clone(), HashMap::new()));
            self.sources.len() - 1
        });
        let index = &store.index;
        let mut numbers = Vec::new();
        for (id, piece) in index.pieces(file.entry) {
            let id = id.ok_or_else(|| Error::corrupt("the archive lacks a part of the data"))?;
            let block = &index.blocks[id];
            let first = match self.sources[source].1.get(&id) {
                Some(&first) => first,
                None => {
                    self.end_block(0)?;
                    let first = self.fragments.len() as u32 + 1;
                    self.sources[source].1.insert(id, first);
                    self.blocks.push(first);
                    for &fragment in index.fragments_of(block) {
                        self.add_fragment(fragment)?;
                    }
                    self.submit(Job::Copy {
                        store: store.clone(),
                        block: id,
                        name: self.name('d', first),
                    })?;
                    first
                }
            };
            let start = first + (piece.first - block.first);
            numbers.extend(start..start + piece.count);
        }
        Ok(numbers)
    }

    fn add_file(&mut self, name: Vec<u8>, meta: &Metadata, fragments: Vec<u32>) {
        let file_type = match meta.kind {
            EntryKind::Directory => DIRECTORY_TYPE,
            _ => FILE_TYPE,
        };
        let attributes = match (meta.unix_mode, meta.dos_attributes) {
            (Some(mode), _) => {
                let [a, b, _, _] = (mode & 0o7777 | file_type).to_le_bytes();
                vec![b'u', a, b]
            }
            (None, Some(attributes)) => {
                let [a, b, c, d] = attributes.to_le_bytes();
                vec![b'w', a, b, c, d]
            }
            (None, None) => Vec::new(),
        };
        self.files.push(File {
            name,
            date: meta.modified.map_or(0, to_decimal),
            attributes,
            fragments,
        });
    }

    /// Write the tables of fragments and the list of files.
    fn write_index(&mut self, ctx: &Ctx) -> Result<()> {
        let method = Method::choose(0, 0, Traits::default());
        let ends = self.blocks.iter().skip(1).map(|&first| first as usize - 1);
        let ends: Vec<usize> = ends.chain([self.fragments.len()]).collect();
        for ((&first, end), packed) in self.blocks.iter().zip(ends).zip(&self.packed_sizes) {
            let mut table = packed.to_le_bytes().to_vec();
            for fragment in &self.fragments[first as usize - 1..end] {
                table.extend(fragment.sha1);
                table.extend(fragment.size.to_le_bytes());
            }
            let block = compress(table, &method, &self.name('h', first), ctx)?;
            self.output.write(&block)?;
        }

        // If a name occurs twice, the later one counts.
        let mut files = std::mem::take(&mut self.files);
        files.sort_by(|a, b| a.name.cmp(&b.name));
        let default_date = if self.date == 0 {
            DEFAULT_DATE
        } else {
            self.date
        };
        let mut list = Vec::new();
        let mut number = 0;
        for (i, file) in files.iter().enumerate() {
            let date = if file.date == 0 {
                default_date
            } else {
                file.date
            };
            list.extend(date.to_le_bytes());
            list.extend(&file.name);
            list.push(0);
            list.extend((file.attributes.len() as u32).to_le_bytes());
            list.extend(&file.attributes);
            list.extend((file.fragments.len() as u32).to_le_bytes());
            list.extend(file.fragments.iter().flat_map(|n| n.to_le_bytes()));
            if list.len() > LIST_BLOCK || i + 1 == files.len() {
                number += 1;
                let method = Method::choose(1, list.len(), Traits::default());
                let name = self.name('i', number);
                let block = compress(std::mem::take(&mut list), &method, &name, ctx)?;
                self.output.write(&block)?;
            }
        }
        Ok(())
    }
}

impl ArchiveWriter for ZpaqWriter {
    fn add(&mut self, entry: NewEntry<'_>, ctx: &Ctx) -> Result<()> {
        let NewEntry {
            path,
            meta,
            mut data,
        } = entry;
        ctx.start_entry(&path);
        let mut name = path.clone().into_bytes();
        if meta.kind.is_dir() {
            name.push(b'/');
        }
        if name.len() > 65535 || name.contains(&0) {
            let error = Error::invalid_argument("the name cannot be stored in a ZPAQ archive");
            self.fail(path, &error, ctx);
            return Ok(());
        }
        if let Some(modified) = meta.modified {
            let date = to_decimal(modified);
            self.date = self.date.max(date);
            let seconds = |time| to_unix_nanos(time).0;
            if from_decimal(date).is_none_or(|date| seconds(date) != seconds(modified)) {
                ctx.warn(
                    "time_changed",
                    "the format has only dates from 1900 to 2999",
                    Some(&path),
                );
            }
        }
        let mut size = 0;
        let fragments = match &mut data {
            _ if meta.kind.is_dir() => Vec::new(),
            EntryData::Raw(raw) => {
                size = raw.size.unwrap_or(0);
                let file = raw
                    .payload
                    .downcast_ref::<RawFile>()
                    .filter(|_| raw.format == FORMAT.id)
                    .ok_or_else(|| Error::internal("raw entry passed to a foreign writer"))?;
                let fragments = self.copy_data(file).map_err(|e| e.with_entry(&*path))?;
                ctx.advance(size);
                fragments
            }
            data => {
                let expected = data.size_hint().unwrap_or(0);
                let before = Checkpoint::new(self);
                let mut reader = ProgressReader::new(data.open()?, ctx);
                let result = self.add_data(&mut reader, expected);
                size = reader.count();
                match (result, reader.take_failure()) {
                    (Ok(fragments), _) => fragments,
                    (Err(_), Some(error)) => {
                        before.restore(self);
                        self.fail(path, &error, ctx);
                        return Ok(());
                    }
                    (Err(error), None) => return Err(error.with_entry(path)),
                }
            }
        };
        self.add_file(name, &meta, fragments);
        self.summary.entries += 1;
        self.summary.input_bytes += size;
        ctx.finish_entry(&path, Ok(()));
        Ok(())
    }

    fn finish(mut self: Box<Self>, ctx: &Ctx) -> Result<WriteSummary> {
        self.end_block(0)?;
        while let Some(packed) = self.pool.next() {
            self.write_packed(packed)?;
        }
        self.write_index(ctx)?;
        let data_size = self.packed_sizes.iter().map(|&size| u64::from(size)).sum();
        let start = if self.output.cipher.is_some() {
            SALT_LEN
        } else {
            0
        };
        self.output.output.seek(SeekFrom::Start(start as u64))?;
        self.write_start(data_size, ctx)?;
        self.output.output.seek(SeekFrom::End(0))?;
        let ZpaqWriter {
            output,
            mut summary,
            ..
        } = *self;
        summary.output_bytes = output.output.len();
        summary.files = output.output.commit()?;
        Ok(summary)
    }
}

impl ZpaqWriter {
    fn fail(&mut self, path: String, error: &Error, ctx: &Ctx) {
        ctx.finish_entry(&path, Err(error));
        self.summary.failures.push(InputFailure::new(path, error));
    }
}

/// The state before a file was added, in case it cannot be read to the end.
struct Checkpoint {
    blocks: usize,
    len: usize,
    contents: Contents,
    fragments: usize,
}

impl Checkpoint {
    fn new(writer: &ZpaqWriter) -> Self {
        Checkpoint {
            blocks: writer.blocks.len(),
            len: writer.block.len(),
            contents: writer.contents.clone(),
            fragments: writer.fragments.len(),
        }
    }

    fn restore(self, writer: &mut ZpaqWriter) {
        if writer.blocks.len() == self.blocks {
            for fragment in writer.fragments.drain(self.fragments..) {
                writer.known.remove(&fragment.sha1);
            }
            writer.block.truncate(self.len);
            writer.contents = self.contents;
        } else {
            // Some of it has been written already. Nothing refers to it, which
            // is allowed, but the current fragment is not complete.
            let sizes = writer
                .fragments
                .iter()
                .rev()
                .take(writer.contents.fragments as usize);
            let complete: usize = sizes.map(|fragment| fragment.size as usize).sum();
            writer.block.truncate(complete);
        }
    }
}
