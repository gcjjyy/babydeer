//! The records of a ZIP file, read and written byte by byte.
//!
//! A ZIP file is a sequence of entries followed by a list of them, the *central
//! directory*, and an *end record* that tells where the list is. All numbers are
//! little-endian.
//!
//! ```text
//! local header   name  extra  data  [data descriptor]     once per entry
//! central header name  extra  comment                     once per entry
//! [ZIP64 end record] [ZIP64 locator]
//! end record     comment
//! ```
//!
//! | offset | local header (30 bytes) | offset | central header (46 bytes) |
//! |---|---|---|---|
//! | 0 | `PK\3\4` | 0 | `PK\1\2` |
//! |   |           | 4 | made by: version, system (high byte) |
//! | 4 | version needed | 6 | version needed |
//! | 6 | flags | 8 | flags |
//! | 8 | method | 10 | method |
//! | 10 | DOS time, DOS date | 12 | DOS time, DOS date |
//! | 14 | CRC-32 | 16 | CRC-32 |
//! | 18 | packed size | 20 | packed size |
//! | 22 | size | 24 | size |
//! | 26 | length of name, extra | 28 | length of name, extra, comment |
//! |    |           | 34 | volume holding the local header |
//! |    |           | 36 | internal attributes |
//! |    |           | 38 | external attributes |
//! |    |           | 42 | offset of the local header in its volume |
//!
//! With flag bit 3 the writer did not know CRC and sizes when it wrote the local
//! header; they follow the data in a *data descriptor*: `PK\7\8` (often missing),
//! CRC-32, packed size and size, the sizes with 8 bytes each if the entry has a
//! ZIP64 field.
//!
//! Extra fields are a sequence of `id (2) | length (2) | data`. The ZIP64 field
//! (id 1) holds 64-bit values for exactly those of size, packed size, offset and
//! volume whose place in the header is filled with `FF`, in this order.
//!
//! End record: `PK\5\6`, number of this volume (2), volume where the central
//! directory starts (2), entries in this volume (2), entries (2), size of the
//! directory (4), its offset (4), length of the comment (2). Fields that are too
//! small hold `FF` and the *ZIP64 end record* has the real values; the locator in
//! front of the end record says where it is.
//!
//! Source: PKWARE's [APPNOTE](https://pkware.cachefly.net/webdocs/casestudies/APPNOTE.TXT)
//! 6.3 and, for the extra fields of other vendors, `extrafld.txt` of Info-ZIP.

use babydeer_core::{Error, Result};

pub(crate) const LOCAL: [u8; 4] = *b"PK\x03\x04";
pub(crate) const CENTRAL: [u8; 4] = *b"PK\x01\x02";
pub(crate) const END: [u8; 4] = *b"PK\x05\x06";
pub(crate) const ZIP64_END: [u8; 4] = *b"PK\x06\x06";
pub(crate) const ZIP64_LOCATOR: [u8; 4] = *b"PK\x06\x07";
/// Data descriptor. The first volume of a split archive begins with it, too.
pub(crate) const DESCRIPTOR: [u8; 4] = *b"PK\x07\x08";
/// Stands where [`DESCRIPTOR`] would be if one volume turned out to be enough.
pub(crate) const NOT_SPLIT: [u8; 4] = *b"PK00";
/// A signature over the central directory, right behind it.
pub(crate) const DIGITAL_SIGNATURE: [u8; 4] = *b"PK\x05\x05";

pub(crate) const LOCAL_LEN: usize = 30;
pub(crate) const CENTRAL_LEN: usize = 46;
pub(crate) const END_LEN: usize = 22;
pub(crate) const ZIP64_END_LEN: usize = 56;
pub(crate) const ZIP64_LOCATOR_LEN: usize = 20;

/// General purpose flags.
pub(crate) mod flag {
    pub const ENCRYPTED: u16 = 1;
    /// For LZMA: the data ends with an end marker.
    pub const LZMA_END_MARKER: u16 = 1 << 1;
    /// CRC and sizes follow the data.
    pub const DESCRIPTOR: u16 = 1 << 3;
    /// PKWARE's own encryption with keys in a header before the data.
    pub const STRONG: u16 = 1 << 6;
    /// Name and comment are UTF-8.
    pub const UTF8: u16 = 1 << 11;
    /// The local header is blanked because the central directory is encrypted.
    pub const MASKED: u16 = 1 << 13;
}

