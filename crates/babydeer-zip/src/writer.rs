//! Writing archives.
//!
//! Small files are read, compressed and encrypted as a whole, many of them at the same
//! time. Large ones follow one after the other, each compressed on all threads. The
//! results are written in the order in which the entries were added, so that the
//! archive does not depend on the number of threads.
//!
//! The header of a small file is written when everything is known. That of a large one
//! comes first and is completed afterwards, so data descriptors are not needed. The
//! exception are large files with the old encryption: its header contains a part of the
//! CRC, or if that follows the data, of the time.

use std::{
    collections::VecDeque,
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    ops::RangeInclusive,
    sync::Arc,
};

use babydeer_codecs::{incompressible::looks_incompressible, winzip_aes::KeySize};
use babydeer_core::{
    Ctx, Entry, EntryKind, Error, Metadata, Result, ResultExt,
    charset::CodePage,
    format::{CipherInfo, FormatInfo},
    output::Output,
    parallel::OrderedPool,
    source::{FileSource, SharedSource, SourceExt},
    time,
    writer::{
        ArchiveWriter, CreateOptions, EntryData, InputFailure, NewEntry, ProgressReader, RawEntry,
        WriteSummary,
    },
};
use zeroize::Zeroizing;

use crate::{
    entries::{DOS_FOLDER, mode, system},
    formats::is_used_directly,
    methods::{self, AesInfo, method},
    pack::{Cipher, Packer, Scheme},
    records::{
        CENTRAL_LEN, DESCRIPTOR, End, Header, LocalHeader, NOT_SPLIT, Parsed, VERSION_ZIP64,
        central_header, descriptor, extra, flag, is_wide, push_extra, set_offset, without_extras,
    },
    volumes,
};

/// Files up to this size are compressed as a whole.
const SMALL: u64 = 4 << 20;

/// So many files may be in work at the same time if they are small. Each of them is
/// open, and macOS allows 256 open files.
const MANY: usize = 64;

/// From this size on a file may need 64-bit sizes once it is packed.
const LARGE: u64 = 0xf000_0000;

/// The first file of an EPUB or OpenDocument file identifies it to programs that look
/// for its content at a fixed place.
const TYPE_FILE: &str = "mimetype";

/// The version of the specification that new entries follow.
const VERSION: u16 = 63;

/// What the data of a stored file may have to begin at a multiple of. Android maps
/// libraries into memory, which goes by pages, and wants 4 for everything else. USDZ
/// wants 64.
const ALIGNMENTS: [u16; 4] = [16 << 10, 4 << 10, 64, 4];

pub(crate) struct ZipWriter {
    out: Output,
    packer: Arc<Packer>,
    pool: OrderedPool<Job, Done>,
    /// Sizes of the files that are in the pool.
    in_work: VecDeque<u64>,
    /// Code page for names, if they should not be Unicode.
    code_page: Option<CodePage>,
    /// It is going to be a self-extracting archive. The program in it knows neither code
    /// pages nor time zones.
    is_program: bool,
    /// The central directory.
    list: Vec<u8>,
    comment: Vec<u8>,
    /// The archive is split by the rules of ZIP, not just cut. Then it begins with a mark.
    is_split: bool,
    /// The header behind the mark.
    first: Option<LocalHeader>,
    /// See [`is_used_directly`].
    is_used_directly: bool,
    /// Whether nothing was compressed in the archive that this one is a new version of,
    /// as far as that is known.
    only_stored: Option<bool>,
    summary: WriteSummary,
}

/// An entry as found in an archive, for taking it over as it is.
pub(crate) struct RawZip {
    pub header: Header,
    pub name: Vec<u8>,
    pub comment: Vec<u8>,
    /// Extra fields of the central header.
    pub central: Vec<u8>,
    /// Extra fields of the local header.
    pub local: Vec<u8>,
    /// Where the data is in that archive.
    pub position: u64,
    pub data: SharedSource,
    /// What the reader made of it.
    pub entry: Entry,
}

/// Everything about a new entry but its data.
struct Item {
    path: String,
    /// The method in it is the one to try until the data has been packed.
    header: Header,
    name: Vec<u8>,
    comment: Vec<u8>,
    central: Vec<u8>,
    local: Vec<u8>,
    /// The data has to begin at a multiple of this.
    align: u16,
}

