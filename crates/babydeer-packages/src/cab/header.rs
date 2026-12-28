//! What stands in front of the data of a single cabinet.

use std::io::{BufRead, BufReader, Read};

use babydeer_core::{
    Ctx, Error, Result,
    source::{SharedSource, SourceExt},
};

use super::MAGIC;
use crate::fields::Fields;

pub(super) const HEADER_LEN: usize = 36;
pub(super) const FOLDER_LEN: usize = 8;
pub(super) const FILE_LEN: usize = 16;

/// Names have no more than 255 bytes, but not every program knows that.
const LONGEST_NAME: u64 = 4096;

const HAS_PREVIOUS: u16 = 1;
const HAS_NEXT: u16 = 2;
const HAS_RESERVE: u16 = 4;

/// Where files are that do not begin or end in this cabinet.
const FROM_PREVIOUS: u16 = 0xfffd;
const TO_NEXT: u16 = 0xfffe;
const FROM_PREVIOUS_TO_NEXT: u16 = 0xffff;

/// The part that every cabinet has.
#[derive(Debug, Clone, Copy)]
pub(super) struct Header {
    size: u32,
    files_at: u32,
    version: [u8; 2],
    folders: u16,
    files: u16,
    flags: u16,
    set: u16,
    number: u16,
}

impl Header {
    pub fn new(data: &[u8]) -> Option<Self> {
        let mut fields = Fields(data.strip_prefix(MAGIC)?);
        let size = fields.u32()?;
        fields.u32()?;
        let files_at = fields.u32()?;
        fields.u32()?;
        Some(Header {
            size,
            files_at,
            version: fields.array()?,
            folders: fields.u16()?,
            files: fields.u16()?,
            flags: fields.u16()?,
            set: fields.u16()?,
            number: fields.u16()?,
        })
    }

    /// Whether this is really a cabinet, and not just the signature somewhere in a program.
    pub fn is_plausible(&self) -> bool {
        self.version[1] == 1
            && self.files_at as usize >= HEADER_LEN
            && self.files_at <= self.size
            && self.folders > 0
    }
}

/// Which folder a file is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Place {
    pub folder: usize,
    pub from_previous: bool,
    pub to_next: bool,
}

#[derive(Debug, Clone)]
pub(super) struct FileRecord {
    pub place: Place,
    pub offset: u32,
    pub size: u32,
    pub date: u16,
    pub time: u16,
    pub attributes: u16,
    pub name: Vec<u8>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct FolderRecord {
    /// Where the first data record is.
    pub at: u32,
    pub records: u16,
    pub method: u16,
}

/// A single cabinet.
#[derive(Debug)]
pub(super) struct Cabinet {
    pub set: u16,
    /// Its place in the set.
    pub number: u16,
    pub previous: Option<Vec<u8>>,
    pub next: Option<Vec<u8>>,
    /// Bytes in front of the data of every record.
    pub reserve: u8,
    pub folders: Vec<FolderRecord>,
    pub files: Vec<FileRecord>,
    pub damaged: bool,
}

impl Cabinet {
    /// Read everything but the data. `known` files are in the archive already.
    pub fn read(source: &SharedSource, lenient: bool, known: usize, ctx: &Ctx) -> Result<Self> {
        let start = source.read_up_to_at(0, HEADER_LEN)?;
        if !start.starts_with(MAGIC) {
            return Err(Error::corrupt("this is not a cabinet"));
        }
        let header = Header::new(&start).ok_or_else(cut_off)?;
        if header.version[1] != 1 {
            let [minor, major] = header.version;
            let message = format!("cabinets of version {major}.{minor} are not supported");
            return Err(Error::unsupported_format(message));
        }
        let mut cabinet = Cabinet {
            set: header.set,
            number: header.number,
            previous: None,
            next: None,
            reserve: 0,
            folders: Vec::new(),
            files: Vec::new(),
            damaged: false,
        };
        match cabinet.read_lists(source, &header, known, ctx) {
            Err(e) if lenient && !e.is_fatal() => cabinet.damaged = true,
            result => result?,
        }
        Ok(cabinet)
    }

