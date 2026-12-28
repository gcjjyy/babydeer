//! Writing archives.
//!
//! Small files are collected until there are enough for a block, sorted so that
//! similar ones are next to each other, and packed together. Programs get blocks of
//! their own because of the filters that help with them. Files that cannot be packed
//! any further, and files that are too large to be collected, are blocks of their own
//! as well.
//!
//! Threads pack the blocks, see [`encode`](crate::encode), and the thread that calls
//! the writer puts the results into the file in order. It also encrypts them, which
//! has to happen from the beginning to the end of a block.

use std::{
    io::{self, Read, Seek, SeekFrom, Write},
    mem,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use babydeer_core::{
    Ctx, Error, Password, Result,
    entry::{EntryKind, Metadata},
    output::Output,
    parallel::OrderedPool,
    source::SourceExt,
    time,
    writer::{
        ArchiveWriter, CreateOptions, EntryData, InputFailure, NewEntry, ProgressReader, RawEntry,
        WriteSummary, is_incompressible_name,
    },
};
use lzma_rust2::{EncodeMode, LzmaOptions, LzmaWriter, MfType, filter::bcj::BcjWriter};

use crate::{
    crypto::{BLOCK, Encryption, Key, Keys, Params},
    encode::{self, Plan, SharedBuffer, Stream, Task, Watch},
    header::{
        Contents, FileKind, FileRecord, NewCoder, NewFile, NewFolder, SIGNATURE, START_LEN, Start,
        describe_chain, packed_header,
    },
    links::{self, Attributes},
    methods,
    raw::{RawFolder, RawMember},
    sample::{self, Class},
};

/// Large files are read and copied in steps of this size.
const STEP: usize = 1 << 20;

pub struct SevenZWriter {
    plan: Arc<Plan>,
    /// For data that is stored as it is.
    copying: Arc<Plan>,
    /// Files waiting for enough others of their class, see [`Class`].
    groups: [Group; 3],
    /// Targets of symbolic links. Together they are found quickly.
    links: Group,
    /// A block that small files are still being added to, if blocks may become larger
    /// than what is collected at once.
    current: Option<Block>,
    /// Files for blocks of their own that have to wait until that one is complete.
    waiting: Group,
    raw: Option<RawBlock>,
    threads: Threads,
    sink: Sink,
    encrypt_names: bool,
    summary: WriteSummary,
}

/// A file whose content is in memory.
struct Member {
    record: FileRecord,
    data: Vec<u8>,
    /// Not worth the attempt to pack it.
    store: bool,
}

#[derive(Default)]
struct Group {
    members: Vec<Member>,
    size: u64,
}

impl Group {
    fn push(&mut self, member: Member) {
        self.size += member.data.len() as u64;
        self.members.push(member);
    }
}

/// A block of another archive that is being taken over.
struct RawBlock {
    folder: Arc<RawFolder>,
    files: Vec<NewFile>,
}

/// A block whose data is on its way to the threads.
struct Block {
    plan: Arc<Plan>,
    class: Class,
    buffer: Buffer,
    size: u64,
    /// Whether a part of it has been handed over.
    started: bool,
    /// The compressor, if this thread does the work.
    stream: Option<(Stream<SharedBuffer>, SharedBuffer)>,
    files: Vec<NewFile>,
}

impl Block {
    fn new(plan: &Arc<Plan>, class: Class) -> Self {
        let class = if plan.uses_filters() {
            class
        } else {
            Class::General
        };
        Block {
            plan: Arc::clone(plan),
            class,
            buffer: match class {
                Class::General => Buffer::Plain(Vec::new()),
                Class::X86 => Buffer::Filtered(BcjWriter::new_x86(Vec::new(), 0)),
                Class::Arm64 => Buffer::Filtered(BcjWriter::new_arm64(Vec::new(), 0)),
            },
            size: 0,
            started: false,
            stream: None,
            files: Vec::new(),
        }
    }
}

/// Collects a unit of data, after sending it through the filter if there is one.
enum Buffer {
    Plain(Vec<u8>),
    Filtered(BcjWriter<Vec<u8>>),
}

impl Buffer {
    /// The filter may keep a few bytes back until it has seen what follows them.
    fn len(&self) -> usize {
        match self {
            Buffer::Plain(data) => data.len(),
            Buffer::Filtered(filter) => filter.inner().len(),
        }
    }

    fn write(&mut self, data: &[u8]) -> Result<()> {
        match self {
            Buffer::Plain(buffer) => buffer.extend_from_slice(data),
            Buffer::Filtered(filter) => filter.write_all(data)?,
        }
        Ok(())
    }

    /// Everything so far. `last` if nothing follows.
    fn take(&mut self, last: bool) -> Result<Vec<u8>> {
        Ok(match self {
            Buffer::Plain(data) => mem::take(data),
            Buffer::Filtered(filter) if !last => mem::take(filter.inner_mut()),
            Buffer::Filtered(_) => match mem::replace(self, Buffer::Plain(Vec::new())) {
                Buffer::Filtered(filter) => filter.finish()?,
                Buffer::Plain(data) => data,
            },
        })
    }
}

struct Job {
    plan: Arc<Plan>,
    unit: Arc<Vec<u8>>,
    task: Task,
    end: Option<BlockEnd>,
    watch: Watch,
}

struct Packed {
    data: Vec<u8>,
    end: Option<BlockEnd>,
}

/// What is left to say about a block when all its data is there.
struct BlockEnd {
    plan: Arc<Plan>,
    class: Class,
    size: u64,
    files: Vec<NewFile>,
}

struct Threads {
    pool: OrderedPool<Job, Packed>,
    abandoned: Arc<AtomicBool>,
}

impl Threads {
    fn new(count: usize) -> Self {
        let work = |job: Job| {
            let last = job.end.is_some();
            let data = encode::pack(&job.plan, &job.unit, &job.task, last, &job.watch)?;
            Ok(Packed { data, end: job.end })
        };
        Threads {
            pool: OrderedPool::new(count, work),
            abandoned: Arc::default(),
        }
    }

    fn watch(&self, ctx: &Ctx) -> Watch {
        Watch {
            ctx: ctx.clone(),
            abandoned: Arc::clone(&self.abandoned),
        }
    }

    fn submit(&mut self, job: Job, sink: &mut Sink) -> Result<()> {
        let ctx = job.watch.ctx.clone();
        while self.pool.is_full()
            && let Some(packed) = self.pool.next()
        {
            sink.store(packed?, &ctx)?;
        }
        self.pool.submit(job);
        while let Some(packed) = self.pool.try_next() {
            sink.store(packed?, &ctx)?;
        }
        Ok(())
    }

    /// Wait until everything has been written.
    fn drain(&mut self, sink: &mut Sink, ctx: &Ctx) -> Result<()> {
        while let Some(packed) = self.pool.next() {
            sink.store(packed?, ctx)?;
        }
        Ok(())
    }
}

impl Drop for Threads {
    fn drop(&mut self) {
        self.abandoned.store(true, Ordering::Relaxed);
    }
}

/// The key for everything in the archive.
struct Lock {
    key: Arc<Key>,
    salt: [u8; BLOCK],
}

impl Lock {
    fn new(password: &Password, ctx: &Ctx) -> Result<Self> {
        let mut salt = [0; BLOCK];
        babydeer_codecs::random_bytes(&mut salt)?;
        let key = Keys::default().get(password, &Params::generate(&salt)?, ctx)?;
        Ok(Lock { key, salt })
    }
}

/// Puts packed data into the file.
struct Sink {
    output: Output,
    lock: Option<Lock>,
    contents: Contents,
    open: Option<OpenFolder>,
}

/// A folder of which a part has been written.
struct OpenFolder {
    encryption: Option<(Params, Encryption)>,
    /// Before the encryption.
    size: u64,
    written: u64,
}

impl OpenFolder {
    fn new(lock: Option<&Lock>) -> Result<Self> {
        let encryption = |lock: &Lock| -> Result<_> {
            let params = Params::generate(&lock.salt)?;
            let encryption = Encryption::new(&lock.key, &params);
            Ok((params, encryption))
        };
        Ok(OpenFolder {
            encryption: lock.map(encryption).transpose()?,
            size: 0,
            written: 0,
        })
    }

    fn write(&mut self, output: &mut Output, mut data: Vec<u8>, last: bool) -> Result<()> {
        self.size += data.len() as u64;
        if let Some((_, encryption)) = &mut self.encryption {
            encryption.encrypt(&mut data, last);
        }
        self.written += data.len() as u64;
        output.write_all(&data)?;
        Ok(())
    }

    /// The folder with the given coders, which are listed from the compressor to the
    /// last filter, together with the size of what each returns.
    fn finish(self, coders: Vec<NewCoder>, size: u64, files: usize) -> NewFolder {
        let mut coder_sizes = vec![size; coders.len()];
        let mut all = Vec::new();
        if let Some((params, _)) = self.encryption {
            all.push((methods::AES, params.to_properties()));
            coder_sizes.insert(0, self.size);
        }
        all.extend(coders);
        NewFolder {
            shape: describe_chain(&all),
            packed_sizes: vec![self.written],
            coder_sizes,
            crc: None,
            files,
        }
    }
}

impl Sink {
    fn store(&mut self, packed: Packed, ctx: &Ctx) -> Result<()> {
        let mut open = match self.open.take() {
            Some(open) => open,
            None => OpenFolder::new(self.lock.as_ref())?,
        };
        open.write(&mut self.output, packed.data, packed.end.is_some())?;
        let Some(end) = packed.end else {
            self.open = Some(open);
            return Ok(());
        };
        let mut coders = vec![end.plan.coder(end.size)];
        match end.class {
            Class::General => {}
            Class::X86 => coders.push((methods::OLD_BCJ_X86, Vec::new())),
            Class::Arm64 => coders.push((methods::ARM64, Vec::new())),
        }
        let folder = open.finish(coders, end.size, end.files.len());
        self.contents.folders.push(folder);
        for file in &end.files {
            ctx.finish_entry(&file.record.name, Ok(()));
        }
        self.contents.files.extend(end.files);
        Ok(())
    }

    /// Take back what was written of a folder that cannot be completed. Not every
    /// program can cope with one that contains no files.
    fn discard(&mut self) -> Result<()> {
        match self.open.take() {
            Some(open) => self.output.truncate(self.output.position() - open.written),
            None => Ok(()),
        }
    }

    /// Write the table of contents and say at the beginning where it is.
    fn finish(mut self, encrypt_names: bool) -> Result<(Output, Contents)> {
        let start = if self.contents.files.is_empty() && self.contents.others.is_empty() {
            Start {
                offset: 0,
                size: 0,
                crc: 0,
            }
        } else {
            let mut header = self.contents.to_bytes();
            let packed = pack_header(&header)?;
            if encrypt_names || packed.0.len() + 64 < header.len() {
                let position = self.output.position() - START_LEN as u64;
                let lock = self.lock.as_ref().filter(|_| encrypt_names);
                let mut open = OpenFolder::new(lock)?;
                open.write(&mut self.output, packed.0, true)?;
                let mut folder = open.finish(vec![packed.1], header.len() as u64, 1);
                folder.crc = Some(crc32fast::hash(&header));
                header = packed_header(&folder, position);
            }
            let start = Start {
                offset: self.output.position() - START_LEN as u64,
                size: header.len() as u64,
                crc: crc32fast::hash(&header),
            };
            self.output.write_all(&header)?;
            start
        };
        self.output.seek(SeekFrom::Start(0))?;
        self.output.write_all(&start.to_bytes())?;
        Ok((self.output, self.contents))
    }
}

/// The table of contents packed with LZMA, and the coder for that.
fn pack_header(header: &[u8]) -> Result<(Vec<u8>, NewCoder)> {
    let dictionary = header.len().clamp(64 << 10, 8 << 20) as u32;
    // That of a million files should not take minutes.
    let options = if header.len() <= 4 << 20 {
        LzmaOptions::new(dictionary, 3, 0, 2, EncodeMode::Normal, 128, MfType::Bt4, 0)
    } else {
        LzmaOptions::new(dictionary, 3, 0, 2, EncodeMode::Fast, 64, MfType::Hc4, 16)
    };
    let mut writer = LzmaWriter::new_no_header(Vec::new(), &options, false)?;
    writer.write_all(header)?;
    let packed = writer.finish()?;
    let mut properties = vec![options.get_props()];
    properties.extend(dictionary.to_le_bytes());
    Ok((packed, (methods::LZMA, properties)))
}

/// What the table of contents says about an entry.
fn make_record(path: String, meta: &Metadata, kind: FileKind) -> FileRecord {
    FileRecord {
        name: path,
        kind,
        anti: false,
        attributes: Some(links::encode(
            &meta.kind,
            meta.unix_mode,
            meta.dos_attributes,
        )),
        created: meta.created.map(time::to_filetime),
        // It changes with every look at a file, and so would the archive.
        accessed: None,
        modified: meta.modified.map(time::to_filetime),
    }
}

/// Extension and name in lower case, for sorting similar files next to each other.
fn sort_key(path: &str) -> (String, String) {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    let extension = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => extension.to_owned(),
        _ => String::new(),
    };
    (extension, name)
}

