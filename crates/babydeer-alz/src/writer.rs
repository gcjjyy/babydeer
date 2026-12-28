//! Writing archives.
//!
//! The calling thread reads the files and writes the archive. In between, other
//! threads compress the data in pieces. Members wait in a queue until all of
//! their pieces are ready, and are written in the order in which they were added.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet, VecDeque},
    io::Read,
    path::PathBuf,
    sync::Arc,
};

use babydeer_codecs::{
    deflate::{Compressors, PIECE_LEN},
    random_bytes,
    zipcrypto::{HEADER_LEN, Keys},
};
use babydeer_core::{
    Ctx, EntryKind, Error, ErrorCode, Metadata, Password, Result,
    charset::CodePage,
    error::ResultExt,
    output::Output,
    parallel::OrderedPool,
    source::SourceExt,
    time::{self, Timestamp},
    writer::{
        ArchiveWriter, CreateOptions, EntryData, InputFailure, NewEntry, ProgressReader, RawEntry,
        WriteSummary, is_incompressible_name,
    },
};
use crc32fast::Hasher;
use zeroize::Zeroizing;

use crate::{
    METHOD_ID_STORE,
    cutter::Cutter,
    held::Held,
    layout::{
        ATTRIBUTE_ARCHIVE, ATTRIBUTE_DIRECTORY, ATTRIBUTE_HIDDEN, ATTRIBUTE_READ_ONLY,
        ATTRIBUTE_SYSTEM, Body, FLAG_ENCRYPTED, Head, METHOD_DEFLATE, METHOD_STORE, width_for,
    },
    names::{Change, ChangeKind, encode_path},
    reader::RawMember,
    volumes::volume_path,
};

/// A file with more than this is written before all of it has been read, and its
/// header is completed at the end. If a smaller one cannot be read, there is no
/// trace of it in the archive.
const KEPT_BACK: u64 = 8 << 20;

const COPY_BUFFER: u64 = 256 << 10;

/// The Unarchiver 1.10 stops after this many volumes.
const WIDELY_READABLE_VOLUMES: usize = 201;

type Secret = Arc<Zeroizing<Vec<u8>>>;

pub struct AlzWriter {
    cutter: Cutter,
    pool: OrderedPool<Job, Piece>,
    /// Members that are not completely written yet, in their final order.
    queue: VecDeque<Member>,
    /// Folders by path. They are written at the end if they are still empty.
    folders: BTreeMap<String, Record>,
    /// The folders that contain something.
    parents: BTreeSet<String>,
    names: Names,
    deflate: bool,
    store_incompressible: bool,
    password: Option<Secret>,
    /// The user knows that comments of files get lost.
    comments_reported: bool,
    /// For temporary files.
    folder: PathBuf,
    summary: WriteSummary,
}

/// The beginning of a member record.
struct Record {
    head: Head,
    name: Vec<u8>,
}

/// A file on its way into the archive.
struct Member {
    path: String,
    record: Record,
    method: u8,
    /// Checksum and size of the content so far.
    crc: Hasher,
    size: u64,
    /// Packed data that is not in the archive yet.
    held: Held,
    /// Pieces that are still being compressed.
    waiting: usize,
    /// All pieces have been handed over.
    complete: bool,
    /// The size of a large file that is written as soon as data arrives.
    direct: Option<u64>,
    /// Position of the header and number of data bytes behind it.
    written: Option<(u64, u64)>,
    /// If the data has been encrypted already.
    cipher_header: Option<[u8; HEADER_LEN]>,
    failure: Option<Error>,
}

/// A piece of a file to be compressed.
struct Job {
    before: Arc<Vec<u8>>,
    data: Arc<Vec<u8>>,
    deflate: bool,
    /// Nothing comes before this piece or after it.
    first: bool,
    last: bool,
}

struct Piece {
    data: Vec<u8>,
    method: u8,
    crc: Hasher,
    len: u64,
    cipher_header: Option<[u8; HEADER_LEN]>,
}

