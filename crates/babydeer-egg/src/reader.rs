//! Listing and unpacking archives.

use std::{
    collections::{BTreeSet, HashMap},
    io::{self, Read},
    ops::Range,
    sync::Arc,
};

use babydeer_core::{
    ArchiveInfo, Ctx, Entry, EntryKind, Error, ErrorCode, Metadata, Result,
    charset::{CodePage, NameDecoder, NameEncoding},
    format::{Input, OpenOptions},
    reader::{ArchiveReader, EntrySink, Flow, Selection, VerifyingReader, deliver},
    source::{SharedSource, SourceExt},
    time::{self, Timestamp},
    writer::RawEntry,
};
use jiff::tz::TimeZone;

use crate::{
    crypt::{Unlocker, decrypt},
    record::{Cipher, Method, TEXT_ENCRYPTED, TEXT_LEGACY, attribute},
    scan::{self, Block, Encryption, FileRecord, Name, PosixInfo, Prefix, WindowsInfo},
    unpack::{Content, LzmaHeader, PackedData},
    volumes,
};

/// Longest path accepted. Names can be appended to those of other entries, so a
/// small archive could otherwise describe very long ones.
const PATH_MAX: usize = 64 << 10;

/// File types in the mode of Unix.
const TYPE_MASK: u32 = 0o170_000;
pub const TYPE_DIRECTORY: u32 = 0o040_000;
pub const TYPE_FILE: u32 = 0o100_000;

/// What an entry consists of.
#[derive(Debug)]
pub struct Member {
    /// In a solid archive all entries share all blocks.
    blocks: Range<usize>,
    /// Position in the unpacked data of a solid archive.
    offset: u64,
    pub windows: Option<WindowsInfo>,
    pub posix: Option<PosixInfo>,
    pub encryption: Option<Box<Encryption>>,
}

#[derive(Debug)]
pub struct Archive {
    pub source: SharedSource,
    info: ArchiveInfo,
    entries: Vec<Entry>,
    members: Vec<Member>,
    blocks: Vec<Block>,
    unlocker: Unlocker,
    /// Whether volumes are missing.
    incomplete: bool,
}

/// An opened archive.
#[derive(Debug)]
pub struct Reader(Arc<Archive>);

/// An entry on its way into another archive, packed as it is.
#[derive(Debug)]
pub struct RawFile {
    pub archive: Arc<Archive>,
    pub index: usize,
}

impl RawFile {
    pub fn entry(&self) -> &Entry {
        &self.archive.entries[self.index]
    }

    pub fn member(&self) -> &Member {
        &self.archive.members[self.index]
    }
}

pub fn open(input: &Input, options: &OpenOptions, ctx: &Ctx) -> Result<Reader> {
    let lenient = options.lenient;
    let mut damaged = false;
    let prefix = match Prefix::read(&input.source) {
        Err(e) if lenient && scan::is_damage(&e) => {
            damaged = true;
            Prefix::default()
        }
        result => result?,
    };
    let volumes = volumes::join(input, &prefix, lenient)?;
    let contents = scan::scan(&volumes, &prefix, lenient, ctx)?;
    let names = Names::new(&contents, options);

    let mut entries: Vec<Entry> = Vec::with_capacity(contents.files.len());
    let mut members = Vec::with_capacity(contents.files.len());
    let mut offset = 0u64;
    let has_parents = |file: &FileRecord| file.name.as_ref().is_some_and(|n| n.parent.is_some());
    let mut ids = contents.files.iter().any(has_parents).then(HashMap::new);
    let zone = TimeZone::system();
    for file in contents.files {
        let index = entries.len();
        let parent = file.name.as_ref().and_then(|n| n.parent);
        let parent = parent.zip(ids.as_ref()).and_then(|(id, ids)| ids.get(&id));
        let folder = parent.and_then(|&i: &usize| entries.get(i));
        let (path, raw_path) = names.path(&file, index, folder)?;
        if let (Some(ids), Some(id)) = (&mut ids, file.id) {
            ids.insert(id, index);
        }

        let blocks = &contents.blocks[file.blocks.clone()];
        let sum = |size: fn(&Block) -> u32| blocks.iter().map(|b| u64::from(size(b))).sum();
        let size = file.size.or((!prefix.solid).then(|| sum(|b| b.size)));
        let has_data = !blocks.is_empty() || (prefix.solid && size != Some(0));
        let encrypted = file.encryption.is_some() && has_data;
        let shown = if prefix.solid {
            &contents.blocks[..]
        } else {
            blocks
        };
        let cipher = file.encryption.as_ref().filter(|_| encrypted);
        entries.push(Entry {
            index,
            meta: metadata(
                &file,
                has_data,
                names.comment(file.comment.as_deref()),
                &zone,
            ),
            path: path.trim_end_matches('/').to_owned(),
            size,
            packed_size: (!prefix.solid).then(|| sum(|b| b.packed)),
            crc32: (!prefix.solid).then(|| checksum(blocks)),
            method: has_data.then(|| method(shown, cipher)),
            encrypted,
            raw_path,
        });
        members.push(Member {
            blocks: file.blocks,
            offset,
            windows: file.windows,
            posix: file.posix,
            encryption: file.encryption.map(Box::new),
        });
        offset = offset.saturating_add(size.unwrap_or(0));
    }

    let info = ArchiveInfo {
        comment: names.comment(contents.comment.as_deref()),
        solid: prefix.solid,
        encrypted: entries.iter().any(|e| e.encrypted),
        name_encoding: names.encoding(),
        volumes: volumes.paths,
        damaged: damaged || volumes.damaged || contents.damaged,
        trailing_data: contents.trailing_data,
        ..ArchiveInfo::default()
    };
    Ok(Reader(Arc::new(Archive {
        source: volumes.source,
        info,
        entries,
        members,
        blocks: contents.blocks,
        unlocker: Unlocker::new(Arc::clone(&options.passwords), input.path.clone()),
        incomplete: !volumes.gaps.is_empty(),
    })))
}

