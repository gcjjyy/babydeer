//! Opening archives and reading what is in them.

use std::{
    collections::BTreeSet,
    io::{self, Read},
    ops::Range,
    path::Path,
    sync::Arc,
};

use babydeer_codecs::lzma2::Effort;
use babydeer_core::{
    Ctx, Error, ErrorCode, Password, Result,
    entry::{ArchiveInfo, Entry, EntryKind, Metadata},
    format::{Input, OpenOptions},
    reader::{ArchiveReader, Decoded, EntrySink, Flow, Selection, VerifyingReader, deliver},
    source::{SharedSource, SourceExt, has_data_from},
    time,
    writer::RawEntry,
};

use crate::{
    crypto::read_full,
    decode::{self, Place, Request, Secret, Stage},
    header::{
        FileData, FileKind, FileRecord, Folder, Header, Parser, START_LEN, Start, StartState,
        Streams, Top,
    },
    links::{self, Attributes},
    methods,
    raw::{RawFolder, RawMember},
    vault::Vault,
};

/// More than this is not a table of contents.
const MAX_HEADER: u64 = 1 << 30;
/// No table of contents gets this much smaller by packing it.
const MAX_HEADER_RATIO: u64 = 2000;
/// The part at the end of a damaged archive where the table of contents is looked for.
const SEARCHED: u64 = 16 << 20;
/// For unpacking a single block on several threads.
const PARALLEL_MEMORY: u64 = if cfg!(target_pointer_width = "64") {
    1 << 30
} else {
    256 << 20
};
/// Unpacked for finding the targets of links when an archive is opened. Those further
/// back look like files until they are read.
const LINK_EFFORT: u64 = 4 << 20;

/// Everything about an opened archive. It never changes, so that any number of
/// threads can use it.
struct Archive {
    /// Begins with the signature.
    source: SharedSource,
    vault: Vault,
    streams: Streams,
    info: ArchiveInfo,
    entries: Vec<Entry>,
    /// What the archive says about each entry beyond that.
    details: Vec<Detail>,
    /// The entry to which each of [`Streams::files`] belongs.
    owners: Vec<usize>,
}

struct Detail {
    /// Number in [`Streams::files`].
    data: Option<usize>,
    attributes: Option<u32>,
    /// The data is the target of a link, as far as the attributes tell.
    is_link: bool,
    is_folder: bool,
    anti: bool,
}

pub struct SevenZReader {
    archive: Arc<Archive>,
    scratch: Vec<u8>,
}

pub fn open(input: Input, options: &OpenOptions, ctx: &Ctx) -> Result<SevenZReader> {
    let vault = Vault::new(Arc::clone(&options.passwords), input.path.clone());
    let mut opened = Opened {
        source: Arc::clone(&input.source),
        vault,
        lenient: options.lenient,
        names_encrypted: false,
        damaged: false,
        trailing_data: false,
    };
    let header = opened.find_header(&input, ctx)?;
    let archive = opened.finish(header, &input, ctx)?;
    Ok(SevenZReader {
        archive: Arc::new(archive),
        scratch: Vec::new(),
    })
}

/// An archive whose table of contents is being read.
pub struct Opened {
    source: SharedSource,
    vault: Vault,
    /// Make the best of a damaged archive.
    lenient: bool,
    names_encrypted: bool,
    damaged: bool,
    trailing_data: bool,
}

/// The error for an archive that is shorter than it says.
fn cut_off(path: Option<&Path>) -> Error {
    let number = path.and_then(Path::extension).and_then(|e| e.to_str());
    if number.is_some_and(|e| e.len() > 1 && e.bytes().all(|b| b.is_ascii_digit())) {
        return Error::new(
            ErrorCode::MissingVolume,
            "the last volumes of the archive are missing",
        );
    }
    Error::truncated("the end of the archive is missing")
}

impl Opened {
    fn find_header(&mut self, input: &Input, ctx: &Ctx) -> Result<Header> {
        let mut first = [0; START_LEN];
        self.source.read_exact_at(0, &mut first)?;
        let problem = match Start::parse(&first)? {
            StartState::Good(start) => return self.header_at(start, input, ctx),
            StartState::Damaged => Error::corrupt("the beginning of the archive is damaged"),
            StartState::Unfinished => Error::truncated("the archive was never finished"),
        };
        if !self.lenient {
            return Err(problem);
        }
        self.damaged = true;
        self.search_header(ctx)?.ok_or(problem)
    }

