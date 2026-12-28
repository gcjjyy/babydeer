//! The table of contents, which stands at the end of an archive.
//!
//! The first 32 bytes of the file say where it is:
//!
//! ```text
//! 37 7A BC AF 27 1C | version 0, 4 | CRC-32 of the following 20 bytes
//! offset of the header behind these 32 bytes (u64) | its size (u64) | its CRC-32
//! ```
//!
//! The header is a tree of properties. Each begins with one of the numbers in
//! [`id`], and lists end with [`id::END`]. `N` stands for a number in the
//! variable-length encoding of [`Parser::number`].
//!
//! ```text
//! 01                              header
//!   04                            streams
//!     06 N position N count       packed streams, one after the other in the file
//!       09 N size...
//!       00
//!     07 0B N count 00 folder...  how they are unpacked, see `Shape`
//!       0C N size...              size of what each coder returns
//!       0A digests                CRC-32 of what a folder returns
//!       00
//!     08                          how that is divided into files
//!       0D N count...             files in each folder, one if absent
//!       09 N size...              of all files but the last one of a folder
//!       0A digests                CRC-32 of the files
//!       00
//!     00
//!   05 N count                    files
//!     N property  N length  data...
//!     00
//!   00
//! ```
//!
//! Files are listed in the order of their data. Those without data, folders among
//! them, are marked in the bit field [`id::EMPTY_STREAM`].
//!
//! Usually the header is packed itself. Then a small header (`17`, followed by
//! streams) stands in its place and tells how to unpack it. That is also how the
//! names of files get encrypted.
//!
//! The layout is documented in `7zFormat.txt` of the
//! [LZMA SDK](https://www.7-zip.org/sdk.html), which is in the public domain.

use std::{fmt, ops::Range, sync::Arc};

use babydeer_core::{Error, Limits, Result, entry::EntryKind};

use crate::links;

pub const SIGNATURE: [u8; 6] = [0x37, 0x7a, 0xbc, 0xaf, 0x27, 0x1c];

/// Length of the part at the beginning, from which all positions are counted.
pub const START_LEN: usize = 32;

/// More coders than any program combines, and few enough to follow recursively.
const MAX_CODERS: usize = 32;

/// Names of properties.
pub mod id {
    pub const END: u8 = 0x00;
    pub const HEADER: u8 = 0x01;
    pub const ARCHIVE_PROPERTIES: u8 = 0x02;
    pub const ADDITIONAL_STREAMS: u8 = 0x03;
    pub const MAIN_STREAMS: u8 = 0x04;
    pub const FILES: u8 = 0x05;
    pub const PACK_INFO: u8 = 0x06;
    pub const UNPACK_INFO: u8 = 0x07;
    pub const SUBSTREAMS: u8 = 0x08;
    pub const SIZE: u8 = 0x09;
    pub const CRC: u8 = 0x0a;
    pub const FOLDER: u8 = 0x0b;
    pub const UNPACK_SIZE: u8 = 0x0c;
    pub const FILES_IN_FOLDER: u8 = 0x0d;
    pub const EMPTY_STREAM: u8 = 0x0e;
    pub const EMPTY_FILE: u8 = 0x0f;
    pub const ANTI: u8 = 0x10;
    pub const NAMES: u8 = 0x11;
    pub const CREATED: u8 = 0x12;
    pub const ACCESSED: u8 = 0x13;
    pub const MODIFIED: u8 = 0x14;
    pub const ATTRIBUTES: u8 = 0x15;
    pub const ENCODED_HEADER: u8 = 0x17;
}

/// What the first 32 bytes say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Start {
    /// Counted from the end of the first 32 bytes.
    pub offset: u64,
    pub size: u64,
    pub crc: u32,
}

/// The state of the first 32 bytes.
#[derive(Debug, PartialEq, Eq)]
pub enum StartState {
    Good(Start),
    /// Its checksum is wrong.
    Damaged,
    /// They are filled in last, and here this has not happened.
    Unfinished,
}

impl Start {
    pub fn parse(bytes: &[u8; START_LEN]) -> Result<StartState> {
        let mut parser = Parser::new(bytes);
        if parser.take(SIGNATURE.len())? != SIGNATURE {
            return Err(Error::corrupt("the 7z signature is missing"));
        }
        let major = parser.byte()?;
        let _minor = parser.byte()?;
        let checksum = parser.u32()?;
        let actual = crc32fast::hash(parser.rest);
        let start = Start {
            offset: parser.u64()?,
            size: parser.u64()?,
            crc: parser.u32()?,
        };
        if bytes[8..].iter().all(|&b| b == 0) {
            return Ok(StartState::Unfinished);
        }
        if checksum != actual {
            return Ok(StartState::Damaged);
        }
        if major != 0 {
            return Err(Error::unsupported_format(format!(
                "version {major} of the 7z format is unknown"
            )));
        }
        Ok(StartState::Good(start))
    }

    pub fn to_bytes(self) -> [u8; START_LEN] {
        let mut fields = Vec::with_capacity(20);
        fields.extend(self.offset.to_le_bytes());
        fields.extend(self.size.to_le_bytes());
        fields.extend(self.crc.to_le_bytes());
        let mut out = [0; START_LEN];
        out[..6].copy_from_slice(&SIGNATURE);
        out[7] = 4;
        out[8..12].copy_from_slice(&crc32fast::hash(&fields).to_le_bytes());
        out[12..].copy_from_slice(&fields);
        out
    }
}

/// Reads the pieces of a header. Everything is checked against the bytes that are
/// left.
pub struct Parser<'a> {
    rest: &'a [u8],
}

