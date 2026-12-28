//! ZOO archives, popular on Unix, VMS and the Amiga around 1990.
//!
//! Numbers are little-endian. An archive starts with
//!
//! ```text
//! 0   text for people, usually "ZOO 2.10 Archive." 1a
//! 20  dc a7 c4 fd
//! 24  offset of the first member u32, and the same negated
//! 32  version needed
//! 34  only if the first member does not begin here:
//!     type u8, offset u32 and size u16 of the comment, version settings u8
//! ```
//!
//! Each member has the offset of the next one. The last one has none and stands for
//! the end.
//!
//! ```text
//! 0   dc a7 c4 fd
//! 4   type: 1, or 2 if there are the fields from 51 on
//! 5   method: 0 stored, 1 LZW, 2 the method `-lh5-` of LHA
//! 6   offset of the next member u32
//! 10  offset of the data u32
//! 14  MS-DOS date and time
//! 18  CRC-16 of the content
//! 20  size u32, packed size u32
//! 28  version needed
//! 30  1 if the member was deleted
//! 32  offset u32 and size u16 of the comment
//! 38  short name, 13 bytes, ends with a zero byte
//! 51  size of the variable part u16
//! 53  time zone in quarters of an hour west of UTC, 127 if unknown
//! 54  CRC-16 of the member with zeros in this place
//! 56  variable part: sizes of the long name and the folder u8, both of them,
//!     system u16, attributes u24, version flags u8, version u16
//! ```
//!
//! An archive can keep earlier versions of a file. They are left out here.
//!
//! The source is zoo 2.10 by Rahul Dhesi, which its author gave to the public domain.

use std::{
    collections::{HashMap, HashSet},
    io::Read,
    sync::Arc,
};

use babydeer_codecs::{
    crc16::{Crc16Reader, crc16},
    lzh::{BlockFormat, Decoder, Method},
};
use babydeer_core::{
    charset::NameDecoder,
    ctx::Ctx,
    entry::{ArchiveInfo, Entry, Metadata},
    error::{Error, Result},
    format::{Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe},
    reader::ArchiveReader,
    source::{SharedSource, SourceExt},
    time::{self, Timestamp},
};

use crate::{
    fields::Fields,
    members::{MemberReader, Members},
    peek::Peeker,
    scan::{self, Budget, Signature},
    unpack::{Lzw, LzwFormat, Unpacked},
};

static FORMAT: FormatInfo = FormatInfo {
    id: "zoo",
    name: "ZOO",
    extensions: &["zoo"],
    mime_types: &["application/x-zoo"],
    write: None,
};

const TAG: [u8; 4] = [0xdc, 0xa7, 0xc4, 0xfd];
const TAG_OFFSET: usize = 20;

/// Size of a member without and with the additional fields.
const SHORT_LEN: usize = 51;
const LONG_LEN: usize = 56;

#[derive(Debug)]
pub(crate) struct Zoo;

impl FormatHandler for Zoo {
    fn formats(&self) -> &'static [FormatInfo] {
        std::slice::from_ref(&FORMAT)
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        probe
            .has_at(TAG_OFFSET, &TAG)
            .then_some((&FORMAT, Confidence::CERTAIN))
    }

    fn open(
        &self,
        _format: &'static FormatInfo,
        input: Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        open(input, options, ctx)
    }

    fn embedded_magic(&self) -> &'static [&'static [u8]] {
        &[&TAG]
    }

    fn embedded_magic_offset(&self) -> usize {
        TAG_OFFSET
    }
}

#[derive(Debug)]
struct Member {
    method: u8,
    next: u32,
    data: u32,
    modified: Option<Timestamp>,
    crc: u16,
    size: u32,
    packed_size: u32,
    is_deleted: bool,
    comment: (u32, u16),
    path: Vec<u8>,
    unix_mode: Option<u32>,
    version: u16,
}

fn text(bytes: &[u8]) -> &[u8] {
    bytes.split(|&c| c == 0).next().unwrap_or(bytes)
}

fn read_member(file: &mut Peeker, offset: u64) -> Result<Member> {
    let bytes = file.get(offset, SHORT_LEN)?;
    if !bytes.starts_with(&TAG) {
        return Err(Error::corrupt("there is no header where one should be"));
    }
    let has_more = bytes[4] == 2;
    let len = if has_more {
        let bytes = file.get(offset, LONG_LEN)?;
        LONG_LEN + usize::from(u16::from_le_bytes([bytes[51], bytes[52]]))
    } else {
        SHORT_LEN
    };
    let bytes = file.get(offset, len)?;
    if has_more {
        let (start, rest) = bytes.split_at(54);
        let (stored, rest) = rest.split_at(2);
        let actual = crc16(&[start, &[0, 0], rest].concat());
        if stored != actual.to_le_bytes() {
            return Err(Error::corrupt("a header has the wrong checksum"));
        }
    }
    parse_member(bytes, has_more).ok_or_else(|| Error::corrupt("a header is incomplete"))
}