    fn header_at(&mut self, start: Start, input: &Input, ctx: &Ctx) -> Result<Header> {
        let position = start.offset.saturating_add(START_LEN as u64);
        let end = position.saturating_add(start.size);
        self.trailing_data = has_data_from(&self.source, end)?;
        if start.size == 0 {
            return Ok(Header::default());
        }
        if end > self.source.size() {
            return Err(cut_off(input.path.as_deref()));
        }
        let data = self.read_header_at(position, start.size)?;
        self.check_header(&data, Some(start.crc))?;
        self.parse_header(data, ctx)
    }

    /// Even a damaged table of contents may be good enough to find most files.
    fn check_header(&mut self, data: &[u8], crc: Option<u32>) -> Result<()> {
        if crc.is_none_or(|crc| crc == crc32fast::hash(data)) {
            return Ok(());
        }
        if !self.lenient {
            return Err(Error::corrupt("the table of contents is damaged"));
        }
        self.damaged = true;
        Ok(())
    }

    /// Look for the table of contents without knowing its place. It is the last thing
    /// in the file, and begins where the packed data that it describes ends.
    fn search_header(&mut self, ctx: &Ctx) -> Result<Option<Header>> {
        let first = self
            .source
            .size()
            .saturating_sub(SEARCHED)
            .max(START_LEN as u64);
        let len = self.source.size().saturating_sub(first);
        let tail = self.source.read_vec_at(first, len as usize)?;
        let mut effort = 4 * tail.len();
        for (at, _) in tail.iter().enumerate().rev() {
            if at % 4096 == 0 {
                ctx.check_cancelled()?;
            }
            if !Top::may_start(&tail[at..]) {
                continue;
            }
            let mut parser = Parser::new(&tail[at..]);
            let top = Top::parse(&mut parser, ctx.limits());
            let end = first + at as u64 - START_LEN as u64;
            if top.is_ok_and(|top| top.packed_end() == end) {
                match self.parse_header(tail[at..].to_vec(), ctx) {
                    Ok(header) => return Ok(Some(header)),
                    Err(e) if e.code() == ErrorCode::Corrupt => {}
                    Err(e) => return Err(e),
                }
            }
            // Made-up data must not keep us busy for hours.
            effort = effort.saturating_sub(tail.len() - at - parser.left());
            if effort == 0 {
                break;
            }
        }
        Ok(None)
    }

    fn read_header_at(&self, position: u64, size: u64) -> Result<Vec<u8>> {
        if size > MAX_HEADER {
            return Err(Error::limit("the table of contents is too large"));
        }
        self.source.read_vec_at(position, size as usize)
    }

    /// Unpack the header as often as necessary, usually once.
    fn parse_header(&mut self, mut data: Vec<u8>, ctx: &Ctx) -> Result<Header> {
        for _ in 0..4 {
            match Top::parse(&mut Parser::new(&data), ctx.limits())? {
                Top::Header(header) => return Ok(header),
                Top::Packed(streams) => match streams.folders.first() {
                    Some(folder) => data = self.unpack_header(&streams, folder, ctx)?,
                    None => return Ok(Header::default()),
                },
            }
        }
        Err(Error::corrupt("the table of contents is packed too often"))
    }