impl<'a> Parser<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Parser { rest: data }
    }

    /// How many bytes are left.
    pub fn left(&self) -> usize {
        self.rest.len()
    }

    pub fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let (head, rest) = self
            .rest
            .split_at_checked(len)
            .ok_or_else(|| Error::corrupt("the table of contents ends too early"))?;
        self.rest = rest;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut out = [0; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    pub fn byte(&mut self) -> Result<u8> {
        self.array::<1>().map(|[b]| b)
    }

    pub fn u32(&mut self) -> Result<u32> {
        self.array().map(u32::from_le_bytes)
    }

    pub fn u64(&mut self) -> Result<u64> {
        self.array().map(u64::from_le_bytes)
    }

    /// A number in the encoding used for nearly everything: as many bytes follow
    /// the first one as that has leading ones. They hold the low bits, the
    /// remaining bits of the first byte are the high ones.
    pub fn number(&mut self) -> Result<u64> {
        let first = self.byte()?;
        let extra = first.leading_ones() as usize;
        let mut low = [0; 8];
        low[..extra].copy_from_slice(self.take(extra)?);
        let high = match extra {
            0..7 => u64::from(first & (0x7f >> extra)) << (8 * extra),
            _ => 0,
        };
        Ok(u64::from_le_bytes(low) | high)
    }

    /// The number of items that follow, each of which takes at least one byte. A
    /// tiny header can thus not make us allocate much memory.
    fn count(&mut self) -> Result<usize> {
        let count = self.number()?;
        usize::try_from(count)
            .ok()
            .filter(|&n| n <= self.rest.len())
            .ok_or_else(|| Error::corrupt("the table of contents announces more than it contains"))
    }

    /// A number that has to be smaller than `limit`.
    fn index(&mut self, limit: usize) -> Result<usize> {
        let index = self.number()?;
        usize::try_from(index)
            .ok()
            .filter(|&i| i < limit)
            .ok_or_else(|| Error::corrupt("a stream refers to one that does not exist"))
    }

    fn expect(&mut self, id: u8) -> Result<()> {
        if self.byte()? != id {
            return Err(Error::corrupt("the table of contents is damaged"));
        }
        Ok(())
    }

    /// Move past a property that has a length.
    fn skip_property(&mut self) -> Result<()> {
        let len = self.count()?;
        self.take(len).map(|_| ())
    }

    fn bits(&mut self, count: usize) -> Result<Bits<'a>> {
        Ok(Bits(self.take(count.div_ceil(8))?))
    }

    /// Bits that are left out if all of them are set.
    fn defined(&mut self, count: usize) -> Result<Option<Bits<'a>>> {
        Ok(if self.byte()? == 0 {
            Some(self.bits(count)?)
        } else {
            None
        })
    }

    /// Values of which some may be missing.
    fn optional<T>(
        &mut self,
        count: usize,
        defined: Option<Bits<'_>>,
        mut value: impl FnMut(&mut Self) -> Result<T>,
    ) -> Result<Vec<Option<T>>> {
        let mut out = Vec::new();
        for i in 0..count {
            out.push(if defined.is_none_or(|bits| bits.get(i)) {
                Some(value(self)?)
            } else {
                None
            });
        }
        Ok(out)
    }

    fn digests(&mut self, count: usize) -> Result<Vec<Option<u32>>> {
        let defined = self.defined(count)?;
        self.optional(count, defined, Self::u32)
    }

    /// Data can also be in a stream of its own, a possibility nobody uses.
    fn not_external(&mut self) -> Result<()> {
        if self.byte()? != 0 {
            return Err(Error::unsupported_format(
                "parts of the table of contents are stored separately",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Bits<'a>(&'a [u8]);

impl Bits<'_> {
    /// The first bit is the highest one of the first byte.
    fn get(self, index: usize) -> bool {
        self.0
            .get(index / 8)
            .is_some_and(|byte| byte & (0x80 >> (index % 8)) != 0)
    }
}

/// How the packed streams of a folder are turned into its content.
///
/// Usually that is a chain of coders. A folder may also have several packed
/// streams that some coder (BCJ2) puts together, so in general it is a tree.
///
/// ```text
/// N number of coders
///   flags (1): length of the method in the low four bits, 10 = several streams,
///              20 = has properties
///   method | N inputs, N outputs (flag 10) | N length, properties (flag 20)
/// for all coders but the one with the final output: N input, N output it reads
/// inputs that read packed streams, if there are several: N input...
/// ```
#[derive(Debug, PartialEq, Eq)]
pub struct Shape {
    /// The description as it was found, for copying it to another archive.
    pub raw: Box<[u8]>,
    pub coders: Vec<Coder>,
    /// Where the inputs of all coders come from.
    pub inputs: Vec<Origin>,
    /// The coder that returns the content of the folder.
    pub last: usize,
    /// Number of packed streams.
    pub packed: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Coder {
    pub method: u64,
    pub properties: Box<[u8]>,
    /// Which [`Shape::inputs`] belong to it.
    pub inputs: Range<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Packed stream with this number, counted from the first one of the folder.
    Packed(usize),
    Coder(usize),
}

impl Shape {
    pub fn parse(parser: &mut Parser<'_>) -> Result<Self> {
        let before = parser.rest;
        let corrupt = || Error::corrupt("the description of a data block is damaged");
        let count = parser.count()?;
        if count == 0 {
            return Err(corrupt());
        }
        if count > MAX_CODERS {
            return Err(Error::unsupported_method(
                "a data block combines too many methods",
            ));
        }
        let mut coders = Vec::with_capacity(count);
        let mut inputs = 0;
        for _ in 0..count {
            let flags = parser.byte()?;
            let id_len = usize::from(flags & 0x0f);
            if flags & 0xc0 != 0 || id_len > 8 {
                return Err(Error::unsupported_method(
                    "a data block is described in an unknown way",
                ));
            }
            let method = parser
                .take(id_len)?
                .iter()
                .fold(0, |id, &b| id << 8 | u64::from(b));
            let mut own = 1;
            if flags & 0x10 != 0 {
                own = parser.index(MAX_CODERS + 1)?;
                if parser.number()? != 1 {
                    return Err(Error::unsupported_method(
                        "a method returns several streams",
                    ));
                }
            }
            let properties = if flags & 0x20 != 0 {
                let len = parser.count()?;
                parser.take(len)?
            } else {
                &[]
            };
            coders.push(Coder {
                method,
                properties: properties.into(),
                inputs: inputs..inputs + own,
            });
            inputs += own;
        }

        let mut origins = vec![None; inputs];
        let mut used = vec![false; count];
        for _ in 1..count {
            let input = parser.index(inputs)?;
            let coder = parser.index(count)?;
            if used[coder] || origins[input].is_some() {
                return Err(corrupt());
            }
            used[coder] = true;
            origins[input] = Some(Origin::Coder(coder));
        }
        let packed = (inputs + 1).checked_sub(count).ok_or_else(corrupt)?;
        for number in 0..packed {
            let input = if packed == 1 {
                origins.iter().position(Option::is_none)
            } else {
                Some(parser.index(inputs)?).filter(|&i| origins[i].is_none())
            };
            origins[input.ok_or_else(corrupt)?] = Some(Origin::Packed(number));
        }
        let shape = Shape {
            last: used.iter().position(|used| !used).ok_or_else(corrupt)?,
            inputs: origins
                .into_iter()
                .collect::<Option<_>>()
                .ok_or_else(corrupt)?,
            raw: before[..before.len() - parser.rest.len()].into(),
            coders,
            packed,
        };
        // Coders that only feed each other would never be asked for anything.
        if shape.chain().len() != count {
            return Err(corrupt());
        }
        Ok(shape)
    }

    /// All coders, each before those it reads from. The first one returns the
    /// content of the folder. Every output is read only once, so this ends.
    pub fn chain(&self) -> Vec<usize> {
        let mut found = vec![self.last];
        let mut next = 0;
        while let Some(&coder) = found.get(next) {
            next += 1;
            for input in &self.inputs[self.coders[coder].inputs.clone()] {
                if let Origin::Coder(source) = *input {
                    found.push(source);
                }
            }
        }
        found
    }
}

/// Data that is unpacked as a unit. One with several files is a solid block.
#[derive(Debug, Clone)]
pub struct Folder {
    pub shape: Arc<Shape>,
    /// Number of its first packed stream.
    pub first_packed: usize,
    /// Position of the sizes of its coders in [`Streams::unpacked`].
    first_size: usize,
    pub crc: Option<u32>,
    /// Which [`Streams::files`] it contains.
    pub files: Range<usize>,
}

/// The data of one file.
#[derive(Debug, Clone, Copy)]
pub struct FileData {
    pub folder: usize,
    /// Position in the unpacked data of the folder.
    pub offset: u64,
    pub size: u64,
    pub crc: Option<u32>,
}

/// Where data is in the file and how to unpack it.
#[derive(Default)]
pub struct Streams {
    /// The position of each packed stream, counted from the end of the first 32
    /// bytes, and where the last one ends.
    pub packed: Vec<u64>,
    pub folders: Vec<Folder>,
    unpacked: Vec<u64>,
    /// Everything that has data, in the order of the data.
    pub files: Vec<FileData>,
}

impl fmt::Debug for Streams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Streams")
            .field("packed", &self.packed.len())
            .field("folders", &self.folders.len())
            .field("files", &self.files.len())
            .finish()
    }
}

impl Streams {
    /// Size of what a coder of the folder returns.
    pub fn coder_size(&self, folder: &Folder, coder: usize) -> u64 {
        self.unpacked[folder.first_size + coder]
    }

    pub fn coder_sizes(&self, folder: &Folder) -> &[u64] {
        &self.unpacked[folder.first_size..][..folder.shape.coders.len()]
    }

    /// Size of the content of the folder.
    pub fn folder_size(&self, folder: &Folder) -> u64 {
        self.coder_size(folder, folder.shape.last)
    }

    /// Position and length of a packed stream of the folder.
    pub fn packed_stream(&self, folder: &Folder, number: usize) -> (u64, u64) {
        let at = folder.first_packed + number;
        (self.packed[at], self.packed[at + 1] - self.packed[at])
    }

    /// Position and length of everything the folder occupies in the file.
    pub fn packed_range(&self, folder: &Folder) -> (u64, u64) {
        let start = self.packed[folder.first_packed];
        let end = self.packed[folder.first_packed + folder.shape.packed];
        (start, end - start)
    }

    fn parse(parser: &mut Parser<'_>) -> Result<Self> {
        let mut streams = Streams {
            packed: vec![0],
            ..Streams::default()
        };
        let mut id = parser.byte()?;
        if id == id::PACK_INFO {
            streams.parse_packed(parser)?;
            id = parser.byte()?;
        }
        if id == id::UNPACK_INFO {
            streams.parse_folders(parser)?;
            id = parser.byte()?;
        }
        let has_substreams = id == id::SUBSTREAMS;
        streams.parse_files(has_substreams.then_some(&mut *parser))?;
        if has_substreams {
            id = parser.byte()?;
        }
        if id != id::END {
            return Err(Error::corrupt("the table of contents is damaged"));
        }
        Ok(streams)
    }

    fn parse_packed(&mut self, parser: &mut Parser<'_>) -> Result<()> {
        let mut position = parser.number()?;
        let count = parser.count()?;
        self.packed[0] = position;
        loop {
            match parser.byte()? {
                id::END => break,
                id::SIZE if self.packed.len() == 1 => {
                    for _ in 0..count {
                        position = parser
                            .number()?
                            .checked_add(position)
                            .filter(|&end| end <= i64::MAX as u64)
                            .ok_or_else(|| Error::corrupt("the packed data is impossibly large"))?;
                        self.packed.push(position);
                    }
                }
                id::CRC => drop(parser.digests(count)?),
                _ => parser.skip_property()?,
            }
        }
        if self.packed.len() != count + 1 {
            return Err(Error::corrupt("the sizes of the packed data are missing"));
        }
        Ok(())
    }

    fn parse_folders(&mut self, parser: &mut Parser<'_>) -> Result<()> {
        parser.expect(id::FOLDER)?;
        let count = parser.count()?;
        parser.not_external()?;
        let (mut first_packed, mut first_size) = (0, 0);
        let mut previous: Option<Arc<Shape>> = None;
        for _ in 0..count {
            // Many folders are alike. A description says itself where it ends, so
            // whatever begins with a known one is the same.
            let shape = match previous.take() {
                Some(same) if parser.rest.starts_with(&same.raw) => {
                    parser.take(same.raw.len())?;
                    same
                }
                _ => Arc::new(Shape::parse(parser)?),
            };
            previous = Some(Arc::clone(&shape));
            let (packed, coders) = (shape.packed, shape.coders.len());
            self.folders.push(Folder {
                shape,
                first_packed,
                first_size,
                crc: None,
                files: 0..0,
            });
            first_packed += packed;
            first_size += coders;
        }
        if first_packed >= self.packed.len() {
            return Err(Error::corrupt("the packed data of a block is missing"));
        }
        parser.expect(id::UNPACK_SIZE)?;
        for _ in 0..first_size {
            self.unpacked.push(parser.number()?);
        }
        loop {
            match parser.byte()? {
                id::END => return Ok(()),
                id::CRC => {
                    let digests = parser.digests(count)?;
                    for (folder, crc) in self.folders.iter_mut().zip(digests) {
                        folder.crc = crc;
                    }
                }
                _ => parser.skip_property()?,
            }
        }
    }

    /// Divide the content of the folders into files. Without a description there
    /// is one in each folder.
    fn parse_files(&mut self, mut parser: Option<&mut Parser<'_>>) -> Result<()> {
        let mut id = id::END;
        let mut counts = Vec::new();
        if let Some(parser) = &mut parser {
            id = parser.byte()?;
            if id == id::FILES_IN_FOLDER {
                for _ in &self.folders {
                    counts.push(parser.number()?);
                }
                id = parser.byte()?;
            }
        }
        let impossible = || Error::corrupt("the sizes of the files in a block are wrong");
        let mut first = 0;
        for index in 0..self.folders.len() {
            let size = self.folder_size(&self.folders[index]);
            let count = counts.get(index).copied().unwrap_or(1);
            let mut offset = 0;
            if count > 1 {
                let Some(parser) = parser.as_deref_mut().filter(|_| id == id::SIZE) else {
                    return Err(impossible());
                };
                if count - 1 > parser.rest.len() as u64 {
                    return Err(impossible());
                }
                for _ in 1..count {
                    let size = parser.number()?;
                    self.files.push(FileData {
                        folder: index,
                        offset,
                        size,
                        crc: None,
                    });
                    offset = offset.checked_add(size).ok_or_else(impossible)?;
                }
            }
            if count > 0 {
                self.files.push(FileData {
                    folder: index,
                    offset,
                    size: size.checked_sub(offset).ok_or_else(impossible)?,
                    crc: None,
                });
            }
            self.folders[index].files = first..self.files.len();
            first = self.files.len();
        }

        // The checksum of a single file is that of its folder.
        let mut missing = Vec::new();
        for folder in &self.folders {
            if folder.files.len() == 1 && folder.crc.is_some() {
                self.files[folder.files.start].crc = folder.crc;
            } else {
                missing.extend(folder.files.clone());
            }
        }
        let Some(parser) = parser else { return Ok(()) };
        if id == id::SIZE {
            id = parser.byte()?;
        }
        while id != id::END {
            if id == id::CRC {
                let digests = parser.digests(missing.len())?;
                for (&file, crc) in missing.iter().zip(digests) {
                    self.files[file].crc = crc;
                }
            } else {
                parser.skip_property()?;
            }
            id = parser.byte()?;
        }
        Ok(())
    }
}

/// What kind of item a file is, as far as this can be told without its attributes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    /// Has data: number of the entry in [`Streams::files`].
    Data(usize),
    Empty,
    Folder,
}

