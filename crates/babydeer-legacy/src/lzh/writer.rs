//! Creating archives.
//!
//! Files are cut into pieces that are packed by several threads. The results come
//! back in the order of the pieces, so they can be written right away. The archive
//! does not depend on the number of threads, because the pieces do not.
//!
//! Whether packing a file is worth the effort is decided after its first pieces;
//! until then nothing of it is written.

use std::{
    collections::VecDeque,
    io::{self, Read, Seek, SeekFrom, Write},
    sync::Mutex,
};

use babydeer_codecs::{
    crc16::Crc16,
    lzh::{BitString, BitWriter, BlockFormat, Encoder, MIN_LAST_PIECE_LEN, PIECE_LEN},
};
use babydeer_core::{
    ctx::Ctx,
    entry::EntryKind,
    error::{Error, Result},
    format::{ExtraInfo, MethodInfo, WriteCaps},
    output::Output,
    parallel::OrderedPool,
    source::SourceExt,
    writer::{
        ArchiveWriter, CreateOptions, EntryData, InputFailure, NewEntry, ProgressReader,
        WriteSummary, is_incompressible_name,
    },
};

use super::{
    compose::{DataFacts, NamePages, NewHeader},
    reader::PackedMember,
};

pub(super) const CAPS: WriteCaps = WriteCaps {
    methods: &[
        MethodInfo {
            id: "lh7",
            name: "LH7",
            levels: true,
        },
        MethodInfo {
            id: "lh6",
            name: "LH6",
            levels: true,
        },
        MethodInfo {
            id: "lh5",
            name: "LH5",
            levels: true,
        },
        MethodInfo {
            id: "store",
            name: "Store",
            levels: false,
        },
    ],
    symlinks: true,
    edit: true,
    extra: &[ExtraInfo {
        key: "code-page",
        values: "auto|cp949|cp932|utf-8",
        description: "names for programs without Unicode support: auto (by language), \
                      cp949, cp932, utf-8 or another code page",
    }],
    ..WriteCaps::NONE
};

const STORE: [u8; 3] = *b"lh0";
const DIRECTORY: [u8; 3] = *b"lhd";

/// How many pieces of a file are waited for before anything is written.
const HOLD_PIECES: usize = 8;

/// Some programs cannot cope with packed data that is shorter.
const MIN_PACKED_LEN: u64 = 8;

/// Files of this size get 64-bit sizes. That is less than what fits into 32 bits,
/// because packing can make files a little larger.
const LARGE: u64 = 0xf000_0000;

/// A part of a file for the pool, preceded by as much of the data in front of it as
/// copies can refer to.
struct Piece {
    data: Vec<u8>,
    start: usize,
    is_last: bool,
    pack: bool,
}

struct PackedPiece {
    data: Vec<u8>,
    start: usize,
    packed: Option<BitString>,
}

impl PackedPiece {
    fn content(&self) -> &[u8] {
        &self.data[self.start..]
    }
}

pub(super) struct LzhWriter {
    output: Output,
    method: Option<[u8; 3]>,
    window_size: usize,
    store_incompressible: bool,
    pages: NamePages,
    pool: OrderedPool<Piece, PackedPiece>,
    /// Entries that are not complete yet, in the order of the archive.
    pending: VecDeque<Pending>,
    summary: WriteSummary,
}

/// An entry on its way into the archive.
struct Pending {
    path: String,
    header: NewHeader,
    /// How the data is packed, unless it turns out that packing makes no sense.
    method: [u8; 3],
    /// The method cannot be changed.
    is_fixed: bool,
    /// The unpacked size, or the packed one if that is larger. `None` if nobody
    /// knows.
    expected_size: Option<u64>,
    /// Size and checksum, once everything has been read.
    facts: Option<DataFacts>,
    submitted: usize,
    received: usize,
    /// Results that have not been written yet.
    held: Vec<PackedPiece>,
    body: Option<Body>,
    /// Why the data could not be read. The entry is left out then.
    failure: Option<Error>,
}

/// The part of an entry that has been written.
struct Body {
    header_at: u64,
    data_at: u64,
    method: [u8; 3],
    has_large_sizes: bool,
    /// Holds the bits that do not fill a byte yet.
    bits: BitWriter,
}

impl Pending {
    fn is_complete(&self) -> bool {
        let is_read = self.facts.is_some() || self.failure.is_some();
        is_read && self.received == self.submitted
    }

