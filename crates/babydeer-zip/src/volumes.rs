//! Archives that are split into several files.
//!
//! The parts of a set made by PKZIP, WinZip, Bandizip or Info-ZIP are called
//! `name.z01`, `name.z02`, ..., and the last one, which has the central directory,
//! `name.zip`. For `name.zipx` they are `name.zx01` and so on. Offsets count from the
//! beginning of the part named in the header, and headers are never cut.
//!
//! Other programs cut the finished archive wherever the size is reached:
//!
//! * WinACE and others start with `name.zip` and go on with `name.z01` or `name.z02`,
//! * HaoZip numbers all parts, `name.haozip01.zip`, `name.haozip02.zip`, ...
//! * `name.zip.001`, `name.zip.002`, ... is taken care of by the engine.
//!
//! A cut archive consists of offsets into the first part only, so that one rule does
//! for all: an entry begins at the start of its part plus its offset.

use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use babydeer_core::{
    Error, ErrorCode, Result,
    source::{ConcatSource, FileSource, SharedSource, Source},
    writer::CreateOptions,
};

use crate::directory::find_end;

/// Start of a volume that is not a part of the source. Adding an offset overflows.
const NOWHERE: u64 = u64::MAX;

/// The files an archive consists of, as one source.
pub(crate) struct Volumes {
    pub source: SharedSource,
    /// Where each part begins in `source`.
    pub starts: Vec<u64>,
    /// Those that exist.
    pub paths: Vec<PathBuf>,
    pub missing: Vec<PathBuf>,
}

impl Volumes {
    pub fn single(source: SharedSource) -> Self {
        Self::only_last(source, 1)
    }

    /// The last one of a set of which the others cannot be looked for.
    pub fn only_last(source: SharedSource, count: u32) -> Self {
        let mut starts = vec![NOWHERE; count as usize - 1];
        starts.push(0);
        Volumes {
            source,
            starts,
            paths: Vec::new(),
            missing: Vec::new(),
        }
    }

    /// Open the parts in this order. A missing one takes up as much room as the others,
    /// so that everything behind it stays where it belongs.
    fn open(parts: Vec<PathBuf>) -> Result<Self> {
        let size_of = |path: &PathBuf| {
            path.metadata()
                .ok()
                .filter(|m| m.is_file())
                .map(|m| m.len())
        };
        let usual = parts.iter().find_map(size_of).unwrap_or(0).max(1);
        let mut volumes = Volumes::single(Arc::new(Vec::new()));
        volumes.starts.clear();
        let mut sources: Vec<SharedSource> = Vec::with_capacity(parts.len());
        let mut start = 0;
        for path in parts {
            let source: SharedSource = if path.is_file() {
                let source = FileSource::shared(&path)?;
                volumes.paths.push(path);
                source
            } else {
                volumes.missing.push(path.clone());
                Arc::new(Missing { path, size: usual })
            };
            volumes.starts.push(start);
            start += source.size();
            sources.push(source);
        }
        volumes.source = Arc::new(ConcatSource::new(sources));
        Ok(volumes)
    }

    /// The set whose last part, with the end record, is `last`.
    pub fn ending_with(last: &Path, count: u32) -> Result<Option<Self>> {
        // Every part has at least one header, and 65,536 of them are more than any
        // program makes.
        if count > 65_536 {
            return Err(Error::corrupt(
                "the archive claims to have too many volumes",
            ));
        }
        let Some(scheme) = Scheme::of_last(last) else {
            return Ok(None);
        };
        let parts = (1..count).map(|n| scheme.part(last, n));
        Self::open(parts.chain([last.to_owned()]).collect()).map(Some)
    }

    /// The set whose first part is `first`, which has no end record.
    pub fn starting_with(first: &Path) -> Result<Option<Self>> {
        let name = file_name(first);
        let parts: Vec<PathBuf> = if let Some((stem, 1, ext)) = haozip(&name) {
            existing((2..).map(|n| first.with_file_name(format!("{stem}{n:02}.{ext}"))))
        } else if let Some(scheme) = Scheme::of_last(first) {
            let second = if scheme.part(first, 1).is_file() {
                1
            } else {
                2
            };
            existing((second..).map(|n| scheme.part(first, n)))
        } else {
            return Ok(None);
        };
        if parts.is_empty() {
            return Ok(None);
        }
        Self::open(std::iter::once(first.to_owned()).chain(parts).collect()).map(Some)
    }

