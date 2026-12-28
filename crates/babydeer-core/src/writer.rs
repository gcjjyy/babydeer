//! Writing archives.

use std::{
    any::Any,
    collections::BTreeMap,
    fmt,
    fs::File,
    io::{self, Read, Write},
    path::PathBuf,
    sync::Arc,
};

use serde::Serialize;

use crate::{
    ctx::{Ctx, OutputMeter},
    entry::{Entry, Metadata},
    error::{Error, ErrorCode, Result},
    password::Password,
    source::{FileSource, SharedSource, SourceExt},
};

/// Everything a user can choose when creating an archive.
#[derive(Debug, Clone)]
pub struct CreateOptions {
    /// Method identifier from the format's
    /// [`WriteCaps::methods`](crate::format::WriteCaps); default if `None`.
    pub method: Option<String>,
    /// 0 stores, 1 is fast, 5 normal, 9 smallest. The scale is the same for all
    /// methods; writers map it to their own.
    pub level: u8,
    pub password: Option<Password>,
    /// Encryption scheme from the format's capabilities; default if `None`.
    pub encryption: Option<String>,
    /// Hide the file list as well, where the format supports it.
    pub encrypt_names: bool,
    /// Compress files together; `None` lets the format decide.
    pub solid: Option<bool>,
    /// Split into parts of at most this many bytes.
    pub volume_size: Option<u64>,
    pub comment: Option<String>,
    /// Do not waste time recompressing JPEG, MP4, ZIP...
    pub store_incompressible: bool,
    /// A program to put in front of the archive, which makes it self-extracting.
    /// It has to find the archive data behind itself. In a split archive it is a part
    /// of the first volume, which is refused if the last one gets the chosen name.
    pub stub: Option<SharedSource>,
    /// Rarely needed format-specific settings, e.g. `dictionary=64m`. Only keys
    /// listed in [`WriteCaps::extra`](crate::format::WriteCaps) get here.
    pub extra: BTreeMap<String, String>,
}

impl Default for CreateOptions {
    fn default() -> Self {
        CreateOptions {
            method: None,
            level: 5,
            password: None,
            encryption: None,
            encrypt_names: false,
            solid: None,
            volume_size: None,
            comment: None,
            store_incompressible: true,
            stub: None,
            extra: BTreeMap::new(),
        }
    }
}

/// An entry to be written.
#[derive(Debug)]
pub struct NewEntry<'a> {
    /// `/`-separated relative path without `.`/`..` components and without a
    /// trailing slash.
    pub path: String,
    pub meta: Metadata,
    pub data: EntryData<'a>,
}

/// Where the content of a new entry comes from.
pub enum EntryData<'a> {
    /// Directories, links and empty files.
    Empty,
    /// An open file, possibly read on a worker thread. It is opened by the
    /// caller so that an unreadable file can be skipped before the writer has
    /// committed to the entry. Other programs may still be writing to it, so its
    /// length can change at any time.
    File {
        file: File,
        path: PathBuf,
    },
    Bytes(Vec<u8>),
    /// A borrowed stream; must be consumed before `add` returns. A size that is
    /// given is exact: the engine makes the stream fail if it is not.
    Stream {
        reader: &'a mut dyn Read,
        size: Option<u64>,
    },
    /// Copied verbatim from an archive of the same format, see
    /// [`ArchiveReader::read_raw`](crate::reader::ArchiveReader::read_raw). It
    /// stays encrypted as it was, whatever the options of the new archive say.
    /// Path and metadata of the entry may have changed, so they count, not what
    /// the payload says.
    Raw(RawEntry),
}

