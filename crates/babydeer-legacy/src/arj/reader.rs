//! Listing and unpacking.

use std::{
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

use babydeer_codecs::lzh::{BlockFormat, Decoder, Method};
use babydeer_core::{
    charset::NameDecoder,
    ctx::Ctx,
    entry::{ArchiveInfo, Entry, Metadata},
    error::{Error, Result},
    format::{Input, OpenOptions},
    password::Passwords,
    reader::{ArchiveReader, EntrySink, Flow, Selection, VerifyingReader, deliver},
    source::{FileSource, SharedSource, SourceExt},
};
use zeroize::Zeroizing;

use super::{
    crypt::{Cipher, DecryptReader},
    header::{self, Header, kind},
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

/// The packed data of a file, or the part of it that is in one volume.
#[derive(Debug, Clone)]
struct Part {
    method: u8,
    /// Where the data is in the joined volumes.
    data: u64,
    packed_size: u32,
    size: u32,
    crc: u32,
    encryption: Option<Encryption>,
}

#[derive(Debug, Clone, Copy)]
struct Encryption {
    cipher: u8,
    time: u32,
    modifier: u8,
}

#[derive(Debug, Clone, Default)]
struct Member {
    parts: Vec<Part>,
    /// The file began in a volume that is missing.
    lacks_start: bool,
    /// The file goes on in another volume, which is missing if this stays set.
    continues: bool,
}

impl Member {
    fn size(&self) -> u64 {
        self.parts.iter().map(|part| u64::from(part.size)).sum()
    }

    fn packed_size(&self) -> u64 {
        let sizes = self.parts.iter().map(|part| u64::from(part.packed_size));
        sizes.sum()
    }

    /// The checksum of the whole file.
    fn crc(&self) -> Option<u32> {
        if self.lacks_start || self.continues {
            return None;
        }
        let mut sum = crc32fast::Hasher::new();
        for part in &self.parts {
            let size = part.size.into();
            sum.combine(&crc32fast::Hasher::new_with_initial_len(part.crc, size));
        }
        Some(sum.finalize())
    }
}

/// What is found while going through the volumes.
struct Listing<'a> {
    lenient: bool,
    ctx: &'a Ctx,
    /// Each with the header of its first part.
    members: Vec<(Header, Member)>,
    /// The current state of the archive.
    chapter: u8,
    outdated: usize,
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

    /// Read the members of one volume, whose data is at `base` in the joined volumes.
    /// Returns where it ends.
    fn read_volume(
        &mut self,
        file: &mut Peeker,
        base: u64,
        main: &mut Header,
        budget: &mut Budget,
    ) -> Result<u64> {
        let size = file.source().size();
        let mut at = main.end;
        // Where to look for the next header if there is none where it should be.
        let mut next = at;
        loop {
            self.ctx.check_cancelled()?;
            let problem = match header::read(file, at) {
                Ok(None) => return Ok(at + 4),
                Ok(Some(header)) if !header.is_main() => {
                    next = header.end;
                    at = header.end + u64::from(header.packed_size);
                    if at > size {
                        self.tolerate(Error::truncated("the data of the last file is incomplete"))?;
                        at = size;
                    }
                    self.add(header, base, main.encryption())?;
                    continue;
                }
                Ok(Some(_)) => {
                    next = at;
                    Error::corrupt("a volume of the archive has no end")
                }
                Err(e) => e,
            };
            self.tolerate(problem)?;
            // Bytes may be missing from the data of the last file.
            match header::find(file, next..size, budget, self.ctx, |_| true)? {
                Some(found) => {
                    at = found;
                    next = found + 1;
                    if let Ok(Some(header)) = header::read(file, at)
                        && header.is_main()
                    {
                        // The next one of several joined volumes.
                        at = header.end;
                        *main = header;
                    }
                }
                None => return Ok(size),
            }
        }
    }

    /// Read all volumes, of which `file` is the first one. Returns their names.
    fn read_volumes(
        &mut self,
        mut file: Peeker,
        mut main: Header,
        path: Option<&Path>,
        mut budget: Budget,
    ) -> Result<Vec<PathBuf>> {
        let mut paths: Vec<PathBuf> = path.map(Path::to_path_buf).into_iter().collect();
        let mut base = 0;
        for number in 1.. {
            let end = self.read_volume(&mut file, base, &mut main, &mut budget)?;
            if !main.continues() {
                break;
            }
            // Volumes may have been joined to a single file.
            let size = file.source().size();
            let next = header::find(&mut file, end..size, &mut budget, self.ctx, Header::is_main)?;
            if let Some(start) = next {
                main = header::read(&mut file, start)?.ok_or_else(not_an_archive)?;
                continue;
            }
            let next = match path {
                Some(first) => volumes::find(first, number, main.has_numbered_names())
                    .map_err(|expected| missing(Some(&expected))),
                None => Err(missing(None)),
            };
            let next = match next {
                Ok(next) => next,
                Err(e) => {
                    self.tolerate(e)?;
                    break;
                }
            };
            base += size;
            file = Peeker::new(FileSource::shared(&next)?);
            budget = Budget::new(file.source().size());
            match header::read(&mut file, 0) {
                Ok(Some(header)) if header.is_main() => main = header,
                _ => {
                    let problem = "a volume of the archive has no main header";
                    self.tolerate(Error::corrupt(problem).with_path(&next))?;
                    // Whatever else is in it will be found.
                    main.end = 0;
                }
            }
            paths.push(next);
        }
        let last = self.members.last();
        if last.is_some_and(|(_, member)| member.continues) {
            self.tolerate(Error::corrupt("the last file of the archive is incomplete"))?;
        }
        Ok(paths)
    }

    fn add(&mut self, header: Header, base: u64, cipher: u8) -> Result<()> {
        if matches!(header.kind, kind::VOLUME_LABEL | kind::CHAPTER_LABEL) {
            return Ok(());
        }
        if header.is_outdated(self.chapter) {
            self.outdated += 1;
            return Ok(());
        }
        let part = Part {
            method: header.method,
            data: base + header.end,
            packed_size: header.packed_size,
            size: header.size,
            crc: header.crc,
            encryption: header.is_encrypted().then_some(Encryption {
                cipher,
                time: header.time,
                modifier: header.modifier,
            }),
        };
        let last = self.members.last_mut();
        let last = last.filter(|(_, member)| member.continues);
        if header.is_continuation() {
            if let Some((first, member)) = last
                && first.name == header.name
                && member.size() == u64::from(header.position())
            {
                member.parts.push(part);
                member.continues = header.continues();
                return Ok(());
            }
            self.tolerate(missing(None))?;
        } else if last.is_some() {
            self.tolerate(Error::corrupt("the last file of a volume is incomplete"))?;
        }
        let member = Member {
            parts: vec![part],
            lacks_start: header.is_continuation(),
            continues: header.continues(),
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
    path: Option<PathBuf>,
    passwords: Arc<Passwords>,
    /// The passwords that were found to be right.
    keys: Keys<Arc<Zeroizing<Vec<u8>>>>,
    lenient: bool,
}

pub(super) struct ArjReader(Arc<Shared>);

impl ArjReader {
    pub fn open(input: Input, options: &OpenOptions, ctx: &Ctx) -> Result<Self> {
        let mut file = Peeker::new(Arc::clone(&input.source));
        let mut budget = Budget::new(input.source.size());
        let end = input.source.size().min(MAX_OFFSET);
        let start = header::find(&mut file, 0..end, &mut budget, ctx, Header::is_main)?;
        let main = match start {
            Some(start) => header::read(&mut file, start)?.ok_or_else(not_an_archive)?,
            // The members may still be there.
            None if options.lenient => Header::default(),
            None => return Err(not_an_archive()),
        };
        let comment = main.comment.clone();
        let mut listing = Listing {
            lenient: options.lenient,
            ctx,
            members: Vec::new(),
            chapter: main.last_chapter,
            outdated: 0,
            damaged: false,
        };
        let paths = listing.read_volumes(file, main, input.path.as_deref(), budget)?;
        if start.is_none() && listing.members.is_empty() {
            return Err(not_an_archive());
        }
        if listing.outdated > 0 {
            let count = listing.outdated;
            let message = format!("{count} earlier versions of files are left out");
            ctx.warn("skipped_old_versions", message, None);
        }

        let headers = listing.members.iter().map(|(header, _)| header);
        let texts = headers.flat_map(|header| [&header.name, &header.comment]);
        let texts = texts.chain([&comment]).map(Vec::as_slice);
        let names = NameDecoder::new(texts, options.encoding, options.locale.as_deref());
        let mut entries = Vec::with_capacity(listing.members.len());
        let mut members = Vec::with_capacity(listing.members.len());
        for (header, member) in listing.members {
            entries.push(describe(entries.len(), &header, &member, names));
            members.push(member);
        }
        let info = ArchiveInfo {
            comment: text(&comment, names),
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
        Ok(ArjReader(Arc::new(Shared {
            source: join(input.source, &paths)?,
            info,
            entries,
            members,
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

fn describe(index: usize, header: &Header, member: &Member, names: NameDecoder) -> Entry {
    let decode = |name: &[u8]| {
        if header.has_backslashes() {
            names.decode_windows_path(name)
        } else {
            names.decode(name)
        }
    };
    let kind = header.entry_kind(decode);
    let mut path = decode(&header.name);
    path.truncate(path.trim_end_matches('/').len());
    if path.is_empty() && !kind.is_dir() {
        path = "unnamed".into();
    }
    let is_file = kind.is_file();
    let method = is_file.then(|| match header.method {
        0 => "Store".into(),
        number => format!("Method {number}"),
    });
    Entry {
        index,
        path,
        meta: Metadata {
            kind,
            modified: header.modified(),
            accessed: header.accessed(),
            created: header.created(),
            unix_mode: header.unix_mode(),
            dos_attributes: header.dos_attributes(),
            uid: header.uid,
            gid: header.gid,
            user: text(&header.user, names),
            group: text(&header.group, names),
            comment: text(&header.comment, names),
        },
        size: Some(if is_file { member.size() } else { 0 }),
        packed_size: Some(member.packed_size()),
        crc32: member.crc().filter(|_| is_file),
        method,
        encrypted: is_file && header.is_encrypted(),
        raw_path: (!header.name.is_ascii()).then(|| header.name.clone()),
    }
}

impl Shared {
    fn open<'a>(
        &'a self,
        entry: &Entry,
        member: &'a Member,
        ctx: &Ctx,
    ) -> Result<Box<dyn Read + 'a>> {
        if !entry.is_file() {
            return Ok(Box::new(io::empty()));
        }
        if member.lacks_start {
            return Err(missing(None));
        }
        let password = if entry.encrypted && member.size() > 0 {
            self.password(entry, member, ctx)?
        } else {
            Arc::default()
        };
        let parts = member.parts.iter();
        let parts = parts.map(move |part| self.unpack(part, &password));
        Ok(Box::new(Parts::new(parts, member.continues)))
    }

    fn unpack(&self, part: &Part, password: &[u8]) -> Result<Box<dyn Read>> {
        let packed = self.source.cursor_at(part.data, part.packed_size.into());
        let packed: Box<dyn Read> = match part.encryption {
            Some(Encryption {
                cipher,
                time,
                modifier,
            }) => {
                let cipher = Cipher::new(cipher)?;
                Box::new(DecryptReader::new(packed, cipher, password, time, modifier))
            }
            None => Box::new(packed),
        };
        let size = u64::from(part.size);
        let method = match part.method {
            0 => None,
            1..=3 => Some(Method::Blocks(BlockFormat::ARJ)),
            4 => Some(Method::ArjFastest),
            8 | 9 => {
                let message = "the archive has no data for this file";
                return Err(Error::unsupported_method(message));
            }
            other => {
                let message = format!("unknown compression method {other} of ARJ");
                return Err(Error::unsupported_method(message));
            }
        };
        let unpacked: Box<dyn Read> = match method {
            Some(method) => Box::new(Decoder::new(method, packed, size)),
            None => packed,
        };
        Ok(Box::new(VerifyingReader::new(
            unpacked,
            Some(size),
            Some(part.crc),
        )))
    }

    /// The password, found out by unpacking a part of the given file.
    fn password(
        &self,
        entry: &Entry,
        member: &Member,
        ctx: &Ctx,
    ) -> Result<Arc<Zeroizing<Vec<u8>>>> {
        let parts = member.parts.iter().filter(|part| part.size > 0);
        let Some(sample) = parts.min_by_key(|part| part.size) else {
            return Ok(Arc::default());
        };
        let known = self.keys.last();
        if let Some(known) = &known
            && !has_codes(sample.method)
            && u64::from(sample.size) > sample::ENOUGH
        {
            // It would take as long as unpacking the file, so hope for the best.
            return Ok(Arc::clone(known));
        }
        let unlock = || {
            let archive = self.path.as_deref();
            let entry = Some(&*entry.path);
            self.passwords.unlock(archive, entry, |password| {
                for bytes in password.legacy_byte_candidates() {
                    if self.is_right(&bytes, sample, ctx)? {
                        return Ok(Some(Arc::new(bytes)));
                    }
                }
                Ok(None)
            })
        };
        let is_right = |password: &Arc<Zeroizing<Vec<u8>>>| self.is_right(password, sample, ctx);
        match (self.keys.find(is_right, unlock), known) {
            // Rescue what is in front of the damage.
            (Err(e), Some(known)) if self.lenient && !e.is_cancelled() => Ok(known),
            (result, _) => result,
        }
    }

    fn is_right(&self, password: &[u8], sample: &Part, ctx: &Ctx) -> Result<bool> {
        let limit = if has_codes(sample.method) {
            sample::ENOUGH
        } else {
            u64::MAX
        };
        let data = self.unpack(sample, password)?.take(limit);
        is_readable(data, ctx)
    }
}

/// Whether files packed with this method have Huffman codes, which make wrongly decrypted
/// data easy to recognise.
fn has_codes(method: u8) -> bool {
    matches!(method, 1..=3)
}

impl ArchiveReader for ArjReader {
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
        for (entry, member) in self.0.entries.iter().zip(&self.0.members) {
            if !selection.contains(entry.index) {
                continue;
            }
            ctx.check_cancelled()?;
            if deliver(sink, entry, self.0.open(entry, member, ctx))? == Flow::Stop {
                break;
            }
        }
        Ok(())
    }

    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        Some(Box::new(ArjReader(Arc::clone(&self.0))))
    }
}
