//! Finding the files of a split archive and reading them as one stream.

use std::{
    ffi::OsString,
    fmt,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use babydeer_core::{
    Ctx, Error, ErrorCode, Result, ResultExt,
    format::Input,
    source::{FileSource, SharedSource, Source, SourceExt},
};

use crate::layout::{
    MORE_VOLUMES, NO_MORE_VOLUMES, TRAILER_LEN, VOLUME, VOLUME_HEADER_LEN, is_trailer,
};

/// `.alz` and `.a00` to `.z99`.
const MAX_VOLUMES: u32 = 2601;

/// Files kept open at the same time. Operating systems allow a process as few
/// as 256, and each thread reads from one place only.
const MAX_OPEN: usize = 32;

/// How much of the end of a volume is searched for its trailer when something
/// was appended to the file.
const TRAILER_SEARCH: usize = 64 << 10;

/// Name of volume `index` of the set beginning with `first`.
pub fn volume_path(first: &Path, index: u32) -> PathBuf {
    let Some(number) = index.checked_sub(1) else {
        return first.to_path_buf();
    };
    let extension = match u8::try_from(number / 100) {
        Ok(letter @ 0..=25) => format!("{}{:02}", char::from(b'a' + letter), number % 100),
        // Nobody writes or reads that many.
        _ => format!("volume{index}"),
    };
    if first
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("alz"))
    {
        return first.with_extension(extension);
    }
    let mut name = first.as_os_str().to_owned();
    name.push(".");
    name.push(extension);
    PathBuf::from(name)
}

/// The volume a file extension stands for, except for `alz` itself.
fn volume_number(path: &Path) -> Option<u32> {
    let extension = path.extension()?.to_str()?;
    let &[letter, tens, ones] = extension.as_bytes() else {
        return None;
    };
    let letter = letter.to_ascii_lowercase();
    if !letter.is_ascii_lowercase() || !tens.is_ascii_digit() || !ones.is_ascii_digit() {
        return None;
    }
    let digits = u32::from(tens - b'0') * 10 + u32::from(ones - b'0');
    Some(u32::from(letter - b'a') * 100 + digits + 1)
}

/// The beginning of the set if `path` is one of its later volumes.
pub fn first_volume(path: &Path) -> Option<PathBuf> {
    volume_number(path)?;
    // ARJ uses the same extensions, so the content has to decide.
    let mut head = [0; VOLUME_HEADER_LEN as usize];
    File::open(path).ok()?.read_exact(&mut head).ok()?;
    if !matches!(header_index(&head), Some(1..)) {
        return None;
    }
    set_name(path).filter(|first| first.is_file())
}

/// The first name of the set that the later volume `path` belongs to.
fn set_name(path: &Path) -> Option<PathBuf> {
    volume_number(path)?;
    let lower = path.with_extension("alz");
    let upper = path.with_extension("ALZ");
    Some(if !lower.exists() && upper.exists() {
        upper
    } else {
        lower
    })
}

fn find_volume(first: &Path, index: u32) -> Option<PathBuf> {
    let name = volume_path(first, index);
    let extension = name.extension()?.to_ascii_uppercase();
    [name.clone(), name.with_extension(&extension)]
        .into_iter()
        // The program in front of a self-extracting archive.
        .chain([first.with_extension(name.extension()?)])
        .find(|candidate| candidate.is_file())
}

/// All volumes behind `from` that exist, in order.
fn later_volumes(first: &Path, from: u32) -> Vec<(u32, PathBuf)> {
    let folder = match first.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let stem = first.file_stem().map(OsString::from);
    let mut found: Vec<_> = entries
        .filter_map(|entry| {
            let name = PathBuf::from(entry.ok()?.file_name());
            let index = volume_number(&name)?;
            let ours = index > from && name.file_stem().map(OsString::from) == stem;
            ours.then(|| (index, first.with_file_name(name)))
        })
        .collect();
    found.sort();
    found.dedup_by_key(|(index, _)| *index);
    found
}

/// Volume number in the header, or `None` if this is no volume.
fn header_index(head: &[u8]) -> Option<u32> {
    let head: &[u8; VOLUME_HEADER_LEN as usize] = head.first_chunk()?;
    head.starts_with(&VOLUME)
        .then(|| u32::from(u16::from_le_bytes([head[6], head[7]])))
}