impl Item {
    fn new(path: String, meta: &Metadata, code_page: Option<CodePage>) -> Self {
        let mut item = Item {
            path,
            header: Header::default(),
            name: Vec::new(),
            comment: Vec::new(),
            central: Vec::new(),
            local: Vec::new(),
            align: 1,
        };
        item.set_text(meta, code_page);
        item.set_attributes(meta);
        if item.path == TYPE_FILE {
            item.central.clear();
            item.local.clear();
        }
        item
    }

    fn drop_extras(&mut self, ids: &[u16]) {
        for area in [&mut self.central, &mut self.local] {
            *area = without_extras(area, ids);
        }
    }

    /// Store path and comment. That happens in `code_page` if it has all the letters,
    /// with the Unicode text in additional fields, and otherwise in UTF-8.
    fn set_text(&mut self, meta: &Metadata, code_page: Option<CodePage>) {
        self.drop_extras(&[extra::UNICODE_NAME, extra::UNICODE_COMMENT]);
        self.header.flags &= !flag::UTF8;
        let mut name = self.path.clone();
        if meta.kind.is_dir() {
            name.push('/');
        }
        let comment = meta.comment.as_deref().unwrap_or_default();
        if name.is_ascii() && comment.is_ascii() {
            self.name = name.into_bytes();
            self.comment = comment.as_bytes().to_vec();
            return;
        }
        let has_room = name.len().max(comment.len()) < 0xf000;
        let encoded = code_page
            .filter(|_| has_room)
            .and_then(|page| Some((page.encode(&name)?, page.encode(comment)?)));
        let Some((raw_name, raw_comment)) = encoded else {
            self.header.flags |= flag::UTF8;
            self.name = name.into_bytes();
            self.comment = comment.as_bytes().to_vec();
            return;
        };
        let unicode = |text: &str, raw: &[u8]| {
            let mut field = vec![1];
            field.extend(crc32fast::hash(raw).to_le_bytes());
            field.extend(text.as_bytes());
            field
        };
        if !name.is_ascii() {
            let field = unicode(&name, &raw_name);
            push_extra(&mut self.central, extra::UNICODE_NAME, &field);
            push_extra(&mut self.local, extra::UNICODE_NAME, &field);
        }
        if !comment.is_ascii() {
            let field = unicode(comment, &raw_comment);
            push_extra(&mut self.central, extra::UNICODE_COMMENT, &field);
        }
        self.name = raw_name;
        self.comment = raw_comment;
    }

    /// Store times, permissions and owner.
    fn set_attributes(&mut self, meta: &Metadata) {
        self.drop_extras(&[
            extra::NTFS,
            extra::TIMES,
            extra::OLD_UNIX,
            extra::OLD_OWNER,
            extra::OWNER,
        ]);
        let (kind, folder) = match meta.kind {
            EntryKind::Directory => (mode::FOLDER, DOS_FOLDER),
            EntryKind::Symlink { .. } => (mode::LINK, 0),
            _ => (mode::FILE, 0),
        };
        // Only the attributes that a user can set. The others tell how the file was
        // stored on its disk.
        let dos = meta.dos_attributes.unwrap_or(0) & 0x27 | folder;
        let default = (kind == mode::LINK).then_some(0o777);
        let header = &mut self.header;
        (header.made_by, header.external) = match meta.unix_mode.or(default) {
            Some(bits) => {
                let bits = kind | bits & 0o7777;
                (u16::from(system::UNIX) << 8 | VERSION, bits << 16 | dos)
            }
            None => (u16::from(system::DOS) << 8 | VERSION, dos),
        };

        // Without a time it is the earliest possible one, as there is no "unknown".
        (header.date, header.time) = meta.modified.map_or((0x21, 0), time::to_dos);
        if let Some(modified) = meta.modified {
            let (seconds, nanos) = time::to_unix_nanos(modified);
            let seconds = i32::try_from(seconds).ok();
            if let Some(seconds) = seconds {
                let mut field = vec![1];
                field.extend(seconds.to_le_bytes());
                push_extra(&mut self.central, extra::TIMES, &field);
                push_extra(&mut self.local, extra::TIMES, &field);
            }
            if seconds.is_none() || nanos >= 100 || meta.created.is_some() {
                // Reserved (4), tag 1 with 24 bytes: times of modification, access and
                // creation. Zero means unknown. Reading a file changes its time of
                // access, so with that every archive would be a different one.
                let mut field = vec![0, 0, 0, 0, 1, 0, 24, 0];
                let created = meta.created.map_or(0, time::to_filetime);
                for ticks in [time::to_filetime(modified), 0, created] {
                    field.extend(ticks.to_le_bytes());
                }
                push_extra(&mut self.central, extra::NTFS, &field);
            }
        }
        if let (Some(uid), Some(gid)) = (meta.uid, meta.gid) {
            let mut field = vec![1, 4];
            field.extend(uid.to_le_bytes());
            field.push(4);
            field.extend(gid.to_le_bytes());
            push_extra(&mut self.central, extra::OWNER, &field);
            push_extra(&mut self.local, extra::OWNER, &field);
        }
    }

