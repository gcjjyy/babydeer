//! Archives split into several files.
//!
//! Every volume begins with a prefix of its own that tells the numbers of the
//! volumes before and after it. What follows the prefixes, joined, is the
//! archive. The volumes are called `NAME.vol1.egg`, `NAME.vol2.egg`... If they
//! have been renamed, the numbers still tell how they belong together.

use std::{
    collections::HashSet,
    ffi::OsString,
    fmt, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use babydeer_core::{
    Error, ErrorCode, Result, ResultExt,
    format::Input,
    source::{ConcatSource, FileSource, SharedSource, Source, SourceExt},
};

use crate::scan::Prefix;

const EXTENSION: &str = "egg";
const PROGRAM: &str = "exe";
const MARK: &str = ".vol";

/// The parts of a name like `photos.vol12.egg`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VolumeName<'a> {
    /// `photos.vol`
    stem: &'a str,
    /// `12`
    digits: &'a str,
    /// `egg`
    extension: &'a str,
}

impl<'a> VolumeName<'a> {
    fn parse(name: &'a str) -> Option<Self> {
        let (rest, extension) = name.rsplit_once('.')?;
        let known = [EXTENSION, PROGRAM];
        if !known.iter().any(|e| extension.eq_ignore_ascii_case(e)) {
            return None;
        }
        let stem = rest.trim_end_matches(|c: char| c.is_ascii_digit());
        let digits = &rest[stem.len()..];
        let mark = stem.len().checked_sub(MARK.len())?;
        let marked = stem.get(mark..)?.eq_ignore_ascii_case(MARK);
        (marked && !digits.is_empty()).then_some(VolumeName {
            stem,
            digits,
            extension,
        })
    }

    /// The name of another volume of the set.
    fn with_number(&self, number: u32) -> String {
        let width = self.digits.len();
        // Only the first volume can be a program.
        let extension = if self.extension.eq_ignore_ascii_case(EXTENSION) {
            self.extension
        } else {
            EXTENSION
        };
        let zeros = if self.digits.starts_with('0') {
            width
        } else {
            0
        };
        format!("{}{number:0zeros$}.{extension}", self.stem)
    }
}

fn file_name(path: &Path) -> &str {
    path.file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
}

/// The name of a new volume, counted from 0. A self-extracting archive starts
/// with a program, but the volumes after it are ordinary ones.
pub fn new_name(path: &Path, index: u32) -> PathBuf {
    let extension = path.extension().map(OsString::from).unwrap_or_default();
    let is = |expected| extension.eq_ignore_ascii_case(expected);
    let mut stem = if is(EXTENSION) || is(PROGRAM) {
        path.with_extension("")
    } else {
        path.to_path_buf()
    };
    if let Some(name) = VolumeName::parse(file_name(path)) {
        stem.set_file_name(&name.stem[..name.stem.len() - MARK.len()]);
    }
    let extension = match index {
        0 if is(PROGRAM) => extension,
        _ if is(EXTENSION) => extension,
        _ => EXTENSION.into(),
    };
    let mut name = stem.into_os_string();
    name.push(format!("{MARK}{}.", index + 1));
    name.push(extension);
    name.into()
}

/// If the file is a later volume, the path of the first one, provided that it
/// can be found.
pub fn first_of(path: &Path) -> Option<PathBuf> {
    let prefix = Prefix::read(&FileSource::shared(path).ok()?).ok()?;
    let (previous, _) = prefix.split?;
    if previous == 0 {
        return None;
    }
    let mut folder = Folder::of(path);
    if let Some(name) = VolumeName::parse(file_name(path)) {
        if let Some(first) = folder.find_name(&name.with_number(1)) {
            return Some(first);
        }
        let program = format!("{}1.{PROGRAM}", name.stem);
        if let Some(first) = folder.find_name(&program) {
            return Some(first);
        }
    }
    // Walk back along the numbers.
    let mut current = (path.to_path_buf(), prefix);
    for _ in 0..folder.volumes().len() {
        let (_, Prefix { id, split, .. }) = current;
        let (previous, _) = split?;
        if previous == 0 {
            return Some(current.0);
        }
        current = folder
            .find_volume(|p| p.id == previous && p.split.is_some_and(|s| s.1 == id))
            .ok()??;
    }
    None
}

/// The folder in which the volumes are looked for.
struct Folder {
    path: PathBuf,
    /// All files that could be volumes; filled when needed.
    volumes: Option<Vec<(PathBuf, Prefix)>>,
}