/// What a volume says about its successor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tail {
    Last,
    More,
    /// The trailer is damaged or missing.
    Unknown,
}

/// Find out how a volume ends. Also returns the end of its payload, to which
/// the end record of the archive belongs but not the trailer of other volumes.
fn tail(source: &SharedSource) -> Result<(Tail, u64)> {
    let size = source.size();
    let start = size.saturating_sub(TRAILER_LEN).max(VOLUME_HEADER_LEN);
    let bytes = source.read_up_to_at(start, TRAILER_LEN as usize)?;
    if is_trailer(&bytes, NO_MORE_VOLUMES) {
        return Ok((Tail::Last, size));
    }
    if is_trailer(&bytes, MORE_VOLUMES) {
        return Ok((Tail::More, start));
    }
    let start = size
        .saturating_sub(TRAILER_SEARCH as u64)
        .max(VOLUME_HEADER_LEN);
    let bytes = source.read_up_to_at(start, TRAILER_SEARCH)?;
    let found = bytes
        .windows(TRAILER_LEN as usize)
        .rposition(|window| is_trailer(window, MORE_VOLUMES));
    Ok(match found {
        Some(at) => (Tail::More, start + at as u64),
        None => (Tail::Unknown, size),
    })
}

/// The files of an archive as one stream.
#[derive(Debug)]
pub struct VolumeSet {
    /// The payloads of all volumes in a row, up to the end record.
    pub stream: SharedSource,
    /// Positions in `stream` at which something is missing.
    pub gaps: Vec<u64>,
    /// All files, in order, if there are several.
    pub files: Vec<PathBuf>,
}

/// Collects the volumes of a set.
#[derive(Default)]
struct Collector {
    parts: Vec<Part>,
    gaps: Vec<u64>,
    files: Vec<PathBuf>,
    size: u64,
}

impl Collector {
    /// Add the payload of a volume, which lies between `start` and `end`.
    fn push(&mut self, place: Place, start: u64, end: u64) {
        let len = end.saturating_sub(start);
        self.parts.push(Part {
            at: self.size,
            start,
            len,
            place,
        });
        self.size = self.size.saturating_add(len);
    }

    /// Something is missing here.
    fn gap(&mut self) {
        if self.gaps.last() != Some(&self.size) {
            self.gaps.push(self.size);
        }
    }
}

/// Find all volumes, beginning with `input`. With `lenient`, missing ones
/// become gaps.
pub fn open(input: &Input, lenient: bool, ctx: &Ctx) -> Result<VolumeSet> {
    let source = &input.source;
    let head = source.read_up_to_at(0, VOLUME_HEADER_LEN as usize)?;
    let mut start = VOLUME_HEADER_LEN;
    let index = match header_index(&head) {
        Some(index) => index,
        None if lenient => {
            // Perhaps the header is not damaged but missing altogether.
            start = 0;
            0
        }
        None if VOLUME.starts_with(&head[..head.len().min(4)]) => {
            return Err(Error::truncated("the file ends within its first header"));
        }
        None => {
            return Err(Error::corrupt("the file does not begin with an ALZ header"));
        }
    };
    let mut set = Collector::default();
    let mut first = input.path.clone();
    let mut last = 0;
    if index > 0 {
        first = first.and_then(|path| set_name(&path));
        if !lenient {
            let error =
                missing("this is a later part of a split archive whose beginning is missing");
            return Err(match first {
                Some(first) => error.with_path(first),
                None => error,
            });
        }
        last = input
            .path
            .as_deref()
            .and_then(volume_number)
            .unwrap_or(index);
        set.gap();
    }
    let (mut state, end) = tail(source)?;
    set.push(Place::Open(Arc::clone(source)), start, end);
    set.files.extend(input.path.clone());

    while state != Tail::Last && last + 1 < MAX_VOLUMES {
        ctx.check_cancelled()?;
        let next = last + 1;
        let Some(first) = &first else {
            if state == Tail::More && !lenient {
                return Err(missing("the archive continues in another file"));
            }
            break;
        };
        let expected = find_volume(first, next).filter(|_| state == Tail::More);
        let path = match expected {
            Some(path) => path,
            None if !lenient => {
                if state == Tail::More {
                    return Err(missing("a part of the archive is missing")
                        .with_path(volume_path(first, next)));
                }
                // Whether the archive is complete turns out when it is parsed.
                break;
            }
            None => {
                let Some((later, path)) = later_volumes(first, last)
                    .into_iter()
                    .find(|(_, path)| is_volume(path))
                else {
                    break;
                };
                set.gap();
                last = later - 1;
                path
            }
        };
        let source = FileSource::shared(&path)?;
        let head = source.read_up_to_at(0, VOLUME_HEADER_LEN as usize)?;
        last += 1;
        // Larger numbers than 255 have never been seen, so the field might as
        // well be a single byte.
        if !lenient && header_index(&head).is_none_or(|index| index & 0xff != last & 0xff) {
            return Err(
                missing(format!("the file is not part {} of this archive", last + 1))
                    .with_path(path),
            );
        }
        let (tail, end) = tail(&source).at_path(&path)?;
        state = tail;
        set.files.push(path.clone());
        set.push(Place::File(path), VOLUME_HEADER_LEN, end);
    }

    if set.files.len() < 2 {
        set.files.clear();
    }
    let stream = match <[Part; 1]>::try_from(set.parts) {
        Ok([Part { start, len, .. }]) => source.slice(start.min(source.size()), len)?,
        Err(parts) => Arc::new(JoinedVolumes {
            parts,
            size: set.size,
            open: Mutex::default(),
        }),
    };
    Ok(VolumeSet {
        stream,
        gaps: set.gaps,
        files: set.files,
    })
}

