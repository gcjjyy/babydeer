//! Reading the records of an archive.
//!
//! EGG has no directory, so all records are visited one after the other; the
//! data between them is skipped. In lenient mode the search goes on behind a
//! damaged place at the next bytes that look like a record.

use std::ops::Range;

use babydeer_core::{
    Ctx, Error, ErrorCode, Result,
    source::{SharedSource, SourceExt, has_data_from},
};

use crate::{
    record::{
        BLOCK_LEN, Cipher, FILE_LEN, LONG_SIZE, Method, NAME_RELATIVE, RECORD_LEN, TEXT_ENCRYPTED,
        TEXT_LEGACY, VERSION, magic,
    },
    volumes::Volumes,
};

/// Longest name or comment accepted. ALZip cannot write more than 64 KiB.
const TEXT_MAX: u64 = 1 << 20;

/// A compressed piece of a file, or of all files in a solid archive.
#[derive(Debug, Clone, Copy, Default)]
pub struct Block {
    pub method: u8,
    pub hint: u8,
    pub size: u32,
    pub packed: u32,
    pub crc: u32,
    /// Where the data begins.
    pub offset: u64,
}

impl Block {
    pub fn to_bytes(self) -> [u8; 4 + BLOCK_LEN] {
        let mut bytes = [0; 4 + BLOCK_LEN];
        bytes[..4].copy_from_slice(&magic::BLOCK.to_le_bytes());
        bytes[4] = self.method;
        bytes[5] = self.hint;
        bytes[6..10].copy_from_slice(&self.size.to_le_bytes());
        bytes[10..14].copy_from_slice(&self.packed.to_le_bytes());
        bytes[14..].copy_from_slice(&self.crc.to_le_bytes());
        bytes
    }

    fn end(&self) -> u64 {
        self.offset + u64::from(self.packed)
    }
}

#[derive(Debug, Clone)]
pub struct Name {
    pub flags: u8,
    /// Number of a Windows code page, 0 if the archive does not say which.
    pub code_page: u16,
    /// Number of the entry with the path of the folder.
    pub parent: Option<u32>,
    pub text: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowsInfo {
    pub time: u64,
    pub attributes: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PosixInfo {
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub time: u64,
}

/// The ENCRYPT record of a file.
#[derive(Debug, Clone)]
pub struct Encryption {
    pub id: u8,
    /// What follows the number. Very old archives lack the authentication code.
    pub header: Vec<u8>,
}

#[derive(Debug, Clone, Default)]
pub struct FileRecord {
    pub id: Option<u32>,
    /// `None` if the record with the size is lost.
    pub size: Option<u64>,
    pub name: Option<Name>,
    pub comment: Option<Vec<u8>>,
    pub windows: Option<WindowsInfo>,
    pub posix: Option<PosixInfo>,
    pub encryption: Option<Encryption>,
    /// Indices into [`Contents::blocks`]; empty in solid archives.
    pub blocks: Range<usize>,
}

/// What the records say.
#[derive(Debug, Default)]
pub struct Contents {
    pub files: Vec<FileRecord>,
    pub blocks: Vec<Block>,
    pub comment: Option<Vec<u8>>,
    pub damaged: bool,
    /// Something else follows behind the end.
    pub trailing_data: bool,
}

/// The beginning of an archive or of one of its volumes.
#[derive(Debug, Clone, Copy, Default)]
pub struct Prefix {
    pub id: u32,
    /// Numbers of the volume before and after this one, 0 if there is none.
    pub split: Option<(u32, u32)>,
    pub solid: bool,
    /// Where the prefix ends.
    pub len: u64,
}

impl Prefix {
    pub fn read(source: &SharedSource) -> Result<Prefix> {
        let mut records = Records::new(source, 0);
        if records.u32()? != magic::ARCHIVE {
            return Err(Error::corrupt("the signature of the archive is missing"));
        }
        let version = u16::from_le_bytes(records.take()?);
        if version != VERSION {
            return Err(Error::unsupported_format(format!(
                "version {}.{} of the EGG format is not supported",
                version >> 8,
                version & 0xff
            )));
        }
        let mut prefix = Prefix {
            id: records.u32()?,
            ..Prefix::default()
        };
        records.u32()?;
        loop {
            let position = records.position;
            match records.u32()? {
                magic::END => break,
                magic::SPLIT => {
                    let record = records.record()?;
                    let [previous, next] = records.numbers(&record)?;
                    prefix.split = Some((previous, next));
                }
                magic::SOLID => {
                    records.record()?;
                    prefix.solid = true;
                }
                magic::SKIP | magic::DUMMY => {
                    records.record()?;
                }
                magic::GLOBAL_ENCRYPT => return Err(global_encryption()),
                _ => records.unknown(position)?,
            }
        }
        prefix.len = records.position;
        Ok(prefix)
    }
}

fn global_encryption() -> Error {
    Error::unsupported_method("the archive is encrypted as a whole, which is not supported")
}

/// Position and flags of the data of a generic record.
struct Record {
    flags: u8,
    data: Range<u64>,
}

/// Reads numbers and records from a source with few calls to the system.
struct Records<'a> {
    source: &'a SharedSource,
    position: u64,
    buffer: Vec<u8>,
    /// Position of the buffer in the source.
    start: u64,
}

impl<'a> Records<'a> {
    const FIRST_READ: usize = 4 << 10;
    const LARGEST_READ: usize = 256 << 10;

