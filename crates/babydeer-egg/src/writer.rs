//! Creating archives.
//!
//! Files are packed on several threads and written in their order. Large ones are packed
//! while they are being written, and the sizes and checksums in front of the data are
//! corrected afterwards. Where a method can use only one thread for a block, they are cut
//! into several.

use std::{
    collections::{HashSet, VecDeque},
    fs::File,
    io::{self, BufReader, Cursor, Read, Seek, SeekFrom, Write},
    mem,
    sync::Arc,
};

use babydeer_core::{
    Ctx, Entry, EntryKind, Error, Metadata, Result, ResultExt,
    output::Output,
    parallel::OrderedPool,
    reader::{Flow, Selection},
    source::SourceExt,
    writer::{
        ArchiveWriter, CreateOptions, EntryData, InputFailure, NewEntry, ProgressReader, RawEntry,
        WriteSummary,
    },
};
use jiff::tz::TimeZone;

use crate::{
    crypt::Encryptor,
    header::{Header, line_ends},
    input::{Input, limit},
    pack::{BlockPacker, PackedFile, Packing, STEP, Spool, fill, pack, pack_bytes},
    reader::{Archive, RawFile, checksum},
    record::{Cipher, DATA_MAX, Method, RECORD_LEN, magic, record},
    scan::Block,
    settings::Settings,
    split::VolumeWriter,
};

// Unit tests have smaller limits, so that they need less data to reach them.

/// Files up to this size are read at once and packed next to others.
const SMALL: u64 = if cfg!(test) { 256 << 10 } else { 8 << 20 };
/// Memory and temporary space for all files that are being packed.
const IN_FLIGHT_MAX: u64 = 2 << 30;
/// Entries waiting for others in front of them.
const QUEUE_MAX: usize = 10_000;

/// Work for another thread.
struct Job {
    data: JobData,
    packing: Packing,
    ctx: Ctx,
}

enum JobData {
    Bytes(Vec<u8>),
    File(File, u64),
}

/// A packed file and, if it is encrypted, the data of its ENCRYPT record.
type Ready = (PackedFile, Option<Vec<u8>>);

/// The inner error tells why the file could not be read.
type Outcome = Result<Ready, Error>;

fn work(settings: &Settings, job: Job, threads: usize) -> Result<Outcome> {
    let Job { data, packing, ctx } = job;
    let packed = match data {
        JobData::Bytes(bytes) => {
            let (compressors, folder) = (&settings.compressors, &settings.folder);
            pack_bytes(bytes, packing, compressors, folder, &ctx)?
        }
        JobData::File(file, size) => {
            match pack_file(&file, size, packing, settings, threads, &ctx)? {
                Ok(packed) => packed,
                Err(error) => return Ok(Err(error)),
            }
        }
    };
    ctx.check_cancelled()?;
    encrypt(packed, settings).map(Ok)
}

fn pack_file(
    mut file: &File,
    size: u64,
    packing: Packing,
    settings: &Settings,
    threads: usize,
    ctx: &Ctx,
) -> Result<Result<PackedFile, Error>> {
    if size <= together(&packing) {
        let reading = reading(&packing, ctx);
        let mut reader = ProgressReader::new(file.take(limit(size)), &reading);
        let mut bytes = Vec::with_capacity(size as usize);
        let (compressors, folder) = (&settings.compressors, &settings.folder);
        return match reader.read_to_end(&mut bytes) {
            Ok(_) => pack_bytes(bytes, packing, compressors, folder, ctx).map(Ok),
            Err(e) => reader.take_failure().map(Err).ok_or(e.into()),
        };
    }
    let reader = ProgressReader::new(file.take(limit(size)), ctx);
    let mut input = BufReader::with_capacity(STEP, reader);
    let packed = match pack(&mut input, packing, size, threads, &settings.folder) {
        Err(e) => return input.get_mut().take_failure().map(Err).ok_or(e),
        Ok(packed) => packed,
    };
    if packing.method == Method::Store || packed.data.len() < packed.size {
        return Ok(Ok(packed));
    }
    // It has become longer, so take it as it is. This does not count as progress.
    file.rewind()?;
    let reader = ProgressReader::scaled(file.take(limit(size)), ctx, size, 0);
    let mut input = BufReader::with_capacity(STEP, reader);
    match pack(&mut input, Packing::STORE, size, threads, &settings.folder) {
        Err(e) => input.get_mut().take_failure().map(Err).ok_or(e),
        Ok(packed) => Ok(Ok(packed)),
    }
}

