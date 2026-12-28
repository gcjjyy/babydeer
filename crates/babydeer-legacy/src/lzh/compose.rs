//! Composing headers for new members.
//!
//! All get headers of level 2, which every program of the last thirty years can
//! read. Some rules go beyond what the format demands, because readers in wide use
//! rely on them: the reserved byte is 0x20, there is always a checksum, and all
//! directories end with a separator.
//!
//! **Names** beyond ASCII are a problem. Old programs know nothing but the code page
//! of the computer they run on, newer ones understand up to three hints about it. So
//! names are stored twice: in the code page that an old program is likely to use,
//! which is that of the language the name is written in, and in Unicode. Only the
//! latter has to be exact, see [`similar`].

use babydeer_codecs::crc16::crc16;
use babydeer_core::{
    charset::CodePage,
    entry::{EntryKind, Metadata},
    error::{Error, Result},
    time,
};

use super::header::os;

/// Largest size of all headers of a member.
const MAX_LEN: usize = 0xffff;

/// Longer comments are left out.
const MAX_COMMENT_LEN: usize = 16 * 1024;

/// Chooses the code page of names.
#[derive(Debug, Clone, Copy)]
pub(super) enum NamePages {
    /// By language. All names that fit into the page of the first one get the same.
    Auto(Option<CodePage>),
    Fixed(CodePage),
}

impl NamePages {
    pub fn new(choice: Option<&str>) -> Result<Self> {
        match choice {
            None | Some("auto") => Ok(NamePages::Auto(None)),
            Some(label) => CodePage::for_label(label)
                .filter(|&page| page_number(page).is_some())
                .map(NamePages::Fixed)
                .ok_or_else(|| {
                    Error::invalid_argument(format!("names cannot be stored as {label:?}"))
                }),
        }
    }

    /// A page that has all characters of a path, or similar ones, and those of the other
    /// texts, which are not stored in Unicode.
    fn page_for(&mut self, path: &str, others: &str) -> CodePage {
        let is_suitable = |page: &CodePage| {
            let encode = |text: &str| {
                let encoded = page.encode(text)?;
                // Some characters are replaced by similar ones, even by separators.
                let is_exact = page.decode_strict(&encoded).as_deref() == Some(text);
                is_exact.then_some(encoded)
            };
            let (directory, name) = split(path);
            let directory = encode(&similar(*page, directory));
            // This byte separates folders, but is also a letter of some alphabets.
            directory.is_some_and(|directory| !directory.contains(&0xff))
                && encode(&similar(*page, name)).is_some()
                && encode(others).is_some()
        };
        match self {
            NamePages::Fixed(page) => Some(*page).filter(is_suitable),
            NamePages::Auto(Some(page)) => Some(*page).filter(is_suitable),
            NamePages::Auto(first) => {
                let candidates = page_of_language(&[path, others].concat());
                *first = candidates.into_iter().find(is_suitable);
                *first
            }
        }
        .unwrap_or(CodePage::UTF_8)
    }
}

/// Divide a path behind the last slash.
fn split(path: &str) -> (&str, &str) {
    path.split_at(path.rfind('/').map_or(0, |i| i + 1))
}

/// The name with characters that Shift_JIS has in place of some others.
///
/// The Japanese standard and Microsoft disagree about the Unicode character of a few
/// signs. Computers other than those with Windows write the first one of each pair,
/// for example in 資料〜最終.txt, while Windows only knows the second one.
fn similar(page: CodePage, name: &str) -> String {
    if page != CodePage::JAPANESE {
        return name.to_owned();
    }
    let similar = |c| match c {
        '\u{301c}' => '\u{ff5e}', // wave dash, fullwidth tilde
        '\u{2016}' => '\u{2225}', // double vertical line, parallel to
        '\u{2212}' => '\u{ff0d}', // minus sign, fullwidth hyphen
        '\u{2014}' => '\u{2015}', // em dash, horizontal bar
        '\u{00a2}' => '\u{ffe0}', // cent signs
        '\u{00a3}' => '\u{ffe1}', // pound signs
        '\u{00a5}' => '\u{ffe5}', // yen signs
        '\u{00ac}' => '\u{ffe2}', // not signs
        c => c,
    };
    name.chars().map(similar).collect()
}