    fn read_lists(
        &mut self,
        source: &SharedSource,
        header: &Header,
        known: usize,
        ctx: &Ctx,
    ) -> Result<()> {
        let mut input = BufReader::new(source.cursor_at(HEADER_LEN as u64, u64::MAX));
        let mut folder_reserve = 0;
        if header.flags & HAS_RESERVE != 0 {
            let [low, high, folder, data] = array(&mut input)?;
            skip(&mut input, u16::from_le_bytes([low, high]).into())?;
            folder_reserve = folder;
            self.reserve = data;
        }
        if header.flags & HAS_PREVIOUS != 0 {
            self.previous = Some(name(&mut input)?);
            name(&mut input)?;
        }
        if header.flags & HAS_NEXT != 0 {
            self.next = Some(name(&mut input)?);
            name(&mut input)?;
        }
        for _ in 0..header.folders {
            let record: [u8; FOLDER_LEN] = array(&mut input)?;
            skip(&mut input, folder_reserve.into())?;
            let mut fields = Fields(&record);
            let folder = (fields.u32(), fields.u16(), fields.u16());
            if let (Some(at), Some(records), Some(method)) = folder {
                self.folders.push(FolderRecord {
                    at,
                    records,
                    method,
                });
            }
        }

        let mut input = BufReader::new(source.cursor_at(header.files_at.into(), u64::MAX));
        for count in 0..usize::from(header.files) {
            if count % 1024 == 0 {
                ctx.check_cancelled()?;
                ctx.limits().check_entries((known + count) as u64)?;
            }
            let record: [u8; FILE_LEN] = array(&mut input)?;
            let name = name(&mut input)?;
            let place = |folder: u16| {
                let last = self.folders.len().checked_sub(1);
                let (folder, from_previous, to_next) = match folder {
                    FROM_PREVIOUS => (0, true, false),
                    TO_NEXT => (last?, false, true),
                    FROM_PREVIOUS_TO_NEXT => (0, true, true),
                    folder => (folder.into(), false, false),
                };
                let is_there = folder < self.folders.len();
                is_there.then_some(Place {
                    folder,
                    from_previous,
                    to_next,
                })
            };
            let mut fields = Fields(&record);
            let file = || {
                Some(FileRecord {
                    size: fields.u32()?,
                    offset: fields.u32()?,
                    place: place(fields.u16()?)?,
                    date: fields.u16()?,
                    time: fields.u16()?,
                    attributes: fields.u16()?,
                    name,
                })
            };
            let file = file();
            self.files.push(file.ok_or_else(|| {
                Error::corrupt("a file of the cabinet is in a folder that does not exist")
            })?);
        }
        Ok(())
    }

    /// Whether a file that began in an earlier cabinet goes on here.
    pub fn is_continued(&self) -> bool {
        self.files.iter().any(|file| file.place.from_previous)
    }

    /// Whether a file goes on in the next cabinet.
    pub fn continues(&self) -> bool {
        self.files.iter().any(|file| file.place.to_next)
    }
}

fn cut_off() -> Error {
    Error::truncated("the cabinet ends before its list of files")
}

fn array<const N: usize>(input: &mut impl Read) -> Result<[u8; N]> {
    let mut array = [0; N];
    match input.read_exact(&mut array) {
        Ok(()) => Ok(array),
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Err(cut_off()),
        Err(e) => Err(e.into()),
    }
}

fn skip(input: &mut impl BufRead, len: u64) -> Result<()> {
    match std::io::copy(&mut input.take(len), &mut std::io::sink())? {
        n if n == len => Ok(()),
        _ => Err(cut_off()),
    }
}

/// Text that ends with a zero, which is left out.
fn name(input: &mut impl BufRead) -> Result<Vec<u8>> {
    let mut name = Vec::new();
    input.take(LONGEST_NAME).read_until(0, &mut name)?;
    match name.pop() {
        Some(0) => Ok(name),
        Some(_) if name.len() as u64 + 1 == LONGEST_NAME => {
            Err(Error::corrupt("a name in the cabinet is too long"))
        }
        _ => Err(cut_off()),
    }
}
