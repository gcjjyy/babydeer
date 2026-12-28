//! Files that were turned into text to be sent by mail or posted in news groups: UU, XX,
//! Base64 and other attachments, yEnc and BinHex.
//!
//! A text can contain several files and anything else around them: headers, greetings,
//! signatures. [`find`] looks for the lines that mark the beginning of a file, [`mime`]
//! takes messages apart. Both only write down where the data is; [`decode`] has the
//! encodings.
//!
//! | encoding | beginning                      | end    | checks                    |
//! |----------|--------------------------------|--------|---------------------------|
//! | UU, XX   | `begin 644 name`               | `end`  | length of every line      |
//! | Base64   | `begin-base64 644 name`        | `====` | none                      |
//! | Base64   | headers of a message           | separator | none                   |
//! | yEnc     | `=ybegin line=128 size=1 name=x` | `=yend` | size and CRC-32        |
//! | BinHex   | `(This file must be converted with BinHex 4.0)`, then `:` | `:` | CRC-16 |
//!
//! Such texts have no signature at their beginning, and all of these lines may occur in
//! an ordinary text. So without the right ending of the file name the text has to start
//! with one of them.
//!
//! Sources: POSIX (uuencode), <http://www.yenc.org/yenc-draft.1.3.txt>, RFC 1741 (BinHex),
//! RFC 2045 to 2047 and 2231 (MIME), <https://file.org/extension/enc> (UU alias).

mod binhex;
mod decode;
mod find;
mod lines;
mod mime;

use std::{
    collections::HashMap,
    io::{self, Read},
    sync::Arc,
};

use babydeer_core::{
    charset::NameDecoder,
    ctx::Ctx,
    entry::{ArchiveInfo, Entry, Metadata},
    error::{Error, Result},
    format::{Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe},
    mapped::{Extents, Piece},
    reader::{ArchiveReader, VerifyingReader},
    source::{SharedSource, SourceExt},
};

use self::{
    decode::{Alphabet, Base64, Lined, YEnc},
    find::Start,
};
use crate::{
    members::{MemberReader, Members},
    parts::Parts,
    unpack::Unpacked,
};

const fn format(
    id: &'static str,
    name: &'static str,
    extensions: &'static [&'static str],
    mime_types: &'static [&'static str],
) -> FormatInfo {
    FormatInfo {
        id,
        name,
        extensions,
        mime_types,
        write: None,
    }
}

static FORMATS: [FormatInfo; 5] = [
    format(
        "uu",
        "UUencode",
        &["uue", "uu", "enc"],
        &["text/x-uuencode"],
    ),
    format(
        "xx",
        "XXencode",
        &["xxe", "xx"],
        &["application/x-xxencode"],
    ),
    format(
        "mime",
        "MIME",
        &["b64", "mim", "mime"],
        &["application/x-mime-encoded"],
    ),
    format("yenc", "yEnc", &["yenc", "ync"], &["application/x-yenc"]),
    format(
        "binhex",
        "BinHex",
        &["hqx", "bhx"],
        &["application/mac-binhex40"],
    ),
];
static UU: &FormatInfo = &FORMATS[0];
static XX: &FormatInfo = &FORMATS[1];
static MIME: &FormatInfo = &FORMATS[2];
static YENC: &FormatInfo = &FORMATS[3];
static BINHEX: &FormatInfo = &FORMATS[4];

#[derive(Debug)]
pub(crate) struct Text;

