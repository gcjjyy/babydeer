//! Listing and unpacking.

use std::{
    io::{self, Read},
    sync::Arc,
};

use babydeer_codecs::{
    crc16::Crc16Reader,
    lzh::{BlockFormat, Decoder, Method},
};
use babydeer_core::{
    ctx::Ctx,
    entry::{ArchiveInfo, Entry, EntryKind, Metadata},
    error::{Error, Result},
    format::OpenOptions,
    reader::{ArchiveReader, EntrySink, Flow, Selection, deliver},
    source::{SharedSource, SourceExt, has_data_from},
    writer::RawEntry,
};

use super::{
    header::{self, Header, os},
    macbinary::{self, DataForkReader},
    names::NameCodec,
};
use crate::{peek::Peeker, scan::Budget};

/// How the data of a member is packed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Codec {
    Store,
    Packed(Method),
}

/// Everything needed to unpack a member.
#[derive(Debug, Clone)]
struct Member {
    method: [u8; 3],
    codec: Option<Codec>,
    data: u64,
    packed_size: u64,
    /// Including what MacBinary adds.
    size: u64,
    crc: Option<u16>,
    /// The size of the data fork of a file wrapped in MacBinary.
    data_fork: Option<u64>,
    /// The packed data can be moved to another archive as it is.
    portable: bool,
}

/// A packed member on its way to the writer.
#[derive(Debug)]
pub(super) struct PackedMember {
    pub method: [u8; 3],
    pub size: u64,
    pub crc: u16,
    pub data: SharedSource,
}

#[derive(Debug)]
struct Shared {
    source: SharedSource,
    info: ArchiveInfo,
    members: Vec<Member>,
    entries: Vec<Entry>,
}

#[derive(Debug)]
pub(super) struct LzhReader(Arc<Shared>);

