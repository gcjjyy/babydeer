//! The table of contents of a ZPAQ archive.
//!
//! A *streaming* archive is a sequence of blocks whose segments are files. A
//! segment without a name continues the file before it. There is no index, the
//! blocks have to be walked through one by one.
//!
//! A *journaling* archive is a log of updates. Every file is cut into fragments
//! where its content suggests it, and a fragment that is already there is not
//! stored again. An update consists of blocks with one segment each, named
//! `jDC`, date (14 digits), type, number (10 digits), and commented
//! `<unpacked size> jDC\x01`:
//!
//! | Type | Number                 | Content                                        |
//! |------|------------------------|------------------------------------------------|
//! | c    | first new fragment     | `size(8)` of all following d blocks, negative while the update is being written |
//! | d    | first fragment in it   | fragments, then `size(4)` of each, `first(4)` or 0, `count(4)` |
//! | h    | like the d block       | `packed size(4)` of a d block, then `SHA-1(20) size(4)` for each fragment |
//! | i    | counts up              | files, see below                               |
//!
//! There is one h block for each d block, in the same order. Fragments are
//! numbered from 1 through all updates. A file in an i block is
//! `date(8) name 00`, and unless the date is 0, which means that the file was
//! deleted, `n(4) attributes(n) m(4) fragment(4)...`. The date is the decimal
//! number YYYYMMDDHHMMSS in UTC. Attributes are `u` and the Unix mode, or `w` and
//! the Windows attributes. The names of folders end in a slash. All numbers are
//! little-endian.
//!
//! See the specification, <https://mattmahoney.net/dc/zpaq206.pdf>, and zpaq.cpp
//! (public domain, <https://mattmahoney.net/zpaq/>).

use std::{collections::BTreeMap, ops::Range};

use babydeer_core::{
    Ctx, Entry, EntryKind, Error, Metadata, Result, charset::NameDecoder, format::OpenOptions,
    source::SharedSource, time::Timestamp,
};
use jiff::{civil::DateTime, tz::TimeZone};

use super::{
    block::{BlockReader, Segment, expect_block, search_block},
    coder::Input,
};

/// Ends the comment of every segment of a journaling archive.
pub const JOURNAL: &[u8] = b" jDC\x01";

/// A part of a file that is compressed together with others.
#[derive(Debug, Clone, Copy)]
pub struct Fragment {
    /// All zero if unknown.
    pub sha1: [u8; 20],
    pub size: u32,
    /// Position in the unpacked block.
    pub offset: u32,
}

/// Fragments with consecutive numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Run {
    pub first: u32,
    pub count: u32,
}

/// A block with the data of files.
#[derive(Debug, Clone)]
pub struct DataBlock {
    pub start: u64,
    pub packed: u64,
    /// Numbers of the fragments in it.
    pub first: u32,
    pub count: u32,
    /// Where they are in [`Index::fragments`].
    table: usize,
    /// Unpacked size of all fragments, if known.
    pub size: Option<u32>,
}

impl DataBlock {
    pub fn end(&self) -> u64 {
        u64::from(self.first) + u64::from(self.count)
    }

    /// All its fragments.
    pub fn all(&self) -> Run {
        Run {
            first: self.first,
            count: self.count,
        }
    }
}

/// What the archive contains.
#[derive(Debug, Default)]
pub struct Index {
    pub entries: Vec<Entry>,
    /// The content of each entry as a range of `runs`.
    pub contents: Vec<Range<usize>>,
    pub runs: Vec<Run>,
    /// Ordered by fragment number.
    pub blocks: Vec<DataBlock>,
    pub fragments: Vec<Fragment>,
    pub journaling: bool,
    /// Number of updates.
    pub versions: usize,
    /// Number of the first fragment. If it is not 1, earlier parts are missing.
    pub first_fragment: u32,
    /// The data is in another file; this one was written with `-index`.
    pub without_data: bool,
    /// Several entries need the same block.
    pub shared_blocks: bool,
    pub damaged: bool,
    /// Code page of the names that are not Unicode.
    pub name_encoding: Option<String>,
    /// Date of the last update as a decimal number.
    pub last_update: u64,
}

