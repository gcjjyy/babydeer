//! HA 0.999p, as written by Harri Hirvola's archiver for Linux and DOS.
//!
//! "HA", a little-endian u16 file count, then independent members. A header
//! contains the version and method in one byte, four little-endian u32s,
//! two zero-terminated strings and a length-prefixed machine-specific field.
//! There is no marker between members to search for after a broken header.
//! See the [fixtures](../../tests/fixtures/ha/README.md) for examples.

mod arithmetic;
mod asc;
mod hsc;

use babydeer_core::{
    ArchiveInfo, Ctx, Entry, EntryKind, Error, Metadata, Result,
    charset::NameDecoder,
    format::{Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe},
    reader::{ArchiveReader, VerifyingReader},
    source::{SharedSource, SourceExt},
    time,
};
use std::{io::Read, sync::Arc};

use crate::{
    fields::Fields,
    members::{MemberReader, Members},
    peek::Peeker,
    unpack::Unpacked,
};

static FORMAT: FormatInfo = FormatInfo {
    id: "ha",
    name: "HA",
    extensions: &["ha"],
    mime_types: &["application/x-ha"],
    write: None,
};

#[derive(Debug)]
pub(crate) struct Ha;

impl FormatHandler for Ha {
    fn formats(&self) -> &'static [FormatInfo] {
        std::slice::from_ref(&FORMAT)
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        let mut head = Fields(probe.head);
        if head.bytes(2)? != b"HA" {
            return None;
        }
        match head.u16()? {
            0 if probe.source.size() == 4 => Some((&FORMAT, Confidence::WEAK)),
            0 => None,
            _ if matches!(head.u8()? >> 4, 1 | 2) => Some((&FORMAT, Confidence::WEAK)),
            _ => None,
        }
    }

    fn open(
        &self,
        _: &'static FormatInfo,
        input: Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        let mut file = Peeker::new(Arc::clone(&input.source));
        let count = Fields(file.get(2, 2)?).u16().ok_or_else(incomplete)?;
        let mut at = 4;
        let mut members = Vec::new();
        let mut damaged = false;
        for _ in 0..count {
            ctx.check_cancelled()?;
            ctx.limits().check_entries(members.len() as u64 + 1)?;
            let member = match read_member(&mut file, at) {
                Err(e) if options.lenient && !members.is_empty() && !e.is_fatal() => {
                    damaged = true;
                    break;
                }
                other => other?,
            };
            at = member
                .at
                .checked_add(u64::from(member.packed))
                .ok_or_else(incomplete)?;
            members.push(member);
            if at > input.source.size() {
                if !options.lenient {
                    return Err(incomplete());
                }
                damaged = true;
                break;
            }
        }
        let names = NameDecoder::new(
            members.iter().map(|m| m.path.as_slice()),
            options.encoding,
            options.locale.as_deref(),
        );
        let entries: Vec<_> = members
            .iter_mut()
            .enumerate()
            .map(|(index, member)| {
                let directory = member.method == 14;
                let path = names.decode_windows_path(&member.path);
                Entry {
                    index,
                    path,
                    raw_path: (!member.path.is_ascii()).then(|| std::mem::take(&mut member.path)),
                    meta: std::mem::take(&mut member.meta),
                    size: Some(member.size.into()),
                    packed_size: Some(member.packed.into()),
                    crc32: (!directory).then_some(member.crc),
                    method: match member.method {
                        0 => Some("Store".into()),
                        1 => Some("ASC".into()),
                        2 => Some("HSC".into()),
                        14 => None,
                        15 => Some("Special".into()),
                        method => Some(format!("Method {method}")),
                    },
                    ..Entry::default()
                }
            })
            .collect();
        let info = ArchiveInfo {
            name_encoding: entries
                .iter()
                .any(|e| e.raw_path.is_some())
                .then(|| names.code_page().label()),
            damaged,
            trailing_data: at < input.source.size(),
            ..ArchiveInfo::default()
        };
        Ok(Box::new(MemberReader::new(
            info,
            entries,
            Data {
                source: input.source,
                members,
            },
        )))
    }
}

