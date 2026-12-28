//! Messages with attachments, as described in RFC 2045 to 2049, and files that contain
//! nothing but Base64.
//!
//! A message consists of headers, an empty line, and the content. If the content has
//! several parts, a header gives the line that separates them, and each part again has
//! headers and content.

use std::io::Read;

use babydeer_core::{
    charset::CodePage,
    ctx::Ctx,
    error::{Error, Result},
    source::SharedSource,
};

use super::{
    Coding, Member, Name,
    decode::{Base64, QuotedPrintable, base64_value},
    lines::Lines,
};
use crate::unpack::Unpacked;

/// Parts in parts beyond this are left as they are.
const MAX_DEPTH: usize = 32;
/// Headers of a part beyond this are not looked at.
const MAX_HEADERS: usize = 256 * 1024;

/// Name and value of a header.
fn header(line: &[u8]) -> Option<(&[u8], &[u8])> {
    let colon = line.iter().position(|&c| c == b':')?;
    let (name, value) = (&line[..colon], &line[colon + 1..]);
    let is_name = !name.is_empty() && name.iter().all(|c| c.is_ascii_graphic());
    is_name.then_some((name, value))
}

/// Whether a text begins with headers that tell something about its content.
pub(super) fn is_message(text: &[u8]) -> bool {
    let lines = text.split(|&c| c == b'\n').map(<[u8]>::trim_ascii_end);
    let is_continued = |line: &[u8]| matches!(line.first(), Some(b' ' | b'\t'));
    let mut has_content = false;
    for line in lines.skip_while(|line| line.is_empty()) {
        // The mailboxes of Unix have a line in front of the headers.
        if line.is_empty() {
            break;
        }
        if is_continued(line) || line.starts_with(b"From ") {
            continue;
        }
        let Some((name, _)) = header(line) else {
            break;
        };
        let name = name.to_ascii_lowercase();
        has_content |= name == b"mime-version" || name.starts_with(b"content-");
    }
    has_content
}

/// Whether the first line with content is Base64.
pub(super) fn is_base64(text: &[u8]) -> bool {
    let mut lines = text.split(|c| matches!(c, b'\r' | b'\n'));
    let first = lines.find(|line| !line.trim_ascii().is_empty());
    let first = first.map(<[u8]>::trim_ascii).unwrap_or_default();
    let used = first.iter().filter(|&&c| c != b'=');
    used.clone().count() > 1 && used.clone().all(|&c| base64_value(c).is_some())
}

#[derive(Debug, Default)]
struct Headers {
    /// Such as `text/plain`, in small letters.
    kind: String,
    boundary: Option<Vec<u8>>,
    coding: String,
    name: Option<Name>,
}

/// A value with its parameters: `value; key=value; key="value"`.
fn parameters(value: &[u8]) -> (String, Vec<(String, Vec<u8>)>) {
    let mut parts: Vec<Vec<u8>> = vec![Vec::new()];
    let (mut is_quoted, mut is_escaped) = (false, false);
    for &c in value {
        match c {
            _ if is_escaped => is_escaped = false,
            b'\\' if is_quoted => {
                is_escaped = true;
                continue;
            }
            b'"' => {
                is_quoted = !is_quoted;
                continue;
            }
            b';' if !is_quoted => {
                parts.push(Vec::new());
                continue;
            }
            _ => {}
        }
        if let Some(part) = parts.last_mut() {
            part.push(c);
        }
    }
    let lower = |text: &[u8]| String::from_utf8_lossy(text.trim_ascii()).to_ascii_lowercase();
    let mut parts = parts.into_iter();
    let value = lower(&parts.next().unwrap_or_default());
    let parameters = parts.filter_map(|part| {
        let at = part.iter().position(|&c| c == b'=')?;
        Some((lower(&part[..at]), part[at + 1..].trim_ascii().to_vec()))
    });
    (value, parameters.collect())
}

/// A parameter that can be a name. It may be divided (`name*0`, `name*1`) and may have
/// its encoding in front (`name*=utf-8'en'%e2%82%ac`), see RFC 2231.
fn name_parameter(parameters: &[(String, Vec<u8>)], key: &str) -> Option<Name> {
    let find = |wanted: &str| {
        let mut parameters = parameters.iter();
        parameters.find(|(key, _)| key == wanted).map(|(_, v)| v)
    };
    let mut raw = Vec::new();
    let mut is_coded = false;
    if let Some(value) = find(&format!("{key}*")) {
        raw.clone_from(value);
        is_coded = true;
    } else {
        for number in 0..1000 {
            if let Some(value) = find(&format!("{key}*{number}*")) {
                is_coded |= number == 0;
                raw.extend(value);
            } else if let Some(value) = find(&format!("{key}*{number}")) {
                raw.extend(value);
            } else {
                break;
            }
        }
    }
    if is_coded {
        let mut parts = raw.splitn(3, |&c| c == b'\'');
        if let (Some(charset), Some(_), Some(text)) = (parts.next(), parts.next(), parts.next()) {
            let bytes = with_digits(text, b'%');
            let page = CodePage::for_label(&String::from_utf8_lossy(charset));
            return Some(match page {
                Some(page) => Name::Text(page.decode(&bytes)),
                None => Name::Raw(bytes),
            });
        }
    }
    if raw.is_empty() {
        raw.clone_from(find(key)?);
    }
    (!raw.is_empty()).then(|| decode_words(&raw))
}