impl EntryData<'_> {
    /// Best guess of the unpacked size. That of a file may be out of date by the
    /// time it has been read.
    pub fn size_hint(&self) -> Option<u64> {
        match self {
            EntryData::Empty => Some(0),
            EntryData::File { file, .. } => file.metadata().ok().map(|m| m.len()),
            EntryData::Bytes(bytes) => Some(bytes.len() as u64),
            EntryData::Stream { size, .. } => *size,
            EntryData::Raw(raw) => raw.size,
        }
    }

    /// Like [`open`](Self::open), for formats that store the size in front of the
    /// data. Buffers the content if its size is not known.
    ///
    /// The reader never yields more than the returned size. If there turns out
    /// to be less, because a file was cut off meanwhile, it fails, which is
    /// [unreadable data](ArchiveWriter::add) like any other.
    pub fn sized(&mut self, ctx: &Ctx) -> Result<(u64, Box<dyn Read + '_>)> {
        match self.size_hint() {
            Some(size) => {
                let data = FixedSize {
                    inner: self.open()?,
                    remaining: size,
                };
                Ok((size, Box::new(data)))
            }
            None => {
                let buffered = spool(&mut *self.open()?, ctx)?;
                Ok((buffered.size(), Box::new(buffered.cursor())))
            }
        }
    }

    /// Open the content as a stream. Fails for [`EntryData::Raw`], which only
    /// the originating format can interpret.
    pub fn open(&mut self) -> Result<Box<dyn Read + '_>> {
        Ok(match self {
            EntryData::Empty => Box::new(io::empty()),
            EntryData::File { file, .. } => Box::new(&*file),
            EntryData::Bytes(bytes) => Box::new(bytes.as_slice()),
            EntryData::Stream { reader, .. } => Box::new(&mut **reader),
            EntryData::Raw(_) => {
                return Err(Error::internal("raw entry passed to a foreign writer"));
            }
        })
    }
}

/// See [`EntryData::sized`].
struct FixedSize<R> {
    inner: R,
    remaining: u64,
}

impl<R: Read> Read for FixedSize<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let limit = usize::try_from(self.remaining).unwrap_or(usize::MAX);
        let want = buf.len().min(limit);
        if want == 0 {
            return Ok(0);
        }
        let n = self.inner.read(&mut buf[..want])?;
        if n == 0 {
            let e = Error::new(
                ErrorCode::Io,
                "the file became shorter while it was being read",
            );
            return Err(e.into());
        }
        self.remaining -= n as u64;
        Ok(n)
    }
}

/// Keep the content of a stream for reading it again or at random: small data in
/// memory, more in a temporary file that disappears with the last reference.
///
/// Only the limit for the total size applies here, since nobody knows how large
/// the packed data was. [`MeteredReader`](crate::reader::MeteredReader) takes
/// care of the other limits.
pub fn spool(data: &mut dyn Read, ctx: &Ctx) -> Result<SharedSource> {
    const IN_MEMORY: usize = 8 << 20;
    let mut spool = tempfile::SpooledTempFile::new(IN_MEMORY);
    let mut buf = vec![0; 128 << 10];
    let meter = OutputMeter::new(u64::MAX);
    loop {
        ctx.check_cancelled()?;
        match data.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                meter.add(n as u64, ctx.limits())?;
                spool.write_all(&buf[..n])?;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    match spool.into_inner() {
        tempfile::SpooledData::InMemory(bytes) => Ok(Arc::new(bytes.into_inner())),
        tempfile::SpooledData::OnDisk(file) => {
            let size = file.metadata()?.len();
            Ok(Arc::new(FileSource::from_file(file, size)))
        }
    }
}

impl fmt::Debug for EntryData<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EntryData::Empty => f.write_str("Empty"),
            EntryData::File { path, .. } => f.debug_tuple("File").field(path).finish(),
            EntryData::Bytes(b) => write!(f, "Bytes({})", b.len()),
            EntryData::Stream { size, .. } => write!(f, "Stream({size:?})"),
            EntryData::Raw(raw) => raw.fmt(f),
        }
    }
}

/// A compressed entry on its way from a reader to a writer of the same format.
pub struct RawEntry {
    /// Identifier of the format that produced it.
    pub format: &'static str,
    /// Unpacked size, for progress reporting.
    pub size: Option<u64>,
    /// Private to the format implementation.
    pub payload: Box<dyn Any + Send>,
}

impl fmt::Debug for RawEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RawEntry({}, {:?} bytes)", self.format, self.size)
    }
}

/// Result of a finished archive.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct WriteSummary {
    /// The files that were created, in volume order.
    pub files: Vec<PathBuf>,
    pub entries: u64,
    /// Unpacked size of everything added.
    pub input_bytes: u64,
    /// Total size of all created files, without the program in a self-extracting
    /// archive.
    pub output_bytes: u64,
    /// Entries whose data could not be read, see [`ArchiveWriter::add`].
    #[serde(skip)]
    pub failures: Vec<InputFailure>,
}

/// The data of a new entry could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputFailure {
    /// Name of the entry.
    pub path: String,
    pub code: ErrorCode,
    pub message: String,
}

impl InputFailure {
    pub fn new(path: impl Into<String>, error: &Error) -> Self {
        InputFailure {
            path: path.into(),
            code: error.code(),
            message: error.message().to_owned(),
        }
    }
}

