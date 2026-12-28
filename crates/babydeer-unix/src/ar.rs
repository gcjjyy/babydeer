//! ar, the archives of static libraries and Debian packages.
//!
//! After `!<arch>` and a line feed the members follow one after the other. Each has a
//! header of 60 bytes with text in columns, then its content, and a line feed if that has
//! an odd length:
//!
//! ```text
//! name (16)  modified (12)  owner (6)  group (6)  mode (8, octal)  size (10)  "`\n"
//! ```
//!
//! There are several ways to store names that are longer than 16 bytes:
//!
//! * GNU and System V collect them in a member called `//`. Headers refer to them with
//!   their position in it, like `/123`. Short names end with a slash.
//! * Microsoft does the same in `.lib` files, only that names end with a zero in there.
//! * BSD puts them in front of the content. The header only has the length: `#1/20`.
//!
//! The first members are tables of the symbols in a library (`/`, `/SYM64/`, `__.SYMDEF`).
//! These are not files and left out.

use std::io::Read;

use babydeer_core::{
    Ctx, Entry, EntryKind, Error, Metadata, Result,
    source::{SharedSource, SourceExt},
    time,
};

use crate::sequence::{Place, Scan, SequenceReader, Text, Walker};

pub(crate) type ArReader = SequenceReader<Scanner>;

pub(crate) const MAGIC: &[u8; 8] = b"!<arch>\n";
/// Archives that only have the names of files.
pub(crate) const THIN_MAGIC: &[u8; 8] = b"!<thin>\n";

const HEADER_LEN: usize = 60;
/// Tables of long names must not be larger than this.
const MAX_NAMES_LEN: u64 = 64 << 20;
/// Names in front of the content must not be longer than this.
const MAX_NAME_LEN: u64 = 64 << 10;

struct Header {
    name: Vec<u8>,
    modified: Option<u64>,
    uid: Option<u64>,
    gid: Option<u64>,
    mode: Option<u64>,
    size: u64,
}

impl Header {
    fn parse(head: &[u8]) -> Option<Header> {
        let head: &[u8; HEADER_LEN] = head.first_chunk()?;
        if !head.ends_with(b"`\n") {
            return None;
        }
        Some(Header {
            name: head[..16].trim_ascii_end().to_vec(),
            modified: number(&head[16..28], 10)?,
            uid: number(&head[28..34], 10)?,
            gid: number(&head[34..40], 10)?,
            mode: number(&head[40..48], 8)?,
            size: number(&head[48..58], 10)??,
        })
    }
}

/// Read a number that may be missing. Returns `None` if there is something else.
fn number(field: &[u8], radix: u32) -> Option<Option<u64>> {
    let digits = field.trim_ascii();
    if digits.is_empty() {
        return Some(None);
    }
    // Some programs write negative numbers, which mean nothing.
    if digits.starts_with(b"-") {
        return Some(None);
    }
    let value = digits.iter().try_fold(0u64, |value, digit| {
        let digit = char::from(*digit).to_digit(radix)?;
        Some(value * u64::from(radix) + u64::from(digit))
    });
    value.map(Some)
}

/// An entry with everything that is known about it.
pub(crate) struct Member {
    header: Header,
    start: u64,
    pub name: Text,
    pub data: u64,
    pub stored: u64,
}

/// Finds the entries of an archive.
pub(crate) struct Scanner {
    walker: Walker,
    /// The table of long names.
    names: Vec<u8>,
    variant: &'static str,
}

impl Scanner {
    /// Find the name of an entry, whose content begins here. Returns `None` for tables.
    fn find_name(&mut self, header: &mut Header) -> Result<Option<Vec<u8>>> {
        let name = &header.name[..];
        if name == b"//" {
            if header.size > MAX_NAMES_LEN {
                return Err(Error::limit("there are too many long names"));
            }
            let start = self.walker.at;
            self.names = self.walker.read(header.size as usize, 2)?;
            self.walker.at = start;
            return Ok(None);
        }
        if let Some(len) = name.strip_prefix(b"#1/") {
            self.variant = "BSD";
            let len = number(len, 10).flatten();
            let len = len.filter(|len| *len <= header.size.min(MAX_NAME_LEN));
            let len = len.ok_or_else(|| Error::corrupt("the length of a name is wrong"))?;
            let mut name = self.walker.read(len as usize, 1)?;
            let zero = name.iter().position(|byte| *byte == 0);
            name.truncate(zero.unwrap_or(name.len()));
            header.size -= len;
            return Ok(Some(name).filter(|name| !is_symbol_table(name)));
        }
        if let [b'/', digits @ ..] = name {
            let Some(at) = number(digits, 10).flatten() else {
                return Ok(None);
            };
            let rest = usize::try_from(at)
                .ok()
                .and_then(|at| self.names.get(at..))
                .filter(|rest| !rest.is_empty())
                .ok_or_else(|| Error::corrupt("a long name is missing"))?;
            let end = rest.iter().position(|byte| matches!(byte, b'\n' | 0));
            let (name, end) = rest.split_at(end.unwrap_or(rest.len()));
            if end.starts_with(b"\0") {
                self.variant = "Microsoft";
                return Ok(Some(with_slashes(name)));
            }
            self.variant = "GNU";
            return Ok(Some(name.strip_suffix(b"/").unwrap_or(name).to_vec()));
        }
        if is_symbol_table(name) {
            return Ok(None);
        }
        if name.is_empty() {
            return Err(Error::corrupt("an entry has no name"));
        }
        let short = name.strip_suffix(b"/");
        if self.variant.is_empty() {
            self.variant = if short.is_some() { "GNU" } else { "BSD" };
        }
        Ok(Some(short.unwrap_or(name).to_vec()))
    }
}