    /// All parts that are there of a set whose last one is missing, and the name of
    /// that one.
    pub fn without_last(part: &Path) -> Result<Option<(Self, PathBuf)>> {
        let Some((scheme, 1)) = Scheme::of_part(part) else {
            return Ok(None);
        };
        let parts = existing((1..).map(|n| scheme.part(part, n)));
        Ok(Some((Self::open(parts)?, scheme.last(part))))
    }
}

/// The files up to the last one that exists. A gap is a part that got lost.
fn existing(paths: impl Iterator<Item = PathBuf>) -> Vec<PathBuf> {
    const GAP: usize = 10;
    let mut found = Vec::new();
    let mut len = 0;
    for path in paths {
        let exists = path.is_file();
        found.push(path);
        if exists {
            len = found.len();
        } else if found.len() - len > GAP {
            break;
        }
    }
    found.truncate(len);
    found
}

fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// Stands for a file that is not there.
struct Missing {
    path: PathBuf,
    size: u64,
}

impl Source for Missing {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, _offset: u64, _buf: &mut [u8]) -> io::Result<usize> {
        Err(missing(&self.path).into())
    }
}

pub(crate) fn missing(path: &Path) -> Error {
    let message = format!("the volume {} of the archive is missing", file_name(path));
    Error::new(ErrorCode::MissingVolume, message).with_path(path)
}

/// `z01 ... zip` or `zx01 ... zipx`, in small or capital letters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Scheme {
    zipx: bool,
    capitals: bool,
}

impl Scheme {
    fn of_last(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?;
        Some(Scheme {
            zipx: match ext.to_ascii_lowercase().as_str() {
                "zipx" => true,
                "zip" => false,
                _ => return None,
            },
            capitals: ext.starts_with('Z'),
        })
    }

    /// The scheme of `name.z01` and the number of the part, starting with 1.
    fn of_part(path: &Path) -> Option<(Self, u32)> {
        let ext = path.extension()?.to_str()?;
        let digits = ext.trim_start_matches(|c: char| !c.is_ascii_digit());
        let zipx = match ext[..ext.len() - digits.len()]
            .to_ascii_lowercase()
            .as_str()
        {
            "zx" => true,
            "z" => false,
            _ => return None,
        };
        if !(2..=5).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let scheme = Scheme {
            zipx,
            capitals: ext.starts_with('Z'),
        };
        let number = digits.parse().ok().filter(|&n| n > 0)?;
        Some((scheme, number))
    }

    fn extension(self, small: String) -> String {
        if self.capitals {
            small.to_ascii_uppercase()
        } else {
            small
        }
    }

    fn part(self, any: &Path, number: u32) -> PathBuf {
        let letters = if self.zipx { "zx" } else { "z" };
        any.with_extension(self.extension(format!("{letters}{number:02}")))
    }

    fn last(self, any: &Path) -> PathBuf {
        let letters = if self.zipx { "zipx" } else { "zip" };
        any.with_extension(self.extension(letters.to_owned()))
    }
}

/// Split `name.haozip03.zip` into `name.haozip`, 3 and `zip`.
fn haozip(name: &str) -> Option<(&str, u32, &str)> {
    let (rest, ext) = name.rsplit_once('.')?;
    let stem = rest.trim_end_matches(|c: char| c.is_ascii_digit());
    let digits = &rest[stem.len()..];
    let marked = stem.to_ascii_lowercase().ends_with(".haozip");
    let known = matches!(ext.to_ascii_lowercase().as_str(), "zip" | "zipx");
    (marked && known && digits.len() >= 2)
        .then(|| digits.parse().ok())
        .flatten()
        .map(|n| (stem, n, ext))
}

/// The part to open instead of `path`, if that is a later one of a set.
pub(crate) fn first_volume(path: &Path) -> Option<PathBuf> {
    let name = file_name(path);
    if let Some((stem, number, ext)) = haozip(&name) {
        return (number > 1).then(|| path.with_file_name(format!("{stem}01.{ext}")));
    }
    let (scheme, number) = Scheme::of_part(path)?;
    let last = scheme.last(path);
    if last.is_file() {
        // Other things have such names as well, for example `game.z64`.
        let end = FileSource::shared(&last).and_then(|s| find_end(&s, &[0]));
        let belongs = match end {
            Ok(Some(found)) => found.end.volume >= number,
            Ok(None) => true,
            Err(_) => false,
        };
        return belongs.then_some(last);
    }
    let first = scheme.part(path, 1);
    if number > 1 && first.is_file() {
        return Some(first);
    }
    // Known names of files that have nothing to do with ZIP.
    let unrelated = !scheme.zipx && matches!(number, 64 | 80);
    (number > 1 && !unrelated).then_some(last)
}