/// The beginning of a file, and whether that is all of it.
fn read_start(
    reader: &mut impl Read,
    expected: Option<u64>,
    limit: usize,
) -> io::Result<(Vec<u8>, bool)> {
    let expected = expected.map_or(0, |size| usize::try_from(size).unwrap_or(limit));
    let mut data = Vec::with_capacity(expected.min(limit) + 1);
    reader.take(limit as u64 + 1).read_to_end(&mut data)?;
    let complete = data.len() <= limit;
    Ok((data, complete))
}

impl SevenZWriter {
    pub fn new(output: Output, options: &CreateOptions, ctx: &Ctx) -> Result<Self> {
        Self::with_plan(output, Plan::new(options)?, options, ctx)
    }

    fn with_plan(
        mut output: Output,
        plan: Plan,
        options: &CreateOptions,
        ctx: &Ctx,
    ) -> Result<Self> {
        let password = options.password.as_ref();
        let lock = password.map(|p| Lock::new(p, ctx)).transpose()?;
        // Shows that the archive is incomplete, until the end of the work.
        let mut start = [0; START_LEN];
        start[..SIGNATURE.len()].copy_from_slice(&SIGNATURE);
        start[7] = 4;
        output.write_all(&start)?;
        Ok(SevenZWriter {
            threads: Threads::new(plan.workers(ctx.threads())),
            copying: Arc::new(plan.copying()),
            plan: Arc::new(plan),
            groups: Default::default(),
            links: Group::default(),
            current: None,
            waiting: Group::default(),
            raw: None,
            encrypt_names: options.encrypt_names && lock.is_some(),
            sink: Sink {
                output,
                lock,
                contents: Contents::default(),
                open: None,
            },
            summary: WriteSummary::default(),
        })
    }