impl LzhReader {
    /// Open the archive that starts at `start`.
    pub fn open(
        source: SharedSource,
        start: u64,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Self> {
        let mut file = Peeker::new(Arc::clone(&source));
        let (headers, end, damaged) = read_headers(&mut file, start, options.lenient, ctx)?;
        if headers.is_empty() && !is_empty_archive(&source)? {
            return Err(Error::corrupt("there is no LZH archive in the file"));
        }
        let names = NameCodec::new(&headers, options.encoding, options.locale.as_deref());
        let mut members = Vec::with_capacity(headers.len());
        let mut entries = Vec::with_capacity(headers.len());
        let mut resource_forks = 0;
        for header in &headers {
            ctx.check_cancelled()?;
            let mut member = Member::new(header, source.size());
            let mut entry = describe(header, &names);
            entry.index = entries.len();
            if let Some(forks) = member.find_forks(header, &source) {
                member.data_fork = Some(forks.data);
                member.portable = false;
                entry.size = Some(forks.data);
                resource_forks += u32::from(forks.resource > 0);
            }
            members.push(member);
            entries.push(entry);
        }
        if resource_forks > 0 {
            ctx.warn(
                "skipped_resource_fork",
                format!("the resource forks of {resource_forks} Macintosh files are left out"),
                None,
            );
        }
        let rest = end.saturating_add(1);
        let trailing_data = has_data_from(&source, rest)? && !is_padding(&file, rest)?;
        let info = ArchiveInfo {
            variant: variant(&headers),
            name_encoding: names.label(&headers),
            sfx_offset: start,
            damaged,
            trailing_data,
            ..Default::default()
        };
        Ok(LzhReader(Arc::new(Shared {
            source,
            info,
            members,
            entries,
        })))
    }
}

/// Read all headers up to the end, which is told as well. The flag tells whether something
/// was damaged.
fn read_headers(
    file: &mut Peeker,
    start: u64,
    lenient: bool,
    ctx: &Ctx,
) -> Result<(Vec<Header>, u64, bool)> {
    let size = file.source().size();
    let mut headers: Vec<Header> = Vec::new();
    let mut damaged = false;
    let mut budget = Budget::new(size);
    let mut at = start;
    loop {
        ctx.check_cancelled()?;
        let error = match header::read(file, at) {
            Ok(Some(header)) => {
                let end = header.data.checked_add(header.packed_size);
                let complete = end.is_some_and(|end| end <= size);
                if !complete && !lenient {
                    return Err(Error::truncated(
                        "the data of the last member is incomplete",
                    ));
                }
                damaged |= !complete;
                at = end.map_or(size, |end| end.min(size));
                headers.push(header);
                ctx.limits().check_entries(headers.len() as u64)?;
                continue;
            }
            Ok(None) => None,
            Err(_) if !headers.is_empty() && is_padding(file, at)? => None,
            Err(e) => Some(e),
        };
        if !lenient {
            return error.map_or(Ok((headers, at, damaged)), Err);
        }
        // What looks like the end may be an erased part of the archive.
        damaged |= error.is_some();
        // Bytes may be missing from the last member, so start looking in the middle
        // of its data. That is no good idea if it is stored, as it may well be an
        // archive itself.
        let from = match headers.last() {
            Some(last) if error.is_some() && codec(last) != Some(Codec::Store) => last.data,
            _ => at.saturating_add(1),
        };
        match header::find(file, from..size, false, &mut budget, ctx)? {
            Some(found) => {
                at = found;
                damaged = true;
            }
            None => match error {
                Some(error) if headers.is_empty() => return Err(error),
                _ => return Ok((headers, at, damaged)),
            },
        }
    }
}

/// Whether the file has nothing but the mark for the end. Any other file that begins with a
/// zero, such as a failed download full of them, must not pass for an archive in good order.
fn is_empty_archive(source: &SharedSource) -> Result<bool> {
    // The block size of transfer protocols, see `is_padding`.
    const MAX_LEN: u64 = 1024;
    let size = source.size();
    let is_short = (1..=MAX_LEN).contains(&size);
    Ok(is_short
        && source
            .read_vec_at(0, size as usize)?
            .iter()
            .all(|&b| b == 0))
}

/// Transfer protocols and CP/M fill up files to a multiple of their block size.
fn is_padding(file: &Peeker, at: u64) -> Result<bool> {
    const MAX_LEN: u64 = 32 * 1024;
    let source = file.source();
    if source.size() - at > MAX_LEN {
        return Ok(false);
    }
    let rest = source.read_up_to_at(at, MAX_LEN as usize)?;
    Ok(rest.iter().all(|&b| b == rest[0]))
}

fn codec(header: &Header) -> Option<Codec> {
    let method = match &header.method {
        b"lh0" | b"lhd" | b"lz4" | b"pm0" => return Some(Codec::Store),
        b"lh1" => Method::Lh1,
        b"lh2" => Method::Lh2,
        b"lh3" => Method::Lh3,
        b"lh4" | b"lh5" => Method::Blocks(BlockFormat::LH5),
        b"lh6" => Method::Blocks(BlockFormat::LH6),
        b"lh7" if is_lhark(header) => Method::Blocks(BlockFormat::LHARK),
        b"lh7" => Method::Blocks(BlockFormat::LH7),
        b"lhx" => Method::Blocks(BlockFormat::LHX),
        b"lzs" => Method::Lzs,
        b"lz5" => Method::Lz5,
        b"pm1" => Method::Pm1,
        b"pm2" => Method::Pm2,
        _ => return None,
    };
    Some(Codec::Packed(method))
}

fn is_lhark(header: &Header) -> bool {
    header.level == 1 && header.os == os::LHARK && header.method == *b"lh7"
}

/// Name of the program family, if it is not LHA, and the header level.
fn variant(headers: &[Header]) -> Option<String> {
    let first = headers.first()?;
    let family = match &first.method {
        _ if is_lhark(first) => "LHARK",
        [b'l', b'z', _] => "LArc",
        [b'p', ..] => "PMarc",
        _ => "LHA",
    };
    Some(format!("{family}, header level {}", first.level))
}

impl Member {
    fn new(header: &Header, file_size: u64) -> Self {
        let end = header.data.checked_add(header.packed_size);
        Member {
            method: header.method,
            codec: codec(header),
            data: header.data,
            packed_size: header.packed_size,
            size: header.size,
            crc: header.crc,
            data_fork: None,
            portable: !is_lhark(header) && end.is_some_and(|end| end <= file_size),
        }
    }

    /// Find out whether MacLHA has wrapped the file.
    fn find_forks(&self, header: &Header, source: &SharedSource) -> Option<macbinary::Forks> {
        const LEN: usize = macbinary::HEADER_LEN;
        if header.os != os::MAC || header.method == *b"lhd" || self.size < LEN as u64 {
            return None;
        }
        let mut start = [0; LEN];
        // Knowing how little is needed keeps the decoder small.
        self.unpack(source, LEN as u64)?
            .read_exact(&mut start)
            .ok()?;
        macbinary::parse(&start, &header.file_name.narrow, self.size)
    }