struct Member {
    at: u64,
    method: u8,
    size: u32,
    packed: u32,
    crc: u32,
    path: Vec<u8>,
    meta: Metadata,
}

fn incomplete() -> Error {
    Error::truncated("incomplete HA member")
}

fn string<'a>(fields: &mut Fields<'a>) -> Result<&'a [u8]> {
    let len = fields
        .0
        .iter()
        .position(|&b| b == 0)
        .ok_or_else(incomplete)?;
    let text = fields.bytes(len).ok_or_else(incomplete)?;
    fields.u8().ok_or_else(incomplete)?;
    Ok(text)
}

fn read_member(file: &mut Peeker, offset: u64) -> Result<Member> {
    let len = file.source().size().saturating_sub(offset).min(4096) as usize;
    let mut fields = Fields(file.get(offset, len)?);
    let version = fields.u8().ok_or_else(incomplete)?;
    if !matches!(version >> 4, 1 | 2) {
        return Err(Error::unsupported_format("unknown HA header version"));
    }
    let method = version & 15;
    let packed = fields.u32().ok_or_else(incomplete)?;
    let size = fields.u32().ok_or_else(incomplete)?;
    let crc = fields.u32().ok_or_else(incomplete)?;
    let modified = time::from_unix(i64::from(fields.u32().ok_or_else(incomplete)?));
    let directory = string(&mut fields)?;
    let name = string(&mut fields)?;
    if name.is_empty() || method == 14 && (packed != 0 || size != 0) {
        return Err(Error::corrupt("invalid HA member header"));
    }
    let mut path: Vec<u8> = directory
        .iter()
        .map(|&b| if b == 255 { b'/' } else { b })
        .collect();
    if !path.is_empty() && !path.ends_with(b"/") {
        path.push(b'/');
    }
    path.extend(name);
    let extra = usize::from(fields.u8().ok_or_else(incomplete)?);
    let mut machine = Fields(fields.bytes(extra).ok_or_else(incomplete)?);
    let mut meta = Metadata {
        modified,
        kind: if method == 14 {
            EntryKind::Directory
        } else {
            EntryKind::File
        },
        ..Metadata::default()
    };
    match machine.u8() {
        Some(1) => meta.dos_attributes = machine.u8().map(u32::from),
        Some(2) => {
            meta.unix_mode = machine.u16().map(|mode| u32::from(mode & 0o7777));
            meta.uid = machine.u16().map(u32::from);
            meta.gid = machine.u16().map(u32::from);
        }
        _ => {}
    }
    let at = offset + (len - fields.0.len()) as u64;
    Ok(Member {
        at,
        method,
        size,
        packed,
        crc,
        path,
        meta,
    })
}

struct Data {
    source: SharedSource,
    members: Vec<Member>,
}

impl Members for Data {
    fn open<'a>(&'a self, entry: &Entry, ctx: &'a Ctx) -> Result<Box<dyn Read + 'a>> {
        let member = self
            .members
            .get(entry.index)
            .ok_or_else(|| Error::internal("missing HA member"))?;
        let data = self.source.cursor_at(member.at, member.packed.into());
        let reader: Box<dyn Read> = match member.method {
            0 if member.packed == member.size => Box::new(data),
            0 => return Err(Error::corrupt("inconsistent stored HA sizes")),
            1 => {
                ctx.limits().check_decoder_memory(64 << 10)?;
                Box::new(Unpacked::new(asc::Asc::new(data)?))
            }
            2 => {
                ctx.limits().check_decoder_memory(3 << 20)?;
                Box::new(Unpacked::new(hsc::Hsc::new(data)?))
            }
            15 => return Err(Error::unsupported_method("HA special file")),
            method => {
                return Err(Error::unsupported_method(format!(
                    "unknown HA method {method}"
                )));
            }
        };
        Ok(Box::new(VerifyingReader::new(
            reader,
            entry.size,
            entry.crc32,
        )))
    }
}
