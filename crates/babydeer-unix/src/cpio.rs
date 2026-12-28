//! cpio, the archives in RPM packages and in the files that Linux boots from.
//!
//! An entry consists of a header, its name and its content. The archive ends with an entry
//! called `TRAILER!!!`. Others may follow. There are several kinds of headers:
//!
//! | Magic | Numbers | Name and content are filled up to |
//! |---|---|---|
//! | `070701` | 13 of 8 hexadecimal digits | 4 bytes |
//! | `070702` | the same, the last is the sum of the bytes of a file | 4 bytes |
//! | `070707` | 8 of 6 and 2 of 11 octal digits | nothing |
//! | 0o070707 | 13 of 16 bits in either byte order, large ones are split | 2 bytes |
//! | `07070X` | 1 of 8 hexadecimal digits, see [`rpm`](crate::rpm) | 4 bytes |
//!
//! The content of a symbolic link is its target. All names of a file have the same number
//! and device. In the first two forms only one of them has the content: the last one if GNU
//! cpio has made the archive, the first one with other programs. In the others the content
//! is repeated, and all but the first are shown as links.

use std::{
    collections::{HashMap, VecDeque},
    io::{self, Read},
    mem,
    sync::Arc,
};

use babydeer_core::{
    Ctx, Entry, EntryKind, Error, Metadata, Result,
    format::OpenOptions,
    source::{SharedSource, SourceExt},
    time,
};

use crate::{
    codec::Codec,
    sequence::{Input, Place, Scan, SequenceReader, Text, Walker},
};

pub(crate) type CpioReader = SequenceReader<Scanner>;

const TRAILER: &[u8] = b"TRAILER!!!";
/// Paths are shorter on all systems.
const MAX_NAME_LEN: u32 = 64 << 10;
/// Bytes of the longest header.
const MAX_HEADER_LEN: usize = 110;
/// How much of a file is looked at to see what it is.
const HEAD_LEN: usize = 64 << 10;

/// How a header is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    New,
    Sum,
    Octal,
    BigEndian,
    LittleEndian,
    /// Only has the number of a file, whose attributes are in the header of the package.
    Reference,
}

impl Form {
    fn of(head: &[u8]) -> Option<Form> {
        Some(match head {
            [b'0', b'7', b'0', b'7', b'0', last, ..] => match last {
                b'1' => Form::New,
                b'2' => Form::Sum,
                b'7' => Form::Octal,
                b'X' => Form::Reference,
                _ => return None,
            },
            [0x71, 0xc7, ..] => Form::BigEndian,
            [0xc7, 0x71, ..] => Form::LittleEndian,
            _ => return None,
        })
    }

    fn header_len(self) -> usize {
        match self {
            Form::New | Form::Sum => 110,
            Form::Octal => 76,
            Form::BigEndian | Form::LittleEndian => 26,
            Form::Reference => 14,
        }
    }

