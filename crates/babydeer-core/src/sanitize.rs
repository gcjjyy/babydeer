//! Turning untrusted entry names into safe relative paths.
//!
//! This is the only place that decides which file names may be created on disk.
//! The rules are a pure function of the name and the target [`Platform`], so the
//! Windows rules are tested on every operating system.

use std::{
    borrow::Cow,
    path::{Path, PathBuf},
};

use unicode_normalization::{UnicodeNormalization, is_nfc};

use crate::error::{Error, ErrorCode, Result};

/// Longest file name component: bytes on Unix, UTF-16 units on Windows.
const MAX_COMPONENT: usize = 255;

/// Folders within folders. Real archives stay far below that, while a short name
/// made of slashes would keep the computer busy creating folders, and other
/// programs could not delete them again.
const MAX_DEPTH: usize = 256;

/// Longer endings of a name are not regarded as its extension.
const MAX_EXTENSION: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Windows,
    MacOs,
    Unix,
}

impl Platform {
    pub const fn current() -> Self {
        if cfg!(windows) {
            Platform::Windows
        } else if cfg!(target_vendor = "apple") {
            Platform::MacOs
        } else {
            Platform::Unix
        }
    }

    /// Length of a name in the unit in which the platform limits it.
    fn measure(self, name: &str) -> usize {
        match self {
            Platform::Windows => name.encode_utf16().count(),
            _ => name.len(),
        }
    }
}

/// A relative path that stays inside its base directory.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SafePath {
    components: Vec<String>,
    changed: bool,
}

impl SafePath {
    pub fn components(&self) -> &[String] {
        &self.components
    }

    /// Whether the name had to be altered to be safe on this platform.
    pub fn changed(&self) -> bool {
        self.changed
    }

    /// True for names like `./` which denote the destination itself.
    pub fn is_root(&self) -> bool {
        self.components.is_empty()
    }

    pub fn to_relative(&self) -> PathBuf {
        self.components.iter().collect()
    }

    pub fn under(&self, base: &Path) -> PathBuf {
        base.join(self.to_relative())
    }

    /// Remove leading components, as `tar --strip-components` does. `None` when
    /// nothing is left.
    pub fn strip(mut self, count: usize) -> Option<SafePath> {
        if self.components.len() <= count {
            return None;
        }
        self.components.drain(..count);
        Some(self)
    }

    /// Keep only the file name.
    #[must_use]
    pub fn flatten(mut self) -> SafePath {
        if self.components.len() > 1 {
            self.components.drain(..self.components.len() - 1);
        }
        self
    }
}

/// Clean up an entry name.
///
/// Harmless oddities (absolute paths, characters the platform cannot store,
/// decomposed Unicode) are repaired; attempts to climb out with `..` are
/// refused, because no legitimate archive contains them.
pub fn sanitize(name: &str, platform: Platform) -> Result<SafePath> {
    if name.contains('\0') {
        return Err(unsafe_path(name, "the name contains a NUL character"));
    }
    let mut components = Vec::new();
    let mut changed = name.starts_with('/');
    let separators: &[char] = match platform {
        Platform::Windows => &['/', '\\'],
        _ => &['/'],
    };
    for (i, part) in name.split(separators).enumerate() {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(unsafe_path(name, "the name climbs out with \"..\""));
        }
        // "C:/dir/file" is an absolute path written by a Windows tool.
        if i == 0 && is_drive(part) {
            changed = true;
            continue;
        }
        let clean = sanitize_component(part, platform)
            .ok_or_else(|| unsafe_path(name, "the name climbs out with \"..\""))?;
        // Recomposing Unicode is not worth a warning, everything else is.
        changed |= clean.1;
        components.push(clean.0);
        if components.len() > MAX_DEPTH {
            let why = format!("there are more than {MAX_DEPTH} folders within each other");
            return Err(Error::new(ErrorCode::NameTooLong, why).with_entry(name));
        }
    }
    Ok(SafePath {
        components,
        changed,
    })
}

