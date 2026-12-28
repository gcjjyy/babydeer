//! Reading member headers.
//!
//! There are four generations ("levels") of headers. All have the method at offset
//! 2 and the level at offset 20, which is how archives are recognized. All numbers
//! are little-endian.
//!
//! ```text
//! offset  level 0 and 1                        level 2 and 3
//!  0      u8 bytes after the first two         u16 size of all headers (level 3: 4)
//!  1      u8 sum of the bytes from offset 2
//!  2      method, such as "-lh5-"              the same
//!  7      u32 packed size (level 1: together   u32 packed size
//!         with all extended headers)
//! 11      u32 size                             the same
//! 15      u32 DOS time and date                u32 Unix time
//! 19      u8 DOS attributes, or 0x20           0x20
//! 20      u8 level                             the same
//! 21      u8 length of the name, name          u16 CRC-16 of the unpacked data
//!         u16 CRC-16 of the unpacked data      u8 OS
//!         level 1: u8 OS                       level 3: u32 size of all headers
//!         level 0: whatever the writer likes
//! ```
//!
//! From level 1 on, extended headers follow. The last field of a header, called
//! "next" below, tells the size of the first one, and each of them ends with the
//! size of the one after it, or zero. These sizes include the type byte and the
//! "next" field itself, which has 16 bits, or 32 in level 3.
//!
//! | type | content |
//! |------|---------|
//! | 0x00 | u16 CRC-16 of all headers, computed with zeros in its place |
//! | 0x01 | file name |
//! | 0x02 | directory, with 0xFF after each component |
//! | 0x3F, 0x71 | comment |
//! | 0x40 | u16 DOS attributes |
//! | 0x41 | three u64 Windows times: created, modified, accessed |
//! | 0x42 | u64 packed size, u64 size |
//! | 0x44, 0x45 | name and directory in UTF-16, with U+FFFF after each component |
//! | 0x46 | u32 code page of the other names |
//! | 0x50 | u16 Unix mode |
//! | 0x51 | u16 group id, u16 user id |
//! | 0x52, 0x53 | group name, user name |
//! | 0x54 | u32 Unix time |
//! | 0x7F | u16 DOS attributes and more (OS/2) |
//! | 0xCC | OS-9 permissions at offset 7 |
//!
//! A single zero byte in place of a header ends the archive, but is missing in
//! some.
//!
//! The details come from the technical notes in <https://github.com/jca02266/lha>
//! and from the ISC licensed sources of <https://github.com/fragglet/lhasa>, whose
//! collection of archives made by 24 different programs shows all of them in use.

use std::ops::Range;

use babydeer_codecs::crc16::Crc16;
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

/// Longest header (of level 3) that is accepted.
const MAX_LEN: usize = 1 << 20;

/// Bytes up to and including the level.
const COMMON_LEN: usize = 21;

const LEVEL_OFFSET: usize = 20;

/// Operating systems that need special treatment.
pub(super) mod os {
    pub const AMIGA: u8 = b'A';
    pub const CPM: u8 = b'C';
    /// Not an OS but the archiver LHARK, whose method `-lh7-` is its own.
    pub const LHARK: u8 = b' ';
    pub const MAC: u8 = b'm';
    pub const OS9: u8 = b'9';
    pub const OS9_68K: u8 = b'K';
    pub const UNIX: u8 = b'U';
    pub const WINDOWS: u8 = b'W';
}

/// A name in up to two encodings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Name {
    pub narrow: Vec<u8>,
    pub unicode: Option<String>,
}

/// What the header of a member says.
#[derive(Debug, Clone, Default)]
pub(super) struct Header {
    pub level: u8,
    /// Method without the dashes and in lower case, for example `lh5`.
    pub method: [u8; 3],
    pub os: u8,
    /// Where the packed data starts.
    pub data: u64,
    pub packed_size: u64,
    pub size: u64,
    /// Missing in some very old archives.
    pub crc: Option<u16>,
    /// Ends with a slash unless empty.
    pub directory: Name,
    pub file_name: Name,
    /// Code page of the names that are not in Unicode.
    pub code_page: Option<u32>,
    pub comment: Vec<u8>,
    pub modified: Option<Timestamp>,
    pub accessed: Option<Timestamp>,
    pub created: Option<Timestamp>,
    /// Including the file type.
    pub unix_mode: Option<u32>,
    pub dos_attributes: Option<u32>,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub user: Vec<u8>,
    pub group: Vec<u8>,
    /// Where `modified` comes from; more reliable sources have higher numbers.
    time_rank: u8,
    /// CRC-16 that all headers together must have.
    header_crc: Option<u16>,
}