    /// Names, together with the header, and content are filled up to a multiple of this.
    fn align(self) -> u64 {
        match self {
            Form::New | Form::Sum | Form::Reference => 4,
            Form::Octal => 1,
            Form::BigEndian | Form::LittleEndian => 2,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Form::New | Form::Reference => "newc",
            Form::Sum => "crc",
            Form::Octal => "odc",
            Form::BigEndian => "bin, big-endian",
            Form::LittleEndian => "bin, little-endian",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Header {
    form: Form,
    /// Number and device of the file.
    id: (u32, u64),
    mode: u32,
    uid: u32,
    gid: u32,
    links: u32,
    modified: i64,
    /// With the zero at its end.
    name_len: u32,
    size: u64,
    sum: u32,
}

impl Header {
    /// Returns `None` if there is no header at the beginning of `head`.
    fn parse(head: &[u8]) -> Option<Header> {
        let form = Form::of(head)?;
        let head = head.get(..form.header_len())?;
        match form {
            Form::New | Form::Sum => {
                let mut fields = [0; 13];
                for (field, digits) in fields.iter_mut().zip(head[6..].as_chunks::<8>().0) {
                    *field = digits_value(digits, 16)? as u32;
                }
                let [ino, mode, uid, gid, links, modified, size, rest @ ..] = fields;
                let [major, minor, _, _, name_len, sum] = rest;
                Some(Header {
                    form,
                    id: (ino, u64::from(major) << 32 | u64::from(minor)),
                    mode,
                    uid,
                    gid,
                    links,
                    modified: modified.into(),
                    name_len,
                    size: size.into(),
                    sum,
                })
            }
            Form::Octal => {
                let field = |at: usize, len: usize| digits_value(head.get(at..at + len)?, 8);
                Some(Header {
                    form,
                    id: (field(12, 6)? as u32, field(6, 6)?),
                    mode: field(18, 6)? as u32,
                    uid: field(24, 6)? as u32,
                    gid: field(30, 6)? as u32,
                    links: field(36, 6)? as u32,
                    modified: field(48, 11)? as i64,
                    name_len: field(59, 6)? as u32,
                    size: field(65, 11)?,
                    sum: 0,
                })
            }
            Form::BigEndian | Form::LittleEndian => {
                let mut fields = [0; 13];
                for (field, bytes) in fields.iter_mut().zip(head.as_chunks().0) {
                    *field = match form {
                        Form::BigEndian => u16::from_be_bytes(*bytes),
                        _ => u16::from_le_bytes(*bytes),
                    };
                }
                // The upper half of large numbers comes first in both.
                let long = |at: usize| u32::from(fields[at]) << 16 | u32::from(fields[at + 1]);
                Some(Header {
                    form,
                    id: (fields[2].into(), fields[1].into()),
                    mode: fields[3].into(),
                    uid: fields[4].into(),
                    gid: fields[5].into(),
                    links: fields[6].into(),
                    modified: long(8).into(),
                    name_len: fields[10].into(),
                    size: long(11).into(),
                    sum: 0,
                })
            }
            Form::Reference => Some(Header {
                form,
                id: (digits_value(&head[6..], 16)? as u32, 0),
                mode: 0,
                uid: 0,
                gid: 0,
                links: 0,
                modified: 0,
                name_len: 0,
                size: 0,
                sum: 0,
            }),
        }
    }

    fn kind(&self) -> EntryKind {
        match self.mode & 0o170000 {
            0 | 0o100000 => EntryKind::File,
            0o040000 => EntryKind::Directory,
            0o120000 => EntryKind::Symlink {
                target: String::new(),
            },
            _ => EntryKind::Special,
        }
    }

    /// Whether two headers with content belong to the same file. The number alone does not
    /// tell, as it may be cut off or not have been set.
    fn is_same_file(&self, other: &Header) -> bool {
        let attributes = |header: &Header| Header {
            name_len: 0,
            ..*header
        };
        self.id.0 != 0 && attributes(self) == attributes(other)
    }

    /// Whether the numbers make sense.
    fn is_plausible(&self) -> bool {
        let is_known = matches!(
            self.mode >> 12,
            0 | 0o1 | 0o2 | 0o4 | 0o6 | 0o10 | 0o11 | 0o12 | 0o14
        );
        is_known && (1..=MAX_NAME_LEN).contains(&self.name_len)
    }
}

/// Read a number of which all digits have to be there.
fn digits_value(digits: &[u8], radix: u32) -> Option<u64> {
    digits.iter().try_fold(0u64, |value, digit| {
        let digit = char::from(*digit).to_digit(radix)?;
        Some(value * u64::from(radix) + u64::from(digit))
    })
}

/// Open an archive, which may be compressed.
pub(crate) fn open(source: SharedSource, options: &OpenOptions, ctx: &Ctx) -> Result<CpioReader> {
    let head = source.read_up_to_at(0, HEAD_LEN)?;
    let input = if !is_header(&head) {
        Input::new(source, Codec::detect(&head), options, ctx)
    } else if let Some((at, codec)) = compressed_part(&source, options, ctx)? {
        Input::behind(source, at, codec, options, ctx)
    } else {
        Input::Plain(source)
    };
    CpioReader::new("cpio", input, options, ctx)
}

/// Linux boots from files with several archives, of which the last one may be compressed:
/// updates for the processor have to be found before anything can be unpacked.
fn compressed_part(
    source: &SharedSource,
    options: &OpenOptions,
    ctx: &Ctx,
) -> Result<Option<(u64, Codec)>> {
    // Most archives have nothing behind them.
    let tail = source.read_up_to_at(source.size().saturating_sub(4096), 4096)?;
    let zeros = tail.iter().rev().take_while(|byte| **byte == 0).count();
    if tail[..tail.len() - zeros].ends_with(TRAILER) {
        return Ok(None);
    }
    let input = Input::Plain(Arc::clone(source));
    let mut scanner = Scanner::new(Walker::new(&input, options.lenient, 0));
    loop {
        match scanner.next(ctx) {
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(e) if e.is_cancelled() => return Err(e),
            // This is found again when the archive is read.
            Err(_) => return Ok(None),
        }
    }
    let at = scanner.walker.at;
    let head = source.read_up_to_at(at, HEAD_LEN)?;
    let Some(codec) = Codec::detect(&head) else {
        return Ok(None);
    };
    let part = source.slice(at, source.size().saturating_sub(at))?;
    let start = codec.peek(&part, 512);
    let is_archive = start.is_some_and(|start| is_header(&start));
    Ok(is_archive.then_some((at, codec)))
}

/// Whether a file begins like an archive.
pub(crate) fn is_header(head: &[u8]) -> bool {
    let Some(header) = Header::parse(head) else {
        return false;
    };
    // Two bytes are not much of a signature.
    let name = head
        .get(header.form.header_len()..)
        .and_then(|rest| rest.get(..header.name_len as usize));
    let is_ended = name.is_none_or(|name| {
        let len = name.iter().position(|byte| *byte == 0).unwrap_or(0);
        let is_binary = matches!(header.form, Form::BigEndian | Form::LittleEndian);
        len > 0 && (len + 1 == name.len() || !is_binary)
    });
    header.is_plausible() && is_ended
}

/// An entry with everything that is known about it.
#[derive(Debug, Clone)]
pub(crate) struct Member {
    header: Header,
    /// Offset of the header.
    start: u64,
    pub name: Text,
    /// Target of a link of either kind.
    target: Option<Text>,
    is_hard_link: bool,
    /// Offset and length of the content.
    pub data: u64,
    pub stored: u64,
}

impl Member {
    /// For entries that refer to the file list of a package: the number in there.
    pub fn file(&self) -> Option<usize> {
        (self.header.form == Form::Reference).then_some(self.header.id.0 as usize)
    }

    fn link_to(mut self, name: &Text) -> Self {
        self.target = Some(name.clone());
        self.is_hard_link = true;
        self
    }
}

/// Finds the entries of an archive.
pub(crate) struct Scanner {
    walker: Walker,
    /// Whether the end has been reached.
    is_over: bool,
    count: u64,
    files: Files,
    /// Entries that have been read and not been returned yet.
    ready: VecDeque<Member>,
}

/// Where the content of files with several names is.
enum Files {
    /// To be found out.
    Unknown {
        /// Names of files without content, by the numbers of the files.
        waiting: HashMap<(u32, u64), Vec<Member>>,
        /// The first entry with content of each of these files.
        known: HashMap<(u32, u64), Member>,
    },
    /// Known from elsewhere, together with the lengths of all files.
    Listed(Arc<Vec<u64>>),
}

impl Scanner {
    /// For an archive in a package. `stored` says how much content there is for each file.
    pub fn in_package(walker: Walker, stored: Arc<Vec<u64>>) -> Self {
        Scanner {
            files: Files::Listed(stored),
            ..Self::new(walker)
        }
    }

    /// Read one entry.
    fn read_member(&mut self, ctx: &Ctx) -> Result<Option<Member>> {
        if self.is_over {
            return Ok(None);
        }
        loop {
            let mut head = [0; MAX_HEADER_LEN];
            let len = self.walker.peek_header(&mut head)?;
            let Some(header) = Header::parse(&head[..len]) else {
                return match (len, self.walker.is_complete) {
                    // Zeros may follow, and another archive.
                    (1.., true) if head[0] == 0 => {
                        if self.skip_zeros(ctx)? {
                            continue;
                        }
                        self.is_over = true;
                        Ok(None)
                    }
                    (_, true) => {
                        self.is_over = true;
                        Ok(None)
                    }
                    (len, _) => {
                        self.walker.check_content()?;
                        Err(self.invalid(&head[..len]))
                    }
                };
            };
            let member = self.finish_member(header)?;
            if member.name.bytes == TRAILER {
                self.walker.complete();
                continue;
            }
            self.walker.is_complete = false;
            self.count += 1;
            ctx.limits().check_entries(self.count)?;
            return Ok(Some(member));
        }
    }

    /// Why there is no header here.
    fn invalid(&self, head: &[u8]) -> Error {
        let is_cut = match Form::of(head) {
            Some(form) => head.len() < form.header_len(),
            None => head.len() < 6,
        };
        if is_cut {
            Error::truncated("the archive ends too early")
        } else {
            Error::corrupt("the header of an entry is damaged")
        }
    }

    /// Go to the next byte that is not zero. Returns whether there is one.
    fn skip_zeros(&mut self, ctx: &Ctx) -> Result<bool> {
        let mut buf = [0; 4096];
        loop {
            ctx.check_cancelled()?;
            let len = self.walker.peek(&mut buf)?;
            let zeros = buf[..len].iter().take_while(|byte| **byte == 0).count();
            self.walker.at += zeros as u64;
            if zeros < len || len == 0 {
                return Ok(len > 0);
            }
        }
    }

    /// Read what belongs to a header.
    fn finish_member(&mut self, header: Header) -> Result<Member> {
        let start = self.walker.at;
        self.walker.accept_header(0);
        let form = header.form;
        let mut stored = header.size;
        let mut name = Text::raw(Vec::new());
        if form == Form::Reference {
            // Filled up to 16 bytes.
            self.walker.accept_header(16);
            let Files::Listed(files) = &self.files else {
                return Err(Error::unsupported_method(
                    "the names of the files are not in the archive but in the package",
                ));
            };
            let size = files.get(header.id.0 as usize);
            stored = *size.ok_or_else(|| Error::corrupt("an entry refers to no file"))?;
        } else {
            if !header.is_plausible() {
                return Err(Error::corrupt("the header of an entry is damaged"));
            }
            let header_len = form.header_len();
            let len = header.name_len as usize;
            // Header and name are filled up together.
            let mut bytes = self.walker.read(header_len + len, form.align())?;
            let mut bytes = bytes.split_off(header_len);
            let zero = bytes.iter().position(|byte| *byte == 0);
            bytes.truncate(zero.ok_or_else(|| Error::corrupt("the name of an entry has no end"))?);
            name = Text::raw(bytes);
        }
        let mut target = None;
        let data = self.walker.at;
        if let EntryKind::Symlink { .. } = header.kind()
            && form != Form::Reference
        {
            if stored > MAX_NAME_LEN.into() {
                return Err(Error::corrupt("the target of a link is too long"));
            }
            target = Some(Text::raw(self.walker.read(stored as usize, form.align())?));
        }
        self.walker.at = data;
        self.walker.begin_content(stored, form.align());
        Ok(Member {
            header,
            start,
            name,
            target,
            is_hard_link: false,
            data,
            stored,
        })
    }
}

impl Scan for Scanner {
    type Member = Member;

    const HEADER_LEN: usize = MAX_HEADER_LEN + 64;

    /// The old form without digits is too unspecific to be searched for.
    fn is_header(bytes: &[u8]) -> bool {
        bytes.starts_with(b"07070")
            && (Header::parse(bytes).is_some_and(|header| header.form == Form::Reference)
                || is_header(bytes))
    }

    fn new(walker: Walker) -> Self {
        Scanner {
            walker,
            is_over: false,
            count: 0,
            files: Files::Unknown {
                waiting: HashMap::new(),
                known: HashMap::new(),
            },
            ready: VecDeque::new(),
        }
    }

    fn walker(&self) -> &Walker {
        &self.walker
    }

    fn walker_mut(&mut self) -> &mut Walker {
        &mut self.walker
    }

    /// Names without content are held back until it is found, because a link has to say
    /// what it refers to.
    fn member(&mut self, ctx: &Ctx) -> Result<Option<Member>> {
        loop {
            if let Some(member) = self.ready.pop_front() {
                return Ok(Some(member));
            }
            let Some(member) = self.read_member(ctx)? else {
                return Ok(self.held_back());
            };
            let Files::Unknown { waiting, known } = &mut self.files else {
                return Ok(Some(member));
            };
            let header = &member.header;
            if !header.kind().is_file() || header.links < 2 {
                return Ok(Some(member));
            }
            let id = header.id;
            if let Some(first) = known.get(&id)
                && (member.stored == 0 || member.header.is_same_file(&first.header))
            {
                return Ok(Some(member.link_to(&first.name)));
            }
            if member.stored == 0 {
                waiting.entry(id).or_default().push(member);
                continue;
            }
            let others = waiting.remove(&id).unwrap_or_default().into_iter();
            self.ready
                .extend(others.map(|other| other.link_to(&member.name)));
            known.entry(id).or_insert_with(|| member.clone());
            return Ok(Some(member));
        }
    }

    /// Files with several names that really are empty.
    fn held_back(&mut self) -> Option<Member> {
        if let Files::Unknown { waiting, .. } = &mut self.files {
            let mut files: Vec<_> = mem::take(waiting).into_values().collect();
            files.sort_by_key(|names| names.first().map(|member| member.start));
            for names in files {
                let mut names = names.into_iter();
                if let Some(first) = names.next() {
                    let name = first.name.clone();
                    self.ready.push_back(first);
                    self.ready.extend(names.map(|other| other.link_to(&name)));
                }
            }
        }
        self.ready.pop_front()
    }

    fn variant(&self, first: &Member) -> &'static str {
        first.header.form.name()
    }

    fn place(member: &Member) -> Place {
        Place {
            start: member.start,
            data: member.data,
            stored: member.stored,
            // Without content there is no sum, and nothing that marks this entry.
            is_simple: member.header.form != Form::Sum || member.stored == 0,
        }
    }

    fn describe(member: &Member) -> Entry {
        let header = &member.header;
        let kind = match header.kind() {
            _ if member.is_hard_link => EntryKind::Hardlink {
                target: String::new(),
            },
            kind => kind,
        };
        Entry {
            size: kind.is_file().then_some(member.stored),
            meta: Metadata {
                kind,
                modified: time::from_unix(header.modified),
                unix_mode: Some(header.mode & 0o7777),
                uid: Some(header.uid),
                gid: Some(header.gid),
                ..Metadata::default()
            },
            ..Entry::default()
        }
    }

    fn name(member: &Member) -> &Text {
        &member.name
    }

    fn target(member: &Member) -> Option<&Text> {
        member.target.as_ref()
    }

    fn content(member: &Member, source: SharedSource) -> Result<Box<dyn Read>> {
        Ok(Box::new(Summed {
            inner: source.cursor_at(member.data, member.stored),
            left: member.stored,
            sum: 0,
            expected: member.header.sum,
        }))
    }
}

/// Compares the sum of all bytes at the end.
struct Summed<R> {
    inner: R,
    left: u64,
    sum: u32,
    expected: u32,
}

impl<R: Read> Read for Summed<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        for byte in &buf[..n] {
            self.sum = self.sum.wrapping_add(u32::from(*byte));
        }
        self.left = self.left.saturating_sub(n as u64);
        // What is missing at the end is noticed elsewhere.
        if n > 0 && self.left == 0 && self.sum != self.expected {
            return Err(Error::checksum("the sum of the bytes is wrong").into());
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_need_all_their_digits() {
        assert_eq!(digits_value(b"0000A1b2", 16), Some(0xa1b2));
        assert_eq!(digits_value(b"000755", 8), Some(0o755));
        assert_eq!(digits_value(b"000 55", 8), None);
        assert_eq!(digits_value(b"000785", 8), None);
        assert_eq!(digits_value(b"+0000001", 16), None);
    }
}
