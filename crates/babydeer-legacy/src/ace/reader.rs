//! Listing and unpacking.

use std::{
    io::{self, Read},
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

use babydeer_codecs::ace::{Decoder, Method, Window, unpack_comment};
use babydeer_core::{
    charset::NameDecoder,
    ctx::Ctx,
    entry::{ArchiveInfo, Entry, EntryKind, Metadata},
    error::{Error, Result},
    format::{Input, OpenOptions},
    password::Passwords,
    reader::{ArchiveReader, EntrySink, Flow, Selection, VerifyingReader, deliver},
    source::{FileSource, SharedSource, SourceExt},
};

use super::{
    crypt::{Cipher, DecryptReader},
    header::{self, Content, File, Main},
    not_an_archive, volumes,
};
use crate::{
    parts::{Parts, join, missing},
    peek::Peeker,
    sample::{self, Keys, is_readable},
    scan::Budget,
};

/// How far into a file the archive may start if there is something else in front of it.
const MAX_OFFSET: u64 = 1 << 20;

/// Memory for the comments of all files. A comment of 32 KiB can be packed to a few bytes,
/// so a small archive could fill the memory with them. People write a few lines.
const MAX_COMMENTS_LEN: usize = 16 << 20;

/// The packed data of a file.
#[derive(Debug, Clone, Default)]
struct Member {
    /// Where it is in the joined volumes.
    parts: Vec<Range<u64>>,
    size: u64,
    method: u8,
    crc: u32,
    encrypted: bool,
    /// The file began in a volume that is missing.
    lacks_start: bool,
    /// The file goes on in another volume, which is missing if this stays set.
    continues: bool,
    comment: Vec<u8>,
}

/// What is found while going through the volumes.
struct Listing<'a> {
    lenient: bool,
    ctx: &'a Ctx,
    members: Vec<(File, Member)>,
    /// Bytes behind the last header that are something else.
    trailing: u64,
    /// How much more the comments may take. The ones after that are left out.
    comment_room: usize,
    damaged: bool,
}

impl Listing<'_> {
    /// Go on if there is a problem but the user wants to rescue what is possible.
    fn tolerate(&mut self, problem: Error) -> Result<()> {
        if !self.lenient {
            return Err(problem);
        }
        self.damaged = true;
        Ok(())
    }

    /// Whether the last file goes on in the next volume.
    fn is_open(&self) -> bool {
        self.members.last().is_some_and(|(_, last)| last.continues)
    }

    /// Read all volumes, of which `file` is the first one. Returns their names.
    fn read_volumes(
        &mut self,
        mut file: Peeker,
        main: &Main,
        start: u64,
        path: Option<&Path>,
    ) -> Result<Vec<PathBuf>> {
        let mut paths: Vec<PathBuf> = path.map(Path::to_path_buf).into_iter().collect();
        if main.has_volumes() && main.volume > 0 {
            self.tolerate(missing(None))?;
        }
        let mut base = 0;
        let mut start = start;
        for number in u32::from(main.volume) + 1.. {
            self.read_volume(&mut file, base, start)?;
            if !main.has_volumes() {
                break;
            }
            let next = match path.map(|first| volumes::find(first, number)) {
                Some(Ok(next)) => next,
                // This may have been the last one. Nothing tells.
                _ if !self.is_open() => break,
                Some(Err(expected)) => {
                    self.tolerate(missing(Some(&expected)))?;
                    break;
                }
                None => {
                    self.tolerate(missing(None))?;
                    break;
                }
            };
            base += file.source().size();
            file = Peeker::new(FileSource::shared(&next)?);
            match header::read(&mut file, 0) {
                Ok(header) if matches!(&header.content, Content::Main(main) if u32::from(main.volume) == number) =>
                {
                    start = header.data + header.data_len;
                }
                _ if !self.is_open() => {
                    // Something that has nothing to do with this archive.
                    break;
                }
                _ => {
                    let problem = Error::corrupt("this is not the next volume of the archive");
                    self.tolerate(problem.with_path(&next))?;
                    start = 0;
                }
            }
            paths.push(next);
        }
        if self.is_open() {
            self.tolerate(Error::corrupt("the last file of the archive is incomplete"))?;
        }
        Ok(paths)
    }

    /// Read the headers of a volume from `start`. Its data is at `base` in the joined
    /// volumes.
    fn read_volume(&mut self, file: &mut Peeker, base: u64, start: u64) -> Result<()> {
        let size = file.source().size();
        let mut budget = Budget::new(size);
        let mut at = start;
        while at < size {
            self.ctx.check_cancelled()?;
            let mut is_damage = false;
            let problem = match header::read(file, at) {
                Ok(header) => {
                    let end = header.data.saturating_add(header.data_len);
                    if let Content::File(file) = header.content {
                        let start = base + header.data;
                        self.add(file, start..start.saturating_add(header.data_len))?;
                    }
                    if end <= size {
                        at = end;
                        continue;
                    }
                    at = header.data;
                    is_damage = true;
                    Error::truncated("the data of the last file is incomplete")
                }
                Err(e) => e,
            };
            let bytes = file.source().read_up_to_at(at, 4096)?;
            is_damage |= self.members.is_empty() || header::is_plausible(&bytes);
            if is_damage {
                self.tolerate(problem.clone())?;
            }
            let next = header::find_file(file, at..size, &mut budget, self.ctx)?;
            if let Some(next) = next {
                self.tolerate(problem)?;
                at = next;
                continue;
            }
            // Nothing belongs to the archive any more.
            if !is_damage && bytes.iter().any(|&byte| byte != 0) {
                self.trailing += size - at;
            }
            break;
        }
        Ok(())
    }

    fn add(&mut self, header: File, data: Range<u64>) -> Result<()> {
        if header.is_continuation() {
            if let Some((first, member)) = self.members.last_mut()
                && member.continues
                && first.name == header.name
            {
                member.parts.push(data);
                member.crc = header.crc;
                member.continues = header.continues();
                return Ok(());
            }
            self.tolerate(missing(None))?;
        } else if self.is_open() {
            self.tolerate(Error::corrupt("the last file of a volume is incomplete"))?;
        }
        let mut comment = unpack_comment(&header.packed_comment);
        if comment.len() > self.comment_room {
            comment = Vec::new();
        }
        self.comment_room -= comment.len();
        let member = Member {
            parts: vec![data],
            size: header.size,
            method: header.method,
            crc: header.crc,
            encrypted: header.is_encrypted(),
            lacks_start: header.is_continuation(),
            continues: header.continues(),
            comment,
        };
        self.members.push((header, member));
        self.ctx.limits().check_entries(self.members.len() as u64)
    }
}