    fn set_method(&mut self, id: u16, lock: Option<Scheme>) {
        let header = &mut self.header;
        header.method = id;
        header.needed = match id {
            method::STORE if !header.has(flag::ENCRYPTED) && !self.name.ends_with(b"/") => 10,
            method::STORE | method::DEFLATE => 20,
            method::BZIP2 => 46,
            _ => 63,
        };
        if id == method::LZMA {
            header.flags |= flag::LZMA_END_MARKER;
        }
        if let Some(scheme) = lock {
            header.flags |= flag::ENCRYPTED;
            header.needed = header.needed.max(20);
            if let Scheme::Aes(key_size) = scheme {
                header.method = method::AES;
                header.needed = header.needed.max(51);
                let info = AesInfo {
                    has_crc: false,
                    key_size,
                    method: id,
                };
                push_extra(&mut self.central, extra::AES, &info.to_field());
                push_extra(&mut self.local, extra::AES, &info.to_field());
            }
        }
    }
}

/// A small file to be packed.
struct Job {
    item: Item,
    content: Content,
    ctx: Ctx,
}

enum Content {
    Bytes(Vec<u8>),
    File(File, u64),
}

struct Done {
    item: Item,
    /// The data as it is stored, or why the file could not be read.
    data: Result<Vec<u8>>,
}

impl Job {
    fn run(self, packer: &Packer) -> Result<Done> {
        let Job {
            mut item,
            content,
            ctx,
        } = self;
        let content = match content {
            Content::Bytes(bytes) => bytes,
            Content::File(file, size) => {
                let mut file = &file;
                let mut pieces = Pieces::new(ProgressReader::new(&mut file, &ctx), Some(size));
                pieces.read(size)?;
                if let Some(e) = pieces.failure {
                    return Ok(Done { item, data: Err(e) });
                }
                pieces.piece
            }
        };
        let packed = packer.pack(item.header.method, content);
        let packed = packed.at_entry(&*item.path)?;
        item.set_method(packed.method, packed.locked);
        let header = &mut item.header;
        header.size = packed.size;
        header.packed = packed.data.len() as u64;
        if header.method != method::AES {
            header.crc = packed.crc;
        }
        Ok(Done {
            item,
            data: Ok(packed.data),
        })
    }
}

/// Reads the content of a file piece by piece.
struct Pieces<'a> {
    input: ProgressReader<'a, &'a mut dyn Read>,
    left: u64,
    piece: Vec<u8>,
    /// Why the input ended before its time.
    failure: Option<Error>,
}

impl<'a> Pieces<'a> {
    const LEN: u64 = 1 << 20;

    /// At most `size` bytes are read. A file that grows meanwhile is stored as long as
    /// it was in the beginning.
    fn new(input: ProgressReader<'a, &'a mut dyn Read>, size: Option<u64>) -> Self {
        Pieces {
            input,
            left: size.unwrap_or(u64::MAX),
            piece: Vec::new(),
            failure: None,
        }
    }

    /// Get the next `len` bytes, less than that at the end or if the input fails.
    fn read(&mut self, len: u64) -> Result<()> {
        self.piece.clear();
        if self.failure.is_some() {
            return Ok(());
        }
        let len = len.min(self.left);
        self.piece.reserve_exact(len as usize);
        let result = (&mut self.input).take(len).read_to_end(&mut self.piece);
        self.left -= self.piece.len() as u64;
        if let Err(e) = result {
            self.failure = Some(self.input.take_failure().ok_or(e)?);
        }
        Ok(())
    }
}

/// Whether samples from all parts of a file look as if it could not be compressed.
fn is_incompressible_throughout(source: &SharedSource) -> bool {
    const SAMPLE: usize = 2 << 10;
    const SAMPLES: u64 = 32;
    let rounds = if source.size() > 64 << 20 { 4 } else { 1 };
    let step = source.size() / (rounds * SAMPLES);
    (0..rounds).all(|round| {
        let places = (0..SAMPLES).map(|n| (n * rounds + round) * step);
        let samples = places
            .map(|place| source.read_up_to_at(place, SAMPLE))
            .collect::<Result<Vec<_>>>();
        samples.is_ok_and(|samples| looks_incompressible(&samples.concat()))
    })
}