/// Pieces from all over a file that show what its content is like.
fn samples(mut file: &File, size: u64) -> Result<Vec<u8>> {
    const COUNT: u64 = 32;
    const LEN: u64 = 2 << 10;
    let mut samples = Vec::new();
    for start in (0..COUNT).map(|i| size / COUNT * i) {
        file.seek(SeekFrom::Start(start))?;
        // Whoever reads the whole file will meet the same error and report it.
        if file.take(LEN).read_to_end(&mut samples).is_err() {
            break;
        }
    }
    file.rewind()?;
    Ok(samples)
}

/// Files up to this size are packed next to others, each on one thread.
fn together(packing: &Packing) -> u64 {
    packing.part_len().unwrap_or(0).max(SMALL)
}

/// For reading what [`pack_bytes`] gets: whichever of the two takes longer is progress.
fn reading(packing: &Packing, ctx: &Ctx) -> Ctx {
    if packing.is_slow() {
        ctx.quiet_child()
    } else {
        ctx.clone()
    }
}

/// Pack a large file in parts of `len` on several threads. `take` gets them in their
/// order. Returns the size of the file.
fn pack_parts(
    input: &mut dyn Read,
    len: u64,
    packing: Packing,
    settings: &Arc<Settings>,
    ctx: &Ctx,
    mut take: impl FnMut(PackedFile) -> Result<()>,
) -> Result<u64> {
    let affordable = IN_FLIGHT_MAX / (len + packing.memory(len));
    let threads = usize::try_from(affordable).unwrap_or(usize::MAX);
    let threads = threads.clamp(1, ctx.threads().max(1));
    let mut pool = OrderedPool::new(threads, {
        let (settings, ctx) = (Arc::clone(settings), ctx.clone());
        move |part| {
            let (compressors, folder) = (&settings.compressors, &settings.folder);
            pack_bytes(part, packing, compressors, folder, &ctx)
        }
    });
    let mut size = 0;
    let mut waiting = 0;
    let mut is_complete = false;
    loop {
        // One more than there are threads, so that none of them has to wait.
        while !is_complete && waiting <= threads {
            let mut part = Vec::new();
            (&mut *input).take(len).read_to_end(&mut part)?;
            is_complete = (part.len() as u64) < len;
            if !part.is_empty() {
                size += part.len() as u64;
                waiting += 1;
                pool.submit(part);
            }
        }
        let Some(part) = pool.next() else {
            return Ok(size);
        };
        waiting -= 1;
        take(part?)?;
    }
}

fn encrypt(mut file: PackedFile, settings: &Settings) -> Result<Ready> {
    let encryption = settings.encryption.as_ref();
    let Some((cipher, password)) = encryption.filter(|_| !file.blocks.is_empty()) else {
        return Ok((file, None));
    };
    let (mut encryptor, mut record) = Encryptor::new(*cipher, password, checksum(&file.blocks))?;
    file.data.transform(|data| encryptor.encrypt(data))?;
    record.extend(encryptor.finish());
    Ok((file, Some(record)))
}

/// Encrypts data on its way to the archive.
struct Encrypting<'a> {
    output: &'a mut VolumeWriter,
    encryptor: Option<&'a mut Encryptor>,
    buf: Vec<u8>,
}

impl Write for Encrypting<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let Some(encryptor) = &mut self.encryptor else {
            return self.output.write(data);
        };
        let data = &data[..data.len().min(STEP)];
        self.buf.clear();
        self.buf.extend_from_slice(data);
        encryptor.encrypt(&mut self.buf);
        self.output.write_all(&self.buf)?;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// An entry whose turn has not come yet.
#[derive(Debug)]
struct Queued {
    header: Header,
    /// What is reserved for packing its content. `None` if it has none.
    cost: Option<u64>,
}

