//! Finding files in a text that are marked by lines of their own: UU, XX, yEnc, BinHex and
//! the Base64 of `uuencode -m`.

use std::{collections::HashMap, io::Read};

use babydeer_core::{
    ctx::Ctx,
    error::{Error, ErrorCode, Result},
    source::{SharedSource, SourceExt},
};

use super::{
    Coding, Member, Name,
    decode::{Alphabet, Base64, YEnc},
    lines::{Line, Lines},
};
use crate::{parts::missing, unpack::Unpacked};

/// The line in front of BinHex data. Some programs say "BinHex 4.0", others leave the
/// number out.
const BINHEX_LINE: &[u8] = b"(This file must be converted with BinHex";

/// The first line of an encoded file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Start {
    /// `begin 644 name`
    Begin {
        mode: u32,
        name: Vec<u8>,
        is_base64: bool,
    },
    /// `=ybegin line=128 size=1234 name=x`
    YEnc(YEncStart),
    BinHex,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct YEncStart {
    /// Size of the whole file.
    size: u64,
    is_part: bool,
    /// How many parts there are, if that is known.
    total: Option<u64>,
    name: Vec<u8>,
}

/// The value of `key=` in a line of yEnc.
fn yenc_value<'a>(line: &'a [u8], key: &str) -> Option<&'a [u8]> {
    let mut words = line.split(|&c| c == b' ');
    words.find_map(|word| word.strip_prefix(key.as_bytes())?.strip_prefix(b"="))
}

fn number(text: &[u8], radix: u32) -> Option<u64> {
    let text = std::str::from_utf8(text).ok()?.trim();
    // A sign would be accepted otherwise.
    let is_plain = text.bytes().all(|c| c.is_ascii_alphanumeric());
    u64::from_str_radix(text, radix).ok().filter(|_| is_plain)
}

/// Whether BinHex data follows. Files from a Macintosh can have a header of MacBinary in
/// front of the text, which ends with zeros and not with a new line.
fn announces_binhex(line: &[u8]) -> bool {
    let header = line.iter().rposition(|&c| c == 0);
    let text = header.and_then(|at| line.get(at + 1..)).unwrap_or(line);
    text.starts_with(BINHEX_LINE)
}

impl Start {
    pub fn parse(line: &[u8]) -> Option<Self> {
        if announces_binhex(line) {
            return Some(Start::BinHex);
        }
        if let Some(rest) = line.strip_prefix(b"=ybegin ") {
            // The name comes last because it can contain anything.
            let at = rest.windows(5).position(|w| w == b"name=")?;
            let (values, name) = (&rest[..at], &rest[at + 5..]);
            yenc_value(values, "line")?;
            return Some(Start::YEnc(YEncStart {
                size: number(yenc_value(values, "size")?, 10)?,
                is_part: yenc_value(values, "part").is_some(),
                total: yenc_value(values, "total").and_then(|total| number(total, 10)),
                name: unquoted(name),
            }));
        }
        let mut words = line.splitn(3, |&c| c == b' ');
        let (is_base64, has_coded_name) = match words.next()? {
            b"begin" => (false, false),
            b"begin-base64" => (true, false),
            b"begin-encoded" => (false, true),
            b"begin-base64-encoded" => (true, true),
            _ => return None,
        };
        let mode = words.next()?;
        if !(3..=6).contains(&mode.len()) {
            return None;
        }
        let mode = u32::try_from(number(mode, 8)?).ok()? & 0o777;
        let mut name = unquoted(words.next()?);
        if name.is_empty() {
            return None;
        }
        if has_coded_name {
            let mut decoded = Vec::new();
            let mut coded = Unpacked::new(Base64::new(&name[..]));
            if coded.read_to_end(&mut decoded).is_ok() {
                name = decoded;
            }
        }
        Some(Start::Begin {
            mode,
            name,
            is_base64,
        })
    }
}

fn unquoted(name: &[u8]) -> Vec<u8> {
    let name = name.trim_ascii();
    let inner = name
        .strip_prefix(b"\"")
        .and_then(|name| name.strip_suffix(b"\""));
    inner.unwrap_or(name).to_vec()
}

fn is_end(line: &[u8]) -> bool {
    line.trim_ascii_end() == b"end"
}

