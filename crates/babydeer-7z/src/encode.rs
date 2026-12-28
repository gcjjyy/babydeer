//! Packing data.
//!
//! LZMA2 and Deflate make it possible to pack one stream on several threads. The data
//! is cut into *pieces*, and every piece is packed by itself, after the compressor
//! has seen a part of what comes before it. Joined together, the results are one
//! ordinary stream:
//!
//! ```text
//! unit                                                          | unit
//! piece         | piece         | piece         | piece         | piece ...
//!        (seen) |                        (seen) |
//! ```
//!
//! Every few pieces one begins without having seen anything. That allows readers to
//! unpack the parts of an LZMA2 stream between those places at the same time. No piece
//! refers to anything before its *unit*, which limits what has to be kept in memory
//! here.
//!
//! How the data is divided depends on its amount and on the level, never on the number
//! of threads.

use std::{
    io::{self, Write},
    mem,
    ops::Range,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

use babydeer_codecs::deflate::Compressors;
use babydeer_core::{Ctx, Error, Result, writer::CreateOptions};
use bzip2::write::BzEncoder;
use lzma_rust2::{EncodeMode, Lzma2Options, Lzma2Writer, LzmaOptions, LzmaWriter, MfType};
use ppmd_rust::Ppmd7Encoder;

use crate::{header::NewCoder, methods, sample};

const KIB: usize = 1 << 10;
const MIB: usize = 1 << 20;

/// All threads together do not use much more memory than this for packing.
const MEMORY: u64 = if cfg!(target_pointer_width = "64") {
    3 << 30
} else {
    1 << 30
};

/// So much is packed between two looks at whether the user has cancelled.
const STEP: usize = 128 * KIB;

/// Pieces of data that is stored as it is.
const COPY_UNIT: usize = 4 * MIB;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Lzma2,
    Lzma,
    Ppmd,
    Bzip2,
    Deflate,
    Copy,
}

impl Method {
    fn from_id(id: &str) -> Result<Self> {
        Ok(match id {
            "lzma2" => Method::Lzma2,
            "lzma" => Method::Lzma,
            "ppmd" => Method::Ppmd,
            "bzip2" => Method::Bzip2,
            "deflate" => Method::Deflate,
            "store" => Method::Copy,
            _ => {
                return Err(Error::invalid_argument(format!(
                    "7z archives cannot be written with the method {id:?}"
                )));
            }
        })
    }

    /// Whether data can be packed in pieces.
    fn has_pieces(self) -> bool {
        matches!(self, Method::Lzma2 | Method::Deflate | Method::Copy)
    }
}

/// How to pack an archive.
#[derive(Debug, Clone)]
pub struct Plan {
    pub method: Method,
    level: u8,
    /// Size of the dictionary, or the memory of the model for PPMd.
    dictionary: u32,
    /// Files are joined to blocks up to this size. Zero keeps them apart.
    pub block: u64,
    /// How much of a block is handled at once.
    pub unit: usize,
    piece: usize,
    /// What the compressor sees before it begins with a piece.
    seen: usize,
    /// So many pieces in a row are linked by that.
    linked: usize,
    /// Whether to look for data that is not worth the effort.
    pub skip_incompressible: bool,
    deflate: Arc<Compressors>,
}