/// The files of a solid archive.
struct Solid {
    entries: Vec<(Header, u64)>,
    /// The block that is not full yet, and all before it.
    current: Option<BlockPacker<Spool>>,
    /// What has been packed, while there is no such block.
    packed: Option<Spool>,
    blocks: Vec<Block>,
}

impl Solid {
    fn new(settings: &Settings) -> Self {
        Solid {
            entries: Vec::new(),
            current: None,
            packed: Some(Spool::new(&settings.folder)),
            blocks: Vec::new(),
        }
    }

    fn add(&mut self, input: &mut Input<'_>, packing: Packing, threads: usize) -> Result<u64> {
        let mut input = BufReader::with_capacity(STEP, input);
        let mut size = 0;
        while !fill(&mut input)?.is_empty() {
            if self.current.as_ref().is_some_and(BlockPacker::is_full) {
                self.close_block()?;
            }
            let packer = match &mut self.current {
                Some(packer) => packer,
                current => {
                    let missing = || Error::internal("the packed data is lost after an error");
                    let packed = self.packed.take().ok_or_else(missing)?;
                    current.insert(BlockPacker::new(packing, None, threads, packed)?)
                }
            };
            size += packer.feed(&mut input)?;
        }
        Ok(size)
    }

    fn close_block(&mut self) -> Result<()> {
        if let Some(packer) = self.current.take() {
            let last = |b: &Block| b.offset + u64::from(b.packed);
            let offset = self.blocks.last().map_or(0, last);
            let (block, packed) = packer.finish()?;
            self.blocks.push(Block { offset, ..block });
            self.packed = Some(packed);
        }
        Ok(())
    }
}

/// Entries taken over from a solid archive. Only when all have arrived it is clear
/// whether the packed data can be used as it is.
struct Group {
    archive: Arc<Archive>,
    members: Vec<(Header, usize)>,
}

/// Creates an archive.
pub struct Writer {
    settings: Arc<Settings>,
    /// Until something is written.
    output: Option<Output>,
    volumes: Option<VolumeWriter>,
    solid: Option<Solid>,
    /// The archive may become solid if it takes over files from a solid one.
    may_be_solid: bool,
    group: Option<Group>,
    pool: OrderedPool<Job, Outcome>,
    queue: VecDeque<Queued>,
    in_flight: u64,
    folders: Folders,
    comment: Option<Vec<u8>>,
    next_id: u32,
    summary: WriteSummary,
    zone: TimeZone,
}

impl Writer {
    pub fn new(output: Output, options: &CreateOptions, ctx: &Ctx) -> Result<Self> {
        let settings = Arc::new(Settings::new(options, output.folder(), ctx)?);
        let may_be_solid = options.password.is_none() && options.volume_size.is_none();
        let solid = options.solid == Some(true);
        if solid && !may_be_solid {
            return Err(Error::unsupported_operation(
                "solid EGG archives can neither have a password nor be split",
            ));
        }
        let comment = options.comment.as_deref().filter(|c| !c.is_empty());
        let comment = comment.map(line_ends);
        if comment.as_ref().is_some_and(|c| c.len() > DATA_MAX) {
            return Err(Error::invalid_argument(
                "the comment is too long for an EGG archive",
            ));
        }
        let shared = Arc::clone(&settings);
        Ok(Writer {
            output: Some(output),
            volumes: None,
            solid: (solid && settings.can_be_solid()).then(|| Solid::new(&settings)),
            may_be_solid: may_be_solid && options.solid != Some(false),
            group: None,
            pool: OrderedPool::new(ctx.threads(), move |job| work(&shared, job, 1)),
            settings,
            queue: VecDeque::new(),
            in_flight: 0,
            folders: Folders::default(),
            comment,
            next_id: 0,
            summary: WriteSummary::default(),
            zone: TimeZone::system(),
        })
    }

    fn volumes(&mut self) -> Result<&mut VolumeWriter> {
        self.start(false)
    }

