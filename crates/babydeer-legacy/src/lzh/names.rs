//! Turning the names in headers into paths.
//!
//! Japanese archivers use Shift_JIS, Korean ones their own code page, and few of
//! them say so. That makes it impossible to look for separators before a name has
//! been decoded: the second byte of some Japanese characters is a backslash.

use babydeer_core::charset::{CodePage, NameDecoder, NameEncoding};

use super::header::{Header, Name, os};

/// How the names of one archive are encoded.
#[derive(Debug)]
pub(super) struct NameCodec {
    decoder: NameDecoder,
    /// Chosen by the user, which overrules everything but Unicode.
    fixed: bool,
}

/// A name ready for use.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct DecodedPath {
    pub path: String,
    /// The bytes it was decoded from, if there were characters beyond ASCII.
    pub raw: Option<Vec<u8>>,
    /// Target of a symbolic link.
    pub target: Option<String>,
}

impl NameCodec {
    pub fn new(members: &[Header], encoding: NameEncoding, locale: Option<&str>) -> Self {
        // Names with a known encoding must not influence the guess.
        let unknown = || {
            let unmarked = members.iter().filter(|m| declared_page(m).is_none());
            unmarked
                .flat_map(|m| [&m.directory, &m.file_name])
                .filter(|name| name.unicode.is_none())
                .map(|name| name.narrow.as_slice())
        };
        // Western users are the least likely source of old names in this format,
        // unless these come from systems without a Japanese tradition.
        let language = locale.unwrap_or("en").to_ascii_lowercase();
        let is_western_system = |m: &Header| matches!(m.os, os::AMIGA | os::UNIX | os::MAC);
        let locale = if language.starts_with("en") && !members.iter().any(is_western_system) {
            Some("ja")
        } else {
            locale
        };
        NameCodec {
            decoder: NameDecoder::new(unknown(), encoding, locale),
            fixed: matches!(encoding, NameEncoding::Fixed(_)),
        }
    }

    /// Name of the code page, if any of the names needs it.
    pub fn label(&self, members: &[Header]) -> Option<String> {
        let page = members.iter().find_map(|m| {
            let is_special = |name: &Name| name.unicode.is_none() && !name.narrow.is_ascii();
            (is_special(&m.directory) || is_special(&m.file_name)).then(|| self.page(m))
        });
        page.map(CodePage::label)
    }

    fn page(&self, member: &Header) -> CodePage {
        declared_page(member)
            .filter(|&page| !self.fixed || page == CodePage::UTF_8)
            .unwrap_or(self.decoder.code_page())
    }

    /// Decode a text other than a name, such as a comment.
    pub fn text(&self, member: &Header, bytes: &[u8]) -> Option<String> {
        let end = bytes.iter().rposition(|&b| b != 0)?;
        Some(self.decode(member, &bytes[..=end]))
    }

    fn decode(&self, member: &Header, bytes: &[u8]) -> String {
        let page = self.page(member);
        if page == self.decoder.code_page() {
            self.decoder.decode(bytes)
        } else {
            page.decode(bytes)
        }
    }

    pub fn path(&self, member: &Header, is_link: bool) -> DecodedPath {
        let decode = |name: &Name| match &name.unicode {
            Some(name) => name.clone(),
            None => self.decode(member, &name.narrow),
        };
        let mut path = decode(&member.directory);
        path.push_str(&decode(&member.file_name));
        let names = [&member.directory, &member.file_name];
        let mut raw = None;
        if names.iter().all(|name| name.unicode.is_none()) {
            let bytes = names.map(|name| name.narrow.as_slice()).concat();
            raw = Some(bytes).filter(|bytes| !bytes.is_ascii());
        }
        let mut target = None;
        if is_link && let Some((link, its_target)) = path.split_once('|') {
            target = Some(its_target.to_owned());
            raw = raw.and_then(|bytes| {
                let end = self.end_of(member, link, &bytes)?;
                Some(bytes[..end].to_vec()).filter(|bytes| !bytes.is_ascii())
            });
            path.truncate(link.len());
        }
        // The names of Unix files can contain a backslash, but only names in
        // extended headers may be meant that way.
        if member.os != os::UNIX || member.level < 2 {
            path = path.replace('\\', "/");
        }
        DecodedPath { path, raw, target }
    }