    fn new(source: &'a SharedSource, position: u64) -> Self {
        Records {
            source,
            position,
            buffer: Vec::new(),
            start: 0,
        }
    }

    /// Up to `len` bytes at any position; does not move.
    fn peek(&mut self, position: u64, len: usize) -> Result<&[u8]> {
        let end = position.saturating_add(len as u64).min(self.source.size());
        let buffered = self.start..self.start + self.buffer.len() as u64;
        if position < buffered.start || end > buffered.end {
            // Large files stand far apart, so only read much if records follow
            // each other closely.
            let nearby = position >= buffered.start && position <= buffered.end;
            let amount = if nearby {
                (2 * self.buffer.len()).clamp(Self::FIRST_READ, Self::LARGEST_READ)
            } else {
                Self::FIRST_READ
            };
            self.buffer = self.source.read_up_to_at(position, amount.max(len))?;
            self.start = position;
        }
        let from = usize::try_from(position - self.start).unwrap_or(usize::MAX);
        let rest = self.buffer.get(from..).unwrap_or_default();
        Ok(&rest[..rest.len().min(len)])
    }

    fn take<const N: usize>(&mut self) -> Result<[u8; N]> {
        let position = self.position;
        let bytes = self.peek(position, N)?;
        let bytes = *bytes.first_chunk().ok_or_else(ends_early)?;
        self.position += N as u64;
        Ok(bytes)
    }

    fn u32(&mut self) -> Result<u32> {
        self.take().map(u32::from_le_bytes)
    }

    fn magic_at(&mut self, position: u64) -> Result<Option<u32>> {
        let bytes = self.peek(position, 4)?;
        Ok(bytes.first_chunk().map(|b| u32::from_le_bytes(*b)))
    }

    fn known_at(&mut self, position: u64) -> Result<bool> {
        Ok(self.magic_at(position)?.is_some_and(magic::is_known))
    }

    /// Read flags and size of a record whose magic number has been read, and go
    /// on behind its data.
    fn record(&mut self) -> Result<Record> {
        let [flags] = self.take()?;
        let size = if flags & LONG_SIZE != 0 {
            u64::from(self.u32()?)
        } else {
            u64::from(u16::from_le_bytes(self.take()?))
        };
        let data = self.position..self.position.checked_add(size).ok_or_else(ends_early)?;
        if data.end > self.source.size() {
            return Err(ends_early());
        }
        self.position = data.end;
        Ok(Record { flags, data })
    }

    /// Skip a record nobody knows, if it is one.
    fn unknown(&mut self, position: u64) -> Result<()> {
        if self.record().is_ok() && self.known_at(self.position)? {
            return Ok(());
        }
        Err(Error::corrupt(format!(
            "there is no valid record at position {position}"
        )))
    }