impl FormatHandler for Text {
    fn formats(&self) -> &'static [FormatInfo] {
        &FORMATS
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        // .enc is also used for unrelated encrypted files. Keep the normal
        // first-line detection and only look past a greeting for UU data.
        if probe.has_extension(&["enc"]) {
            let found = recognise(probe.head, true, false)
                .or_else(|| recognise(probe.head, false, false).filter(|&f| f == UU))?;
            return Some((found, Confidence::STRONG));
        }
        let mut formats = FORMATS.iter();
        let Some(named) = formats.find(|format| probe.has_extension(format.extensions)) else {
            let found = recognise(probe.head, true, false)?;
            return Some((found, Confidence::STRONG));
        };
        if let Some(found) = recognise(probe.head, false, named == XX) {
            return Some((found, Confidence::STRONG));
        }
        if mime::is_message(probe.head) {
            return Some((MIME, Confidence::STRONG));
        }
        if named == MIME && mime::is_base64(probe.head) {
            return Some((MIME, Confidence::WEAK));
        }
        Some((named, Confidence::NAME_ONLY))
    }

    fn open(
        &self,
        format: &'static FormatInfo,
        input: Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        open(format, input, options, ctx)
    }
}

/// Which format a text has, judging by its first line, or by the first one that is the
/// beginning of a file.
fn recognise(head: &[u8], only_first: bool, prefer_xx: bool) -> Option<&'static FormatInfo> {
    let mut rest = head;
    while !rest.is_empty() {
        let len = rest.iter().position(|c| matches!(c, b'\r' | b'\n'));
        let (line, after) = rest.split_at(len.unwrap_or(rest.len()));
        rest = after.get(1..).unwrap_or_default();
        if line.trim_ascii().is_empty() {
            continue;
        }
        match Start::parse(line) {
            Some(Start::Begin { is_base64, .. }) => {
                if is_base64 && mime::is_base64(rest) {
                    return Some(MIME);
                }
                let sample = &rest[..rest.len().min(find::SAMPLE)];
                match find::alphabet(sample, prefer_xx).filter(|_| !is_base64) {
                    Some(Alphabet::Uu { .. }) => return Some(UU),
                    Some(Alphabet::Xx) => return Some(XX),
                    None => {}
                }
            }
            Some(Start::YEnc { .. }) => return Some(YENC),
            Some(Start::BinHex) => return Some(BINHEX),
            None => {}
        }
        if only_first {
            return None;
        }
    }
    None
}

#[derive(Debug, Clone, Copy)]
enum Coding {
    Lines(Alphabet),
    Base64,
    QuotedPrintable,
    Plain,
    YEnc,
    BinHex,
    /// Another one, which only a few programs know.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Name {
    Raw(Vec<u8>),
    Text(String),
    /// The text does not give a name.
    Invented(String),
}

/// A file in a text.
#[derive(Debug, Clone)]
struct Member {
    name: Name,
    mode: Option<u32>,
    coding: Coding,
    /// Where the encoded data is in the text: start and length.
    pieces: Vec<(u64, u64)>,
    /// For yEnc the text of each part and whether full stops are doubled in it.
    stops: Vec<((u64, u64), bool)>,
    size: Option<u64>,
    crc32: Option<u32>,
    /// What is wrong with the file. The data is good up to there.
    problem: Option<Error>,
}

impl Member {
    fn new(coding: Coding) -> Self {
        Member {
            name: Name::Invented("unnamed".into()),
            mode: None,
            coding,
            pieces: Vec::new(),
            stops: Vec::new(),
            size: None,
            crc32: None,
            problem: None,
        }
    }

    fn add_piece(&mut self, start: u64, end: u64) {
        let len = end.saturating_sub(start);
        match self.pieces.last_mut() {
            Some((last, last_len)) if *last + *last_len == start => *last_len += len,
            _ if len > 0 => self.pieces.push((start, len)),
            _ => {}
        }
    }

    /// Remember the first problem.
    fn set_problem(&mut self, problem: Error) {
        self.problem.get_or_insert(problem);
    }

    /// The encoded data.
    fn text(&self, source: &SharedSource) -> Result<SharedSource> {
        let pieces = self.pieces.iter().map(|&(at, len)| Piece::Data { at, len });
        Ok(Arc::new(Extents::new(SharedSource::clone(source), pieces)?))
    }