    fn unpack_header(&mut self, streams: &Streams, folder: &Folder, ctx: &Ctx) -> Result<Vec<u8>> {
        let size = streams.folder_size(folder);
        let (_, packed) = streams.packed_range(folder);
        if size > MAX_HEADER || size > (packed + 1024).saturating_mul(MAX_HEADER_RATIO) {
            return Err(Error::limit("the table of contents is too large"));
        }
        ctx.limits()
            .check_decoder_memory(decode::memory(streams, folder)?)?;
        let place = Place {
            source: &self.source,
            streams,
            folder,
        };
        let read = |secret: Option<Secret<'_>>| {
            let data = decode::open(place, Request::plain(secret), ctx)?;
            // Without a password the checksum says nothing about it.
            let crc = folder.crc.filter(|_| secret.is_some());
            let mut data = VerifyingReader::new(data, Some(size), crc);
            let mut out = Vec::new();
            loop {
                ctx.check_cancelled()?;
                let before = out.len();
                out.resize((before + (256 << 10)).min(size as usize + 1), 0);
                let len = read_full(&mut data, &mut out[before..])?;
                out.truncate(before + len);
                if len == 0 {
                    return Ok(out);
                }
            }
        };
        if !folder.is_encrypted() {
            let data = read(None)?;
            self.check_header(&data, folder.crc)?;
            return Ok(data);
        }
        self.names_encrypted = true;
        self.vault.unlock_header(place, ctx, read)
    }

    fn finish(self, header: Header, input: &Input, ctx: &Ctx) -> Result<Archive> {
        let Header { streams, files } = header;
        let mut owners = vec![0; streams.files.len()];
        for (index, file) in files.iter().enumerate() {
            if let FileKind::Data(number) = file.kind {
                owners[number] = index;
            }
        }
        let mut entries = Vec::with_capacity(files.len());
        let mut details = Vec::with_capacity(files.len());
        let labels = folder_labels(&streams);
        // Backslashes separate folders in archives of some programs for Windows.
        // Elsewhere they are ordinary characters.
        let backslashes = files.iter().any(|f| f.name.contains('\\'))
            && !files.iter().any(|f| {
                f.name.contains('/')
                    || f.attributes
                        .is_some_and(|a| Attributes::new(a).mode.is_some())
            });
        for (index, mut file) in files.into_iter().enumerate() {
            if index % 4096 == 0 {
                ctx.check_cancelled()?;
            }
            if backslashes {
                file.name = file.name.replace('\\', "/");
            }
            let data = match file.kind {
                FileKind::Data(number) => Some(number),
                _ => None,
            };
            let size = data.map_or(0, |number| streams.files[number].size);
            let has_mark = file.attributes.map(Attributes::new);
            details.push(Detail {
                data,
                attributes: file.attributes,
                is_link: (1..=links::MAX_TARGET).contains(&size)
                    && has_mark.is_some_and(Attributes::is_link),
                is_folder: file.kind == FileKind::Folder,
                anti: file.anti,
            });
            entries.push(make_entry(index, file, &streams, &labels, input));
        }
        let mut archive = Archive {
            info: ArchiveInfo {
                format: "7z".into(),
                solid: streams.folders.iter().any(|f| f.files.len() > 1),
                encrypted: self.names_encrypted || streams.folders.iter().any(Folder::is_encrypted),
                names_encrypted: self.names_encrypted,
                damaged: self.damaged,
                trailing_data: self.trailing_data,
                ..ArchiveInfo::default()
            },
            source: self.source,
            vault: self.vault,
            streams,
            entries,
            details,
            owners,
        };
        archive.find_link_targets(ctx)?;
        Ok(archive)
    }
}

/// What all entries of a folder have in common.
struct FolderLabel {
    method: String,
    encrypted: bool,
    /// Only makes sense if there is one entry.
    packed: Option<u64>,
}

fn folder_labels(streams: &Streams) -> Vec<FolderLabel> {
    let label = |folder: &Folder| FolderLabel {
        method: methods::describe(&folder.shape),
        encrypted: folder.is_encrypted(),
        packed: (folder.files.len() == 1).then(|| streams.packed_range(folder).1),
    };
    streams.folders.iter().map(label).collect()
}

fn make_entry(
    index: usize,
    file: FileRecord,
    streams: &Streams,
    labels: &[FolderLabel],
    input: &Input,
) -> Entry {
    let attributes = file.attributes.map(Attributes::new);
    let data = match file.kind {
        FileKind::Data(number) => Some(&streams.files[number]),
        _ => None,
    };
    let kind = match file.kind {
        // There is nothing but the news that it was deleted.
        _ if file.anti => EntryKind::Special,
        FileKind::Folder => EntryKind::Directory,
        // What was read from a pipe is a file like any other.
        _ if data.is_none() && attributes.is_some_and(Attributes::is_special) => EntryKind::Special,
        _ => EntryKind::File,
    };
    let label = data.map(|data| &labels[data.folder]);
    let mut path = file.name;
    if path.is_empty() {
        // Data from a pipe has no name.
        path = unnamed(&input.name);
    }
    path.truncate(path.trim_end_matches('/').len());
    Entry {
        index,
        path,
        meta: Metadata {
            kind,
            modified: file.modified.and_then(time::from_filetime),
            accessed: file.accessed.and_then(time::from_filetime),
            created: file.created.and_then(time::from_filetime),
            unix_mode: attributes.and_then(|a| a.mode).map(|mode| mode & 0o7777),
            dos_attributes: attributes.map(|a| a.dos),
            ..Metadata::default()
        },
        size: Some(data.map_or(0, |data| data.size)),
        packed_size: label.map_or(Some(0), |label| label.packed),
        crc32: data.and_then(|data| data.crc),
        method: label.map(|label| label.method.clone()),
        encrypted: label.is_some_and(|label| label.encrypted),
        raw_path: None,
    }
}

