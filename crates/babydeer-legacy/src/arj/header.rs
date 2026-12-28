//! Reading headers.
//!
//! All numbers are little-endian. Every header, also the main one, looks like this:
//!
//! ```text
//! u8[2] 0x60 0xEA
//! u16   size of the basic header, 2600 at most; 0 ends the archive
//!       basic header
//! u32   CRC-32 of the basic header
//!       extended headers: u16 size, content, u32 CRC-32 of the content
//! u16   0
//! ```
//!
//! | offset | basic header of a member | main header |
//! |--------|--------------------------|-------------|
//! |  0 | u8 size of the part before the name, at least 30 | the same |
//! |  1 | u8 version of the program | the same |
//! |  2 | u8 version needed for unpacking | the same |
//! |  3 | u8 operating system | the same |
//! |  4 | u8 flags | the same, partly with another meaning |
//! |  5 | u8 method | u8 version of the security envelope |
//! |  6 | u8 kind of member | u8 2 |
//! |  7 | u8 modifier of the password | - |
//! |  8 | u32 time of modification | u32 time of creation |
//! | 12 | u32 packed size | u32 time of modification |
//! | 16 | u32 size | - |
//! | 20 | u32 CRC-32 of the content | - |
//! | 24 | u16 where the name without folders begins | - |
//! | 26 | u16 permissions or attributes | - |
//! | 28 | u8 first chapter | u8 kind of encryption |
//! | 29 | u8 last chapter | u8 number of chapters |
//! | 30 | u32 position in the file (volumes) | u8 -, u8 more flags |
//! | 34 | u32 time of access, u32 time of creation, u32 size of the whole file | |
//!
//! Name and comment follow, both ended by a zero byte.
//!
//! Times are DOS times, but Unix times if a newer ARJ for Unix has made the archive.
//!
//! Extended headers begin with a letter and a byte that is not zero if the content is
//! continued in the next volume. Those of interest are:
//!
//! ```text
//! 'U' u8 kind of file (3 bits: 0 FIFO, 1 hard link, 2 symbolic link, 3 and 4
//!     devices), length of the target (5 bits; 31: u16 length follows), target
//! 'O' u8 length, name of the user, and if there is one, zero and name of the group
//! 'o' u8 length (8), u32 user id, u32 group id
//! ```

use std::ops::Range;

use babydeer_core::{
    ctx::Ctx,
    entry::EntryKind,
    error::{Error, Result},
    time::{self, Timestamp},
};

use crate::{
    fields::Fields,
    peek::Peeker,
    scan::{self, Budget, Signature},
};

pub(super) const MAGIC: [u8; 2] = [0x60, 0xea];

const MAX_LEN: usize = 2600;

/// Extended headers of a member that are read. ARJ itself writes no more than three.
const MAX_EXTENSIONS: usize = 64;

/// Kinds of members.
pub(super) mod kind {
    pub const MAIN: u8 = 2;
    pub const DIRECTORY: u8 = 3;
    pub const VOLUME_LABEL: u8 = 4;
    pub const CHAPTER_LABEL: u8 = 5;
    pub const UNIX_SPECIAL: u8 = 6;
}

mod flag {
    pub const ENCRYPTED: u8 = 0x01;
    /// The archive or the file continues in the next volume.
    pub const CONTINUES: u8 = 0x04;
    /// The file began in an earlier volume.
    pub const CONTINUATION: u8 = 0x08;
    /// An old version of a file.
    pub const BACKUP: u8 = 0x20;
}

/// What a header says.
#[derive(Debug, Clone, Default)]
pub(super) struct Header {
    version: u8,
    os: u8,
    flags: u8,
    pub method: u8,
    pub kind: u8,
    pub modifier: u8,
    /// As stored, because it is needed for decryption.
    pub time: u32,
    pub packed_size: u32,
    pub size: u32,
    pub crc: u32,
    mode: u16,
    byte28: u8,
    /// The last chapter the member belongs to, or in the main header the current one.
    pub last_chapter: u8,
    /// Bytes 30 to 33.
    extra: [u8; 4],
    accessed: u32,
    created: u32,
    pub name: Vec<u8>,
    pub comment: Vec<u8>,
    /// Whether the member is a hard link rather than a symbolic one, and its target.
    /// There is none for devices and pipes, which are of the same kind.
    link: Option<(bool, Vec<u8>)>,
    pub user: Vec<u8>,
    pub group: Vec<u8>,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    /// Where the packed data or the next header begins.
    pub end: u64,
}