/// An archive under construction.
///
/// Dropping a writer without calling [`finish`](ArchiveWriter::finish) discards
/// everything written so far.
pub trait ArchiveWriter: Send {
    /// Append an entry.
    ///
    /// Reading and compressing may be left to other threads that go on after
    /// `add` has returned, except for borrowed streams. Reading through
    /// [`ProgressReader`] takes care of progress and cancellation. The writer
    /// calls [`Ctx::finish_entry`] once an entry is complete. The same input and
    /// options give the same archive, whatever the number of threads.
    ///
    /// **If the data cannot be read** the archive has to stay valid, because a
    /// single bad file must not ruin a backup: leave the entry out, or if its
    /// header can no longer be taken back, fill it up with zeros. Add the problem
    /// to [`WriteSummary::failures`], pass it to `finish_entry`, and return `Ok`.
    /// [`ProgressReader::take_failure`] tells such errors from others.
    ///
    /// There are two exceptions in which the error is returned: formats for a
    /// single file, as nothing would be left, and [`EntryData::Raw`], because a
    /// new version of an archive must not lack what the old one has.
    ///
    /// **If the format cannot store something** as it is, for example a time
    /// before 1980 or a letter that is missing in its code page, say so with
    /// [`Ctx::warn`] (`time_changed`, `name_changed`), or return an error.
    ///
    /// An `Err` means that the output is unusable; the engine then discards the
    /// writer. It should name the entry concerned, which may be an earlier one.
    fn add(&mut self, entry: NewEntry<'_>, ctx: &Ctx) -> Result<()>;

    /// The same for an entry that takes the place of `old` in a new version of an
    /// archive. What a file on disk does not have but a program that reads the archive
    /// insists on can be learned from that, for example that it is not compressed.
    fn replace(&mut self, _old: &Entry, entry: NewEntry<'_>, ctx: &Ctx) -> Result<()> {
        self.add(entry, ctx)
    }

    /// Write trailers, close all volumes and move them into place.
    fn finish(self: Box<Self>, ctx: &Ctx) -> Result<WriteSummary>;
}

/// Reads the data of a new entry: counts progress, aborts on cancellation, tries
/// again after an interruption and remembers whether it was the input that failed.
pub struct ProgressReader<'a, R> {
    inner: R,
    ctx: &'a Ctx,
    /// Bytes to read and the progress they stand for, if that differs.
    scale: Option<(u64, u64)>,
    read: u64,
    failure: Option<Error>,
}

impl<'a, R: Read> ProgressReader<'a, R> {
    pub fn new(inner: R, ctx: &'a Ctx) -> Self {
        ProgressReader {
            inner,
            ctx,
            scale: None,
            read: 0,
            failure: None,
        }
    }

    /// For copying compressed data: reading `packed` bytes counts as `unpacked`.
    pub fn scaled(inner: R, ctx: &'a Ctx, packed: u64, unpacked: u64) -> Self {
        ProgressReader {
            scale: Some((packed, unpacked)),
            ..ProgressReader::new(inner, ctx)
        }
    }

    /// Bytes read so far.
    pub fn count(&self) -> u64 {
        self.read
    }

    /// The error with which the input ended, if it did. `None` if everything
    /// went well, if the operation was cancelled, or if the error occurred while
    /// writing.
    pub fn take_failure(&mut self) -> Option<Error> {
        self.failure.take()
    }
}

impl<R> fmt::Debug for ProgressReader<'_, R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ProgressReader")
    }
}

impl<R: Read> Read for ProgressReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = loop {
            self.ctx.check_cancelled()?;
            match self.inner.read(buf) {
                Ok(n) => break n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => {
                    let error = Error::from(e);
                    if !error.is_cancelled() {
                        self.failure = Some(error.clone());
                    }
                    return Err(error.into());
                }
            }
        };
        let before = self.read;
        self.read += n as u64;
        self.ctx.advance(match self.scale {
            None => n as u64,
            Some((packed, unpacked)) => {
                let at = |read: u64| {
                    let share = u128::from(unpacked) * u128::from(read.min(packed));
                    (share / u128::from(packed.max(1))) as u64
                };
                at(self.read) - at(before)
            }
        });
        Ok(n)
    }
}