/// An item in the list of files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRecord {
    pub name: String,
    pub kind: FileKind,
    /// Says that a file of this name was deleted (used for incremental backups).
    pub anti: bool,
    pub attributes: Option<u32>,
    pub created: Option<u64>,
    pub accessed: Option<u64>,
    pub modified: Option<u64>,
}

#[derive(Debug, Default)]
pub struct Header {
    pub streams: Streams,
    pub files: Vec<FileRecord>,
}

/// What stands at the place the first 32 bytes point to.
#[derive(Debug)]
pub enum Top {
    Header(Header),
    /// The header has to be unpacked first.
    Packed(Streams),
}

impl Top {
    pub fn parse(parser: &mut Parser<'_>, limits: &Limits) -> Result<Self> {
        let len = parser.left();
        match parser.byte()? {
            id::HEADER => Header::parse(parser, len, limits).map(Top::Header),
            id::ENCODED_HEADER => Streams::parse(parser).map(Top::Packed),
            _ => Err(Error::corrupt("the table of contents is damaged")),
        }
    }

    /// Whether data could be a table of contents, by the first things in it.
    pub fn may_start(data: &[u8]) -> bool {
        matches!(
            data,
            [id::ENCODED_HEADER, id::PACK_INFO, ..]
                | [id::HEADER, id::MAIN_STREAMS, id::PACK_INFO, ..]
                | [id::HEADER, id::FILES, ..]
        )
    }