    fn add_file(
        &mut self,
        path: String,
        meta: &Metadata,
        mut data: EntryData<'_>,
        ctx: &Ctx,
    ) -> Result<()> {
        let expected = data.size_hint();
        // The threads count the progress, since reading is the smaller part.
        let mut reader = ProgressReader::scaled(data.open()?, ctx, 1, 0);
        let limit = self.plan.collected();
        let result = match read_start(&mut reader, expected, limit) {
            Ok((data, true)) => {
                self.count(data.len() as u64);
                let member = Member {
                    store: self.is_incompressible(&path, &data),
                    record: make_record(path, meta, FileKind::Empty),
                    data,
                };
                return self.add_small(member, ctx);
            }
            Ok((start, false)) => {
                let record = make_record(path.clone(), meta, FileKind::Empty);
                self.add_large(record, start, &mut reader, ctx)
            }
            Err(e) => Err(e.into()),
        };
        match result {
            Ok(size) => self.count(size),
            Err(e) => {
                let failure = reader.take_failure().ok_or(e)?;
                ctx.finish_entry(&path, Err(&failure));
                let failure = InputFailure::new(path, &failure);
                self.summary.failures.push(failure);
            }
        }
        Ok(())
    }

    fn count(&mut self, size: u64) {
        self.summary.entries += 1;
        self.summary.input_bytes += size;
    }

    fn add_without_data(&mut self, record: FileRecord, ctx: &Ctx) {
        ctx.finish_entry(&record.name, Ok(()));
        self.sink.contents.others.push(record);
    }

