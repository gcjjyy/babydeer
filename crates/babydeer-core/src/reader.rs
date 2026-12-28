//! Reading archives.

use std::{
    collections::BTreeSet,
    error::Error as StdError,
    fmt,
    io::{self, Read},
};

use crate::{
    ctx::{Ctx, OutputMeter},
    entry::{ArchiveInfo, Entry},
    error::{Error, ErrorCode, Result, causes},
    writer::RawEntry,
};

/// Which entries an operation applies to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Selection {
    #[default]
    All,
    Indices(BTreeSet<usize>),
}

impl Selection {
    pub fn contains(&self, index: usize) -> bool {
        match self {
            Selection::All => true,
            Selection::Indices(set) => set.contains(&index),
        }
    }

    pub fn is_empty(&self) -> bool {
        matches!(self, Selection::Indices(set) if set.is_empty())
    }

    /// Whether every selected index is smaller than `index`; lets readers of
    /// solid archives stop decoding early.
    pub fn is_done_before(&self, index: usize) -> bool {
        match self {
            Selection::All => false,
            Selection::Indices(set) => set.last().is_none_or(|&last| last < index),
        }
    }
}

impl FromIterator<usize> for Selection {
    fn from_iter<I: IntoIterator<Item = usize>>(iter: I) -> Self {
        Selection::Indices(iter.into_iter().collect())
    }
}

/// Whether to go on after an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Continue,
    Stop,
}

/// Consumes the data of entries.
///
/// Implemented for closures `FnMut(&Entry, &mut dyn Read) -> Result<Flow>`.
pub trait EntrySink {
    /// Called exactly once per selected entry, whether it can be read or not.
    ///
    /// `data` yields the unpacked content (nothing for directories and links).
    /// Problems with the entry - wrong password, unsupported method, bad
    /// checksum - surface as errors from `data`, wrapping [`Error`]. The sink may
    /// record such an error and return [`Flow::Continue`] to carry on with the
    /// next entry. It need not read `data` to the end.
    ///
    /// An `Err` returned from here aborts the whole operation.
    fn entry(&mut self, entry: &Entry, data: &mut dyn Read) -> Result<Flow>;
}

impl<F> EntrySink for F
where
    F: FnMut(&Entry, &mut dyn Read) -> Result<Flow>,
{
    fn entry(&mut self, entry: &Entry, data: &mut dyn Read) -> Result<Flow> {
        self(entry, data)
    }
}

/// An opened archive.
///
/// The methods are called with indices of [`entries`](Self::entries), which the
/// caller may not have checked: ignore those that do not exist.
pub trait ArchiveReader: Send {
    fn info(&self) -> &ArchiveInfo;

    /// All entries; `entries()[i].index == i`.
    fn entries(&self) -> &[Entry];

    /// `false` while `entries` is incomplete because listing needs a pass over
    /// all data. Then `read_entries` accepts only `Selection::All` and completes
    /// the list as a side effect.
    fn is_listed(&self) -> bool {
        true
    }

    /// Complete `entries`. Reports its position through `Ctx::set_input_done`.
    fn list(&mut self, _ctx: &Ctx) -> Result<()> {
        Ok(())
    }

    /// Feed the selected entries to `sink`, in whatever order is natural for
    /// the format (which for solid archives is the only efficient one). Use
    /// [`deliver`] for that.
    ///
    /// Only structural failures that make it impossible to continue are
    /// returned as errors, see [`EntrySink::entry`]. If a solid block breaks
    /// in the middle, its remaining entries are delivered with that error, and
    /// reading goes on with the next block.
    fn read_entries(
        &mut self,
        selection: &Selection,
        ctx: &Ctx,
        sink: &mut dyn EntrySink,
    ) -> Result<()>;

    /// An independent handle on the same archive for use by another thread, or
    /// `None` when entries cannot be decoded independently of each other.
    ///
    /// Forks share the list of entries (`Arc<Vec<Entry>>`). It can take up
    /// hundreds of megabytes, too much for every thread to have a copy.
    fn fork(&self) -> Option<Box<dyn ArchiveReader>> {
        None
    }

