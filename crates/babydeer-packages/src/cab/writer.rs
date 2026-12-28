//! Creating cabinets.
//!
//! Lists of folders and files stand in front of the data, but their size and content are only
//! known at the end. The data is moved then to make room for them.
//!
//! A frame of 32 KiB depends on nothing but the 32 KiB before it, so that several threads can
//! pack them. The cabinet does not depend on the number of threads.
//!
//! Some programs insist on what the specification only suggests: files are in the order of
//! folders and offsets, there are no gaps between them, and every folder has data, unless there
//! is none at all.

use std::{
    collections::{HashSet, VecDeque},
    io::{Read, Seek, SeekFrom, Write},
};

use babydeer_core::{
    Ctx, EntryKind, Error, Metadata, Result,
    format::{MethodInfo, WriteCaps},
    output::Output,
    parallel::OrderedPool,
    time::{self, Timestamp},
    writer::{
        ArchiveWriter, CreateOptions, EntryData, InputFailure, NewEntry, ProgressReader,
        WriteSummary, is_incompressible_name,
    },
};
use flate2::{Compress, Compression, FlushCompress, Status};

use super::{
    MAGIC,
    folder::{FRAME_LEN, checksum},
    header::{FILE_LEN, FOLDER_LEN, HEADER_LEN},
};

pub(super) const CAPS: WriteCaps = WriteCaps {
    methods: &[
        MethodInfo {
            id: "mszip",
            name: "MSZIP",
            levels: true,
        },
        MethodInfo {
            id: "store",
            name: "Store",
            levels: false,
        },
    ],
    loses_empty_folders: true,
    ..WriteCaps::NONE
};

/// So much is packed by a thread at a time.
const JOB_LEN: usize = 32 * FRAME_LEN;

/// Several folders can be unpacked at the same time, and a file without all that is in front
/// of it. With MSZIP they cost nothing.
const GOOD_FOLDER_LEN: u32 = 16 << 20;

/// The number of records has 16 bits.
const MAX_FOLDER_LEN: u32 = 0xffff * FRAME_LEN as u32;

const MAX_FILES: usize = 0xffff;

/// Offsets are signed for some programs.
const MAX_CABINET_LEN: u64 = i32::MAX as u64;

/// Without the zero at its end.
const MAX_NAME_LEN: usize = 255;

/// Read-only, hidden, system and archive.
const ATTRIBUTES: u32 = 0x27;
const ARCHIVE: u32 = 0x20;
const NAME_IS_UTF8: u16 = 0x80;

/// Some frames for the pool, preceded by what copies can refer to.
struct Job {
    data: Vec<u8>,
    start: usize,
    /// For each frame, whether it is worth the effort.
    pack: Vec<bool>,
}

/// Finished records.
struct Records {
    data: Vec<u8>,
    count: u16,
}

struct Folder {
    /// Counted from the beginning of the data.
    at: u32,
    records: u16,
    /// Unpacked.
    len: u32,
}

struct File {
    name: Vec<u8>,
    size: u32,
    offset: u32,
    folder: u16,
    date: u16,
    time: u16,
    attributes: u16,
}

pub(super) struct CabWriter {
    output: Output,
    is_packing: bool,
    store_incompressible: bool,
    pool: OrderedPool<Job, Records>,
    /// The folder of each job in the pool, the first one first.
    in_work: VecDeque<usize>,
    submitted: u64,
    /// What has not been given to the pool yet, behind the history for it.
    next: Job,
    folders: Vec<Folder>,
    /// Whether the last folder can take more data.
    is_open: bool,
    files: Vec<File>,
    empty_folders: Vec<String>,
    /// All folders that contain something.
    parents: HashSet<String>,
    summary: WriteSummary,
}

impl CabWriter {
    pub fn new(output: Output, options: &CreateOptions, ctx: &Ctx) -> Result<Self> {
        let is_packing = match options.method.as_deref() {
            None | Some("mszip") => options.level > 0,
            Some("store") => false,
            Some(other) => {
                let message = format!("cabinets have no method {other:?}");
                return Err(Error::invalid_argument(message));
            }
        };
        let level = is_packing.then(|| Compression::new(options.level.min(9).into()));
        let operation = ctx.clone();
        let pool = OrderedPool::new(ctx.threads(), move |job: Job| {
            operation.check_cancelled()?;
            pack(&job, level)
        });
        Ok(CabWriter {
            output,
            is_packing,
            store_incompressible: options.store_incompressible,
            pool,
            in_work: VecDeque::new(),
            submitted: 0,
            next: Job::empty(),
            folders: Vec::new(),
            is_open: false,
            files: Vec::new(),
            empty_folders: Vec::new(),
            parents: HashSet::new(),
            summary: WriteSummary::default(),
        })
    }

