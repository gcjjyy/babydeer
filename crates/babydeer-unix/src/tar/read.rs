//! What the entries of an archive are.

use std::{io::Read, sync::Arc};

use babydeer_core::{
    Ctx, Entry, EntryKind, Error, Metadata, Result,
    mapped::Extents,
    source::{SharedSource, SourceExt},
    time,
    writer::RawEntry,
};

use crate::sequence::{Input, Place, Scan, Text, Walker};

use super::{
    header::{BLOCK_LEN, Dialect, is_marked_header},
    scan::{Member, Scanner},
};

/// An entry on its way into another archive, with everything that the usual attributes
/// cannot express.
pub(super) struct RawMember {
    input: Input,
    place: Place,
    lenient: bool,
}

pub(super) const RAW_FORMAT: &str = "tar";

impl RawMember {
    pub fn read(&self, ctx: &Ctx) -> Result<Member> {
        Scanner::again(&self.input, self.lenient, self.place, ctx)
    }

    pub fn source(&self) -> SharedSource {
        self.input.source()
    }
}

impl Scan for Scanner {
    type Member = Member;

    const HEADER_LEN: usize = BLOCK_LEN;

    fn is_header(bytes: &[u8]) -> bool {
        is_marked_header(bytes)
    }

    fn new(walker: Walker) -> Self {
        Scanner::begin(walker)
    }

    fn walker(&self) -> &Walker {
        &self.walker
    }

    fn walker_mut(&mut self) -> &mut Walker {
        &mut self.walker
    }

    fn member(&mut self, ctx: &Ctx) -> Result<Option<Member>> {
        self.read_member(ctx)
    }

    fn variant(&self, first: &Member) -> &'static str {
        match first.header.dialect() {
            Dialect::Gnu => "GNU",
            Dialect::Star => "star",
            Dialect::Posix if self.has_records => "PAX",
            Dialect::Posix => "ustar",
            Dialect::Old => "v7",
        }
    }

    /// Git stores the number of a commit there. GNU tar calls it the label of a volume.
    fn comment(&self) -> Option<&[u8]> {
        let label = self.global("GNU.volume.label");
        let comment = self.global("comment").or(label);
        comment.or(self.label.as_deref())
    }

    fn place(member: &Member) -> Place {
        let is_file = !matches!(member.header.kind(), b'1'..=b'6' | b'D' | b'M' | b'S');
        Place {
            start: member.start,
            data: member.data,
            stored: member.stored,
            is_simple: is_file && member.map.is_none() && !member.has_unknown_map(),
        }
    }

    fn describe(member: &Member) -> Entry {
        let header = &member.header;
        let target = String::new();
        let kind = match header.kind() {
            b'1' => EntryKind::Hardlink { target },
            b'2' => EntryKind::Symlink { target },
            b'3' | b'4' | b'6' => EntryKind::Special,
            b'5' | b'D' => EntryKind::Directory,
            _ => EntryKind::File,
        };
        let text = |key, field: &[u8]| {
            let text = member.value(key).unwrap_or(field);
            (!text.is_empty()).then(|| String::from_utf8_lossy(text).into_owned())
        };
        Entry {
            size: match &member.map {
                _ if !kind.is_file() => None,
                Some(map) => Some(map.size),
                None => Some(member.stored),
            },
            meta: Metadata {
                kind,
                modified: member
                    .time("mtime")
                    .or_else(|| header.modified().and_then(time::from_unix)),
                accessed: member
                    .time("atime")
                    .or_else(|| header.accessed().and_then(time::from_unix)),
                created: member.time("LIBARCHIVE.creationtime"),
                unix_mode: header.mode().map(|mode| mode & 0o7777),
                uid: member.number("uid").or_else(|| header.user_id()),
                gid: member.number("gid").or_else(|| header.group_id()),
                user: text("uname", header.user()),
                group: text("gname", header.group()),
                ..Metadata::default()
            },
            ..Entry::default()
        }
    }

    fn name(member: &Member) -> &Text {
        &member.name
    }

    fn target(member: &Member) -> Option<&Text> {
        Some(&member.link)
    }

    fn content(member: &Member, source: SharedSource) -> Result<Box<dyn Read>> {
        let kind = member.header.kind();
        if kind == b'M' {
            return Err(Error::unsupported_method(
                "the file begins in another volume of the archive",
            ));
        }
        Ok(Box::new(match &member.map {
            Some(map) => {
                let file: SharedSource = Arc::new(Extents::new(source, map.pieces(member.data))?);
                file.cursor()
            }
            None if member.has_unknown_map() => {
                return Err(Error::unsupported_method(
                    "this kind of sparse file is not supported",
                ));
            }
            None => source.cursor_at(member.data, member.stored),
        }))
    }

    /// Everything can be taken over, including devices and attributes that are unknown
    /// here.
    fn raw(input: &Input, lenient: bool, entry: &Entry, place: Place) -> Option<RawEntry> {
        let raw = RawMember {
            input: input.clone(),
            place,
            lenient,
        };
        Some(RawEntry {
            format: RAW_FORMAT,
            size: entry.size,
            payload: Box::new(raw),
        })
    }
}