impl Index {
    /// The block containing a fragment.
    pub fn block_of(&self, fragment: u32) -> Option<usize> {
        let index = self
            .blocks
            .partition_point(|b| b.first <= fragment)
            .checked_sub(1)?;
        (u64::from(fragment) < self.blocks[index].end()).then_some(index)
    }

    /// All fragments of a block.
    pub fn fragments_of(&self, block: &DataBlock) -> &[Fragment] {
        &self.fragments[self.positions(block, block.all())]
    }

    /// Where fragments of a block are in [`Index::fragments`].
    pub fn positions(&self, block: &DataBlock, piece: Run) -> Range<usize> {
        let first = block.table + (piece.first - block.first) as usize;
        first..first + piece.count as usize
    }

    /// The blocks an entry needs in the order it needs them, with the fragments
    /// to take from each. `None` stands for fragments the archive does not have.
    pub fn pieces(&self, entry: usize) -> impl Iterator<Item = (Option<usize>, Run)> + '_ {
        let runs = self.contents.get(entry).cloned().unwrap_or_default();
        self.runs[runs].iter().flat_map(move |&run| {
            let mut left = run;
            std::iter::from_fn(move || {
                if left.count == 0 {
                    return None;
                }
                let block = self.block_of(left.first);
                let count = match block {
                    Some(b) => (self.blocks[b].end() - u64::from(left.first)) as u32,
                    None => 1,
                }
                .min(left.count);
                let piece = Run {
                    first: left.first,
                    count,
                };
                left.first = left.first.wrapping_add(count);
                left.count -= count;
                Some((block, piece))
            })
        })
    }

    /// Like [`Index::pieces`] without those that are known to be empty, which nobody can
    /// know in a streaming archive.
    pub fn filled_pieces(&self, entry: usize) -> impl Iterator<Item = (Option<usize>, Run)> + '_ {
        self.pieces(entry).filter(|&(block, piece)| {
            !self.journaling || block.is_none_or(|b| !self.span(&self.blocks[b], piece).is_empty())
        })
    }

    /// Position and length of consecutive fragments in their unpacked block.
    pub fn span(&self, block: &DataBlock, piece: Run) -> Range<usize> {
        let table = self.fragments_of(block);
        let first = (piece.first - block.first) as usize;
        let last = first + piece.count as usize - 1;
        table[first].offset as usize..table[last].offset as usize + table[last].size as usize
    }
}

/// The latest state of a file.
#[derive(Debug, Default)]
struct File {
    modified: Option<Timestamp>,
    /// As stored: the type in the low byte.
    attributes: u64,
    runs: Vec<Run>,
    /// Only for streaming archives: sizes of the segments.
    size: Option<u64>,
    packed: u64,
    method: Option<String>,
}

/// The name of a journaling segment.
struct JournalName {
    date: u64,
    kind: u8,
    number: u32,
}

impl JournalName {
    fn parse(name: &[u8]) -> Option<Self> {
        let digits = |range: Range<usize>| {
            let text = name.get(range)?;
            let plain = text.iter().all(u8::is_ascii_digit);
            plain.then(|| std::str::from_utf8(text).ok()?.parse::<u64>().ok())?
        };
        if name.len() != 28 || !name.starts_with(b"jDC") {
            return None;
        }
        Some(JournalName {
            date: digits(3..17)?,
            kind: name[17],
            number: digits(18..28)?.try_into().ok()?,
        })
    }
}

/// The number of the first new fragment in the update starting at `position`.
pub fn update_number(source: &SharedSource, position: u64) -> Option<u32> {
    let mut input = Input::new(source.clone(), position, 1024);
    if !expect_block(&mut input).ok()? {
        return None;
    }
    let mut reader = BlockReader::new(input, &Ctx::default()).ok()?;
    let name = JournalName::parse(&reader.next_segment().ok()??.name)?;
    (name.kind == b'c').then_some(name.number)
}

