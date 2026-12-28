//! Unpacking LZMA2 on several threads, and from the middle.
//!
//! An LZMA2 stream is a sequence of chunks:
//!
//! ```text
//! 00                                    end of the stream
//! 01 or 02 | size - 1 (2) | data        stored
//! 80 to FF | size - 1 (2) | packed size - 1 (2) | properties (1, only from C0) | data
//! ```
//!
//! Numbers are big-endian. The lower five bits of the first byte continue the size of
//! packed chunks. Nothing from 01 or from E0 to FF on refers to what comes before it.
//! Here the data between two such places is called a *unit*. Programs that pack on
//! several threads produce many of them, others a single one.
//!
//! Because the headers tell all sizes, the units are found without unpacking anything.

use std::{
    collections::VecDeque,
    fmt,
    io::{self, BufReader, Read},
    mem,
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use babydeer_core::{
    Ctx, Error, Result,
    parallel::OrderedPool,
    reader::classify,
    source::{SharedSource, SourceCursor, SourceExt},
};
use lzma_rust2::Lzma2Reader;

/// So much is unpacked between two looks at whether the user has cancelled.
const STEP: usize = 256 << 10;
const BUFFER: usize = 128 << 10;
/// Less is not worth starting threads for.
const MIN_PARALLEL: u64 = if cfg!(test) { 1 } else { 4 << 20 };
/// Less is not worth handing over to a thread.
const MIN_UNIT: u64 = if cfg!(test) { 3000 } else { 1 << 20 };
/// The library does not accept smaller dictionaries.
const MIN_DICTIONARY: u32 = 4096;

type Sequential = Lzma2Reader<BufReader<SourceCursor>>;

/// What may be used for unpacking a stream.
#[derive(Debug, Clone, Copy)]
pub struct Effort {
    /// Threads to start if the stream can be divided.
    pub threads: usize,
    /// For unpacked data that waits for its turn, and for the dictionaries of all
    /// threads but the first.
    pub memory: u64,
}

impl Effort {
    /// Do everything on the thread that reads.
    pub const SINGLE: Effort = Effort {
        threads: 1,
        memory: 0,
    };

    /// A third leaves room for others. Larger units exist only where a single thread has
    /// packed everything.
    fn largest_unit(&self) -> u64 {
        self.memory / 3
    }
}

/// Unpacks a stream.
pub struct Decoder {
    packed: SharedSource,
    dictionary: u32,
    /// The part of the data that is needed.
    wanted: Range<u64>,
    /// So many zeros are returned next in place of data that nobody needs.
    skipped: u64,
    /// Where the next unit begins in the packed and in the unpacked data.
    next: Place,
    state: State,
    /// Nobody can read on behind damaged data.
    error: Option<Error>,
    ctx: Ctx,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Place {
    packed: u64,
    unpacked: u64,
}

enum State {
    Sequential(Box<Sequential>),
    Parallel(Box<Parallel>),
}

struct Unit {
    /// Where it is in the packed data.
    packed: Range<u64>,
    size: u64,
}

/// What a thread has made of a unit. Data in front of a damaged place is still good.
struct Unpacked {
    data: Vec<u8>,
    error: Option<Error>,
}

struct Parallel {
    pool: OrderedPool<Unit, Unpacked>,
    abandoned: Arc<AtomicBool>,
    effort: Effort,
    /// How much memory each unit needs that has not been returned yet.
    in_flight: VecDeque<u64>,
    ready: Unpacked,
    /// Position in it.
    position: usize,
    /// Nothing follows after the units in flight.
    ended: bool,
}

impl Drop for Parallel {
    fn drop(&mut self) {
        self.abandoned.store(true, Ordering::Relaxed);
    }
}

/// Goes from one header of a chunk to the next.
struct Headers<'a> {
    input: BufReader<SourceCursor>,
    /// Where the next chunk begins.
    at: Place,
    ctx: &'a Ctx,
}

impl<'a> Headers<'a> {
    fn new(packed: &SharedSource, at: Place, ctx: &'a Ctx) -> Self {
        // Chunks are usually so large that only one header is in a page, but they can
        // also be as small as a single byte.
        const PAGE: usize = 4096;
        let input = packed.cursor_at(at.packed, u64::MAX);
        Headers {
            input: BufReader::with_capacity(PAGE, input),
            at,
            ctx,
        }
    }

    /// Pass over a chunk. Returns whether it does without everything before it, or
    /// `None` at the end of the stream.
    fn next(&mut self) -> Result<Option<bool>> {
        self.ctx.check_cancelled()?;
        let mut header = [0; 5];
        self.input.read_exact(&mut header[..1])?;
        let control = header[0];
        let len = match control {
            0 => return Ok(None),
            1 | 2 => 3,
            0x80.. => 5,
            _ => return Err(Error::corrupt("the LZMA2 data is damaged")),
        };
        self.input.read_exact(&mut header[1..len])?;
        let [_, a, b, c, d] = header;
        let mut unpacked = u32::from(u16::from_be_bytes([a, b])) + 1;
        let mut behind = unpacked;
        if len == 5 {
            unpacked += u32::from(control & 0x1f) << 16;
            behind = u32::from(control >= 0xc0) + u32::from(u16::from_be_bytes([c, d])) + 1;
        }
        self.input.seek_relative(behind.into())?;
        self.at.packed += len as u64 + u64::from(behind);
        self.at.unpacked += u64::from(unpacked);
        Ok(Some(control == 1 || control >= 0xe0))
    }
}

/// The last place up to `position` in the unpacked data where one can begin.
fn last_start(packed: &SharedSource, position: u64, ctx: &Ctx) -> Result<Place> {
    let mut headers = Headers::new(packed, Place::default(), ctx);
    let mut start = headers.at;
    // Looking at the headers is a thousand times faster than unpacking.
    while headers.at.unpacked <= position {
        let at = headers.at;
        match headers.next()? {
            Some(true) => start = at,
            Some(false) => {}
            None => break,
        }
    }
    Ok(start)
}

/// Find the unit that begins at `start`, and those behind it if it is not worth a thread
/// of its own. `None` if it is larger than `limit`. The end of the stream is an empty
/// unit.
fn unit_at(packed: &SharedSource, start: Place, limit: u64, ctx: &Ctx) -> Result<Option<Unit>> {
    let mut headers = Headers::new(packed, start, ctx);
    let mut end = start;
    loop {
        let at = headers.at;
        let next = headers.next()?;
        if next.is_none_or(|independent| independent) {
            end = at;
            if next.is_none() || end.unpacked - start.unpacked >= MIN_UNIT {
                break;
            }
        }
        if headers.at.unpacked - start.unpacked > limit {
            if end == start {
                return Ok(None);
            }
            break;
        }
    }
    Ok(Some(Unit {
        packed: start.packed..end.packed,
        size: end.unpacked - start.unpacked,
    }))
}

/// Whether there is work for more than one thread.
fn has_several_units(
    packed: &SharedSource,
    start: Place,
    wanted: &Range<u64>,
    effort: &Effort,
    ctx: &Ctx,
) -> bool {
    let left = wanted.end.saturating_sub(start.unpacked);
    left > MIN_PARALLEL
        && unit_at(packed, start, effort.largest_unit(), ctx)
            .is_ok_and(|unit| unit.is_some_and(|unit| unit.size > 0 && unit.size < left))
}

fn sequential(packed: &SharedSource, start: u64, dictionary: u32) -> Box<Sequential> {
    let input = packed.cursor_at(start, packed.size().saturating_sub(start));
    let input = BufReader::with_capacity(BUFFER, input);
    Box::new(Lzma2Reader::new(input, dictionary, None))
}

impl Decoder {
    /// Unpack the stream in `packed`, of which only the part `wanted` is needed. What
    /// is before it may be returned as zeros.
    ///
    /// The caller has checked that the dictionary is not too large.
    pub fn new(
        packed: SharedSource,
        dictionary: u32,
        wanted: Range<u64>,
        effort: Effort,
        ctx: &Ctx,
    ) -> Self {
        let dictionary = dictionary.max(MIN_DICTIONARY);
        // Damage is reported when one gets there.
        let start = match wanted.start {
            0 => Place::default(),
            position => last_start(&packed, position, ctx).unwrap_or_default(),
        };
        let state =
            if effort.threads > 1 && has_several_units(&packed, start, &wanted, &effort, ctx) {
                State::Parallel(Box::new(Parallel::new(&packed, dictionary, effort, ctx)))
            } else {
                State::Sequential(sequential(&packed, start.packed, dictionary))
            };
        Decoder {
            packed,
            dictionary,
            wanted,
            skipped: start.unpacked,
            next: start,
            state,
            error: None,
            ctx: ctx.clone(),
        }
    }
}

impl fmt::Debug for Decoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Decoder")
            .field("dictionary", &self.dictionary)
            .field("wanted", &self.wanted)
            .field("parallel", &matches!(self.state, State::Parallel(_)))
            .finish_non_exhaustive()
    }
}