/// For finding a header at an unknown place.
const SIGNATURE: Signature = Signature {
    len: COMMON_LEN,
    // The dash is checked first because hardly any place has it.
    is_candidate: |bytes| bytes[2] == b'-' && has_signature(bytes),
};

/// Position of the first valid header in `range`. With `complete`, its data must not
/// reach beyond the end of the file.
pub(super) fn find(
    file: &mut Peeker,
    range: Range<u64>,
    complete: bool,
    budget: &mut Budget,
    ctx: &Ctx,
) -> Result<Option<u64>> {
    scan::find(file, range, &SIGNATURE, budget, ctx, |file, at| {
        let Ok(Some(header)) = read(file, at) else {
            return false;
        };
        let end = header.data.checked_add(header.packed_size);
        !complete || end.is_some_and(|end| end <= file.source().size())
    })
}

/// Whether these bytes look like a header: a method and a level.
pub(super) fn has_signature(bytes: &[u8]) -> bool {
    let method = bytes.get(2..7).and_then(method_of);
    method.is_some_and(is_known) && bytes.get(LEVEL_OFFSET).is_some_and(|&level| level <= 3)
}

fn method_of(id: &[u8]) -> Option<[u8; 3]> {
    match *id {
        [b'-', a, b, c, b'-'] => {
            let method = [a, b, c].map(|c| c.to_ascii_lowercase());
            matches!(method[0], b'l' | b'p').then_some(method)
        }
        _ => None,
    }
}

fn is_known(method: [u8; 3]) -> bool {
    matches!(
        &method,
        b"lhd" | b"lhx" | b"lzs" | b"lz4" | b"lz5" | b"pm0" | b"pm1" | b"pm2"
    ) || matches!(method, [b'l', b'h', b'0'..=b'7'])
}

/// Read the header at `start`. Returns `None` at the end of the archive.
pub(super) fn read(file: &mut Peeker, start: u64) -> Result<Option<Header>> {
    if start >= file.source().size() {
        return Ok(None);
    }
    let available = (file.source().size() - start).min(COMMON_LEN as u64) as usize;
    let common = file.get(start, available)?;
    let method = common.get(2..7).and_then(method_of);
    // The header of level 2 must not have a size with a low byte of zero, but it
    // is easy to see if one does.
    if common[0] == 0 && !(has_signature(common) && common[LEVEL_OFFSET] == 2) {
        return Ok(None);
    }
    if available >= 7 && method.is_none() {
        return Err(Error::corrupt(
            "there is no member header where one belongs",
        ));
    }
    let Some(&level) = common.get(LEVEL_OFFSET) else {
        return Err(Error::truncated("the last header is incomplete"));
    };
    if level > 3 {
        return Err(Error::corrupt(format!("unknown header level {level}")));
    }
    let mut header = Header {
        level,
        method: method.unwrap_or_default(),
        ..Default::default()
    };
    let mut crc = HeaderCrc::default();
    if header.level < 2 {
        header.read_old(file, start, &mut crc)?;
    } else {
        header.read_new(file, start, &mut crc)?;
    }
    if header
        .header_crc
        .is_some_and(|expected| expected != crc.0.value())
    {
        return Err(Error::checksum("the checksum of a member header is wrong"));
    }
    Ok(Some(header))
}

/// The checksum over all headers of a member.
#[derive(Default)]
struct HeaderCrc(Crc16);

impl HeaderCrc {
    /// Add an extended header. The one with the checksum counts as zeros.
    fn extension(&mut self, bytes: &[u8]) {
        match bytes {
            [0, _, _, rest @ ..] => {
                self.0.update(&[0; 3]);
                self.0.update(rest);
            }
            _ => self.0.update(bytes),
        }
    }
}

fn incomplete() -> Error {
    Error::corrupt("a member header is too short")
}

