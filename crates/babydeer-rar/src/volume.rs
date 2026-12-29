//! The files of a multi-volume archive.
//!
//! Volumes do not know the names of their siblings, so these have to be derived
//! from the name of the file at hand. There are two schemes:
//!
//! * `name.part1.rar`, `name.part2.rar`, ... The number may have leading zeros.
//!   In general RAR counts up the last number in the name.
//! * `name.rar`, `name.r00`, `name.r01`, ..., `name.r99`, `name.s00`, ... The only
//!   one before RAR 3.0.
//!
//! In both, the first volume can be a program (`.exe` or `.sfx`).
//!
//! An archive is opened from its first volume, whichever one was chosen. If a
//! volume is missing, that is an error, unless damage is to be tolerated: then the
//! next one that exists takes its place.
//!
//! The facts come from archives made by RAR 2.90 to 7.00.

use std::{
    collections::VecDeque,
    ffi::OsString,
    fmt, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use babydeer_core::{
    Result,
    source::{FileSource, SharedSource, Source, SourceExt},
};

use crate::{MAGIC, header4, header5};

/// Extensions of a first volume.
const FIRST_EXTENSIONS: [&str; 3] = ["rar", "exe", "sfx"];

/// How the volumes of a set are named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Naming {
    /// `.part1.rar`
    Numbered,
    /// `.rar`, `.r00`
    Extension,
}

fn extension(path: &Path) -> &str {
    path.extension().and_then(|e| e.to_str()).unwrap_or("")
}

/// The letter after `letter` in the names of volumes.
fn next_letter(letter: char) -> Option<char> {
    char::from_u32(u32::from(letter) + 1).filter(char::is_ascii_alphabetic)
}

/// `text` in capitals if the name it belongs to is.
fn like(model: &str, text: String) -> String {
    let capitals = model.bytes().any(|b| b.is_ascii_uppercase())
        && !model.bytes().any(|b| b.is_ascii_lowercase());
    if capitals {
        text.to_ascii_uppercase()
    } else {
        text
    }
}