impl Read for Decoder {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(error) = &self.error {
            return Err(error.clone().into());
        }
        self.read_on(buf).map_err(|error| {
            if error.kind() == io::ErrorKind::Interrupted {
                return error;
            }
            let error = classify(error.into());
            self.error = Some(error.clone());
            error.into()
        })
    }
}

impl Decoder {
    fn read_on(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.skipped > 0 {
            let len = usize::try_from(self.skipped).map_or(buf.len(), |n| n.min(buf.len()));
            buf[..len].fill(0);
            self.skipped -= len as u64;
            return Ok(len);
        }
        loop {
            let parallel = match &mut self.state {
                State::Sequential(reader) => return reader.read(buf),
                State::Parallel(parallel) => parallel,
            };
            let len = parallel.read_ready(buf)?;
            if len > 0 || buf.is_empty() {
                return Ok(len);
            }
            let progress = parallel.advance(
                &self.packed,
                &mut self.next,
                &self.wanted,
                self.dictionary,
                &self.ctx,
            );
            match progress? {
                Progress::Ready => {}
                Progress::Ended => return Ok(0),
                Progress::Alone => {
                    let reader = sequential(&self.packed, self.next.packed, self.dictionary);
                    self.state = State::Sequential(reader);
                }
            }
        }
    }
}