    fn is_incompressible(&self, path: &str, data: &[u8]) -> bool {
        self.plan.skip_incompressible
            && (is_incompressible_name(path) || sample::is_incompressible(data))
    }

    fn add_small(&mut self, member: Member, ctx: &Ctx) -> Result<()> {
        if member.data.is_empty() {
            self.add_without_data(member.record, ctx);
            return Ok(());
        }
        let len = member.data.len() as u64;
        if self.plan.block == 0 || member.store {
            if self.current.is_none() {
                return self.write_alone(member, ctx);
            }
            self.waiting.push(member);
            if self.waiting.size > self.plan.collected() as u64 {
                self.end_current(ctx)?;
            }
            return Ok(());
        }
        let class = Class::of(&member.data);
        if self.groups[class as usize].size + len > self.plan.collected() as u64 {
            self.flush(class, ctx)?;
        }
        self.groups[class as usize].push(member);
        Ok(())
    }

    /// Pack a file in a block of its own.
    fn write_alone(&mut self, member: Member, ctx: &Ctx) -> Result<()> {
        let plan = if member.store {
            &self.copying
        } else {
            &self.plan
        };
        let mut block = Block::new(plan, Class::of(&member.data));
        self.feed_member(&mut block, member, ctx)?;
        self.end(block, ctx)
    }

    /// Pack the files that were collected.
    fn flush(&mut self, class: Class, ctx: &Ctx) -> Result<()> {
        let group = mem::take(&mut self.groups[class as usize]);
        if group.members.is_empty() {
            return Ok(());
        }
        let fits = |block: &Block| {
            block.class == class && block.size.saturating_add(group.size) <= self.plan.block
        };
        if !self.current.as_ref().is_some_and(fits) {
            self.end_current(ctx)?;
        }
        let block = self.current.take();
        let mut block = block.unwrap_or_else(|| Block::new(&self.plan, class));
        self.feed_group(&mut block, group, ctx)?;
        if block.size.saturating_add(self.plan.collected() as u64) > self.plan.block {
            return self.end(block, ctx);
        }
        self.current = Some(block);
        Ok(())
    }

    fn feed_group(&mut self, block: &mut Block, mut group: Group, ctx: &Ctx) -> Result<()> {
        // Files of the same name stay in the order in which they came.
        group
            .members
            .sort_by_cached_key(|member| sort_key(&member.record.name));
        for member in group.members {
            self.feed_member(block, member, ctx)?;
        }
        Ok(())
    }

    fn feed_member(&mut self, block: &mut Block, member: Member, ctx: &Ctx) -> Result<()> {
        self.feed(block, &member.data, ctx)?;
        block.files.push(NewFile {
            size: member.data.len() as u64,
            crc: Some(crc32fast::hash(&member.data)),
            record: member.record,
        });
        Ok(())
    }

    /// Add data to a block, and hand over what is complete.
    fn feed(&mut self, block: &mut Block, mut data: &[u8], ctx: &Ctx) -> Result<()> {
        block.size += data.len() as u64;
        while !data.is_empty() {
            let room = block.plan.unit.saturating_sub(block.buffer.len());
            if room == 0 {
                self.submit(block, false, ctx)?;
                continue;
            }
            let (now, later) = data.split_at(room.min(data.len()));
            block.buffer.write(now)?;
            data = later;
        }
        Ok(())
    }

    fn submit(&mut self, block: &mut Block, last: bool, ctx: &Ctx) -> Result<()> {
        let unit = Arc::new(block.buffer.take(last)?);
        let whole = last && !block.started;
        block.started = true;
        let mut end = last.then(|| BlockEnd {
            plan: Arc::clone(&block.plan),
            class: block.class,
            size: block.size,
            files: mem::take(&mut block.files),
        });
        let watch = self.threads.watch(ctx);
        if let Some(tasks) = block.plan.divide(unit.len(), whole) {
            let mut tasks = tasks.into_iter().peekable();
            while let Some(task) = tasks.next() {
                let job = Job {
                    plan: Arc::clone(&block.plan),
                    unit: Arc::clone(&unit),
                    task,
                    end: end.take_if(|_| tasks.peek().is_none()),
                    watch: watch.clone(),
                };
                self.threads.submit(job, &mut self.sink)?;
            }
            return Ok(());
        }
        // This method has to continue where the last unit ended.
        self.threads.drain(&mut self.sink, ctx)?;
        let (mut stream, packed) = match block.stream.take() {
            Some(stream) => stream,
            None => {
                let packed = SharedBuffer::default();
                let stream = Stream::new(&block.plan, usize::MAX, packed.clone())?;
                (stream, packed)
            }
        };
        for step in unit.chunks(STEP) {
            stream.write(step, &watch)?;
            let data = packed.take();
            self.sink.store(Packed { data, end: None }, ctx)?;
        }
        if last {
            stream.finish()?;
            let data = packed.take();
            self.sink.store(Packed { data, end }, ctx)?;
        } else {
            block.stream = Some((stream, packed));
        }
        Ok(())
    }

    fn end(&mut self, mut block: Block, ctx: &Ctx) -> Result<()> {
        self.submit(&mut block, true, ctx)
    }

    fn end_current(&mut self, ctx: &Ctx) -> Result<()> {
        if let Some(block) = self.current.take() {
            self.end(block, ctx)?;
        }
        let waiting = mem::take(&mut self.waiting);
        for member in waiting.members {
            self.write_alone(member, ctx)?;
        }
        Ok(())
    }