struct Shared {
    /// All volumes one after the other.
    source: SharedSource,
    info: ArchiveInfo,
    entries: Vec<Entry>,
    members: Vec<Member>,
    /// For each member the first of those that have to be unpacked before it.
    blocks: Vec<usize>,
    path: Option<PathBuf>,
    passwords: Arc<Passwords>,
    /// Made from the passwords that were found to be right.
    keys: Keys<Arc<Cipher>>,
    lenient: bool,
}

pub(super) struct AceReader(Arc<Shared>);

impl AceReader {
    pub fn open(input: Input, options: &OpenOptions, ctx: &Ctx) -> Result<Self> {
        let mut file = Peeker::new(Arc::clone(&input.source));
        let mut budget = Budget::new(input.source.size());
        let end = input.source.size().min(MAX_OFFSET);
        let start = header::find_main(&mut file, 0..end, &mut budget, ctx)?;
        let mut main = Main::default();
        let mut first_header = 0;
        match start
            .map(|start| header::read(&mut file, start))
            .transpose()?
        {
            Some(header) => {
                first_header = header.data.saturating_add(header.data_len);
                if let Content::Main(content) = header.content {
                    main = content;
                }
            }
            // The files may still be there.
            None if options.lenient => {}
            None => return Err(not_an_archive()),
        }
        let mut listing = Listing {
            lenient: options.lenient,
            ctx,
            members: Vec::new(),
            trailing: 0,
            comment_room: MAX_COMMENTS_LEN,
            damaged: start.is_none(),
        };
        let paths = listing.read_volumes(file, &main, first_header, input.path.as_deref())?;
        if start.is_none() && listing.members.is_empty() {
            return Err(not_an_archive());
        }
        if listing.trailing > 0 {
            let message = format!("{} bytes behind the archive are ignored", listing.trailing);
            ctx.warn("trailing_data", message, None);
        }

        let main_comment = unpack_comment(&main.packed_comment);
        let texts = listing.members.iter();
        let texts = texts.flat_map(|(file, member)| [&file.name, &member.comment]);
        let texts = texts.chain([&main_comment]).map(Vec::as_slice);
        let names = NameDecoder::new(texts, options.encoding, options.locale.as_deref());
        let mut entries = Vec::with_capacity(listing.members.len());
        let mut members = Vec::with_capacity(listing.members.len());
        let mut blocks = Vec::with_capacity(listing.members.len());
        for (index, (file, member)) in listing.members.into_iter().enumerate() {
            let is_solid = main.is_solid() || file.is_solid();
            let block = blocks.last().copied().filter(|_| is_solid);
            blocks.push(block.unwrap_or(index));
            entries.push(describe(index, &main, &file, &member, names));
            members.push(member);
        }
        let info = ArchiveInfo {
            variant: (main.version > 0)
                .then(|| format!("{}.{}", main.version / 10, main.version % 10)),
            comment: text(&main_comment, names),
            solid: main.is_solid(),
            encrypted: entries.iter().any(|entry| entry.encrypted),
            name_encoding: entries
                .iter()
                .any(|entry| entry.raw_path.is_some())
                .then(|| names.code_page().label()),
            sfx_offset: start.unwrap_or(0),
            volumes: if paths.len() > 1 {
                paths.clone()
            } else {
                Vec::new()
            },
            damaged: listing.damaged,
            ..ArchiveInfo::default()
        };
        Ok(AceReader(Arc::new(Shared {
            source: join(input.source, &paths)?,
            info,
            entries,
            members,
            blocks,
            path: input.path,
            passwords: Arc::clone(&options.passwords),
            keys: Keys::new(),
            lenient: options.lenient,
        })))
    }
}