/// Extra fields.
pub(crate) mod extra {
    pub const ZIP64: u16 = 0x0001;
    pub const NTFS: u16 = 0x000a;
    /// Seconds since 1970, by Info-ZIP.
    pub const TIMES: u16 = 0x5455;
    /// An older one with times and, in the local header, owner numbers.
    pub const OLD_UNIX: u16 = 0x5855;
    /// Owner numbers of 16 bits, only in the local header.
    pub const OLD_OWNER: u16 = 0x7855;
    pub const OWNER: u16 = 0x7875;
    pub const UNICODE_NAME: u16 = 0x7075;
    pub const UNICODE_COMMENT: u16 = 0x6375;
    pub const AES: u16 = 0x9901;
    /// Zeros that move the data to a certain position. Some programs write nothing else,
    /// others begin with this number and what the position is a multiple of.
    pub const PADDING: u16 = 0;
    pub const ALIGNMENT: u16 = 0xd935;
}

/// Numbers from a record, one after the other.
pub(crate) struct Fields<'a>(pub &'a [u8]);

impl<'a> Fields<'a> {
    pub fn bytes(&mut self, len: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(head)
    }

    pub fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(*head)
    }

    pub fn u8(&mut self) -> Option<u8> {
        self.array().map(u8::from_le_bytes)
    }

    pub fn u16(&mut self) -> Option<u16> {
        self.array().map(u16::from_le_bytes)
    }

    pub fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }

    pub fn u64(&mut self) -> Option<u64> {
        self.array().map(u64::from_le_bytes)
    }
}

/// What local and central headers have in common, plus what only the central one
/// has. Sizes, offset and volume are the real ones, wherever they were stored.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Header {
    pub made_by: u16,
    pub needed: u16,
    pub flags: u16,
    pub method: u16,
    pub time: u16,
    pub date: u16,
    pub crc: u32,
    pub packed: u64,
    pub size: u64,
    pub volume: u32,
    pub internal: u16,
    pub external: u32,
    pub offset: u64,
}

impl Header {
    pub fn has(&self, flag: u16) -> bool {
        self.flags & flag != 0
    }

    pub fn is_encrypted(&self) -> bool {
        self.has(flag::ENCRYPTED)
    }

    /// The system whose conventions the external attributes follow.
    pub fn system(&self) -> u8 {
        (self.made_by >> 8) as u8
    }

    /// Take the values that did not fit from the ZIP64 field.
    fn widen(&mut self, extra: &[u8]) {
        let Some(data) = find_extra(extra, extra::ZIP64) else {
            return;
        };
        let mut fields = Fields(data);
        for value in [&mut self.size, &mut self.packed, &mut self.offset] {
            if *value == MAX32 {
                *value = fields.u64().unwrap_or(MAX32);
            }
        }
        if u64::from(self.volume) == MAX16 {
            self.volume = fields.u32().unwrap_or(self.volume);
        }
    }
}

/// A header and the variable parts behind it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Parsed<'a> {
    pub header: Header,
    pub name: &'a [u8],
    pub extra: &'a [u8],
    pub comment: &'a [u8],
}

impl<'a> Parsed<'a> {
    /// The central header at the beginning of `bytes`. `None` if there is none or if
    /// it is cut off.
    pub fn central(bytes: &'a [u8]) -> Option<Self> {
        let mut f = Fields(bytes.strip_prefix(&CENTRAL)?);
        let mut header = Header {
            made_by: f.u16()?,
            needed: f.u16()?,
            flags: f.u16()?,
            method: f.u16()?,
            time: f.u16()?,
            date: f.u16()?,
            crc: f.u32()?,
            packed: f.u32()?.into(),
            size: f.u32()?.into(),
            ..Header::default()
        };
        let lengths = [f.u16()?, f.u16()?, f.u16()?].map(usize::from);
        header.volume = f.u16()?.into();
        header.internal = f.u16()?;
        header.external = f.u32()?;
        header.offset = f.u32()?.into();
        let name = f.bytes(lengths[0])?;
        let extra = f.bytes(lengths[1])?;
        let comment = f.bytes(lengths[2])?;
        header.widen(extra);
        Some(Parsed {
            header,
            name,
            extra,
            comment,
        })
    }