impl Plan {
    pub fn new(options: &CreateOptions) -> Result<Self> {
        let method = match &options.method {
            _ if options.level == 0 => Method::Copy,
            Some(id) => Method::from_id(id)?,
            None => Method::Lzma2,
        };
        let level = options.level;
        let dictionary = match (method, level) {
            (Method::Ppmd, 0..=2) => 2 * MIB,
            (Method::Ppmd, 3..=4) => 8 * MIB,
            (Method::Ppmd, 5..=6) => 16 * MIB,
            (Method::Ppmd, 7..=8) => 64 * MIB,
            (Method::Ppmd, _) => 192 * MIB,
            (_, 0..=1) => 256 * KIB,
            (_, 2) => MIB,
            (_, 3) => 4 * MIB,
            (_, 4) => 8 * MIB,
            (_, 5..=6) => 16 * MIB,
            (_, 7) => 32 * MIB,
            (_, _) => 64 * MIB,
        };
        let unit = match (method, level) {
            (Method::Bzip2 | Method::Deflate, _) => 16 * MIB,
            (Method::Ppmd, 0..=6) => 32 * MIB,
            (Method::Copy, _) => COPY_UNIT,
            (_, 0..=2) => 32 * MIB,
            (_, 3..=6) => 64 * MIB,
            (_, _) => 128 * MIB,
        };
        let mut plan = Plan {
            method,
            level,
            dictionary: dictionary as u32,
            block: unit as u64,
            unit,
            piece: unit,
            seen: 0,
            linked: usize::MAX,
            skip_incompressible: options.store_incompressible,
            deflate: Arc::new(Compressors::new(level)),
        };
        if let Some(size) = options.extra.get("dictionary") {
            plan.set_dictionary(size)?;
        }
        match method {
            Method::Lzma2 => {
                let dictionary = plan.dictionary as usize;
                plan.piece = dictionary.max(4 * MIB);
                // More hardly makes a difference, but costs time, above all at the levels
                // that search thoroughly.
                let share = if level <= 4 { 4 } else { 8 };
                plan.seen = (dictionary / share).max(256 * KIB);
                // Each time nothing was seen before costs about 20 KiB. Unpacking on
                // four threads is worth that much.
                plan.linked = if dictionary <= 4 * MIB { 4 } else { 2 };
            }
            Method::Deflate => {
                plan.piece = MIB;
                plan.seen = 32 * KIB;
            }
            _ => {}
        }
        match options
            .extra
            .get("solid")
            .map(|text| text.to_ascii_lowercase())
        {
            Some(text) => {
                plan.block = match &*text {
                    "off" | "no" => 0,
                    "all" | "on" | "yes" => u64::MAX,
                    size => parse_size(size).ok_or_else(|| {
                        Error::invalid_argument(format!(
                            "{text:?} is no size of a block; use \"off\", \"all\" or a size \
                             like \"64m\""
                        ))
                    })?,
                };
            }
            None if options.solid == Some(false) => plan.block = 0,
            None => {}
        }
        if method == Method::Copy {
            // Files that are not joined can be read without looking for them.
            plan.block = 0;
        }
        Ok(plan)
    }

    /// Dimensions that let tests do with little data.
    #[cfg(test)]
    pub fn shrink(&mut self, unit: usize, piece: usize, seen: usize) {
        self.block = self.block.min(unit as u64);
        self.unit = unit;
        self.piece = piece.min(self.piece);
        self.seen = seen.min(self.seen);
        self.linked = self.linked.min(2);
    }

    fn set_dictionary(&mut self, text: &str) -> Result<()> {
        let refuse = |message: String| Err(Error::invalid_argument(message));
        if !matches!(self.method, Method::Lzma | Method::Lzma2 | Method::Ppmd) {
            return refuse("this method has no dictionary".to_owned());
        }
        let size = parse_size(text).filter(|size| (64 << 10..=1 << 30).contains(size));
        let Some(size) = size else {
            return refuse(format!(
                "{text:?} is no size of a dictionary; it can be from 64k to 1g"
            ));
        };
        self.dictionary = size as u32;
        if self.method != Method::Ppmd && self.unit / 2 < size as usize {
            self.unit = 2 * size as usize;
            self.block = self.unit as u64;
        }
        Ok(())
    }

    /// How much of small files is collected before they are packed. A file that is
    /// larger is packed while it is being read.
    pub fn collected(&self) -> usize {
        match usize::try_from(self.block) {
            Ok(block @ 1..) => block.min(self.unit),
            _ => self.unit,
        }
    }

    /// The same plan for data that is stored as it is.
    pub fn copying(&self) -> Self {
        Plan {
            method: Method::Copy,
            unit: COPY_UNIT,
            piece: COPY_UNIT,
            seen: 0,
            ..self.clone()
        }
    }

    /// Whether filters for executables make sense.
    pub fn uses_filters(&self) -> bool {
        matches!(self.method, Method::Lzma | Method::Lzma2)
    }