impl AlzWriter {
    pub fn create(output: Output, options: &CreateOptions, ctx: &Ctx) -> Result<Self> {
        let store = options.method.as_deref();
        let store = store.is_some_and(|method| method.eq_ignore_ascii_case(METHOD_ID_STORE));
        let password = options.password.as_ref();
        let password = password.map(|password| Arc::new(password_bytes(password, ctx)));
        let compressors = Compressors::new(options.level);
        let secret = password.clone();
        let folder = output.folder().to_path_buf();
        Ok(AlzWriter {
            cutter: Cutter::new(output)?,
            pool: OrderedPool::new(ctx.threads(), move |job| {
                pack(job, &compressors, secret.as_ref())
            }),
            queue: VecDeque::new(),
            folders: BTreeMap::new(),
            parents: BTreeSet::new(),
            names: Names {
                page: CodePage::KOREAN,
                reported: HashSet::new(),
            },
            deflate: !store && options.level > 0,
            store_incompressible: options.store_incompressible,
            password,
            comments_reported: false,
            folder,
            summary: WriteSummary::default(),
        })
    }

    fn add_file(
        &mut self,
        path: String,
        record: Record,
        mut data: EntryData<'_>,
        ctx: &Ctx,
    ) -> Result<()> {
        let size = data.size_hint();
        let deflate = self.deflate && !(self.store_incompressible && is_incompressible_name(&path));
        let mut member = Member::new(path, record);
        if !deflate {
            member.method = METHOD_STORE;
        }
        self.queue.push_back(member);

        let direct = size.filter(|&size| size > KEPT_BACK && self.password.is_none());
        let mut input = ProgressReader::new(data.open()?, ctx);
        let mut before = Arc::default();
        let mut read = 0;
        let mut failure = None;
        loop {
            let left = size.map_or(u64::MAX, |size| size - read);
            let want = left.min(PIECE_LEN as u64) as usize;
            let mut piece = Vec::with_capacity(want);
            if failure.is_none() {
                failure = fill(&mut input, want, size.is_some(), &mut piece)?;
            }
            if failure.is_some() {
                if read <= KEPT_BACK || direct.is_none() {
                    break;
                }
                // The size of the data can no longer be changed.
                ctx.advance((want - piece.len()) as u64);
                piece.resize(want, 0);
            }
            let first = read == 0;
            read += piece.len() as u64;
            let last = match size {
                Some(size) => read == size,
                None => piece.len() < want,
            };
            if first && piece.is_empty() {
                break;
            }
            let piece = Arc::new(piece);
            let job = Job {
                before,
                data: Arc::clone(&piece),
                deflate,
                first,
                last,
            };
            before = if deflate { piece } else { Arc::default() };
            if let Some(member) = self.queue.back_mut() {
                member.waiting += 1;
                member.direct = direct.filter(|_| read > KEPT_BACK);
            }
            self.submit(job, ctx)?;
            if last {
                break;
            }
        }
        if let Some(member) = self.queue.back_mut() {
            member.complete = true;
            member.failure = failure;
        }
        self.write_ready(ctx)
    }

    fn submit(&mut self, job: Job, ctx: &Ctx) -> Result<()> {
        while self.pool.is_full()
            && let Some(piece) = self.pool.next()
        {
            self.receive(piece, ctx)?;
        }
        self.pool.submit(job);
        while let Some(piece) = self.pool.try_next() {
            self.receive(piece, ctx)?;
        }
        Ok(())
    }

    /// Wait until everything added so far has been written.
    fn catch_up(&mut self, ctx: &Ctx) -> Result<()> {
        while let Some(piece) = self.pool.next() {
            ctx.check_cancelled()?;
            self.receive(piece, ctx)?;
        }
        Ok(())
    }

    /// Take over the next piece. It belongs to the first member of the queue,
    /// because those without outstanding pieces are removed at once.
    fn receive(&mut self, piece: Result<Piece>, ctx: &Ctx) -> Result<()> {
        let Some(member) = self.queue.front_mut() else {
            return Err(Error::internal("a piece of data without a file"));
        };
        let piece = piece.at_entry(&*member.path)?;
        member.waiting = member.waiting.saturating_sub(1);
        member.method = piece.method;
        member.crc.combine(&piece.crc);
        member.size += piece.len;
        member.cipher_header = piece.cipher_header;
        member.held.push(piece.data, &self.folder)?;
        self.write_ready(ctx)
    }