    /// The first `size` bytes without any checks.
    fn unpack(&self, source: &SharedSource, size: u64) -> Option<Box<dyn Read>> {
        let packed = source.cursor_at(self.data, self.packed_size);
        Some(match self.codec? {
            Codec::Store => Box::new(packed.take(size)),
            Codec::Packed(method) => Box::new(Decoder::new(method, packed, size)),
        })
    }

    fn open(&self, source: &SharedSource) -> Result<Box<dyn Read>> {
        let unpacked = self.unpack(source, self.size).ok_or_else(|| {
            let method = String::from_utf8_lossy(&self.method).into_owned();
            Error::unsupported_method(format!("unknown compression method -{method}-"))
        })?;
        let verified = Crc16Reader::new(unpacked, self.size, self.crc);
        Ok(match self.data_fork {
            Some(len) => Box::new(DataForkReader::new(verified, len)),
            None => Box::new(verified),
        })
    }
}

/// What users get to see of a member.
fn describe(header: &Header, names: &NameCodec) -> Entry {
    const TYPE: u32 = 0o170_000;
    const LINK: u32 = 0o120_000;
    let file_type = header.unix_mode.map(|mode| mode & TYPE);
    let is_link = header.method == *b"lhd" && file_type == Some(LINK);
    let mut name = names.path(header, is_link);
    // LhA for the Amiga stores directories as empty files without a name.
    let is_directory = header.method == *b"lhd" || header.size == 0 && name.path.ends_with('/');
    let kind = match name.target.take() {
        Some(target) => EntryKind::Symlink { target },
        None if is_directory => EntryKind::Directory,
        None => EntryKind::File,
    };
    name.path.truncate(name.path.trim_end_matches('/').len());
    if name.path.is_empty() && !is_directory {
        name.path = "unnamed".into();
    }
    let is_file = kind.is_file();
    let method = is_file.then(|| match codec(header) {
        Some(Codec::Store) => "Store".into(),
        Some(_) if is_lhark(header) => "LHARK LH7".into(),
        _ => String::from_utf8_lossy(&header.method).to_uppercase(),
    });
    Entry {
        index: 0,
        path: name.path,
        meta: Metadata {
            kind,
            modified: header.modified,
            accessed: header.accessed,
            created: header.created,
            unix_mode: header.unix_mode.map(|mode| mode & 0o7777),
            dos_attributes: header.dos_attributes,
            uid: header.uid,
            gid: header.gid,
            user: names.text(header, &header.user),
            group: names.text(header, &header.group),
            comment: names.text(header, &header.comment),
        },
        size: Some(if is_file { header.size } else { 0 }),
        packed_size: Some(header.packed_size),
        crc32: None,
        method,
        encrypted: false,
        raw_path: name.raw,
    }
}

impl ArchiveReader for LzhReader {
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
        let Shared {
            source,
            members,
            entries,
            ..
        } = &*self.0;
        for (entry, member) in entries.iter().zip(members) {
            if !selection.contains(entry.index) {
                continue;
            }
            ctx.check_cancelled()?;
            let data = if entry.is_file() {
                member.open(source)
            } else {
                Ok(Box::new(io::empty()) as Box<dyn Read>)
            };
            if deliver(sink, entry, data)? == Flow::Stop {
                break;
            }
        }
        Ok(())
    }

    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        Some(Box::new(LzhReader(Arc::clone(&self.0))))
    }

    fn read_raw(
        &mut self,
        keep: &Selection,
        ctx: &Ctx,
        sink: &mut dyn FnMut(&Entry, RawEntry) -> Result<()>,
    ) -> Result<Selection> {
        let Shared {
            source,
            members,
            entries,
            ..
        } = &*self.0;
        let mut others = Vec::new();
        for (entry, member) in entries.iter().zip(members) {
            if !keep.contains(entry.index) {
                continue;
            }
            ctx.check_cancelled()?;
            match member.crc {
                Some(crc) if entry.is_file() && member.portable => {
                    let payload = PackedMember {
                        method: member.method,
                        size: member.size,
                        crc,
                        data: source.slice(member.data, member.packed_size)?,
                    };
                    let raw = RawEntry {
                        format: super::FORMAT.id,
                        size: entry.size,
                        payload: Box::new(payload),
                    };
                    sink(entry, raw)?;
                }
                _ => others.push(entry.index),
            }
        }
        Ok(others.into_iter().collect())
    }
}