/// Tell UU from XX by the lines behind `begin`, of which `text` is the beginning.
/// `None` if they are neither, because the word `begin` also occurs in ordinary texts.
///
/// `prefer_xx` counts if both are possible.
pub(super) fn alphabet(text: &[u8], prefer_xx: bool) -> Option<Alphabet> {
    let mut lines: Vec<&[u8]> = text
        .split(|c| matches!(c, b'\r' | b'\n'))
        .filter(|line| !line.is_empty())
        .collect();
    if lines.len() > 1 && !text.ends_with(b"\n") && !text.ends_with(b"\r") {
        // Probably incomplete.
        lines.pop();
    }
    let end = lines.iter().position(|line| is_end(line));
    lines.truncate(end.unwrap_or(lines.len()));
    if lines.is_empty() {
        // An empty file without the line for its end.
        return end.is_some().then_some(Alphabet::Uu { has_blanks: false });
    }
    let has_blanks = !lines.iter().any(|line| line.contains(&b'`'));
    let uu = Alphabet::Uu { has_blanks };
    let count = |alphabet: Alphabet| {
        let fitting = lines.iter().take_while(|line| alphabet.len(line).is_some());
        fitting.count()
    };
    let (in_uu, in_xx) = (count(uu), count(Alphabet::Xx));
    if in_uu.max(in_xx) == 0 {
        None
    } else if in_xx > in_uu || in_xx == in_uu && prefer_xx {
        Some(Alphabet::Xx)
    } else {
        Some(uu)
    }
}

/// How much of the text behind `begin` is looked at for [`alphabet`].
pub(super) const SAMPLE: usize = 2048;

pub(super) struct Finder<'a> {
    lines: Lines<'a>,
    prefer_xx: bool,
    /// Go on after damaged lines.
    lenient: bool,
    ctx: &'a Ctx,
    members: Vec<Member>,
    parts: Vec<YEncPart>,
    /// The members that have several parts, by name and size.
    divided: HashMap<(Vec<u8>, u64), usize>,
}

/// One part of a file in yEnc.
struct YEncPart {
    start: YEncStart,
    /// Place in the file, and size as stated at the end.
    begin: u64,
    size: u64,
    text: (u64, u64),
    has_double_stops: bool,
    crc: Option<u32>,
    whole_crc: Option<u32>,
    /// There is no end.
    is_cut: bool,
    /// Number among the members, where the file belongs.
    place: usize,
}

/// Find all encoded files of a text.
pub(super) fn find(
    source: &SharedSource,
    prefer_xx: bool,
    lenient: bool,
    ctx: &Ctx,
) -> Result<Vec<Member>> {
    let mut finder = Finder {
        lines: Lines::new(source, ctx),
        prefer_xx,
        lenient,
        ctx,
        members: Vec::new(),
        parts: Vec::new(),
        divided: HashMap::new(),
    };
    while let Some(line) = finder.lines.next()? {
        let Some(start) = Start::parse(finder.lines.text()) else {
            continue;
        };
        match start {
            Start::Begin {
                mode,
                name,
                is_base64,
            } => {
                let member = if is_base64 {
                    Some(finder.base64(line)?)
                } else {
                    finder.lined(line)?
                };
                if let Some(mut member) = member {
                    member.name = Name::Raw(name);
                    member.mode = Some(mode);
                    finder.members.push(member);
                }
            }
            Start::YEnc(start) => finder.yenc(start, line)?,
            Start::BinHex => {
                let member = finder.binhex()?;
                finder.members.push(member);
            }
        }
        let count = finder.members.len() + finder.parts.len();
        ctx.limits().check_entries(count as u64)?;
    }
    finder.finish()
}

fn cut() -> Error {
    Error::truncated("the end of the encoded file is missing")
}