    fn decode(&self, source: &SharedSource) -> Result<Box<dyn Read>> {
        let text = self.text(source)?;
        Ok(match self.coding {
            Coding::Lines(alphabet) => Box::new(Unpacked::new(Lined::new(text.cursor(), alphabet))),
            Coding::Base64 => Box::new(Unpacked::new(Base64::new(text.cursor()))),
            Coding::QuotedPrintable => mime::quoted(text.cursor()),
            Coding::Plain => Box::new(text.cursor()),
            Coding::YEnc => {
                let parts = self.stops.clone().into_iter();
                let source = SharedSource::clone(source);
                let parts = parts.map(move |((from, to), stops)| {
                    let text = source.cursor_at(from, to - from);
                    let part: Box<dyn Read> = Box::new(Unpacked::new(YEnc::new(text, stops)));
                    Ok(part)
                });
                Box::new(Parts::new(parts, false))
            }
            Coding::BinHex => {
                let (header, data) = binhex::open(&text)?;
                Box::new(binhex::Fork::new(data, header.data_size.into()))
            }
            Coding::Unknown => {
                let message = "the encoding of this attachment is not supported";
                return Err(Error::unsupported_method(message));
            }
        })
    }

    fn method(&self) -> &'static str {
        match self.coding {
            Coding::Lines(Alphabet::Uu { .. }) => "UUencode",
            Coding::Lines(Alphabet::Xx) => "XXencode",
            Coding::Base64 => "Base64",
            Coding::QuotedPrintable => "Quoted-printable",
            Coding::Plain => "Store",
            Coding::YEnc => "yEnc",
            Coding::BinHex => "BinHex",
            Coding::Unknown => "Unknown",
        }
    }
}

struct Data {
    source: SharedSource,
    members: Vec<Member>,
}

fn open(
    format: &'static FormatInfo,
    input: Input,
    options: &OpenOptions,
    ctx: &Ctx,
) -> Result<Box<dyn ArchiveReader>> {
    let source = input.source;
    let mut members = find::find(&source, format == XX, options.lenient, ctx)?;
    if format == MIME {
        let head = source.read_up_to_at(0, babydeer_core::format::PROBE_HEAD_LEN)?;
        if mime::is_message(&head) {
            // Files that are marked in the text of the message come behind its parts.
            let marked = std::mem::replace(&mut members, mime::find(&source, ctx)?);
            members.extend(marked);
        } else if members.is_empty() && mime::is_base64(&head) {
            members.push(mime::whole_file(&source, &input.name));
        }
    }
    if members.is_empty() {
        return Err(Error::corrupt("there is no encoded file in the text"));
    }

    for member in &mut members {
        complete(member, &source, ctx)?;
    }
    let damaged = members.iter().any(|member| member.problem.is_some());
    if options.lenient {
        for member in &mut members {
            // What is there is all that can be had.
            let is_known = member.problem.take().is_none();
            member.size = member.size.filter(|_| is_known);
            member.crc32 = member.crc32.filter(|_| is_known);
        }
    }

    let raw = members.iter().filter_map(|member| match &member.name {
        Name::Raw(name) => Some(&name[..]),
        _ => None,
    });
    let names = NameDecoder::new(raw, options.encoding, options.locale.as_deref());
    let mut unique = UniqueNames::default();
    let entries: Vec<Entry> = members
        .iter()
        .enumerate()
        .map(|(index, member)| {
            let (path, raw_path) = match &member.name {
                Name::Raw(name) => (names.decode(name), (!name.is_ascii()).then(|| name.clone())),
                Name::Text(name) | Name::Invented(name) => (name.clone(), None),
            };
            Entry {
                index,
                path: unique.get(if path.is_empty() {
                    "unnamed".into()
                } else {
                    path
                }),
                meta: Metadata {
                    unix_mode: member.mode,
                    ..Metadata::default()
                },
                size: member.size,
                packed_size: Some(member.pieces.iter().map(|(_, len)| len).sum()),
                crc32: member.crc32,
                method: Some(member.method().into()),
                raw_path,
                ..Entry::default()
            }
        })
        .collect();
    let info = ArchiveInfo {
        name_encoding: entries
            .iter()
            .any(|entry| entry.raw_path.is_some())
            .then(|| names.code_page().label()),
        damaged: options.lenient && damaged,
        ..ArchiveInfo::default()
    };
    Ok(Box::new(MemberReader::new(
        info,
        entries,
        Data { source, members },
    )))
}