fn parse_member(bytes: &[u8], has_more: bool) -> Option<Member> {
    let mut fields = Fields(bytes);
    fields.bytes(5)?;
    let method = fields.u8()?;
    let (next, data) = (fields.u32()?, fields.u32()?);
    let (date, time) = (fields.u16()?, fields.u16()?);
    let crc = fields.u16()?;
    let (size, packed_size) = (fields.u32()?, fields.u32()?);
    fields.u16()?;
    let is_deleted = fields.u8()? != 0;
    fields.u8()?;
    let comment = (fields.u32()?, fields.u16()?);
    let mut member = Member {
        method,
        next,
        data,
        modified: time::from_dos(date, time),
        crc,
        size,
        packed_size,
        is_deleted,
        comment,
        path: text(fields.bytes(13)?).to_vec(),
        unix_mode: None,
        version: 0,
    };
    if has_more {
        fields.u16()?;
        let zone = fields.u8()?.cast_signed();
        fields.u16()?;
        if zone != 127
            && let Ok(zone) = jiff::tz::Offset::from_seconds(i32::from(zone) * -15 * 60)
        {
            member.modified = time::from_dos_in(date, time, &zone.to_time_zone());
        }
        // Older programs wrote only a part of the following.
        let _ = parse_details(&mut member, fields);
    }
    Some(member)
}

fn parse_details(member: &mut Member, mut fields: Fields<'_>) -> Option<()> {
    let (name_len, folder_len) = (fields.u8()?, fields.u8()?);
    let name = text(fields.bytes(name_len.into())?);
    if !name.is_empty() {
        member.path = name.to_vec();
    }
    let folder = text(fields.bytes(folder_len.into())?);
    if !folder.is_empty() {
        let slash: &[u8] = if folder.ends_with(b"/") { b"" } else { b"/" };
        member.path = [folder, slash, &member.path].concat();
    }
    fields.u16()?;
    let [a, b, c] = fields.array()?;
    let attributes = u32::from_le_bytes([a, b, c, 0]);
    if attributes >> 22 == 1 {
        member.unix_mode = Some(attributes & 0o777);
    }
    fields.u8()?;
    member.version = fields.u16()?;
    Some(())
}

/// Find all members. Returns whether something is wrong with the archive.
fn read_members(
    file: &mut Peeker,
    lenient: bool,
    ctx: &Ctx,
    members: &mut Vec<Member>,
) -> Result<bool> {
    let size = file.source().size();
    let start = file.get(0, 34)?;
    let number = |at: usize| u32::from_le_bytes([0, 1, 2, 3].map(|i| start[at + i]));
    let (first, negated) = (number(24), number(28));
    let mut at = first;
    if first.wrapping_neg() != negated {
        if !lenient {
            return Err(Error::corrupt("the header of the archive is damaged"));
        }
        // One of both is probably right.
        at = if first < negated.wrapping_neg() {
            first
        } else {
            negated.wrapping_neg()
        };
    }
    let mut damaged = first.wrapping_neg() != negated;
    let mut at = u64::from(at);
    let mut seen = HashSet::new();
    // Where to look for the next member if the place of it is lost.
    let mut behind = TAG_OFFSET as u64 + 4;
    let mut budget = Budget::new(size);
    loop {
        ctx.check_cancelled()?;
        let problem = match read_member(file, at) {
            Ok(member) if member.next == 0 => return Ok(damaged),
            Ok(member) if seen.insert(at) => {
                let end = u64::from(member.data) + u64::from(member.packed_size);
                behind = at + SHORT_LEN as u64;
                if end <= size {
                    behind = behind.max(end);
                }
                at = member.next.into();
                members.push(member);
                ctx.limits().check_entries(members.len() as u64)?;
                continue;
            }
            Ok(_) => Error::corrupt("the list of files goes round in circles"),
            Err(e) => e,
        };
        if !lenient {
            return Err(problem);
        }
        damaged = true;
        let signature = Signature {
            len: TAG.len(),
            is_candidate: |bytes| bytes == TAG,
        };
        let found = scan::find(
            file,
            behind..size,
            &signature,
            &mut budget,
            ctx,
            |file, at| {
                let member = read_member(file, at);
                !seen.contains(&at) && member.is_ok()
            },
        )?;
        match found {
            Some(found) => at = found,
            None => return Ok(true),
        }
    }
}