/// Candidates for the code page of a text.
fn page_of_language(text: &str) -> Vec<CodePage> {
    let has = |is_part: fn(char) -> bool| text.chars().any(is_part);
    if has(|c| matches!(c, '\u{1100}'..='\u{11ff}' | '\u{3130}'..='\u{318f}' | '가'..='힣')) {
        vec![CodePage::KOREAN]
    } else if has(|c| matches!(c, '\u{3040}'..='\u{30ff}' | '\u{ff61}'..='\u{ff9f}')) {
        vec![CodePage::JAPANESE]
    } else if has(|c| matches!(c, '\u{3400}'..='\u{9fff}')) {
        vec![
            CodePage::JAPANESE,
            CodePage::CHINESE_SIMPLIFIED,
            CodePage::CHINESE_TRADITIONAL,
        ]
    } else {
        Vec::new()
    }
}

fn page_number(page: CodePage) -> Option<u32> {
    if page == CodePage::UTF_8 {
        return Some(65001);
    }
    let label = page.label();
    let digits = label
        .strip_prefix("cp")
        .or_else(|| label.strip_prefix("windows-"))?;
    digits.parse().ok()
}

/// A header that lacks only what is not known before the data has been packed.
#[derive(Debug, Clone)]
pub(super) struct NewHeader {
    /// Without the sizes and the end.
    bytes: Vec<u8>,
    /// What could not be stored as it is: codes and messages of warnings.
    pub changes: Vec<(&'static str, &'static str)>,
}

/// What is known in the end.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct DataFacts {
    pub method: [u8; 3],
    pub packed_size: u64,
    pub size: u64,
    pub crc: u16,
}

/// Position of the checksum of the header, which always comes first.
const CRC_OFFSET: usize = 27;

/// Length of what [`NewHeader::complete`] adds at most.
const MAX_REST_LEN: usize = 19 + 3;

