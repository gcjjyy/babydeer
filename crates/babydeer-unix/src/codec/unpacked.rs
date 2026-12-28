//! The content of a compressed stream as a [`Source`].

use std::{
    collections::{BTreeSet, VecDeque},
    fmt,
    io::{self, Read},
    ops::Range,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};

use babydeer_core::{
    Ctx, Error, ErrorCode, Result,
    source::{SharedSource, Source, SourceExt},
};

use super::{Codec, Decoding, HasRest, read_ahead::Chunks};

/// Remembers how far a source has been read, as a measure of progress.
pub(super) struct Watched {
    inner: SharedSource,
    position: AtomicU64,
}

impl Watched {
    pub fn new(inner: SharedSource) -> Self {
        Watched {
            inner,
            position: AtomicU64::new(0),
        }
    }

    /// For reading that is no progress.
    pub fn inner(&self) -> &SharedSource {
        &self.inner
    }
}

impl Source for Watched {
    fn size(&self) -> u64 {
        self.inner.size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read_at(offset, buf)?;
        self.position
            .fetch_max(offset + n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

/// How much of what has been read can be read again at once.
const HISTORY: usize = 512 << 10;

/// The content of a compressed stream.
///
/// It can be read at any place, but is made for reading from the beginning to the end:
/// going back by more than a little means starting over. As long as the end has not been
/// reached, the size is unknown and given as [`u64::MAX`].
///
/// In lenient mode something may be missing between two bytes. Whoever reads up to such
/// a gap gets an error once, and may then read on behind it.
pub(crate) struct Unpacked {
    packed: SharedSource,
    /// How many bytes in front of the stream are not compressed. They belong to the content.
    plain_len: u64,
    codec: Codec,
    decoding: Decoding,
    state: Mutex<State>,
    /// Offsets behind which something is missing.
    gaps: Mutex<BTreeSet<u64>>,
}

struct State {
    watched: Arc<Watched>,
    /// Started by the first read.
    chunks: Option<Chunks>,
    /// The latest chunks, the first of which begins at `start`.
    recent: VecDeque<Vec<u8>>,
    start: u64,
    len: usize,
    /// Behind the latest chunk comes the end or, if there is an error, nothing usable.
    is_over: bool,
    /// The file goes on behind the end of the stream.
    has_rest: bool,
    error: Option<Error>,
    /// Size of the content, as soon as somebody has been at its end.
    size: Option<u64>,
}

impl State {
    fn new(packed: &SharedSource) -> Self {
        State {
            watched: Arc::new(Watched::new(Arc::clone(packed))),
            chunks: None,
            recent: VecDeque::new(),
            start: 0,
            len: 0,
            is_over: false,
            has_rest: false,
            error: None,
            size: None,
        }
    }

    fn end(&self) -> u64 {
        self.start + self.len as u64
    }

    /// Copy from the chunks at hand, if one of them contains the offset.
    fn copy(&self, offset: u64, buf: &mut [u8]) -> Option<usize> {
        let mut at = usize::try_from(offset.checked_sub(self.start)?).ok()?;
        for chunk in &self.recent {
            if let Some(data) = chunk.get(at..).filter(|data| !data.is_empty()) {
                let n = data.len().min(buf.len());
                buf[..n].copy_from_slice(&data[..n]);
                return Some(n);
            }
            at -= chunk.len();
        }
        None
    }

    fn push(&mut self, chunk: Vec<u8>) {
        self.len += chunk.len();
        self.recent.push_back(chunk);
        while let Some(first) = self.recent.front()
            && self.len - first.len() >= HISTORY
            && let Some(first) = self.recent.pop_front()
        {
            self.start += first.len() as u64;
            self.len -= first.len();
            if let Some(chunks) = &mut self.chunks {
                chunks.recycle(first);
            }
        }
    }
}

impl fmt::Debug for Unpacked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Unpacked")
            .field("codec", &self.codec)
            .finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Unpacked {
    pub fn new(packed: SharedSource, codec: Codec, decoding: Decoding) -> Self {
        Self::behind(packed, 0, codec, decoding)
    }

    /// The compressed stream begins after `plain_len` bytes, which are part of the content
    /// as they are.
    pub fn behind(packed: SharedSource, plain_len: u64, codec: Codec, decoding: Decoding) -> Self {
        Unpacked {
            state: Mutex::new(State::new(&packed)),
            packed,
            plain_len,
            codec,
            decoding,
            gaps: Mutex::default(),
        }
    }

    pub fn codec(&self) -> Codec {
        self.codec
    }

    /// The same content from the beginning, independent of this one.
    pub fn restarted(&self) -> Self {
        let packed = Arc::clone(&self.packed);
        Self::behind(packed, self.plain_len, self.codec, self.decoding)
    }

    /// Tell how much of the packed data has been used.
    pub fn report(&self, ctx: &Ctx) {
        let position = lock(&self.state).watched.position.load(Ordering::Relaxed);
        ctx.set_input_done(position);
    }

    /// Reading from the result reports how much of the packed data has been used.
    pub fn reporting<'a>(&'a self, content: impl Read + 'a, ctx: &'a Ctx) -> impl Read + 'a {
        Reporting {
            content,
            unpacked: self,
            ctx,
        }
    }

    /// Whether something was left out. Only happens in lenient mode.
    pub fn is_damaged(&self) -> bool {
        !lock(&self.gaps).is_empty()
    }

    /// Whether the file goes on behind the end of the stream, if the end was reached.
    pub fn has_rest(&self) -> bool {
        lock(&self.state).has_rest
    }

    /// Tell about a file that goes on behind the end of the stream, if the end was reached.
    /// There may be more files or content if something is damaged.
    pub fn warn_about_rest(&self, ctx: &Ctx) {
        if self.has_rest() {
            let message = "the file goes on behind the end of the compressed data";
            ctx.warn("trailing_data", message, None);
        }
    }

    /// Whether something is known to be missing in this part of the content or directly in
    /// front of it.
    pub fn has_gap(&self, range: Range<u64>) -> bool {
        lock(&self.gaps).range(range).next().is_some()
    }

    /// Go forward to `to` and find out whether something is missing between there and
    /// `from`. Returns the first such place, and does not go much further.
    pub fn gap_between(&self, from: u64, to: u64) -> Option<u64> {
        let gap = || lock(&self.gaps).range(from..=to).next().copied();
        let mut state = lock(&self.state);
        while gap().is_none() && state.end() <= to && !state.is_over {
            // Whoever reads there will see the error again.
            if self.advance(&mut state, false).is_err() {
                break;
            }
        }
        gap()
    }

    /// Read to the end, which verifies the checksums there, and warn if the file goes on
    /// behind it. Returns whether there was anything but zeros from `offset` on.
    pub fn drain(&self, start: u64, ctx: &Ctx) -> Result<bool> {
        let mut offset = start;
        let mut buf = vec![0; 128 << 10];
        let mut is_empty = true;
        loop {
            ctx.check_cancelled()?;
            match self.read_at(offset, &mut buf) {
                Ok(0) => {
                    self.warn_about_rest(ctx);
                    return Ok(!is_empty);
                }
                Ok(n) => {
                    is_empty &= buf[..n].iter().all(|byte| *byte == 0);
                    offset += n as u64;
                    // No entry has announced this.
                    let limits = &self.decoding.limits;
                    limits.check_output(offset - start, self.packed.size())?;
                    self.report(ctx);
                }
                Err(e) if self.decoding.lenient && is_damage(&e) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }

    fn decoder(&self, watched: &Arc<Watched>) -> Result<Box<dyn Read + Send>> {
        if self.plain_len == 0 {
            return Ok(self.codec.decoder(watched, &self.decoding));
        }
        let source: SharedSource = Arc::clone(watched) as _;
        let len = source.size().saturating_sub(self.plain_len);
        let stream = Arc::new(Watched::new(source.slice(self.plain_len, len)?));
        let decoder = self.codec.decoder(&stream, &self.decoding);
        Ok(Box::new(source.cursor_at(0, self.plain_len).chain(decoder)))
    }

    /// Get the next chunk. If the reader `wants_error`, it is told about a gap;
    /// otherwise reading just goes on behind it.
    fn advance(&self, state: &mut State, wants_error: bool) -> io::Result<()> {
        if state.chunks.is_none() {
            let decoder = self.decoder(&state.watched)?;
            let is_ahead = self.decoding.threads > 1;
            state.chunks = Some(Chunks::new(decoder, is_ahead, self.decoding.lenient));
        }
        let Some(chunks) = &mut state.chunks else {
            return Ok(());
        };
        match chunks.next() {
            None => {
                state.is_over = true;
                state.size = Some(state.end());
                // Close the file.
                state.chunks = None;
            }
            Some(Ok(chunk)) => state.push(chunk),
            Some(Err(e)) if e.get_ref().is_some_and(|e| e.is::<HasRest>()) => {
                state.has_rest = true;
                state.is_over = true;
                state.size = Some(state.end());
                state.chunks = None;
            }
            Some(Err(e)) if self.decoding.lenient && is_damage(&e) => {
                lock(&self.gaps).insert(state.end());
                if wants_error {
                    return Err(e);
                }
            }
            Some(Err(e)) => {
                let error = Error::from(e);
                state.error = Some(error.clone());
                state.is_over = true;
                state.chunks = None;
                return Err(error.into());
            }
        }
        Ok(())
    }
}

struct Reporting<'a, R> {
    content: R,
    unpacked: &'a Unpacked,
    ctx: &'a Ctx,
}

impl<R: Read> Read for Reporting<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let result = self.content.read(buf);
        self.unpacked.report(self.ctx);
        result
    }
}