enum Progress {
    /// There is something to read.
    Ready,
    Ended,
    /// What follows is better unpacked by a single thread.
    Alone,
}

impl Parallel {
    fn new(packed: &SharedSource, dictionary: u32, effort: Effort, ctx: &Ctx) -> Self {
        let abandoned = Arc::<AtomicBool>::default();
        let work = {
            let (packed, abandoned, ctx) =
                (Arc::clone(packed), Arc::clone(&abandoned), ctx.clone());
            move |unit: Unit| {
                let mut data = Vec::new();
                let error = unpack(&packed, &unit, dictionary, &mut data, || {
                    if abandoned.load(Ordering::Relaxed) {
                        return Err(Error::cancelled());
                    }
                    ctx.check_cancelled()
                });
                let error = error.err();
                Ok(Unpacked { data, error })
            }
        };
        Parallel {
            pool: OrderedPool::new(effort.threads, work),
            abandoned,
            effort,
            in_flight: VecDeque::new(),
            ready: Unpacked {
                data: Vec::new(),
                error: None,
            },
            position: 0,
            ended: false,
        }
    }

    fn read_ready(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let ready = &self.ready.data[self.position..];
        if ready.is_empty() {
            return self.ready.error.take().map_or(Ok(0), |e| Err(e.into()));
        }
        let len = ready.len().min(buf.len());
        buf[..len].copy_from_slice(&ready[..len]);
        self.position += len;
        Ok(len)
    }