/// Convert YYYYMMDDHHMMSS.
pub fn from_decimal(date: u64) -> Option<Timestamp> {
    let part = |divisor: u64, modulus: u64| (date / divisor % modulus) as i8;
    let datetime = DateTime::new(
        i16::try_from(date / 10_000_000_000).ok()?,
        part(100_000_000, 100),
        part(1_000_000, 100),
        part(10_000, 100),
        part(100, 100),
        part(1, 100),
        0,
    );
    TimeZone::UTC.to_timestamp(datetime.ok()?).ok()
}

/// The inverse of [`from_decimal`], limited to the years the format allows.
pub fn to_decimal(time: Timestamp) -> u64 {
    let t = TimeZone::UTC.to_datetime(time);
    if t.year() < 1900 {
        return 19000101000000;
    }
    if t.year() > 2999 {
        return 29991231235959;
    }
    [t.month(), t.day(), t.hour(), t.minute(), t.second()]
        .iter()
        .fold(t.year() as u64, |sum, &part| sum * 100 + part as u64)
}

/// Splits numbers and text off a table.
struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn bytes(&mut self, len: usize) -> Result<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(len).ok_or_else(short_table)?;
        self.0 = tail;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let (head, tail) = self.0.split_first_chunk().ok_or_else(short_table)?;
        self.0 = tail;
        Ok(*head)
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn text(&mut self) -> Result<&'a [u8]> {
        let len = self.0.iter().position(|&b| b == 0);
        let text = self.bytes(len.ok_or_else(short_table)?)?;
        self.bytes(1)?;
        Ok(text)
    }
}

fn short_table() -> Error {
    Error::corrupt("the index ends in the middle of an entry")
}

/// Reads the table of contents. An archive may continue in further files; the
/// caller extends `source` and calls [`Walker::walk`] again.
pub struct Walker<'a> {
    pub source: SharedSource,
    options: &'a OpenOptions,
    ctx: &'a Ctx,
    /// Name for files that have none.
    default_name: String,
    /// Up to where everything has been read.
    pub position: u64,
    index: Index,
    files: BTreeMap<Vec<u8>, File>,
    /// Where the d block belonging to the next h block starts, and where the d
    /// blocks of this update end.
    data: Range<u64>,
    /// D blocks found on the way when recovering a damaged archive: position and
    /// packed size by the number of their first fragment.
    seen: BTreeMap<u32, (u64, u64)>,
    /// The file that continues in a segment without a name.
    current: Option<Vec<u8>>,
    /// Number of the next fragment of a streaming archive.
    segments: u32,
    found: bool,
    index_bytes: u64,
}

impl std::fmt::Debug for Walker<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Walker")
            .field("position", &self.position)
            .finish_non_exhaustive()
    }
}

/// Where to go on after a block.
enum Next {
    Here,
    At(u64),
    /// What follows does not count.
    Stop,
}

impl<'a> Walker<'a> {
    pub fn new(
        source: SharedSource,
        archive_name: &str,
        options: &'a OpenOptions,
        ctx: &'a Ctx,
    ) -> Self {
        let stem = archive_name.strip_suffix(".zpaq").unwrap_or(archive_name);
        Walker {
            source,
            options,
            ctx,
            default_name: if stem.is_empty() { "data" } else { stem }.to_owned(),
            position: 0,
            index: Index::default(),
            files: BTreeMap::new(),
            data: 0..0,
            seen: BTreeMap::new(),
            current: None,
            segments: 1,
            found: false,
            index_bytes: 0,
        }
    }

    /// The number the next new fragment has to have.
    pub fn next_fragment(&self) -> u32 {
        let last = self.index.blocks.last().map_or(1, DataBlock::end);
        u32::try_from(last).unwrap_or(u32::MAX)
    }