    /// Where the packed data it describes ends, which is where it begins itself.
    pub fn packed_end(&self) -> u64 {
        let (Top::Header(Header { streams, .. }) | Top::Packed(streams)) = self;
        streams.packed.last().copied().unwrap_or(0)
    }
}

impl Header {
    fn parse(parser: &mut Parser<'_>, len: usize, limits: &Limits) -> Result<Self> {
        let mut header = Header {
            streams: Streams {
                packed: vec![0],
                ..Streams::default()
            },
            files: Vec::new(),
        };
        let mut id = parser.byte()?;
        if id == id::ARCHIVE_PROPERTIES {
            while parser.byte()? != id::END {
                parser.skip_property()?;
            }
            id = parser.byte()?;
        }
        if id == id::ADDITIONAL_STREAMS {
            Streams::parse(parser)?;
            id = parser.byte()?;
        }
        if id == id::MAIN_STREAMS {
            header.streams = Streams::parse(parser)?;
            id = parser.byte()?;
        }
        if id == id::FILES {
            header.files = parse_file_list(parser, header.streams.files.len(), len, limits)?;
            id = parser.byte()?;
        } else if !header.streams.files.is_empty() {
            return Err(Error::corrupt("the list of files is missing"));
        }
        if id != id::END {
            return Err(Error::corrupt("the table of contents is damaged"));
        }
        Ok(header)
    }
}

