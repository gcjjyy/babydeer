//! Random-access input.
//!
//! Formats read through [`Source`], a positional-read abstraction. Because
//! reads carry their own offset, one source can be shared by any number of
//! independent cursors, which is what makes parallel extraction possible.

use std::{
    collections::VecDeque,
    fmt,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use crate::error::{Error, ErrorCode, Result, ResultExt};

/// Something that can be read at any offset from any thread.
pub trait Source: Send + Sync {
    fn size(&self) -> u64;

    /// Read up to `buf.len()` bytes at `offset`. Returns 0 at or past the end.
    /// Short reads are allowed, exactly as for [`Read::read`].
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize>;
}

pub type SharedSource = Arc<dyn Source>;

impl fmt::Debug for dyn Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Source({} bytes)", self.size())
    }
}

/// Convenience operations on shared sources.
pub trait SourceExt {
    /// An independent cursor starting at offset 0.
    fn cursor(&self) -> SourceCursor;

    /// A cursor limited to `[start, start + len)`, clamped to the end of the source.
    fn cursor_at(&self, start: u64, len: u64) -> SourceCursor;

    /// A view of `[start, start + len)`; fails when it is out of bounds.
    fn slice(&self, start: u64, len: u64) -> Result<SharedSource>;

    /// Fill `buf` completely or fail with a "truncated" error.
    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> Result<()>;

    /// Read exactly `len` bytes. Bounds are checked *before* allocating, so a
    /// hostile length field cannot trigger a huge allocation.
    fn read_vec_at(&self, offset: u64, len: usize) -> Result<Vec<u8>>;

    /// Read at most `len` bytes, fewer when the source ends earlier.
    fn read_up_to_at(&self, offset: u64, len: usize) -> Result<Vec<u8>>;
}

impl SourceExt for SharedSource {
    fn cursor(&self) -> SourceCursor {
        self.cursor_at(0, self.size())
    }

    fn cursor_at(&self, start: u64, len: u64) -> SourceCursor {
        let start = start.min(self.size());
        SourceCursor {
            source: Arc::clone(self),
            start,
            len: len.min(self.size() - start),
            pos: 0,
        }
    }

    fn slice(&self, start: u64, len: u64) -> Result<SharedSource> {
        match start.checked_add(len) {
            Some(end) if end <= self.size() => Ok(Arc::new(SliceSource {
                inner: Arc::clone(self),
                start,
                len,
            })),
            _ => Err(Error::truncated("data range lies outside of the file")),
        }
    }

    fn read_exact_at(&self, mut offset: u64, mut buf: &mut [u8]) -> Result<()> {
        while !buf.is_empty() {
            match self.read_at(offset, buf) {
                Ok(0) => return Err(Error::truncated("unexpected end of file")),
                Ok(n) => {
                    offset += n as u64;
                    buf = &mut buf[n..];
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    fn read_vec_at(&self, offset: u64, len: usize) -> Result<Vec<u8>> {
        if offset
            .checked_add(len as u64)
            .is_none_or(|end| end > self.size())
        {
            return Err(Error::truncated("data range lies outside of the file"));
        }
        let mut buf = vec![0; len];
        self.read_exact_at(offset, &mut buf)?;
        Ok(buf)
    }

    fn read_up_to_at(&self, offset: u64, len: usize) -> Result<Vec<u8>> {
        let available = self.size().saturating_sub(offset);
        let len = usize::try_from(available).unwrap_or(usize::MAX).min(len);
        if len == 0 {
            return Ok(Vec::new());
        }
        self.read_vec_at(offset, len)
    }
}

/// Whether there is something behind the end of an archive, see
/// [`ArchiveInfo::trailing_data`](crate::entry::ArchiveInfo::trailing_data).
pub fn has_data_from(source: &SharedSource, end: u64) -> Result<bool> {
    const ENOUGH: usize = 1 << 20;
    let rest = source.read_up_to_at(end, ENOUGH)?;
    Ok(rest.iter().any(|&byte| byte != 0))
}

/// A seekable reader over a shared source.
#[derive(Clone)]
pub struct SourceCursor {
    source: SharedSource,
    start: u64,
    len: u64,
    pos: u64,
}

impl SourceCursor {
    pub fn position(&self) -> u64 {
        self.pos
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn remaining(&self) -> u64 {
        self.len.saturating_sub(self.pos)
    }
}

impl fmt::Debug for SourceCursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SourceCursor")
            .field("start", &self.start)
            .field("len", &self.len)
            .field("pos", &self.pos)
            .finish_non_exhaustive()
    }
}

impl Read for SourceCursor {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let limit = usize::try_from(self.remaining()).unwrap_or(usize::MAX);
        let want = buf.len().min(limit);
        if want == 0 {
            return Ok(0);
        }
        let n = self
            .source
            .read_at(self.start + self.pos, &mut buf[..want])?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for SourceCursor {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let target = match pos {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => self.len.checked_add_signed(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
        };
        self.pos = target.ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "seek to a negative position")
        })?;
        Ok(self.pos)
    }
}

impl Source for Vec<u8> {
    fn size(&self) -> u64 {
        self.len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let Some(tail) = usize::try_from(offset).ok().and_then(|o| self.get(o..)) else {
            return Ok(0);
        };
        let n = tail.len().min(buf.len());
        buf[..n].copy_from_slice(&tail[..n]);
        Ok(n)
    }
}

/// A file on disk.
#[derive(Debug)]
pub struct FileSource {
    file: File,
    size: u64,
}

impl FileSource {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let file = File::open(path).at_path(path)?;
        let size = file_size(&file.metadata().at_path(path)?).at_path(path)?;
        Ok(Self::from_file(file, size))
    }

