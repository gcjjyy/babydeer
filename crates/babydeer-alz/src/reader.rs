//! Opening archives.

use std::{
    collections::BTreeSet,
    io,
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
};

use babydeer_codecs::zipcrypto::{HEADER_LEN, Keys};
use babydeer_core::{
    ArchiveInfo, Ctx, Entry, EntryKind, Error, Metadata, Result,
    charset::CodePage,
    format::{Input, OpenOptions},
    password::Passwords,
    reader::{ArchiveReader, EntrySink, Flow, Selection, deliver},
    source::{SharedSource, SourceExt, has_data_from},
    time::{self, Timestamp},
    writer::RawEntry,
};
use zeroize::Zeroizing;

use crate::{
    FORMAT_ID,
    content::{PackedReader, method_name, unpack},
    layout::{ATTRIBUTE_DIRECTORY, Body, FLAG_CHECK_TIME, Head, METHOD_STORE},
    names::{PathDecoder, code_page},
    scan::{ARCHIVE_COMMENT, Found, Member, scan},
    volumes,
};

/// Unpack this much to find out whether a password is right.
const TRIAL: u64 = 1 << 20;

/// An opened archive. Clones share everything.
pub struct AlzReader(Arc<Archive>);

struct Archive {
    /// The joined payloads of all volumes.
    stream: SharedSource,
    members: Vec<Member>,
    entries: Vec<Entry>,
    info: ArchiveInfo,
    page: CodePage,
    path: Option<PathBuf>,
    passwords: Arc<Passwords>,
    /// Passwords, as bytes, that are known to be right for some member.
    proven: Mutex<Vec<Zeroizing<Vec<u8>>>>,
}

/// A member on its way into another archive.
pub struct RawMember {
    pub head: Head,
    /// The name as it is stored.
    pub name: Vec<u8>,
    /// What the name means. An entry that is now called differently has been
    /// renamed.
    pub path: String,
    pub page: CodePage,
    pub modified: Option<Timestamp>,
    /// The header of the cipher, if there is one, and the data.
    pub data: SharedSource,
}

impl AlzReader {
    pub fn open(input: Input, options: &OpenOptions, ctx: &Ctx) -> Result<Self> {
        let set = volumes::open(&input, options.lenient, ctx)?;
        let found = scan(&set.stream, &set.gaps, options.lenient, ctx)?;
        let mut names: Vec<&[u8]> = Vec::with_capacity(found.members.len());
        let mut rest = found.names.as_slice();
        for member in &found.members {
            let len = usize::from(member.head.name_len).min(rest.len());
            let (name, others) = rest.split_at(len);
            names.push(name);
            rest = others;
        }
        let mut texts = names.clone();
        texts.extend(found.comments.iter().map(|(_, text)| text.as_slice()));
        let page = code_page(&texts, options.encoding, options.locale.as_deref());
        let decoder = PathDecoder::new(page);

        let mut entries: Vec<Entry> = found
            .members
            .iter()
            .zip(&names)
            .enumerate()
            .map(|(index, (member, name))| entry(index, member, name, decoder))
            .collect();
        let comment = attach_comments(&mut entries, &found, decoder);
        let trailing_data = match found.end {
            Some(end) => has_data_from(&set.stream, end)?,
            None => false,
        };
        let info = ArchiveInfo {
            format: FORMAT_ID.into(),
            comment,
            encrypted: entries.iter().any(|e| e.encrypted),
            name_encoding: texts.iter().any(|t| !t.is_ascii()).then(|| page.label()),
            volumes: set.files,
            damaged: found.damaged,
            trailing_data,
            ..ArchiveInfo::default()
        };
        Ok(AlzReader(Arc::new(Archive {
            stream: set.stream,
            members: found.members,
            entries,
            info,
            page,
            path: input.path,
            passwords: Arc::clone(&options.passwords),
            proven: Mutex::default(),
        })))
    }
}

fn entry(index: usize, member: &Member, name: &[u8], decoder: PathDecoder) -> Entry {
    let head = &member.head;
    let is_dir = head.is_directory();
    let body = head.body.as_ref().filter(|_| !is_dir);
    let mut attributes = head.attributes;
    if !is_dir {
        attributes &= !ATTRIBUTE_DIRECTORY;
    }
    Entry {
        index,
        path: decoder.path(name),
        meta: Metadata {
            kind: if is_dir {
                EntryKind::Directory
            } else {
                EntryKind::File
            },
            modified: time::from_dos_u32(head.time),
            dos_attributes: Some(attributes.into()),
            ..Metadata::default()
        },
        size: (!is_dir).then(|| body.map_or(0, |body| body.unpacked)),
        packed_size: (!is_dir).then_some(member.packed),
        crc32: body.map(|body| body.crc),
        method: body.map(|body| method_name(body.method)),
        encrypted: head.is_encrypted() && body.is_some(),
        raw_path: (!name.is_ascii()).then(|| name.to_vec()),
    }
}

/// Returns the comment of the archive.
fn attach_comments(entries: &mut [Entry], found: &Found, decoder: PathDecoder) -> Option<String> {
    let mut archive_comment = None;
    for (index, text) in &found.comments {
        let text = decoder.text(text);
        let text = Some(text.trim_end_matches('\0').to_owned()).filter(|text| !text.is_empty());
        if *index == ARCHIVE_COMMENT {
            archive_comment = text;
        } else if let Some(entry) = usize::try_from(*index)
            .ok()
            .and_then(|index| entries.get_mut(index))
        {
            entry.meta.comment = text;
        }
    }
    archive_comment
}