fn is_volume(path: &Path) -> bool {
    let head =
        FileSource::shared(path).and_then(|s| s.read_up_to_at(0, VOLUME_HEADER_LEN as usize));
    head.is_ok_and(|head| header_index(&head).is_some())
}

fn missing(message: impl Into<std::borrow::Cow<'static, str>>) -> Error {
    Error::new(ErrorCode::MissingVolume, message)
}

enum Place {
    Open(SharedSource),
    File(PathBuf),
}

/// The payload of one volume.
struct Part {
    /// Position in the joined stream.
    at: u64,
    /// Position in the file.
    start: u64,
    len: u64,
    place: Place,
}

/// The payloads of all volumes in a row. Opens the files when they are needed.
struct JoinedVolumes {
    parts: Vec<Part>,
    size: u64,
    /// Recently used files, the latest one at the end.
    open: Mutex<Vec<(usize, SharedSource)>>,
}

impl JoinedVolumes {
    fn file(&self, index: usize, place: &Place) -> Result<SharedSource> {
        let path = match place {
            Place::Open(source) => return Ok(Arc::clone(source)),
            Place::File(path) => path,
        };
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = match open.iter().position(|(i, _)| *i == index) {
            Some(at) => open.remove(at),
            None => (index, FileSource::shared(path)?),
        };
        if open.len() >= MAX_OPEN {
            open.remove(0);
        }
        let source = Arc::clone(&entry.1);
        open.push(entry);
        Ok(source)
    }
}

impl Source for JoinedVolumes {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        // Of parts beginning at the same position all but the last are empty.
        let after = self.parts.partition_point(|part| part.at <= offset);
        let Some((index, part)) = after
            .checked_sub(1)
            .and_then(|i| Some((i, self.parts.get(i)?)))
        else {
            return Ok(0);
        };
        let inner = offset - part.at;
        let left = usize::try_from(part.len.saturating_sub(inner)).unwrap_or(usize::MAX);
        let want = left.min(buf.len());
        if want == 0 {
            return Ok(0);
        }
        let file = self.file(index, &part.place)?;
        file.read_at(part.start + inner, &mut buf[..want])
    }
}