fn is_number(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// Splits `part07` into `part` and `07`.
fn part_number(extension: &str) -> Option<(&str, &str)> {
    let (word, digits) = extension.split_at_checked(4)?;
    (word.eq_ignore_ascii_case("part") && is_number(digits)).then_some((word, digits))
}

/// Splits `r07` into `r` and `07`.
fn old_number(extension: &str) -> Option<(char, &str)> {
    let mut chars = extension.chars();
    let letter = chars.next()?;
    let digits = chars.as_str();
    (matches!(letter.to_ascii_lowercase(), 'r'..='z') && digits.len() == 2 && is_number(digits))
        .then_some((letter, digits))
}

/// The number after `digits`, at least as wide.
fn successor(digits: &str) -> Option<String> {
    let next = digits.parse::<u64>().ok()?.checked_add(1)?;
    Some(format!("{next:0width$}", width = digits.len()))
}

/// Replaces `part1.rar` in `name.part1.rar`.
fn with_extensions(path: &Path, inner: &str, outer: &str) -> PathBuf {
    let stem = Path::new(path.file_stem().unwrap_or_default()).with_extension(inner);
    let mut name: OsString = stem.into_os_string();
    name.push(".");
    name.push(outer);
    path.with_file_name(name)
}

/// The name of the volume after `path`.
pub(crate) fn next_name(path: &Path, naming: Naming) -> Option<PathBuf> {
    let current = extension(path);
    // Only the first volume can be a program.
    let outer = match current.to_ascii_lowercase().as_str() {
        "exe" | "sfx" => like(current, "rar".to_owned()),
        _ => current.to_owned(),
    };
    match naming {
        Naming::Extension => {
            let next = match old_number(current) {
                Some((letter, "99")) => format!("{}00", next_letter(letter)?),
                Some((letter, digits)) => format!("{letter}{}", successor(digits)?),
                None => like(current, "r00".to_owned()),
            };
            Some(path.with_extension(next))
        }
        Naming::Numbered => {
            let stem = Path::new(path.file_stem()?);
            if let Some((word, digits)) = part_number(extension(stem)) {
                let inner = format!("{word}{}", successor(digits)?);
                return Some(with_extensions(path, &inner, &outer));
            }
            let stem = stem.to_str()?;
            let end = stem.rfind(|c: char| c.is_ascii_digit())? + 1;
            let start = stem[..end]
                .rfind(|c: char| !c.is_ascii_digit())
                .map_or(0, |at| {
                    at + stem[at..].chars().next().map_or(1, char::len_utf8)
                });
            let next = successor(&stem[start..end])?;
            let name = format!("{}{next}{}.{outer}", &stem[..start], &stem[end..]);
            Some(path.with_file_name(name))
        }
    }
}

/// The first volume of the set `path` belongs to if its name says that it is a
/// later one. The result need not exist.
pub(crate) fn first_name(path: &Path) -> Option<PathBuf> {
    let current = extension(path);
    let candidates: Vec<PathBuf> = if let Some((letter, _)) = old_number(current) {
        let word = |e: &str| like(&letter.to_string(), e.to_owned());
        FIRST_EXTENSIONS
            .iter()
            .map(|e| path.with_extension(word(e)))
            .collect()
    } else {
        let stem = Path::new(path.file_stem()?);
        let (word, digits) = part_number(extension(stem))?;
        if digits.parse() == Ok(1u32) {
            return None;
        }
        // `part10` can follow both `part9` and `part09`.
        (1..=digits.len())
            .rev()
            .flat_map(|width| {
                let inner = format!("{word}{:0width$}", 1);
                let outer = std::iter::once(current.to_owned())
                    .chain(FIRST_EXTENSIONS.map(|e| like(current, e.to_owned())));
                outer.map(move |outer| with_extensions(path, &inner, &outer))
            })
            .collect()
    };
    if !may_be_volume(path) {
        return None;
    }
    let existing = candidates.iter().find(|c| c.is_file());
    existing.or(candidates.first()).cloned()
}

/// Whether the content of a file contradicts its name. Other formats have similar
/// names, `.z01` for example, and people give them to complete archives.
fn may_be_volume(path: &Path) -> bool {
    /// Longer than any main header that matters.
    const HEAD: usize = 64;
    let head = FileSource::shared(path).and_then(|file| file.read_up_to_at(0, HEAD));
    let head = head.unwrap_or_default();
    match head.strip_prefix(MAGIC) {
        Some([0, header @ ..]) => header4::is_volume(header).unwrap_or(true),
        Some([1, 0, header @ ..]) => header5::is_volume(header).unwrap_or(true),
        Some(_) => true,
        None => crate::early::is_volume(&head),
    }
}

/// The names that would follow after `path` if it is missing.
pub(crate) fn later_names(path: &Path, naming: Naming) -> impl Iterator<Item = PathBuf> {
    /// Nobody has lost more volumes than that and still wants to go on.
    const MOST: usize = 1000;
    let next = move |path: &PathBuf| next_name(path, naming);
    std::iter::successors(next_name(path, naming), next).take(MOST)
}

/// The volume after `path`: the first existing file among the possible names,
/// or the most likely name if there is none.
pub(crate) fn find_next(path: &Path, naming: Naming) -> Option<(PathBuf, bool)> {
    let other = match naming {
        Naming::Numbered => Naming::Extension,
        Naming::Extension => Naming::Numbered,
    };
    let likely = next_name(path, naming);
    for name in [likely.clone(), next_name(path, other)]
        .into_iter()
        .flatten()
    {
        if name != path && name.is_file() {
            return Some((name, true));
        }
    }
    likely.map(|name| (name, false))
}

/// Keeps the most recently used volumes open.
///
/// Sets of several hundred volumes exist, more files than some systems let a
/// program open at a time.
#[derive(Default)]
pub(crate) struct FilePool(Mutex<VecDeque<(PathBuf, SharedSource)>>);

impl FilePool {
    const MAX_OPEN: usize = 32;

    fn get(&self, path: &Path) -> Result<SharedSource> {
        let mut open = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(at) = open.iter().position(|(p, _)| p == path)
            && let Some(found) = open.remove(at)
        {
            let source = Arc::clone(&found.1);
            open.push_front(found);
            return Ok(source);
        }
        let source = FileSource::shared(path)?;
        open.truncate(Self::MAX_OPEN - 1);
        open.push_front((path.to_path_buf(), Arc::clone(&source)));
        Ok(source)
    }

    /// A source that opens the file whenever it is needed.
    pub fn source(self: &Arc<Self>, path: &Path) -> Result<SharedSource> {
        Ok(Arc::new(PooledFile {
            size: self.get(path)?.size(),
            path: path.to_path_buf(),
            pool: Arc::clone(self),
        }))
    }
}

impl fmt::Debug for FilePool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FilePool").finish_non_exhaustive()
    }
}

struct PooledFile {
    pool: Arc<FilePool>,
    path: PathBuf,
    size: u64,
}

impl Source for PooledFile {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.pool.get(&self.path)?.read_at(offset, buf)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn next(name: &str, naming: Naming) -> String {
        let path = Path::new("/dir.x").join(name);
        let next = next_name(&path, naming).unwrap();
        assert_eq!(next.parent(), path.parent());
        next.file_name().unwrap().to_str().unwrap().to_owned()
    }