fn text(bytes: &[u8], names: NameDecoder) -> Option<String> {
    (!bytes.is_empty()).then(|| names.decode(bytes))
}

fn describe(index: usize, main: &Main, file: &File, member: &Member, names: NameDecoder) -> Entry {
    let is_file = !file.is_directory();
    let mut path = names.decode_windows_path(&file.name);
    path.truncate(path.trim_end_matches('/').len());
    if path.is_empty() && is_file {
        path = "unnamed".into();
    }
    let method = is_file.then(|| match file.method {
        0 => "Store".into(),
        1 => "ACE 1.0".into(),
        2 => "ACE 2.0".into(),
        number => format!("Method {number}"),
    });
    Entry {
        index,
        path,
        meta: Metadata {
            kind: if is_file {
                EntryKind::File
            } else {
                EntryKind::Directory
            },
            modified: file.modified(),
            dos_attributes: file.dos_attributes(main),
            comment: text(&member.comment, names),
            ..Metadata::default()
        },
        size: Some(if is_file { file.size } else { 0 }),
        packed_size: Some(member.packed_size()),
        crc32: member.checksum().filter(|_| is_file),
        method,
        encrypted: is_file && file.is_encrypted(),
        raw_path: (!file.name.is_ascii()).then(|| file.name.clone()),
    }
}

impl Member {
    fn packed_size(&self) -> u64 {
        self.parts.iter().map(|part| part.end - part.start).sum()
    }

    fn checksum(&self) -> Option<u32> {
        // Those of the first parts say nothing about the file.
        (!self.lacks_start && !self.continues).then_some(self.crc)
    }
}

impl Shared {
    /// The packed data of a member, decrypted, and its method.
    fn packed(
        &self,
        member: &Member,
        cipher: Option<Arc<Cipher>>,
    ) -> Result<(Method, Box<dyn Read>)> {
        if member.lacks_start {
            return Err(missing(None));
        }
        let method = match member.method {
            0 => Method::Stored,
            1 => Method::Lz77,
            2 => Method::Blocked,
            number => {
                let message = format!("unknown compression method {number} of ACE");
                return Err(Error::unsupported_method(message));
            }
        };
        let parts = member.parts.clone().into_iter();
        let source = Arc::clone(&self.source);
        let parts = parts.map(move |part| {
            let part = source.cursor_at(part.start, part.end - part.start);
            Ok(Box::new(part) as Box<dyn Read>)
        });
        let data = Parts::new(parts, member.continues);
        Ok(match cipher {
            Some(cipher) => (method, Box::new(DecryptReader::new(data, cipher))),
            None => (method, Box::new(data)),
        })
    }