    /// Read all blocks from the current position to the end of the source.
    pub fn walk(&mut self) -> Result<()> {
        let mut input = self.input(self.position);
        loop {
            self.ctx.check_cancelled()?;
            self.ctx.set_input_done(self.position);
            let next = match expect_block(&mut input) {
                Ok(false) => break,
                Ok(true) => self.block(input),
                Err(e) => Err(e),
            };
            match next {
                Ok((next, reader)) => {
                    self.found = true;
                    // Keeps what has been read ahead.
                    input = reader.into_input().unwrap_or_else(|| self.input(0));
                    match next {
                        Next::Here => {}
                        Next::At(position) => input.seek(position),
                        Next::Stop => break,
                    }
                }
                Err(e) if self.options.lenient && !e.is_fatal() => {
                    self.index.damaged = true;
                    input = self.input(self.position + 1);
                    let Some(start) = search_block(&mut input, self.ctx)? else {
                        break;
                    };
                    input.seek(start);
                }
                Err(e) => return Err(e),
            }
            self.position = input.position();
        }
        if !self.found {
            return Err(Error::corrupt("the archive contains no data"));
        }
        if self.options.lenient {
            self.recover_tables()?;
        }
        Ok(())
    }

    fn input(&self, position: u64) -> Input {
        Input::new(self.source.clone(), position, u64::MAX)
    }

    fn block(&mut self, input: Input) -> Result<(Next, BlockReader)> {
        let start = self.position;
        let mut reader = BlockReader::new(input, self.ctx)?;
        let mut next = Next::Here;
        let mut streaming = 0;
        while let Some(segment) = reader.next_segment()? {
            if segment.comment.ends_with(JOURNAL) {
                next = self.journal(&segment, start, &mut reader)?;
                if !matches!(next, Next::Here) {
                    break;
                }
            } else {
                self.segment(segment, start, streaming, &mut reader)?;
                streaming += 1;
            }
        }
        if streaming > 0
            && let Some(block) = self.index.blocks.last_mut()
        {
            block.packed = reader.position()? - start;
        }
        Ok((next, reader))
    }

    fn journal(&mut self, segment: &Segment, start: u64, reader: &mut BlockReader) -> Result<Next> {
        let name = JournalName::parse(&segment.name)
            .ok_or_else(|| Error::corrupt("a journaling block has an invalid name"))?;
        self.index.journaling = true;
        self.index.last_update = self.index.last_update.max(name.date);
        if name.kind == b'd' {
            // Normally jumped over, but not when recovering data.
            reader.skip()?;
            reader.end_segment()?;
            let packed = reader.position()? + 1 - start;
            self.seen.insert(name.number, (start, packed));
            return Ok(Next::Here);
        }
        let size = segment.size().filter(|&size| size <= u32::MAX.into());
        let size = size.ok_or_else(|| Error::corrupt("an index block has an invalid size"))?;
        self.index_bytes += size;
        let limits = self.ctx.limits();
        limits.check_decoder_memory(reader.header().memory(size))?;
        limits.check_output(self.index_bytes, self.source.size())?;
        let table = reader.read_all(size)?;
        if table.len() as u64 != size {
            return Err(Error::corrupt(
                "an index block has another size than stated",
            ));
        }
        match name.kind {
            b'c' => {
                if self.index.versions == 0 {
                    self.index.first_fragment = name.number;
                }
                return self.update(&table, reader);
            }
            b'h' => self.fragments(&table, name.number)?,
            b'i' => self.changes(&table)?,
            _ => return Err(Error::corrupt("unknown type of journaling block")),
        }
        Ok(Next::Here)
    }

    /// The start of an update.
    fn update(&mut self, table: &[u8], reader: &mut BlockReader) -> Result<Next> {
        let size = i64::from_le_bytes(Fields(table).array()?);
        if reader.next_segment()?.is_some() {
            return Err(Error::corrupt("an update has an invalid header"));
        }
        let start = reader.position()?;
        let size = u64::try_from(size).ok();
        if size.is_none() && !self.options.lenient {
            // zpaq was interrupted. It would go on by overwriting this.
            if self.index.versions == 0 {
                return Err(Error::truncated("the archive was not finished"));
            }
            self.ctx.warn(
                "incomplete_update",
                "the last update of the archive was not finished and is ignored",
                None,
            );
            return Ok(Next::Stop);
        }
        self.index.versions += 1;
        let end = size.and_then(|size| start.checked_add(size));
        self.data = start..end.unwrap_or(u64::MAX);
        match end.filter(|&end| end <= self.source.size()) {
            _ if self.options.lenient => {
                // Look at every block, because the tables may be damaged.
                self.index.damaged |= end.is_none_or(|end| end > self.source.size());
                Ok(Next::At(start))
            }
            Some(end) => Ok(Next::At(end)),
            None => Err(Error::truncated(
                "the archive ends in the middle of its data",
            )),
        }
    }