    fn data(&mut self, range: Range<u64>) -> Result<Vec<u8>> {
        let len = range.end.saturating_sub(range.start);
        if len > TEXT_MAX {
            return Err(Error::corrupt("a name or comment is too long"));
        }
        Ok(self.peek(range.start, len as usize)?.to_vec())
    }

    /// The numbers a record begins with.
    fn numbers<const N: usize>(&mut self, record: &Record) -> Result<[u32; N]> {
        let data = self.data(record.data.clone())?;
        let mut numbers = [0; N];
        let words = data.as_chunks().0;
        if words.len() < N {
            return Err(too_short());
        }
        for (number, word) in numbers.iter_mut().zip(words) {
            *number = u32::from_le_bytes(*word);
        }
        Ok(numbers)
    }
}

fn ends_early() -> Error {
    Error::truncated("the archive ends too early")
}

fn too_short() -> Error {
    Error::corrupt("a record is too short")
}

/// Which records are expected next.
enum State {
    /// Entries, blocks of the last entry, or the end.
    Entries,
    /// Details of the last entry.
    File,
    /// Details of a block; its data follows.
    Block(Block),
}

struct Scan<'a> {
    records: Records<'a>,
    state: State,
    contents: Contents,
    /// Unpacked size of the blocks of the last entry.
    unpacked: u64,
    solid: bool,
    lenient: bool,
    /// Positions where data is missing because a volume is.
    gaps: &'a [u64],
    /// Nothing before this has to be searched again: it was tried and led nowhere.
    tried: u64,
    ctx: &'a Ctx,
}

/// Read all records after the prefix.
pub fn scan(volumes: &Volumes, prefix: &Prefix, lenient: bool, ctx: &Ctx) -> Result<Contents> {
    let mut scan = Scan {
        records: Records::new(&volumes.source, prefix.len),
        state: State::Entries,
        contents: Contents {
            damaged: volumes.damaged,
            ..Contents::default()
        },
        unpacked: 0,
        solid: prefix.solid,
        lenient,
        gaps: &volumes.gaps,
        tried: 0,
        ctx,
    };
    for step in 0u64.. {
        if step % 1024 == 0 {
            ctx.check_cancelled()?;
        }
        let position = scan.records.position;
        match scan.step() {
            Ok(true) => {}
            Ok(false) => break,
            Err(e) if lenient && is_damage(&e) => {
                scan.contents.damaged = true;
                if !scan.resynchronize(position)? {
                    break;
                }
            }
            Err(e) => return Err(e),
        }
    }
    let end = scan.records.position;
    scan.contents.trailing_data = has_data_from(&volumes.source, end)?;
    Ok(scan.contents)
}

/// Whether going on after an error makes sense.
pub fn is_damage(error: &Error) -> bool {
    matches!(
        error.code(),
        ErrorCode::Corrupt | ErrorCode::Truncated | ErrorCode::UnsupportedMethod
    )
}