struct Data {
    source: SharedSource,
    members: Vec<Member>,
}

fn open(input: Input, options: &OpenOptions, ctx: &Ctx) -> Result<Box<dyn ArchiveReader>> {
    let mut file = Peeker::new(Arc::clone(&input.source));
    let mut members = Vec::new();
    let damaged = read_members(&mut file, options.lenient, ctx, &mut members)?;

    members.retain(|member| !member.is_deleted);
    let mut latest: HashMap<&[u8], u16> = HashMap::new();
    for member in &members {
        let version = latest.entry(&member.path).or_default();
        *version = member.version.max(*version);
    }
    let latest: Vec<bool> = members
        .iter()
        .map(|member| latest.get(&member.path[..]) == Some(&member.version))
        .collect();
    let count = latest.iter().filter(|latest| !**latest).count();
    if count > 0 {
        let message = format!("{count} earlier versions of files are left out");
        ctx.warn("skipped_old_versions", message, None);
    }
    let mut latest = latest.into_iter();
    members.retain(|_| latest.next() == Some(true));

    let mut read_comment = |(offset, len): (u32, u16)| {
        if len == 0 {
            return Vec::new();
        }
        let comment = file.get(offset.into(), len.into());
        comment.map_or(Vec::new(), |comment| text(comment).to_vec())
    };
    let comments: Vec<_> = members.iter().map(|m| read_comment(m.comment)).collect();
    let start = input.source.read_up_to_at(24, 17)?;
    let comment = match start[..] {
        [a, b, 0, 0, _, _, _, _, _, _, _, o0, o1, o2, o3, l0, l1]
            if u16::from_le_bytes([a, b]) > 34 =>
        {
            read_comment((
                u32::from_le_bytes([o0, o1, o2, o3]),
                u16::from_le_bytes([l0, l1]),
            ))
        }
        _ => Vec::new(),
    };

    let texts = members.iter().map(|member| &member.path);
    let texts = texts.chain(&comments).chain([&comment]).map(Vec::as_slice);
    let names = NameDecoder::new(texts, options.encoding, options.locale.as_deref());
    let decode = |bytes: &[u8]| (!bytes.is_empty()).then(|| names.decode(bytes));
    let entries: Vec<Entry> = members
        .iter()
        .zip(&comments)
        .enumerate()
        .map(|(index, (member, comment))| Entry {
            index,
            path: decode(&member.path).unwrap_or_else(|| "unnamed".into()),
            meta: Metadata {
                modified: member.modified,
                unix_mode: member.unix_mode,
                comment: decode(comment),
                ..Metadata::default()
            },
            size: Some(member.size.into()),
            packed_size: Some(member.packed_size.into()),
            method: Some(match member.method {
                0 => "Store".into(),
                1 => "LZW".into(),
                2 => "LZH".into(),
                other => format!("Method {other}"),
            }),
            raw_path: (!member.path.is_ascii()).then(|| member.path.clone()),
            ..Entry::default()
        })
        .collect();
    let info = ArchiveInfo {
        comment: decode(&comment),
        name_encoding: entries
            .iter()
            .any(|entry| entry.raw_path.is_some())
            .then(|| names.code_page().label()),
        damaged,
        ..ArchiveInfo::default()
    };
    let data = Data {
        source: input.source,
        members,
    };
    Ok(Box::new(MemberReader::new(info, entries, data)))
}

impl Members for Data {
    fn open<'a>(&'a self, entry: &Entry, _ctx: &'a Ctx) -> Result<Box<dyn Read + 'a>> {
        let Some(member) = self.members.get(entry.index) else {
            return Err(Error::internal("an entry without a member"));
        };
        let packed = self
            .source
            .cursor_at(member.data.into(), member.packed_size.into());
        let size = u64::from(member.size);
        let unpacked: Box<dyn Read> = match member.method {
            0 => Box::new(packed),
            1 => {
                let format = LzwFormat {
                    max_bits: 13,
                    has_end: true,
                    in_groups: false,
                };
                Box::new(Unpacked::new(Lzw::new(packed, format)))
            }
            2 => Box::new(Decoder::new(Method::Blocks(BlockFormat::ZOO), packed, size)),
            other => {
                let message = format!("unknown compression method {other} of ZOO");
                return Err(Error::unsupported_method(message));
            }
        };
        Ok(Box::new(Crc16Reader::new(unpacked, size, Some(member.crc))))
    }
}