    /// Number of threads that can work without needing too much memory.
    pub fn workers(&self, threads: usize) -> usize {
        let compressor = match self.method {
            Method::Lzma | Method::Lzma2 => {
                u64::from(self.lzma(self.piece + self.seen).get_memory_usage()) << 10
            }
            Method::Ppmd => u64::from(self.dictionary),
            _ => 8 << 20,
        };
        // Twice as many pieces as threads wait to be packed or written.
        let each = compressor + 3 * self.piece as u64;
        let possible = usize::try_from(MEMORY / each).unwrap_or(usize::MAX);
        threads.clamp(1, possible.max(1))
    }

    /// The settings for packing up to `len` bytes.
    fn lzma(&self, len: usize) -> LzmaOptions {
        let (mode, finder, nice, depth) = match self.level {
            0..=1 => (EncodeMode::Fast, MfType::Hc4, 128, 4),
            2 => (EncodeMode::Fast, MfType::Hc4, 64, 8),
            3 => (EncodeMode::Fast, MfType::Hc4, 32, 16),
            4 => (EncodeMode::Fast, MfType::Hc4, 128, 32),
            5..=6 => (EncodeMode::Normal, MfType::Bt4, 32, 0),
            7..=8 => (EncodeMode::Normal, MfType::Bt4, 48, 0),
            _ => (EncodeMode::Normal, MfType::Bt4, 96, 0),
        };
        // More than there is to look back at only costs memory.
        let useful = u32::try_from(len).unwrap_or(u32::MAX).max(64 << 10);
        let dictionary = self.dictionary.min(useful);
        LzmaOptions::new(dictionary, 3, 0, 2, mode, nice, finder, depth)
    }

    fn ppmd_order(&self) -> u32 {
        match self.level {
            0..=2 => 4,
            3..=4 => 5,
            5..=6 => 6,
            7..=8 => 16,
            _ => 32,
        }
    }

    /// Method number and properties for a block of `size` bytes.
    pub fn coder(&self, size: u64) -> NewCoder {
        let dictionary = u64::from(self.dictionary).min(size.max(64 << 10));
        match self.method {
            Method::Lzma2 => {
                let fits = |&code: &u8| {
                    methods::lzma2_dictionary(code).is_some_and(|d| u64::from(d) >= dictionary)
                };
                (methods::LZMA2, vec![(0..40).find(fits).unwrap_or(40)])
            }
            Method::Lzma => {
                let mut properties = vec![self.lzma(0).get_props()];
                properties.extend((dictionary as u32).to_le_bytes());
                (methods::LZMA, properties)
            }
            Method::Ppmd => {
                let mut properties = vec![self.ppmd_order() as u8];
                properties.extend(self.dictionary.to_le_bytes());
                (methods::PPMD, properties)
            }
            Method::Bzip2 => (methods::BZIP2, Vec::new()),
            Method::Deflate => (methods::DEFLATE, Vec::new()),
            Method::Copy => (methods::COPY, Vec::new()),
        }
    }

    /// How to pack a unit of `len` bytes. `None` if that has to go on where the unit
    /// before it ended, which one [`Stream`] does.
    pub fn divide(&self, len: usize, whole: bool) -> Option<Vec<Task>> {
        if !self.method.has_pieces() {
            return whole.then(|| vec![Task::Whole]);
        }
        // Pieces of the same length keep all threads busy until the end.
        let count = len.div_ceil(self.piece).max(1);
        let edge = |number: usize| (len as u64 * number as u64 / count as u64) as usize;
        let piece = |number: usize| {
            let range = edge(number)..edge(number + 1);
            let seen = match number % self.linked {
                0 => 0,
                _ => self.seen.min(range.start),
            };
            Task::Piece { range, seen }
        };
        Some((0..count).map(piece).collect())
    }
}

/// `64m` → 67108864
fn parse_size(text: &str) -> Option<u64> {
    let text = text.trim().to_ascii_lowercase();
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let shift = match text[digits.len()..]
        .trim_end_matches('b')
        .trim_end_matches('i')
    {
        "" => 0,
        "k" => 10,
        "m" => 20,
        "g" => 30,
        "t" => 40,
        _ => return None,
    };
    let number: u64 = digits.trim_end().parse().ok()?;
    number.checked_mul(1 << shift).filter(|&size| size > 0)
}

/// What a thread does with a unit.
#[derive(Debug)]
pub enum Task {
    /// Pack all of it as a stream of its own.
    Whole,
    Piece {
        range: Range<usize>,
        /// So much before it is looked at first.
        seen: usize,
    },
}