/// The bytes of a password, which the specification leaves open for characters beyond
/// ASCII. Programs for Windows use its code page: 7-Zip 26.06 and Bandizip 8.03 cannot
/// open an archive with anything else. On other systems UTF-8 is usual.
fn password_bytes(text: &str, names: Option<CodePage>, on_windows: bool) -> Vec<u8> {
    let page = names.or_else(|| page_of_windows(text).filter(|_| on_windows));
    let legacy = page.and_then(|page| page.encode(text));
    legacy.unwrap_or_else(|| text.as_bytes().to_vec())
}

/// The code page of a Windows in the language in which somebody types such a text.
fn page_of_windows(text: &str) -> Option<CodePage> {
    let has = |script: RangeInclusive<char>| text.chars().any(|c| script.contains(&c));
    CodePage::for_number(if has('ㄱ'..='ㅣ') || has('가'..='힣') {
        949
    } else if has('ぁ'..='ヿ') {
        932
    } else if has('Ѐ'..='ӿ') {
        1251
    } else {
        1252
    })
}

impl ZipWriter {
    pub fn new(
        format: &FormatInfo,
        mut out: Output,
        options: &CreateOptions,
        ctx: &Ctx,
    ) -> Result<Self> {
        let method = match options.method.as_deref() {
            None => method::DEFLATE,
            Some(id) => crate::formats::method_number(id)
                .ok_or_else(|| Error::invalid_argument(format!("unknown method {id:?}")))?,
        };
        let lock = match &options.password {
            None => None,
            Some(password) => {
                let id = options
                    .encryption
                    .as_deref()
                    .unwrap_or(CipherInfo::AES_256.id);
                let scheme = match id.to_ascii_lowercase().as_str() {
                    "aes256" => Scheme::Aes(KeySize::Bits256),
                    "aes192" => Scheme::Aes(KeySize::Bits192),
                    "aes128" => Scheme::Aes(KeySize::Bits128),
                    "zipcrypto" => Scheme::ZipCrypto,
                    _ => {
                        let message = format!("unknown encryption {id:?}");
                        return Err(Error::invalid_argument(message));
                    }
                };
                Some((scheme, password))
            }
        };
        let code_page = match options.extra.get("names") {
            None => None,
            Some(label) => {
                let page = CodePage::for_label(label).ok_or_else(|| {
                    Error::invalid_argument(format!("unknown code page {label:?} for names"))
                })?;
                Some(page).filter(|&page| page != CodePage::UTF_8)
            }
        };
        let lock = lock.map(|(scheme, password)| {
            let text = password.as_str();
            if !text.is_ascii() {
                ctx.warn(
                    "password_not_ascii",
                    "other programs may not accept a password that contains more than \
                     English letters, digits and punctuation",
                    None,
                );
            }
            let bytes = password_bytes(text, code_page, cfg!(windows));
            (scheme, Zeroizing::new(bytes))
        });
        let is_split = !volumes::is_cut(options)? && out.volume_size().is_some();
        if is_split {
            out.write_all(&DESCRIPTOR)?;
        }
        let comment = options.comment.as_deref().unwrap_or_default();
        let legacy = code_page.and_then(|page| page.encode(comment));
        let comment = legacy.unwrap_or_else(|| comment.as_bytes().to_vec());
        if comment.len() > usize::from(u16::MAX) {
            return Err(Error::unsupported_operation(
                "the comment is too long for ZIP",
            ));
        }
        let packer = Arc::new(Packer::new(method, lock, options, ctx));
        Ok(ZipWriter {
            out,
            pool: OrderedPool::new(ctx.threads(), {
                let packer = Arc::clone(&packer);
                move |job: Job| job.run(&packer)
            }),
            in_work: VecDeque::new(),
            packer,
            code_page,
            is_program: options.stub.is_some(),
            list: Vec::new(),
            comment,
            is_split,
            first: None,
            is_used_directly: is_used_directly(format),
            only_stored: None,
            summary: WriteSummary::default(),
        })
    }

    fn submit(&mut self, job: Job, ctx: &Ctx) -> Result<()> {
        while self.has_enough_work(ctx) {
            self.write_next(ctx)?;
        }
        self.in_work.push_back(match &job.content {
            Content::Bytes(bytes) => bytes.len() as u64,
            Content::File(_, size) => *size,
        });
        self.pool.submit(job);
        while let Some(done) = self.pool.try_next() {
            self.write_done(done?, ctx)?;
        }
        Ok(())
    }