    /// The fragments of a d block.
    fn fragments(&mut self, table: &[u8], first: u32) -> Result<()> {
        let mut table = Fields(table);
        let mut packed = u64::from(table.u32()?);
        let count = table.0.len() / 24;
        if table.0.len() % 24 != 0 || first == 0 || count as u64 > u64::from(u32::MAX - first) {
            return Err(Error::corrupt("a table of fragments is invalid"));
        }
        let mut start = self.data.start;
        self.data.start = start.saturating_add(packed);
        if let Some(seen) = self.seen.get(&first) {
            (start, packed) = *seen;
        } else if self.data.start > self.data.end {
            if self.data.end != start && !self.options.lenient {
                return Err(Error::corrupt("the tables do not fit the data"));
            }
            // The archive was made with the option `-index`.
            self.index.without_data = true;
            self.data.start = self.data.end;
        }
        if count == 0 {
            return Ok(());
        }
        if first < self.next_fragment() {
            return Err(Error::corrupt("fragments are not numbered in order"));
        }
        let position = self.index.fragments.len();
        let mut offset = 0u32;
        for _ in 0..count {
            let sha1 = table.array()?;
            let size = table.u32()?;
            self.index.fragments.push(Fragment { sha1, size, offset });
            offset = offset
                .checked_add(size)
                .ok_or_else(|| Error::corrupt("a data block is too large"))?;
        }
        self.index.blocks.push(DataBlock {
            start,
            packed,
            first,
            count: count as u32,
            table: position,
            size: Some(offset),
        });
        Ok(())
    }

    /// Replace lost tables by those that every d block has at its end:
    /// `size(4)` of each fragment, `first(4)` or 0, `count(4)`.
    fn recover_tables(&mut self) -> Result<()> {
        for (first, (start, packed)) in std::mem::take(&mut self.seen) {
            let place = self.index.blocks.partition_point(|b| b.first < first);
            if self
                .index
                .blocks
                .get(place)
                .is_some_and(|b| b.first == first)
                || first == 0
            {
                continue;
            }
            let sizes = match self.sizes_in(start, packed) {
                Ok(sizes) => sizes,
                Err(e) if e.is_fatal() => return Err(e),
                Err(_) => continue,
            };
            let count = sizes.len() as u32;
            let table = self.index.fragments.len();
            let mut offset = 0;
            for size in sizes {
                self.index.fragments.push(Fragment {
                    sha1: [0; 20],
                    size,
                    offset,
                });
                offset += size;
            }
            let block = DataBlock {
                start,
                packed,
                first,
                count,
                table,
                size: Some(offset),
            };
            self.index.blocks.insert(place, block);
        }
        Ok(())
    }

    fn sizes_in(&self, start: u64, packed: u64) -> Result<Vec<u32>> {
        let mut reader = BlockReader::open(&self.source, start, packed, self.ctx)?;
        self.ctx
            .limits()
            .check_decoder_memory(reader.header().memory(0))?;
        reader.next_segment()?;
        let data = reader.read_all(1 << 30)?;
        let wrong = || Error::corrupt("a data block has no list of fragments");
        let (rest, count) = data.split_last_chunk().ok_or_else(wrong)?;
        let len = (u32::from_le_bytes(*count) as usize).checked_mul(4);
        let len = len.and_then(|len| len.checked_add(4)).ok_or_else(wrong)?;
        let table = rest.len().checked_sub(len).ok_or_else(wrong)?;
        let (content, list) = rest.split_at(table);
        let (sizes, _) = list.split_last_chunk::<4>().ok_or_else(wrong)?;
        let sizes: Vec<u32> = sizes
            .as_chunks()
            .0
            .iter()
            .map(|size| u32::from_le_bytes(*size))
            .collect();
        let total: u64 = sizes.iter().map(|&size| u64::from(size)).sum();
        if total != content.len() as u64 {
            return Err(wrong());
        }
        Ok(sizes)
    }