    /// Like [`central`](Self::central), for a local header.
    pub fn local(bytes: &'a [u8]) -> Option<Self> {
        let (mut header, lengths) = local_start(bytes)?;
        let mut f = Fields(bytes.get(LOCAL_LEN..)?);
        let name = f.bytes(lengths[0])?;
        let extra = f.bytes(lengths[1])?;
        header.widen(extra);
        Some(Parsed {
            header,
            name,
            extra,
            comment: &[],
        })
    }

    pub fn len(&self) -> usize {
        self.name.len() + self.extra.len() + self.comment.len()
    }
}

/// The fixed part of a local header and the lengths of name and extra fields.
pub(crate) fn local_start(bytes: &[u8]) -> Option<(Header, [usize; 2])> {
    let mut f = Fields(bytes.strip_prefix(&LOCAL)?);
    let header = Header {
        needed: f.u16()?,
        flags: f.u16()?,
        method: f.u16()?,
        time: f.u16()?,
        date: f.u16()?,
        crc: f.u32()?,
        packed: f.u32()?.into(),
        size: f.u32()?.into(),
        ..Header::default()
    };
    Some((header, [f.u16()?.into(), f.u16()?.into()]))
}

/// The extra fields with their ids. Stops at the first one that is cut off: some
/// programs pad the area with a few bytes.
pub(crate) fn extra_fields(mut area: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    std::iter::from_fn(move || {
        let mut f = Fields(area);
        let id = f.u16()?;
        let len = f.u16()?;
        let data = f.bytes(len.into())?;
        area = f.0;
        Some((id, data))
    })
}

pub(crate) fn find_extra(area: &[u8], id: u16) -> Option<&[u8]> {
    extra_fields(area)
        .find(|(found, _)| *found == id)
        .map(|(_, data)| data)
}

pub(crate) fn push_extra(area: &mut Vec<u8>, id: u16, data: &[u8]) {
    area.extend(id.to_le_bytes());
    area.extend((data.len() as u16).to_le_bytes());
    area.extend(data);
}

/// A copy of the extra fields without some of them.
pub(crate) fn without_extras(area: &[u8], ids: &[u16]) -> Vec<u8> {
    let mut kept = Vec::with_capacity(area.len());
    for (id, data) in extra_fields(area) {
        if !ids.contains(&id) {
            push_extra(&mut kept, id, data);
        }
    }
    kept
}

/// Limit of the plain size fields. The value itself means "see ZIP64".
const MAX32: u64 = u32::MAX as u64;
const MAX16: u64 = u16::MAX as u64;

fn narrow(value: u64) -> [u8; 4] {
    (value.min(MAX32) as u32).to_le_bytes()
}

fn narrow16(value: u64) -> [u8; 2] {
    (value.min(MAX16) as u16).to_le_bytes()
}

fn length(what: &str, bytes: &[u8]) -> Result<[u8; 2]> {
    u16::try_from(bytes.len())
        .map(u16::to_le_bytes)
        .map_err(|_| Error::unsupported_operation(format!("the {what} is too long for ZIP")))
}

/// A local header on its way into an archive.
#[derive(Debug)]
pub(crate) struct LocalHeader {
    pub bytes: Vec<u8>,
    /// Where the 64-bit sizes are, if there is a ZIP64 field.
    wide: Option<usize>,
}

impl LocalHeader {
    /// With `wide` there is room for sizes of any length.
    pub fn new(header: &Header, name: &[u8], extra: &[u8], wide: bool) -> Result<Self> {
        let mut bytes = Vec::with_capacity(LOCAL_LEN + name.len() + extra.len() + 20);
        bytes.extend(LOCAL);
        for value in [
            header.needed,
            header.flags,
            header.method,
            header.time,
            header.date,
        ] {
            bytes.extend(value.to_le_bytes());
        }
        bytes.extend([0; 12]);
        bytes.extend(length("name", name)?);
        bytes.extend([0; 2]);
        bytes.extend(name);
        let start = bytes.len();
        let wide = wide.then(|| {
            push_extra(&mut bytes, extra::ZIP64, &[0; 16]);
            start + 4
        });
        bytes.extend(extra);
        let len = length("list of extra fields", &bytes[start..])?;
        bytes[28..30].copy_from_slice(&len);
        let mut local = LocalHeader { bytes, wide };
        local.set_sizes(header);
        Ok(local)
    }