    /// Write whatever is complete, or large, at the beginning of the queue.
    fn write_ready(&mut self, ctx: &Ctx) -> Result<()> {
        while let Some(mut member) = self.queue.pop_front() {
            if member.direct.is_some() {
                member.write_held(&mut self.cutter)?;
            }
            if member.waiting > 0 || !member.complete {
                self.queue.push_front(member);
                break;
            }
            match member.finish(&mut self.cutter, self.password.as_ref())? {
                Ok(size) => self.written(&member.path, size, ctx),
                Err(e) => self.failed(&member.path, &e, ctx),
            }
        }
        Ok(())
    }

    fn written(&mut self, path: &str, size: u64, ctx: &Ctx) {
        self.summary.entries += 1;
        self.summary.input_bytes += size;
        ctx.finish_entry(path, Ok(()));
    }

    fn failed(&mut self, path: &str, error: &Error, ctx: &Ctx) {
        self.summary.failures.push(InputFailure::new(path, error));
        ctx.finish_entry(path, Err(error));
    }

    /// Take over a member of another archive as it is.
    fn add_raw(&mut self, path: String, meta: &Metadata, raw: RawEntry, ctx: &Ctx) -> Result<()> {
        let raw = raw.payload.downcast::<RawMember>();
        let raw = *raw.map_err(|_| Error::internal("an entry of another archive format"))?;
        // Names added later have to be readable together with this one.
        if !raw.name.is_ascii() {
            self.names.page = raw.page;
        }
        let name = if path == raw.path {
            raw.name
        } else {
            self.names.encode(&path, ctx).at_entry(&*path)?
        };
        let mut head = raw.head;
        if meta.modified != raw.modified {
            head.time = dos_time(&path, meta.modified, ctx);
        }
        if meta.dos_attributes != Some(head.attributes.into()) {
            head.attributes = attributes(meta, head.is_directory());
        }
        head.name_len = name.len() as u16;
        if head.is_directory() {
            // What describes data has to go together with the data.
            (head.body, head.flags) = (None, 0);
        }
        let mut record = Record { head, name };
        if head.is_directory() {
            self.folders.insert(path.clone(), record);
            self.written(&path, 0, ctx);
            return Ok(());
        }

        self.catch_up(ctx)?;
        let size = head.body.map_or(0, |body| body.unpacked);
        let len = raw.data.size();
        let cipher_len = if head.body.is_some() && head.is_encrypted() {
            HEADER_LEN
        } else {
            0
        };
        let mut input = ProgressReader::scaled(raw.data.cursor(), ctx, len, size);
        let mut buf = Vec::new();
        let mut read = 0;
        loop {
            let want = (len - read).min(COPY_BUFFER) as usize;
            buf.clear();
            // The new version of an archive must not lack what the old one has.
            if let Some(e) = fill(&mut input, want, true, &mut buf)? {
                return Err(e.with_entry(path));
            }
            if read == 0 {
                let (cipher_header, data) = buf.split_at(cipher_len.min(buf.len()));
                let packed = len - cipher_header.len() as u64;
                record.write(&mut self.cutter, cipher_header, Some(packed))?;
                self.cutter.write(data)?;
            } else {
                self.cutter.write(&buf)?;
            }
            read += want as u64;
            if read == len {
                break;
            }
        }
        self.written(&path, size, ctx);
        Ok(())
    }

    /// Other programs take the record of a folder for an empty file and then
    /// fail to put something into it, so only empty folders get one.
    fn write_folders(&mut self) -> Result<()> {
        for (path, mut record) in std::mem::take(&mut self.folders) {
            let inside = format!("{path}/");
            let mut from_here = self.parents.range(inside.clone()..);
            let is_empty = !self.parents.contains(&path)
                && !from_here.next().is_some_and(|p| p.starts_with(&inside));
            if is_empty {
                record.write(&mut self.cutter, &[], None)?;
            }
        }
        Ok(())
    }
}