impl Archive {
    /// The unpacked content of an entry.
    fn content<'a>(&'a self, index: usize, ctx: &'a Ctx) -> Result<Box<dyn io::Read + 'a>> {
        let member = self.member(index)?;
        if member.head.is_directory() {
            return Ok(Box::new(io::empty()));
        }
        let Some(body) = &member.head.body else {
            if member.whole {
                return Ok(Box::new(io::empty()));
            }
            return Err(Error::corrupt("the header of the file is damaged"));
        };
        let keys = if member.head.is_encrypted() {
            Some(self.unlock(index, member, body, ctx)?)
        } else {
            None
        };
        unpack(self.packed(member, keys, ctx), body)
    }

    fn member(&self, index: usize) -> Result<&Member> {
        let member = self.members.get(index);
        member.ok_or_else(|| Error::invalid_argument(format!("there is no entry number {index}")))
    }

    fn packed<'a>(&self, member: &Member, keys: Option<Keys>, ctx: &'a Ctx) -> PackedReader<'a> {
        PackedReader {
            data: self.stream.cursor_at(member.data, member.packed),
            keys,
            ctx,
        }
    }

    /// Find the password of a member.
    fn unlock(&self, index: usize, member: &Member, body: &Body, ctx: &Ctx) -> Result<Keys> {
        let mut header = [0; HEADER_LEN];
        let start = member.data.saturating_sub(HEADER_LEN as u64);
        self.stream.read_exact_at(start, &mut header)?;
        let name = self.entries.get(index).map(|entry| entry.path.as_str());
        self.passwords
            .unlock(self.path.as_deref(), name, |password| {
                for bytes in password.legacy_byte_candidates() {
                    if let Some(keys) = self.try_password(member, body, &header, &bytes, ctx)? {
                        return Ok(Some(keys));
                    }
                }
                Ok(None)
            })
    }

    fn try_password(
        &self,
        member: &Member,
        body: &Body,
        header: &[u8; HEADER_LEN],
        password: &[u8],
        ctx: &Ctx,
    ) -> Result<Option<Keys>> {
        let mut keys = Keys::new(password);
        let mut header = *header;
        keys.decrypt(&mut header);
        let [.., low, high] = header;
        let [.., crc_low, crc_high] = body.crc.to_le_bytes();
        let [_, time_high, ..] = member.head.time.to_le_bytes();
        let from_time = member.head.flags & FLAG_CHECK_TIME != 0 && high == time_high;
        if high != crc_high && !from_time {
            return Ok(None);
        }
        // One in 256 wrong passwords gets here. That matters when many saved ones
        // are tried. ALZip leaves a second byte to compare, but nothing says that
        // everybody does.
        let is_proven = |proven: &Vec<Zeroizing<Vec<u8>>>| proven.iter().any(|p| **p == password);
        if is_proven(&self.proven())
            || (low, high) == (crc_low, crc_high)
            || self.is_unpackable(member, body, keys.clone(), ctx)?
        {
            let mut proven = self.proven();
            if !is_proven(&proven) {
                proven.push(Zeroizing::new(password.to_vec()));
            }
            return Ok(Some(keys));
        }
        Ok(None)
    }

    fn proven(&self) -> std::sync::MutexGuard<'_, Vec<Zeroizing<Vec<u8>>>> {
        self.proven.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the beginning of a member can be unpacked with these keys.
    fn is_unpackable(&self, member: &Member, body: &Body, keys: Keys, ctx: &Ctx) -> Result<bool> {
        let result = unpack(self.packed(member, Some(keys), ctx), body).and_then(|content| {
            // The checksum is verified at the very end. Without compression nothing
            // else can show that the password is wrong.
            let limit = if body.method == METHOD_STORE || body.unpacked <= TRIAL * 16 {
                u64::MAX
            } else {
                TRIAL
            };
            io::copy(&mut io::Read::take(content, limit), &mut io::sink())?;
            Ok(())
        });
        match result {
            Err(e) if e.is_cancelled() => Err(e),
            result => Ok(result.is_ok()),
        }
    }

    fn raw_member(&self, entry: &Entry, member: &Member) -> Result<RawMember> {
        let start = member.name_start();
        let end = start.saturating_add(member.head.name_len.into());
        Ok(RawMember {
            head: member.head,
            name: self
                .stream
                .read_vec_at(start, member.head.name_len.into())?,
            path: entry.path.clone(),
            page: self.page,
            modified: entry.meta.modified,
            data: self.stream.slice(end, member.end().saturating_sub(end))?,
        })
    }
}

impl ArchiveReader for AlzReader {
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
        let entries = &self.0.entries;
        let selected: Box<dyn Iterator<Item = &Entry>> = match selection {
            Selection::All => Box::new(entries.iter()),
            Selection::Indices(set) => Box::new(set.iter().filter_map(|&i| entries.get(i))),
        };
        for entry in selected {
            ctx.check_cancelled()?;
            if deliver(sink, entry, self.0.content(entry.index, ctx))? == Flow::Stop {
                break;
            }
        }
        Ok(())
    }

    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        Some(Box::new(AlzReader(Arc::clone(&self.0))))
    }

    fn read_raw(
        &mut self,
        keep: &Selection,
        ctx: &Ctx,
        sink: &mut dyn FnMut(&Entry, RawEntry) -> Result<()>,
    ) -> Result<Selection> {
        let mut rest = BTreeSet::new();
        for (entry, member) in self.0.entries.iter().zip(&self.0.members) {
            if !keep.contains(entry.index) {
                continue;
            }
            if !member.whole {
                rest.insert(entry.index);
                continue;
            }
            ctx.check_cancelled()?;
            let raw = RawEntry {
                format: FORMAT_ID,
                size: entry.size,
                payload: Box::new(self.0.raw_member(entry, member)?),
            };
            sink(entry, raw)?;
        }
        Ok(Selection::Indices(rest))
    }
}