    /// Number of the independently decodable unit an entry belongs to. Entries
    /// with the same number share compression state (a solid block).
    fn block(&self, index: usize) -> usize {
        index
    }

    /// Hand the still-compressed form of as many of the `keep` entries as
    /// possible to `sink`, for a writer of the same format. Returns the entries
    /// that have to be decoded and compressed again.
    ///
    /// All entries that will survive are known here, so a solid block can be
    /// taken over as a whole when none of its members is missing.
    ///
    /// Make the payload a description of where the data is, not the data itself.
    /// The engine may ask twice, first only to find out what the answer is.
    /// Add whatever the header of the entry says that [`Metadata`] has no field
    /// for, so that it does not get lost when an archive is edited.
    ///
    /// Encrypted entries can be handed over without their password.
    ///
    /// [`Metadata`]: crate::entry::Metadata
    fn read_raw(
        &mut self,
        keep: &Selection,
        _ctx: &Ctx,
        _sink: &mut dyn FnMut(&Entry, RawEntry) -> Result<()>,
    ) -> Result<Selection> {
        Ok(keep.clone())
    }
}

impl fmt::Debug for dyn ArchiveReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ArchiveReader({}, {} entries)",
            self.info().format,
            self.entries().len()
        )
    }
}

/// A reader that fails with the given error; how format implementations report
/// per-entry problems to an [`EntrySink`].
#[derive(Debug)]
pub struct FailingReader(Option<Error>);

impl FailingReader {
    pub fn new(error: Error) -> Self {
        FailingReader(Some(error))
    }
}

impl Read for FailingReader {
    fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        Err(self
            .0
            .take()
            .unwrap_or_else(|| Error::corrupt("the entry could not be read"))
            .into())
    }
}

/// Hand an entry to `sink`, turning a failure to open it into a failing reader.
/// Errors of decoder libraries are sorted out as described at [`Decoded`].
pub fn deliver(
    sink: &mut dyn EntrySink,
    entry: &Entry,
    data: Result<Box<dyn Read + '_>>,
) -> Result<Flow> {
    match data.map_err(classify) {
        Ok(reader) => sink.entry(entry, &mut Decoded(reader)),
        // Cancellation concerns the operation, not the entry.
        Err(e) if e.is_cancelled() => Err(e),
        Err(e) => sink.entry(entry, &mut FailingReader::new(e.with_entry(&*entry.path))),
    }
}

/// The output of a decoder library, with errors that say what they mean.
///
/// Such libraries call damaged data "invalid input", "invalid data" or just
/// "other", which looks like a problem with the disk. This reader reports
/// [`ErrorCode::Corrupt`] for every error that is neither from the operating
/// system nor one of ours. Use it wherever a format parses decoded data itself;
/// [`deliver`] does the same for entries.
#[derive(Debug)]
pub struct Decoded<R>(pub R);

impl<R: Read> Read for Decoded<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf).map_err(|e| match library_error(&e) {
            Some(code) => Error::from(e).with_code(code).into(),
            None => e,
        })
    }
}

/// The same for an error that has been converted already, such as one that a library
/// reports when it starts decoding.
pub fn classify(error: Error) -> Error {
    let unknown = error.source().filter(|_| error.code() == ErrorCode::Io);
    match unknown.and_then(library_error) {
        Some(code) => error.with_code(code),
        None => error,
    }
}