/// Every file takes at least one bit in a header of `len` bytes.
fn parse_file_list(
    parser: &mut Parser<'_>,
    with_data: usize,
    len: usize,
    limits: &Limits,
) -> Result<Vec<FileRecord>> {
    let damaged = || Error::corrupt("the list of files is damaged");
    let count = parser.number()?;
    limits.check_entries(count)?;
    let count = usize::try_from(count)
        .ok()
        .filter(|count| count / 8 <= len)
        .ok_or_else(|| Error::corrupt("the list of files announces more than it contains"))?;

    let mut empty_stream = None;
    let (mut empty_file, mut anti) = (None, None);
    let mut names = Vec::new();
    let mut attributes = Vec::new();
    let (mut created, mut accessed, mut modified) = (Vec::new(), Vec::new(), Vec::new());
    loop {
        let id = parser.number()?;
        if id == u64::from(id::END) {
            break;
        }
        let size = parser.count()?;
        let mut data = Parser::new(parser.take(size)?);
        // Unknown properties are allowed to exist.
        let Ok(id) = u8::try_from(id) else { continue };
        match id {
            id::EMPTY_STREAM => empty_stream = Some(data.bits(count)?),
            id::EMPTY_FILE => empty_file = Some(Bits(data.rest)),
            id::ANTI => anti = Some(Bits(data.rest)),
            id::NAMES => {
                data.not_external()?;
                names = parse_names(data.rest, count)?;
            }
            id::CREATED | id::ACCESSED | id::MODIFIED => {
                let defined = data.defined(count)?;
                data.not_external()?;
                let times = data.optional(count, defined, Parser::u64)?;
                match id {
                    id::CREATED => created = times,
                    id::ACCESSED => accessed = times,
                    _ => modified = times,
                }
            }
            id::ATTRIBUTES => {
                let defined = data.defined(count)?;
                data.not_external()?;
                attributes = data.optional(count, defined, Parser::u32)?;
            }
            _ => {}
        }
    }

    let mut names = names.into_iter();
    let (mut data, mut empty) = (0, 0);
    let mut files = Vec::with_capacity(count);
    for index in 0..count {
        let mut is_anti = false;
        let kind = if empty_stream.is_some_and(|bits| bits.get(index)) {
            is_anti = anti.is_some_and(|bits| bits.get(empty));
            let is_file = empty_file.is_some_and(|bits| bits.get(empty));
            empty += 1;
            if is_file {
                FileKind::Empty
            } else {
                FileKind::Folder
            }
        } else {
            data += 1;
            FileKind::Data(data - 1)
        };
        files.push(FileRecord {
            name: names.next().unwrap_or_default(),
            kind,
            anti: is_anti,
            attributes: attributes.get(index).copied().flatten(),
            created: created.get(index).copied().flatten(),
            accessed: accessed.get(index).copied().flatten(),
            modified: modified.get(index).copied().flatten(),
        });
    }
    if data != with_data {
        return Err(damaged());
    }
    Ok(files)
}

/// UTF-16 with a zero after each name.
fn parse_names(data: &[u8], count: usize) -> Result<Vec<String>> {
    let (units, _) = data.as_chunks::<2>();
    let mut units = units.iter().map(|&unit| u16::from_le_bytes(unit));
    let mut names = Vec::with_capacity(count.min(data.len() / 2));
    for _ in 0..count {
        let mut ended = false;
        let name = units.by_ref().take_while(|&unit| {
            ended = unit == 0;
            !ended
        });
        let name = char::decode_utf16(name)
            .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect();
        if !ended {
            return Err(Error::corrupt("the names of the files are incomplete"));
        }
        names.push(name);
    }
    Ok(names)
}

/// A folder of an archive that is being written.
#[derive(Debug)]
pub struct NewFolder {
    /// The description, see [`Shape`].
    pub shape: Arc<[u8]>,
    pub packed_sizes: Vec<u64>,
    /// Size of what each coder returns.
    pub coder_sizes: Vec<u64>,
    /// Needed if the files have no checksums of their own.
    pub crc: Option<u32>,
    pub files: usize,
}

/// A file with data in an archive that is being written.
#[derive(Debug)]
pub struct NewFile {
    /// Whatever its kind says, it has data.
    pub record: FileRecord,
    pub size: u64,
    pub crc: Option<u32>,
}

/// Everything the table of contents of a new archive lists.
#[derive(Debug, Default)]
pub struct Contents {
    pub folders: Vec<NewFolder>,
    /// Files with data, in the order of the data.
    pub files: Vec<NewFile>,
    /// Everything without data. It is listed first.
    pub others: Vec<FileRecord>,
}