    fn start(&mut self, solid: bool) -> Result<&mut VolumeWriter> {
        if let Some(output) = self.output.take() {
            self.volumes = Some(VolumeWriter::new(output, solid)?);
        }
        let missing = || Error::internal("the archive cannot be written after an error");
        self.volumes.as_mut().ok_or_else(missing)
    }

    /// Write what describes an entry. Returns the positions of FILE and ENCRYPT.
    fn write_header(
        &mut self,
        header: &Header,
        size: u64,
        encryption: Option<&[u8]>,
    ) -> Result<(u64, u64)> {
        let id = self.next_id;
        self.next_id = id
            .checked_add(1)
            .ok_or_else(|| Error::limit("an EGG archive cannot hold more files"))?;
        let output = self.volumes()?;
        let mut file = magic::FILE.to_le_bytes().to_vec();
        file.extend(id.to_le_bytes());
        file.extend(size.to_le_bytes());
        let file = output.record(&file)?;
        let name = record(magic::NAME, header.path.as_bytes());
        output.record(&name)?;
        if let Some(comment) = &header.comment {
            output.record(&record(magic::COMMENT, comment))?;
        }
        if let Some(info) = &header.windows {
            let mut data = info.time.to_le_bytes().to_vec();
            data.push(info.attributes);
            output.record(&record(magic::WINDOWS_INFO, &data))?;
        }
        if let Some(info) = &header.posix {
            let numbers = [info.mode, info.uid, info.gid].map(u32::to_le_bytes);
            let mut data = numbers.as_flattened().to_vec();
            data.extend(info.time.to_le_bytes());
            output.record(&record(magic::POSIX_INFO, &data))?;
        }
        let encrypt = match encryption {
            Some(data) => output.record(&record(magic::ENCRYPT, data))?,
            None => 0,
        };
        output.record(&END)?;
        Ok((file, encrypt))
    }

    /// Write what stands in front of the data of a block. Returns the position.
    fn write_block_header(&mut self, block: &Block) -> Result<u64> {
        let bytes = [&block.to_bytes()[..], &END].concat();
        self.volumes()?.record(&bytes)
    }

    fn write_packed(&mut self, header: &Header, file: Ready) -> Result<()> {
        let (mut file, encryption) = file;
        self.write_header(header, file.size, encryption.as_deref())?;
        for block in &file.blocks {
            self.write_block_header(block)?;
            io::copy(&mut file.data.block(block)?, self.volumes()?)?;
        }
        Ok(())
    }

    /// Write the entry at the front of the queue, if there is one and its content is
    /// packed. Returns whether that was the case.
    fn write_next(&mut self, wait: bool, ctx: &Ctx) -> Result<bool> {
        let Some(next) = self.queue.front() else {
            return Ok(false);
        };
        let mut outcome = None;
        if next.cost.is_some() {
            let result = if wait {
                self.pool.next()
            } else {
                self.pool.try_next()
            };
            let Some(result) = result else {
                return Ok(false);
            };
            outcome = Some(result.at_entry(&*next.header.path)?);
        }
        let Some(Queued { header, cost }) = self.queue.pop_front() else {
            return Ok(false);
        };
        self.in_flight -= cost.unwrap_or(0);
        match outcome {
            None => {
                self.write_header(&header, 0, None)?;
                self.done(&header.path, 0, ctx);
            }
            Some(Ok(file)) => {
                let size = file.0.size;
                self.write_packed(&header, file).at_entry(&*header.path)?;
                self.done(&header.path, size, ctx);
            }
            Some(Err(error)) => self.failed(header.path, &error, ctx),
        }
        Ok(true)
    }

    /// Write everything that is waiting.
    fn drain(&mut self, ctx: &Ctx) -> Result<()> {
        while self.write_next(true, ctx)? {}
        Ok(())
    }

    fn done(&mut self, path: &str, size: u64, ctx: &Ctx) {
        self.summary.entries += 1;
        self.summary.input_bytes += size;
        ctx.finish_entry(path, Ok(()));
    }

    fn failed(&mut self, path: String, error: &Error, ctx: &Ctx) {
        ctx.finish_entry(&path, Err(error));
        self.summary.failures.push(InputFailure::new(path, error));
    }