impl Folder {
    fn of(path: &Path) -> Self {
        Folder {
            path: match path.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
                _ => PathBuf::from("."),
            },
            volumes: None,
        }
    }

    fn files(&self) -> impl Iterator<Item = PathBuf> + use<> {
        let entries = std::fs::read_dir(&self.path).into_iter().flatten();
        entries.flatten().map(|entry| entry.path())
    }

    /// Find a file, also if its name has other upper and lower case letters.
    fn find_name(&self, name: &str) -> Option<PathBuf> {
        let exact = self.path.join(name);
        if exact.is_file() {
            return Some(exact);
        }
        let same = |path: &PathBuf| file_name(path).eq_ignore_ascii_case(name) && path.is_file();
        self.files().find(same)
    }

    fn volumes(&mut self) -> &[(PathBuf, Prefix)] {
        if self.volumes.is_none() {
            let mut found: Vec<_> = self
                .files()
                .filter(|path| {
                    path.extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION))
                })
                .filter_map(|path| {
                    let prefix = Prefix::read(&FileSource::shared(&path).ok()?).ok()?;
                    prefix.split.is_some().then_some((path, prefix))
                })
                .collect();
            found.sort_by(|a, b| a.0.cmp(&b.0));
            self.volumes = Some(found);
        }
        self.volumes.as_deref().unwrap_or_default()
    }

    /// Find a volume by its numbers. If several files have them, any choice could
    /// be the wrong one.
    fn find_volume(
        &mut self,
        wanted: impl Fn(&Prefix) -> bool,
    ) -> Result<Option<(PathBuf, Prefix)>> {
        let mut found = self.volumes().iter().filter(|(_, prefix)| wanted(prefix));
        let first = found.next();
        if let (Some((path, _)), Some(_)) = (first, found.next()) {
            return Err(
                missing("this is one of several files that could be the next volume")
                    .with_path(path),
            );
        }
        Ok(first.cloned())
    }
}

/// All volumes of an archive, joined.
#[derive(Debug)]
pub struct Volumes {
    pub source: SharedSource,
    /// Empty if the archive is not split.
    pub paths: Vec<PathBuf>,
    /// Positions in `source` where data is missing.
    pub gaps: Vec<u64>,
    /// Some volumes are missing or do not fit.
    pub damaged: bool,
}

/// Join a split archive, given its first volume. In lenient mode missing volumes
/// are left out.
pub fn join(input: &Input, prefix: &Prefix, lenient: bool) -> Result<Volumes> {
    let mut volumes = Volumes {
        source: Arc::clone(&input.source),
        paths: Vec::new(),
        gaps: Vec::new(),
        damaged: false,
    };
    let Some((previous, next)) = prefix.split else {
        return Ok(volumes);
    };
    let name = input
        .path
        .as_deref()
        .map(file_name)
        .and_then(VolumeName::parse);
    if previous != 0 {
        if !lenient {
            let error = missing("the first volume of this archive is missing");
            let first = name.map(|n| n.with_number(1));
            let path = first
                .zip(input.path.as_deref())
                .map(|(n, p)| p.with_file_name(n));
            return Err(path.into_iter().fold(error, Error::with_path));
        }
        volumes.damaged = true;
    }
    let Some(path) = &input.path else {
        if next != 0 && !lenient {
            return Err(missing(
                "the archive is split, but the other volumes are not at hand",
            ));
        }
        volumes.damaged |= next != 0;
        return Ok(volumes);
    };
    volumes.paths.push(path.clone());

    let mut folder = Folder::of(path);
    let mut number: u32 = name.and_then(|n| n.digits.parse().ok()).unwrap_or(1);
    let mut last = *prefix;
    let mut size = input.source.size();
    let mut sizes = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::from([path.clone()]);
    while last.split.is_some_and(|(_, next)| next != 0) {
        number = number.saturating_add(1);
        let (path, prefix) = match folder.volume_after(&last, name.as_ref(), number) {
            Ok(found) => found,
            Err(e) if !lenient => return Err(e),
            Err(_) => {
                volumes.damaged = true;
                let later = name.and_then(|n| folder.volume_by_name(&n, number));
                let Some((found, path, prefix)) = later else {
                    volumes.gaps.push(size);
                    break;
                };
                if found > number {
                    volumes.gaps.push(size);
                }
                number = found;
                (path, prefix)
            }
        };
        if !seen.insert(path.clone()) {
            return Err(Error::corrupt(
                "the volumes refer to each other in a circle",
            ));
        }
        let file_size = std::fs::metadata(&path).at_path(&path)?.len();
        size += file_size.saturating_sub(prefix.len);
        sizes.push((file_size, prefix.len));
        volumes.paths.push(path);
        last = prefix;
    }

    let files = Arc::new(VolumeFiles {
        paths: volumes.paths[1..].to_vec(),
        open: Mutex::default(),
    });
    let mut parts = vec![Arc::clone(&input.source)];
    for (index, (size, start)) in sizes.into_iter().enumerate() {
        let file: SharedSource = Arc::new(VolumeFile {
            files: Arc::clone(&files),
            index,
            size,
        });
        parts.push(file.slice(start, size.saturating_sub(start))?);
    }
    volumes.source = Arc::new(ConcatSource::new(parts));
    Ok(volumes)
}