    /// Whether something should be written before the next file is read. Small files
    /// are done before the next one arrives, so more of them have to be waiting.
    fn has_enough_work(&self, ctx: &Ctx) -> bool {
        let bytes: u64 = self.in_work.iter().sum();
        let enough = bytes >= (ctx.threads() as u64) << 20 || self.in_work.len() >= MANY;
        self.pool.is_full() && enough
    }

    /// Finish all small files, so that something else can be written.
    fn drain(&mut self, ctx: &Ctx) -> Result<()> {
        while !self.pool.is_idle() {
            self.write_next(ctx)?;
        }
        Ok(())
    }

    fn write_next(&mut self, ctx: &Ctx) -> Result<()> {
        match self.pool.next() {
            Some(done) => self.write_done(done?, ctx),
            None => Ok(()),
        }
    }

    fn write_done(&mut self, done: Done, ctx: &Ctx) -> Result<()> {
        ctx.check_cancelled()?;
        self.in_work.pop_front();
        let Done { mut item, data } = done;
        let data = match data {
            Ok(data) => data,
            Err(e) => {
                self.report_failure(&item.path, &e, ctx);
                return Ok(());
            }
        };
        let local = self.begin(&mut item, false).at_entry(&*item.path)?;
        self.out.write_all(&data)?;
        self.list_item(&item, local)?;
        ctx.finish_entry(&item.path, Ok(()));
        Ok(())
    }

    fn report_failure(&mut self, path: &str, error: &Error, ctx: &Ctx) {
        ctx.finish_entry(path, Err(error));
        self.summary.failures.push(InputFailure::new(path, error));
    }

    /// Write the local header of an entry.
    fn begin(&mut self, item: &mut Item, wide: bool) -> Result<LocalHeader> {
        let header = &mut item.header;
        if wide {
            header.needed = header.needed.max(VERSION_ZIP64);
        }
        let mut local = LocalHeader::new(header, &item.name, &item.local, wide)?;
        if header.has(flag::DESCRIPTOR) {
            local.set_sizes(&Header::default());
        }
        local.align(self.out.position(), item.align);
        self.reserve(local.bytes.len())?;
        (header.volume, header.offset) = self.place();
        self.out.write_all(&local.bytes)?;
        Ok(local)
    }

    /// Add an entry whose data and header have been written to the central directory.
    fn list_item(&mut self, item: &Item, local: LocalHeader) -> Result<()> {
        let record = central_header(&item.header, &item.name, &item.central, &item.comment)
            .at_entry(&*item.path)?;
        self.list.extend(record);
        self.first.get_or_insert(local);
        self.summary.entries += 1;
        self.summary.input_bytes += item.header.size;
        Ok(())
    }

    /// Volume and offset of what is written next.
    fn place(&self) -> (u32, u64) {
        if self.is_split {
            (self.out.volume_index(), self.out.volume_position())
        } else {
            (0, self.out.position())
        }
    }

    /// Headers must not be cut. Begin a new volume if the next `len` bytes do not fit
    /// into this one.
    fn reserve(&mut self, len: usize) -> Result<()> {
        let fits = |out: &Output| out.volume_remaining().is_none_or(|room| room >= len as u64);
        if self.is_split && !fits(&self.out) {
            self.out.next_volume()?;
            if !fits(&self.out) {
                return Err(Error::unsupported_operation(
                    "the volumes are too small for the names in the archive",
                ));
            }
        }
        Ok(())
    }

    fn write_source(&mut self, item: Item, source: SharedSource, ctx: &Ctx) -> Result<()> {
        let size = Some(source.size());
        let mut cursor = source.cursor();
        let mut pieces = Pieces::new(ProgressReader::new(&mut cursor, ctx), size);
        pieces.read(Pieces::LEN)?;
        self.write_large(item, pieces, size, Some(&source), ctx)
    }