    /// Fill in CRC and sizes. The length of the header does not change.
    pub fn set_sizes(&mut self, header: &Header) {
        let bytes = &mut self.bytes;
        bytes[14..18].copy_from_slice(&header.crc.to_le_bytes());
        match self.wide {
            Some(at) => {
                bytes[18..26].fill(0xff);
                bytes[at..at + 8].copy_from_slice(&header.size.to_le_bytes());
                bytes[at + 8..at + 16].copy_from_slice(&header.packed.to_le_bytes());
            }
            None => {
                bytes[18..22].copy_from_slice(&narrow(header.packed));
                bytes[22..26].copy_from_slice(&narrow(header.size));
            }
        }
    }

    /// Make the header longer by an empty extra field, which takes four bytes. `false`
    /// if there is no room for it.
    pub fn pad(&mut self) -> bool {
        self.push(extra::PADDING, &[])
    }

    /// Make the header longer, if necessary, so that the data behind it begins at a
    /// multiple of `to`. The header itself begins at `position`.
    pub fn align(&mut self, position: u64, to: u16) {
        let is_aligned = |len: usize| (position + len as u64).is_multiple_of(to.into());
        if is_aligned(self.bytes.len()) {
            return;
        }
        let mut field = to.to_le_bytes().to_vec();
        while !is_aligned(self.bytes.len() + 4 + field.len()) {
            field.push(0);
        }
        // If there is no room for it, the file is at least complete.
        self.push(extra::ALIGNMENT, &field);
    }

    fn push(&mut self, id: u16, data: &[u8]) -> bool {
        let len = usize::from(u16::from_le_bytes([self.bytes[28], self.bytes[29]]));
        let Ok(len) = u16::try_from(len + 4 + data.len()) else {
            return false;
        };
        self.bytes[28..30].copy_from_slice(&len.to_le_bytes());
        push_extra(&mut self.bytes, id, data);
        true
    }
}

/// Whether sizes need a ZIP64 field.
pub(crate) fn is_wide(header: &Header) -> bool {
    header.size >= MAX32 || header.packed >= MAX32
}

/// The central header of an entry with everything that belongs to it.
pub(crate) fn central_header(
    header: &Header,
    name: &[u8],
    extra: &[u8],
    comment: &[u8],
) -> Result<Vec<u8>> {
    let mut wide = Vec::new();
    for value in [header.size, header.packed, header.offset] {
        if value >= MAX32 {
            wide.extend(value.to_le_bytes());
        }
    }
    if u64::from(header.volume) >= MAX16 {
        wide.extend(header.volume.to_le_bytes());
    }
    let mut extras = Vec::with_capacity(extra.len() + 32);
    if !wide.is_empty() {
        push_extra(&mut extras, extra::ZIP64, &wide);
    }
    extras.extend(extra);
    let needed = if wide.is_empty() {
        header.needed
    } else {
        header.needed.max(VERSION_ZIP64)
    };

    let mut out = Vec::with_capacity(CENTRAL_LEN + name.len() + extras.len() + comment.len());
    out.extend(CENTRAL);
    for value in [
        header.made_by,
        needed,
        header.flags,
        header.method,
        header.time,
        header.date,
    ] {
        out.extend(value.to_le_bytes());
    }
    out.extend(header.crc.to_le_bytes());
    out.extend(narrow(header.packed));
    out.extend(narrow(header.size));
    out.extend(length("name", name)?);
    out.extend(length("list of extra fields", &extras)?);
    out.extend(length("comment of an entry", comment)?);
    out.extend(narrow16(header.volume.into()));
    out.extend(header.internal.to_le_bytes());
    out.extend(header.external.to_le_bytes());
    out.extend(narrow(header.offset));
    out.extend(name);
    out.extend(extras);
    out.extend(comment);
    Ok(out)
}

/// Change the offset in a central header, both of which need no ZIP64.
pub(crate) fn set_offset(record: &mut [u8], offset: u32) {
    record[42..46].copy_from_slice(&offset.to_le_bytes());
}

pub(crate) const VERSION_ZIP64: u16 = 45;

/// Where the central directory is, according to the end of the archive.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct End {
    pub volume: u32,
    pub directory_volume: u32,
    pub entries_here: u64,
    pub entries: u64,
    pub directory_size: u64,
    pub directory_offset: u64,
}