impl Header {
    /// Level 0 and 1.
    fn read_old(&mut self, file: &mut Peeker, start: u64, crc: &mut HeaderCrc) -> Result<()> {
        let len = usize::from(file.get(start, 1)?[0]) + 2;
        let base = file.get(start, len)?;
        crc.0.update(base);
        let (sum, summed) = (base[1], &base[2..]);
        if summed.iter().fold(0u8, |sum, &b| sum.wrapping_add(b)) != sum {
            return Err(Error::checksum("the checksum of a member header is wrong"));
        }
        let mut fields = Fields(summed.get(5..).unwrap_or_default());
        self.packed_size = u64::from(fields.u32().ok_or_else(incomplete)?);
        self.size = u64::from(fields.u32().ok_or_else(incomplete)?);
        self.modified = time::from_dos_u32(fields.u32().ok_or_else(incomplete)?);
        let attributes = fields.u8();
        let name_len = fields.array::<2>().ok_or_else(incomplete)?[1];
        let name = fields.bytes(name_len.into()).ok_or_else(incomplete)?;
        self.crc = fields.u16();
        // Files of the Amiga may have a comment behind the name.
        let mut parts = name.splitn(2, |&b| b == 0);
        self.file_name.narrow = parts.next().unwrap_or_default().to_vec();
        self.comment = parts.next().unwrap_or_default().to_vec();

        if self.level == 0 {
            self.old_extension(fields.0);
            self.data = start + len as u64;
        } else {
            self.os = fields.u8().ok_or_else(incomplete)?;
            // There may be something in front of the "next" field.
            let next = fields.0.last_chunk::<2>().ok_or_else(incomplete)?;
            let next = u16::from_le_bytes(*next);
            self.read_chain(file, start + len as u64, next, crc)?;
        }
        // Later levels have a constant in this place, and so have some systems that
        // do not know such attributes.
        if self.level == 0 && !matches!(self.os, os::AMIGA | os::UNIX | os::OS9_68K) {
            self.dos_attributes = attributes.map(u32::from);
        }
        Ok(())
    }

    /// The extended headers of level 1, which count as packed data.
    fn read_chain(
        &mut self,
        file: &mut Peeker,
        mut at: u64,
        mut next: u16,
        crc: &mut HeaderCrc,
    ) -> Result<()> {
        let mut total = 0;
        while next != 0 {
            let len = usize::from(next);
            total += len;
            if total > MAX_LEN {
                return Err(Error::corrupt("the headers of a member are too long"));
            }
            let extension = file.get(at, len)?;
            crc.extension(extension);
            let (content, last) = extension.split_last_chunk::<2>().ok_or_else(incomplete)?;
            self.extension(content)?;
            next = u16::from_le_bytes(*last);
            at += len as u64;
        }
        self.data = at;
        self.packed_size = self.packed_size.checked_sub(total as u64).ok_or_else(|| {
            Error::corrupt("the extended headers are larger than the data they are part of")
        })?;
        Ok(())
    }

    /// Level 2 and 3.
    fn read_new(&mut self, file: &mut Peeker, start: u64, crc: &mut HeaderCrc) -> Result<()> {
        // Up to and including the first "next" field.
        let base_len = if self.level == 2 { 26 } else { 32 };
        let base = file.get(start, base_len)?;
        crc.0.update(base);
        let mut fields = Fields(base);
        let first = fields.u16().ok_or_else(incomplete)?;
        fields.bytes(5);
        self.packed_size = u64::from(fields.u32().ok_or_else(incomplete)?);
        self.size = u64::from(fields.u32().ok_or_else(incomplete)?);
        self.modified = unix_time(fields.u32().ok_or_else(incomplete)?);
        fields.bytes(2);
        self.crc = fields.u16();
        self.os = fields.u8().ok_or_else(incomplete)?;
        let (len, mut next, next_len) = if self.level == 2 {
            let next = fields.u16().ok_or_else(incomplete)?;
            (usize::from(first), usize::from(next), 2)
        } else {
            if first != 4 {
                return Err(Error::corrupt(format!("unknown header variant {first}")));
            }
            let len = fields.u32().ok_or_else(incomplete)?;
            let next = fields.u32().ok_or_else(incomplete)?;
            let clamp = |n: u32| usize::try_from(n).unwrap_or(usize::MAX);
            (clamp(len), clamp(next), 4)
        };
        // LHA for OS-9/68000 forgets to count the last "next" field.
        let miscounted = self.level == 2 && self.os == os::OS9_68K;
        let len = if miscounted {
            len.saturating_add(2)
        } else {
            len
        };
        if len > MAX_LEN {
            return Err(Error::corrupt("the headers of a member are too long"));
        }
        let mut rest = file
            .get(start, len)?
            .get(base_len..)
            .ok_or_else(incomplete)?;
        while next != 0 {
            let (extension, others) = rest
                .split_at_checked(next)
                .filter(|_| next > next_len)
                .ok_or_else(|| Error::corrupt("an extended header has a wrong size"))?;
            crc.extension(extension);
            let (content, last) = extension.split_at(next - next_len);
            next = match *last {
                [a, b] => u16::from_le_bytes([a, b]).into(),
                [a, b, c, d] => u32::from_le_bytes([a, b, c, d]) as usize,
                _ => 0,
            };
            // The mode of Unix programs tells about the kind of file, so the
            // content has to be looked at in any case.
            self.extension(content)?;
            rest = others;
        }
        // Padding.
        crc.0.update(rest);
        self.data = start + (len - if miscounted { rest.len() } else { 0 }) as u64;
        Ok(())
    }