    /// Pack a file while reading it. The first piece has been read already. `source`
    /// is the whole file if any part of it can be looked at.
    fn write_large(
        &mut self,
        mut item: Item,
        mut pieces: Pieces<'_>,
        size: Option<u64>,
        source: Option<&SharedSource>,
        ctx: &Ctx,
    ) -> Result<()> {
        if pieces.piece.is_empty()
            && let Some(e) = pieces.failure
        {
            self.report_failure(&item.path, &e, ctx);
            return Ok(());
        }
        self.drain(ctx)?;
        let packer = Arc::clone(&self.packer);
        let mut method = item.header.method;
        if method != method::STORE
            && packer.selective
            && looks_incompressible(&pieces.piece)
            && source.is_some_and(is_incompressible_throughout)
        {
            method = method::STORE;
        }
        let lock = packer.lock.as_ref();
        item.set_method(method, lock.map(|(scheme, _)| *scheme));
        let has_descriptor = lock.is_some_and(|(scheme, _)| *scheme == Scheme::ZipCrypto);
        if has_descriptor {
            item.header.flags |= flag::DESCRIPTOR;
        }
        let wide = size.is_none_or(|size| size >= LARGE);
        let mut local = self.begin(&mut item, wide).at_entry(&*item.path)?;
        let start = self.out.position();

        let cipher = match lock {
            None => Cipher::None(&mut self.out),
            Some((scheme, password)) => {
                let check = (item.header.time >> 8) as u8;
                Cipher::new(&mut self.out, *scheme, password, check)?
            }
        };
        // Zstandard insists on what it was told, but files can still become shorter.
        let told = size.filter(|_| method != method::ZSTD);
        let mut encoder = packer.encoder(method, told, ctx.threads(), cipher)?;
        let mut crc = crc32fast::Hasher::new();
        let mut seen = 0;
        while !pieces.piece.is_empty() {
            crc.update(&pieces.piece);
            encoder.write_all(&pieces.piece)?;
            seen += pieces.piece.len() as u64;
            pieces.read(Pieces::LEN)?;
        }
        if pieces.failure.is_some() {
            // The header is written already, so zeros have to take the place of what
            // cannot be read.
            let zeros = vec![0; Pieces::LEN as usize];
            while let Some(missing) = size.map(|size| size - seen).filter(|&n| n > 0) {
                ctx.check_cancelled()?;
                let zeros = &zeros[..missing.min(Pieces::LEN) as usize];
                crc.update(zeros);
                encoder.write_all(zeros)?;
                seen += zeros.len() as u64;
            }
        }
        encoder.finish()?.finish()?;

        let header = &mut item.header;
        header.size = seen;
        header.packed = self.out.position() - start;
        if header.method != method::AES {
            header.crc = crc.finalize();
        }
        if has_descriptor {
            let record = descriptor(header, wide);
            self.reserve(record.len())?;
            self.out.write_all(&record)?;
        } else {
            local.set_sizes(header);
            let end = self.out.position();
            let begin = start - local.bytes.len() as u64;
            self.out.seek(SeekFrom::Start(begin))?;
            self.out.write_all(&local.bytes)?;
            self.out.seek(SeekFrom::Start(end))?;
        }
        self.list_item(&item, local)?;
        match pieces.failure {
            Some(e) => self.report_failure(&item.path, &e, ctx),
            None => ctx.finish_entry(&item.path, Ok(())),
        }
        Ok(())
    }

    /// Take over an entry of another archive.
    fn write_raw(&mut self, path: String, meta: &Metadata, raw: RawEntry, ctx: &Ctx) -> Result<()> {
        let raw = (raw.format == crate::FAMILY)
            .then(|| raw.payload.downcast::<RawZip>().ok())
            .flatten()
            .ok_or_else(|| Error::internal("the entry comes from another format"))?;
        self.drain(ctx)?;
        let mut item = Item {
            path,
            header: raw.header,
            name: raw.name,
            comment: raw.comment,
            central: without_extras(&raw.central, &[extra::ZIP64]),
            local: without_extras(
                &raw.local,
                &[extra::ZIP64, extra::PADDING, extra::ALIGNMENT],
            ),
            align: 1,
        };
        if self.is_used_directly && raw.header.packed > 0 {
            let is_stored = raw.header.method == method::STORE;
            self.note_method(is_stored);
            if is_stored {
                let mut possible = ALIGNMENTS.into_iter();
                let old = possible.find(|&to| raw.position.is_multiple_of(to.into()));
                item.align = old.unwrap_or(1);
            }
        }
        let old = &raw.entry;
        if self.is_program || item.path != old.path || meta.comment != old.meta.comment {
            item.set_text(meta, self.code_page);
        }
        let comment = old.meta.comment.clone();
        let same = Metadata {
            comment,
            ..meta.clone()
        };
        if self.is_program || old.meta != same {
            item.set_attributes(meta);
        }
        let header = &mut item.header;
        // With a descriptor the old encryption checks passwords by the time.
        let has_descriptor =
            header.has(flag::DESCRIPTOR) && header.is_encrypted() && header.method != method::AES;
        if has_descriptor {
            header.time = raw.header.time;
        } else {
            header.flags &= !flag::DESCRIPTOR;
        }
        let wide = is_wide(header);
        let (packed, size) = (header.packed, header.size);
        let local = self.begin(&mut item, wide).at_entry(&*item.path)?;

        let mut data = raw.data.cursor();
        let input = ProgressReader::scaled(&mut data as &mut dyn Read, ctx, packed, size);
        let mut pieces = Pieces::new(input, Some(packed));
        let mut copied = 0;
        loop {
            pieces.read(Pieces::LEN)?;
            if pieces.piece.is_empty() {
                break;
            }
            self.out.write_all(&pieces.piece)?;
            copied += pieces.piece.len() as u64;
        }
        if let Some(e) = pieces.failure {
            return Err(e.with_entry(item.path));
        }
        if copied != packed {
            return Err(Error::truncated("the archive ends too early").with_entry(item.path));
        }
        if has_descriptor {
            let record = descriptor(&item.header, wide);
            self.reserve(record.len())?;
            self.out.write_all(&record)?;
        }
        self.list_item(&item, local)?;
        ctx.finish_entry(&item.path, Ok(()));
        Ok(())
    }