    /// Pack a file while it is being read. Returns its size.
    fn add_large(
        &mut self,
        mut record: FileRecord,
        start: Vec<u8>,
        reader: &mut impl Read,
        ctx: &Ctx,
    ) -> Result<u64> {
        self.end_current(ctx)?;
        record.kind = FileKind::Empty;
        // Only the name counts: what begins with noise need not go on like that, and
        // each piece is looked at anyway.
        let store = self.plan.skip_incompressible && is_incompressible_name(&record.name);
        let plan = if store { &self.copying } else { &self.plan };
        let mut block = Block::new(plan, Class::of(&start));
        let mut crc = crc32fast::Hasher::new();
        crc.update(&start);
        self.feed(&mut block, &start, ctx)?;
        drop(start);
        let mut buf = vec![0; STEP];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(len) => {
                    crc.update(&buf[..len]);
                    self.feed(&mut block, &buf[..len], ctx)?;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => {
                    let error = Error::from(e);
                    if block.started && !error.is_cancelled() {
                        self.threads.drain(&mut self.sink, ctx)?;
                        self.sink.discard()?;
                    }
                    return Err(error);
                }
            }
        }
        let size = block.size;
        block.files.push(NewFile {
            record,
            size,
            crc: Some(crc.finalize()),
        });
        self.end(block, ctx)?;
        Ok(size)
    }

    /// Take over an entry of another archive with its packed data.
    fn add_raw(&mut self, path: String, meta: &Metadata, raw: RawEntry, ctx: &Ctx) -> Result<()> {
        let member = raw
            .payload
            .downcast::<RawMember>()
            .map_err(|_| Error::internal("the packed data comes from another format"))?;
        let kind = if member.is_folder {
            FileKind::Folder
        } else {
            FileKind::Empty
        };
        let mut record = make_record(path, meta, kind);
        record.accessed = meta.accessed.map(time::to_filetime);
        record.anti = member.anti;
        // Some bits have no counterpart in the metadata.
        let unchanged = match member.attributes.map(Attributes::new) {
            Some(old) => {
                old.mode.map(|mode| mode & 0o7777) == meta.unix_mode
                    && Some(old.dos) == meta.dos_attributes
            }
            None => meta.unix_mode.is_none() && meta.dos_attributes.is_none(),
        };
        if unchanged {
            record.attributes = member.attributes;
        }
        self.count(member.size);
        let Some(folder) = member.folder else {
            self.add_without_data(record, ctx);
            return Ok(());
        };
        let begun = |raw: &RawBlock| Arc::ptr_eq(&raw.folder, &folder);
        if !self.raw.as_ref().is_some_and(begun) {
            self.check_raw()?;
            self.end_current(ctx)?;
            self.threads.drain(&mut self.sink, ctx)?;
            self.copy_folder(&folder, ctx)?;
            self.raw = Some(RawBlock {
                folder: Arc::clone(&folder),
                files: Vec::new(),
            });
        }
        let Some(raw) = &mut self.raw else {
            return Ok(());
        };
        raw.files.push(NewFile {
            record,
            size: member.size,
            crc: member.crc,
        });
        if raw.files.len() < folder.files {
            return Ok(());
        }
        let contents = &mut self.sink.contents;
        contents.folders.push(NewFolder {
            shape: Arc::from(&*folder.shape.raw),
            packed_sizes: folder.packed_sizes.clone(),
            coder_sizes: folder.coder_sizes.clone(),
            crc: folder.crc,
            files: folder.files,
        });
        for file in &raw.files {
            ctx.finish_entry(&file.record.name, Ok(()));
        }
        contents.files.append(&mut raw.files);
        self.raw = None;
        Ok(())
    }

    fn copy_folder(&mut self, folder: &RawFolder, ctx: &Ctx) -> Result<()> {
        let packed = folder.packed_sizes.iter().sum();
        let unpacked = folder.coder_sizes[folder.shape.last];
        let mut reader = ProgressReader::scaled(folder.data.cursor(), ctx, packed, unpacked);
        let copied = io::copy(
            &mut io::BufReader::with_capacity(STEP, &mut reader),
            &mut self.sink.output,
        )?;
        if copied != packed {
            return Err(Error::truncated("the packed data ends too early"));
        }
        Ok(())
    }

    /// All files of a block have to be taken over, because their sizes say where the
    /// others are.
    fn check_raw(&self) -> Result<()> {
        if self.raw.is_some() {
            return Err(Error::internal("a block was taken over incompletely"));
        }
        Ok(())
    }
}

impl ArchiveWriter for SevenZWriter {
    fn add(&mut self, entry: NewEntry<'_>, ctx: &Ctx) -> Result<()> {
        ctx.check_cancelled()?;
        let NewEntry { path, meta, data } = entry;
        let name = path.clone();
        let result = match (&meta.kind, data) {
            (_, EntryData::Raw(raw)) => self.add_raw(path, &meta, raw, ctx),
            (EntryKind::Directory, _) => {
                self.count(0);
                self.add_without_data(make_record(path, &meta, FileKind::Folder), ctx);
                Ok(())
            }
            (EntryKind::Symlink { target }, _) => {
                self.count(0);
                let member = Member {
                    record: make_record(path, &meta, FileKind::Empty),
                    data: target.as_bytes().to_vec(),
                    store: false,
                };
                if member.data.is_empty() {
                    self.add_without_data(member.record, ctx);
                } else {
                    self.links.push(member);
                }
                Ok(())
            }
            (EntryKind::File, data) => self.add_file(path, &meta, data, ctx),
            _ => Err(Error::unsupported_operation(
                "7z archives can only hold files, folders and symbolic links",
            )),
        };
        result.map_err(|e| e.with_entry(name))
    }

