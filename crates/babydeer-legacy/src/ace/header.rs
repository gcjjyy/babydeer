//! Reading headers.
//!
//! All numbers are little-endian. Every header begins in the same way:
//!
//! ```text
//! u16  checksum: the lower half of the CRC-32 (without its final inversion) of all
//!      that follows the size
//! u16  size of what follows
//! u8   kind: 0 main header, 1 file, 2 data for repairs, 3 file with sizes of 64 bits,
//!      4 and 5 data for repairs with sizes of 64 bits
//! u16  flags
//! ```
//!
//! If the first flag is set, the next field is the size of the data behind the header:
//! a u64 for the kinds 3 to 5, otherwise a u32.
//!
//! ```text
//! main header                              file
//! u8[7] "**ACE**"                          u32/u64 packed size
//! u8    version needed: 10 or 20           u32/u64 size
//! u8    version of the program             u32     DOS time and date
//! u8    operating system                   u32     attributes as in Windows
//! u8    number of the volume, from 0       u32     CRC-32 without the final inversion
//! u32   DOS time and date                  u8      method
//! u8[8] reserved                           u8      effort of the packer, 0 to 5
//! u8    length of the text that follows    u16     size of the window
//!       text of an unregistered version    u16     reserved
//! u16   size of the packed comment         u16     length of the name
//!       packed comment, if flagged                 name with backslashes
//!                                          u16     size of the packed comment
//!                                                  packed comment, if flagged
//!                                          u16     size of the access rights
//!                                                  access rights, if flagged
//! ```

use std::ops::Range;

use babydeer_core::{
    ctx::Ctx,
    error::{Error, Result},
    time::{self, Timestamp},
};

use crate::{
    fields::Fields,
    peek::Peeker,
    scan::{self, Budget, Signature},
};

pub(super) const MAGIC: [u8; 7] = *b"**ACE**";
/// Where it is, from the beginning of the main header.
pub(super) const MAGIC_OFFSET: usize = 7;

mod flag {
    /// There is data behind the header.
    pub const DATA: u16 = 0x0001;
    pub const COMMENT: u16 = 0x0002;
    /// Main header: there are several volumes.
    pub const VOLUMES: u16 = 0x0800;
    /// The file began in the volume before.
    pub const CONTINUATION: u16 = 0x1000;
    /// The file goes on in the next volume.
    pub const CONTINUES: u16 = 0x2000;
    pub const ENCRYPTED: u16 = 0x4000;
    /// The file, or in the main header all of them, may refer to the files before.
    pub const SOLID: u16 = 0x8000;
    /// Those that no file has.
    pub const UNKNOWN: u16 = 0x0bf8;
}

#[derive(Debug)]
pub(super) struct Header {
    pub content: Content,
    /// Where the data behind the header begins.
    pub data: u64,
    pub data_len: u64,
}