    pub fn from_file(file: File, size: u64) -> Self {
        FileSource { file, size }
    }

    pub fn shared(path: impl AsRef<Path>) -> Result<SharedSource> {
        Ok(Arc::new(Self::open(path)?))
    }
}

impl Source for FileSource {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        read_file_at(&self.file, offset, buf)
    }
}

/// Whether two paths lead to the same file. They may do so although they differ: there are
/// links, and most systems do not care about the case of the letters.
pub fn is_same_file(a: &Path, b: &Path) -> bool {
    let real = |path: &Path| fs::canonicalize(path).ok();
    a == b || real(a).is_some_and(|a| real(b) == Some(a))
}

fn file_size(meta: &fs::Metadata) -> Result<u64> {
    if meta.is_dir() {
        return Err(Error::invalid_argument(
            "expected a file but found a directory",
        ));
    }
    Ok(meta.len())
}

#[cfg(unix)]
fn read_file_at(file: &File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buf, offset)
}

#[cfg(windows)]
fn read_file_at(file: &File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buf, offset)
}

/// The files of a split archive. A process may have only 256 open files on macOS
/// and 1024 on Linux, so they are opened when they are needed.
struct PartFiles {
    paths: Vec<PathBuf>,
    /// The ones used last, latest at the end.
    open: Mutex<VecDeque<(usize, Arc<File>)>>,
}

impl PartFiles {
    /// Enough for the threads of a parallel extraction, each reading elsewhere.
    const MAX_OPEN: usize = 16;

    fn get(&self, index: usize) -> Result<Arc<File>> {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        let found = open.iter().position(|(part, _)| *part == index);
        let file = match found.and_then(|at| open.remove(at)) {
            Some((_, file)) => file,
            None => {
                let path = &self.paths[index];
                Arc::new(File::open(path).map_err(|e| gone(e, path))?)
            }
        };
        if open.len() >= Self::MAX_OPEN {
            open.pop_front();
        }
        open.push_back((index, Arc::clone(&file)));
        Ok(file)
    }
}

/// It was there when the archive was opened.
fn gone(error: io::Error, path: &Path) -> Error {
    if error.kind() != io::ErrorKind::NotFound {
        return Error::from(error).with_path(path);
    }
    let message = "a volume of the archive has been removed";
    Error::new(ErrorCode::MissingVolume, message).with_path(path)
}

struct PartFile {
    files: Arc<PartFiles>,
    index: usize,
    size: u64,
}

impl Source for PartFile {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        read_file_at(&*self.files.get(self.index)?, offset, buf)
    }
}

/// A window into another source.
struct SliceSource {
    inner: SharedSource,
    start: u64,
    len: u64,
}

impl Source for SliceSource {
    fn size(&self) -> u64 {
        self.len
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let available = self.len.saturating_sub(offset);
        let want = usize::try_from(available)
            .unwrap_or(usize::MAX)
            .min(buf.len());
        if want == 0 {
            return Ok(0);
        }
        self.inner.read_at(self.start + offset, &mut buf[..want])
    }
}

/// Several sources glued together, e.g. the parts of a split archive.
pub struct ConcatSource {
    /// Start offset of each part; same length as `parts`.
    starts: Vec<u64>,
    parts: Vec<SharedSource>,
    size: u64,
}

impl ConcatSource {
    pub fn new(parts: Vec<SharedSource>) -> Self {
        let mut starts = Vec::with_capacity(parts.len());
        let mut size = 0u64;
        for part in &parts {
            starts.push(size);
            size = size.saturating_add(part.size());
        }
        ConcatSource {
            starts,
            parts,
            size,
        }
    }