    /// New, changed and deleted files.
    fn changes(&mut self, table: &[u8]) -> Result<()> {
        let mut table = Fields(table);
        while !table.0.is_empty() {
            let date = u64::from_le_bytes(table.array()?);
            let name = table.text()?;
            if date == 0 {
                self.files.remove(name);
                continue;
            }
            let len = table.u32()? as usize;
            let mut attributes = [0; 8];
            for (to, &from) in attributes.iter_mut().zip(table.bytes(len)?) {
                *to = from;
            }
            let mut runs: Vec<Run> = Vec::new();
            let count = table.u32()? as usize;
            let numbers = table.bytes(count.checked_mul(4).ok_or_else(short_table)?)?;
            for number in numbers.as_chunks().0 {
                let number = u32::from_le_bytes(*number);
                match runs.last_mut() {
                    Some(run) if run.first.checked_add(run.count) == Some(number) => run.count += 1,
                    _ => runs.push(Run {
                        first: number,
                        count: 1,
                    }),
                }
            }
            let file = File {
                modified: from_decimal(date),
                attributes: u64::from_le_bytes(attributes),
                runs,
                ..File::default()
            };
            if !name.is_empty() {
                self.files.insert(name.to_vec(), file);
                self.ctx.limits().check_entries(self.files.len() as u64)?;
            }
        }
        Ok(())
    }

    /// A segment of a streaming archive, the `index`th of the block at `start`.
    fn segment(
        &mut self,
        segment: Segment,
        start: u64,
        index: u32,
        reader: &mut BlockReader,
    ) -> Result<()> {
        if self.index.journaling {
            return Err(Error::corrupt("the archive mixes journaling and streaming"));
        }
        self.index.versions = 1;
        let method = reader.header().method();
        let data = reader.position()?;
        reader.skip()?;
        let sha1 = reader.end_segment()?.unwrap_or_default();
        let packed = reader.position()? - data;

        let number = self.segments;
        self.segments = number
            .checked_add(1)
            .ok_or_else(|| Error::corrupt("the archive has too many segments"))?;
        let size = segment.size();
        let small = size.and_then(|size| u32::try_from(size).ok());
        let table = self.index.fragments.len();
        if index == 0 {
            self.index.blocks.push(DataBlock {
                start,
                packed: 0,
                first: number,
                count: 0,
                table,
                size: Some(0),
            });
        }
        if let Some(block) = self.index.blocks.last_mut() {
            let offset = block.size;
            block.count += 1;
            block.size = offset.and_then(|offset| offset.checked_add(small?));
            self.index.fragments.push(Fragment {
                sha1,
                size: small.unwrap_or(u32::MAX),
                offset: offset.unwrap_or(0),
            });
        }

        let mut name = segment.name;
        for byte in &mut name {
            if *byte == b'\\' {
                *byte = b'/';
            }
        }
        if name.is_empty() && self.current.is_none() {
            name = self.default_name.clone().into_bytes();
        }
        if !name.is_empty() {
            let mut words = segment.comment.split(|&b| b == b' ').skip(1);
            let number = |word: &[u8]| std::str::from_utf8(word).ok()?.parse::<u64>().ok();
            let modified = words.next().and_then(number).and_then(from_decimal);
            let attributes = words.next().and_then(|word| {
                let (&kind, value) = word.split_first()?;
                Some(number(value)?.checked_mul(256)? | u64::from(kind))
            });
            let file = File {
                modified,
                attributes: attributes.unwrap_or(0),
                size: Some(0),
                method: Some(method),
                ..File::default()
            };
            self.files.insert(name.clone(), file);
            self.ctx.limits().check_entries(self.files.len() as u64)?;
            self.current = Some(name);
        }
        if let Some(file) = self
            .current
            .as_ref()
            .and_then(|name| self.files.get_mut(name))
        {
            file.size = file.size.zip(size).and_then(|(a, b)| a.checked_add(b));
            file.packed += packed;
            match file.runs.last_mut() {
                Some(run) if run.first + run.count == number => run.count += 1,
                _ => file.runs.push(Run {
                    first: number,
                    count: 1,
                }),
            }
        }
        Ok(())
    }