fn corrupt(message: &'static str) -> Error {
    Error::corrupt(message)
}

/// Read the header at `start`. Returns `None` for the end of the archive.
pub(super) fn read(file: &mut Peeker, start: u64) -> Result<Option<Header>> {
    let head = file.get(start, 4)?;
    if !head.starts_with(&MAGIC) {
        return Err(corrupt("there is no header where one belongs"));
    }
    let len = usize::from(u16::from_le_bytes([head[2], head[3]]));
    if len == 0 {
        return Ok(None);
    }
    if len > MAX_LEN {
        return Err(corrupt("a header is too long"));
    }
    let mut at = start + 4;
    let mut header = Header::parse(checked(file, at, len)?)?;
    at += len as u64 + 4;
    for _ in 0..MAX_EXTENSIONS {
        let len = file.get(at, 2)?;
        let len = usize::from(u16::from_le_bytes([len[0], len[1]]));
        at += 2;
        if len == 0 {
            header.end = at;
            return Ok(Some(header));
        }
        header.extend(checked(file, at, len)?);
        at += len as u64 + 4;
    }
    Err(corrupt("a member has too many headers"))
}

/// Bytes that are followed by their CRC-32.
fn checked(file: &mut Peeker, at: u64, len: usize) -> Result<&[u8]> {
    let bytes = file.get(at, len + 4)?;
    let (content, crc) = bytes.split_at(len);
    if crc32fast::hash(content).to_le_bytes() != crc {
        return Err(Error::checksum("the checksum of a header is wrong"));
    }
    Ok(content)
}

/// Position of the first intact header in `range` for which `check` is true.
pub(super) fn find(
    file: &mut Peeker,
    range: Range<u64>,
    budget: &mut Budget,
    ctx: &Ctx,
    check: impl Fn(&Header) -> bool,
) -> Result<Option<u64>> {
    const SIGNATURE: Signature = Signature {
        len: 4,
        is_candidate: |bytes| {
            let len = u16::from_le_bytes([bytes[2], bytes[3]]);
            bytes.starts_with(&MAGIC) && (1..=MAX_LEN as u16).contains(&len)
        },
    };
    scan::find(
        file,
        range,
        &SIGNATURE,
        budget,
        ctx,
        |file, at| matches!(read(file, at), Ok(Some(header)) if check(&header)),
    )
}

impl Header {
    fn parse(basic: &[u8]) -> Result<Header> {
        let incomplete = || corrupt("a header is too short");
        let first_len = usize::from(*basic.first().ok_or_else(incomplete)?);
        let (first, texts) = basic
            .split_at_checked(first_len)
            .filter(|_| first_len >= 30)
            .ok_or_else(incomplete)?;
        let mut fields = Fields(first);
        let [_, version, _, os, flags, method, kind, modifier] =
            fields.array().ok_or_else(incomplete)?;
        let mut number = || fields.u32().ok_or_else(incomplete);
        let (time, packed_size, size, crc) = (number()?, number()?, number()?, number()?);
        fields.bytes(2);
        let mode = fields.u16().ok_or_else(incomplete)?;
        let [byte28, last_chapter] = fields.array().ok_or_else(incomplete)?;
        let extra = fields.array().unwrap_or_default();
        let (accessed, created) = (fields.u32(), fields.u32());
        let mut texts = texts.split(|&b| b == 0);
        let mut text = || texts.next().unwrap_or_default().to_vec();
        Ok(Header {
            version,
            os,
            flags,
            method,
            kind,
            modifier,
            time,
            packed_size,
            size,
            crc,
            mode,
            byte28,
            last_chapter,
            extra,
            accessed: accessed.unwrap_or(0),
            created: created.unwrap_or(0),
            name: text(),
            comment: text(),
            ..Header::default()
        })
    }

    fn extend(&mut self, extension: &[u8]) {
        let mut fields = Fields(extension);
        // Only short texts are of interest, which are never continued.
        let Some([letter, 0]) = fields.array() else {
            return;
        };
        match letter {
            b'U' => {
                let Some(first) = fields.u8() else { return };
                let len = match first & 31 {
                    31 => fields.u16().unwrap_or(0),
                    len => len.into(),
                };
                let target = fields.bytes(len.into()).unwrap_or_default().to_vec();
                self.link = match first >> 5 {
                    1 => Some((true, target)),
                    2 => Some((false, target)),
                    _ => None,
                };
            }
            b'O' => {
                let len = fields.u8().unwrap_or(0);
                let owner = fields.bytes(len.into()).unwrap_or_default();
                let mut names = owner.splitn(2, |&b| b == 0);
                self.user = names.next().unwrap_or_default().to_vec();
                self.group = names.next().unwrap_or_default().to_vec();
            }
            b'o' => {
                fields.u8();
                self.uid = fields.u32();
                self.gid = fields.u32();
            }
            _ => {}
        }
    }