    /// Glue files together. Only a few of them are open at any time.
    pub fn from_files(paths: &[PathBuf]) -> Result<Self> {
        let files = Arc::new(PartFiles {
            paths: paths.to_vec(),
            open: Mutex::default(),
        });
        let part = |(index, path): (usize, &PathBuf)| -> Result<SharedSource> {
            Ok(Arc::new(PartFile {
                files: Arc::clone(&files),
                index,
                size: file_size(&fs::metadata(path).at_path(path)?).at_path(path)?,
            }))
        };
        let parts = paths.iter().enumerate().map(part);
        Ok(Self::new(parts.collect::<Result<_>>()?))
    }

    /// Offset at which part `index` begins.
    pub fn part_start(&self, index: usize) -> Option<u64> {
        self.starts.get(index).copied()
    }
}

impl fmt::Debug for ConcatSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConcatSource")
            .field("starts", &self.starts)
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

impl Source for ConcatSource {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        if offset >= self.size || buf.is_empty() {
            return Ok(0);
        }
        // The last part starting at or before `offset`. Empty parts share their
        // start with the following one, so this never selects an empty part
        // while `offset` is inside the data.
        let index = self.starts.partition_point(|&start| start <= offset) - 1;
        let part = &self.parts[index];
        let inner = offset - self.starts[index];
        let want = usize::try_from(part.size() - inner)
            .unwrap_or(usize::MAX)
            .min(buf.len());
        part.read_at(inner, &mut buf[..want])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem(data: &[u8]) -> SharedSource {
        Arc::new(data.to_vec())
    }

    #[test]
    fn concat_reads_across_parts_including_empty_ones() {
        let source: SharedSource = Arc::new(ConcatSource::new(vec![
            mem(b"abc"),
            mem(b""),
            mem(b"de"),
            mem(b""),
            mem(b"f"),
        ]));
        let mut all = String::new();
        source.cursor().read_to_string(&mut all).unwrap();
        assert_eq!(all, "abcdef");
        assert_eq!(source.read_vec_at(2, 3).unwrap(), b"cde");
        assert_eq!(source.read_at(6, &mut [0; 4]).unwrap(), 0);
    }

    #[test]
    fn a_volume_that_disappears_is_a_missing_volume() {
        let dir = tempfile::tempdir().unwrap();
        let paths = ["1", "2"].map(|name| dir.path().join(name));
        for path in &paths {
            fs::write(path, "abc").unwrap();
        }
        let source: SharedSource = Arc::new(ConcatSource::from_files(&paths).unwrap());
        fs::remove_file(&paths[1]).unwrap();
        let e = source.read_vec_at(0, 6).unwrap_err();
        assert_eq!(e.code(), ErrorCode::MissingVolume);
        assert_eq!(e.path(), Some(&*paths[1]));
    }

    #[test]
    fn only_data_behind_the_end_counts() {
        for (data, expected) in [("end", false), ("end\0\0", false), ("end\0x", true)] {
            let source = mem(data.as_bytes());
            assert_eq!(has_data_from(&source, 3).unwrap(), expected, "{data:?}");
        }
        assert!(!has_data_from(&mem(b"end"), 100).unwrap());
    }

    #[test]
    fn slices_are_bounds_checked() {
        let source = mem(b"0123456789");
        let slice = source.slice(2, 5).unwrap();
        assert_eq!(slice.read_vec_at(0, 5).unwrap(), b"23456");
        assert!(slice.read_vec_at(1, 5).is_err());
        assert!(source.slice(8, 3).is_err());
        assert!(source.slice(u64::MAX, 2).is_err());
    }

    #[test]
    fn a_hostile_length_fails_before_allocating() {
        let source = mem(b"tiny");
        assert!(source.read_vec_at(0, usize::MAX).is_err());
        assert_eq!(source.read_up_to_at(2, usize::MAX).unwrap(), b"ny");
        assert_eq!(source.read_up_to_at(99, 10).unwrap(), b"");
    }

    #[test]
    fn cursors_are_independent_and_seekable() {
        let source = mem(b"0123456789");
        let mut a = source.cursor();
        let mut b = source.cursor_at(5, 100);
        let mut buf = [0; 2];
        a.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"01");
        b.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"56");
        assert_eq!(b.seek(SeekFrom::End(-1)).unwrap(), 4);
        assert_eq!(b.read(&mut buf).unwrap(), 1);
        assert_eq!(buf[0], b'9');
        assert!(b.seek(SeekFrom::Current(-100)).is_err());
        // Seeking past the end is allowed and reads nothing.
        b.seek(SeekFrom::Start(1000)).unwrap();
        assert_eq!(b.read(&mut buf).unwrap(), 0);
    }

    #[test]
    fn opening_a_directory_is_a_clear_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(FileSource::open(dir.path()).is_err());
        assert!(ConcatSource::from_files(&[dir.path().to_path_buf()]).is_err());
    }
}