/// Turns names and comments into text.
struct Names {
    /// For names in an unknown code page.
    guess: NameDecoder,
    encoding: NameEncoding,
    /// The code page of the first name that is not Unicode.
    first: Option<CodePage>,
}

fn is_unicode(name: &Name) -> bool {
    name.flags & TEXT_LEGACY == 0 && str::from_utf8(&name.text).is_ok()
}

fn known_code_page(name: &Name) -> Option<CodePage> {
    let number = Some(name.code_page).filter(|&n| n != 0);
    number.and_then(|n| CodePage::for_number(n.into()))
}

impl Names {
    fn new(contents: &scan::Contents, options: &OpenOptions) -> Self {
        let names = contents.files.iter().filter_map(|f| f.name.as_ref());
        let legacy = names.filter(|n| !is_unicode(n));
        let unknown = legacy.clone().filter(|n| known_code_page(n).is_none());
        let comments = contents.files.iter().map(|f| &f.comment);
        let comments = comments.chain([&contents.comment]).flatten();
        let comments = comments.filter(|c| str::from_utf8(c).is_err());
        let texts = unknown.map(|n| &n.text).chain(comments).map(Vec::as_slice);
        let mut names = Names {
            guess: NameDecoder::new(texts, options.encoding, options.locale.as_deref()),
            encoding: options.encoding,
            first: None,
        };
        names.first = legacy.clone().next().map(|n| names.code_page(n));
        names
    }

    fn code_page(&self, name: &Name) -> CodePage {
        match self.encoding {
            NameEncoding::Fixed(page) => page,
            NameEncoding::Auto => known_code_page(name).unwrap_or(self.guess.code_page()),
        }
    }

    fn encoding(&self) -> Option<String> {
        self.first.map(CodePage::label)
    }

    fn comment(&self, text: Option<&[u8]>) -> Option<String> {
        text.map(|text| match str::from_utf8(text) {
            Ok(text) => text.to_owned(),
            Err(_) => self.guess.decode(text),
        })
    }

    /// The path of an entry, and its name as stored if that is not Unicode.
    fn path(
        &self,
        file: &FileRecord,
        index: usize,
        folder: Option<&Entry>,
    ) -> Result<(String, Option<Vec<u8>>)> {
        let invented = || format!("file_{}", file.id.map_or(index, |id| id as usize));
        // Nobody knows how to decrypt names, and no archive is known to need it.
        let name = file.name.as_ref();
        let Some(name) = name.filter(|n| n.flags & TEXT_ENCRYPTED == 0) else {
            return Ok((invented(), None));
        };
        let (text, raw) = match str::from_utf8(&name.text) {
            Ok(text) if name.flags & TEXT_LEGACY == 0 => (text.to_owned(), None),
            _ => {
                let page = self.code_page(name);
                let text = if page == self.guess.code_page() {
                    self.guess.decode(&name.text)
                } else {
                    page.decode(&name.text)
                };
                (text, Some(name.text.clone()))
            }
        };
        // Only programs of other authors write backslashes.
        let mut path = text.replace('\\', "/");
        if path.trim_end_matches('/').is_empty() {
            path = invented();
        }
        if let Some(folder) = folder {
            path = format!("{}/{path}", folder.path);
        }
        if path.len() > PATH_MAX {
            return Err(Error::corrupt("the path of an entry is too long"));
        }
        Ok((path, raw))
    }
}