impl fmt::Debug for JoinedVolumes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "JoinedVolumes({} parts)", self.parts.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{trailer, volume_header};

    #[test]
    fn volume_names() {
        let first = Path::new("/a/my.archive.alz");
        for (index, name) in [
            (0, "/a/my.archive.alz"),
            (1, "/a/my.archive.a00"),
            (100, "/a/my.archive.a99"),
            (101, "/a/my.archive.b00"),
            (2600, "/a/my.archive.z99"),
        ] {
            assert_eq!(volume_path(first, index), Path::new(name));
            if index > 0 {
                assert_eq!(volume_number(Path::new(name)), Some(index));
            }
        }
        assert_eq!(
            volume_path(Path::new("no extension.v2"), 1),
            Path::new("no extension.v2.a00")
        );
        for other in ["x.alz", "x.a0", "x.a000", "x.00a", "x.1a1", "a00", "x"] {
            assert_eq!(volume_number(Path::new(other)), None, "{other}");
        }
        assert_eq!(volume_number(Path::new("x.B07")), Some(108));
    }

    fn volume(index: u32, payload: &[u8], last: bool) -> Vec<u8> {
        let mut out = volume_header(index).to_vec();
        out.extend_from_slice(payload);
        out.extend_from_slice(&trailer(last));
        out
    }

    fn content(set: &VolumeSet) -> Vec<u8> {
        let mut out = Vec::new();
        set.stream.cursor().read_to_end(&mut out).unwrap();
        out
    }

    #[test]
    fn sets_with_more_volumes_than_open_files() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("x.alz");
        let count = 150;
        let mut expected = Vec::new();
        for index in 0..count {
            let payload = [index as u8; 11];
            expected.extend(payload);
            let data = volume(index, &payload, index + 1 == count);
            std::fs::write(volume_path(&first, index), data).unwrap();
        }
        expected.extend(trailer(true));
        let input = Input::from_path(&first).unwrap();
        let set = open(&input, false, &Ctx::default()).unwrap();
        assert_eq!(set.files.len(), count as usize);
        assert_eq!(set.files[149], dir.path().join("x.b48"));
        assert!(content(&set) == expected);
        assert_eq!(set.stream.read_vec_at(9, 4).unwrap(), [0, 0, 1, 1]);
        assert!(set.gaps.is_empty());

        // The number of a volume counts, not only its name.
        std::fs::copy(dir.path().join("x.a07"), dir.path().join("x.a03")).unwrap();
        let error = open(&input, false, &Ctx::default()).unwrap_err();
        assert_eq!(error.code(), ErrorCode::MissingVolume);
        assert_eq!(error.path(), Some(&*dir.path().join("x.a03")));
    }

    #[test]
    fn missing_volumes_become_gaps_only_when_lenient() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("x.alz");
        for (index, payload) in [(0, b"aaa"), (1, b"bbb"), (4, b"ccc"), (5, b"ddd")] {
            let data = volume(index, payload, index == 5);
            std::fs::write(volume_path(&first, index), data).unwrap();
        }
        let input = Input::from_path(&first).unwrap();
        let error = open(&input, false, &Ctx::default()).unwrap_err();
        assert_eq!(error.code(), ErrorCode::MissingVolume);
        assert_eq!(error.path(), Some(&*dir.path().join("x.a01")));
        let set = open(&input, true, &Ctx::default()).unwrap();
        assert!(content(&set).starts_with(b"aaabbbcccddd"));
        assert_eq!(set.gaps, [6]);

        // Beginning in the middle.
        let input = Input::from_path(dir.path().join("x.a00")).unwrap();
        let error = open(&input, false, &Ctx::default()).unwrap_err();
        assert_eq!(error.path(), Some(&*first));
        let set = open(&input, true, &Ctx::default()).unwrap();
        assert!(content(&set).starts_with(b"bbbcccddd"));
        assert_eq!(set.gaps, [0, 3]);
    }

    #[test]
    fn the_trailer_decides_about_further_volumes() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("x.ALZ");
        std::fs::write(&first, volume(0, b"complete", true)).unwrap();
        // Left over from another archive.
        let stray = dir.path().join("x.a00");
        std::fs::write(&stray, volume(1, b"stale", true)).unwrap();
        let input = Input::from_path(&first).unwrap();
        let set = open(&input, false, &Ctx::default()).unwrap();
        assert!(content(&set).starts_with(b"complete"));
        assert!(set.files.is_empty());

        // Where upper and lower case are the same, any of them opens the file.
        let found = first_volume(&stray).unwrap();
        assert!(found.as_os_str().eq_ignore_ascii_case(&first));
        assert_eq!(first_volume(&first), None);
        std::fs::write(&stray, b"\x60\xea an ARJ volume").unwrap();
        assert_eq!(first_volume(&stray), None);

        // Something was appended to the first volume.
        let mut data = volume(0, b"begin ", false);
        data.extend([0; 100]);
        std::fs::write(&first, data).unwrap();
        std::fs::write(&stray, volume(1, b"end", true)).unwrap();
        let set = open(&input, false, &Ctx::default()).unwrap();
        assert!(content(&set).starts_with(b"begin end"));
    }
}
