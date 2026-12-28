//! The names of volumes.
//!
//! `NAME.ARJ` is followed by `NAME.A01` to `NAME.A99`, then `NAME.100` and so on. After
//! a self-extracting `NAME.EXE` there may also be `NAME.E01` and so on. A set that
//! begins with `NAME.001` goes on with `NAME.002`; the engine joins these files.
//!
//! On request ARJ puts the numbers in front of the extension, where they replace the
//! last three letters: `ARCHIVE.ARJ`, `ARCH001.ARJ`, `ARCH002.ARJ`. Nobody can tell from
//! the name of such a volume what the first one is called.

use std::path::{Path, PathBuf};

use babydeer_core::source::FileSource;

use super::header;
use crate::peek::Peeker;

/// The first volume of the set that `path` belongs to, if it is a later one.
pub(super) fn first(path: &Path) -> Option<PathBuf> {
    let extension = path.extension()?.to_str()?;
    let (letter, digits) = match extension.as_bytes() {
        [letter, digits @ ..] if letter.is_ascii_alphabetic() => {
            (letter.to_ascii_lowercase(), digits)
        }
        // Smaller numbers are used by many programs. The engine knows how to join them.
        [b'1'..=b'9', _, _] => (b'a', extension.as_bytes()),
        _ => return None,
    };
    if !(2..=3).contains(&digits.len()) || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let extensions: &[&str] = match letter {
        b'a' => &["arj", "ARJ", "exe", "EXE"],
        b'e' => &["exe", "EXE"],
        _ => return None,
    };
    // Volumes of ALZ archives have the same names, so the content has to decide.
    let source = FileSource::shared(path).ok()?;
    let main = header::read(&mut Peeker::new(source), 0).ok()??;
    if !main.is_main() {
        return None;
    }
    let mut names = extensions.iter().map(|e| path.with_extension(e));
    names.find(|name| name.is_file())
}

/// The volume with the given number, which is 0 for the first one. `Err` has the name
/// it should have if there is none.
pub(super) fn find(first: &Path, number: u32, is_numbered: bool) -> Result<PathBuf, PathBuf> {
    let own_extension = first.extension().unwrap_or_default().to_string_lossy();
    let is_upper = own_extension.chars().any(char::is_uppercase);
    let extension = match number {
        _ if own_extension == "001" => format!("{:03}", number + 1),
        1..100 => format!("a{number:02}"),
        _ => number.to_string(),
    };
    let mut names = vec![
        first.with_extension(&extension),
        first.with_extension(extension.to_uppercase()),
    ];
    if is_upper {
        names.reverse();
    }
    if own_extension.eq_ignore_ascii_case("exe") && number < 100 {
        names.push(first.with_extension(format!("e{number:02}")));
        names.push(first.with_extension(format!("E{number:02}")));
    }
    if is_numbered {
        let stem = first.file_stem().unwrap_or_default().to_string_lossy();
        let kept = stem.chars().count().saturating_sub(3);
        let stem: String = stem.chars().take(kept).collect();
        let name = format!("{stem}{number:03}.{own_extension}");
        names.insert(0, first.with_file_name(name));
    }
    let found = names.iter().find(|name| name.is_file()).cloned();
    found.ok_or_else(|| names.swap_remove(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volumes_have_several_kinds_of_names() {
        let folder = tempfile::tempdir().unwrap();
        let touch = |name: &str| {
            let path = folder.path().join(name);
            std::fs::write(&path, "").unwrap();
            path
        };
        for (first, number, is_numbered, name) in [
            ("a.arj", 1, false, "a.a01"),
            ("a.arj", 99, false, "a.a99"),
            ("a.arj", 100, false, "a.100"),
            ("B.ARJ", 1, false, "B.A01"),
            ("c.arj", 2, false, "c.A02"),
            ("d.exe", 1, false, "d.e01"),
            ("e.exe", 1, false, "e.a01"),
            ("폴더 압축.arj", 1, true, "폴더001.arj"),
            // The engine has already joined what it has found.
            ("f.001", 2, false, "f.003"),
            // The flag may mean something else.
            ("archive.arj", 1, true, "archive.a01"),
        ] {
            let first = touch(first);
            let expected = first.with_file_name(name);
            find(&first, number, is_numbered).unwrap_err();
            touch(name);
            let found = find(&first, number, is_numbered).unwrap();
            // Windows and macOS find a file whatever the case of the letters is.
            assert!(found.is_file(), "{found:?}");
            assert!(
                found.as_os_str().eq_ignore_ascii_case(&expected),
                "{found:?}"
            );
        }
        let missing = find(&folder.path().join("X.ARJ"), 7, false).unwrap_err();
        assert!(missing.ends_with("X.A07"));
    }
}