impl Finder<'_> {
    /// UU or XX behind the line `begin`.
    fn lined(&mut self, begin: Line) -> Result<Option<Member>> {
        let sample = self.lines.source().read_up_to_at(begin.next, SAMPLE)?;
        let Some(alphabet) = alphabet(&sample, self.prefer_xx) else {
            return Ok(None);
        };
        let mut member = Member::new(Coding::Lines(alphabet));
        let mut size = 0;
        // Lines that do not belong to the data, since the last one that does.
        let (mut others, mut has_gap) = (0, false);
        loop {
            let Some(line) = self.lines.next()? else {
                member.set_problem(cut());
                break;
            };
            let text = self.lines.text();
            if is_end(text) {
                break;
            }
            if text.trim_ascii().is_empty() {
                has_gap = true;
                continue;
            }
            let len = alphabet.len(text);
            if len.is_none() && Start::parse(text).is_some() {
                self.lines.go_to(line.start);
                member.set_problem(cut());
                break;
            }
            // Between the parts of a file that was sent in several messages there are
            // headers and signatures. Only a complete line looks enough like data then.
            let len = len.filter(|&len| others == 0 || len == 45 || self.is_last(line, alphabet));
            let Some(len) = len else {
                others += 1;
                continue;
            };
            if others == 1 && !has_gap {
                let problem = "a line of the encoded file is damaged";
                member.set_problem(Error::corrupt(problem));
            }
            if len > 0 && (member.problem.is_none() || self.lenient) {
                member.add_piece(line.start, line.next);
                size += len as u64;
            }
            (others, has_gap) = (0, false);
        }
        member.size = Some(size);
        Ok(Some(member))
    }

    /// Whether the line is followed by the end of the data.
    fn is_last(&self, line: Line, alphabet: Alphabet) -> bool {
        let Ok(next) = self.lines.source().read_up_to_at(line.next, 8) else {
            return false;
        };
        let mut next = next.split(|c| matches!(c, b'\r' | b'\n'));
        next.next()
            .is_some_and(|next| is_end(next) || alphabet.len(next) == Some(0))
    }

    /// Base64 behind the line `begin-base64`.
    fn base64(&mut self, begin: Line) -> Result<Member> {
        let mut member = Member::new(Coding::Base64);
        let end = loop {
            let Some(line) = self.lines.next()? else {
                member.set_problem(cut());
                break self.lines.position();
            };
            if self.lines.text().starts_with(b"===") {
                break line.start;
            }
        };
        member.add_piece(begin.next, end);
        Ok(member)
    }

    fn yenc(&mut self, start: YEncStart, begin: Line) -> Result<()> {
        let (mut begins_at, mut ends_at) = (0, start.size);
        let mut from = begin.next;
        let mut has_stops = false;
        let mut end = None;
        let mut to = from;
        while let Some(line) = self.lines.next()? {
            let text = self.lines.text();
            if line.start == begin.next
                && start.is_part
                && let Some(values) = text.strip_prefix(b"=ypart ")
            {
                let value = |key| yenc_value(values, key).and_then(|value| number(value, 10));
                begins_at = value("begin").unwrap_or(1).saturating_sub(1);
                ends_at = value("end").unwrap_or(start.size);
                from = line.next;
            } else if text.starts_with(b"=yend") {
                end = Some(text.to_vec());
                break;
            } else if text.starts_with(b"=ybegin ") {
                self.lines.go_to(line.start);
                break;
            } else {
                has_stops |= text.starts_with(b"..");
            }
            to = line.next;
        }
        let value = |key, radix| {
            let value = yenc_value(end.as_ref()?, key)?;
            number(value, radix)
        };
        let crc = |key| value(key, 16).and_then(|crc| u32::try_from(crc).ok());
        let stated = ends_at.checked_sub(begins_at);
        let size = value("size", 10).or(stated).unwrap_or(0);
        let whole_crc = crc("crc32");
        let crc = crc("pcrc32").or(whole_crc.filter(|_| !start.is_part));
        let text = (from, to.max(from));
        // Whether the full stops were doubled shows in the size.
        let has_double_stops = has_stops && self.count(text, false)? != size;

        let next = self.members.len();
        let place = if start.is_part {
            let file = (start.name.clone(), start.size);
            *self.divided.entry(file).or_insert(next)
        } else {
            next
        };
        if place == next {
            self.members.push(Member::new(Coding::YEnc));
        }
        self.parts.push(YEncPart {
            start,
            begin: begins_at,
            size,
            text,
            has_double_stops,
            crc,
            whole_crc,
            is_cut: end.is_none(),
            place,
        });
        Ok(())
    }

    fn count(&self, (from, to): (u64, u64), has_double_stops: bool) -> Result<u64> {
        let text = self.lines.source().cursor_at(from, to - from);
        count(Unpacked::new(YEnc::new(text, has_double_stops)), self.ctx)
    }

    /// BinHex behind the line that announces it: everything between two colons.
    fn binhex(&mut self) -> Result<Member> {
        let mut member = Member::new(Coding::BinHex);
        let mut start = None;
        loop {
            let Some(line) = self.lines.next()? else {
                member.set_problem(cut());
                break;
            };
            let text = self.lines.text();
            let mut colons = text.iter().zip(0..).filter(|(c, _)| **c == b':');
            let mut colon = || colons.next().map(|(_, at)| line.start + at);
            if start.is_none() {
                if text.trim_ascii().is_empty() {
                    continue;
                }
                if !text.starts_with(b":") {
                    member.set_problem(Error::corrupt("there is no data behind the first line"));
                    break;
                }
                start = colon().map(|at| at + 1);
            }
            if let (Some(start), Some(end)) = (start, colon()) {
                member.add_piece(start, end);
                return Ok(member);
            }
        }
        if let Some(start) = start {
            member.add_piece(start, self.lines.position());
        }
        Ok(member)
    }

    /// Join the parts of yEnc files.
    fn finish(mut self) -> Result<Vec<Member>> {
        // Parts of the same file one after the other, in their order.
        self.parts
            .sort_by_key(|part| (part.place, part.begin, part.is_cut));
        for parts in self.parts.chunk_by(|a, b| a.place == b.place) {
            let (Some(first), Some(member)) = (parts.first(), self.members.get_mut(parts[0].place))
            else {
                continue;
            };
            member.name = Name::Raw(first.start.name.clone());
            member.size = Some(first.start.size);
            let whole = parts.iter().find_map(|part| part.whole_crc);
            let mut crc = Some(crc32fast::Hasher::new());
            let mut done = 0;
            for part in parts {
                if part.begin < done {
                    // The same part once more.
                    continue;
                }
                if part.begin > done {
                    break;
                }
                member.add_piece(part.text.0, part.text.1);
                member.stops.push((part.text, part.has_double_stops));
                done += part.size;
                crc = match (crc, part.crc) {
                    (Some(mut crc), Some(next)) => {
                        crc.combine(&crc32fast::Hasher::new_with_initial_len(next, part.size));
                        Some(crc)
                    }
                    _ => None,
                };
                if part.is_cut {
                    member.set_problem(cut());
                    break;
                }
            }
            if done == first.start.size {
                member.crc32 = whole.or(crc.map(crc32fast::Hasher::finalize));
            } else if member.problem.is_none() {
                let is_split = first.start.is_part || first.start.total.is_some();
                member.set_problem(if is_split { missing(None) } else { cut() });
            }
        }
        Ok(self.members)
    }
}

