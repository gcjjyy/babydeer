//! BlakHole archives (`.bh`), written by the ZipTV components for Delphi and the programs
//! that used them.
//!
//! There is no published description. This one was read off a public sample
//! (<https://www.dan.info/sampledata/>); it is a simplified ZIP. The archive consists of
//! nothing but members (numbers are little-endian):
//!
//! ```text
//! 0   "BH" 05 07
//! 4   size of the header with the name u16
//! 6   size of the header without the name: 37
//! 7   unknown
//! 9   flags
//! 10  method: 8 for Deflate
//! 11  MS-DOS time and date
//! 15  packed size u32, size u32
//! 23  CRC-32 of the content
//! 27  MS-DOS attributes u16
//! 29  unknown
//! 33  length of the name u16
//! 35  unknown
//! 37  name
//! ```
//!
//! The programs also had encryption and a second method, of which there are no samples.
//! Members with flags or other methods are listed but not unpacked.

use std::{io::Read, sync::Arc};

use babydeer_core::{
    charset::NameDecoder,
    ctx::Ctx,
    entry::{ArchiveInfo, Entry, EntryKind, Metadata},
    error::{Error, Result},
    format::{Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe},
    reader::{ArchiveReader, VerifyingReader},
    source::{SharedSource, SourceExt},
    time,
};
use flate2::read::DeflateDecoder;

use crate::{
    fields::Fields,
    members::{MemberReader, Members},
    peek::Peeker,
    scan::{self, Budget, Signature},
};

static FORMAT: FormatInfo = FormatInfo {
    id: "bh",
    name: "BlakHole",
    extensions: &["bh"],
    mime_types: &["application/x-bh"],
    write: None,
};

const MAGIC: [u8; 4] = [b'B', b'H', 5, 7];
const FIXED_LEN: usize = 37;
const DIRECTORY: u16 = 0x10;

#[derive(Debug)]
pub(crate) struct Bh;

impl FormatHandler for Bh {
    fn formats(&self) -> &'static [FormatInfo] {
        std::slice::from_ref(&FORMAT)
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        let is_ours = probe.starts_with(&MAGIC) && probe.has_at(6, &[FIXED_LEN as u8]);
        is_ours.then_some((&FORMAT, Confidence::CERTAIN))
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
        &[&MAGIC]
    }
}

#[derive(Debug)]
struct Member {
    flags: u8,
    method: u8,
    time: (u16, u16),
    packed_size: u32,
    size: u32,
    crc: u32,
    attributes: u16,
    name: Vec<u8>,
    /// Where the data is.
    data: u64,
}

fn read_member(file: &mut Peeker, offset: u64) -> Result<Member> {
    let fixed = file.get(offset, FIXED_LEN)?;
    if !fixed.starts_with(&MAGIC) || usize::from(fixed[6]) != FIXED_LEN {
        return Err(Error::corrupt("there is no header where one should be"));
    }
    let len = usize::from(u16::from_le_bytes([fixed[4], fixed[5]]));
    let name_len = usize::from(u16::from_le_bytes([fixed[33], fixed[34]]));
    if len < FIXED_LEN + name_len || name_len == 0 {
        return Err(Error::corrupt("a header has an invalid size"));
    }
    let member = parse(file.get(offset, len)?, name_len, offset + len as u64);
    member.ok_or_else(|| Error::corrupt("a header is incomplete"))
}

fn parse(bytes: &[u8], name_len: usize, data: u64) -> Option<Member> {
    let mut fields = Fields(bytes);
    fields.bytes(9)?;
    let (flags, method) = (fields.u8()?, fields.u8()?);
    let (time, date) = (fields.u16()?, fields.u16()?);
    let (packed_size, size, crc) = (fields.u32()?, fields.u32()?, fields.u32()?);
    let attributes = fields.u16()?;
    fields.bytes(8)?;
    Some(Member {
        flags,
        method,
        time: (date, time),
        packed_size,
        size,
        crc,
        attributes,
        name: fields.bytes(name_len)?.to_vec(),
        data,
    })
}

struct Data {
    source: SharedSource,
    members: Vec<Member>,
}

fn open(input: Input, options: &OpenOptions, ctx: &Ctx) -> Result<Box<dyn ArchiveReader>> {
    let size = input.source.size();
    let mut file = Peeker::new(Arc::clone(&input.source));
    let mut budget = Budget::new(size);
    let mut members: Vec<Member> = Vec::new();
    let mut damaged = false;
    let mut at = 0;
    while at < size {
        ctx.check_cancelled()?;
        let problem = match read_member(&mut file, at) {
            Ok(member) => {
                let end = member.data + u64::from(member.packed_size);
                let is_complete = end <= size;
                if is_complete || options.lenient {
                    members.push(member);
                    ctx.limits().check_entries(members.len() as u64)?;
                }
                if is_complete {
                    at = end;
                    continue;
                }
                Error::truncated("the data of the last file is incomplete")
            }
            Err(e) => e,
        };
        if !options.lenient {
            return Err(problem);
        }
        damaged = true;
        let signature = Signature {
            len: MAGIC.len(),
            is_candidate: |bytes| bytes == MAGIC,
        };
        let from = members.last().map_or(0, |last| last.data).max(1);
        let from = if from < at { from } else { at + 1 };
        let last = members.last().map_or(0, |last| last.data);
        let range = from.max(last)..size;
        let found = scan::find(
            &mut file,
            range,
            &signature,
            &mut budget,
            ctx,
            |file, at| read_member(file, at).is_ok(),
        )?;
        match found {
            Some(found) => at = found,
            None => break,
        }
    }

    let names = members.iter().map(|member| &member.name[..]);
    let names = NameDecoder::new(names, options.encoding, options.locale.as_deref());
    let entries: Vec<Entry> = members
        .iter()
        .enumerate()
        .map(|(index, member)| {
            let path = names.decode_windows_path(&member.name);
            let is_folder = path.ends_with('/') || member.attributes & DIRECTORY != 0;
            Entry {
                index,
                path: path.trim_end_matches('/').to_owned(),
                meta: Metadata {
                    kind: if is_folder {
                        EntryKind::Directory
                    } else {
                        EntryKind::File
                    },
                    modified: time::from_dos(member.time.0, member.time.1),
                    dos_attributes: Some(member.attributes.into()),
                    ..Metadata::default()
                },
                size: Some(member.size.into()),
                packed_size: Some(member.packed_size.into()),
                crc32: (!is_folder).then_some(member.crc),
                method: Some(match member.method {
                    0 => "Store".into(),
                    8 => "Deflate".into(),
                    other => format!("Method {other}"),
                }),
                raw_path: (!member.name.is_ascii()).then(|| member.name.clone()),
                ..Entry::default()
            }
        })
        .collect();
    let info = ArchiveInfo {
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
        if member.flags != 0 {
            let message = "the file uses a feature of BlakHole that is not known";
            return Err(Error::unsupported_method(message));
        }
        let packed = self
            .source
            .cursor_at(member.data, member.packed_size.into());
        let unpacked: Box<dyn Read> = match member.method {
            // As in ZIP. The checksum tells if this is wrong.
            0 if member.size == member.packed_size => Box::new(packed),
            8 => Box::new(DeflateDecoder::new(packed)),
            other => {
                let message = format!("unknown compression method {other} of BlakHole");
                return Err(Error::unsupported_method(message));
            }
        };
        Ok(Box::new(VerifyingReader::new(
            unpacked,
            Some(member.size.into()),
            Some(member.crc),
        )))
    }
}
