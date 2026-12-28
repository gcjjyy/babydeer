//! Archives inside of archives, and what is known about archives seen before.
//!
//! The path of such an archive is that of the outermost one followed by the path in
//! there: `/home/mina/laptop.7z/Programs/drivers.zip`.

use std::{
    collections::HashMap,
    fs,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    time::SystemTime,
};

use babydeer_core::{
    Entry, Error, ErrorCode, Password, Result,
    origin::OriginMark,
    source::{SharedSource, Source},
};

use crate::{names, select::clean_path};

/// A path that leads into a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Inside {
    /// The outermost archive.
    pub file: PathBuf,
    /// What comes after it, with `/` in between.
    pub rest: String,
}

/// Take a path apart that leads into a file. `None` for all others, whether there is
/// something at the end of them or not.
pub(crate) fn split(path: &Path) -> Option<Inside> {
    if fs::symlink_metadata(path).is_ok() {
        return None;
    }
    let mut above = path.ancestors().skip(1);
    let file = above.find(|p| !p.as_os_str().is_empty() && fs::metadata(p).is_ok())?;
    if !file.is_file() {
        return None;
    }
    let rest = path.strip_prefix(file).ok()?.components();
    let names: Option<Vec<&str>> = rest
        .map(|part| match part {
            Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .collect();
    Some(Inside {
        file: file.to_path_buf(),
        rest: names?.join("/"),
    })
}

/// The file on the disk: the path itself, or that of the outermost archive.
pub(crate) fn file_of(path: &Path) -> PathBuf {
    split(path).map_or_else(|| path.to_path_buf(), |inside| inside.file)
}

/// The folder next to an archive, or to the outermost one.
pub(crate) fn folder_of(path: &Path) -> PathBuf {
    names::parent(&file_of(path))
}

/// Find the archive a path begins with. Returns its entry and what is left of the path.
pub(crate) fn find<'a, 'p>(entries: &'a [Entry], path: &'p str) -> Result<(&'a Entry, &'p str)> {
    // If a name occurs several times, the last one counts.
    let files = entries.iter().rev().filter(|entry| !entry.is_dir());
    let mut found = files.filter_map(|entry| {
        let name = clean_path(&entry.path);
        let rest = path.strip_prefix(name.as_ref())?;
        let rest = rest.strip_prefix('/').or(rest.is_empty().then_some(""))?;
        Some((entry, rest))
    });
    found.next().ok_or_else(|| {
        Error::new(ErrorCode::NotFound, "there is no such file in the archive").with_entry(path)
    })
}

/// Tells one version of a file from another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
}

impl Stamp {
    pub fn of(file: &Path) -> Option<Self> {
        let meta = fs::metadata(file).ok()?;
        Some(Stamp {
            len: meta.len(),
            modified: meta.modified().ok(),
        })
    }
}

/// What was learnt about archives since the program has started, so that nobody is
/// asked twice and nothing is unpacked twice.
#[derive(Default)]
pub(crate) struct Memory(Mutex<HashMap<PathBuf, Known>>);

#[derive(Default)]
struct Known {
    password: Option<Password>,
    encoding: Option<String>,
    unpacked: Option<Unpacked>,
}

/// Like [`Content`], but it exists only as long as somebody works with it.
struct Unpacked {
    /// Of the outermost archive.
    stamp: Stamp,
    data: Weak<dyn Source>,
    origin: Option<OriginMark>,
    inside: Vec<String>,
}

/// An archive that was in another one.
pub(crate) struct Content {
    pub data: SharedSource,
    /// The mark of the outermost archive.
    pub origin: Option<OriginMark>,
    /// Names of the archives around it, outermost first.
    pub inside: Vec<String>,
}

impl Memory {
    fn all(&self) -> MutexGuard<'_, HashMap<PathBuf, Known>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, path: &Path, change: impl FnOnce(&mut Known)) {
        change(self.all().entry(key(path)).or_default());
    }

    pub fn password(&self, path: &Path) -> Option<Password> {
        self.all().get(&key(path))?.password.clone()
    }

    pub fn set_password(&self, path: &Path, password: Option<Password>) {
        self.change(path, |known| known.password = password);
    }

    /// The encoding somebody has chosen for the names in an archive.
    pub fn encoding(&self, path: &Path) -> Option<String> {
        self.all().get(&key(path))?.encoding.clone()
    }

    pub fn set_encoding(&self, path: &Path, encoding: Option<String>) {
        self.change(path, |known| known.encoding = encoding);
    }

    pub fn content(&self, path: &Path, stamp: Option<Stamp>) -> Option<Content> {
        let all = self.all();
        let unpacked = all.get(&key(path))?.unpacked.as_ref()?;
        let data = unpacked.data.upgrade()?;
        (stamp == Some(unpacked.stamp)).then(|| Content {
            data,
            origin: unpacked.origin.clone(),
            inside: unpacked.inside.clone(),
        })
    }

    pub fn set_content(&self, path: &Path, stamp: Option<Stamp>, content: &Content) {
        let unpacked = stamp.map(|stamp| Unpacked {
            stamp,
            data: Arc::downgrade(&content.data),
            origin: content.origin.clone(),
            inside: content.inside.clone(),
        });
        self.change(path, |known| known.unpacked = unpacked);
    }
}

fn key(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_that_lead_into_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("outer.zip");
        fs::write(&file, "").unwrap();
        let inside = split(&file.join("Programs").join("drivers.zip")).unwrap();
        assert_eq!(inside.file, file);
        assert_eq!(inside.rest, "Programs/drivers.zip");
        assert_eq!(folder_of(&file.join("a.zip")), dir.path());
        for path in ["outer.zip", "missing.zip", "missing/a.zip", ""] {
            assert_eq!(split(&dir.path().join(path)), None, "{path}");
        }
        assert_eq!(split(Path::new("")), None);
        assert_eq!(split(Path::new("no such file/a.zip")), None);
    }

    #[test]
    fn the_first_archive_on_the_way_is_found() {
        let entry = |index, path: &str| Entry {
            index,
            path: path.to_owned(),
            ..Entry::default()
        };
        let entries = [
            entry(0, "a/b.zip"),
            entry(1, "a/b.zip2/c.zip"),
            entry(2, "./x.zip"),
            entry(3, "a/b.zip"),
        ];
        for (path, expected) in [
            ("a/b.zip", (3, "")),
            ("a/b.zip/deep/c.7z", (3, "deep/c.7z")),
            ("a/b.zip2/c.zip", (1, "")),
            ("x.zip", (2, "")),
        ] {
            let (entry, rest) = find(&entries, path).unwrap();
            assert_eq!((entry.index, rest), expected, "{path}");
        }
        let e = find(&entries, "a/b").unwrap_err();
        assert_eq!((e.code(), e.entry()), (ErrorCode::NotFound, Some("a/b")));
    }
}
