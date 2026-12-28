//! File names in the code page of the computer that made the archive.
//!
//! The format has no room for the name of the code page. In practice it is the
//! Korean one, because hardly anybody else has ever used ALZip.
//!
//! # Characters that the code page lacks
//!
//! They are written the way web browsers do it in forms: `&#128512;`, the number
//! of the Unicode character between `&#` and `;`. ALZip shows exactly that.
//! Reading our own archives restores the character. Since a name may contain
//! such a sequence by itself, only those are decoded that writing would have
//! produced:
//!
//! * Characters the code page has are never written as numbers, except for the
//!   backslash, which other programs take for a separator.
//! * An `&` in front of something that would be decoded is written as `&#38;`.

use babydeer_core::charset::{CodePage, NameDecoder, NameEncoding, detect};
use unicode_normalization::UnicodeNormalization;

/// Longest component most file systems can hold, in bytes.
const MAX_COMPONENT: usize = 255;

/// Find out the code page of an archive from all its non-ASCII texts.
pub fn code_page(names: &[&[u8]], encoding: NameEncoding, locale: Option<&str>) -> CodePage {
    if let NameEncoding::Fixed(page) = encoding {
        return page;
    }
    let names: Vec<&[u8]> = names.iter().copied().filter(|n| !n.is_ascii()).collect();
    let korean: Vec<&[u8]> = names
        .iter()
        .copied()
        .filter(|name| CodePage::KOREAN.decode_strict(name).is_some())
        .collect();
    let unicode: Vec<&str> = names
        .iter()
        .filter_map(|name| std::str::from_utf8(name).ok())
        .collect();
    if unicode.len() == names.len() {
        // The code of a few Korean syllables looks like a two-byte sequence of
        // UTF-8, so only longer ones prove something.
        let long = |name: &&str| name.chars().any(|c| c >= '\u{800}');
        if korean.len() < names.len() || unicode.iter().any(long) {
            return CodePage::UTF_8;
        }
        return CodePage::KOREAN;
    }
    // A few damaged names must not spoil the others.
    let native = locale.is_none_or(|l| l.to_ascii_lowercase().starts_with("ko"));
    if native && korean.iter().filter(|name| has_hangul(name)).count() * 2 >= names.len() {
        return CodePage::KOREAN;
    }
    if korean.len() * 10 >= names.len() * 9
        && (native || detect(korean, Some("ko")) == CodePage::KOREAN)
    {
        return CodePage::KOREAN;
    }
    detect(names, locale)
}

/// Whether a name that is valid in the Korean code page contains one of the 2,350
/// ordinary syllables. Western names hardly ever do, because it takes two accented
/// letters in a row.
fn has_hangul(name: &[u8]) -> bool {
    let mut bytes = name.iter();
    while let Some(lead) = bytes.next() {
        if !lead.is_ascii()
            && let Some(0xa1..) = bytes.next()
            && matches!(lead, 0xb0..=0xc8)
        {
            return true;
        }
    }
    false
}

/// Whether a character can be written as it is.
fn is_storable(c: char, page: CodePage) -> bool {
    match c {
        '\\' => false,
        '\0'..='\x7f' => true,
        _ => page.encode(c.encode_utf8(&mut [0; 4])).is_some(),
    }
}

/// Parse `#1234;` and return the character and what follows.
fn number(text: &str) -> Option<(char, &str)> {
    let text = text.strip_prefix('#')?;
    let len = text.bytes().take(8).take_while(u8::is_ascii_digit).count();
    let (digits, rest) = text.split_at_checked(len)?;
    let rest = rest.strip_prefix(';')?;
    if digits.starts_with('0') {
        return None;
    }
    Some((char::from_u32(digits.parse().ok()?)?, rest))
}

/// Decode the reference after an `&`, if it is one that we would have written.
fn reference(text: &str, page: CodePage) -> Option<(char, &str)> {
    let (c, rest) = number(text)?;
    let (mut target, mut behind) = (c, rest);
    while target == '&' {
        (target, behind) = number(behind)?;
    }
    (!is_storable(target, page)).then_some((c, rest))
}

fn unescape(text: String, page: CodePage) -> String {
    if !text.contains("&#") {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some((before, after)) = rest.split_once('&') {
        out.push_str(before);
        let (c, next) = reference(after, page).unwrap_or(('&', after));
        out.push(c);
        rest = next;
    }
    out.push_str(rest);
    out
}

/// Decodes the names of one archive.
#[derive(Debug, Clone, Copy)]
pub struct PathDecoder {
    decoder: NameDecoder,
}

impl PathDecoder {
    pub fn new(page: CodePage) -> Self {
        PathDecoder {
            decoder: NameDecoder::new([], NameEncoding::Fixed(page), None),
        }
    }

    pub fn code_page(self) -> CodePage {
        self.decoder.code_page()
    }

    /// Decode ordinary text.
    pub fn text(self, raw: &[u8]) -> String {
        self.decoder.decode(raw)
    }

    /// Decode the name of an entry. Folders lose their trailing slash.
    pub fn path(self, raw: &[u8]) -> String {
        let mut text = self.text(raw);
        if text.contains('\\') {
            text = text.replace('\\', "/");
        }
        let mut text = unescape(text, self.code_page());
        text.truncate(text.trim_end_matches('/').len());
        text
    }
}

/// A name as it is written to an archive.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct StoredPath {
    pub bytes: Vec<u8>,
    /// Components that will not look the same everywhere.
    pub changes: Vec<Change>,
}