impl Contents {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = vec![id::HEADER];
        if !self.folders.is_empty() {
            out.push(id::MAIN_STREAMS);
            put_folders(&mut out, &self.folders, 0);
            self.put_substreams(&mut out);
            out.push(id::END);
        }
        self.put_files(&mut out);
        out.push(id::END);
        out
    }

    /// How the content of the folders is divided into files.
    fn put_substreams(&self, out: &mut Vec<u8>) {
        out.push(id::SUBSTREAMS);
        if self.folders.iter().any(|folder| folder.files != 1) {
            out.push(id::FILES_IN_FOLDER);
            for folder in &self.folders {
                put_number(out, folder.files as u64);
            }
        }
        // The size of the last file of a folder follows from the others.
        let mut sizes = Vec::new();
        let mut digests = Vec::new();
        let mut files = self.files.iter();
        for folder in &self.folders {
            for left in (0..folder.files).rev() {
                let Some(file) = files.next() else { break };
                if left > 0 {
                    put_number(&mut sizes, file.size);
                }
                if folder.files > 1 || folder.crc.is_none() {
                    digests.push(file.crc);
                }
            }
        }
        if !sizes.is_empty() {
            out.push(id::SIZE);
            out.append(&mut sizes);
        }
        put_digests(out, &digests);
        out.push(id::END);
    }

    fn put_files(&self, out: &mut Vec<u8>) {
        let with_data = self.files.iter().map(|file| &file.record);
        let all: Vec<&FileRecord> = self.others.iter().chain(with_data).collect();
        out.push(id::FILES);
        put_number(out, all.len() as u64);
        if !self.others.is_empty() {
            let empty = (0..all.len()).map(|index| index < self.others.len());
            put_property(out, id::EMPTY_STREAM, &to_bits(empty));
            let files = self.others.iter().map(|file| file.kind != FileKind::Folder);
            if files.clone().any(|is_file| is_file) {
                put_property(out, id::EMPTY_FILE, &to_bits(files));
            }
            let anti = self.others.iter().map(|file| file.anti);
            if anti.clone().any(|is_anti| is_anti) {
                put_property(out, id::ANTI, &to_bits(anti));
            }
        }

        let mut names = vec![0];
        for file in &all {
            names.extend(file.name.encode_utf16().flat_map(u16::to_le_bytes));
            names.extend([0; 2]);
        }
        put_property(out, id::NAMES, &names);
        drop(names);
        put_values(
            out,
            id::CREATED,
            all.iter().map(|f| f.created),
            u64::to_le_bytes,
        );
        put_values(
            out,
            id::ACCESSED,
            all.iter().map(|f| f.accessed),
            u64::to_le_bytes,
        );
        put_values(
            out,
            id::MODIFIED,
            all.iter().map(|f| f.modified),
            u64::to_le_bytes,
        );
        // libarchive, on which bsdtar and other programs are based, expects the bytes in
        // another order if only some of the files have attributes, and takes the archive
        // for damaged. Therefore either all have some or none.
        let any = all.iter().any(|file| file.attributes.is_some());
        let attributes = all.iter().map(|file| match file.attributes {
            None if any => Some(links::encode(&plain_kind(file.kind), None, None)),
            given => given,
        });
        put_values(out, id::ATTRIBUTES, attributes, u32::to_le_bytes);
        out.push(id::END);
    }
}

fn plain_kind(kind: FileKind) -> EntryKind {
    match kind {
        FileKind::Folder => EntryKind::Directory,
        _ => EntryKind::File,
    }
}

/// The small header that stands in place of the real one, which is the content of
/// `folder`.
pub fn packed_header(folder: &NewFolder, position: u64) -> Vec<u8> {
    let mut out = vec![id::ENCODED_HEADER];
    put_folders(&mut out, std::slice::from_ref(folder), position);
    out.push(id::END);
    out
}

/// A method of [`methods`](crate::methods) and its properties.
pub type NewCoder = (u64, Vec<u8>);

/// The description of a folder in which the first coder reads the packed data and
/// every other one what the coder before it returns.
pub fn describe_chain(coders: &[NewCoder]) -> Arc<[u8]> {
    let mut out = Vec::new();
    put_number(&mut out, coders.len() as u64);
    for (method, properties) in coders {
        let id = method.to_be_bytes();
        // One byte even for method 0.
        let id = &id[id.iter().position(|&b| b != 0).unwrap_or(id.len() - 1)..];
        let with_properties = if properties.is_empty() { 0 } else { 0x20 };
        out.push(id.len() as u8 | with_properties);
        out.extend(id);
        if !properties.is_empty() {
            put_number(&mut out, properties.len() as u64);
            out.extend(properties);
        }
    }
    for reader in 1..coders.len() as u64 {
        put_number(&mut out, reader);
        put_number(&mut out, reader - 1);
    }
    out.into()
}

/// Where the packed streams are, which begin at `position`, and how to unpack them.
fn put_folders(out: &mut Vec<u8>, folders: &[NewFolder], position: u64) {
    let packed = folders.iter().flat_map(|folder| &folder.packed_sizes);
    out.push(id::PACK_INFO);
    put_number(out, position);
    put_number(out, packed.clone().count() as u64);
    out.push(id::SIZE);
    for &size in packed {
        put_number(out, size);
    }
    out.push(id::END);

    out.push(id::UNPACK_INFO);
    out.push(id::FOLDER);
    put_number(out, folders.len() as u64);
    out.push(0);
    for folder in folders {
        out.extend_from_slice(&folder.shape);
    }
    out.push(id::UNPACK_SIZE);
    for &size in folders.iter().flat_map(|folder| &folder.coder_sizes) {
        put_number(out, size);
    }
    let digests: Vec<_> = folders.iter().map(|folder| folder.crc).collect();
    put_digests(out, &digests);
    out.push(id::END);
}

fn to_bits(values: impl Iterator<Item = bool>) -> Vec<u8> {
    let mut out = Vec::new();
    for (index, value) in values.enumerate() {
        if index % 8 == 0 {
            out.push(0);
        }
        if let (true, Some(last)) = (value, out.last_mut()) {
            *last |= 0x80 >> (index % 8);
        }
    }
    out
}

fn put_property(out: &mut Vec<u8>, id: u8, data: &[u8]) {
    out.push(id);
    put_number(out, data.len() as u64);
    out.extend_from_slice(data);
}

