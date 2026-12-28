//! What stands in front of the members, and behind the last one.
//!
//! ```text
//! 0   1a
//! 1   method, 0 for the end of the archive
//! 2   name, 13 bytes, ends with a zero byte
//! 15  packed size u32
//! 19  MS-DOS date and time
//! 23  CRC-16 of the content
//! 25  size u32, missing for method 1
//! 29  packed data
//! ```
//!
//! Programs for RISC OS (Spark, ArcFS) set the highest bit of the method and have twelve
//! more bytes in front of the data: load address, execution address and attributes. If
//! the upper twelve bits of the load address are set, the lower eight and the execution
//! address are the time in centiseconds since 1900.

use babydeer_core::{
    error::{Error, Result},
    time::{self, Timestamp},
};

use crate::{fields::Fields, peek::Peeker};

pub(super) const MARK: u8 = 0x1a;

pub(super) mod kind {
    pub const END: u8 = 0;
    pub const OLD_STORED: u8 = 1;
    /// Information about the archive, a member, or the operating system.
    pub const INFO: std::ops::RangeInclusive<u8> = 20..=22;
    /// The data is an archive with the members of a folder.
    pub const FOLDER: u8 = 30;
    pub const FOLDER_END: u8 = 31;
}

/// The longest header.
const MAX_LEN: usize = 29 + 12;

#[derive(Debug, Clone)]
pub(super) struct Header {
    pub method: u8,
    pub name: Vec<u8>,
    pub packed_size: u32,
    pub size: u32,
    pub crc: u16,
    pub modified: Option<Timestamp>,
    /// Where the data begins.
    pub data: u64,
}

impl Header {
    /// Where the next header should be.
    pub fn end(&self) -> u64 {
        self.data + u64::from(self.packed_size)
    }
}

#[derive(Debug, Clone)]
pub(super) enum Record {
    Member(Header),
    /// The end of the archive or of a folder.
    End,
}

/// Whether a method number can occur at all.
fn is_method(byte: u8) -> bool {
    matches!(byte & 0x7f, 0..=11 | 20..=22 | 30..=31) || byte == 0xff
}

/// Read what is at `offset`.
pub(super) fn read(file: &mut Peeker, offset: u64) -> Result<Record> {
    let left = file.source().size().saturating_sub(offset);
    let left = usize::try_from(left).map_or(MAX_LEN, |left| left.min(MAX_LEN));
    let bytes = file.get(offset, left)?;
    let mut fields = Fields(bytes);
    match (fields.u8(), fields.u8()) {
        (Some(MARK), Some(byte)) if is_method(byte) => match byte & 0x7f {
            kind::END | kind::FOLDER_END => Ok(Record::End),
            _ => {
                let header = member(fields, byte, offset, bytes.len());
                header.ok_or_else(|| Error::truncated("the header of a file is incomplete"))?
            }
        },
        (Some(MARK), None) | (None, _) => Err(Error::truncated(
            "the archive has no end, a part is missing",
        )),
        _ => Err(Error::corrupt("there is no header where one should be")),
    }
}

fn member(mut fields: Fields<'_>, byte: u8, offset: u64, len: usize) -> Option<Result<Record>> {
    let is_spark = byte & 0x80 != 0;
    let method = byte & 0x7f;
    let name = fields.bytes(13)?;
    let name = name.split(|&c| c == 0).next().unwrap_or(name);
    if name.is_empty() || name.iter().any(|&c| c < b' ') {
        let message = "a file has an invalid name";
        return Some(Err(Error::corrupt(message)));
    }
    let packed_size = fields.u32()?;
    let (date, time) = (fields.u16()?, fields.u16()?);
    let crc = fields.u16()?;
    let size = if method == kind::OLD_STORED {
        packed_size
    } else {
        fields.u32()?
    };
    let mut modified = time::from_dos(date, time);
    if is_spark {
        let (load, exec) = (fields.u32()?, fields.u32()?);
        fields.u32()?;
        if load >> 20 == 0xfff {
            // 1900 to 1970 in seconds.
            const EPOCH: i64 = 2_208_988_800;
            let ticks = i64::from(load & 0xff) << 32 | i64::from(exec);
            modified = time::from_unix(ticks / 100 - EPOCH);
        }
    }
    let used = len - fields.0.len();
    Some(Ok(Record::Member(Header {
        method,
        name: name.to_vec(),
        packed_size,
        size,
        crc,
        modified,
        data: offset + used as u64,
    })))
}

/// What PAK writes behind the end of the archive.
#[derive(Debug, Default)]
pub(super) struct Trailer {
    /// Whether there is one.
    pub exists: bool,
    pub comment: Option<Vec<u8>>,
    /// Comments and folders of members, by number. The first one has the number 0.
    pub comments: Vec<(usize, Vec<u8>)>,
    pub folders: Vec<(usize, Vec<u8>)>,
}

/// Read the records of PAK: `fe`, type, number of the member or 0 for the archive, size
/// u32, text. The last one has the type 0 and nothing else.
pub(super) fn read_trailer(file: &mut Peeker, mut offset: u64) -> Trailer {
    const MAX_TEXT: u32 = 64 * 1024;
    const MAX_RECORDS: usize = 100_000;
    let mut trailer = Trailer::default();
    for _ in 0..MAX_RECORDS {
        let Ok(&[0xfe, kind]) = file.get(offset, 2) else {
            break;
        };
        trailer.exists = true;
        if kind == 0 {
            break;
        }
        let Ok(&[_, _, n0, n1, l0, l1, l2, l3]) = file.get(offset, 8) else {
            break;
        };
        let number = usize::from(u16::from_le_bytes([n0, n1]));
        let len = u32::from_le_bytes([l0, l1, l2, l3]);
        if matches!(kind, 1 | 2) && (1..=MAX_TEXT).contains(&len) {
            let Ok(text) = file.get(offset + 8, len as usize) else {
                break;
            };
            let text = text.split(|&c| c == 0).next().unwrap_or(text).to_vec();
            match (kind, number.checked_sub(1)) {
                (1, None) => trailer.comment = Some(text),
                (1, Some(member)) => trailer.comments.push((member, text)),
                (_, Some(member)) => trailer.folders.push((member, text)),
                _ => {}
            }
        }
        offset += 8 + u64::from(len);
    }
    trailer
}