fn metadata(
    file: &FileRecord,
    has_data: bool,
    comment: Option<String>,
    zone: &TimeZone,
) -> Metadata {
    let attributes = file.windows.map(|w| w.attributes);
    let mode = file.posix.map_or(0, |p| p.mode);
    // Files made by macegg say it like Windows does, and with a separator.
    let separator = |n: &Name| n.text.last().is_some_and(|b| matches!(b, b'/' | b'\\'));
    let directory = attributes.is_some_and(|a| a & (attribute::DIRECTORY | 0x10) != 0)
        || file.name.as_ref().is_some_and(separator)
        || mode & TYPE_MASK == TYPE_DIRECTORY;
    let kind = match mode & TYPE_MASK {
        _ if has_data => EntryKind::File,
        _ if directory => EntryKind::Directory,
        0 | TYPE_FILE => EntryKind::File,
        _ => EntryKind::Special,
    };
    let windows_time = file.windows.and_then(|w| from_windows(w.time, zone));
    let unix_time = file.posix.and_then(|p| from_unix(p.time, zone));
    Metadata {
        kind,
        modified: windows_time.or(unix_time),
        unix_mode: file.posix.map(|p| p.mode & 0o7777),
        uid: file.posix.map(|p| p.uid),
        gid: file.posix.map(|p| p.gid),
        dos_attributes: attributes.map(attribute::to_windows),
        comment,
        ..Metadata::default()
    }
}

/// ALZip stores what the clock on the wall shows, in whole seconds. A fraction of
/// a second shows that another program wrote the time, and these use UTC.
pub fn from_windows(ticks: u64, zone: &TimeZone) -> Option<Timestamp> {
    let time = time::from_filetime(ticks)?;
    if !ticks.is_multiple_of(10_000_000) {
        return Some(time);
    }
    from_local(time, zone)
}

/// ALZip for Android also stores what the clock on the wall shows.
pub fn from_unix(seconds: u64, zone: &TimeZone) -> Option<Timestamp> {
    from_local(time::from_unix(i64::try_from(seconds).ok()?)?, zone)
}

/// `time` has been read as if it were UTC.
fn from_local(time: Timestamp, zone: &TimeZone) -> Option<Timestamp> {
    let shown = TimeZone::UTC.to_datetime(time);
    zone.to_ambiguous_timestamp(shown).compatible().ok()
}

/// For people, like `Deflate AES-256`.
fn method(blocks: &[Block], encryption: Option<&Encryption>) -> String {
    let mut parts: Vec<String> = Vec::new();
    for block in blocks {
        let name = match Method::from_id(block.method) {
            Some(method) => method.name().to_owned(),
            None => format!("Unknown ({})", block.method),
        };
        if !parts.contains(&name) {
            parts.push(name);
        }
    }
    parts.extend(encryption.map(|e| match Cipher::from_id(e.id) {
        Some(cipher) => cipher.name().to_owned(),
        None => format!("unknown encryption ({})", e.id),
    }));
    parts.join(" ")
}

/// CRC-32 of the content of all blocks together.
pub fn checksum(blocks: &[Block]) -> u32 {
    let mut sum = crc32fast::Hasher::new();
    for block in blocks {
        sum.combine(&crc32fast::Hasher::new_with_initial_len(
            block.crc,
            block.size.into(),
        ));
    }
    sum.finalize()
}

impl Archive {
    pub fn is_solid(&self) -> bool {
        self.info.solid
    }

    pub fn entry(&self, index: usize) -> &Entry {
        &self.entries[index]
    }

    /// The blocks of a solid archive, if these are all files that have content.
    pub fn blocks_of_all(&self, mut indices: impl Iterator<Item = usize>) -> Option<&[Block]> {
        let with_content = self.entries.iter().filter(|e| e.size != Some(0));
        let complete = with_content
            .map(|e| e.index)
            .all(|wanted| indices.any(|index| index == wanted));
        complete.then_some(&self.blocks)
    }

    /// Empty if the archive is solid.
    pub fn blocks_of(&self, index: usize) -> &[Block] {
        &self.blocks[self.members[index].blocks.clone()]
    }