impl Scan<'_> {
    /// Read one record. Returns `false` at the end of the archive.
    fn step(&mut self) -> Result<bool> {
        let position = self.records.position;
        let mut number = self.records.u32()?;
        if !magic::is_known(number) {
            number = self.metadata_tag(position, number)?;
        }
        match number {
            magic::END => match std::mem::replace(&mut self.state, State::Entries) {
                // What follows is not part of the archive, unless it is damaged.
                State::Entries => {
                    let end = self.records.position;
                    return Ok(self.lenient && self.records.known_at(end)?);
                }
                State::File => {}
                State::Block(block) => self.skip_data(block)?,
            },
            magic::FILE => {
                let record: [u8; FILE_LEN] = self.records.take()?;
                let (id, size) = record.split_at(4);
                let id = id.first_chunk().map(|b| u32::from_le_bytes(*b));
                let size = size.first_chunk().map(|b| u64::from_le_bytes(*b));
                self.new_file(id, size)?;
            }
            magic::BLOCK => self.block()?,
            magic::NAME => {
                let name = self.name()?;
                // After damage, a second name is that of an entry whose first
                // record is lost.
                let named = self.contents.files.last().is_some_and(|f| f.name.is_some());
                if self.contents.damaged && named {
                    self.new_file(None, None)?;
                }
                self.detail(position, |file| file.name = Some(name))?;
            }
            magic::COMMENT => self.comment()?,
            magic::WINDOWS_INFO => {
                let record = self.records.record()?;
                let data = self.records.data(record.data)?;
                let (time, rest) = data.split_first_chunk().ok_or_else(too_short)?;
                let info = WindowsInfo {
                    time: u64::from_le_bytes(*time),
                    attributes: *rest.first().ok_or_else(too_short)?,
                };
                self.detail(position, |file| file.windows = Some(info))?;
            }
            magic::POSIX_INFO => {
                let record = self.records.record()?;
                let [mode, uid, gid, low, high] = self.records.numbers(&record)?;
                let info = PosixInfo {
                    mode,
                    uid,
                    gid,
                    time: u64::from(high) << 32 | u64::from(low),
                };
                self.detail(position, |file| file.posix = Some(info))?;
            }
            magic::ENCRYPT => {
                let encryption = self.encryption()?;
                self.detail(position, |file| file.encryption = Some(encryption))?;
            }
            magic::DUMMY | magic::SKIP => {
                self.records.record()?;
            }
            magic::GLOBAL_ENCRYPT => return Err(global_encryption()),
            _ => self.records.unknown(position)?,
        }
        Ok(true)
    }

    /// A damaged tag can look like a skippable extension, silently losing a
    /// name. Require three matching bytes, a missing field in this record,
    /// compatible flags and size, and a known tag at exactly the next boundary.
    fn metadata_tag(&mut self, position: u64, number: u32) -> Result<u32> {
        let missing = |candidate| match (&self.state, self.contents.files.last()) {
            (State::File, Some(file)) => match candidate {
                magic::NAME => file.name.is_none(),
                magic::COMMENT => file.comment.is_none(),
                magic::WINDOWS_INFO => file.windows.is_none(),
                magic::POSIX_INFO => file.posix.is_none(),
                _ => false,
            },
            (State::Entries, _) => candidate == magic::COMMENT && self.contents.comment.is_none(),
            _ => false,
        };
        for tag in [
            magic::NAME,
            magic::COMMENT,
            magic::WINDOWS_INFO,
            magic::POSIX_INFO,
        ] {
            let difference = (tag ^ number).to_le_bytes();
            if difference.iter().filter(|&&b| b != 0).count() != 1 || !missing(tag) {
                continue;
            }
            let [flags, low, high] = self.records.peek(position + 4, 3)? else {
                break;
            };
            let size = u16::from_le_bytes([*low, *high]);
            let plausible = match tag {
                magic::WINDOWS_INFO => *flags == 0 && size == 9,
                magic::POSIX_INFO => *flags == 0 && size == 20,
                magic::COMMENT => flags & !TEXT_LEGACY == 0,
                _ => {
                    let prefix = u16::from(flags & TEXT_LEGACY != 0) * 2
                        + u16::from(flags & NAME_RELATIVE != 0) * 4;
                    flags & !(TEXT_LEGACY | NAME_RELATIVE) == 0 && size > prefix
                }
            };
            if !plausible || !is_record(&mut self.records, position, tag)? {
                break;
            }
            if !self.lenient {
                return Err(Error::corrupt(format!(
                    "damaged metadata tag at position {position}"
                )));
            }
            self.contents.damaged = true;
            return Ok(tag);
        }
        Ok(number)
    }

    fn new_file(&mut self, id: Option<u32>, size: Option<u64>) -> Result<()> {
        if let State::Block(_) = self.state {
            return Err(Error::corrupt("the data of a block is missing"));
        }
        let Contents { files, blocks, .. } = &mut self.contents;
        self.ctx.limits().check_entries(files.len() as u64 + 1)?;
        files.push(FileRecord {
            id,
            size,
            blocks: blocks.len()..blocks.len(),
            ..FileRecord::default()
        });
        self.unpacked = 0;
        self.state = State::File;
        Ok(())
    }

    /// Add what a record at `position` says to the last entry.
    fn detail(&mut self, position: u64, set: impl FnOnce(&mut FileRecord)) -> Result<()> {
        if !matches!(self.state, State::File) {
            if !self.lenient {
                return Err(Error::corrupt(format!(
                    "the record at position {position} belongs to no entry"
                )));
            }
            // The first record of the entry has been destroyed.
            self.new_file(None, None)?;
        }
        if let Some(file) = self.contents.files.last_mut() {
            set(file);
        }
        Ok(())
    }

    fn name(&mut self) -> Result<Name> {
        let Record { flags, mut data } = self.records.record()?;
        let legacy = flags & TEXT_LEGACY != 0;
        // Some programs do not count the two bytes of the code page.
        if legacy && !self.records.known_at(data.end)? && self.records.known_at(data.end + 2)? {
            data.end += 2;
            self.records.position = data.end;
        }
        let bytes = self.records.data(data)?;
        let mut rest = &bytes[..];
        let mut code_page = 0;
        if legacy {
            let (number, text) = rest.split_first_chunk().ok_or_else(too_short)?;
            code_page = u16::from_le_bytes(*number);
            rest = text;
        }
        let mut parent = None;
        if flags & NAME_RELATIVE != 0 {
            let (number, text) = rest.split_first_chunk().ok_or_else(too_short)?;
            parent = Some(u32::from_le_bytes(*number));
            rest = text;
        }
        Ok(Name {
            flags,
            code_page,
            parent,
            text: rest.to_vec(),
        })
    }

    fn comment(&mut self) -> Result<()> {
        let record = self.records.record()?;
        let text = if record.flags & TEXT_ENCRYPTED == 0 {
            Some(self.records.data(record.data)?)
        } else {
            None
        };
        match (&self.state, self.contents.files.last_mut()) {
            (State::Entries, _) => self.contents.comment = text,
            (State::File, Some(file)) => file.comment = text,
            _ => {}
        }
        Ok(())
    }

    /// The size in this record cannot be trusted: some versions of ALZip count
    /// the seven bytes in front of the data as well.
    fn encryption(&mut self) -> Result<Encryption> {
        let Record { data, .. } = self.records.record()?;
        let bytes = self.records.data(data.clone())?;
        let (&id, header) = bytes.split_first().ok_or_else(too_short)?;
        let mut header = header.to_vec();
        if let Some(cipher) = Cipher::from_id(id) {
            let len = cipher.header_len();
            let end = data.start + 1 + len as u64;
            if header.len() >= len && self.records.known_at(end)? {
                header.truncate(len);
                self.records.position = end;
            }
        }
        Ok(Encryption { id, header })
    }

    fn block(&mut self) -> Result<()> {
        if let State::Block(_) = self.state {
            return Err(Error::corrupt("the data of a block is missing"));
        }
        let record: [u8; BLOCK_LEN] = self.records.take()?;
        let [method, hint, numbers @ ..] = record;
        let mut numbers = numbers.as_chunks().0.iter().map(|n| u32::from_le_bytes(*n));
        let mut number = || numbers.next().unwrap_or_default();
        let block = Block {
            method,
            hint,
            size: number(),
            packed: number(),
            crc: number(),
            offset: 0,
        };
        if !self.solid && !self.has_file_for_block()? {
            self.new_file(None, None)?;
        }
        self.state = State::Block(block);
        Ok(())
    }

    /// Whether the last entry can have one more block. Otherwise the block is
    /// that of an entry whose records are lost.
    fn has_file_for_block(&self) -> Result<bool> {
        let Some(file) = self.contents.files.last() else {
            return if self.lenient {
                Ok(false)
            } else {
                Err(Error::corrupt("a block of data belongs to no entry"))
            };
        };
        Ok(match file.size {
            _ if !self.contents.damaged => true,
            Some(size) => self.unpacked < size,
            None => file.blocks.is_empty(),
        })
    }

    fn skip_data(&mut self, mut block: Block) -> Result<()> {
        block.offset = self.records.position;
        self.unpacked += u64::from(block.size);
        let blocks = &mut self.contents.blocks;
        blocks.push(block);
        if !self.solid
            && let Some(file) = self.contents.files.last_mut()
        {
            file.blocks.end = blocks.len();
        }
        if block.end() > self.records.source.size() {
            return Err(ends_early());
        }
        self.records.position = block.end();
        Ok(())
    }

    /// Find the next record after damage at `position`. Returns `false` if there
    /// is none.
    fn resynchronize(&mut self, position: u64) -> Result<bool> {
        if let State::Block(_) = self.state {
            self.state = State::Entries;
        }
        let size = self.records.source.size();
        let encrypted = |file: &FileRecord| file.encryption.is_some();
        let encrypted = self.contents.files.last().is_some_and(encrypted);
        let last = self.contents.blocks.last_mut();
        let last = last.filter(|block| block.end() == position || block.end() > size);
        let Some(block) = last else {
            let found = search(self.records.source, position + 1, self.ctx)?;
            return Ok(self.go_on(found));
        };

        // The data of a block does not lead to a record, so either its size is wrong
        // or what follows it. Data that has been stored may contain other archives,
        // but its size is known twice.
        let gap = self
            .gaps
            .iter()
            .find(|g| (block.offset..block.end()).contains(g));
        let stored = block.method == Method::Store as u8;
        let from = match gap {
            Some(&gap) => gap,
            None if stored && block.packed == block.size => position.max(block.end()),
            None => block.offset,
        };
        let found = search(self.records.source, from.max(self.tried), self.ctx)?;
        let end = gap.copied().or(found).unwrap_or(size);
        let packed = u32::try_from(end - block.offset).unwrap_or(u32::MAX);
        // Decoders do not mind if there is too much, but it must not be decrypted.
        if packed < block.packed || !(stored || encrypted) {
            block.packed = packed;
        }
        Ok(self.go_on(found))
    }

    /// Continue with what a search has found.
    fn go_on(&mut self, found: Option<u64>) -> bool {
        let position = found.unwrap_or(self.records.source.size());
        self.records.position = position;
        self.tried = position + 1;
        found.is_some()
    }
}