    /// Unpack the members of a solid block and deliver those that are selected.
    fn read_block(
        &self,
        block: Range<usize>,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<Flow> {
        let mut window = Window::new();
        for index in block.clone() {
            ctx.check_cancelled()?;
            let (entry, member) = (&self.entries[index], &self.members[index]);
            let is_selected = selection.contains(index);
            let mut flow = Flow::Continue;
            if !entry.is_file() || member.size == 0 {
                if is_selected {
                    flow = deliver(sink, entry, Ok(Box::new(io::empty())))?;
                }
            } else {
                match self.open(index, ctx) {
                    Ok((method, packed)) => {
                        let mut data = Decoder::new(method, packed, member.size, window);
                        if is_selected {
                            let size = Some(member.size);
                            let data = VerifyingReader::new(&mut data, size, member.checksum());
                            flow = deliver(sink, entry, Ok(Box::new(data)))?;
                        }
                        if index + 1 < block.end && flow != Flow::Stop {
                            // The next one needs everything. If it cannot be read, it
                            // may still be possible to go on without it.
                            match is_readable(&mut data, ctx) {
                                Err(e) if e.is_cancelled() => return Err(e),
                                _ => {}
                            }
                        }
                        window = data.into_window();
                    }
                    Err(e) if e.is_cancelled() => return Err(e),
                    Err(e) => {
                        window.skip(member.size);
                        if is_selected {
                            flow = deliver(sink, entry, Err(e))?;
                        }
                    }
                }
            }
            if flow == Flow::Stop {
                return Ok(Flow::Stop);
            }
        }
        Ok(Flow::Continue)
    }

    fn open(&self, index: usize, ctx: &Ctx) -> Result<(Method, Box<dyn Read>)> {
        ctx.limits().check_decoder_memory(Window::MAX_MEMORY)?;
        let member = &self.members[index];
        let cipher = if member.encrypted {
            Some(self.cipher(index, ctx)?)
        } else {
            None
        };
        self.packed(member, cipher)
    }

    /// The cipher with the right password, found out by unpacking a part of a file.
    fn cipher(&self, index: usize, ctx: &Ctx) -> Result<Arc<Cipher>> {
        let member = &self.members[index];
        let known = self.keys.last();
        if let Some(known) = &known
            && (self.blocks[index] < index || member.method == 0 && member.size > sample::ENOUGH)
        {
            // It would take as long as unpacking the file and all that it needs, so hope
            // for the best.
            return Ok(Arc::clone(known));
        }
        let unlock = || {
            let archive = self.path.as_deref();
            let entry = Some(&*self.entries[index].path);
            self.passwords.unlock(archive, entry, |password| {
                for bytes in password.legacy_byte_candidates() {
                    let cipher = Arc::new(Cipher::new(&bytes));
                    if self.is_right(&cipher, index, ctx)? {
                        return Ok(Some(cipher));
                    }
                }
                Ok(None)
            })
        };
        let is_right = |cipher: &Arc<Cipher>| self.is_right(cipher, index, ctx);
        match (self.keys.find(is_right, unlock), known) {
            // Rescue what is in front of the damage.
            (Err(e), Some(known)) if self.lenient && !e.is_cancelled() => Ok(known),
            (result, _) => result,
        }
    }

    fn is_right(&self, cipher: &Arc<Cipher>, index: usize, ctx: &Ctx) -> Result<bool> {
        let mut window = Window::new();
        // The first encrypted file will do, but it may need others before it.
        for member in &self.members[self.blocks[index]..=index] {
            if member.size == 0 {
                continue;
            }
            let cipher = member.encrypted.then(|| Arc::clone(cipher));
            let (method, packed) = self.packed(member, cipher)?;
            let mut data = Decoder::new(method, packed, member.size, window);
            if member.encrypted {
                let limit = match method {
                    Method::Stored => u64::MAX,
                    _ => sample::ENOUGH,
                };
                let data = VerifyingReader::new(data, Some(member.size), member.checksum());
                return is_readable(data.take(limit), ctx);
            }
            is_readable(&mut data, ctx)?;
            window = data.into_window();
        }
        Ok(true)
    }
}

impl ArchiveReader for AceReader {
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
        let mut start = 0;
        for block in self.0.blocks.chunk_by(|a, b| a == b) {
            let members = start..start + block.len();
            start = members.end;
            let last = members.clone().rfind(|&index| selection.contains(index));
            if let Some(last) = last
                && self
                    .0
                    .read_block(members.start..last + 1, selection, ctx, sink)?
                    == Flow::Stop
            {
                break;
            }
        }
        Ok(())
    }

    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        Some(Box::new(AceReader(Arc::clone(&self.0))))
    }

    fn block(&self, index: usize) -> usize {
        self.0.blocks.get(index).copied().unwrap_or(index)
    }
}