/// Gives numbers to files with the same name, `image.png` and `image (2).png`. In an
/// archive the last one would replace the others, but attachments of a message often have
/// the same name and nothing to do with each other.
#[derive(Default)]
struct UniqueNames {
    /// How many files have asked for a name.
    used: HashMap<String, u32>,
}

impl UniqueNames {
    fn get(&mut self, path: String) -> String {
        let count = self.used.entry(path.clone()).or_default();
        *count += 1;
        if *count == 1 {
            return path;
        }
        let name_at = path.rfind('/').map_or(0, |at| at + 1);
        let ending_at = match path[name_at..].rfind('.') {
            Some(at) if at > 0 => name_at + at,
            _ => path.len(),
        };
        let (stem, ending) = path.split_at(ending_at);
        let mut number = *count;
        loop {
            let other = format!("{stem} ({number}){ending}");
            if !self.used.contains_key(&other) {
                self.used.insert(path, number);
                self.used.insert(other.clone(), 1);
                return other;
            }
            number += 1;
        }
    }
}

/// Fill in what can only be learned from the data.
fn complete(member: &mut Member, source: &SharedSource, ctx: &Ctx) -> Result<()> {
    match member.coding {
        Coding::Plain => member.size = Some(member.pieces.iter().map(|(_, len)| len).sum()),
        Coding::Base64 | Coding::QuotedPrintable => {
            member.size = find::size_if_valid(member.decode(source)?, ctx)?;
        }
        Coding::BinHex => match binhex::open(&member.text(source)?) {
            Ok((header, _)) => {
                member.size = Some(header.data_size.into());
                // A slash is an ordinary character there, and a colon is not.
                let name = header.name.iter();
                let name = name.map(|&c| if c == b'/' { b':' } else { c }).collect();
                if header.resource_size > 0 {
                    ctx.warn(
                        "skipped_resource_fork",
                        "the resource fork of the file is left out",
                        Some(&String::from_utf8_lossy(&header.name)),
                    );
                }
                member.name = Name::Raw(name);
            }
            Err(e) if e.is_fatal() => return Err(e),
            Err(e) => member.set_problem(e),
        },
        _ => {}
    }
    Ok(())
}

impl Members for Data {
    fn open<'a>(&'a self, entry: &Entry, _ctx: &'a Ctx) -> Result<Box<dyn Read + 'a>> {
        let Some(member) = self.members.get(entry.index) else {
            return Err(Error::internal("an entry without a member"));
        };
        let data = member.decode(&self.source)?;
        match &member.problem {
            Some(problem) => Ok(Box::new(data.chain(AndThen(problem.clone())))),
            None => Ok(Box::new(VerifyingReader::new(
                data,
                member.size,
                member.crc32,
            ))),
        }
    }
}

/// The error behind the last good data.
struct AndThen(Error);

impl Read for AndThen {
    fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        Err(self.0.clone().into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique() {
        let mut unique = UniqueNames::default();
        let mut get = |name: &str| unique.get(name.into());
        assert_eq!(get("a.b/image.png"), "a.b/image.png");
        assert_eq!(get("a.b/image (2).png"), "a.b/image (2).png");
        assert_eq!(get("a.b/image.png"), "a.b/image (3).png");
        assert_eq!(get("a.b/image.png"), "a.b/image (4).png");
        assert_eq!(get("a.b/x"), "a.b/x");
        assert_eq!(get("a.b/x"), "a.b/x (2)");
        assert_eq!(get(".x"), ".x");
        assert_eq!(get(".x"), ".x (2)");
    }
}