/// Extensions whose content is already compressed.
const INCOMPRESSIBLE: &[&str] = &[
    "7z", "aac", "ace", "alz", "apk", "appimage", "avi", "avif", "br", "bz2", "cab", "crx", "deb",
    "dmg", "docx", "egg", "epub", "flac", "flv", "gif", "gz", "heic", "heif", "hwpx", "ipa", "jar",
    "jp2", "jpeg", "jpg", "jxl", "lz4", "lzh", "lzma", "m4a", "m4v", "mkv", "mov", "mp3", "mp4",
    "mpeg", "mpg", "msix", "odp", "ods", "odt", "ogg", "ogv", "opus", "png", "pptx", "rar", "rpm",
    "tbz", "tgz", "txz", "tzst", "vsix", "webm", "webp", "whl", "wma", "wmv", "woff", "woff2",
    "xlsx", "xpi", "xz", "zip", "zipx", "zst",
];

/// Whether recompressing a file with this name is a waste of time.
pub fn is_incompressible_name(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty()
        && INCOMPRESSIBLE
            .binary_search(&ext.to_ascii_lowercase().as_str())
            .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incompressible_table_is_sorted_for_binary_search() {
        assert!(INCOMPRESSIBLE.is_sorted());
        assert!(is_incompressible_name("photos/IMG_0001.JPG"));
        assert!(!is_incompressible_name("notes.txt"));
        assert!(!is_incompressible_name("dir.zip/readme"));
        assert!(!is_incompressible_name(".zip"));
    }

    #[test]
    fn a_file_keeps_its_size_while_it_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        let open = || EntryData::File {
            file: File::open(&path).unwrap(),
            path: path.clone(),
        };
        let ctx = Ctx::default();
        let mut out = Vec::new();

        std::fs::write(&path, "12345").unwrap();
        let mut growing = open();
        let (size, mut reader) = growing.sized(&ctx).unwrap();
        std::fs::write(&path, "1234567").unwrap();
        reader.read_to_end(&mut out).unwrap();
        assert_eq!((size, out.as_slice()), (5, &b"12345"[..]));
        drop(reader);

        let mut shrinking = open();
        let (size, mut reader) = shrinking.sized(&ctx).unwrap();
        std::fs::write(&path, "123").unwrap();
        out.clear();
        let e = Error::from(reader.read_to_end(&mut out).unwrap_err());
        assert_eq!((size, out.as_slice()), (7, &b"123"[..]));
        assert_eq!(e.code(), ErrorCode::Io);
    }

    #[test]
    fn formats_do_not_notice_interruptions() {
        struct Shaky {
            is_interrupted: bool,
        }
        impl Read for Shaky {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                self.is_interrupted = !self.is_interrupted;
                match self.is_interrupted {
                    true => Err(io::ErrorKind::Interrupted.into()),
                    false => io::repeat(b'a').read(buf),
                }
            }
        }
        let ctx = Ctx::default();
        let source = Shaky {
            is_interrupted: false,
        };
        let mut reader = ProgressReader::new(source, &ctx);
        let mut piece = [0; 10];
        assert_eq!(reader.read(&mut piece).unwrap(), 10);
        assert_eq!((piece, reader.count()), ([b'a'; 10], 10));
        assert!(reader.take_failure().is_none());
    }

    #[test]
    fn buffering_stops_at_the_limit() {
        let limits = crate::ctx::Limits {
            max_total_bytes: Some(1 << 20),
            ..crate::ctx::Limits::default()
        };
        let ctx = Ctx::builder().limits(limits).build();
        let mut data = io::repeat(0).take(1 << 20);
        assert_eq!(spool(&mut data, &ctx).unwrap().size(), 1 << 20);
        let e = spool(&mut io::repeat(0), &ctx).unwrap_err();
        assert_eq!(e.code(), ErrorCode::LimitExceeded);
    }

    #[test]
    fn entry_data_opens_every_source() {
        let mut out = String::new();
        EntryData::Bytes(b"abc".to_vec())
            .open()
            .unwrap()
            .read_to_string(&mut out)
            .unwrap();
        let mut stream = &b"def"[..];
        EntryData::Stream {
            reader: &mut stream,
            size: None,
        }
        .open()
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        std::fs::write(&path, "ghi").unwrap();
        let mut data = EntryData::File {
            file: File::open(&path).unwrap(),
            path,
        };
        assert_eq!(data.size_hint(), Some(3));
        data.open().unwrap().read_to_string(&mut out).unwrap();
        assert_eq!(out, "abcdefghi");
    }
}