    /// The content of an entry, unless the archive is solid.
    pub fn content<'a>(&'a self, index: usize, ctx: &'a Ctx) -> Result<Box<dyn Read + 'a>> {
        let (entry, member) = (&self.entries[index], &self.members[index]);
        let blocks = self.blocks_of(index);
        let encryption = member.encryption.as_deref().filter(|_| !blocks.is_empty());
        let content: Box<dyn Read> = match encryption {
            None => {
                let packed = PackedData::new(&self.source, blocks, 0, ctx);
                Box::new(Content::new(blocks, Box::new(packed), ctx.limits()))
            }
            Some(encryption) => self.decrypted(&entry.path, encryption, blocks, ctx)?,
        };
        Ok(Box::new(Explained {
            data: VerifyingReader::new(content, entry.size, None),
            incomplete: self.incomplete,
            doubtful: encryption.is_some_and(|e| e.id == Cipher::ZipCrypto as u8),
        }))
    }

    fn decrypted<'a>(
        &'a self,
        path: &str,
        encryption: &Encryption,
        blocks: &'a [Block],
        ctx: &'a Ctx,
    ) -> Result<Box<dyn Read + 'a>> {
        let clear = has_clear_header(&self.source, blocks)?;
        let skip = if clear { LzmaHeader::LEN } else { 0 };
        let left_out = |block: &Block| u64::from(block.packed).saturating_sub(skip as u64);
        let len = blocks.iter().map(left_out).sum();
        let open = |key| {
            let packed = PackedData::new(&self.source, blocks, skip, ctx);
            let content = Content::new(blocks, decrypt(key, len, packed), ctx.limits());
            if clear {
                content.with_headers(&self.source)
            } else {
                content
            }
        };
        let key = self.unlocker.unlock(path, encryption, &|key| {
            let mut start = open(key).take(64 << 10);
            io::copy(&mut start, &mut io::sink()).is_ok()
        })?;
        Ok(Box::new(open(key)))
    }

    /// Read entries of a solid archive.
    pub fn read_solid(
        &self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()> {
        let selected: Vec<&Entry> = self
            .entries
            .iter()
            .filter(|e| selection.contains(e.index))
            .collect();
        let mut data = SolidData::new(self, ctx);
        for (number, entry) in selected.iter().enumerate() {
            ctx.check_cancelled()?;
            let start = self.members[entry.index].offset;
            let end = start.saturating_add(entry.size.unwrap_or(0));
            let mut later = selected[number + 1..].iter();
            let next = later.find(|e| e.size != Some(0));
            let reader = SolidEntry {
                data: &mut data,
                position: start,
                end,
                next: next.map(|e| self.members[e.index].offset),
            };
            if deliver(sink, entry, Ok(Box::new(reader)))? == Flow::Stop {
                break;
            }
        }
        Ok(())
    }
}

/// ESTsoft's own library expects that the header of LZMA data is not encrypted.
/// ALZip encrypts it, but archives made by users of the library may exist.
fn has_clear_header(source: &SharedSource, blocks: &[Block]) -> Result<bool> {
    let Some(block) = blocks.first() else {
        return Ok(false);
    };
    let start = source.read_up_to_at(block.offset, LzmaHeader::START.len())?;
    Ok(block.method == Method::Lzma as u8 && start == LzmaHeader::START)
}

/// Adds to errors what the archive as a whole tells about their reason.
struct Explained<R> {
    data: R,
    /// Volumes are missing.
    incomplete: bool,
    /// ZipCrypto can hardly tell a wrong password from damaged data.
    doubtful: bool,
}

impl<R: Read> Read for Explained<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.data.read(buf).map_err(|e| {
            let error = Error::from(e);
            let error = match error.code() {
                ErrorCode::Truncated if self.incomplete => Error::new(
                    ErrorCode::MissingVolume,
                    "a volume with data of this entry is missing",
                ),
                code
                @ (ErrorCode::Corrupt | ErrorCode::Truncated | ErrorCode::ChecksumMismatch)
                    if self.doubtful =>
                {
                    Error::new(
                        code,
                        format!("{}, or the password is wrong", error.message()),
                    )
                }
                _ => error,
            };
            error.into()
        })
    }
}

/// The content of all files of a solid archive, one after the other. It is
/// usually packed as a single block, but may have several.
struct SolidData<'a> {
    archive: &'a Archive,
    ctx: &'a Ctx,
    /// Where the unpacked data of each block ends.
    ends: Vec<u64>,
    content: Option<Content<'a>>,
    position: u64,
    /// Why the rest of the current block cannot be read.
    failure: Option<Error>,
}

impl<'a> SolidData<'a> {
    fn new(archive: &'a Archive, ctx: &'a Ctx) -> Self {
        let mut end = 0;
        let ends = archive.blocks.iter().map(|block| {
            end += u64::from(block.size);
            end
        });
        SolidData {
            archive,
            ctx,
            ends: ends.collect(),
            content: None,
            position: 0,
            failure: None,
        }
    }