/// Which of the values are present, unless all are.
fn put_defined(out: &mut Vec<u8>, defined: impl Iterator<Item = bool> + Clone) {
    let all = defined.clone().all(|defined| defined);
    out.push(all.into());
    if !all {
        out.append(&mut to_bits(defined));
    }
}

fn put_digests(out: &mut Vec<u8>, digests: &[Option<u32>]) {
    if digests.iter().all(Option::is_none) {
        return;
    }
    out.push(id::CRC);
    put_defined(out, digests.iter().map(Option::is_some));
    out.extend(digests.iter().flatten().flat_map(|crc| crc.to_le_bytes()));
}

/// A property that some files have. Nothing if none has it.
fn put_values<T, const N: usize>(
    out: &mut Vec<u8>,
    id: u8,
    values: impl Iterator<Item = Option<T>> + Clone,
    to_bytes: impl Fn(T) -> [u8; N],
) {
    if values.clone().all(|value| value.is_none()) {
        return;
    }
    let mut data = Vec::new();
    put_defined(&mut data, values.clone().map(|value| value.is_some()));
    data.push(0);
    data.extend(values.flatten().flat_map(to_bytes));
    put_property(out, id, &data);
}

/// Append a number as [`Parser::number`] reads it.
pub fn put_number(out: &mut Vec<u8>, value: u64) {
    let bytes = value.to_le_bytes();
    // `extra` bytes and 7 - `extra` bits of the first byte.
    let extra = (0..8)
        .find(|extra| value >> (7 * (extra + 1)) == 0)
        .unwrap_or(8);
    if extra == 8 {
        out.push(0xff);
        out.extend(bytes);
        return;
    }
    let ones = !(0xff_u8 >> extra);
    out.push(ones | bytes[extra]);
    out.extend(&bytes[..extra]);
}

#[cfg(test)]
mod tests {
    use babydeer_core::ErrorCode;

    use super::*;

    fn parse_top(bytes: &[u8], limits: &Limits) -> Result<Top> {
        Top::parse(&mut Parser::new(bytes), limits)
    }