    /// An extended header without its "next" field.
    fn extension(&mut self, bytes: &[u8]) -> Result<()> {
        let Some((&kind, content)) = bytes.split_first() else {
            return Err(incomplete());
        };
        let mut fields = Fields(content);
        match kind {
            0x00 => self.header_crc = fields.u16(),
            0x01 => self.file_name.narrow = content.to_vec(),
            0x02 => {
                self.directory.narrow = content.to_vec();
                for byte in &mut self.directory.narrow {
                    // Always a separator, although some code pages for alphabets have a
                    // letter in this place.
                    if *byte == 0xff {
                        *byte = b'/';
                    }
                }
                if !matches!(self.directory.narrow.last(), None | Some(b'/' | b'\\')) {
                    self.directory.narrow.push(b'/');
                }
            }
            0x3f | 0x71 => self.comment = content.to_vec(),
            0x40 => self.dos_attributes = fields.u16().map(u32::from),
            0x41 => {
                let mut next = || {
                    fields
                        .u64()
                        .filter(|&t| t != 0)
                        .and_then(time::from_filetime)
                };
                let (created, modified, accessed) = (next(), next(), next());
                self.created = created;
                self.accessed = accessed;
                self.set_time(modified, 2);
            }
            0x42 => {
                if let (Some(packed), Some(size)) = (fields.u64(), fields.u64()) {
                    self.packed_size = packed;
                    self.size = size;
                }
            }
            0x44 => self.file_name.unicode = Some(decode_utf16(content)),
            0x45 => {
                let mut directory = decode_utf16(content);
                if !directory.is_empty() && !directory.ends_with(['/', '\\']) {
                    directory.push('/');
                }
                self.directory.unicode = Some(directory);
            }
            0x46 => self.code_page = fields.u32(),
            0x50 => match fields.u16().map(u32::from) {
                Some(mode) if self.os == os::OS9_68K => self.set_os9_mode(mode),
                mode => self.unix_mode = mode,
            },
            0x51 => {
                self.gid = fields.u16().map(u32::from);
                self.uid = fields.u16().map(u32::from);
            }
            0x52 => self.group = content.to_vec(),
            0x53 => self.user = content.to_vec(),
            0x54 => self.set_time(fields.u32().and_then(unix_time), 1),
            0x7f => self.dos_attributes = fields.u16().map(u32::from),
            0xcc => {
                if let Some(&permissions) = content.get(7) {
                    self.set_os9_mode(permissions.into());
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn set_time(&mut self, time: Option<Timestamp>, rank: u8) {
        if time.is_some() && rank > self.time_rank {
            self.modified = time;
            self.time_rank = rank;
        }
    }

    /// What some programs put behind a header of level 0.
    fn old_extension(&mut self, bytes: &[u8]) {
        if self.method[0] == b'p' {
            // PMarc adds a comment.
            self.os = os::CPM;
            self.comment = bytes.to_vec();
            return;
        }
        let Some((&os, content)) = bytes.split_first() else {
            return;
        };
        self.os = os;
        match (os, content.split_last_chunk::<6>()) {
            (os::UNIX | os::OS9_68K, Some((front, tail))) if front.len() >= 5 && front[0] == 0 => {
                let modified = Fields(&front[1..]).u32();
                self.set_time(modified.and_then(unix_time), 1);
                let mut tail = Fields(tail);
                let mode = tail.u16().map(u32::from);
                self.uid = tail.u16().map(u32::from);
                self.gid = tail.u16().map(u32::from);
                match mode {
                    Some(mode) if os == os::OS9_68K => self.set_os9_mode(mode),
                    _ => self.unix_mode = mode,
                }
            }
            (os::OS9, _) if content.len() >= 21 && content[8] == 0xcc => {
                if let Some(permissions) = Fields(content).u16() {
                    self.set_os9_mode(permissions.into());
                }
            }
            _ => {}
        }
    }

    /// OS-9 has read, write and execute permissions for the owner and for all
    /// others, starting with the lowest bit.
    fn set_os9_mode(&mut self, permissions: u32) {
        let class = |bits: u32| (bits & 1) << 2 | bits & 2 | bits >> 2 & 1;
        let (owner, public) = (class(permissions), class(permissions >> 3));
        self.unix_mode = Some(owner << 6 | public << 3 | public);
    }
}

/// Zero stands for an unknown time.
fn unix_time(seconds: u32) -> Option<Timestamp> {
    (seconds != 0).then(|| time::from_unix(seconds.into()))?
}

/// Decode a name whose components are separated by U+FFFF.
fn decode_utf16(bytes: &[u8]) -> String {
    let (units, _) = bytes.as_chunks::<2>();
    let units = units.iter().map(|&unit| match u16::from_le_bytes(unit) {
        0xffff => u16::from(b'/'),
        unit => unit,
    });
    char::decode_utf16(units)
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}