    fn folder(&mut self) -> Result<&mut Folder> {
        let folder = self.folders.last_mut();
        folder.ok_or_else(|| Error::internal("the cabinet has no folder yet"))
    }

    /// Make sure that there is a folder with room for a file.
    fn choose_folder(&mut self, size: u32, ctx: &Ctx) -> Result<()> {
        let is_open = self.is_open;
        let has_room = self.folders.last().is_some_and(|folder| {
            let is_small = is_open && folder.len < GOOD_FOLDER_LEN;
            // Files without data can be anywhere.
            size == 0 || is_small && size <= MAX_FOLDER_LEN - folder.len
        });
        if !has_room {
            self.close_folder(ctx)?;
            self.folders.push(Folder {
                at: 0,
                records: 0,
                len: 0,
            });
            self.is_open = true;
        }
        Ok(())
    }

    fn close_folder(&mut self, ctx: &Ctx) -> Result<()> {
        if self.next.data.len() > self.next.start {
            self.submit(ctx)?;
        }
        self.next = Job::empty();
        self.is_open = false;
        Ok(())
    }

    /// Give everything that has been read to the pool.
    fn submit(&mut self, ctx: &Ctx) -> Result<()> {
        while self.pool.is_full() {
            ctx.check_cancelled()?;
            match self.pool.next() {
                Some(records) => self.accept(&records?)?,
                None => break,
            }
        }
        let history = match self.is_packing {
            true => self.next.data.len().saturating_sub(FRAME_LEN),
            false => self.next.data.len(),
        };
        let mut next = Job::empty();
        next.data.reserve(FRAME_LEN + JOB_LEN);
        next.data.extend_from_slice(&self.next.data[history..]);
        next.start = next.data.len();
        self.submitted += 1;
        self.in_work.push_back(self.folders.len() - 1);
        self.pool.submit(std::mem::replace(&mut self.next, next));
        Ok(())
    }

    /// Write what a thread has packed.
    fn accept(&mut self, records: &Records) -> Result<()> {
        let at = self.output.position();
        if at + records.data.len() as u64 > MAX_CABINET_LEN {
            return Err(too_large());
        }
        let folder = self.in_work.pop_front();
        let folder = folder.and_then(|index| self.folders.get_mut(index));
        let folder = folder.ok_or_else(|| Error::internal("there is data without a folder"))?;
        if folder.records == 0 {
            folder.at = at as u32;
        }
        folder.records += records.count;
        self.output.write_all(&records.data)?;
        Ok(())
    }

    /// Append the data of a file. If it cannot be read, the result says why and how much is
    /// missing.
    fn read(
        &mut self,
        input: &mut ProgressReader<'_, impl Read>,
        size: u32,
        pack: bool,
        ctx: &Ctx,
    ) -> Result<Option<(Error, u32)>> {
        /// Cancelling should not take long.
        const STEP: usize = 256 << 10;
        let mut left = size as usize;
        while left > 0 {
            let room = self.next.room();
            if room == 0 {
                self.submit(ctx)?;
                continue;
            }
            let data = &mut self.next.data;
            let end = data.len();
            data.resize(end + left.min(room).min(STEP), 0);
            let result = input.read(&mut data[end..]);
            let len = *result.as_ref().unwrap_or(&0);
            data.truncate(end + len);
            self.next.mark(len, pack);
            left -= len;
            let failure = match result {
                Ok(0) => Error::truncated("the file became shorter while it was being read"),
                Ok(_) => continue,
                Err(e) => input.take_failure().ok_or(e)?,
            };
            return Ok(Some((failure, left as u32)));
        }
        Ok(None)
    }

    fn fill(&mut self, mut len: u32, ctx: &Ctx) -> Result<()> {
        while len > 0 {
            let room = self.next.room();
            if room == 0 {
                self.submit(ctx)?;
                continue;
            }
            let part = room.min(len as usize);
            let end = self.next.data.len();
            self.next.data.resize(end + part, 0);
            self.next.mark(part, true);
            len -= part as u32;
        }
        Ok(())
    }