/// `backup.7z` or `backup.7z.001` → `backup`
fn unnamed(archive: &str) -> String {
    let name = archive.rsplit(['/', '\\']).next().unwrap_or(archive);
    let stem = match name.rsplit_once('.') {
        Some((stem, number)) if number.bytes().all(|b| b.is_ascii_digit()) => stem,
        _ => name,
    };
    let stem = stem.rsplit_once('.').map_or(stem, |(stem, _)| stem);
    if stem.is_empty() { "data" } else { stem }.to_owned()
}

impl Folder {
    pub fn is_encrypted(&self) -> bool {
        self.shape.coders.iter().any(|c| c.method == methods::AES)
    }
}

impl Archive {
    /// The targets of links are data like any other. Look them up where that is
    /// cheap.
    fn find_link_targets(&mut self, ctx: &Ctx) -> Result<()> {
        let mut found = Vec::new();
        let mut effort = LINK_EFFORT;
        let mut folder: Option<OpenFolder<'_>> = None;
        for (entry, detail) in self.entries.iter().zip(&self.details) {
            let Some(data) = detail.data.filter(|_| detail.is_link) else {
                continue;
            };
            let data = &self.streams.files[data];
            let same = folder.as_ref().filter(|open| open.index == data.folder);
            let cost =
                (data.offset + data.size).saturating_sub(same.map_or(0, |open| open.position));
            // Nobody is asked for a password just to see where links lead.
            if cost > effort || entry.encrypted && !self.info.names_encrypted {
                continue;
            }
            effort -= cost;
            if same.is_none() {
                drop(folder.take());
            }
            let folder = folder.get_or_insert_with(|| {
                self.open_folder(data.folder, entry, data.offset..u64::MAX, 1, ctx)
            });
            let mut scratch = Vec::new();
            match self.link(folder, data, entry, &mut scratch, ctx) {
                Ok((entry, _)) => found.push(entry),
                Err(e) if e.is_cancelled() => return Err(e),
                // Reported when the entry is extracted.
                Err(_) => {}
            }
        }
        drop(folder);
        for entry in found {
            let index = entry.index;
            self.entries[index] = entry;
        }
        Ok(())
    }

    /// Read an entry that is marked as a link. The result is what it turns out to be,
    /// and its content, which links do not have.
    fn link(
        &self,
        folder: &mut OpenFolder<'_>,
        data: &FileData,
        entry: &Entry,
        scratch: &mut Vec<u8>,
        ctx: &Ctx,
    ) -> Result<(Entry, Vec<u8>)> {
        let mut content = Vec::new();
        folder.file(data, scratch, ctx)?.read_to_end(&mut content)?;
        let attributes = self.details[entry.index].attributes.unwrap_or(0);
        let mut entry = entry.clone();
        if let Some(target) = links::target(&content, Attributes::new(attributes)) {
            entry.meta.kind = EntryKind::Symlink { target };
            content.clear();
        }
        Ok((entry, content))
    }