    /// Decide whether the first pieces are worth being packed.
    fn choose_method(&self) -> [u8; 3] {
        if self.is_fixed {
            return self.method;
        }
        let size: u64 = self
            .held
            .iter()
            .map(|piece| piece.content().len() as u64)
            .sum();
        let bits = self
            .held
            .iter()
            .map(|piece| Some(piece.packed.as_ref()?.bit_len()));
        let Some(bits) = bits.sum::<Option<u64>>() else {
            return STORE;
        };
        let packed_size = bits.div_ceil(8);
        // The other pieces may grow a little.
        let reserve = if self.held.len() < HOLD_PIECES {
            0
        } else {
            size / 128
        };
        if packed_size >= MIN_PACKED_LEN && packed_size + reserve < size {
            self.method
        } else {
            STORE
        }
    }

    /// Write the results that have arrived.
    fn write(&mut self, output: &mut Output) -> Result<()> {
        let facts = self.facts.filter(|_| self.is_complete());
        let is_new = self.body.is_none();
        let mut body = match self.body.take() {
            Some(body) => body,
            None => self.begin(facts, output)?,
        };
        for piece in self.held.drain(..) {
            match &piece.packed {
                Some(packed) if body.method != STORE => {
                    body.bits.append(packed);
                    output.write_all(&body.bits.take_bytes())?;
                }
                _ => output.write_all(piece.content())?,
            }
        }
        let Some(facts) = facts else {
            self.body = Some(body);
            return Ok(());
        };
        output.write_all(&Vec::from(body.bits.finish()))?;
        if !is_new {
            let end = output.position();
            let facts = DataFacts {
                method: body.method,
                packed_size: end - body.data_at,
                ..facts
            };
            output.seek(SeekFrom::Start(body.header_at))?;
            output.write_all(&self.header.complete(&facts, body.has_large_sizes))?;
            output.seek(SeekFrom::Start(end))?;
        }
        Ok(())
    }

    /// Write the header. Unless all facts are known, it only keeps the place for
    /// the final one.
    fn begin(&self, facts: Option<DataFacts>, output: &mut Output) -> Result<Body> {
        let method = self.choose_method();
        let sizes = self.held.iter().map(|piece| match &piece.packed {
            Some(packed) if method != STORE => packed.bit_len(),
            _ => piece.content().len() as u64 * 8,
        });
        let packed_size = sizes.sum::<u64>().div_ceil(8);
        let size = facts.map(|facts| facts.size.max(packed_size));
        let has_large_sizes = size.or(self.expected_size).is_none_or(|size| size >= LARGE);
        let facts = DataFacts {
            method,
            packed_size,
            ..facts.unwrap_or_default()
        };
        let header_at = output.position();
        output.write_all(&self.header.complete(&facts, has_large_sizes))?;
        Ok(Body {
            header_at,
            data_at: output.position(),
            method,
            has_large_sizes,
            bits: BitWriter::new(),
        })
    }
}

/// The data of an entry while it is being read.
struct Input<'a> {
    reader: ProgressReader<'a, Box<dyn Read + 'a>>,
    /// Where to stop, because the header has room for sizes up to a limit.
    left: u64,
    crc: Crc16,
    size: u64,
}

/// What happened while reading.
enum Fill {
    Full,
    End,
    Failed(Error),
}

impl<'a> Input<'a> {
    fn new(reader: ProgressReader<'a, Box<dyn Read + 'a>>, size: Option<u64>) -> Self {
        Input {
            reader,
            left: size.unwrap_or(u64::MAX),
            crc: Crc16::default(),
            size: 0,
        }
    }