    fn add_file(
        &mut self,
        path: &str,
        meta: &Metadata,
        mut data: EntryData<'_>,
        ctx: &Ctx,
    ) -> Result<()> {
        if self.files.len() == MAX_FILES {
            let message = "a cabinet cannot hold more than 65535 files";
            return Err(Error::unsupported_operation(message));
        }
        let name = file_name(path, ctx)?;
        let (size, reader) = match data.sized(ctx) {
            Ok(data) => data,
            Err(e) if e.is_cancelled() => return Err(e),
            Err(e) => {
                self.fail(path, &e, ctx);
                return Ok(());
            }
        };
        let size = u32::try_from(size).ok().filter(|n| *n <= MAX_FOLDER_LEN);
        let size = size.ok_or_else(|| {
            Error::unsupported_operation("cabinets cannot hold files of more than 2 GB")
        })?;
        self.choose_folder(size, ctx)?;
        if self.next.room() == 0 {
            self.submit(ctx)?;
        }
        let offset = self.folder()?.len;
        let (begin, submitted) = (self.next.data.len(), self.submitted);
        let folder = (self.folders.len() - 1) as u16;

        let is_packed = self.store_incompressible && is_incompressible_name(path);
        let mut input = ProgressReader::new(reader, ctx);
        let mut failure = None;
        if let Some((error, missing)) = self.read(&mut input, size, !is_packed, ctx)? {
            if self.submitted == submitted {
                // Nothing of it has left the buffer, so nobody has to know.
                self.next.data.truncate(begin);
                if self.files.last().is_none_or(|file| file.folder != folder) {
                    self.folders.pop();
                    self.is_open = false;
                }
                self.fail(path, &error, ctx);
                return Ok(());
            }
            self.fill(missing, ctx)?;
            failure = Some(error);
        }
        self.folder()?.len += size;
        let (date, time) = dos_time(path, meta.modified, ctx);
        let attributes = meta.dos_attributes.unwrap_or(ARCHIVE) & ATTRIBUTES;
        self.files.push(File {
            attributes: attributes as u16 | if name.is_ascii() { 0 } else { NAME_IS_UTF8 },
            name,
            size,
            offset,
            folder,
            date,
            time,
        });
        match failure {
            Some(error) => self.fail(path, &error, ctx),
            None => {
                self.summary.entries += 1;
                self.summary.input_bytes += u64::from(size);
                ctx.finish_entry(path, Ok(()));
            }
        }
        Ok(())
    }

    fn fail(&mut self, path: &str, error: &Error, ctx: &Ctx) {
        self.summary.failures.push(InputFailure::new(path, error));
        ctx.finish_entry(path, Err(error));
    }

    /// The header and the lists of folders and files.
    fn tables(&self) -> Result<Vec<u8>> {
        let names: usize = self.files.iter().map(|file| file.name.len() + 1).sum();
        let files_at = HEADER_LEN + self.folders.len() * FOLDER_LEN;
        let len = files_at + self.files.len() * FILE_LEN + names;
        let size = len as u64 + self.output.len();
        if size > MAX_CABINET_LEN {
            return Err(too_large());
        }
        let mut tables = Vec::with_capacity(len);
        tables.extend(MAGIC);
        for number in [size as u32, 0, files_at as u32, 0] {
            tables.extend(number.to_le_bytes());
        }
        // The version.
        tables.extend([3, 1]);
        // Then flags, number of the set, and number in it.
        let counts = [self.folders.len() as u16, self.files.len() as u16];
        for number in counts.into_iter().chain([0; 3]) {
            tables.extend(number.to_le_bytes());
        }
        for folder in &self.folders {
            tables.extend((len as u32 + folder.at).to_le_bytes());
            tables.extend(folder.records.to_le_bytes());
            tables.extend(u16::from(self.is_packing).to_le_bytes());
        }
        for file in &self.files {
            tables.extend(file.size.to_le_bytes());
            tables.extend(file.offset.to_le_bytes());
            for number in [file.folder, file.date, file.time, file.attributes] {
                tables.extend(number.to_le_bytes());
            }
            tables.extend(&file.name);
            tables.push(0);
        }
        Ok(tables)
    }

    /// Put something in front of all that has been written.
    fn prepend(&mut self, front: &[u8], ctx: &Ctx) -> Result<()> {
        let mut buffer = vec![0; 1 << 20];
        let mut end = self.output.len();
        // Seeking behind the end is not possible, so make the room there first.
        self.output.write_all(front)?;
        while end > 0 {
            ctx.check_cancelled()?;
            let len = end.min(buffer.len() as u64);
            let part = &mut buffer[..len as usize];
            end -= len;
            self.output.read_at(end, part)?;
            self.output
                .seek(SeekFrom::Start(end + front.len() as u64))?;
            self.output.write_all(part)?;
        }
        self.output.seek(SeekFrom::Start(0))?;
        self.output.write_all(front)?;
        Ok(())
    }
}

impl Job {
    fn empty() -> Self {
        Job {
            data: Vec::new(),
            start: 0,
            pack: Vec::new(),
        }
    }

    /// How much is missing until the pool can have it.
    fn room(&self) -> usize {
        (self.start + JOB_LEN).saturating_sub(self.data.len())
    }

    /// Note whether the last `len` bytes should be packed.
    fn mark(&mut self, len: usize, pack: bool) {
        let end = self.data.len() - self.start;
        self.pack.resize(end.div_ceil(FRAME_LEN), false);
        let frames = &mut self.pack[(end - len) / FRAME_LEN..];
        for frame in frames {
            *frame |= pack;
        }
    }
}