/// The usual form of a name, whatever system it was made on: macOS takes
/// letters apart ("ㅎㅏㄴ" instead of "한").
pub(crate) fn composed(name: &str) -> Cow<'_, str> {
    if is_nfc(name) {
        Cow::Borrowed(name)
    } else {
        Cow::Owned(name.nfc().collect())
    }
}

/// The same for all names that some file system takes for one: they may differ in
/// upper and lower case, in how "é" is written, or in "ß" and "ss".
pub(crate) fn folded(name: &str) -> String {
    if name.is_ascii() {
        return name.to_ascii_lowercase();
    }
    // Not all letters have both cases, and some of them have several forms.
    let upper = name.nfd().flat_map(char::to_uppercase);
    upper.flat_map(char::to_lowercase).nfc().collect()
}

fn unsafe_path(name: &str, why: &'static str) -> Error {
    Error::new(ErrorCode::UnsafePath, why).with_entry(name)
}

pub(crate) fn is_drive(part: &str) -> bool {
    matches!(part.as_bytes(), [letter, b':'] if letter.is_ascii_alphabetic())
}

/// The cleaned component and whether it was altered, or `None` when Windows
/// would interpret it as `..`.
pub(crate) fn sanitize_component(part: &str, platform: Platform) -> Option<(String, bool)> {
    let windows = platform == Platform::Windows;
    let mut changed = false;
    let mut out: String = part
        .chars()
        .map(|c| {
            let bad = c.is_control()
                || is_bidi_override(c)
                || (windows && matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'));
            changed |= bad;
            if bad { '_' } else { c }
        })
        .collect();

    // macOS stores names decomposed ("ㅎㅏㄴ" instead of "한"); recompose them
    // everywhere else. APFS ignores the difference, so leave names alone there.
    if platform != Platform::MacOs && !is_nfc(&out) {
        out = out.nfc().collect();
    }

    if windows {
        // Win32 silently drops trailing dots and spaces, so "..  " means "..".
        let trimmed = out.trim_end_matches(['.', ' ']);
        if trimmed.is_empty() {
            if out.replace(' ', "") == ".." {
                return None;
            }
            out = "_".to_owned();
            changed = true;
        } else if trimmed.len() != out.len() {
            let keep = trimmed.len();
            out.truncate(keep);
            changed = true;
        }
        if is_reserved_on_windows(&out) {
            out.insert(0, '_');
            changed = true;
        }
    }

    if platform.measure(&out) > MAX_COMPONENT {
        out = shorten(&out, platform);
        changed = true;
    }
    Some((out, changed))
}

/// Characters that turn around the text that follows them and are used to disguise
/// extensions ("cod.exe" shown as "exe.doc"). Hebrew and Arabic names do contain
/// direction marks (U+200E, U+200F, U+061C), which stay; [`crate::display`] shows
/// them.
fn is_bidi_override(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Device names that Windows resolves in every directory, with any extension.
fn is_reserved_on_windows(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    let upper = stem.to_uppercase();
    if matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    let Some(digit) = upper
        .strip_prefix("COM")
        .or_else(|| upper.strip_prefix("LPT"))
    else {
        return false;
    };
    let mut chars = digit.chars();
    matches!(
        (chars.next(), chars.next()),
        (Some('0'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}'), None)
    )
}

/// Cut an over-long name, keeping its extension and adding a hash of the full
/// name so that different long names stay different.
fn shorten(name: &str, platform: Platform) -> String {
    let hash = crc32fast::hash(name.as_bytes());
    let (stem, extension) = split_extension(name, platform);
    append(stem, &format!("~{hash:08x}{extension}"), platform)
}

/// `name.ext` → `name (2).ext`, for something that cannot have its own name.
pub(crate) fn numbered(name: &str, number: u32, is_folder: bool, platform: Platform) -> String {
    let (stem, extension) = if is_folder {
        (name, "")
    } else {
        split_extension(name, platform)
    };
    append(stem, &format!(" ({number}){extension}"), platform)
}

/// The extension includes the dot. Names like `.profile` have none.
fn split_extension(name: &str, platform: Platform) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 && platform.measure(&name[dot + 1..]) <= MAX_EXTENSION => {
            name.split_at(dot)
        }
        _ => (name, ""),
    }
}

/// Add something to a name, which loses as much of its end as necessary.
fn append(name: &str, tail: &str, platform: Platform) -> String {
    let budget = MAX_COMPONENT.saturating_sub(platform.measure(tail));
    let mut out = String::new();
    let mut used = 0;
    for c in name.chars() {
        used += platform.measure(c.encode_utf8(&mut [0; 4]));
        if used > budget {
            break;
        }
        out.push(c);
    }
    out + tail
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(name: &str) -> String {
        sanitize(name, Platform::Windows)
            .unwrap()
            .components()
            .join("/")
    }

    fn unix(name: &str) -> String {
        sanitize(name, Platform::Unix)
            .unwrap()
            .components()
            .join("/")
    }

    #[test]
    fn ordinary_names_pass_unchanged() {
        for platform in [Platform::Windows, Platform::MacOs, Platform::Unix] {
            let p = sanitize("dir/한글 파일 (1).txt", platform).unwrap();
            assert_eq!(p.components(), ["dir", "한글 파일 (1).txt"]);
            assert!(!p.changed());
        }
    }

    #[test]
    fn climbing_out_is_refused() {
        for name in ["../x", "a/../../x", "a/..", ".."] {
            for platform in [Platform::Windows, Platform::MacOs, Platform::Unix] {
                let e = sanitize(name, platform).unwrap_err();
                assert_eq!(e.code(), ErrorCode::UnsafePath, "{name}");
            }
        }
        for name in ["a\\..\\..\\x", ".. /x", "a/. ./x"] {
            assert!(sanitize(name, Platform::Windows).is_err(), "{name}");
        }
        // Not a way out on Windows, but nothing one could create either.
        assert_eq!(win("..  ./x"), "_/x");
        assert!(sanitize("a\0b", Platform::Unix).is_err());
    }

    #[test]
    fn absolute_paths_become_relative() {
        assert_eq!(unix("/etc/passwd"), "etc/passwd");
        assert_eq!(win("C:\\Windows\\x.dll"), "Windows/x.dll");
        assert_eq!(win("\\\\server\\share\\x"), "server/share/x");
        assert_eq!(win("\\\\?\\C:\\x"), "_/C_/x");
        assert_eq!(unix("C:/x"), "x");
        assert!(sanitize("/etc/passwd", Platform::Unix).unwrap().changed());
    }

    #[test]
    fn windows_only_hazards() {
        // Alternate data stream.
        assert_eq!(win("a.txt:evil.exe"), "a.txt_evil.exe");
        // Relative to the current directory of a drive.
        assert_eq!(win("C:x"), "C_x");
        assert_eq!(win("CON"), "_CON");
        assert_eq!(win("dir/nul.tar.gz"), "dir/_nul.tar.gz");
        assert_eq!(win("com1 .txt"), "_com1 .txt");
        assert_eq!(win("LPT\u{b2}"), "_LPT\u{b2}");
        assert_eq!(win("conin$"), "_conin$");
        assert_eq!(win("console"), "console");
        assert_eq!(win("com10"), "com10");
        assert_eq!(win("name. . ."), "name");
        assert_eq!(win("..."), "_");
        assert_eq!(win("a<b>c|d?e*f\"g"), "a_b_c_d_e_f_g");
        // All of these are ordinary names elsewhere.
        assert_eq!(unix("a:b*c?"), "a:b*c?");
        assert_eq!(unix("CON"), "CON");
        assert_eq!(unix("back\\slash"), "back\\slash");
    }

    #[test]
    fn spoofing_and_terminal_tricks_are_neutralised_everywhere() {
        assert_eq!(unix("invoice\u{202e}fdp.exe"), "invoice_fdp.exe");
        assert_eq!(unix("a\x1b[31mb\nc"), "a_[31mb_c");
        // Direction marks are legitimate in Hebrew and Arabic names.
        assert_eq!(unix("a\u{200f}b"), "a\u{200f}b");
    }

    #[test]
    fn decomposed_hangul_is_recomposed_silently() {
        let nfd: String = "한글".nfd().collect();
        assert_ne!(nfd, "한글");
        let p = sanitize(&nfd, Platform::Unix).unwrap();
        assert_eq!(p.components(), ["한글"]);
        assert!(!p.changed());
        assert_eq!(sanitize(&nfd, Platform::MacOs).unwrap().components(), [nfd]);
    }

    #[test]
    fn names_that_are_one_for_some_disk_have_the_same_fold() {
        for (one, other) in [
            ("README.txt", "Readme.TXT"),
            ("Über", "u\u{308}ber"),
            ("한글", "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}"),
            ("STRASSE", "straße"),
            ("\u{fb01}le", "FILE"),
            // The end of a word matters for the usual conversion.
            ("ΟΔΟΣ", "οδος"),
            ("ΟΔΟΣ", "οδοσ"),
            ("\u{212a}", "k"),
        ] {
            assert_eq!(folded(one), folded(other), "{one} {other}");
        }
        for (one, other) in [("a", "b"), ("가", "각"), ("a b", "ab"), ("é", "e")] {
            assert_ne!(folded(one), folded(other), "{one} {other}");
        }
    }

    #[test]
    fn over_long_names_are_shortened_but_stay_distinct() {
        let long_a = format!("{}a.txt", "가".repeat(200));
        let long_b = format!("{}b.txt", "가".repeat(200));
        let (a, b) = (unix(&long_a), unix(&long_b));
        assert!(a.len() <= MAX_COMPONENT && a.ends_with(".txt"));
        assert_ne!(a, b);
        // 201 UTF-16 units fit on Windows.
        assert_eq!(win(&long_a), long_a);
        assert!(unix(&"x".repeat(10_000)).len() <= MAX_COMPONENT);
    }

    #[test]
    fn strip_and_flatten() {
        let p = sanitize("a/b/c.txt", Platform::Unix).unwrap();
        assert_eq!(p.clone().strip(2).unwrap().components(), ["c.txt"]);
        assert!(p.clone().strip(3).is_none());
        assert_eq!(p.flatten().components(), ["c.txt"]);
        assert!(sanitize("./", Platform::Unix).unwrap().is_root());
    }

    #[test]
    fn numbers_come_before_the_extension() {
        let unix = |name, is_folder| numbered(name, 2, is_folder, Platform::Unix);
        assert_eq!(unix("report.txt", false), "report (2).txt");
        assert_eq!(unix("Makefile", false), "Makefile (2)");
        assert_eq!(unix(".profile", false), ".profile (2)");
        assert_eq!(unix("v1.2", true), "v1.2 (2)");
        assert_eq!(unix("Dr. Smith and his friends", false).len(), 29);
        assert_eq!(numbered("a.txt", 10, false, Platform::Unix), "a (10).txt");
    }

    #[test]
    fn numbered_names_are_not_too_long() {
        let long = format!("{}.txt", "가".repeat(83));
        assert_eq!(long.len(), 253);
        for number in [2, 10, 4_000_000_000] {
            let name = numbered(&long, number, false, Platform::Unix);
            assert!(name.len() <= MAX_COMPONENT, "{}", name.len());
            assert!(name.ends_with(&format!(" ({number}).txt")));
            let name = numbered(&long, number, false, Platform::Windows);
            assert_eq!(name, format!("{} ({number}).txt", "가".repeat(83)));
        }
        let long = "x".repeat(255);
        for platform in [Platform::Unix, Platform::Windows] {
            for is_folder in [false, true] {
                let name = numbered(&long, 2, is_folder, platform);
                assert_eq!(name, format!("{} (2)", "x".repeat(251)));
            }
        }
    }

    #[test]
    fn folders_within_folders_have_a_limit() {
        let nested = |depth| "d/".repeat(depth);
        assert!(sanitize(&nested(256), Platform::Unix).is_ok());
        let e = sanitize(&nested(257), Platform::Unix).unwrap_err();
        assert_eq!(e.code(), ErrorCode::NameTooLong);
        // Slashes alone are no folders.
        assert_eq!(unix(&"/".repeat(100_000)), "");
        assert_eq!(unix(&"./".repeat(1000)), "");
    }
}