    /// Turn a split archive that fits into one volume into an ordinary one. Programs
    /// that read from front to back do not know the mark at the beginning, so the first
    /// header grows to take its place. Nothing else has to move.
    fn unsplit(&mut self) -> Result<()> {
        let end = End {
            entries: self.summary.entries,
            directory_size: self.list.len() as u64,
            directory_offset: self.out.position(),
            ..End::default()
        };
        let rest = self.list.len() + end.written_len(&self.comment);
        let fits = |room| room >= rest as u64;
        if self.out.volume_index() > 0 || !self.out.volume_remaining().is_none_or(fits) {
            return Ok(());
        }
        let start: &[u8] = match &mut self.first {
            None => {
                self.out.truncate(0)?;
                &[]
            }
            Some(first) => {
                if first.pad() {
                    set_offset(&mut self.list, 0);
                    &first.bytes
                } else {
                    // Another mark, which is meant for this case. It is better than none.
                    &NOT_SPLIT
                }
            }
        };
        let position = self.out.position();
        self.out.seek(SeekFrom::Start(0))?;
        self.out.write_all(start)?;
        self.out.seek(SeekFrom::Start(position))?;
        self.is_split = false;
        Ok(())
    }

    /// Write the central directory. Returns where it is.
    fn write_list(&mut self) -> Result<End> {
        let list = std::mem::take(&mut self.list);
        let mut end = End {
            entries: self.summary.entries,
            directory_size: list.len() as u64,
            ..End::default()
        };
        if !self.is_split {
            end.entries_here = end.entries;
            end.directory_offset = self.out.position();
            self.out.write_all(&list)?;
            return Ok(end);
        }
        let mut rest = &*list;
        let mut is_first = true;
        while let Some(entry) = Parsed::central(rest) {
            let (record, behind) = rest.split_at(CENTRAL_LEN + entry.len());
            self.reserve(record.len())?;
            let (volume, offset) = self.place();
            if is_first {
                (end.directory_volume, end.directory_offset) = (volume, offset);
                is_first = false;
            }
            if volume != end.volume {
                end.volume = volume;
                end.entries_here = 0;
            }
            end.entries_here += 1;
            self.out.write_all(record)?;
            rest = behind;
        }
        self.reserve(end.written_len(&self.comment))?;
        let (volume, offset) = self.place();
        if is_first {
            (end.directory_volume, end.directory_offset) = (volume, offset);
        }
        if volume != end.volume {
            end.volume = volume;
            end.entries_here = 0;
        }
        Ok(end)
    }

    /// Take note of how an entry with content was packed in the old version.
    fn note_method(&mut self, is_stored: bool) {
        self.only_stored = Some(is_stored && self.only_stored != Some(false));
    }