impl End {
    /// The plain end record, without its comment.
    pub fn parse(bytes: &[u8]) -> Option<(Self, usize)> {
        let mut f = Fields(bytes.strip_prefix(&END)?);
        let end = End {
            volume: f.u16()?.into(),
            directory_volume: f.u16()?.into(),
            entries_here: f.u16()?.into(),
            entries: f.u16()?.into(),
            directory_size: f.u32()?.into(),
            directory_offset: f.u32()?.into(),
        };
        Some((end, f.u16()?.into()))
    }

    /// The ZIP64 end record.
    pub fn parse_wide(record: &[u8]) -> Option<Self> {
        let mut f = Fields(record.strip_prefix(&ZIP64_END)?);
        let _size = f.u64()?;
        let _made_by = f.u16()?;
        let _needed = f.u16()?;
        Some(End {
            volume: f.u32()?,
            directory_volume: f.u32()?,
            entries_here: f.u64()?,
            entries: f.u64()?,
            directory_size: f.u64()?,
            directory_offset: f.u64()?,
        })
    }

    /// Whether a ZIP64 end record says that the central directory is encrypted. There
    /// is a second version of the record for this purpose. It goes on with method (2),
    /// packed size (8), size (8) and the number of the encryption algorithm (2).
    pub fn is_list_encrypted(record: &[u8]) -> bool {
        let mut f = Fields(record.strip_prefix(&ZIP64_END).unwrap_or_default());
        let Some(len) = f.u64().filter(|&len| len >= 64) else {
            return false;
        };
        let algorithm = f.bytes(ZIP64_END_LEN - 12 + 18).and_then(|_| f.u16());
        len < 1 << 32 && algorithm.is_some_and(|number| number != 0)
    }

    /// Replace the fields that hold "see ZIP64" by those of the ZIP64 end record.
    pub fn widen(&mut self, wide: &Self) {
        for (value, real) in [
            (&mut self.volume, wide.volume),
            (&mut self.directory_volume, wide.directory_volume),
        ] {
            if *value == u32::from(u16::MAX) {
                *value = real;
            }
        }
        for (value, real, limit) in [
            (&mut self.entries_here, wide.entries_here, MAX16),
            (&mut self.entries, wide.entries, MAX16),
            (&mut self.directory_size, wide.directory_size, MAX32),
            (&mut self.directory_offset, wide.directory_offset, MAX32),
        ] {
            if *value == limit {
                *value = real;
            }
        }
    }

    fn needs_zip64(&self) -> bool {
        u64::from(self.volume) >= MAX16
            || self.entries >= MAX16
            || self.directory_size >= MAX32
            || self.directory_offset >= MAX32
    }

    /// Bytes of the records written by [`write`](Self::write).
    pub fn written_len(&self, comment: &[u8]) -> usize {
        let zip64 = if self.needs_zip64() {
            ZIP64_END_LEN + ZIP64_LOCATOR_LEN
        } else {
            0
        };
        zip64 + END_LEN + comment.len()
    }

    /// Everything behind the central directory. `position` is the offset in the
    /// current volume at which it will be written.
    pub fn write(&self, position: u64, comment: &[u8]) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(self.written_len(comment));
        if self.needs_zip64() {
            out.extend(ZIP64_END);
            out.extend((ZIP64_END_LEN as u64 - 12).to_le_bytes());
            out.extend(VERSION_ZIP64.to_le_bytes());
            out.extend(VERSION_ZIP64.to_le_bytes());
            out.extend(self.volume.to_le_bytes());
            out.extend(self.directory_volume.to_le_bytes());
            for value in [
                self.entries_here,
                self.entries,
                self.directory_size,
                self.directory_offset,
            ] {
                out.extend(value.to_le_bytes());
            }
            out.extend(ZIP64_LOCATOR);
            out.extend(self.volume.to_le_bytes());
            out.extend(position.to_le_bytes());
            out.extend((self.volume + 1).to_le_bytes());
        }
        out.extend(END);
        out.extend(narrow16(self.volume.into()));
        out.extend(narrow16(self.directory_volume.into()));
        out.extend(narrow16(self.entries_here));
        out.extend(narrow16(self.entries));
        out.extend(narrow(self.directory_size));
        out.extend(narrow(self.directory_offset));
        out.extend(length("comment", comment)?);
        out.extend(comment);
        Ok(out)
    }
}

