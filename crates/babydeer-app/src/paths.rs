//! Paths as text that leads back to them, for JSON.
//!
//! The names of files are bytes on Linux, and old disks and archives leave some
//! behind that are not UTF-8. They have to survive the way to a window and back, so
//! each byte that belongs to no character becomes one of a private area of Unicode,
//! U+EF80 to U+EFFF. What was one of those characters already is treated the same
//! way, so that no two paths have the same text.
//!
//! Fields take `#[serde(with = "crate::paths")]`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de::DeserializeOwned};

#[cfg(all(unix, not(target_os = "macos")))]
const PRIVATE: std::ops::RangeInclusive<char> = '\u{ef80}'..='\u{efff}';

/// The text for a path. It is the path itself, unless that is not Unicode.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn to_text(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut text = String::new();
    let escape = |byte: &u8| char::from_u32(0xef00 + u32::from(*byte));
    for chunk in path.as_os_str().as_bytes().utf8_chunks() {
        for c in chunk.valid().chars() {
            if PRIVATE.contains(&c) {
                let mut buffer = [0; 4];
                text.extend(
                    c.encode_utf8(&mut buffer)
                        .as_bytes()
                        .iter()
                        .filter_map(escape),
                );
            } else {
                text.push(c);
            }
        }
        text.extend(chunk.invalid().iter().filter_map(escape));
    }
    text
}

/// The path for a text made by [`to_text`].
#[cfg(all(unix, not(target_os = "macos")))]
pub fn from_text(text: &str) -> PathBuf {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};
    let mut bytes = Vec::with_capacity(text.len());
    for c in text.chars() {
        if PRIVATE.contains(&c) {
            // The lowest eight bits are the byte.
            bytes.push(c as u8);
        } else {
            bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        }
    }
    OsString::from_vec(bytes).into()
}

/// The text for a path. macOS has only Unicode names, and Windows next to no others.
#[cfg(not(all(unix, not(target_os = "macos"))))]
pub fn to_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// The path for a text made by [`to_text`].
#[cfg(not(all(unix, not(target_os = "macos"))))]
pub fn from_text(text: &str) -> PathBuf {
    PathBuf::from(text)
}

/// What fields with paths look like.
pub(crate) trait Field {
    type Text: Serialize + DeserializeOwned;
    fn to_text(&self) -> Self::Text;
    fn from_text(text: Self::Text) -> Self;
}

impl Field for PathBuf {
    type Text = String;

    fn to_text(&self) -> String {
        to_text(self)
    }

    fn from_text(text: String) -> Self {
        from_text(&text)
    }
}

impl<T: Field> Field for Option<T> {
    type Text = Option<T::Text>;

    fn to_text(&self) -> Self::Text {
        self.as_ref().map(T::to_text)
    }

    fn from_text(text: Self::Text) -> Self {
        text.map(T::from_text)
    }
}

impl<T: Field> Field for Vec<T> {
    type Text = Vec<T::Text>;

    fn to_text(&self) -> Self::Text {
        self.iter().map(T::to_text).collect()
    }

    fn from_text(text: Self::Text) -> Self {
        text.into_iter().map(T::from_text).collect()
    }
}

pub(crate) fn serialize<T: Field, S: Serializer>(field: &T, to: S) -> Result<S::Ok, S::Error> {
    field.to_text().serialize(to)
}

pub(crate) fn deserialize<'de, T: Field, D: Deserializer<'de>>(from: D) -> Result<T, D::Error> {
    T::Text::deserialize(from).map(T::from_text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_paths_are_their_own_text() {
        for path in [
            "/home/mina/사진 (2).zip",
            "C:\\Users\\Mina\\a.7z",
            "e\u{301}",
            "",
        ] {
            assert_eq!(to_text(Path::new(path)), path);
            assert_eq!(from_text(path), Path::new(path));
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn names_that_are_not_unicode_survive() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
        let korean: &[u8] = b"/home/mina/\xc7\xd1\xb1\xdb.zip";
        let private = "\u{ef80}.zip".as_bytes();
        for bytes in [korean, private, b"\xff", b"a\xef\xbe", b"\xed\xa0\x80"] {
            let path = Path::new(OsStr::from_bytes(bytes));
            let text = to_text(path);
            assert_eq!(from_text(&text), path, "{text:?}");
        }
        assert_ne!(
            to_text(Path::new(OsStr::from_bytes(b"\x80.zip"))),
            to_text(Path::new("\u{ef80}.zip"))
        );
    }
}