/// The size of decoded data.
pub(super) fn count(mut data: impl Read, ctx: &Ctx) -> Result<u64> {
    let mut buf = vec![0; 64 * 1024];
    let mut size = 0;
    loop {
        ctx.check_cancelled()?;
        match data.read(&mut buf)? {
            0 => return Ok(size),
            n => size += n as u64,
        }
    }
}

/// The size of decoded data, `None` if it is damaged.
pub(super) fn size_if_valid(data: impl Read, ctx: &Ctx) -> Result<Option<u64>> {
    match count(data, ctx) {
        Ok(size) => Ok(Some(size)),
        Err(e) if matches!(e.code(), ErrorCode::Corrupt | ErrorCode::Truncated) => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_texts_are_no_encoded_files() {
        for line in [
            "begin 3 days later",
            "begin 644",
            "begin 644 ",
            "begin 888 x",
            "beginning 644 x",
            "=ybegin is the first word",
            "=ybegin line=128 size=many name=x",
        ] {
            assert_eq!(Start::parse(line.as_bytes()), None, "{line}");
        }
        let next = b"the 644th time that this happened\nagain\n";
        assert_eq!(alphabet(next, false), None);
    }

    #[test]
    fn uu_and_xx_are_told_apart() {
        let uu = Some(Alphabet::Uu { has_blanks: false });
        assert_eq!(alphabet(b"#0V%T\n`\nend\n", true), uu);
        assert_eq!(alphabet(b"1Eq3o\n+\nend\n", false), Some(Alphabet::Xx));
        assert_eq!(alphabet(b"end\n", false), uu);
    }
}