    /// An entry without content.
    fn add_empty(&mut self, header: Header, ctx: &Ctx) -> Result<()> {
        if let Some(solid) = &mut self.solid {
            let path = header.path.clone();
            solid.entries.push((header, 0));
            self.done(&path, 0, ctx);
            return Ok(());
        }
        if self.queue.len() >= QUEUE_MAX {
            self.write_next(true, ctx)?;
        }
        self.queue.push_back(Queued { header, cost: None });
        while self.write_next(false, ctx)? {}
        Ok(())
    }

    /// Let another thread pack an entry.
    fn submit(
        &mut self,
        header: Header,
        data: JobData,
        size: u64,
        packing: Packing,
        ctx: &Ctx,
    ) -> Result<()> {
        let cost = size + packing.memory(size);
        while self.pool.is_full() || self.in_flight > 0 && self.in_flight + cost > IN_FLIGHT_MAX {
            self.write_next(true, ctx)?;
        }
        self.in_flight += cost;
        self.pool.submit(Job {
            data,
            packing,
            ctx: ctx.clone(),
        });
        self.queue.push_back(Queued {
            header,
            cost: Some(cost),
        });
        while self.write_next(false, ctx)? {}
        Ok(())
    }

    fn add_file(&mut self, header: Header, file: File, ctx: &Ctx) -> Result<()> {
        let size = match file.metadata() {
            Ok(metadata) => metadata.len(),
            Err(e) => {
                self.failed(header.path, &e.into(), ctx);
                return Ok(());
            }
        };
        let packing = self.settings.packing(&header.path);
        if self.solid.is_none() && size <= together(&packing) {
            return self.submit(header, JobData::File(file, size), size, packing, ctx);
        }
        if self.solid.is_none() && self.needs_checksum_first() && !packing.is_slow() {
            self.drain(ctx)?;
            let job = Job {
                data: JobData::File(file, size),
                packing,
                ctx: ctx.clone(),
            };
            return match work(&self.settings, job, ctx.threads())? {
                Ok(file) => {
                    let size = file.0.size;
                    self.write_packed(&header, file)?;
                    self.done(&header.path, size, ctx);
                    Ok(())
                }
                Err(error) => {
                    self.failed(header.path, &error, ctx);
                    Ok(())
                }
            };
        }
        let packing = match packing.is_slow() && self.solid.is_none() {
            true => packing.for_parts(&samples(&file, size)?),
            false => packing,
        };
        let reader = Box::new((&file).take(limit(size)));
        self.add_data(header, reader, Some(size), packing, ctx)
    }

    /// ZipCrypto begins with a part of the checksum of the file.
    fn needs_checksum_first(&self) -> bool {
        let encryption = self.settings.encryption.as_ref();
        encryption.is_some_and(|(cipher, _)| *cipher == Cipher::ZipCrypto)
    }

    fn add_stream(
        &mut self,
        header: Header,
        reader: Box<dyn Read + '_>,
        size: Option<u64>,
        ctx: &Ctx,
    ) -> Result<()> {
        let packing = self.settings.packing(&header.path);
        self.add_data(header, reader, size, packing, ctx)
    }