    pub fn is_main(&self) -> bool {
        self.kind == kind::MAIN
    }

    pub fn is_encrypted(&self) -> bool {
        self.flags & flag::ENCRYPTED != 0
    }

    /// Whether the archive (for the main header) or the file continues in the next
    /// volume.
    pub fn continues(&self) -> bool {
        self.flags & flag::CONTINUES != 0
    }

    /// Whether the file began in an earlier volume.
    pub fn is_continuation(&self) -> bool {
        self.flags & flag::CONTINUATION != 0
    }

    /// Whether the member belongs to an earlier state of the archive, of which `current`
    /// is the last chapter.
    pub fn is_outdated(&self, current: u8) -> bool {
        self.flags & flag::BACKUP != 0 || self.last_chapter != 0 && self.last_chapter < current
    }

    /// The kind of encryption, from the main header.
    pub fn encryption(&self) -> u8 {
        self.byte28 & 15
    }

    /// Where the content belongs in a file that is spread over several volumes.
    pub fn position(&self) -> u32 {
        u32::from_le_bytes(self.extra)
    }

    /// Whether the numbers of the other volumes are in front of the extension, from the
    /// main header. Not reliable, because ARJ for Unix uses the flag otherwise, too.
    pub fn has_numbered_names(&self) -> bool {
        self.extra[1] & 1 != 0
    }

    fn is_unix(&self) -> bool {
        // Unix and NeXT
        matches!(self.os, 2 | 8)
    }

    /// Whether the names of the operating system have a backslash between folders.
    pub fn has_backslashes(&self) -> bool {
        // MS-DOS, OS/2, Windows 95 and Windows NT
        matches!(self.os, 0 | 5 | 10 | 11)
    }

    fn timestamp(&self, time: u32) -> Option<Timestamp> {
        if time == 0 {
            None
        } else if self.is_unix() && (11..50).contains(&self.version) {
            time::from_unix(time.into())
        } else {
            time::from_dos_u32(time)
        }
    }

    pub fn modified(&self) -> Option<Timestamp> {
        self.timestamp(self.time)
    }

    pub fn accessed(&self) -> Option<Timestamp> {
        self.timestamp(self.accessed)
    }

    pub fn created(&self) -> Option<Timestamp> {
        self.timestamp(self.created)
    }

    pub fn unix_mode(&self) -> Option<u32> {
        // The upper bits tell the kind of file, but not as in Unix.
        self.is_unix().then(|| u32::from(self.mode) & 0o7777)
    }

    pub fn dos_attributes(&self) -> Option<u32> {
        self.has_backslashes().then(|| self.mode.into())
    }

    /// What the member is. The targets of links have to be decoded like names.
    pub fn entry_kind(&self, decode: impl Fn(&[u8]) -> String) -> EntryKind {
        match self.kind {
            kind::DIRECTORY => EntryKind::Directory,
            kind::UNIX_SPECIAL => match &self.link {
                Some((true, target)) => EntryKind::Hardlink {
                    target: decode(target),
                },
                Some((false, target)) => EntryKind::Symlink {
                    target: decode(target),
                },
                None => EntryKind::Special,
            },
            _ => EntryKind::File,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_targets_of_links_have_a_longer_length() {
        let mut header = Header {
            kind: kind::UNIX_SPECIAL,
            ..Header::default()
        };
        let decode = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        header.extend(b"U\0Horig.txt");
        let target = "orig.txt".to_owned();
        assert_eq!(header.entry_kind(decode), EntryKind::Symlink { target });
        let target = "x".repeat(100);
        header.extend(&[&b"U\0\x3f\x64\0"[..], target.as_bytes()].concat());
        assert_eq!(header.entry_kind(decode), EntryKind::Hardlink { target });
        header.extend(b"U\0\0");
        assert_eq!(header.entry_kind(decode), EntryKind::Special);
        // Cut off, or the rest is somewhere else.
        header.extend(b"U\0Hori");
        header.extend(b"U\x01Horig.txt");
        header.extend(b"U");
        let target = String::new();
        assert_eq!(header.entry_kind(decode), EntryKind::Symlink { target });
    }
}