/// Whether the error is a matter of the data.
pub(crate) fn is_damage(error: &io::Error) -> bool {
    let ours = error.get_ref().and_then(|e| e.downcast_ref::<Error>());
    ours.is_some_and(is_about_data)
}

pub(crate) fn is_about_data(error: &Error) -> bool {
    matches!(
        error.code(),
        ErrorCode::Corrupt | ErrorCode::ChecksumMismatch | ErrorCode::Truncated
    )
}

impl Source for Unpacked {
    fn size(&self) -> u64 {
        lock(&self.state).size.unwrap_or(u64::MAX)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let mut state = lock(&self.state);
        if offset < state.start {
            // The thread that reads ahead ends before another one is started.
            state.chunks = None;
            *state = State {
                size: state.size,
                ..State::new(&self.packed)
            };
        }
        loop {
            if let Some(n) = state.copy(offset, buf) {
                return Ok(n);
            }
            if let Some(error) = &state.error {
                return Err(error.clone().into());
            }
            if state.is_over {
                return Ok(0);
            }
            let wants_error = offset == state.end();
            self.advance(&mut state, wants_error)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use babydeer_core::{Limits, source::SourceExt};

    use super::*;

    fn sample(len: usize) -> Vec<u8> {
        babydeer_core::testing::Rng(3).text(len)
    }

    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut writer = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        writer.write_all(data).unwrap();
        writer.finish().unwrap()
    }

    fn unpacked(packed: Vec<u8>, threads: usize, lenient: bool) -> Arc<Unpacked> {
        let decoding = Decoding {
            limits: Limits::default(),
            threads,
            lenient,
        };
        Arc::new(Unpacked::new(Arc::new(packed), Codec::Gzip, decoding))
    }

    #[test]
    fn content_is_readable_at_any_place() {
        let data = sample(3_000_000);
        for threads in [1, 2] {
            let unpacked = unpacked(gzip(&data), threads, false);
            assert_eq!(unpacked.size(), u64::MAX);
            let source: SharedSource = Arc::clone(&unpacked) as _;
            for at in [0, 2_000_000, 1_900_000, 10, 2_999_990] {
                let found = source.read_vec_at(at, 10).unwrap();
                assert_eq!(found, data[at as usize..][..10], "at {at}");
            }
            assert_eq!(source.read_at(3_000_000, &mut [0; 9]).unwrap(), 0);
            assert_eq!(unpacked.size(), 3_000_000);
        }
    }

    #[test]
    fn a_part_in_front_need_not_be_compressed() {
        let data = sample(700_000);
        let packed = [&data[..300_000], &gzip(&data[300_000..])].concat();
        let decoding = Decoding {
            limits: Limits::default(),
            threads: 2,
            lenient: false,
        };
        let unpacked = Unpacked::behind(Arc::new(packed), 300_000, Codec::Gzip, decoding);
        for unpacked in [unpacked.restarted(), unpacked] {
            let source: SharedSource = Arc::new(unpacked);
            for at in [299_995, 699_990, 0] {
                let found = source.read_vec_at(at, 10).unwrap();
                assert_eq!(found, data[at as usize..][..10], "at {at}");
            }
        }
    }

    #[test]
    fn errors_stay_unless_they_can_be_skipped() {
        let first = sample(1_000_000);
        let mut packed = gzip(&first);
        let last = packed.len() - 1;
        // The size stated at the end of the first member.
        packed[last] ^= 1;
        packed.extend(gzip(b"second member"));
        for threads in [1, 2] {
            let strict: SharedSource = unpacked(packed.clone(), threads, false);
            for _ in 0..2 {
                let error = strict.read_vec_at(999_999, 5).unwrap_err();
                assert_eq!(error.code(), ErrorCode::ChecksumMismatch);
            }
            let lenient = unpacked(packed.clone(), threads, true);
            assert_eq!(lenient.gap_between(0, 900_000), None);
            assert_eq!(lenient.gap_between(100, 1_000_005), Some(1_000_000));
            assert!(lenient.is_damaged());
            let source: SharedSource = lenient;
            let mut cursor = source.cursor();
            let mut found = Vec::new();
            assert!(cursor.read_to_end(&mut found).is_err());
            assert!(found == first);
            found.clear();
            cursor.read_to_end(&mut found).unwrap();
            assert_eq!(found, b"second member");
        }
    }
}