    /// Read until there are `len` bytes in `data`. A file that grows in the
    /// meantime is read up to the size it had at first.
    fn fill(&mut self, data: &mut Vec<u8>, len: usize) -> Result<Fill> {
        /// Cancelling should not take long.
        const STEP: usize = 256 * 1024;
        while data.len() < len {
            let end = data.len();
            let left = usize::try_from(self.left).unwrap_or(usize::MAX);
            let want = (len - end).min(STEP).min(left);
            if want == 0 {
                return Ok(Fill::End);
            }
            data.resize(end + want, 0);
            let result = self.reader.read(&mut data[end..]);
            data.truncate(end + *result.as_ref().unwrap_or(&0));
            match result {
                Ok(0) => return Ok(Fill::End),
                Ok(n) => {
                    self.crc.update(&data[end..]);
                    self.size += n as u64;
                    self.left -= n as u64;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => {
                    let failure = self.reader.take_failure().ok_or(e)?;
                    return Ok(Fill::Failed(failure));
                }
            }
        }
        Ok(Fill::Full)
    }
}

impl LzhWriter {
    pub fn new(output: Output, options: &CreateOptions, ctx: &Ctx) -> Result<Self> {
        let (method, format) = match options.method.as_deref() {
            None | Some("lh7") => (Some(*b"lh7"), BlockFormat::LH7),
            Some("lh6") => (Some(*b"lh6"), BlockFormat::LH6),
            Some("lh5") => (Some(*b"lh5"), BlockFormat::LH5),
            Some("store") => (None, BlockFormat::LH5),
            Some(other) => {
                let message = format!("LZH has no method {other:?}");
                return Err(Error::invalid_argument(message));
            }
        };
        let level = options.level;
        // Encoders have large tables, so they are used again.
        let encoders = Mutex::new(Vec::new());
        let operation = ctx.clone();
        let pool = OrderedPool::new(ctx.threads(), move |piece: Piece| {
            let mut packed = None;
            if piece.pack {
                operation.check_cancelled()?;
                let spare = encoders.lock().ok().and_then(|mut spare| spare.pop());
                let mut encoder = spare.unwrap_or_else(|| Encoder::new(format, level));
                packed = Some(encoder.encode(&piece.data, piece.start, piece.is_last));
                if let Ok(mut spare) = encoders.lock() {
                    spare.push(encoder);
                }
            }
            Ok(PackedPiece {
                data: piece.data,
                start: piece.start,
                packed,
            })
        });
        Ok(LzhWriter {
            output,
            method: method.filter(|_| level > 0),
            window_size: format.window_size(),
            store_incompressible: options.store_incompressible,
            pages: NamePages::new(options.extra.get("code-page").map(String::as_str))?,
            pool,
            pending: VecDeque::new(),
            summary: WriteSummary::default(),
        })
    }

    /// Read the data of the newest entry and hand it to the pool.
    fn feed(&mut self, input: &mut Input<'_>, pack: bool, ctx: &Ctx) -> Result<()> {
        let window_size = if pack { self.window_size } else { 0 };
        let mut data = Vec::new();
        let mut start = 0;
        loop {
            // The last piece must not be too short, so look ahead a little.
            let is_last = match input.fill(&mut data, start + PIECE_LEN + MIN_LAST_PIECE_LEN)? {
                Fill::Full => false,
                Fill::End => true,
                Fill::Failed(failure) => {
                    self.newest()?.failure = Some(failure);
                    return Ok(());
                }
            };
            if is_last {
                if data.len() > start {
                    self.submit(data, start, true, pack, ctx)?;
                }
                return Ok(());
            }
            let end = start + PIECE_LEN;
            let history = end.saturating_sub(window_size);
            let mut next = Vec::with_capacity(window_size + PIECE_LEN + MIN_LAST_PIECE_LEN);
            next.extend_from_slice(&data[history..]);
            data.truncate(end);
            self.submit(data, start, false, pack, ctx)?;
            data = next;
            start = end - history;
        }
    }

    fn newest(&mut self) -> Result<&mut Pending> {
        let newest = self.pending.back_mut();
        newest.ok_or_else(|| Error::internal("there is no entry to write"))
    }

    fn submit(
        &mut self,
        data: Vec<u8>,
        start: usize,
        is_last: bool,
        pack: bool,
        ctx: &Ctx,
    ) -> Result<()> {
        while self.pool.is_full() {
            ctx.check_cancelled()?;
            if let Some(result) = self.pool.next() {
                self.accept(result?, ctx)?;
            }
        }
        let entry = self.newest()?;
        entry.submitted += 1;
        let is_stored = entry.body.as_ref().is_some_and(|body| body.method == STORE);
        self.pool.submit(Piece {
            data,
            start,
            is_last,
            // Packing would be a waste of time if it is already clear that the
            // result is of no use.
            pack: pack && !is_stored,
        });
        Ok(())
    }

    /// Take a result, which always belongs to the oldest entry that waits for one.
    fn accept(&mut self, piece: PackedPiece, ctx: &Ctx) -> Result<()> {
        let mut entries = self.pending.iter_mut();
        let entry = entries
            .find(|entry| entry.received < entry.submitted)
            .ok_or_else(|| Error::internal("there is data without an entry"))?;
        entry.received += 1;
        entry.held.push(piece);
        self.write_ready(ctx)
    }