    /// Turn what has been read into entries.
    pub fn finish(self) -> Index {
        let Walker {
            mut index,
            files,
            options,
            ..
        } = self;
        let mut files: Vec<_> = files.into_iter().collect();
        // In the order of the data, so that every block is needed only once.
        files.sort_by_key(|(_, file)| file.runs.first().map_or(0, |run| run.first));

        let foreign: Vec<&[u8]> = files
            .iter()
            .map(|(name, _)| name.as_slice())
            .filter(|name| std::str::from_utf8(name).is_err())
            .collect();
        let decoder = (!foreign.is_empty()).then(|| {
            NameDecoder::new(
                foreign.iter().copied(),
                options.encoding,
                options.locale.as_deref(),
            )
        });
        index.name_encoding = decoder.map(|d| d.code_page().label());

        for (i, (name, file)) in files.iter().enumerate() {
            let mut entry = Entry {
                index: i,
                meta: Metadata {
                    modified: file.modified,
                    ..Metadata::default()
                },
                size: file.size,
                packed_size: (!index.journaling).then_some(file.packed),
                method: file.method.clone(),
                ..Entry::default()
            };
            entry.path = match (std::str::from_utf8(name), decoder) {
                (Err(_), Some(decoder)) => {
                    entry.raw_path = Some(name.clone());
                    decoder.decode(name)
                }
                (Ok(name), _) => name.to_owned(),
                (Err(_), None) => String::from_utf8_lossy(name).into_owned(),
            };
            let value = (file.attributes >> 8) as u32;
            match file.attributes as u8 {
                b'u' => entry.meta.unix_mode = Some(value & 0o7777),
                b'w' => entry.meta.dos_attributes = Some(value),
                _ => {}
            }
            if let Some(folder) = entry.path.strip_suffix('/') {
                entry.path = folder.trim_end_matches('/').to_owned();
                entry.meta.kind = EntryKind::Directory;
                entry.size = Some(0);
                entry.packed_size = None;
            } else if entry.meta.dos_attributes.is_some() && entry.path.ends_with(":$DATA") {
                // An alternate data stream of a file on Windows.
                entry.meta.kind = EntryKind::Special;
            }
            let start = index.runs.len();
            if !entry.is_dir() {
                index.runs.extend(&file.runs);
            }
            index.contents.push(start..index.runs.len());
            index.entries.push(entry);
        }
        index.measure();
        index
    }
}

impl Index {
    /// Fill in sizes that follow from the fragments.
    fn measure(&mut self) {
        // The only entry using a block, or `usize::MAX` for several.
        const SEVERAL: usize = usize::MAX;
        let mut users = vec![None; self.blocks.len()];
        for i in 0..self.entries.len() {
            let mut size = Some(0u64);
            for (block, piece) in self.pieces(i) {
                let Some(b) = block else {
                    size = None;
                    continue;
                };
                let user = &mut users[b];
                if *user != Some(i) {
                    *user = Some(if user.is_none() { i } else { SEVERAL });
                }
                let span = self.span(&self.blocks[b], piece);
                size = size.and_then(|size| size.checked_add(span.len() as u64));
            }
            if self.journaling && self.entries[i].is_file() {
                self.entries[i].size = size;
            }
        }
        self.shared_blocks = users.contains(&Some(SEVERAL));
        if !self.journaling {
            return;
        }
        let mut packed = vec![Some(0u64); self.entries.len()];
        for (i, packed) in packed.iter_mut().enumerate() {
            let mut pieces = self.pieces(i);
            if pieces.any(|(block, _)| block.is_none_or(|b| users[b] != Some(i))) {
                *packed = None;
            }
        }
        for (block, user) in self.blocks.iter().zip(&users) {
            if let Some(Some(sum)) = user.and_then(|i| packed.get_mut(i)) {
                *sum = sum.saturating_add(block.packed);
            }
        }
        for (entry, packed) in self.entries.iter_mut().zip(packed) {
            if entry.is_file() {
                entry.packed_size = packed;
            }
        }
    }
}