fn pack(job: &Job, level: Option<Compression>) -> Result<Records> {
    /// What stored data grows by.
    const STORED: usize = 7;
    let mut records = Records {
        data: Vec::with_capacity(job.data.len() - job.start + 16 * 32),
        count: 0,
    };
    let mut deflate = level.map(|level| Compress::new(level, false));
    let out = &mut records.data;
    let mut packed = Vec::with_capacity(FRAME_LEN + STORED);
    for (index, frame) in job.data[job.start..].chunks(FRAME_LEN).enumerate() {
        packed.clear();
        if let Some(deflate) = &mut deflate {
            packed.extend(b"CK");
            let mut is_packed = false;
            if job.pack.get(index).is_none_or(|pack| *pack) {
                let at = job.start + index * FRAME_LEN;
                let history = &job.data[at.saturating_sub(FRAME_LEN)..at];
                deflate.reset();
                if !history.is_empty() {
                    let result = deflate.set_dictionary(history);
                    result.map_err(|e| Error::internal(format!("deflate: {e}")))?;
                }
                let status = deflate.compress_vec(frame, &mut packed, FlushCompress::Finish);
                is_packed = matches!(status, Ok(Status::StreamEnd));
            }
            if !is_packed || packed.len() > frame.len() + STORED {
                let len = frame.len() as u16;
                packed.truncate(2);
                // A single block that is not packed.
                packed.push(1);
                packed.extend(len.to_le_bytes());
                packed.extend((!len).to_le_bytes());
                packed.extend(frame);
            }
        } else {
            packed.extend(frame);
        }
        let [a, b] = (packed.len() as u16).to_le_bytes();
        let [c, d] = (frame.len() as u16).to_le_bytes();
        let sizes = [a, b, c, d];
        out.extend(checksum(&sizes, checksum(&packed, 0)).to_le_bytes());
        out.extend(sizes);
        out.extend(&packed);
        records.count += 1;
    }
    Ok(records)
}

fn too_large() -> Error {
    Error::unsupported_operation("cabinets cannot be larger than 2 GB")
}

fn file_name(path: &str, ctx: &Ctx) -> Result<Vec<u8>> {
    if path.contains('\\') {
        let message = "cabinets cannot have backslashes in names";
        ctx.warn("name_changed", message, Some(path));
    }
    let name = path.replace('\\', "_").replace('/', "\\");
    if name.len() > MAX_NAME_LEN {
        let message = "the name is too long for a cabinet";
        return Err(Error::unsupported_operation(message));
    }
    Ok(name.into())
}

fn dos_time(path: &str, modified: Option<Timestamp>, ctx: &Ctx) -> (u16, u16) {
    // Zero is no valid date.
    let Some(modified) = modified else {
        return time::to_dos(Timestamp::UNIX_EPOCH);
    };
    let (date, clock) = time::to_dos(modified);
    let seconds = |time: Timestamp| time::to_unix_nanos(time).0;
    let is_near = |time: Timestamp| seconds(time).abs_diff(seconds(modified)) < 24 * 60 * 60;
    if !time::from_dos(date, clock).is_some_and(is_near) {
        let message = "cabinets can only store times between 1980 and 2107";
        ctx.warn("time_changed", message, Some(path));
    }
    (date, clock)
}

impl ArchiveWriter for CabWriter {
    fn add(&mut self, entry: NewEntry<'_>, ctx: &Ctx) -> Result<()> {
        ctx.check_cancelled()?;
        let NewEntry { path, meta, data } = entry;
        let parents = path.rmatch_indices('/').map(|(at, _)| &path[..at]);
        for parent in parents {
            if !self.parents.insert(parent.to_owned()) {
                break;
            }
        }
        match meta.kind {
            EntryKind::Directory => {
                ctx.finish_entry(&path, Ok(()));
                self.empty_folders.push(path);
                Ok(())
            }
            _ => {
                let result = self.add_file(&path, &meta, data, ctx);
                result.map_err(|e| e.with_entry(&*path))
            }
        }
    }

    fn finish(mut self: Box<Self>, ctx: &Ctx) -> Result<WriteSummary> {
        self.close_folder(ctx)?;
        while let Some(records) = self.pool.next() {
            ctx.check_cancelled()?;
            self.accept(&records?)?;
        }
        for folder in &self.empty_folders {
            if !self.parents.contains(folder) {
                let message = "cabinets cannot hold empty folders";
                ctx.warn("skipped_empty_folder", message, Some(folder));
            }
        }
        let tables = self.tables()?;
        self.prepend(&tables, ctx)?;
        ctx.check_cancelled()?;
        let mut summary = self.summary;
        summary.output_bytes = self.output.len();
        summary.files = self.output.commit()?;
        Ok(summary)
    }
}