/// Whether a new archive is cut into pieces wherever the size is reached, instead of
/// being split by the rules of ZIP. These give the chosen name to the last volume, but in a
/// self-extracting archive the first one needs it.
pub(crate) fn is_cut(options: &CreateOptions) -> Result<bool> {
    match options.extra.get("split").map(String::as_str) {
        None => Ok(options.stub.is_some()),
        Some("zip") if options.stub.is_some() => Err(Error::invalid_argument(
            "a self-extracting archive can only be split into pieces",
        )),
        Some("zip") => Ok(false),
        Some("pieces") => Ok(true),
        Some(other) => Err(Error::invalid_argument(format!(
            "volumes can be \"zip\" or \"pieces\", not {other:?}"
        ))),
    }
}

/// The name of a part of a new archive.
pub(crate) fn volume_name(path: &Path, index: u32, count: u32) -> PathBuf {
    if count <= 1 {
        return path.to_owned();
    }
    // The parts find each other only by the usual extensions.
    let usual = Scheme {
        zipx: false,
        capitals: false,
    };
    let (scheme, last) = match Scheme::of_last(path) {
        Some(scheme) => (scheme, path.to_owned()),
        None => (usual, path.with_added_extension("zip")),
    };
    if index + 1 < count {
        scheme.part(&last, index + 1)
    } else {
        last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_new_volumes() {
        let name = |path: &str, index, count| {
            let name = volume_name(Path::new(path), index, count);
            name.to_str().unwrap().replace('\\', "/")
        };
        assert_eq!(name("a/b.zip", 0, 3), "a/b.z01");
        assert_eq!(name("a/b.zip", 2, 3), "a/b.zip");
        assert_eq!(name("a/b.zip", 99, 200), "a/b.z100");
        assert_eq!(name("b.zipx", 8, 10), "b.zx09");
        assert_eq!(name("B.ZIP", 0, 2), "B.Z01");
        assert_eq!(name("v1.2.zip", 0, 2), "v1.2.z01");
        assert_eq!(name("a.zip", 0, 1), "a.zip");
        assert_eq!(name("backup", 0, 1), "backup");
        assert_eq!(name("v1.2", 0, 2), "v1.2.z01");
        assert_eq!(name("v1.2", 1, 2), "v1.2.zip");
    }

    #[test]
    fn numbers_of_parts() {
        let part = |name: &str| Scheme::of_part(Path::new(name)).map(|(s, n)| (s.zipx, n));
        assert_eq!(part("a.z01"), Some((false, 1)));
        assert_eq!(part("a.Z123"), Some((false, 123)));
        assert_eq!(part("a.zx02"), Some((true, 2)));
        for other in [
            "a.z", "a.z1", "a.z00", "a.zip", "a.7z", "a.z0x", "a.jz01", "z01",
        ] {
            assert_eq!(part(other), None, "{other}");
        }
        assert_eq!(
            haozip("사진.haozip12.zip"),
            Some(("사진.haozip", 12, "zip"))
        );
        assert_eq!(haozip("a.haozip.zip"), None);
        assert_eq!(haozip("ahaozip01.zip"), None);
    }

    #[test]
    fn later_volumes_lead_to_the_one_to_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        let first = |name: &str| first_volume(&path(name));
        // Nothing is there.
        assert_eq!(first("a.z02"), Some(path("a.zip")));
        assert_eq!(first("a.z01"), None);
        assert_eq!(first("a.zip"), None);
        assert_eq!(first("game.z64"), None);
        assert_eq!(first("b.haozip03.zip"), Some(path("b.haozip01.zip")));
        assert_eq!(first("b.haozip01.zip"), None);
        // Only the last part is missing.
        std::fs::write(path("a.z01"), "x").unwrap();
        assert_eq!(first("a.z02"), Some(path("a.z01")));
        // A part of a set that starts with the .zip file.
        std::fs::write(path("a.zip"), "x").unwrap();
        assert_eq!(first("a.z01"), Some(path("a.zip")));
        // An archive in one piece that happens to be next to it.
        std::fs::write(
            path("game.zip"),
            b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0",
        )
        .unwrap();
        assert_eq!(first("game.z64"), None);
    }
}