impl ArchiveWriter for AlzWriter {
    fn add(&mut self, entry: NewEntry<'_>, ctx: &Ctx) -> Result<()> {
        let NewEntry { path, meta, data } = entry;
        if let Some((parent, _)) = path.rsplit_once('/')
            && !self.parents.contains(parent)
        {
            self.parents.insert(parent.to_owned());
        }
        if meta.comment.is_some() && !self.comments_reported {
            self.comments_reported = true;
            ctx.warn(
                "comment_dropped",
                "comments of files are not stored in ALZ archives",
                Some(&path),
            );
        }
        if let EntryData::Raw(raw) = data {
            return self.add_raw(path, &meta, raw, ctx);
        }
        let is_dir = match meta.kind {
            EntryKind::File => false,
            EntryKind::Directory => true,
            _ => {
                let message = "ALZ archives cannot contain links";
                return Err(Error::unsupported_operation(message).with_entry(path));
            }
        };
        let name = match self.names.encode(&path, ctx) {
            Ok(name) => name,
            Err(e) => {
                self.failed(&path, &e, ctx);
                return Ok(());
            }
        };
        let record = Record {
            head: Head {
                name_len: name.len() as u16,
                attributes: attributes(&meta, is_dir),
                time: dos_time(&path, meta.modified, ctx),
                flags: 0,
                body: None,
            },
            name,
        };
        if is_dir {
            self.written(&path, 0, ctx);
            self.folders.insert(path, record);
            return Ok(());
        }
        self.add_file(path, record, data, ctx)
    }

    fn finish(mut self: Box<Self>, ctx: &Ctx) -> Result<WriteSummary> {
        self.catch_up(ctx)?;
        self.write_folders()?;
        ctx.check_cancelled()?;
        let (files, output_bytes) = self.cutter.finish()?;
        if files.len() > WIDELY_READABLE_VOLUMES {
            ctx.warn(
                "many_volumes",
                format!(
                    "some programs cannot read more than {WIDELY_READABLE_VOLUMES} volumes; \
                     this archive has {}",
                    files.len()
                ),
                None,
            );
        }
        // The end record tells where a set ends, but not everybody looks at it.
        let next = files.first().map(|f| volume_path(f, files.len() as u32));
        if let Some(next) = next.filter(|next| next.exists()) {
            ctx.warn(
                "stale_volume",
                format!(
                    "some programs take {} for a part of the new archive, although it is not",
                    next.display()
                ),
                None,
            );
        }
        Ok(WriteSummary {
            files,
            output_bytes,
            ..self.summary
        })
    }
}

impl Record {
    /// Write everything in front of the data. `packed` is the size of the data if
    /// it is known. Returns the position of the record.
    fn write(
        &mut self,
        cutter: &mut Cutter,
        cipher_header: &[u8],
        packed: Option<u64>,
    ) -> Result<u64> {
        // The end of the member before.
        cutter.edge()?;
        let mut others = self.name.len() + cipher_header.len();
        if let Some(body) = &mut self.head.body {
            body.width = 0;
            others += self.head.len();
        }
        if let Some(body) = &mut self.head.body {
            let width = width_for(body.packed, body.unpacked);
            body.width = cutter.width(width, others as u64, packed);
        }
        let position = cutter.position();
        let mut record = Vec::with_capacity(others + 16);
        self.head.write(&mut record);
        record.extend(&self.name);
        record.extend(cipher_header);
        cutter.write(&record)?;
        if self.head.body.is_some() {
            cutter.edge()?;
        }
        Ok(position)
    }
}

impl Member {
    fn new(path: String, record: Record) -> Self {
        Member {
            path,
            record,
            method: METHOD_DEFLATE,
            crc: Hasher::new(),
            size: 0,
            held: Held::default(),
            waiting: 0,
            complete: false,
            direct: None,
            written: None,
            cipher_header: None,
            failure: None,
        }
    }