/// A component of a name that is not stored as it was.
#[derive(Debug, PartialEq, Eq)]
pub struct Change {
    pub from: String,
    pub to: String,
    pub kind: ChangeKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    /// Letters consisting of several characters have become single characters.
    /// That makes no visible difference.
    Composed,
    /// There are numbers in place of characters, to be restored by the reader.
    Escaped,
    /// With numbers the name would have been too long for file systems, so the
    /// characters are lost.
    Shortened,
}

/// Convert a `/`-separated path. `None` if that is impossible.
pub fn encode_path(path: &str, page: CodePage) -> Option<StoredPath> {
    // The code page has pairs of characters that Unicode considers equivalent.
    // Normalising would confuse them, so it is only done where it is needed.
    if !path.contains('\\')
        && !path.contains("&#")
        && let Some(bytes) = page.encode(path)
    {
        return Some(StoredPath {
            bytes,
            changes: Vec::new(),
        });
    }
    let mut changes = Vec::new();
    let mut out = String::with_capacity(path.len());
    for component in path.split('/') {
        if !out.is_empty() {
            out.push('/');
        }
        let composed: String = component.nfc().collect();
        let mut stored = escape(&composed, page);
        let mut kind = ChangeKind::Composed;
        if stored != composed {
            kind = ChangeKind::Escaped;
            if stored.len() > MAX_COMPONENT {
                stored = shorten(&composed, page);
                kind = ChangeKind::Shortened;
            }
        }
        if stored != component {
            changes.push(Change {
                from: component.to_owned(),
                to: stored.clone(),
                kind,
            });
        }
        out.push_str(&stored);
    }
    Some(StoredPath {
        bytes: page.encode(&out)?,
        changes,
    })
}