fn missing(message: &'static str) -> Error {
    Error::new(ErrorCode::MissingVolume, message)
}

impl Folder {
    /// The volume after `last`, which should have this number.
    fn volume_after(
        &mut self,
        last: &Prefix,
        name: Option<&VolumeName<'_>>,
        number: u32,
    ) -> Result<(PathBuf, Prefix)> {
        let (_, next) = last.split.unwrap_or_default();
        let follows = |p: &Prefix| p.id == next && p.split.is_some_and(|s| s.0 == last.id);
        let expected = name.map(|n| n.with_number(number));
        let there = expected.as_deref().and_then(|n| self.find_name(n));
        if let Some(path) = &there
            && let Ok(prefix) = Prefix::read(&FileSource::shared(path)?)
            && follows(&prefix)
        {
            return Ok((path.clone(), prefix));
        }
        if let Some(found) = self.find_volume(follows)? {
            return Ok(found);
        }
        Err(match (there, expected) {
            (Some(path), _) => {
                missing("this file is not the volume that belongs here").with_path(path)
            }
            (None, Some(name)) => {
                missing("a volume of this archive is missing").with_path(self.path.join(name))
            }
            (None, None) => Error::new(
                ErrorCode::MissingVolume,
                format!("volume {number} of this archive is missing"),
            ),
        })
    }

    /// The first volume with this or a higher number in its name.
    fn volume_by_name(&self, name: &VolumeName<'_>, number: u32) -> Option<(u32, PathBuf, Prefix)> {
        self.files()
            .filter_map(|path| {
                let other = VolumeName::parse(file_name(&path))?;
                let found: u32 = other.digits.parse().ok()?;
                if found < number || !other.stem.eq_ignore_ascii_case(name.stem) {
                    return None;
                }
                let prefix = Prefix::read(&FileSource::shared(&path).ok()?).ok()?;
                prefix.split.is_some().then_some((found, path, prefix))
            })
            .min_by_key(|(found, ..)| *found)
    }
}

/// Files of the later volumes. There may be thousands of them, so only the ones
/// used last stay open.
struct VolumeFiles {
    paths: Vec<PathBuf>,
    open: Mutex<Vec<(usize, Arc<FileSource>)>>,
}

impl VolumeFiles {
    const MAX_OPEN: usize = 32;

    fn get(&self, index: usize) -> Result<Arc<FileSource>> {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = match open.iter().position(|(i, _)| *i == index) {
            Some(at) => open.remove(at),
            None => {
                let path = self
                    .paths
                    .get(index)
                    .ok_or_else(|| Error::internal("there is no such volume"))?;
                (index, Arc::new(FileSource::open(path)?))
            }
        };
        let file = Arc::clone(&entry.1);
        if open.len() >= Self::MAX_OPEN {
            open.remove(0);
        }
        open.push(entry);
        Ok(file)
    }
}

struct VolumeFile {
    files: Arc<VolumeFiles>,
    index: usize,
    size: u64,
}

impl fmt::Debug for VolumeFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "VolumeFile({:?})", self.files.paths.get(self.index))
    }
}

impl Source for VolumeFile {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.files.get(self.index)?.read_at(offset, buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_new_volumes() {
        let name = |path: &str, index| new_name(Path::new(path), index).display().to_string();
        assert_eq!(name("a/photos.egg", 0), "a/photos.vol1.egg");
        assert_eq!(name("photos.egg", 11), "photos.vol12.egg");
        assert_eq!(name("Photos 1.0.EGG", 1), "Photos 1.0.vol2.EGG");
        assert_eq!(name("photos.vol1.egg", 1), "photos.vol2.egg");
        assert_eq!(name("setup.exe", 0), "setup.vol1.exe");
        assert_eq!(name("setup.exe", 1), "setup.vol2.egg");
        assert_eq!(name("photos.2024", 0), "photos.2024.vol1.egg");
    }

    #[test]
    fn names_of_existing_volumes() {
        let other = |name, number| VolumeName::parse(name).map(|n| n.with_number(number));
        assert_eq!(other("a.vol2.egg", 1).as_deref(), Some("a.vol1.egg"));
        assert_eq!(other("a.VOL10.EGG", 3).as_deref(), Some("a.VOL3.EGG"));
        assert_eq!(other("a.vol01.egg", 12).as_deref(), Some("a.vol12.egg"));
        assert_eq!(other("a.vol1.exe", 2).as_deref(), Some("a.vol2.egg"));
        for name in [
            "a.egg",
            "a.vol.egg",
            "vol1.egg",
            "a.vol1.zip",
            "가.1.egg",
            "1.egg",
        ] {
            assert_eq!(VolumeName::parse(name), None, "{name}");
        }
    }
}