/// Look for something that is very likely a record.
fn search(source: &SharedSource, from: u64, ctx: &Ctx) -> Result<Option<u64>> {
    const LARGEST: usize = 256 << 10;
    let mut records = Records::new(source, from);
    let mut start = from;
    // There may be a lot of damage with little in between.
    let mut len = 4 << 10;
    loop {
        ctx.check_cancelled()?;
        let window = source.read_up_to_at(start, len)?;
        for (offset, bytes) in window.array_windows().enumerate() {
            let number = u32::from_le_bytes(*bytes);
            let searched = matches!(
                number,
                magic::FILE
                    | magic::BLOCK
                    | magic::NAME
                    | magic::COMMENT
                    | magic::WINDOWS_INFO
                    | magic::POSIX_INFO
                    | magic::ENCRYPT
            );
            if searched && is_record(&mut records, start + offset as u64, number)? {
                return Ok(Some(start + offset as u64));
            }
        }
        // The last three bytes may be the beginning of a number.
        start += (window.len() as u64).saturating_sub(3);
        if window.len() < len {
            return Ok(None);
        }
        len = (4 * len).min(LARGEST);
    }
}

/// Whether a record starting with this number makes sense here.
fn is_record(records: &mut Records<'_>, position: u64, number: u32) -> Result<bool> {
    let body = position + 4;
    let next = match number {
        magic::FILE => body + FILE_LEN as u64,
        magic::BLOCK => {
            let known = records
                .peek(body, 1)?
                .first()
                .is_some_and(|&id| Method::from_id(id).is_some());
            let next = body + BLOCK_LEN as u64;
            return Ok(known && records.magic_at(next)? == Some(magic::END));
        }
        _ => {
            const FLAGS: u8 = LONG_SIZE | TEXT_ENCRYPTED | TEXT_LEGACY | NAME_RELATIVE;
            let [flags, low, high] = match records.peek(body, 3)? {
                [a, b, c] => [*a, *b, *c],
                _ => return Ok(false),
            };
            if flags & !FLAGS != 0 || flags & LONG_SIZE != 0 {
                return Ok(false);
            }
            let size = u64::from(u16::from_le_bytes([low, high]));
            position
                .checked_add(RECORD_LEN as u64 + size)
                .ok_or_else(ends_early)?
        }
    };
    records.known_at(next)
}