    /// Write all complete entries, and the first incomplete one as far as possible.
    fn write_ready(&mut self, ctx: &Ctx) -> Result<()> {
        while let Some(entry) = self.pending.front_mut() {
            let is_complete = entry.is_complete();
            if entry.failure.is_none() && (is_complete || entry.received >= HOLD_PIECES) {
                let result = entry.write(&mut self.output);
                result.map_err(|e| e.with_entry(&*entry.path))?;
            }
            if !is_complete {
                return Ok(());
            }
            if let Some(failure) = &entry.failure {
                if let Some(body) = &entry.body {
                    self.output.truncate(body.header_at)?;
                }
                let failure = InputFailure::new(&*entry.path, failure);
                self.summary.failures.push(failure);
            } else {
                self.summary.entries += 1;
                self.summary.input_bytes += entry.facts.map_or(0, |facts| facts.size);
            }
            ctx.finish_entry(&entry.path, entry.failure.as_ref().map_or(Ok(()), Err));
            self.pending.pop_front();
        }
        Ok(())
    }
}

impl ArchiveWriter for LzhWriter {
    fn add(&mut self, mut entry: NewEntry<'_>, ctx: &Ctx) -> Result<()> {
        ctx.check_cancelled()?;
        if !matches!(entry.data, EntryData::Raw(_)) {
            // Packing the same files again should give the same archive, but reading a
            // file changes the first of these times and copying it the second.
            entry.meta.accessed = None;
            if entry.meta.unix_mode.is_some() {
                entry.meta.created = None;
            }
        }
        let header = NewHeader::new(&entry.path, &entry.meta, &mut self.pages)
            .map_err(|e| e.with_entry(&*entry.path))?;
        for (code, message) in &header.changes {
            ctx.warn(code, *message, Some(&entry.path));
        }
        let mut pending = Pending {
            path: entry.path,
            header,
            method: STORE,
            is_fixed: true,
            expected_size: entry.data.size_hint(),
            facts: None,
            submitted: 0,
            received: 0,
            held: Vec::new(),
            body: None,
            failure: None,
        };
        match (&entry.meta.kind, entry.data) {
            (EntryKind::Directory | EntryKind::Symlink { .. }, _) => {
                pending.method = DIRECTORY;
                pending.facts = Some(DataFacts::default());
                self.pending.push_back(pending);
            }
            (_, EntryData::Raw(raw)) => {
                let member = raw.payload.downcast::<PackedMember>().map_err(|_| {
                    Error::internal("packed data of another format was passed to the LZH writer")
                })?;
                let packed_size = member.data.size();
                let cursor: Box<dyn Read> = Box::new(member.data.cursor());
                let reader = ProgressReader::scaled(cursor, ctx, packed_size, member.size);
                pending.method = member.method;
                pending.expected_size = Some(member.size.max(packed_size));
                self.pending.push_back(pending);
                let mut input = Input::new(reader, Some(packed_size));
                self.feed(&mut input, false, ctx)?;
                let pending = self.newest()?;
                let failure = pending.failure.take();
                let failure = failure.or_else(|| {
                    let message = "the archive became shorter while it was being read";
                    (input.size < packed_size).then(|| Error::truncated(message))
                });
                if let Some(failure) = failure {
                    // The new version of an archive must not lack anything.
                    return Err(failure.with_entry(&*pending.path));
                }
                pending.facts = Some(DataFacts {
                    size: member.size,
                    crc: member.crc,
                    ..DataFacts::default()
                });
            }
            (_, mut data) => {
                let is_packed = self.store_incompressible && is_incompressible_name(&pending.path);
                if let Some(method) = self.method.filter(|_| !is_packed) {
                    pending.method = method;
                    pending.is_fixed = false;
                }
                let is_packing = !pending.is_fixed;
                let expected_size = pending.expected_size;
                self.pending.push_back(pending);
                let mut input = Input::new(ProgressReader::new(data.open()?, ctx), expected_size);
                self.feed(&mut input, is_packing, ctx)?;
                let pending = self.newest()?;
                if pending.failure.is_none() {
                    pending.facts = Some(DataFacts {
                        size: input.size,
                        crc: input.crc.value(),
                        ..DataFacts::default()
                    });
                }
            }
        }
        self.write_ready(ctx)
    }

    fn finish(mut self: Box<Self>, ctx: &Ctx) -> Result<WriteSummary> {
        while let Some(piece) = self.pool.next() {
            ctx.check_cancelled()?;
            self.accept(piece?, ctx)?;
        }
        ctx.check_cancelled()?;
        // Where the size of the next header would be, a zero marks the end.
        self.output.write_all(&[0])?;
        let mut summary = self.summary;
        summary.output_bytes = self.output.len();
        summary.files = self.output.commit()?;
        Ok(summary)
    }
}