    /// The length of the name of a link, which ends with a vertical bar, in the stored
    /// form.
    fn end_of(&self, member: &Header, link: &str, bytes: &[u8]) -> Option<usize> {
        let bars: Vec<usize> = (0..bytes.len()).filter(|&i| bytes[i] == b'|').collect();
        // The byte may also be the second half of a character. A hostile name consists of
        // nothing else, so do not try them one after the other.
        let decode = |bar: usize| self.decode(member, &bytes[..bar]);
        let first = bars.partition_point(|&bar| decode(bar).len() < link.len());
        // If the last character has been cut in half, the length may be right all the same.
        let mut candidates = bars[first..].iter().copied().take(4);
        candidates.find(|&bar| decode(bar) == link)
    }
}

fn declared_page(member: &Header) -> Option<CodePage> {
    member.code_page.and_then(CodePage::for_number)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(directory: &[u8], name: &[u8]) -> Header {
        let mut header = Header::default();
        header.level = 2;
        header.directory.narrow = directory.to_vec();
        header.file_name.narrow = name.to_vec();
        header
    }

    fn decode_all(members: &[Header], locale: &str) -> Vec<String> {
        let codec = NameCodec::new(members, NameEncoding::Auto, Some(locale));
        members.iter().map(|m| codec.path(m, false).path).collect()
    }

    #[test]
    fn separators_are_found_after_decoding() {
        // The second byte of 表 and 能 is a backslash.
        let names = [
            member(b"", b"\x8f\x5c\x82\xa6\x82\xe9.txt"),
            member(b"", b"\x83\x5c\x83t\x83g\x5c\x94\x5c\x97\xcd.txt"),
        ];
        for locale in ["ja", "en", "ko"] {
            assert_eq!(
                decode_all(&names, locale),
                ["十える.txt", "ソフト/能力.txt"]
            );
        }
    }

    #[test]
    fn links_are_split_between_characters() {
        // The second byte of ポ is a vertical bar.
        let mut link = member(b"\x83\x7c/", b"\x83\x7c.txt|\x83\x7c\x83\x7c");
        link.os = os::UNIX;
        let codec = NameCodec::new(std::slice::from_ref(&link), NameEncoding::Auto, Some("ja"));
        assert_eq!(
            codec.path(&link, true),
            DecodedPath {
                path: "ポ/ポ.txt".into(),
                raw: Some(b"\x83\x7c/\x83\x7c.txt".to_vec()),
                target: Some("ポポ".into()),
            }
        );
    }

    #[test]
    fn hostile_names_of_links_take_no_time() {
        let mut link = member(
            b"",
            &[&b"\x83\x7c".repeat(500_000)[..], b"|target"].concat(),
        );
        link.os = os::UNIX;
        let codec = NameCodec::new(std::slice::from_ref(&link), NameEncoding::Auto, Some("ja"));
        let decoded = codec.path(&link, true);
        assert_eq!(decoded.path, "ポ".repeat(500_000));
        assert_eq!(decoded.raw.map(|raw| raw.len()), Some(1_000_000));
        assert_eq!(decoded.target.as_deref(), Some("target"));
    }

    #[test]
    fn declared_code_pages_beat_guesses_but_not_the_user() {
        let mut korean = member(b"", b"\xc7\xd1\xb1\xdb");
        korean.code_page = Some(949);
        let mut utf8 = member(b"", "한글".as_bytes());
        utf8.code_page = Some(65001);
        let members = [korean, utf8, member(b"", b"\x93\xfa\x96\x7b\x8c\xea")];
        assert_eq!(decode_all(&members, "ja"), ["한글", "한글", "日本語"]);
        let codec = NameCodec::new(&members, NameEncoding::Fixed(CodePage::WESTERN), Some("ja"));
        assert_eq!(codec.path(&members[0], false).path, "ÇÑ±Û");
        assert_eq!(codec.path(&members[1], false).path, "한글");
    }
}