/// Replace `%41` or `=41` by the byte it stands for.
fn with_digits(text: &[u8], mark: u8) -> Vec<u8> {
    let digit = |c: Option<&u8>| char::from(*c?).to_digit(16);
    let mut out = Vec::new();
    let mut rest = text;
    while let Some((&c, after)) = rest.split_first() {
        rest = after;
        if c == mark
            && let (Some(high), Some(low)) = (digit(after.first()), digit(after.get(1)))
        {
            out.push((high << 4 | low) as u8);
            rest = &after[2..];
        } else {
            out.push(c);
        }
    }
    out
}

/// Decode `=?utf-8?B?7ZWc6riA?=` in names, see RFC 2047. The standard does not allow it
/// there, but it is common.
fn decode_words(raw: &[u8]) -> Name {
    let Ok(text) = std::str::from_utf8(raw) else {
        return Name::Raw(raw.to_vec());
    };
    if !text.contains("=?") {
        return Name::Raw(raw.to_vec());
    }
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("=?") {
        let word = &rest[at + 2..];
        let mut parts = word.splitn(4, '?');
        let (charset, coding, content, end) =
            (parts.next(), parts.next(), parts.next(), parts.next());
        let decoded = (|| {
            let page = CodePage::for_label(charset?.split('*').next()?)?;
            let content = content?;
            let bytes = if coding?.eq_ignore_ascii_case("b") {
                let mut bytes = Vec::new();
                let mut decoder = Unpacked::new(Base64::new(content.as_bytes()));
                decoder.read_to_end(&mut bytes).ok()?;
                bytes
            } else {
                with_digits(content.replace('_', " ").as_bytes(), b'=')
            };
            Some((page.decode(&bytes), end?.strip_prefix('=')?))
        })();
        // Blanks between two such words do not count.
        let before = &rest[..at];
        if !before.trim().is_empty() || out.is_empty() || decoded.is_none() {
            out.push_str(before);
        }
        match decoded {
            Some((text, after)) => {
                out.push_str(&text);
                rest = after;
            }
            None => {
                out.push_str("=?");
                rest = word;
            }
        }
    }
    out.push_str(rest);
    Name::Text(out)
}

fn read_headers(lines: &mut Lines<'_>) -> Result<Headers> {
    let mut all: Vec<Vec<u8>> = Vec::new();
    let mut size = 0;
    while let Some(line) = lines.next()? {
        let text = lines.text();
        if text.trim_ascii().is_empty() {
            break;
        }
        size += text.len();
        match all.last_mut() {
            Some(last) if matches!(text.first(), Some(b' ' | b'\t')) => {
                if size <= MAX_HEADERS {
                    last.extend(text);
                }
            }
            _ if header(text).is_some() || text.starts_with(b"From ") => {
                if size <= MAX_HEADERS {
                    all.push(text.to_vec());
                }
            }
            _ => {
                // The content, although the empty line is missing.
                lines.go_to(line.start);
                break;
            }
        }
    }

    let mut headers = Headers::default();
    let mut other_name = None;
    for line in &all {
        let Some((name, value)) = header(line) else {
            continue;
        };
        match name.to_ascii_lowercase().as_slice() {
            b"content-type" => {
                let (kind, parameters) = parameters(value);
                headers.kind = kind;
                let boundary = parameters.iter().find(|(key, _)| key == "boundary");
                headers.boundary = boundary.map(|(_, value)| value.clone());
                other_name = name_parameter(&parameters, "name").or(other_name);
            }
            b"content-disposition" => {
                let (_, parameters) = parameters(value);
                headers.name = name_parameter(&parameters, "filename");
            }
            b"content-transfer-encoding" => headers.coding = parameters(value).0,
            // Of the parts of a saved web page.
            b"content-location" if other_name.is_none() => {
                let address = value.trim_ascii();
                let address = address.split(|c| matches!(c, b'?' | b'#')).next();
                let last = address.and_then(|a| a.rsplit(|&c| c == b'/').next());
                let last = last.filter(|name| !name.is_empty());
                other_name = last.map(|name| Name::Raw(with_digits(name, b'%')));
            }
            _ => {}
        }
    }
    headers.name = headers.name.or(other_name);
    Ok(headers)
}