impl NewHeader {
    pub fn new(path: &str, meta: &Metadata, pages: &mut NamePages) -> Result<Self> {
        let mut changes = Vec::new();
        let path = match &meta.kind {
            EntryKind::Symlink { target } => {
                if path.contains('|') {
                    let message = "a vertical bar in the name of a link became an underscore";
                    changes.push(("name_changed", message));
                }
                // The first bar ends the name.
                format!("{}|{target}", path.replace('|', "_"))
            }
            EntryKind::Directory => format!("{path}/"),
            _ => path.to_owned(),
        };
        let (directory, name) = split(&path);
        let comment = meta.comment.as_deref().unwrap_or_default();
        let comment = if comment.len() > MAX_COMMENT_LEN {
            changes.push(("comment_not_stored", "the comment is too long"));
            ""
        } else {
            comment
        };
        let user = meta.user.as_deref().unwrap_or_default();
        let group = meta.group.as_deref().unwrap_or_default();
        let others = [user, group, comment].concat();
        let page = (!path.is_ascii() || !others.is_ascii()).then(|| pages.page_for(&path, &others));
        let encode = |text: &str| match page {
            // The page was chosen for having all characters.
            Some(page) => page.encode(text).unwrap_or_default(),
            None => text.as_bytes().to_vec(),
        };
        let encode_name = |name: &str| match page {
            Some(page) => encode(&similar(page, name)),
            None => encode(name),
        };

        // Windows has attributes instead of permissions. Links do not work there.
        let is_link = matches!(meta.kind, EntryKind::Symlink { .. });
        let is_windows = meta.unix_mode.is_none() && meta.dos_attributes.is_some() && !is_link;
        let seconds = meta.modified.map(|t| time::to_unix_nanos(t).0);
        // Zero means that the time is not known.
        let short_time = seconds.and_then(|s| u32::try_from(s).ok().filter(|&s| s > 0));
        let mut bytes = vec![0; CRC_OFFSET - 3];
        bytes[15..19].copy_from_slice(&short_time.unwrap_or(0).to_le_bytes());
        bytes[19] = 0x20;
        bytes[20] = 2;
        bytes[23] = if is_windows { os::WINDOWS } else { os::UNIX };

        extend(&mut bytes, 0x00, &[0; 2]);
        if !name.is_empty() {
            extend(&mut bytes, 0x01, &encode_name(name));
        }
        if !directory.is_empty() {
            let mut narrow = Vec::new();
            for component in directory.split_terminator('/') {
                narrow.extend(encode_name(component));
                narrow.push(0xff);
            }
            extend(&mut bytes, 0x02, &narrow);
        }
        if is_windows {
            let attributes = meta.dos_attributes.unwrap_or(0) as u16;
            extend(&mut bytes, 0x40, &attributes.to_le_bytes());
        } else {
            let (file_type, default) = match meta.kind {
                EntryKind::Directory => (0o040_000, None),
                EntryKind::Symlink { .. } => (0o120_000, Some(0o777)),
                _ => (0o100_000, None),
            };
            if let Some(mode) = meta.unix_mode.or(default) {
                let mode = (mode & 0o7777 | file_type) as u16;
                extend(&mut bytes, 0x50, &mode.to_le_bytes());
            }
            let id = |id: Option<u32>| id.and_then(|id| u16::try_from(id).ok());
            if let (Some(uid), Some(gid)) = (id(meta.uid), id(meta.gid)) {
                let ids = [gid.to_le_bytes(), uid.to_le_bytes()].concat();
                extend(&mut bytes, 0x51, &ids);
            }
            if !group.is_empty() {
                extend(&mut bytes, 0x52, &encode(group));
            }
            if !user.is_empty() {
                extend(&mut bytes, 0x53, &encode(user));
            }
        }
        let has_more_times = meta.created.is_some() || meta.accessed.is_some();
        if is_windows || has_more_times || seconds.is_some() && short_time.is_none() {
            let times = [meta.created, meta.modified, meta.accessed];
            let ticks = times.map(|t| t.map_or(0, time::to_filetime));
            extend(&mut bytes, 0x41, &ticks.map(u64::to_le_bytes).concat());
            let stored = time::from_filetime(ticks[1]).map(|t| time::to_unix_nanos(t).0);
            if stored != seconds {
                changes.push(("time_changed", "the time is too far away"));
            }
        }
        if let Some(number) = page.and_then(page_number) {
            extend(&mut bytes, 0x46, &number.to_le_bytes());
            if !name.is_empty() {
                extend(&mut bytes, 0x44, &encode_utf16(name));
            }
            if !directory.is_empty() {
                extend(&mut bytes, 0x45, &encode_utf16(directory));
            }
        }
        if !comment.is_empty() {
            extend(&mut bytes, 0x3f, &encode(comment));
        }
        if bytes.len() > MAX_LEN - MAX_REST_LEN {
            return Err(Error::unsupported_operation(
                "the name is too long for LZH archives",
            ));
        }
        Ok(NewHeader { bytes, changes })
    }

    /// The finished header. The facts have no influence on its length, but whether
    /// there is room for `large` sizes does.
    pub fn complete(&self, facts: &DataFacts, large: bool) -> Vec<u8> {
        let mut bytes = self.bytes.clone();
        let [a, b, c] = facts.method;
        bytes[2..7].copy_from_slice(&[b'-', a, b, c, b'-']);
        bytes[7..11].copy_from_slice(&(facts.packed_size as u32).to_le_bytes());
        bytes[11..15].copy_from_slice(&(facts.size as u32).to_le_bytes());
        bytes[21..23].copy_from_slice(&facts.crc.to_le_bytes());
        if large {
            let sizes = [facts.packed_size.to_le_bytes(), facts.size.to_le_bytes()];
            extend(&mut bytes, 0x42, &sizes.concat());
        }
        // There is no other extended header.
        bytes.extend([0; 2]);
        // A low byte of zero in the size would mean the end of the archive.
        if bytes.len() & 0xff == 0 {
            bytes.push(0);
        }
        let len = bytes.len() as u16;
        bytes[..2].copy_from_slice(&len.to_le_bytes());
        let checksum = crc16(&bytes);
        bytes[CRC_OFFSET..CRC_OFFSET + 2].copy_from_slice(&checksum.to_le_bytes());
        bytes
    }
}