fn escape(component: &str, page: CodePage) -> String {
    let mut out = String::with_capacity(component.len());
    for (at, c) in component.char_indices() {
        let write_number = match c {
            '&' => reference(&component[at + 1..], page).is_some(),
            _ => !is_storable(c, page),
        };
        if write_number {
            out.push_str(&format!("&#{};", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    out
}

/// Replace all characters the code page lacks and add a hash of the original
/// name, so that different names stay different.
fn shorten(component: &str, page: CodePage) -> String {
    let clean = |text: &str| -> String {
        let clean = text.chars();
        clean
            .map(|c| if is_storable(c, page) { c } else { '_' })
            .collect()
    };
    let (stem, extension) = match component.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() && extension.len() <= 20 => {
            (stem, format!(".{}", clean(extension)))
        }
        _ => (component, String::new()),
    };
    let tail = format!("~{:08x}{extension}", crc32fast::hash(component.as_bytes()));
    let mut stem = clean(stem);
    while stem.len() + tail.len() > MAX_COMPONENT && stem.pop().is_some() {}
    stem + &tail
}

#[cfg(test)]
mod tests {
    use super::*;

    const KOREAN: CodePage = CodePage::KOREAN;

    /// What other programs show. Our own decoder has to restore the path.
    fn shown(path: &str) -> String {
        let stored = encode_path(path, KOREAN).unwrap();
        let shown = KOREAN.decode_strict(&stored.bytes).unwrap();
        assert_eq!(PathDecoder::new(KOREAN).path(&stored.bytes), path);
        let pairs = std::iter::zip(path.split('/'), shown.split('/'));
        let changed: Vec<_> = pairs.filter(|(from, to)| from != to).collect();
        let changes = stored.changes.iter();
        let reported: Vec<_> = changes.map(|c| (&*c.from, &*c.to)).collect();
        assert_eq!(reported, changed);
        shown
    }

    #[test]
    fn storable_names_stay_as_they_are() {
        for path in [
            "plain.txt",
            "한글 폴더/뷁테스트.txt",
            "日本語/カタカナ.txt",
            "Русский/ΑΒΓ αβγ",
            "R&D; &# &#x41; &#65; &#; &#38; &amp;",
            "&#0128512; &#1114112; &#55357; &#99999999999;",
        ] {
            assert_eq!(shown(path), path);
        }
    }

    #[test]
    fn other_characters_become_numbers_and_come_back() {
        for (path, expected) in [
            ("😀.txt", "&#128512;.txt"),
            ("caf\u{e9}/\u{e9}", "caf&#233;/&#233;"),
            ("back\\slash", "back&#92;slash"),
            // Names that look as if something had been replaced.
            ("&#128512;", "&#38;#128512;"),
            ("&#38;#128512;", "&#38;#38;#128512;"),
            ("&#38;#38;#92;", "&#38;#38;#38;#92;"),
            ("&#38;😀", "&#38;&#128512;"),
            ("&#92", "&#92"),
        ] {
            assert_eq!(shown(path), expected);
        }
    }

    #[test]
    fn decomposed_names_are_composed() {
        let decomposed: String = "한글 😀".nfd().collect();
        let stored = encode_path(&decomposed, KOREAN).unwrap();
        assert_eq!(PathDecoder::new(KOREAN).path(&stored.bytes), "한글 😀");
        assert_eq!(stored.changes[0].kind, ChangeKind::Escaped);
        let decomposed: String = "가/나/dir".nfd().collect();
        let stored = encode_path(&decomposed, KOREAN).unwrap();
        assert_eq!(PathDecoder::new(KOREAN).path(&stored.bytes), "가/나/dir");
        let kinds: Vec<_> = stored.changes.iter().map(|c| c.kind).collect();
        assert_eq!(kinds, [ChangeKind::Composed; 2]);
        // Two codes for equivalent characters; both must survive.
        assert_eq!(shown("樂 \u{f914}"), "樂 \u{f914}");
    }

    #[test]
    fn long_escapes_are_shortened_without_colliding() {
        let long = |last: char| format!("폴더/{}{last}.txt", "ก".repeat(80));
        let [a, b] = ['ก', 'ข'].map(|last| {
            let stored = encode_path(&long(last), KOREAN).unwrap();
            assert_eq!(stored.changes[0].kind, ChangeKind::Shortened);
            PathDecoder::new(KOREAN).path(&stored.bytes)
        });
        assert_ne!(a, b);
        for name in [a, b] {
            let name = name.strip_prefix("폴더/").unwrap();
            assert!(name.len() <= MAX_COMPONENT && name.ends_with(".txt"));
        }
        // Long names without such characters are nobody's business.
        let long = "가".repeat(200);
        assert_eq!(shown(&long), long);
    }

    #[test]
    fn separators_and_trailing_slashes() {
        let decoder = PathDecoder::new(KOREAN);
        assert_eq!(decoder.path(b"a\\b/c\\"), "a/b/c");
        assert_eq!(decoder.path(b"a&#92;b"), "a\\b");
        assert_eq!(decoder.path(b"&#47;&#46;&#46;"), "&#47;&#46;&#46;");
    }

    fn guess(page: CodePage, names: &[&str], locale: Option<&str>) -> CodePage {
        let raw: Vec<Vec<u8>> = names.iter().map(|n| page.encode(n).unwrap()).collect();
        let raw: Vec<&[u8]> = raw.iter().map(Vec::as_slice).collect();
        code_page(&raw, NameEncoding::Auto, locale)
    }

    #[test]
    fn code_pages_are_detected() {
        use CodePage as P;
        for (page, names, locale) in [
            // These bytes are valid UTF-8 as well.
            (P::KOREAN, &["책.txt"][..], None),
            (P::KOREAN, &["체.hwp", "책.txt"], Some("en-US")),
            (P::KOREAN, &["뷁테스트.txt"], Some("de-DE")),
            (P::KOREAN, &["日本語.txt", "Русский"], Some("ko_KR.UTF-8")),
            (P::KOREAN, &["日本語.txt", "カタカナ"], None),
            (P::UTF_8, &["책.txt", "안녕"], Some("ko")),
            (P::UTF_8, &["日本語"], None),
            (P::WESTERN, &["caf\u{e9}_clair.txt"], None),
            (P::WESTERN, &["\u{c4}rger.txt", "\u{dc}bung"], Some("de-DE")),
            (P::JAPANESE, &["これはテストです.txt"], Some("ja-JP")),
        ] {
            assert_eq!(guess(page, names, locale), page, "{names:?}");
        }
    }

    #[test]
    fn damaged_names_do_not_spoil_the_others() {
        for (good, locale) in [(20, Some("en-US")), (2, None), (1, Some("ko-KR"))] {
            let mut raw: Vec<Vec<u8>> = (0..good)
                .map(|i| KOREAN.encode(&format!("파일{i}")).unwrap())
                .collect();
            raw.push(b"\xff\x01\xc7".to_vec());
            let raw: Vec<&[u8]> = raw.iter().map(Vec::as_slice).collect();
            assert_eq!(code_page(&raw, NameEncoding::Auto, locale), KOREAN);
        }
    }

    #[test]
    fn western_names_do_not_look_korean() {
        let page = CodePage::WESTERN;
        for text in [
            "caf\u{e9}",
            "\u{c4}rger",
            "gr\u{fc}\u{df}e",
            "\u{c4}\u{d6}",
            "\u{c9}t\u{e9}",
        ] {
            let raw = page.encode(text).unwrap();
            let expected = text == "\u{c4}\u{d6}";
            assert_eq!(has_hangul(&raw), expected, "{text}");
        }
        assert!(has_hangul(&KOREAN.encode("ab뷁c테스트").unwrap()));
    }
}