    fn add_data(
        &mut self,
        header: Header,
        reader: Box<dyn Read + '_>,
        size: Option<u64>,
        packing: Packing,
        ctx: &Ctx,
    ) -> Result<()> {
        let (reading, len) = match self.solid {
            None => (reading(&packing, ctx), together(&packing)),
            Some(_) => (ctx.clone(), SMALL),
        };
        let mut input = Input::new(reader, size, &reading);
        // As long as nothing has been written, an entry that cannot be read can be
        // left out.
        let complete = match input.preview(len) {
            Ok(complete) => complete,
            Err(e) => {
                let error = input.reason(e)?;
                self.failed(header.path, &error, ctx);
                return Ok(());
            }
        };
        if let Some(solid) = &mut self.solid {
            let path = header.path.clone();
            let size = solid.add(&mut input, self.settings.solid_packing(), ctx.threads())?;
            solid.entries.push((header, size));
            self.finish_large(path, size, input, ctx);
            return Ok(());
        }
        if complete {
            let bytes = input.start.into_inner();
            let size = bytes.len() as u64;
            return self.submit(header, JobData::Bytes(bytes), size, packing, ctx);
        }
        self.drain(ctx)?;
        let packing = match packing.is_part {
            true => packing,
            false => packing.for_parts(input.start.get_ref()),
        };
        if self.needs_checksum_first() {
            let mut input = BufReader::with_capacity(STEP, input);
            let settings = &self.settings;
            let file = if let Some(len) = settings.part_len(&packing) {
                let mut file = PackedFile::new(&settings.folder);
                let add = |part| file.append(part);
                pack_parts(&mut input, len, packing, settings, ctx, add)?;
                file
            } else {
                let size = size.unwrap_or(u64::MAX);
                pack(&mut input, packing, size, ctx.threads(), &settings.folder)?
            };
            let size = file.size;
            self.write_packed(&header, encrypt(file, &self.settings)?)?;
            self.finish_large(header.path, size, input.into_inner(), ctx);
            return Ok(());
        }
        self.write_large(header, packing, input, ctx)
    }

    /// Pack a file while it is being written.
    fn write_large(
        &mut self,
        header: Header,
        packing: Packing,
        input: Input<'_>,
        ctx: &Ctx,
    ) -> Result<()> {
        let expected = input.size;
        let settings = Arc::clone(&self.settings);
        let mut encryption = match &settings.encryption {
            Some((cipher, password)) => Some(Encryptor::new(*cipher, password, 0)?),
            None => None,
        };
        // The authentication code comes last.
        let code_at = encryption.as_ref().map_or(0, |(_, record)| record.len());
        let mut record = encryption.as_ref().map(|(_, record)| record.clone());
        if let (Some(record), Some((cipher, _))) = (&mut record, &settings.encryption) {
            record.resize(1 + cipher.header_len(), 0);
        }
        let (file_at, encrypt_at) =
            self.write_header(&header, expected.unwrap_or(0), record.as_deref())?;

        let mut input = BufReader::with_capacity(STEP, input);
        let mut size = 0;
        if let Some(len) = settings.part_len(&packing) {
            let write = |mut part: PackedFile| {
                for block in &part.blocks {
                    self.write_block_header(block)?;
                    let mut output = Encrypting {
                        output: self.volumes()?,
                        encryptor: encryption.as_mut().map(|(encryptor, _)| encryptor),
                        buf: Vec::new(),
                    };
                    io::copy(&mut part.data.block(block)?, &mut output)?;
                }
                Ok(())
            };
            size = pack_parts(&mut input, len, packing, &settings, ctx, write)?;
        }
        while !fill(&mut input)?.is_empty() {
            let block = Block {
                method: packing.method as u8,
                ..Block::default()
            };
            let position = self.write_block_header(&block)?;
            let output = Encrypting {
                output: self.volumes()?,
                encryptor: encryption.as_mut().map(|(encryptor, _)| encryptor),
                buf: Vec::new(),
            };
            let left = expected.and_then(|e| e.checked_sub(size));
            let mut packer = BlockPacker::new(packing, left, ctx.threads(), output)?;
            size += packer.feed(&mut input)?;
            let (block, _) = packer.finish()?;
            self.volumes()?.patch(position, &block.to_bytes())?;
        }
        let output = self.volumes()?;
        if Some(size) != expected {
            output.patch(file_at + 8, &size.to_le_bytes())?;
        }
        if let Some((encryptor, _)) = encryption {
            let position = encrypt_at + (RECORD_LEN + code_at) as u64;
            output.patch(position, &encryptor.finish())?;
        }
        self.finish_large(header.path, size, input.into_inner(), ctx);
        Ok(())
    }

    /// The entry is in the archive, even if some of its content could not be read.
    fn finish_large(&mut self, path: String, size: u64, input: Input<'_>, ctx: &Ctx) {
        match input.failure {
            None => self.done(&path, size, ctx),
            Some(error) => {
                self.summary.entries += 1;
                self.failed(path, &error, ctx);
            }
        }
    }