/// Add an extended header. The size in front of it counts itself.
fn extend(header: &mut Vec<u8>, kind: u8, content: &[u8]) {
    // Whether everything fits is checked in the end.
    let len = u16::try_from(content.len() + 3).unwrap_or(u16::MAX);
    header.extend(len.to_le_bytes());
    header.push(kind);
    header.extend_from_slice(content);
}

/// UTF-16 with U+FFFF as separator.
fn encode_utf16(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .map(|unit| {
            if unit == u16::from(b'/') {
                0xffff
            } else {
                unit
            }
        })
        .flat_map(u16::to_le_bytes)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page_for(pages: &mut NamePages, text: &str) -> String {
        pages.page_for(text, "").label()
    }

    #[test]
    fn code_pages_follow_the_language() {
        let auto = || NamePages::new(None).unwrap();
        for (text, page) in [
            ("한글 문서.txt", "cp949"),
            ("日本語の文書.txt", "cp932"),
            ("文書.txt", "cp932"),
            ("简体中文文档.txt", "cp936"),
            ("Überschrift.txt", "utf-8"),
            ("한글과 ไทย.txt", "utf-8"),
        ] {
            assert_eq!(page_for(&mut auto(), text), page, "{text}");
        }
    }

    #[test]
    fn one_code_page_is_used_for_all_names_it_can_hold() {
        let mut pages = NamePages::new(Some("auto")).unwrap();
        assert_eq!(page_for(&mut pages, "日本語の文書"), "cp932");
        assert_eq!(page_for(&mut pages, "Привет"), "cp932");
        assert_eq!(page_for(&mut pages, "한글"), "utf-8");
        let mut pages = NamePages::new(Some("cp949")).unwrap();
        assert_eq!(page_for(&mut pages, "日本語"), "cp949");
        assert_eq!(page_for(&mut pages, "ไทย"), "utf-8");
    }

    #[test]
    fn japanese_names_of_other_systems_get_the_signs_of_windows() {
        let mut pages = NamePages::new(None).unwrap();
        let meta = Metadata {
            user: Some("山田".into()),
            ..Metadata::default()
        };
        // From the "Kernel" table of Windows: tilde, hyphen and yen sign.
        for (name, narrow) in [
            (
                "資料〜最終−版",
                &b"\x8e\x91\x97\xbf\x81\x60\x8d\xc5\x8f\x49\x81\x7c\x94\xc5"[..],
            ),
            ("100¥", b"100\x81\x8f"),
        ] {
            let header = NewHeader::new(name, &meta, &mut pages).unwrap().bytes;
            let has = |part: &[u8]| header.windows(part.len()).any(|bytes| bytes == part);
            assert!(has(narrow), "{name}");
            // The name itself stays as it is.
            assert!(has(&encode_utf16(name)), "{name}");
        }
        // Other texts are not stored in Unicode, so they have to be exact.
        assert_eq!(pages.page_for("資料", "〜").label(), "utf-8");
    }

    #[test]
    fn letters_do_not_become_separators() {
        let mut pages = NamePages::new(Some("windows-1251")).unwrap();
        // The byte of я separates folders.
        for (path, page) in [
            ("папка/я.txt", "windows-1251"),
            ("я/папка.txt", "utf-8"),
            ("папка/ящик/a.txt", "utf-8"),
        ] {
            assert_eq!(page_for(&mut pages, path), page, "{path}");
        }
    }

    #[test]
    fn unknown_code_pages_are_refused() {
        assert!(NamePages::new(Some("klingon")).is_err());
        // Has no number that could be stored.
        assert!(NamePages::new(Some("koi8-r")).is_err());
    }

    #[test]
    fn sizes_never_look_like_the_end() {
        let mut pages = NamePages::new(None).unwrap();
        let meta = Metadata::default();
        for len in 1..600 {
            let header = NewHeader::new(&"n".repeat(len), &meta, &mut pages).unwrap();
            for large in [false, true] {
                let bytes = header.complete(&DataFacts::default(), large);
                assert_ne!(bytes[0], 0);
                assert_eq!(
                    bytes.len(),
                    usize::from(u16::from_le_bytes([bytes[0], bytes[1]]))
                );
            }
        }
        assert!(NewHeader::new(&"n".repeat(65_500), &meta, &mut pages).is_err());
    }
}