    /// Start unpacking a folder, of which only the part `wanted` is needed. Problems
    /// are kept for the entries in it.
    fn open_folder(
        &self,
        index: usize,
        entry: &Entry,
        wanted: Range<u64>,
        threads: usize,
        ctx: &Ctx,
    ) -> OpenFolder<'_> {
        let folder = &self.streams.folders[index];
        let mut open = OpenFolder {
            index,
            state: Err(Error::internal("the block was not opened")),
            position: 0,
            doubt: None,
            vault: &self.vault,
        };
        let place = Place {
            source: &self.source,
            streams: &self.streams,
            folder,
        };
        open.state = (|| {
            let memory = decode::memory(&self.streams, folder)?;
            ctx.limits().check_decoder_memory(memory)?;
            let access = self.vault.unlock(place, &entry.path, ctx)?;
            let access = access.as_ref();
            open.doubt = access.filter(|a| a.doubtful).map(|a| a.password.clone());
            let limit = ctx.limits().max_decoder_memory.unwrap_or(u64::MAX);
            let request = Request {
                secret: access.map(|a| self.vault.secret(&a.password, ctx)),
                wanted,
                effort: Effort {
                    threads,
                    memory: PARALLEL_MEMORY.min(limit - memory),
                },
            };
            decode::open(place, request, ctx)
        })()
        // The error is for all entries of the folder.
        .map_err(|e: Error| Error::new(e.code(), e.message().to_owned()));
        open
    }

    /// Where the last selected file of a folder ends.
    fn last_wanted(&self, folder: usize, selection: &Selection) -> u64 {
        let files = self.streams.folders[folder].files.clone();
        files
            .rev()
            .find(|&file| selection.contains(self.owners[file]))
            .map_or(0, |file| {
                let data = &self.streams.files[file];
                data.offset.saturating_add(data.size)
            })
    }

    /// Data that is stored as it is can be read from anywhere.
    fn stored(&self, data: &FileData) -> Option<Stage> {
        let folder = &self.streams.folders[data.folder];
        let [coder] = &folder.shape.coders[..] else {
            return None;
        };
        let (start, len) = self.streams.packed_range(folder);
        if coder.method != methods::COPY || data.offset.checked_add(data.size)? > len {
            return None;
        }
        let start = start.saturating_add(START_LEN as u64);
        Some(Box::new(
            self.source.cursor_at(start + data.offset, data.size),
        ))
    }
}

/// A folder that is being unpacked.
struct OpenFolder<'a> {
    index: usize,
    /// What went wrong once concerns everything that follows as well.
    state: Result<Decoded<Stage>>,
    position: u64,
    /// The password, if it could not be verified.
    doubt: Option<Password>,
    vault: &'a Vault,
}

impl<'a> OpenFolder<'a> {
    /// At least one byte, or an error.
    fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        let stage = self.state.as_mut().map_err(|e| e.clone())?;
        let error = loop {
            match stage.read(buf) {
                Ok(0) => break Error::truncated("the packed data ends too early"),
                Ok(n) => {
                    self.position += n as u64;
                    return Ok(n);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => break e.into(),
            }
        };
        self.state = Err(error.clone());
        Err(error)
    }

    /// The content of a file, after passing over what comes before it.
    fn file(
        &mut self,
        data: &FileData,
        scratch: &mut Vec<u8>,
        ctx: &Ctx,
    ) -> Result<Doubtful<'_, VerifyingReader<Part<'_, 'a>>>> {
        scratch.resize(128 << 10, 0);
        while self.position < data.offset {
            ctx.check_cancelled()?;
            let left = usize::try_from(data.offset - self.position).unwrap_or(usize::MAX);
            let len = left.min(scratch.len());
            self.read(&mut scratch[..len])?;
        }
        if let Err(e) = &self.state {
            return Err(e.clone());
        }
        let doubt = self.doubt.take();
        let vault = self.vault;
        let part = Part {
            folder: self,
            left: data.size,
        };
        Ok(Doubtful {
            inner: VerifyingReader::new(part, Some(data.size), data.crc),
            password: doubt,
            vault,
        })
    }
}

/// The part of a folder that belongs to one file.
struct Part<'a, 'b> {
    folder: &'a mut OpenFolder<'b>,
    left: u64,
}

impl Read for Part<'_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let len = usize::try_from(self.left).map_or(buf.len(), |left| left.min(buf.len()));
        if len == 0 {
            return Ok(0);
        }
        let len = self.folder.read(&mut buf[..len])?;
        self.left -= len as u64;
        Ok(len)
    }
}

/// Data decrypted with a password that may be wrong, which shows in the checksum.
struct Doubtful<'a, R> {
    inner: R,
    password: Option<Password>,
    vault: &'a Vault,
}

impl<R: Read> Read for Doubtful<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let result = self.inner.read(buf);
        let Some(password) = &self.password else {
            return result;
        };
        match result {
            Ok(0) if !buf.is_empty() => self.vault.prove(password),
            Err(e) => {
                let error = Error::from(e);
                if error.code() == ErrorCode::ChecksumMismatch {
                    return Err(self.vault.reject(password).into());
                }
                return Err(error.into());
            }
            _ => {}
        }
        result
    }
}