    /// Give the threads something to do and wait for the next unit.
    fn advance(
        &mut self,
        packed: &SharedSource,
        next: &mut Place,
        wanted: &Range<u64>,
        dictionary: u32,
        ctx: &Ctx,
    ) -> Result<Progress> {
        // The memory of the last unit is needed.
        mem::take(&mut self.ready.data);
        self.position = 0;
        let mut alone = false;
        while !self.ended && !alone && self.has_room(next, wanted) {
            match unit_at(packed, *next, self.effort.largest_unit(), ctx) {
                Ok(Some(unit)) if unit.size == 0 => self.ended = true,
                Ok(Some(unit)) => {
                    // Nobody has to wait for the end of a unit that comes last.
                    if self.pool.is_idle() && next.unpacked + unit.size >= wanted.end {
                        return Ok(Progress::Alone);
                    }
                    let window = u64::from(dictionary).min(unit.size);
                    self.in_flight.push_back(unit.size + window);
                    next.packed = unit.packed.end;
                    next.unpacked += unit.size;
                    self.pool.submit(unit);
                }
                Err(e) if e.is_cancelled() => return Err(e),
                // One thread also finds out best what is wrong.
                Ok(None) | Err(_) => alone = true,
            }
        }
        match self.pool.next() {
            Some(unpacked) => {
                self.in_flight.pop_front();
                self.ready = unpacked?;
                Ok(Progress::Ready)
            }
            None if alone => Ok(Progress::Alone),
            None => Ok(Progress::Ended),
        }
    }

    fn has_room(&self, next: &Place, wanted: &Range<u64>) -> bool {
        if self.pool.is_idle() {
            return true;
        }
        let used: u64 = self.in_flight.iter().sum();
        let another = self.in_flight.back().copied().unwrap_or(0);
        // One of them is usually complete and waits to be read.
        self.in_flight.len() <= self.effort.threads
            && used + another <= self.effort.memory
            && next.unpacked < wanted.end
    }
}