/// Accompanies a job: whether to go on with it, and how far it has got.
#[derive(Clone)]
pub struct Watch {
    pub ctx: Ctx,
    /// Set when nobody waits for the result any more.
    pub abandoned: Arc<AtomicBool>,
}

impl Watch {
    fn check(&self) -> Result<()> {
        if self.abandoned.load(Ordering::Relaxed) {
            return Err(Error::cancelled());
        }
        self.ctx.check_cancelled()
    }

    fn advance(&self, len: usize) {
        self.ctx.advance(len as u64);
    }
}

/// Pack a part of a unit. `last` is set for the end of the stream.
pub fn pack(plan: &Plan, unit: &[u8], task: &Task, last: bool, watch: &Watch) -> Result<Vec<u8>> {
    let (range, seen) = match task {
        Task::Whole => {
            let mut stream = Stream::new(plan, unit.len(), Vec::new())?;
            stream.write(unit, watch)?;
            return stream.finish();
        }
        Task::Piece { range, seen } => (range.clone(), *seen),
    };
    let before = &unit[range.start - seen..range.start];
    let data = &unit[range.clone()];
    let mut out = Vec::with_capacity(data.len() / 2);
    match plan.method {
        Method::Lzma2 => {
            if plan.skip_incompressible && sample::is_incompressible(data) {
                watch.advance(data.len());
                store_lzma2(data, seen == 0, &mut out);
            } else {
                let mut options = plan.lzma(seen + data.len());
                options.preset_dict = (seen > 0).then(|| before.to_vec());
                let options = Lzma2Options {
                    lzma_options: options,
                    chunk_size: None,
                };
                let mut writer = Lzma2Writer::new(&mut out, options);
                write_in_steps(&mut writer, data, watch)?;
                writer.finish()?;
                // The mark for the end of the stream.
                out.pop();
            }
            if last {
                out.push(0);
            }
        }
        Method::Deflate => {
            watch.check()?;
            out = plan.deflate.piece(before, data, last)?;
            watch.advance(data.len());
        }
        _ => {
            watch.check()?;
            out.extend_from_slice(data);
            watch.advance(data.len());
        }
    }
    Ok(out)
}

/// LZMA2 can also contain data as it is, up to 64 KiB at a time.
fn store_lzma2(data: &[u8], independent: bool, out: &mut Vec<u8>) {
    let mut control = if independent { 1 } else { 2 };
    for chunk in data.chunks(64 << 10) {
        out.push(control);
        out.extend((chunk.len() as u16).wrapping_sub(1).to_be_bytes());
        out.extend_from_slice(chunk);
        control = 2;
    }
}

fn write_in_steps(writer: &mut impl Write, data: &[u8], watch: &Watch) -> Result<()> {
    for step in data.chunks(STEP) {
        watch.check()?;
        writer.write_all(step)?;
        watch.advance(step.len());
    }
    Ok(())
}

/// A compressor that takes data bit by bit, for methods that do not allow pieces.
pub struct Stream<W: Write>(Kind<W>);

enum Kind<W: Write> {
    Lzma(Box<LzmaWriter<W>>),
    Ppmd(Box<Ppmd7Encoder<W>>),
    Bzip2(BzEncoder<W>),
}

impl<W: Write> Stream<W> {
    /// `len` is the amount of data if it is known, otherwise something large.
    pub fn new(plan: &Plan, len: usize, output: W) -> Result<Self> {
        Ok(Stream(match plan.method {
            Method::Lzma => Kind::Lzma(Box::new(LzmaWriter::new_no_header(
                output,
                &plan.lzma(len),
                false,
            )?)),
            Method::Ppmd => {
                let encoder = Ppmd7Encoder::new(output, plan.ppmd_order(), plan.dictionary);
                Kind::Ppmd(Box::new(encoder.map_err(|e| {
                    Error::internal(format!("PPMd cannot be used: {e}"))
                })?))
            }
            Method::Bzip2 => {
                let level = bzip2::Compression::new(u32::from(plan.level.clamp(1, 9)));
                Kind::Bzip2(BzEncoder::new(output, level))
            }
            _ => return Err(Error::internal("the method is packed in pieces")),
        }))
    }