    fn add_raw(&mut self, path: String, meta: &Metadata, raw: RawEntry, ctx: &Ctx) -> Result<()> {
        let foreign = |_| Error::internal("the packed entry comes from another format");
        let raw = raw.payload.downcast::<RawFile>().map_err(foreign)?;
        let mut header = Header::new(path, meta, &self.zone, self.settings.posix, ctx)?;
        header.restore(&raw, meta, &self.zone);
        self.leave_folder(&header.path, ctx)?;
        if raw.archive.is_solid() {
            let same = |g: &Group| Arc::ptr_eq(&g.archive, &raw.archive);
            if !self.group.as_ref().is_some_and(same) {
                self.finish_group(false, ctx)?;
            }
            let group = self.group.get_or_insert_with(|| Group {
                archive: Arc::clone(&raw.archive),
                members: Vec::new(),
            });
            group.members.push((header, raw.index));
            return Ok(());
        }
        self.finish_group(false, ctx)?;
        if self.solid.is_some() {
            // Its content has to become a part of the common block.
            let data = raw.archive.content(raw.index, ctx)?;
            let failures = self.summary.failures.len();
            self.add_stream(header, data, raw.entry().size, ctx)?;
            return self.insist(failures);
        }

        self.drain(ctx)?;
        let member = raw.member();
        let encryption = member.encryption.as_ref();
        let encryption = encryption.map(|e| [&[e.id], &e.header[..]].concat());
        let size = raw.entry().size.unwrap_or(0);
        let blocks = raw.archive.blocks_of(raw.index);
        self.write_header(&header, size, encryption.as_deref())?;
        self.copy_blocks(blocks, &raw.archive, ctx)?;
        self.done(&header.path, size, ctx);
        Ok(())
    }

    fn copy_blocks(&mut self, blocks: &[Block], archive: &Archive, ctx: &Ctx) -> Result<()> {
        for block in blocks {
            self.write_block_header(block)?;
            let (packed, size) = (u64::from(block.packed), u64::from(block.size));
            let data = archive.source.cursor_at(block.offset, packed);
            let mut data = ProgressReader::scaled(data, ctx, packed, size);
            if io::copy(&mut data, self.volumes()?)? != packed {
                return Err(Error::truncated("the archive ends before the data does"));
            }
        }
        Ok(())
    }

    /// A new version of an archive must not lack what the old one has.
    fn insist(&self, failures: usize) -> Result<()> {
        match self.summary.failures.get(failures) {
            None => Ok(()),
            Some(f) => Err(Error::new(f.code, f.message.clone()).with_entry(&*f.path)),
        }
    }

    /// No more entries come from the solid archive that the last ones came from.
    /// `last` tells whether any others follow.
    fn finish_group(&mut self, last: bool, ctx: &Ctx) -> Result<()> {
        let Some(Group { archive, members }) = self.group.take() else {
            return Ok(());
        };
        let first = self.output.is_some()
            && self.queue.is_empty()
            && self.solid.as_ref().is_none_or(|s| s.entries.is_empty());
        if first && self.may_be_solid {
            let all = archive.blocks_of_all(members.iter().map(|(_, index)| *index));
            if let Some(blocks) = all.filter(|_| last) {
                self.start(!blocks.is_empty())?;
                for (header, index) in &members {
                    let size = archive.entry(*index).size.unwrap_or(0);
                    self.write_header(header, size, None)?;
                    self.done(&header.path, size, ctx);
                }
                return self.copy_blocks(blocks, &archive, ctx);
            }
            if self.settings.can_be_solid() {
                self.solid.get_or_insert_with(|| Solid::new(&self.settings));
            }
        }
        let failures = self.summary.failures.len();
        let selection: Selection = members.iter().map(|(_, index)| *index).collect();
        let mut headers = members.into_iter().map(|(header, _)| header);
        archive.read_solid(
            &selection,
            ctx,
            &mut |entry: &Entry, data: &mut dyn Read| {
                let missing = || Error::internal("an entry was read twice");
                let header = headers.next().ok_or_else(missing)?;
                match entry.size {
                    Some(0) => self.add_empty(header, ctx)?,
                    size => self.add_stream(header, Box::new(data), size, ctx)?,
                }
                self.insist(failures)?;
                Ok(Flow::Continue)
            },
        )
    }