    /// Write what has arrived of a large file.
    fn write_held(&mut self, cutter: &mut Cutter) -> Result<()> {
        let (position, mut packed) = match self.written {
            Some(written) => written,
            None => {
                let size = self.direct.unwrap_or(0);
                self.record.head.body = Some(Body {
                    width: 0,
                    method: self.method,
                    crc: 0,
                    // Stored blocks cost 5 bytes per 65,535.
                    packed: size.saturating_add((size / PIECE_LEN as u64 + 1) * 50),
                    unpacked: size,
                });
                (self.record.write(cutter, &[], None)?, 0)
            }
        };
        self.held.drain(|data| {
            packed += data.len() as u64;
            cutter.write(data)
        })?;
        self.written = Some((position, packed));
        Ok(())
    }

    /// Write the rest. Returns the size of the content, or why it could not be
    /// read.
    fn finish(
        &mut self,
        cutter: &mut Cutter,
        password: Option<&Secret>,
    ) -> Result<Result<u64, Error>> {
        let crc = std::mem::take(&mut self.crc).finalize();
        if let Some((position, packed)) = self.written {
            let width = usize::from(self.record.head.body.map_or(0, |body| body.width));
            let mut fields = crc.to_le_bytes().to_vec();
            fields.extend(packed.to_le_bytes().iter().take(width));
            cutter.patch(position + CRC_POSITION, &fields)?;
            return Ok(self.failure.take().map_or(Ok(self.size), Err));
        }
        if let Some(e) = self.failure.take() {
            return Ok(Err(e));
        }
        if self.size == 0 {
            self.record.write(cutter, &[], None)?;
            return Ok(Ok(0));
        }
        let packed = self.held.len();
        let mut keys = None;
        if let Some(password) = password
            && self.cipher_header.is_none()
        {
            let (header, cipher) = start_cipher(password, crc)?;
            self.cipher_header = Some(header);
            keys = Some(cipher);
        }
        if self.cipher_header.is_some() {
            self.record.head.flags |= FLAG_ENCRYPTED;
        }
        self.record.head.body = Some(Body {
            width: 0,
            method: self.method,
            crc,
            packed,
            unpacked: self.size,
        });
        let cipher_header = self.cipher_header.as_ref().map_or(&[][..], |h| h);
        self.record.write(cutter, cipher_header, Some(packed))?;
        self.held.drain(|data| {
            if let Some(keys) = &mut keys {
                keys.encrypt(data);
            }
            cutter.write(data)
        })?;
        Ok(Ok(self.size))
    }
}

/// Offset of the checksum, which the packed size follows, in a member record.
const CRC_POSITION: u64 = 15;

/// Read up to `want` bytes. If the input fails, or ends although it was known to
/// be longer, its error is the result.
fn fill(
    input: &mut ProgressReader<'_, impl Read>,
    want: usize,
    is_exact: bool,
    buf: &mut Vec<u8>,
) -> Result<Option<Error>> {
    match input.by_ref().take(want as u64).read_to_end(buf) {
        Ok(len) if len < want && is_exact => Ok(Some(Error::new(
            ErrorCode::Io,
            "the file became shorter while it was being read",
        ))),
        Ok(_) => Ok(None),
        Err(e) => match input.take_failure() {
            Some(e) => Ok(Some(e)),
            None => Err(e.into()),
        },
    }
}

/// Runs on several threads.
fn pack(job: Job, compressors: &Compressors, password: Option<&Secret>) -> Result<Piece> {
    let mut crc = Hasher::new();
    crc.update(&job.data);
    let len = job.data.len() as u64;
    let is_all = job.first && job.last;
    let mut packed = None;
    if job.deflate {
        let deflated = compressors.piece(&job.before, &job.data, job.last)?;
        packed = Some(deflated).filter(|p| !is_all || p.len() < job.data.len());
    }
    let (method, mut data) = match packed {
        Some(packed) => (METHOD_DEFLATE, packed),
        None => (METHOD_STORE, Arc::unwrap_or_clone(job.data)),
    };
    let mut cipher_header = None;
    if let Some(password) = password
        && is_all
    {
        let (header, mut keys) = start_cipher(password, crc.clone().finalize())?;
        keys.encrypt(&mut data);
        cipher_header = Some(header);
    }
    Ok(Piece {
        data,
        method,
        crc,
        len,
        cipher_header,
    })
}