    /// Number of the block that contains the byte at `position`.
    fn block_at(&self, position: u64) -> usize {
        self.ends.partition_point(|&end| end <= position)
    }

    /// Go forward to `position`.
    fn seek(&mut self, position: u64) -> io::Result<()> {
        let block = self.block_at(position);
        if self.content.is_none() || block > self.block_at(self.position) {
            // Blocks do not depend on each other.
            let blocks = self.archive.blocks.get(block..).unwrap_or_default();
            let packed = PackedData::new(&self.archive.source, blocks, 0, self.ctx);
            let content = Content::new(blocks, Box::new(packed), self.ctx.limits());
            self.content = Some(content);
            self.position = block.checked_sub(1).map_or(0, |before| self.ends[before]);
            self.failure = None;
        }
        let mut buf = vec![0; 64 << 10];
        while self.position < position {
            let distance = usize::try_from(position - self.position).unwrap_or(usize::MAX);
            let limit = distance.min(buf.len());
            if self.read(&mut buf[..limit])? == 0 {
                return Err(Error::truncated("the archive lacks the data of this entry").into());
            }
        }
        Ok(())
    }

    fn run<T>(
        &mut self,
        action: impl FnOnce(&mut Content<'a>) -> io::Result<T>,
    ) -> io::Result<Option<T>> {
        if let Some(failure) = &self.failure {
            return Err(failure.clone().into());
        }
        let Some(content) = &mut self.content else {
            return Ok(None);
        };
        action(content).map(Some).map_err(|e| {
            let error = Error::from(e);
            self.failure = Some(error.clone());
            error.into()
        })
    }
}

impl Read for SolidData<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.run(|content| content.read(buf))?.unwrap_or(0);
        self.position += n as u64;
        Ok(n)
    }
}

/// An entry of a solid archive.
struct SolidEntry<'a, 'b> {
    data: &'b mut SolidData<'a>,
    position: u64,
    end: u64,
    /// Where the next entry that will be read begins.
    next: Option<u64>,
}

impl Read for SolidEntry<'_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.position == self.end || buf.is_empty() {
            return Ok(0);
        }
        self.data.seek(self.position)?;
        let distance = usize::try_from(self.end - self.position).unwrap_or(usize::MAX);
        let limit = distance.min(buf.len());
        let n = self.data.read(&mut buf[..limit])?;
        if n == 0 {
            return Err(Error::truncated("the archive lacks the data of this entry").into());
        }
        self.position += n as u64;
        // There is one checksum for the whole block, so it takes the rest of it to
        // find out whether this entry is intact.
        if self.position == self.end {
            let block = self.data.block_at(self.end - 1);
            if self
                .next
                .is_none_or(|next| self.data.block_at(next) > block)
            {
                self.data.run(Content::finish_block)?;
            }
        }
        Ok(n)
    }
}

impl ArchiveReader for Reader {
    fn info(&self) -> &ArchiveInfo {
        &self.0.info
    }

    fn entries(&self) -> &[Entry] {
        &self.0.entries
    }

    fn read_entries(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()> {
        if self.0.info.solid {
            return self.0.read_solid(selection, ctx, sink);
        }
        for entry in &self.0.entries {
            if !selection.contains(entry.index) {
                continue;
            }
            ctx.check_cancelled()?;
            let content = self.0.content(entry.index, ctx);
            if deliver(sink, entry, content)? == Flow::Stop {
                break;
            }
        }
        Ok(())
    }

    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        Some(Box::new(Reader(Arc::clone(&self.0))))
    }

    fn block(&self, index: usize) -> usize {
        if self.0.info.solid { 0 } else { index }
    }

    fn read_raw(
        &mut self,
        keep: &Selection,
        ctx: &Ctx,
        sink: &mut dyn FnMut(&Entry, RawEntry) -> Result<()>,
    ) -> Result<Selection> {
        // This includes solid archives, although not every selection of their files
        // can be taken over without packing it again. The writer finds that out.
        for entry in self.0.entries.iter().filter(|e| keep.contains(e.index)) {
            ctx.check_cancelled()?;
            let raw = RawFile {
                archive: Arc::clone(&self.0),
                index: entry.index,
            };
            let raw = RawEntry {
                format: "egg",
                size: entry.size,
                payload: Box::new(raw),
            };
            sink(entry, raw)?;
        }
        Ok(Selection::Indices(BTreeSet::new()))
    }
}