impl ArchiveReader for SevenZReader {
    fn info(&self) -> &ArchiveInfo {
        &self.archive.info
    }

    fn entries(&self) -> &[Entry] {
        &self.archive.entries
    }

    fn read_entries(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()> {
        let archive = &*self.archive;
        let mut folder: Option<OpenFolder<'_>> = None;
        let mut entry = |index: usize| -> Result<Flow> {
            ctx.check_cancelled()?;
            let Some(entry) = archive.entries.get(index) else {
                return Ok(Flow::Stop);
            };
            let detail = &archive.details[index];
            let Some(number) = detail.data else {
                return deliver(sink, entry, Ok(Box::new(io::empty())));
            };
            let data = &archive.streams.files[number];
            if !detail.is_link
                && let Some(stored) = archive.stored(data)
            {
                let reader = VerifyingReader::new(stored, Some(data.size), data.crc);
                return deliver(sink, entry, Ok(Box::new(reader)));
            }
            if folder.as_ref().is_none_or(|open| open.index != data.folder) {
                // Its memory is needed for the next one.
                drop(folder.take());
                let wanted = data.offset..archive.last_wanted(data.folder, selection);
                let threads = ctx.threads();
                folder = Some(archive.open_folder(data.folder, entry, wanted, threads, ctx));
            }
            let Some(open) = &mut folder else {
                return Err(Error::internal("the block was not opened"));
            };
            if detail.is_link {
                return match archive.link(open, data, entry, &mut self.scratch, ctx) {
                    Ok((entry, content)) => deliver(sink, &entry, Ok(Box::new(&*content))),
                    Err(e) => deliver(sink, entry, Err(e)),
                };
            }
            let content = open.file(data, &mut self.scratch, ctx);
            deliver(sink, entry, content.map(|c| Box::new(c) as Box<dyn Read>))
        };
        match selection {
            Selection::All => {
                for index in 0..archive.entries.len() {
                    if entry(index)? == Flow::Stop {
                        break;
                    }
                }
            }
            Selection::Indices(wanted) => {
                for &index in wanted {
                    if entry(index)? == Flow::Stop {
                        break;
                    }
                }
            }
        }
        Ok(())
    }

    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        Some(Box::new(SevenZReader {
            archive: Arc::clone(&self.archive),
            scratch: Vec::new(),
        }))
    }

    fn block(&self, index: usize) -> usize {
        let archive = &self.archive;
        let data = archive.details.get(index).and_then(|detail| detail.data);
        match data {
            Some(number) => archive.streams.files[number].folder,
            // Everything else stands for itself.
            None => archive.streams.folders.len() + index,
        }
    }

    fn read_raw(
        &mut self,
        keep: &Selection,
        ctx: &Ctx,
        sink: &mut dyn FnMut(&Entry, RawEntry) -> Result<()>,
    ) -> Result<Selection> {
        let archive = &*self.archive;
        let mut rest = BTreeSet::new();
        let mut hand_over = |index: usize, folder: Option<Arc<RawFolder>>| {
            let detail = &archive.details[index];
            let data = detail.data.map(|number| &archive.streams.files[number]);
            let member = RawMember {
                folder,
                size: data.map_or(0, |data| data.size),
                crc: data.and_then(|data| data.crc),
                attributes: detail.attributes,
                is_folder: detail.is_folder,
                anti: detail.anti,
            };
            let raw = RawEntry {
                format: "7z",
                size: Some(member.size),
                payload: Box::new(member),
            };
            sink(&archive.entries[index], raw)
        };
        for folder in &archive.streams.folders {
            ctx.check_cancelled()?;
            let members = &archive.owners[folder.files.clone()];
            let kept = members.iter().filter(|&&index| keep.contains(index));
            let raw = if kept.clone().count() == members.len() {
                RawFolder::new(&archive.source, &archive.streams, folder)
            } else {
                None
            };
            match raw.map(Arc::new) {
                Some(raw) => {
                    for &index in members {
                        hand_over(index, Some(Arc::clone(&raw)))?;
                    }
                }
                None => rest.extend(kept),
            }
        }
        for (index, detail) in archive.details.iter().enumerate() {
            if detail.data.is_none() && keep.contains(index) {
                hand_over(index, None)?;
            }
        }
        Ok(Selection::Indices(rest))
    }
}