    /// Folders are only written if they are empty; ALZip creates others because of
    /// the files in them.
    fn add_folder(&mut self, header: Header, ctx: &Ctx) -> Result<()> {
        self.leave_folder(&header.path, ctx)?;
        if self.folders.known.contains(&header.path) {
            ctx.finish_entry(&header.path, Ok(()));
        } else {
            self.folders.last = Some(header);
        }
        Ok(())
    }

    /// Decide about the last folder, now that the entry after it is known.
    fn leave_folder(&mut self, next: &str, ctx: &Ctx) -> Result<()> {
        self.folders.add_parents(next);
        match self.folders.last.take() {
            Some(folder) if self.folders.known.contains(&folder.path) => {
                ctx.finish_entry(&folder.path, Ok(()));
                Ok(())
            }
            Some(folder) => self.add_empty(folder, ctx),
            None => Ok(()),
        }
    }
}

const END: [u8; 4] = magic::END.to_le_bytes();

#[derive(Debug, Default)]
struct Folders {
    /// Folders that exist because there is something in them.
    known: HashSet<String>,
    /// It may turn out that something is in it.
    last: Option<Header>,
}

impl Folders {
    fn add_parents(&mut self, path: &str) {
        let mut rest = path;
        while let Some((parent, _)) = rest.rsplit_once('/') {
            if !self.known.insert(parent.to_owned()) {
                break;
            }
            rest = parent;
        }
    }
}

impl ArchiveWriter for Writer {
    fn add(&mut self, entry: NewEntry<'_>, ctx: &Ctx) -> Result<()> {
        let NewEntry { path, meta, data } = entry;
        if let EntryData::Raw(raw) = data {
            return self.add_raw(path, &meta, raw, ctx);
        }
        self.finish_group(false, ctx)?;
        let header = Header::new(path, &meta, &self.zone, self.settings.posix, ctx)?;
        match meta.kind {
            EntryKind::File => self.leave_folder(&header.path, ctx)?,
            EntryKind::Directory => return self.add_folder(header, ctx),
            _ => {
                return Err(Error::unsupported_operation(
                    "EGG archives can only hold files and folders",
                ));
            }
        }
        match data {
            EntryData::File { file, .. } => self.add_file(header, file, ctx),
            EntryData::Bytes(bytes) => {
                let size = bytes.len() as u64;
                self.add_stream(header, Box::new(Cursor::new(bytes)), Some(size), ctx)
            }
            EntryData::Stream { reader, size } => {
                self.add_stream(header, Box::new(reader), size, ctx)
            }
            EntryData::Empty | EntryData::Raw(_) => self.add_empty(header, ctx),
        }
    }

    fn finish(mut self: Box<Self>, ctx: &Ctx) -> Result<WriteSummary> {
        if let Some(folder) = self.folders.last.take() {
            self.add_empty(folder, ctx)?;
        }
        self.finish_group(true, ctx)?;
        self.drain(ctx)?;
        if let Some(mut solid) = self.solid.take() {
            solid.close_block()?;
            self.start(!solid.blocks.is_empty())?;
            for (header, size) in &solid.entries {
                self.write_header(header, *size, None)?;
            }
            for block in &solid.blocks {
                self.write_block_header(block)?;
                let packed = solid.packed.as_mut();
                let packed = packed.ok_or_else(|| Error::internal("a block is still open"))?;
                io::copy(&mut packed.block(block)?, self.volumes()?)?;
            }
        }
        if let Some(comment) = self.comment.take() {
            let comment = record(magic::COMMENT, &comment);
            self.volumes()?.record(&comment)?;
        }
        self.volumes()?.record(&END)?;
        ctx.check_cancelled()?;
        let mut summary = mem::take(&mut self.summary);
        let output = self.volumes.take();
        let output = output.ok_or_else(|| Error::internal("the archive is finished already"))?;
        (summary.files, summary.output_bytes) = output.finish()?;
        Ok(summary)
    }
}