    #[test]
    fn counting_up_numbers() {
        let next = |name| next(name, Naming::Numbered);
        assert_eq!(next("a.part1.rar"), "a.part2.rar");
        assert_eq!(next("a.part9.rar"), "a.part10.rar");
        assert_eq!(next("a.part09.rar"), "a.part10.rar");
        assert_eq!(next("a.part999.rar"), "a.part1000.rar");
        assert_eq!(next("a1.part01.exe"), "a1.part02.rar");
        assert_eq!(next("A.PART1.RAR"), "A.PART2.RAR");
        assert_eq!(next("disk 7 of 20.rar"), "disk 7 of 21.rar");
        assert_eq!(next("앨범1.rar"), "앨범2.rar");
        assert_eq!(next("v1앨범.rar"), "v2앨범.rar");
        assert!(next_name(Path::new("none.rar"), Naming::Numbered).is_none());
    }

    #[test]
    fn counting_up_extensions() {
        let next = |name| next(name, Naming::Extension);
        assert_eq!(next("a.rar"), "a.r00");
        assert_eq!(next("a.r00"), "a.r01");
        assert_eq!(next("a.r99"), "a.s00");
        assert_eq!(next("a.exe"), "a.r00");
        assert_eq!(next("A.RAR"), "A.R00");
        assert_eq!(next("A.R09"), "A.R10");
        assert_eq!(next("a.b.rar"), "a.b.r00");
        for last in ["a.z99", "A.Z99"] {
            assert_eq!(next_name(Path::new(last), Naming::Extension), None);
        }
    }

    #[test]
    fn the_first_volume_is_found_among_the_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str| {
            let path = dir.path().join(name);
            fs::write(&path, MAGIC).unwrap();
            path
        };
        assert_eq!(first_name(&file("a.part1.rar")), None);
        assert_eq!(first_name(&file("plain.rar")), None);
        let last = file("a.part10.rar");
        assert_eq!(first_name(&last), Some(dir.path().join("a.part1.rar")));
        let exe = file("b.part01.exe");
        assert_eq!(first_name(&file("b.part02.rar")), Some(exe));
        let missing = Some(dir.path().join("c.part001.rar"));
        assert_eq!(first_name(&file("c.part012.rar")), missing);

        let old = file("d.rar");
        assert_eq!(first_name(&file("d.s07")), Some(old));
        assert_eq!(first_name(&file("e.r00")), Some(dir.path().join("e.rar")));
        fs::write(dir.path().join("zip.z01"), b"PK\x07\x08...").unwrap();
        assert_eq!(first_name(&dir.path().join("zip.z01")), None);

        // Main headers with and without the flag for volumes.
        let new = |flags| [MAGIC, &[1, 0, 9, 9, 9, 9, 6, 1, 5, 0x80, 0, flags]].concat();
        let old = |flags| [MAGIC, &[0, 9, 9, 0x73, flags, 0, 13, 0]].concat();
        for (complete, volume) in [(new(4), new(3)), (old(8), old(9))] {
            let path = dir.path().join("f.part2.rar");
            fs::write(&path, complete).unwrap();
            assert_eq!(first_name(&path), None);
            fs::write(&path, volume).unwrap();
            assert_eq!(first_name(&path), Some(dir.path().join("f.part1.rar")));
        }
    }

    #[test]
    fn either_scheme_is_followed_if_the_file_exists() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("x1.rar");
        fs::write(dir.path().join("x1.r00"), b"").unwrap();
        assert_eq!(
            find_next(&first, Naming::Numbered),
            Some((dir.path().join("x1.r00"), true))
        );
        fs::write(dir.path().join("x2.rar"), b"").unwrap();
        assert_eq!(
            find_next(&first, Naming::Numbered),
            Some((dir.path().join("x2.rar"), true))
        );
        assert_eq!(
            find_next(&dir.path().join("y.rar"), Naming::Extension),
            Some((dir.path().join("y.r00"), false))
        );
    }

    #[test]
    fn only_some_volumes_stay_open() {
        let dir = tempfile::tempdir().unwrap();
        let pool = Arc::new(FilePool::default());
        let sources: Vec<SharedSource> = (0..100u8)
            .map(|i| {
                let path = dir.path().join(i.to_string());
                fs::write(&path, [i; 3]).unwrap();
                pool.source(&path).unwrap()
            })
            .collect();
        for (i, source) in sources.iter().enumerate() {
            assert_eq!(source.read_vec_at(1, 2).unwrap(), [i as u8; 2]);
        }
        assert_eq!(pool.0.lock().unwrap().len(), FilePool::MAX_OPEN);
    }
}