    pub fn write(&mut self, data: &[u8], watch: &Watch) -> Result<()> {
        match &mut self.0 {
            Kind::Lzma(writer) => write_in_steps(writer, data, watch),
            Kind::Ppmd(writer) => write_in_steps(writer, data, watch),
            Kind::Bzip2(writer) => write_in_steps(writer, data, watch),
        }
    }

    pub fn finish(self) -> Result<W> {
        let output: io::Result<W> = match self.0 {
            Kind::Lzma(writer) => writer.finish(),
            // The size is known to every reader.
            Kind::Ppmd(writer) => writer.finish(false),
            Kind::Bzip2(writer) => writer.finish(),
        };
        Ok(output?)
    }
}

/// Takes packed data from a [`Stream`] while that is still being written to.
#[derive(Clone, Default)]
pub struct SharedBuffer(Arc<Mutex<Vec<u8>>>);

impl SharedBuffer {
    fn lock(&self) -> MutexGuard<'_, Vec<u8>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Everything since the last call.
    pub fn take(&self) -> Vec<u8> {
        mem::take(&mut self.lock())
    }
}

impl Write for SharedBuffer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.lock().extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use babydeer_core::ErrorCode;

    use super::*;

    fn plan(method: &str, level: u8, extra: &[(&str, &str)]) -> Result<Plan> {
        Plan::new(&CreateOptions {
            method: Some(method.into()),
            level,
            extra: extra
                .iter()
                .map(|(key, value)| ((*key).into(), (*value).into()))
                .collect(),
            ..CreateOptions::default()
        })
    }

    #[test]
    fn sizes_are_understood() {
        for (text, size) in [
            ("1", Some(1)),
            ("64k", Some(65_536)),
            ("64 KiB", Some(65_536)),
            ("16M", Some(16 << 20)),
            ("2gb", Some(2 << 30)),
            ("0", None),
            ("", None),
            ("m", None),
            ("12x", None),
            ("-1", None),
            ("99999999999t", None),
        ] {
            assert_eq!(parse_size(text), size, "{text:?}");
        }
    }

    #[test]
    fn options_are_checked() {
        let code = |method, extra| plan(method, 5, extra).unwrap_err().code();
        for (method, extra) in [
            ("zip", &[][..]),
            ("lzma2", &[("dictionary", "1k")]),
            ("lzma2", &[("dictionary", "2g")]),
            ("deflate", &[("dictionary", "1m")]),
            ("lzma2", &[("solid", "maybe")]),
        ] {
            assert_eq!(code(method, extra), ErrorCode::InvalidArgument, "{extra:?}");
        }
        assert_eq!(plan("lzma2", 5, &[("solid", "off")]).unwrap().block, 0);
        assert_eq!(
            plan("lzma2", 5, &[("solid", "ALL")]).unwrap().block,
            u64::MAX
        );
        let small = plan("lzma2", 5, &[("solid", "1m")]).unwrap();
        assert_eq!((small.block, small.collected()), (1 << 20, 1 << 20));
        assert_eq!(plan("ppmd", 0, &[]).unwrap().method, Method::Copy);
    }

    #[test]
    fn memory_is_limited_by_using_fewer_threads() {
        for method in ["lzma2", "lzma", "ppmd", "bzip2", "deflate", "store"] {
            for level in 0..=9 {
                let plan = plan(method, level, &[]).unwrap();
                assert_eq!(plan.workers(1), 1);
                // LZMA cannot divide its large blocks at the highest levels.
                assert!(plan.workers(4) >= 2, "{method} {level}");
            }
        }
        let huge = plan("lzma2", 9, &[("dictionary", "1g")]).unwrap();
        assert_eq!(huge.workers(64), 1);
        assert_eq!(plan("lzma2", 1, &[]).unwrap().workers(64), 64);
    }

    #[test]
    fn small_blocks_ask_for_small_dictionaries() {
        let plan = plan("lzma2", 9, &[]).unwrap();
        assert_eq!(plan.coder(1000).1, [8]);
        assert_eq!(plan.coder(100_000).1, [10]);
        assert_eq!(plan.coder(1 << 40).1, [28]);
        assert_eq!(methods::lzma2_dictionary(28), Some(64 << 20));
    }
}