/// Create the encrypted bytes in front of the data of an encrypted member. ALZip
/// puts half of the checksum there, others check only the last byte.
fn start_cipher(password: &Secret, crc: u32) -> Result<([u8; HEADER_LEN], Keys)> {
    let mut header = [0; HEADER_LEN];
    random_bytes(&mut header)?;
    header[HEADER_LEN - 2..].copy_from_slice(&crc.to_le_bytes()[2..]);
    let mut keys = Keys::new(password);
    keys.encrypt(&mut header);
    Ok((header, keys))
}

/// The bytes that go into the cipher. ALZip uses the code page of the system,
/// which is the Korean one where such passwords can be expected.
fn password_bytes(password: &Password, ctx: &Ctx) -> Zeroizing<Vec<u8>> {
    let text = password.as_str();
    if !text.is_ascii() {
        ctx.warn(
            "password_not_ascii",
            "other programs may not accept a password that contains more than \
             English letters, digits and punctuation",
            None,
        );
        if let Some(bytes) = CodePage::KOREAN.encode(text) {
            return Zeroizing::new(bytes);
        }
    }
    Zeroizing::new(text.as_bytes().to_vec())
}

/// Encodes the names of new members.
struct Names {
    page: CodePage,
    /// Changed names the user has been told about.
    reported: HashSet<String>,
}

impl Names {
    fn encode(&mut self, path: &str, ctx: &Ctx) -> Result<Vec<u8>> {
        let stored = encode_path(path, self.page);
        let stored = stored.filter(|stored| !stored.bytes.is_empty());
        let stored = stored.ok_or_else(|| {
            Error::invalid_argument("the name cannot be written in the code page of the archive")
        })?;
        if stored.bytes.len() > usize::from(u16::MAX) {
            return Err(Error::invalid_argument(
                "the name is too long for an ALZ archive",
            ));
        }
        for change in stored.changes {
            if self.reported.contains(&change.from) {
                continue;
            }
            let Change { from, to, kind } = &change;
            let mut message = match kind {
                ChangeKind::Composed => {
                    format!("the letters of {from:?} are stored in composed form")
                }
                _ => format!(
                    "{from:?} is stored as {to:?}, because ALZ cannot hold all of its characters"
                ),
            };
            if *kind == ChangeKind::Escaped {
                message += " (Baby Deer restores them)";
            }
            ctx.warn("name_changed", message, Some(path));
            self.reported.insert(change.from);
        }
        Ok(stored.bytes)
    }
}

fn dos_time(path: &str, modified: Option<Timestamp>, ctx: &Ctx) -> u32 {
    let Some(modified) = modified else {
        // A valid date, because zero is none and confuses other programs.
        return time::to_dos_u32(Timestamp::UNIX_EPOCH);
    };
    let stored = time::to_dos_u32(modified);
    let seconds = |time: Timestamp| time::to_unix_nanos(time).0;
    let is_near = |time: Timestamp| seconds(time).abs_diff(seconds(modified)) < 24 * 60 * 60;
    if !time::from_dos_u32(stored).is_some_and(is_near) {
        ctx.warn(
            "time_changed",
            "ALZ can only store times between 1980 and 2107",
            Some(path),
        );
    }
    stored
}

fn attributes(meta: &Metadata, is_dir: bool) -> u8 {
    let kept = ATTRIBUTE_READ_ONLY | ATTRIBUTE_HIDDEN | ATTRIBUTE_SYSTEM;
    let kind = if is_dir {
        ATTRIBUTE_DIRECTORY
    } else {
        ATTRIBUTE_ARCHIVE
    };
    kind | match (meta.dos_attributes, meta.unix_mode) {
        (Some(attributes), _) => attributes as u8 & kept,
        // Windows has another idea of read-only folders.
        (None, Some(mode)) if mode & 0o222 == 0 && !is_dir => ATTRIBUTE_READ_ONLY,
        _ => 0,
    }
}