    /// Pack a new entry. A `plain` one is not compressed, because programs that use the
    /// archive as it is rely on that.
    fn write_new(&mut self, entry: NewEntry<'_>, plain: bool, ctx: &Ctx) -> Result<()> {
        let NewEntry { path, meta, data } = entry;
        let mut item = Item::new(path, &meta, self.code_page);
        let is_empty = matches!(data, EntryData::Empty);
        if meta.kind.is_file() && !is_empty && item.path != TYPE_FILE {
            if plain {
                let is_library = item.path.ends_with(".so");
                item.align = ALIGNMENTS[if is_library { 0 } else { 2 }];
            } else {
                item.header.method = self.packer.method;
            }
        }
        let content = match (meta.kind, data) {
            (EntryKind::Directory, _) | (EntryKind::File, EntryData::Empty) => {
                Content::Bytes(Vec::new())
            }
            (EntryKind::Symlink { target }, _) => Content::Bytes(target.into_bytes()),
            (EntryKind::File, EntryData::File { file, .. }) => {
                let size = match file.metadata() {
                    Ok(metadata) => metadata.len(),
                    Err(e) => {
                        self.report_failure(&item.path, &e.into(), ctx);
                        return Ok(());
                    }
                };
                if size > SMALL {
                    let file = Arc::new(FileSource::from_file(file, size));
                    return self.write_source(item, file, ctx);
                }
                Content::File(file, size)
            }
            (EntryKind::File, EntryData::Bytes(bytes)) => {
                if bytes.len() as u64 > SMALL {
                    return self.write_source(item, Arc::new(bytes), ctx);
                }
                ctx.advance(bytes.len() as u64);
                Content::Bytes(bytes)
            }
            (EntryKind::File, EntryData::Stream { reader, size }) => {
                let mut pieces = Pieces::new(ProgressReader::new(reader, ctx), size);
                pieces.read(SMALL + 1)?;
                if pieces.piece.len() as u64 > SMALL {
                    return self.write_large(item, pieces, size, None, ctx);
                }
                if let Some(e) = pieces.failure {
                    self.report_failure(&item.path, &e, ctx);
                    return Ok(());
                }
                Content::Bytes(pieces.piece)
            }
            _ => {
                let message = "ZIP archives cannot store this kind of file";
                return Err(Error::unsupported_operation(message).with_entry(item.path));
            }
        };
        let job = Job {
            item,
            content,
            ctx: ctx.clone(),
        };
        self.submit(job, ctx)
    }
}

impl ArchiveWriter for ZipWriter {
    fn add(&mut self, entry: NewEntry<'_>, ctx: &Ctx) -> Result<()> {
        let NewEntry { path, meta, data } = entry;
        if let EntryData::Raw(raw) = data {
            return self.write_raw(path, &meta, raw, ctx);
        }
        let plain = self.is_used_directly && self.only_stored == Some(true);
        self.write_new(NewEntry { path, meta, data }, plain, ctx)
    }

    fn replace(&mut self, old: &Entry, entry: NewEntry<'_>, ctx: &Ctx) -> Result<()> {
        // Files without content are never compressed.
        if !self.is_used_directly || old.size == Some(0) {
            return self.add(entry, ctx);
        }
        let was_stored = old.method.as_deref() == Some(&*methods::name(method::STORE));
        self.note_method(was_stored);
        self.write_new(entry, was_stored, ctx)
    }

    fn finish(mut self: Box<Self>, ctx: &Ctx) -> Result<WriteSummary> {
        self.drain(ctx)?;
        ctx.check_cancelled()?;
        if self.is_split {
            self.unsplit()?;
        }
        let end = self.write_list()?;
        let (_, offset) = self.place();
        let record = end.write(offset, &self.comment)?;
        self.out.write_all(&record)?;
        let mut summary = self.summary;
        summary.output_bytes = self.out.len();
        summary.files = self.out.commit()?;
        Ok(summary)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_become_what_other_programs_of_the_system_expect() {
        let korean = b"\xba\xf1\xb9\xd01";
        assert_eq!(password_bytes("비밀1", None, true), korean);
        assert_eq!(password_bytes("비밀1", None, false), "비밀1".as_bytes());
        let names = Some(CodePage::KOREAN);
        assert_eq!(password_bytes("비밀1", names, false), korean);
        for (text, bytes) in [
            ("ㅋ", &b"\xa4\xbb"[..]),
            ("かな", b"\x82\xa9\x82\xc8"),
            ("да", b"\xe4\xe0"),
            ("señal", b"se\xf1al"),
            ("Passw0rd!", b"Passw0rd!"),
            // It may be simplified or traditional.
            ("密", "密".as_bytes()),
            ("비밀🔑", "비밀🔑".as_bytes()),
        ] {
            assert_eq!(password_bytes(text, None, true), bytes, "{text}");
        }
    }
}