    fn finish(mut self: Box<Self>, ctx: &Ctx) -> Result<WriteSummary> {
        self.check_raw()?;
        for class in [Class::General, Class::X86, Class::Arm64] {
            self.flush(class, ctx)?;
        }
        self.end_current(ctx)?;
        let links = mem::take(&mut self.links);
        if !links.members.is_empty() {
            let mut block = Block::new(&self.plan, Class::General);
            self.feed_group(&mut block, links, ctx)?;
            self.end(block, ctx)?;
        }
        self.threads.drain(&mut self.sink, ctx)?;
        ctx.check_cancelled()?;
        let (output, _) = self.sink.finish(self.encrypt_names)?;
        self.summary.output_bytes = output.len();
        self.summary.files = output.commit()?;
        Ok(self.summary)
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, path::Path, sync::Mutex};

    use babydeer_core::{
        ErrorCode, Observer,
        engine::Engine,
        format::{Input, OpenOptions},
        ops::EditRequest,
        password::Passwords,
        reader::{ArchiveReader, Flow, Selection},
        testing::Rng,
    };

    use super::*;
    use crate::reader;

    /// Plays every length and position that matters with very little data.
    const UNIT: usize = 100_000;

    fn small_units(method: &str) -> (Plan, CreateOptions) {
        let options = CreateOptions {
            method: Some(method.into()),
            level: 1,
            ..CreateOptions::default()
        };
        let mut plan = Plan::new(&options).unwrap();
        plan.shrink(UNIT, 30_000, 10_000);
        (plan, options)
    }

    fn output(dir: &tempfile::TempDir, name: &str) -> Output {
        let naming = Arc::new(babydeer_core::format::numbered_volume_name);
        let naming = Arc::new(move |path: &Path, index, _| naming(path, index));
        Output::create(dir.path().join(name), None, true, naming).unwrap()
    }