#[derive(Debug)]
pub(super) enum Content {
    Main(Main),
    File(File),
    /// Data for repairs, or something unknown.
    Other,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Main {
    flags: u16,
    /// The version needed for unpacking, times 10.
    pub version: u8,
    os: u8,
    pub volume: u8,
    pub packed_comment: Vec<u8>,
}

#[derive(Debug, Clone)]
pub(super) struct File {
    flags: u16,
    pub size: u64,
    time: u32,
    attributes: u32,
    pub crc: u32,
    pub method: u8,
    pub name: Vec<u8>,
    pub packed_comment: Vec<u8>,
}

/// Read the header at `start`.
pub(super) fn read(file: &mut Peeker, start: u64) -> Result<Header> {
    let head = file.get(start, 4)?;
    let checksum = [head[0], head[1]];
    let len = u16::from_le_bytes([head[2], head[3]]);
    let content = file.get(start + 4, len.into())?;
    let crc = !crc32fast::hash(content) as u16;
    if crc.to_le_bytes() != checksum {
        return Err(Error::checksum("the checksum of a header is wrong"));
    }
    let data = start + 4 + u64::from(len);
    parse(content, data).ok_or_else(|| Error::corrupt("a header is too short"))
}

fn parse(bytes: &[u8], data: u64) -> Option<Header> {
    let mut fields = Fields(bytes);
    let kind = fields.u8()?;
    let flags = fields.u16()?;
    let has_large_sizes = matches!(kind, 3..=5);
    let size = |fields: &mut Fields| {
        if has_large_sizes {
            fields.u64()
        } else {
            fields.u32().map(u64::from)
        }
    };
    let data_len = if flags & flag::DATA != 0 {
        size(&mut fields)?
    } else {
        0
    };
    let content = match kind {
        0 => {
            if fields.array()? != MAGIC {
                return None;
            }
            let [version, _, os, volume] = fields.array()?;
            // The time when the archive was made, and something unknown.
            fields.bytes(4 + 8)?;
            let text_len = fields.u8()?;
            fields.bytes(text_len.into())?;
            Content::Main(Main {
                flags,
                version,
                os,
                volume,
                packed_comment: packed_comment(flags, &mut fields),
            })
        }
        1 | 3 => {
            let size = size(&mut fields)?;
            let (time, attributes, crc) = (fields.u32()?, fields.u32()?, fields.u32()?);
            let [method, _] = fields.array()?;
            // The size of the window and something unknown.
            fields.bytes(4)?;
            let name_len = fields.u16()?;
            Content::File(File {
                flags,
                size,
                time,
                attributes,
                crc: !crc,
                method,
                name: fields.bytes(name_len.into())?.to_vec(),
                packed_comment: packed_comment(flags, &mut fields),
            })
        }
        _ => Content::Other,
    };
    Some(Header {
        content,
        data,
        data_len,
    })
}

fn packed_comment(flags: u16, fields: &mut Fields) -> Vec<u8> {
    if flags & flag::COMMENT == 0 {
        return Vec::new();
    }
    let packed = fields.u16().and_then(|len| fields.bytes(len.into()));
    packed.unwrap_or_default().to_vec()
}

/// Position of the first intact main header in `range`.
pub(super) fn find_main(
    file: &mut Peeker,
    range: Range<u64>,
    budget: &mut Budget,
    ctx: &Ctx,
) -> Result<Option<u64>> {
    const SIGNATURE: Signature = Signature {
        len: MAGIC_OFFSET + MAGIC.len(),
        is_candidate: |bytes| bytes[MAGIC_OFFSET..] == MAGIC,
    };
    let check = |file: &mut Peeker, at| matches!(read(file, at), Ok(header) if matches!(header.content, Content::Main(_)));
    scan::find(file, range, &SIGNATURE, budget, ctx, check)
}

/// Position of the first intact header of a file in `range`. Because their checksums
/// are short, only headers without anything unusual are accepted.
pub(super) fn find_file(
    file: &mut Peeker,
    range: Range<u64>,
    budget: &mut Budget,
    ctx: &Ctx,
) -> Result<Option<u64>> {
    const SIGNATURE: Signature = Signature {
        len: 7,
        is_candidate: |bytes| {
            let len = u16::from_le_bytes([bytes[2], bytes[3]]);
            // Names are not longer than 260 letters, but there may be a comment.
            matches!(bytes[4], 1 | 3) && is_plausible(bytes) && len < 4096
        },
    };
    let check = |file: &mut Peeker, at| match read(file, at) {
        Ok(header) => match header.content {
            Content::File(file) => file.method <= 2 && !file.name.is_empty(),
            _ => false,
        },
        Err(_) => false,
    };
    scan::find(file, range, &SIGNATURE, budget, ctx, check)
}

/// Whether bytes behind the last header look like another one, although a damaged one.
pub(super) fn is_plausible(bytes: &[u8]) -> bool {
    let Some(&[kind, flags_low, flags_high]) = bytes.get(4..7) else {
        return false;
    };
    let flags = u16::from_le_bytes([flags_low, flags_high]);
    matches!(kind, 1..=5) && flags & flag::DATA != 0 && flags & flag::UNKNOWN == 0
}

impl Main {
    pub fn is_solid(&self) -> bool {
        self.flags & flag::SOLID != 0
    }

    /// Whether there can be other volumes. Nothing tells which one is the last.
    pub fn has_volumes(&self) -> bool {
        self.flags & flag::VOLUMES != 0
    }
}

impl File {
    pub fn is_solid(&self) -> bool {
        self.flags & flag::SOLID != 0
    }

    pub fn is_encrypted(&self) -> bool {
        self.flags & flag::ENCRYPTED != 0
    }

    /// Whether the file goes on in the next volume.
    pub fn continues(&self) -> bool {
        self.flags & flag::CONTINUES != 0
    }

    /// Whether the file began in the volume before.
    pub fn is_continuation(&self) -> bool {
        self.flags & flag::CONTINUATION != 0
    }

    pub fn is_directory(&self) -> bool {
        self.attributes & 0x10 != 0
    }

    pub fn modified(&self) -> Option<Timestamp> {
        time::from_dos_u32(self.time)
    }

    pub fn dos_attributes(&self, main: &Main) -> Option<u32> {
        // MS-DOS, OS/2, Windows 95 and Windows NT. The upper half has nothing useful.
        matches!(main.os, 0 | 1 | 2 | 5).then_some(self.attributes & 0xffff)
    }
}