/// What an error of a decoder library means. `None` if it goes back to the
/// operating system or to us, so that there is nothing to guess.
fn library_error(error: &(dyn StdError + 'static)) -> Option<ErrorCode> {
    let from_system = |e: &io::Error| e.raw_os_error().is_some();
    if causes(error)
        .any(|e| e.is::<Error>() || e.downcast_ref::<io::Error>().is_some_and(from_system))
    {
        return None;
    }
    match error.downcast_ref::<io::Error>().map(io::Error::kind) {
        Some(io::ErrorKind::Interrupted) => None,
        Some(io::ErrorKind::UnexpectedEof) => Some(ErrorCode::Truncated),
        Some(io::ErrorKind::Unsupported) => Some(ErrorCode::UnsupportedMethod),
        Some(io::ErrorKind::OutOfMemory) => Some(ErrorCode::LimitExceeded),
        _ => Some(ErrorCode::Corrupt),
    }
}

/// Unpacked data on its way out of an archive. Fails when the operation is
/// cancelled or produces more than the limits allow.
#[derive(Debug)]
pub struct MeteredReader<'a, R> {
    inner: R,
    meter: &'a OutputMeter,
    ctx: &'a Ctx,
}

impl<'a, R: Read> MeteredReader<'a, R> {
    pub fn new(inner: R, meter: &'a OutputMeter, ctx: &'a Ctx) -> Self {
        MeteredReader { inner, meter, ctx }
    }
}

impl<R: Read> Read for MeteredReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.ctx.check_cancelled()?;
        let n = self.inner.read(buf)?;
        self.meter.add(n as u64, self.ctx.limits())?;
        Ok(n)
    }
}

/// Checks size and CRC-32 of the data passing through.
///
/// The verdict is delivered as an error at the end of the stream, so a consumer
/// that reads to EOF without errors has verified data.
pub struct VerifyingReader<R> {
    inner: R,
    crc: crc32fast::Hasher,
    expected_crc: Option<u32>,
    expected_size: Option<u64>,
    seen: u64,
    finished: bool,
}

impl<R> fmt::Debug for VerifyingReader<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VerifyingReader")
            .field("seen", &self.seen)
            .finish_non_exhaustive()
    }
}

impl<R: Read> VerifyingReader<R> {
    /// With a known size, output beyond it is an error rather than being passed
    /// on, which also defuses entries that lie about their size.
    pub fn new(inner: R, expected_size: Option<u64>, expected_crc: Option<u32>) -> Self {
        VerifyingReader {
            inner,
            crc: crc32fast::Hasher::new(),
            expected_crc,
            expected_size,
            seen: 0,
            finished: false,
        }
    }

    pub fn into_inner(self) -> R {
        self.inner
    }

    fn verify(&mut self) -> Result<()> {
        if let Some(size) = self.expected_size
            && self.seen != size
        {
            return Err(Error::truncated(format!(
                "entry ended after {} of {size} bytes",
                self.seen
            )));
        }
        if let Some(expected) = self.expected_crc {
            let actual = self.crc.clone().finalize();
            if actual != expected {
                return Err(Error::checksum(format!(
                    "CRC-32 is {actual:08x} but should be {expected:08x}"
                )));
            }
        }
        Ok(())
    }
}