/// Find the parts of a message.
pub(super) fn find(source: &SharedSource, ctx: &Ctx) -> Result<Vec<Member>> {
    let mut lines = Lines::new(source, ctx);
    let mut members = Vec::new();
    // What separates the parts, from the outermost to the innermost.
    let mut boundaries: Vec<Vec<u8>> = Vec::new();
    // An empty line in front of the message.
    while let Some(line) = lines.next()? {
        if !lines.text().trim_ascii().is_empty() {
            lines.go_to(line.start);
            break;
        }
    }
    let mut in_part = true;
    loop {
        let mut member = None;
        if in_part {
            let headers = read_headers(&mut lines)?;
            match headers.boundary {
                Some(boundary)
                    if headers.kind.starts_with("multipart/")
                        && !boundary.is_empty()
                        && boundaries.len() < MAX_DEPTH =>
                {
                    boundaries.push(boundary);
                }
                _ => member = Some(part(&headers, members.len())),
            }
        }
        let start = lines.position();
        let mut end = start;
        // The end of the line in front of a separator belongs to the separator.
        let found = loop {
            let Some(line) = lines.next()? else {
                end = lines.position();
                break None;
            };
            if let Some(found) = separator(lines.text(), &boundaries) {
                break Some(found);
            }
            end = line.end;
        };
        let is_cut = found.is_none() && !boundaries.is_empty();
        if is_cut && !members.is_empty() {
            // Even if nothing is there of the next part, somebody has to say that it is lost.
            member = member.or_else(|| Some(part(&Headers::default(), members.len())));
        }
        if let Some(mut member) = member {
            member.add_piece(start, end);
            if is_cut {
                let problem = "the end of the message is missing";
                member.set_problem(Error::truncated(problem));
            }
            // Messages have empty parts that nobody has put there.
            if start < end || is_cut || matches!(&member.name, Name::Raw(_) | Name::Text(_)) {
                members.push(member);
                ctx.limits().check_entries(members.len() as u64)?;
            }
        }
        let Some((level, is_last)) = found else {
            return Ok(members);
        };
        boundaries.truncate(if is_last { level } else { level + 1 });
        in_part = !is_last;
    }
}

/// Which of the separators a line is, and whether it is the last one.
fn separator(line: &[u8], boundaries: &[Vec<u8>]) -> Option<(usize, bool)> {
    let line = line.strip_prefix(b"--")?.trim_ascii_end();
    let levels = boundaries.iter().enumerate().rev();
    levels
        .filter_map(
            |(level, boundary)| match line.strip_prefix(&boundary[..])? {
                b"" => Some((level, false)),
                b"--" => Some((level, true)),
                _ => None,
            },
        )
        .next()
}

/// A part that is not divided any further.
fn part(headers: &Headers, number: usize) -> Member {
    let mut member = Member::new(match headers.coding.as_str() {
        "base64" => Coding::Base64,
        "quoted-printable" => Coding::QuotedPrintable,
        "x-uuencode" | "x-uue" | "uuencode" => Coding::Unknown,
        _ => Coding::Plain,
    });
    member.name = headers.name.clone().unwrap_or_else(|| {
        let (kind, detail) = headers.kind.split_once('/').unwrap_or(("text", "plain"));
        let is_ending = detail.len() < 8 && detail.bytes().all(|c| c.is_ascii_alphanumeric());
        let (name, ending) = match (kind, detail) {
            ("text", "html") => ("message", "html"),
            ("text", "calendar") => ("invitation", "ics"),
            ("text", _) => ("message", "txt"),
            ("message", _) => ("message", "eml"),
            ("image" | "audio" | "video", _) if is_ending => ("attachment", detail),
            _ => ("attachment", "bin"),
        };
        let number = number + 1;
        Name::Invented(format!("{name}-{number}.{ending}"))
    });
    member
}

/// A file that is nothing but Base64.
pub(super) fn whole_file(source: &SharedSource, name: &str) -> Member {
    let mut member = Member::new(Coding::Base64);
    member.add_piece(0, source.size());
    let name = match name.rsplit_once('.') {
        Some((name, _)) if !name.is_empty() => name.to_owned(),
        _ => format!("{name}.decoded"),
    };
    member.name = Name::Text(name);
    member
}

/// Reads the data of a part.
pub(super) fn quoted<R: Read + 'static>(text: R) -> Box<dyn Read> {
    Box::new(Unpacked::new(QuotedPrintable::new(text)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(value: &str) -> Name {
        let (_, parameters) = parameters(value.as_bytes());
        name_parameter(&parameters, "filename").unwrap()
    }

    #[test]
    fn names_in_all_ways_of_writing() {
        let korean = Name::Text("한글 이름.txt".into());
        for value in [
            "attachment; filename=\"=?UTF-8?B?7ZWc6riAIOydtOumhC50eHQ=?=\"",
            "attachment; filename=\"=?utf-8?Q?=ED=95=9C=EA=B8=80?= =?euc-kr?q?_=c0=cc=b8=a7.txt?=\"",
            "attachment; filename*=UTF-8''%ED%95%9C%EA%B8%80%20%EC%9D%B4%EB%A6%84.txt; filename=x",
            "attachment; filename*0*=utf-8'ko'%ED%95%9C%EA%B8%80%20; filename*1*=%EC%9D%B4%EB%A6%84; filename*2=.txt",
        ] {
            assert_eq!(name(value), korean, "{value}");
        }
        assert_eq!(
            name("inline; filename=\"a;\\\"b\\\".c\""),
            Name::Raw(b"a;\"b\".c".to_vec())
        );
        assert_eq!(name("inline; filename=\"=?x\""), Name::Text("=?x".into()));
    }
}