fn unpack(
    packed: &SharedSource,
    unit: &Unit,
    dictionary: u32,
    data: &mut Vec<u8>,
    check: impl Fn() -> Result<()>,
) -> Result<()> {
    let input = packed.cursor_at(unit.packed.start, unit.packed.end - unit.packed.start);
    let input = BufReader::with_capacity(BUFFER, input);
    // Nothing refers further back than to the beginning of the unit.
    let window = u32::try_from(unit.size).unwrap_or(u32::MAX);
    let window = dictionary.min(window).max(MIN_DICTIONARY);
    let mut reader = Lzma2Reader::new(input, window, None);
    // Checked against the limit for units.
    let size = unit.size as usize;
    data.reserve_exact(size);
    while data.len() < size {
        check()?;
        let step = STEP.min(size - data.len()) as u64;
        if reader.by_ref().take(step).read_to_end(data)? == 0 {
            return Err(Error::truncated("the LZMA2 data ends too early"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{io::Write, sync::atomic::AtomicUsize};

    use babydeer_core::{CancelToken, ErrorCode, source::Source, testing::Rng};
    use lzma_rust2::{Lzma2Options, Lzma2Writer, LzmaOptions};

    use super::*;

    const UNIT: usize = 90_000;
    /// That of the first preset.
    const DICTIONARY: u32 = 1 << 20;

    const PARALLEL: Effort = Effort {
        threads: 4,
        memory: 1 << 20,
    };
    /// The memory is enough for fewer units than there are threads.
    const MODEST: Effort = Effort {
        threads: 7,
        memory: 600_000,
    };
    const EFFORTS: [Effort; 3] = [Effort::SINGLE, PARALLEL, MODEST];

    /// Units of the given sizes, every third one stored.
    fn pack(data: &[u8], unit: usize) -> SharedSource {
        let mut out = Vec::new();
        for (number, unit) in data.chunks(unit).enumerate() {
            if number % 3 == 2 {
                for (at, chunk) in unit.chunks(1 << 16).enumerate() {
                    out.push(if at == 0 { 1 } else { 2 });
                    out.extend((chunk.len() as u16).wrapping_sub(1).to_be_bytes());
                    out.extend(chunk);
                }
                continue;
            }
            let options = Lzma2Options {
                lzma_options: LzmaOptions::with_preset(1),
                chunk_size: None,
            };
            let mut writer = Lzma2Writer::new(Vec::new(), options);
            writer.write_all(unit).unwrap();
            out.append(&mut writer.finish().unwrap());
            out.pop();
        }
        out.push(0);
        Arc::new(out)
    }

    fn unpack(packed: &SharedSource, wanted: Range<u64>, effort: Effort) -> Result<Vec<u8>> {
        let ctx = Ctx::default();
        let mut out = Vec::new();
        Decoder::new(Arc::clone(packed), DICTIONARY, wanted, effort, &ctx).read_to_end(&mut out)?;
        Ok(out)
    }

    #[test]
    fn units_are_joined_in_order() {
        let mut rng = Rng(1);
        for len in [0, 1, UNIT, UNIT + 1, 7 * UNIT, 20 * UNIT + 5] {
            let data = rng.text(len);
            let packed = pack(&data, UNIT);
            for effort in EFFORTS {
                let all = 0..len as u64;
                assert!(
                    unpack(&packed, all, effort).unwrap() == data,
                    "{len} {effort:?}"
                );
                // One who reads on nevertheless gets everything, too.
                assert!(unpack(&packed, 0..1, effort).unwrap() == data);
            }
            // A single unit that is too large to be kept in memory.
            let packed = pack(&data, usize::MAX);
            assert!(unpack(&packed, 0..len as u64, PARALLEL).unwrap() == data);
        }
    }

    /// Counts how often something is read.
    struct Counting(Vec<u8>, AtomicUsize);

    impl Source for Counting {
        fn size(&self) -> u64 {
            self.0.size()
        }

        fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
            self.1.fetch_add(1, Ordering::Relaxed);
            self.0.read_at(offset, buf)
        }
    }

    #[test]
    fn tiny_chunks_do_not_take_much_longer_than_others() {
        const COUNT: usize = 300_000;
        for control in [1, 2] {
            // Every chunk contains a single byte.
            let mut data = [control, 0, 0, b'x'].repeat(COUNT);
            data[0] = 1;
            data.push(0);
            let counting = Arc::new(Counting(data, AtomicUsize::new(0)));
            let packed: SharedSource = Arc::clone(&counting) as _;
            let end = COUNT as u64;
            for (effort, wanted) in [(PARALLEL, 0..end), (Effort::SINGLE, end - 1..end)] {
                let data = unpack(&packed, wanted, effort).unwrap();
                assert_eq!((data.len(), data.last()), (COUNT, Some(&b'x')));
                let times = counting.1.swap(0, Ordering::Relaxed);
                assert!(times < 3000, "{control} {effort:?}: read {times} times");
            }
        }
    }

    #[test]
    fn unneeded_units_are_passed_over() {
        let data = Rng(2).text(10 * UNIT);
        let mut packed = Vec::new();
        pack(&data, UNIT).cursor().read_to_end(&mut packed).unwrap();
        let source: SharedSource = Arc::new(packed.clone());
        let ctx = Ctx::default();
        let unit = |number| last_start(&source, number * UNIT as u64 + 7, &ctx).unwrap();
        assert_eq!(unit(4).unpacked, 4 * UNIT as u64);
        // Damage in front of it goes unnoticed.
        packed[unit(3).packed as usize + 3000] ^= 0x55;
        let packed: SharedSource = Arc::new(packed);
        let from = 4 * UNIT + 100;
        for effort in EFFORTS {
            let wanted = from as u64..5 * UNIT as u64;
            let found = unpack(&packed, wanted, effort).unwrap();
            assert_eq!(found.len(), data.len());
            assert!(found[from..] == data[from..]);
            let all = unpack(&packed, 0..data.len() as u64, effort);
            assert!(all.map_or(true, |found| found != data));
        }
    }

    /// All data before the first error. That takes the place of what the same call
    /// would have returned, so each asks for only a little.
    fn read_in_steps(
        packed: &SharedSource,
        len: usize,
        effort: Effort,
    ) -> (Vec<u8>, Option<ErrorCode>) {
        let ctx = Ctx::default();
        let all = 0..len as u64;
        let mut decoder = Decoder::new(Arc::clone(packed), DICTIONARY, all, effort, &ctx);
        let mut out: Vec<u8> = Vec::new();
        let mut buf = [0; 1000];
        loop {
            match decoder.read(&mut buf) {
                Ok(0) => return (out, None),
                Ok(len) => out.extend(&buf[..len]),
                Err(e) => {
                    // Nobody can read on behind it.
                    assert!(decoder.read(&mut buf).is_err());
                    return (out, Some(Error::from(e).code()));
                }
            }
        }
    }

    #[test]
    fn damage_has_the_same_effect_on_any_number_of_threads() {
        let mut rng = Rng(5);
        let data = rng.text(40_000);
        let mut good = Vec::new();
        pack(&data, 5000).cursor().read_to_end(&mut good).unwrap();
        for _ in 0..100 {
            let mut bad = good.clone();
            for _ in 0..=rng.below(2) {
                let at = rng.below(bad.len());
                bad[at] = rng.below(256) as u8;
            }
            let bad: SharedSource = Arc::new(bad);
            let [one, others @ ..] = EFFORTS;
            let (one, first) = read_in_steps(&bad, data.len(), one);
            for effort in others {
                let (many, second) = read_in_steps(&bad, data.len(), effort);
                assert_eq!(first.is_some(), second.is_some());
                for code in first.iter().chain(&second) {
                    let expected = [ErrorCode::Corrupt, ErrorCode::Truncated];
                    assert!(expected.contains(code), "{code:?}");
                }
                let len = one.len().min(many.len());
                assert!(one[..len] == many[..len]);
                assert!(first.is_some() || one.len() == many.len());
            }
        }
    }

    #[test]
    fn data_before_damage_is_returned() {
        let data = Rng(3).text(8 * UNIT);
        let mut packed = Vec::new();
        pack(&data, UNIT).cursor().read_to_end(&mut packed).unwrap();
        let source: SharedSource = Arc::new(packed.clone());
        let start = last_start(&source, 4 * UNIT as u64, &Ctx::default()).unwrap();
        packed.truncate(start.packed as usize + 9000);
        let packed: SharedSource = Arc::new(packed);
        for effort in EFFORTS {
            let (out, error) = read_in_steps(&packed, data.len(), effort);
            assert!(out.len() >= 4 * UNIT, "{effort:?}: {}", out.len());
            assert!(out[..] == data[..out.len()]);
            assert_eq!(error, Some(ErrorCode::Truncated), "{effort:?}");
        }
    }

    #[test]
    fn unpacking_can_be_cancelled() {
        let packed = pack(&Rng(4).text(8 * UNIT), UNIT);
        let token = CancelToken::new();
        let ctx = Ctx::builder().cancel(token.clone()).build();
        let mut decoder = Decoder::new(packed, DICTIONARY, 0..8 * UNIT as u64, PARALLEL, &ctx);
        token.cancel();
        let error = decoder.read_to_end(&mut Vec::new()).unwrap_err();
        assert!(Error::from(error).is_cancelled());
    }
}