impl<R: Read> Read for VerifyingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.finished || buf.is_empty() {
            return Ok(0);
        }
        let n = self.inner.read(buf)?;
        if n == 0 {
            self.finished = true;
            self.verify()?;
            return Ok(0);
        }
        self.seen += n as u64;
        if self.expected_size.is_some_and(|size| self.seen > size) {
            self.finished = true;
            return Err(Error::corrupt("entry is larger than its recorded size").into());
        }
        if self.expected_crc.is_some() {
            self.crc.update(&buf[..n]);
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_all(r: &mut dyn Read) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        r.read_to_end(&mut out)?;
        Ok(out)
    }

    #[test]
    fn verifying_reader_accepts_good_data() {
        let mut r = VerifyingReader::new(&b"123456789"[..], Some(9), Some(0xcbf4_3926));
        assert_eq!(read_all(&mut r).unwrap(), b"123456789");
        // Reading again after EOF stays at EOF.
        assert_eq!(r.read(&mut [0; 4]).unwrap(), 0);
    }

    #[test]
    fn verifying_reader_reports_each_problem() {
        let mut r = VerifyingReader::new(&b"123456789"[..], Some(9), Some(1));
        assert_eq!(
            read_all(&mut r).unwrap_err().code(),
            ErrorCode::ChecksumMismatch
        );
        let mut r = VerifyingReader::new(&b"1234"[..], Some(9), None);
        assert_eq!(read_all(&mut r).unwrap_err().code(), ErrorCode::Truncated);
        let mut r = VerifyingReader::new(&b"1234"[..], Some(2), None);
        assert_eq!(read_all(&mut r).unwrap_err().code(), ErrorCode::Corrupt);
    }

    /// Fails the way a certain library or operating system does.
    struct Failing<F>(F);
    impl<F: Fn() -> io::Error> Read for Failing<F> {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(self.0())
        }
    }

    #[test]
    fn errors_of_decoder_libraries_mean_damaged_data() {
        use io::ErrorKind as Kind;
        let library = |kind| io::Error::new(kind, "corrupt deflate stream");
        let system = io::Error::from_raw_os_error;
        let system_code = Error::from(system(5)).code();
        type Cause<'a> = &'a dyn Fn() -> io::Error;
        let cases: [(Cause<'_>, ErrorCode); 11] = [
            (&|| library(Kind::InvalidInput), ErrorCode::Corrupt),
            (&|| library(Kind::InvalidData), ErrorCode::Corrupt),
            (&|| library(Kind::Other), ErrorCode::Corrupt),
            (&|| Kind::InvalidInput.into(), ErrorCode::Corrupt),
            (&|| library(Kind::UnexpectedEof), ErrorCode::Truncated),
            (&|| library(Kind::Unsupported), ErrorCode::UnsupportedMethod),
            (&|| library(Kind::OutOfMemory), ErrorCode::LimitExceeded),
            (
                &|| Error::new(ErrorCode::WrongPassword, "no").into(),
                ErrorCode::WrongPassword,
            ),
            (
                &|| io::Error::other(io::Error::from(Error::limit("too much"))),
                ErrorCode::LimitExceeded,
            ),
            (&|| system(5), system_code),
            (&|| io::Error::other(system(13)), ErrorCode::Io),
        ];
        for (cause, expected) in cases {
            let mut seen = Vec::new();
            let mut sink = |_: &Entry, data: &mut dyn Read| {
                seen.push(read_all(data).unwrap_err().code());
                Ok(Flow::Continue)
            };
            let entry = Entry::default();
            deliver(&mut sink, &entry, Ok(Box::new(Failing(cause)))).unwrap();
            // A library may also fail right at the beginning.
            deliver(&mut sink, &entry, Err(cause().into())).unwrap();
            assert_eq!(seen, [expected, expected], "{:?}", cause());
        }
    }

    #[test]
    fn metered_data_stops_at_the_limits() {
        let limits = crate::ctx::Limits {
            max_total_bytes: Some(1000),
            ..crate::ctx::Limits::default()
        };
        let ctx = Ctx::builder().limits(limits).build();
        let meter = OutputMeter::new(1);
        let mut data = MeteredReader::new(io::repeat(1).take(1000), &meter, &ctx);
        assert_eq!(read_all(&mut data).unwrap().len(), 1000);
        let mut more = MeteredReader::new(&b"1"[..], &meter, &ctx);
        let e = read_all(&mut more).unwrap_err();
        assert_eq!(e.code(), ErrorCode::LimitExceeded);
    }

    #[test]
    fn failing_reader_keeps_the_original_error() {
        let mut r = FailingReader::new(Error::unsupported_method("magic"));
        let e = Error::from(r.read(&mut [0; 1]).unwrap_err());
        assert_eq!(e.code(), ErrorCode::UnsupportedMethod);
        assert!(r.read(&mut [0; 1]).is_err());
    }

    #[test]
    fn selection_helpers() {
        let s: Selection = [1, 4].into_iter().collect();
        assert!(s.contains(4) && !s.contains(2));
        assert!(!s.is_done_before(4));
        assert!(s.is_done_before(5));
        assert!(!Selection::All.is_done_before(1_000_000));
        assert!(Selection::from_iter([]).is_empty());
    }
}