/// CRC and sizes behind the data of an entry.
pub(crate) fn descriptor(header: &Header, wide: bool) -> Vec<u8> {
    let mut out = DESCRIPTOR.to_vec();
    out.extend(header.crc.to_le_bytes());
    if wide {
        out.extend(header.packed.to_le_bytes());
        out.extend(header.size.to_le_bytes());
    } else {
        out.extend(narrow(header.packed));
        out.extend(narrow(header.size));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header() -> Header {
        Header {
            made_by: 0x033f,
            needed: 20,
            flags: flag::UTF8,
            method: 8,
            time: 0x1234,
            date: 0x5678,
            crc: 0xdead_beef,
            packed: 100,
            size: 200,
            volume: 0,
            internal: 1,
            external: 0o100_644 << 16,
            offset: 77,
        }
    }

    #[test]
    fn central_headers_survive_a_round_trip() {
        for (packed, size, offset, volume) in [
            (100, 200, 77, 0),
            (100, 5 << 32, 77, 3),
            (6 << 32, 5 << 32, 7 << 32, 70_000),
            (MAX32, MAX32 - 1, MAX32, 0xffff),
        ] {
            let header = Header {
                packed,
                size,
                offset,
                volume,
                ..header()
            };
            let mut extra = Vec::new();
            push_extra(&mut extra, 0x5455, &[1, 2, 3, 4, 5]);
            let bytes = central_header(&header, b"a/b", &extra, b"note").unwrap();
            let parsed = Parsed::central(&bytes).unwrap();
            assert_eq!((parsed.name, parsed.comment), (&b"a/b"[..], &b"note"[..]));
            assert_eq!(find_extra(parsed.extra, 0x5455), Some(&[1, 2, 3, 4, 5][..]));
            assert_eq!(bytes.len(), CENTRAL_LEN + parsed.len());
            let needed = parsed.header.needed;
            assert_eq!(parsed.header, Header { needed, ..header });
            assert!(Parsed::central(&bytes[..bytes.len() - 1]).is_none());
        }
    }

    #[test]
    fn local_headers_can_be_completed_later() {
        for wide in [false, true] {
            let mut local = LocalHeader::new(&header(), b"name", &[], wide).unwrap();
            let len = local.bytes.len();
            let done = Header {
                crc: 1,
                packed: 2,
                size: 3,
                ..header()
            };
            local.set_sizes(&done);
            assert_eq!(local.bytes.len(), len);
            let parsed = Parsed::local(&local.bytes).unwrap();
            assert_eq!(parsed.name, b"name");
            assert_eq!(
                (parsed.header.crc, parsed.header.packed, parsed.header.size),
                (1, 2, 3)
            );
            let huge = Header {
                size: 1 << 40,
                ..done
            };
            if wide {
                local.set_sizes(&huge);
                assert_eq!(Parsed::local(&local.bytes).unwrap().header.size, 1 << 40);
            }
        }
    }

    #[test]
    fn end_records_survive_a_round_trip() {
        for (volume, entries, size, offset, zip64) in [
            (0, 3, 100, 200, false),
            (0, 0xfffe, MAX32 - 1, MAX32 - 1, false),
            (0, 0xffff, 100, 200, true),
            (4, 1 << 33, 5 << 32, 7 << 32, true),
        ] {
            let end = End {
                volume,
                directory_volume: volume,
                entries_here: entries,
                entries,
                directory_size: size,
                directory_offset: offset,
            };
            let bytes = end.write(500, b"hi").unwrap();
            assert_eq!(bytes.len(), end.written_len(b"hi"));
            let plain = &bytes[bytes.len() - END_LEN - 2..];
            let (mut found, comment) = End::parse(plain).unwrap();
            assert_eq!(comment, 2);
            assert_eq!(bytes.len() > END_LEN + 2, zip64);
            if zip64 {
                found.widen(&End::parse_wide(&bytes).unwrap());
            }
            assert_eq!(found, end);
        }
    }

    #[test]
    fn damaged_extra_fields_end_the_list() {
        let mut area = Vec::new();
        push_extra(&mut area, 7, b"ab");
        area.extend([1, 0, 200, 0, 9]);
        assert_eq!(extra_fields(&area).count(), 1);
        assert_eq!(without_extras(&area, &[]), area[..6]);
        assert!(without_extras(&area, &[7]).is_empty());
    }
}