    fn entry<'a>(path: &str, data: EntryData<'a>) -> NewEntry<'a> {
        NewEntry {
            path: path.into(),
            meta: Metadata::default(),
            data,
        }
    }

    type Contents = BTreeMap<String, (String, Vec<u8>)>;

    /// Method and content of everything in an archive.
    fn read(path: &Path, password: Option<&Password>) -> Contents {
        let engine = Engine::new(crate::handlers());
        let options = OpenOptions {
            passwords: Arc::new(Passwords::new(password.cloned())),
            ..OpenOptions::default()
        };
        let ctx = Ctx::default();
        let mut archive = engine.open(path, &options, &ctx).unwrap();
        let mut contents = Contents::new();
        let mut sink = |entry: &babydeer_core::Entry, data: &mut dyn Read| {
            let mut content = Vec::new();
            data.read_to_end(&mut content)?;
            let method = entry.method.clone().unwrap_or_default();
            contents.insert(entry.path.clone(), (method, content));
            Ok(Flow::Continue)
        };
        archive
            .read_entries(&Selection::All, &ctx, &mut sink)
            .unwrap();
        contents
    }

    fn mixed(len: usize) -> Vec<u8> {
        let mut rng = Rng(len as u64);
        let mut data = rng.text(len);
        // Noise in the middle makes some pieces incompressible.
        let noise = rng.bytes(len / 3);
        data[len / 3..][..noise.len()].copy_from_slice(&noise);
        data
    }

    #[test]
    fn units_and_pieces_fit_together_whatever_the_number_of_threads() {
        let dir = tempfile::tempdir().unwrap();
        let lengths = [
            1,
            29_999,
            30_001,
            UNIT - 1,
            UNIT,
            UNIT + 1,
            2 * UNIT,
            3 * UNIT + 77,
        ];
        for method in ["lzma2", "lzma", "ppmd", "bzip2", "deflate", "store"] {
            let mut archives = Vec::new();
            for threads in [1, 2, 7] {
                let (plan, options) = small_units(method);
                let ctx = Ctx::builder().threads(threads).build();
                let output = output(&dir, "x.7z");
                let mut writer = SevenZWriter::with_plan(output, plan, &options, &ctx).unwrap();
                for len in lengths {
                    let data = mixed(len);
                    let source = EntryData::Stream {
                        reader: &mut &data[..],
                        size: None,
                    };
                    writer.add(entry(&len.to_string(), source), &ctx).unwrap();
                }
                Box::new(writer).finish(&ctx).unwrap();
                archives.push(std::fs::read(dir.path().join("x.7z")).unwrap());
            }
            assert!(
                archives.windows(2).all(|pair| pair[0] == pair[1]),
                "{method}"
            );
            let contents = read(&dir.path().join("x.7z"), None);
            assert_eq!(contents.len(), lengths.len());
            for len in lengths {
                assert!(
                    contents[&len.to_string()].1 == mixed(len),
                    "{method}: {len}"
                );
            }
        }
    }

    /// A program that contains nothing but calls of the same function.
    fn program(machine: u8, len: usize) -> Vec<u8> {
        let mut data = b"\x7fELF\x02\x01\x01".to_vec();
        data.resize(64, 0);
        data[18] = machine;
        while data.len() < len {
            let at = data.len() as u32;
            if machine == 62 {
                data.push(0xe8);
                data.extend(0x10_0000_u32.wrapping_sub(at + 5).to_le_bytes());
            } else {
                let distance = (0x10_0000_u32.wrapping_sub(at) / 4) & 0x03ff_ffff;
                data.extend((0x9400_0000 | distance).to_le_bytes());
            }
        }
        data
    }

    #[test]
    fn files_are_grouped_by_what_they_contain() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Ctx::default();
        let password = Password::new("pw");
        let mut inputs = vec![
            ("bin/tool", program(62, 40_000), "LZMA2 BCJ"),
            ("bin/phone", program(183, 40_000), "LZMA2 ARM64"),
            ("lib/large", program(62, 3 * UNIT + 5), "LZMA2 BCJ"),
            ("lib/noise", Rng(3).bytes(20_000), "Store"),
            ("photo.JPG", Rng(4).text(500), "Store"),
            ("video.mp4", Rng(5).text(2 * UNIT), "Store"),
            ("empty", Vec::new(), ""),
        ];
        let texts: Vec<_> = (0..8).map(|n| format!("{n}.txt")).collect();
        for name in &texts {
            inputs.push((name, Rng(6).text(30_000), "LZMA2"));
        }
        for (block, folders) in [(0, 14), (UNIT as u64, 9), (u64::MAX, 7)] {
            for password in [None, Some(&password)] {
                let (mut plan, mut options) = small_units("lzma2");
                plan.block = block;
                options.password = password.cloned();
                let output = output(&dir, "x.7z");
                let mut writer = SevenZWriter::with_plan(output, plan, &options, &ctx).unwrap();
                for (name, data, _) in &inputs {
                    let data = EntryData::Bytes(data.clone());
                    writer.add(entry(name, data), &ctx).unwrap();
                }
                Box::new(writer).finish(&ctx).unwrap();
                let contents = read(&dir.path().join("x.7z"), password);
                let encrypted = if password.is_some() { " AES-256" } else { "" };
                for (name, data, method) in &inputs {
                    let (found, content) = &contents[*name];
                    assert!(content == data, "{name}");
                    let packed = if data.is_empty() { "" } else { encrypted };
                    // Without the size of the dictionary, which depends on the block.
                    let words = found.split(' ').map(|w| w.split(':').next().unwrap());
                    let found = words.collect::<Vec<_>>().join(" ");
                    assert_eq!(found, format!("{method}{packed}"), "{name}");
                }
                let archive = std::fs::read(dir.path().join("x.7z")).unwrap();
                assert!(password.is_none() || !archive.windows(9).any(|w| w == b"archive o"));
                let blocks = Engine::new(crate::handlers())
                    .open(dir.path().join("x.7z"), &OpenOptions::default(), &ctx)
                    .map(|mut a| {
                        let with_data = |e: &&babydeer_core::Entry| e.size > Some(0);
                        let of: Vec<_> = a
                            .entries()
                            .iter()
                            .filter(with_data)
                            .map(|e| e.index)
                            .collect();
                        let blocks: std::collections::BTreeSet<_> =
                            of.into_iter().map(|i| a.reader().block(i)).collect();
                        blocks.len()
                    })
                    .unwrap();
                assert_eq!(blocks, folders, "{block}");
            }
        }
    }

    /// Fails after some data.
    struct Broken(usize);

    impl Read for Broken {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.0 == 0 {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
            let len = buf.len().min(self.0);
            buf[..len].fill(b'x');
            self.0 -= len;
            Ok(len)
        }
    }

    #[derive(Default)]
    struct Log(Mutex<Vec<(String, bool)>>);

    impl Observer for Log {
        fn entry_finished(&self, path: &str, result: Result<(), &Error>) {
            let mut log = self.0.lock().unwrap();
            log.push((path.to_owned(), result.is_ok()));
        }
    }

    #[test]
    fn unreadable_files_are_left_out() {
        let dir = tempfile::tempdir().unwrap();
        for method in ["lzma2", "ppmd", "store"] {
            for broken in [0, 10, UNIT + 5, 3 * UNIT + 5] {
                let log = Arc::new(Log::default());
                let ctx = Ctx::builder().observer(log.clone()).threads(3).build();
                let (plan, options) = small_units(method);
                let output = output(&dir, "x.7z");
                let mut writer = SevenZWriter::with_plan(output, plan, &options, &ctx).unwrap();
                let mut add = |name, reader: &mut dyn Read| {
                    let data = EntryData::Stream { reader, size: None };
                    writer.add(entry(name, data), &ctx).unwrap();
                };
                add("before", &mut &b"before"[..]);
                add("broken", &mut Broken(broken));
                add("after", &mut &b"after"[..]);
                let summary = Box::new(writer).finish(&ctx).unwrap();
                assert_eq!(summary.entries, 2);
                assert_eq!(summary.input_bytes, 11);
                let [failure] = &summary.failures[..] else {
                    panic!("{:?}", summary.failures);
                };
                assert_eq!(failure.path, "broken");
                assert_eq!(failure.code, ErrorCode::PermissionDenied);
                assert!(summary.output_bytes < 500, "{method}: {summary:?}");
                let contents = read(&dir.path().join("x.7z"), None);
                assert_eq!(contents.len(), 2, "{method} {broken}");
                assert_eq!(contents["before"].1, b"before");
                assert_eq!(contents["after"].1, b"after");
                let mut finished = log.0.lock().unwrap().clone();
                finished.sort();
                let expected = [("after", true), ("before", true), ("broken", false)];
                let expected = expected.map(|(name, ok)| (name.to_owned(), ok));
                assert_eq!(finished, expected);
            }
        }
    }

    #[test]
    fn large_blocks_are_unpacked_on_several_threads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.7z");
        let mut rng = Rng(9);
        let files: Vec<_> = (0..60).map(|_| rng.text(UNIT - 100)).collect();
        for password in [None, Some(Password::new("pw"))] {
            let (mut plan, mut options) = small_units("lzma2");
            plan.block = u64::MAX;
            options.password = password.clone();
            let ctx = Ctx::builder().threads(4).build();
            let output = output(&dir, "x.7z");
            let mut writer = SevenZWriter::with_plan(output, plan, &options, &ctx).unwrap();
            for (index, data) in files.iter().enumerate() {
                let data = EntryData::Bytes(data.clone());
                writer
                    .add(entry(&format!("{index:02}"), data), &ctx)
                    .unwrap();
            }
            Box::new(writer).finish(&ctx).unwrap();

            for threads in [1, 4] {
                let ctx = Ctx::builder().threads(threads).build();
                let options = OpenOptions {
                    passwords: Arc::new(Passwords::new(password.clone())),
                    ..OpenOptions::default()
                };
                let engine = Engine::new(crate::handlers());
                let mut archive = engine.open(&path, &options, &ctx).unwrap();
                assert_eq!(archive.reader().block(0), archive.reader().block(59));
                for selected in [(0..60).collect(), vec![0, 59], vec![57], vec![1]] {
                    let selection = Selection::Indices(selected.iter().copied().collect());
                    let mut seen = Vec::new();
                    let mut sink = |entry: &babydeer_core::Entry, data: &mut dyn Read| {
                        let mut content = Vec::new();
                        data.read_to_end(&mut content)?;
                        assert!(content == files[entry.index], "{selected:?}");
                        seen.push(entry.index);
                        Ok(Flow::Continue)
                    };
                    archive.read_entries(&selection, &ctx, &mut sink).unwrap();
                    assert_eq!(seen, selected);
                }
            }
        }
    }

    /// The packed data of each block, and the files in it.
    fn blocks(path: &Path, ctx: &Ctx) -> BTreeMap<Vec<u8>, Vec<String>> {
        let input = Input::from_source(Arc::new(std::fs::read(path).unwrap()), "x.7z");
        let mut reader = reader::open(input, &OpenOptions::default(), ctx).unwrap();
        let mut blocks = BTreeMap::<_, Vec<_>>::new();
        let mut sink = |entry: &babydeer_core::Entry, raw: RawEntry| {
            let member = raw.payload.downcast::<RawMember>().unwrap();
            if let Some(folder) = member.folder {
                let mut data = Vec::new();
                folder.data.cursor().read_to_end(&mut data).unwrap();
                blocks.entry(data).or_default().push(entry.path.clone());
            }
            Ok(())
        };
        let rest = reader.read_raw(&Selection::All, ctx, &mut sink).unwrap();
        assert!(rest.is_empty());
        blocks
    }

    #[test]
    fn editing_takes_over_blocks_as_they_are() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.7z");
        let ctx = Ctx::default();
        let engine = Engine::new(crate::handlers());
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        for (name, password) in [("methods.7z", None), ("encrypted.7z", Some("pass"))] {
            std::fs::copy(fixtures.join(name), &path).unwrap();
            let password = password.map(Password::new);
            let open = OpenOptions {
                passwords: Arc::new(Passwords::new(password.clone())),
                ..OpenOptions::default()
            };
            let options = CreateOptions {
                password: password.clone(),
                ..CreateOptions::default()
            };
            let edit = |change: &dyn Fn(&mut EditRequest, usize)| {
                let archive = engine.open(&path, &open, &ctx).unwrap();
                let mut entries = archive.entries().iter();
                let index = entries.position(|e| e.path.ends_with("/a.txt")).unwrap();
                let mut request = EditRequest {
                    options: options.clone(),
                    ..EditRequest::default()
                };
                change(&mut request, index);
                engine.edit(archive, &request, &ctx).unwrap();
            };
            let mut contents = read(&path, password.as_ref());
            let original = blocks(&path, &ctx);
            assert!(original.len() >= 5);

            edit(&|request, index| {
                request.rename.insert(index, "new/a.txt".to_owned());
            });
            let renamed = blocks(&path, &ctx);
            assert!(renamed.keys().eq(original.keys()));
            let mut found = read(&path, password.as_ref());
            let old = contents.remove("solid/a.txt").unwrap();
            assert_eq!(found.remove("new/a.txt").unwrap(), old);
            assert_eq!(found, contents, "{name}");

            edit(&|request, index| {
                request.delete.insert(index);
            });
            let rest = blocks(&path, &ctx);
            let mut changed = 0;
            for (data, files) in &renamed {
                let solid = files.iter().any(|file| file == "new/a.txt");
                assert_eq!(rest.contains_key(data), !solid, "{files:?}");
                changed += usize::from(solid);
            }
            assert_eq!(changed, 1);
            let found = read(&path, password.as_ref());
            assert!(found.keys().eq(contents.keys()));
            for (path, (method, content)) in &found {
                assert_eq!(*content, contents[path].1, "{path}");
                // Nothing that was encrypted becomes readable.
                assert!(password.is_none() || content.is_empty() || method.contains("AES"));
            }
        }
    }

    #[test]
    fn similar_files_are_sorted_together() {
        let mut names = ["b/x.txt", "b/A.c", "a/.rc", "a/y.TXT", "z/readme", "c/a.c"];
        names.sort_by_cached_key(|name| sort_key(name));
        let expected = ["a/.rc", "z/readme", "b/A.c", "c/a.c", "b/x.txt", "a/y.TXT"];
        assert_eq!(names, expected);
    }
}