    #[test]
    fn numbers_use_as_few_bytes_as_possible() {
        for (value, bytes) in [
            (0, &[0][..]),
            (0x7f, &[0x7f]),
            (0x80, &[0x80, 0x80]),
            (0x3fff, &[0xbf, 0xff]),
            (0x4000, &[0xc0, 0x00, 0x40]),
            (0x12_3456, &[0xd2, 0x56, 0x34]),
            (0xffff_ffff, &[0xf0, 0xff, 0xff, 0xff, 0xff]),
            (
                (1 << 56) - 1,
                &[0xfe, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
            ),
            (
                u64::MAX,
                &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
            ),
        ] {
            let mut out = Vec::new();
            put_number(&mut out, value);
            assert_eq!(out, bytes, "{value:#x}");
            let mut parser = Parser::new(bytes);
            assert_eq!(parser.number().unwrap(), value);
            assert!(parser.rest.is_empty());
        }
        for shift in 0..64 {
            for value in [1 << shift, (1_u64 << shift) - 1] {
                let mut out = Vec::new();
                put_number(&mut out, value);
                assert_eq!(Parser::new(&out).number().unwrap(), value);
            }
        }
        assert!(Parser::new(&[0xc0, 0x00]).number().is_err());
    }

    #[test]
    fn start_survives_a_round_trip_and_notices_damage() {
        let start = Start {
            offset: 0x1234,
            size: 77,
            crc: 0xdead_beef,
        };
        let mut bytes = start.to_bytes();
        assert_eq!(Start::parse(&bytes).unwrap(), StartState::Good(start));
        bytes[20] ^= 1;
        assert!(matches!(Start::parse(&bytes).unwrap(), StartState::Damaged));
        bytes[8..].fill(0);
        assert_eq!(Start::parse(&bytes).unwrap(), StartState::Unfinished);
        bytes[0] = 0;
        assert!(Start::parse(&bytes).is_err());
    }

    fn shape(bytes: &[u8]) -> Result<Shape> {
        let mut parser = Parser::new(bytes);
        let shape = Shape::parse(&mut parser)?;
        assert!(parser.rest.is_empty(), "read too little");
        Ok(shape)
    }

    #[test]
    fn a_chain_of_coders_is_resolved() {
        // LZMA2 with one property byte, read by BCJ.
        let bytes = [2, 0x21, 0x21, 1, 24, 4, 3, 3, 1, 3, 1, 0];
        let shape = shape(&bytes).unwrap();
        assert_eq!(&*shape.raw, bytes);
        assert_eq!(shape.last, 1);
        assert_eq!(shape.packed, 1);
        assert_eq!(shape.inputs, [Origin::Packed(0), Origin::Coder(0)]);
        assert_eq!(shape.chain(), [1, 0]);
        assert_eq!(shape.coders[1].method, 0x0303_0103);
        assert_eq!(*shape.coders[0].properties, [24]);
    }

    #[test]
    fn impossible_combinations_are_refused() {
        // A coder that reads its own output, next to one that is complete.
        let circle = [2, 1, 0, 1, 0, 1, 1];
        assert_eq!(shape(&circle).unwrap_err().code(), ErrorCode::Corrupt);
        // Two coders that both read the output of the first one.
        let twice = [3, 1, 0, 1, 0, 1, 0, 1, 0, 2, 0];
        assert_eq!(shape(&twice).unwrap_err().code(), ErrorCode::Corrupt);
        // References to nowhere.
        assert!(shape(&[2, 1, 0, 1, 0, 2, 0]).is_err());
        assert!(shape(&[2, 1, 0, 1, 0, 0, 2]).is_err());
        assert!(shape(&[0]).is_err());
        let several_outputs = [1, 0x11, 0, 1, 2];
        assert_eq!(
            shape(&several_outputs).unwrap_err().code(),
            ErrorCode::UnsupportedMethod
        );
    }

    #[test]
    fn contents_survive_a_round_trip() {
        let file = |name: &str, kind| FileRecord {
            name: name.into(),
            kind,
            anti: false,
            attributes: Some(0x20),
            created: None,
            accessed: None,
            modified: Some(0x01da_1743_8eaf_2000),
        };
        let lzma2 = describe_chain(&[(0x21, vec![24])]);
        let chain = describe_chain(&[(0x06f1_0701, vec![19]), (0x21, vec![24]), (4, vec![])]);
        assert_eq!(*lzma2, [1, 0x21, 0x21, 1, 24]);
        let folder = |shape: &Arc<[u8]>, packed, coder_sizes: &[u64], files| NewFolder {
            shape: Arc::clone(shape),
            packed_sizes: vec![packed],
            coder_sizes: coder_sizes.to_vec(),
            crc: None,
            files,
        };
        let data = |name: &str, size, crc| NewFile {
            record: file(name, FileKind::Empty),
            size,
            crc,
        };
        let mut contents = Contents {
            folders: vec![
                folder(&lzma2, 1000, &[300], 1),
                folder(&chain, 64, &[60, 70_000, 70_000], 3),
                folder(&chain, 16, &[9, 9, 9], 0),
                folder(&lzma2, 5, &[5], 1),
            ],
            files: vec![
                data("하나", 300, Some(1)),
                data("a/b", 60_000, Some(2)),
                data("c", 10_000, None),
                data("d", 0, Some(4)),
                data("e", 5, Some(5)),
            ],
            others: vec![
                file("folder", FileKind::Folder),
                file("empty", FileKind::Empty),
            ],
        };
        contents.others[1].anti = true;
        contents.files[0].record.created = Some(77);

        let parse = |bytes: &[u8]| match parse_top(bytes, &Limits::default()).unwrap() {
            Top::Header(header) => header,
            Top::Packed(_) => panic!("not packed"),
        };
        let header = parse(&contents.to_bytes());
        let all = contents
            .others
            .iter()
            .chain(contents.files.iter().map(|f| &f.record));
        assert_eq!(header.files.len(), 7);
        for (found, expected) in header.files.iter().zip(all) {
            let expected = FileRecord {
                kind: found.kind,
                ..expected.clone()
            };
            assert_eq!(*found, expected);
        }
        let kinds: Vec<_> = header.files[..3].iter().map(|f| f.kind).collect();
        assert_eq!(
            kinds,
            [FileKind::Folder, FileKind::Empty, FileKind::Data(0)]
        );
        let streams = &header.streams;
        for (found, expected) in streams.files.iter().zip(&contents.files) {
            assert_eq!((found.size, found.crc), (expected.size, expected.crc));
        }
        assert_eq!(streams.files[2].offset, 60_000);
        assert_eq!(streams.packed, [0, 1000, 1064, 1080, 1085]);
        let second = &streams.folders[1];
        assert_eq!(second.files, 1..4);
        assert_eq!(second.shape.chain(), [2, 1, 0]);
        assert_eq!(streams.coder_sizes(second), [60, 70_000, 70_000]);
        assert_eq!(streams.folder_size(second), 70_000);
        assert!(streams.folders[2].files.is_empty());

        // A checksum of the folder does as well.
        contents.folders[3].crc = Some(55);
        contents.files[4].crc = None;
        let streams = parse(&contents.to_bytes()).streams;
        assert_eq!(streams.files[4].crc, Some(55));
        assert_eq!(streams.files[1].crc, Some(2));

        let bytes = packed_header(&contents.folders[3], 1080);
        let Top::Packed(streams) = parse_top(&bytes, &Limits::default()).unwrap() else {
            panic!("packed");
        };
        assert_eq!(streams.packed, [1080, 1085]);
        assert_eq!(streams.folders[0].crc, Some(55));
    }

    /// Files from archives without attributes keep none only as long as they are among
    /// themselves.
    #[test]
    fn attributes_have_no_gaps() {
        let contents = |given: [Option<u32>; 4]| {
            let record = |name: &str, kind, attributes| FileRecord {
                name: name.into(),
                kind,
                anti: false,
                attributes,
                created: None,
                accessed: None,
                modified: None,
            };
            let data = |name: &str, attributes| NewFile {
                record: record(name, FileKind::Empty, attributes),
                size: 5,
                crc: Some(1),
            };
            Contents {
                folders: vec![NewFolder {
                    shape: describe_chain(&[(0x21, vec![24])]),
                    packed_sizes: vec![9],
                    coder_sizes: vec![10],
                    crc: None,
                    files: 2,
                }],
                files: vec![data("a", given[2]), data("b", given[3])],
                others: vec![
                    record("folder", FileKind::Folder, given[0]),
                    record("empty", FileKind::Empty, given[1]),
                ],
            }
        };
        let written = |given| {
            let bytes = contents(given).to_bytes();
            let Top::Header(header) = parse_top(&bytes, &Limits::default()).unwrap() else {
                panic!("packed");
            };
            let found: Vec<_> = header.files.iter().map(|f| f.attributes).collect();
            found
        };
        assert_eq!(written([None; 4]), [None; 4]);
        let one = [None, None, None, Some(0x81a4_8020)];
        let all = [0x10, 0x20, 0x20, 0x81a4_8020].map(Some);
        assert_eq!(written(one), all);
        assert_eq!(written(all), all);
    }

    #[test]
    fn tiny_headers_cannot_announce_many_files() {
        let mut bytes = vec![id::HEADER, id::FILES];
        put_number(&mut bytes, 1 << 40);
        bytes.extend([id::END, id::END]);
        let code = |limits: &Limits| parse_top(&bytes, limits).unwrap_err().code();
        assert_eq!(code(&Limits::default()), ErrorCode::LimitExceeded);
        assert_eq!(code(&Limits::unlimited()), ErrorCode::Corrupt);
    }
}