fn is_symbol_table(name: &[u8]) -> bool {
    name.starts_with(b"__.SYMDEF")
}

/// Turn a path from Windows into one with slashes.
fn with_slashes(name: &[u8]) -> Vec<u8> {
    let mut name = name.to_vec();
    // In other encodings a backslash may be the second half of a character.
    if name.is_ascii() {
        for byte in &mut name {
            if *byte == b'\\' {
                *byte = b'/';
            }
        }
    }
    name
}

impl Scan for Scanner {
    type Member = Member;

    const HEADER_LEN: usize = HEADER_LEN;

    fn is_header(bytes: &[u8]) -> bool {
        Header::parse(bytes).is_some_and(|header| !header.name.is_empty())
    }

    fn new(walker: Walker) -> Self {
        Scanner {
            walker,
            names: Vec::new(),
            variant: "",
        }
    }

    fn walker(&self) -> &Walker {
        &self.walker
    }

    fn walker_mut(&mut self) -> &mut Walker {
        &mut self.walker
    }

    fn member(&mut self, ctx: &Ctx) -> Result<Option<Member>> {
        if self.walker.at == 0 && self.walker.read(MAGIC.len(), 1)? == THIN_MAGIC {
            return Err(Error::unsupported_format(
                "the archive only has the names of files, which are somewhere else",
            ));
        }
        loop {
            ctx.check_cancelled()?;
            let start = self.walker.at;
            let mut head = [0; HEADER_LEN];
            let len = self.walker.peek_header(&mut head)?;
            let head = &head[..len];
            if head.iter().all(|byte| matches!(byte, 0 | b'\n')) {
                // Nothing marks the end.
                self.walker.check_content()?;
                self.walker.complete();
                return Ok(None);
            }
            let Some(mut header) = Header::parse(head) else {
                self.walker.check_content()?;
                return Err(match len {
                    HEADER_LEN => Error::corrupt("the header of an entry is damaged"),
                    _ => Error::truncated("the archive ends within a header"),
                });
            };
            self.walker.accept_header(HEADER_LEN as u64);
            let content = self.walker.at;
            let len = header.size;
            let name = self.find_name(&mut header)?;
            let data = self.walker.at;
            self.walker.at = content;
            self.walker.begin_content(len, 2);
            let Some(name) = name else {
                self.walker.leave_content()?;
                continue;
            };
            return Ok(Some(Member {
                start,
                name: Text::raw(name),
                data,
                stored: header.size,
                header,
            }));
        }
    }

    fn variant(&self, _first: &Member) -> &'static str {
        self.variant
    }

    fn place(member: &Member) -> Place {
        Place {
            start: member.start,
            data: member.data,
            stored: member.stored,
            is_simple: true,
        }
    }

    fn describe(member: &Member) -> Entry {
        let header = &member.header;
        let small = |number: Option<u64>| number.and_then(|number| u32::try_from(number).ok());
        let modified = header.modified.and_then(|time| i64::try_from(time).ok());
        Entry {
            size: Some(member.stored),
            meta: Metadata {
                kind: EntryKind::File,
                modified: modified.and_then(time::from_unix),
                unix_mode: small(header.mode).map(|mode| mode & 0o7777),
                uid: small(header.uid),
                gid: small(header.gid),
                ..Metadata::default()
            },
            ..Entry::default()
        }
    }

    fn name(member: &Member) -> &Text {
        &member.name
    }

    fn content(member: &Member, source: SharedSource) -> Result<Box<dyn Read>> {
        Ok(Box::new(source.cursor_at(member.data, member.stored)))
    }
}
