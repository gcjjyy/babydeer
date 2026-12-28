//! The header in front of every entry.
//!
//! ```text
//!   0 name (100)          148 checksum (8)       265 user (32)
//! 100 mode (8)            156 type (1)           297 group (32)
//! 108 number of user (8)  157 link (100)         329 device (8 + 8)
//! 116 number of group (8) 257 "ustar" 00 "00",   345 beginning of the name (155)
//! 124 size (12)               or "ustar  " 00
//! 136 time (12)               from GNU tar
//! ```
//!
//! Everything behind the link is newer than the format itself and may be missing.
//! Numbers are written in octal digits. GNU tar writes larger ones in binary, with the
//! highest bit set. The checksum is the sum of all bytes, with spaces in its place.

use std::ops::Range;

pub(super) const BLOCK_LEN: usize = 512;

pub(super) type Block = [u8; BLOCK_LEN];

const NAME: Range<usize> = 0..100;
const MODE: Range<usize> = 100..108;
const USER_ID: Range<usize> = 108..116;
const GROUP_ID: Range<usize> = 116..124;
const SIZE: Range<usize> = 124..136;
const MODIFIED: Range<usize> = 136..148;
const CHECKSUM: Range<usize> = 148..156;
const KIND: usize = 156;
const LINK: Range<usize> = 157..257;
const MAGIC: Range<usize> = 257..265;
const USER: Range<usize> = 265..297;
const GROUP: Range<usize> = 297..329;
const MAJOR: Range<usize> = 329..337;
const MINOR: Range<usize> = 337..345;
const PREFIX: Range<usize> = 345..500;

pub(super) const NAME_LEN: usize = 100;
pub(super) const PREFIX_LEN: usize = 155;
pub(super) const LINK_LEN: usize = 100;
/// There is a zero behind the names of users and groups.
pub(super) const USER_LEN: usize = 31;

/// The largest number of a user in octal digits.
pub(super) const MAX_ID: u64 = 0o7_777_777;
/// The largest size and the latest time in octal digits.
pub(super) const MAX_SIZE: u64 = 0o77_777_777_777;

/// Who defined the fields behind the link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Dialect {
    /// Nobody. The header is that of Unix version 7.
    Old,
    Posix,
    Gnu,
    /// Like POSIX, with two more times and a shorter prefix.
    Star,
}

#[derive(Debug, Clone)]
pub(super) struct Header(Block);

impl Header {
    /// `None` if the checksum is wrong.
    pub fn new(block: &Block) -> Option<Header> {
        let stored = number(&block[CHECKSUM])?;
        // Some old programs added up signed bytes.
        let (mut unsigned, mut signed) = (8 * 0x20, 8 * 0x20);
        for byte in block[..CHECKSUM.start].iter().chain(&block[CHECKSUM.end..]) {
            unsigned += i64::from(*byte);
            signed += i64::from(byte.cast_signed());
        }
        (stored == unsigned || stored == signed).then_some(Header(*block))
    }

    pub fn block(&self) -> &Block {
        &self.0
    }

    pub fn dialect(&self) -> Dialect {
        match &self.0[MAGIC] {
            b"ustar  \0" => Dialect::Gnu,
            [b'u', b's', b't', b'a', b'r', ..] if self.0.ends_with(b"tar\0") => Dialect::Star,
            [b'u', b's', b't', b'a', b'r', ..] => Dialect::Posix,
            _ => Dialect::Old,
        }
    }

    pub fn kind(&self) -> u8 {
        self.0[KIND]
    }

    fn text(&self, field: Range<usize>) -> &[u8] {
        until_zero(&self.0[field])
    }

    pub fn name(&self) -> Vec<u8> {
        let prefix = match self.dialect() {
            Dialect::Posix => self.text(PREFIX),
            Dialect::Star => self.text(PREFIX.start..PREFIX.start + 131),
            Dialect::Old | Dialect::Gnu => b"",
        };
        let name = self.text(NAME);
        match prefix {
            b"" => name.to_vec(),
            _ => [prefix, b"/", name].concat(),
        }
    }

    pub fn link(&self) -> &[u8] {
        self.text(LINK)
    }

    pub fn user(&self) -> &[u8] {
        match self.dialect() {
            Dialect::Old => b"",
            _ => self.text(USER),
        }
    }

    pub fn group(&self) -> &[u8] {
        match self.dialect() {
            Dialect::Old => b"",
            _ => self.text(GROUP),
        }
    }

    pub fn mode(&self) -> Option<u32> {
        number(&self.0[MODE]).and_then(|mode| u32::try_from(mode).ok())
    }

    pub fn user_id(&self) -> Option<u32> {
        number(&self.0[USER_ID]).and_then(|id| u32::try_from(id).ok())
    }

    pub fn group_id(&self) -> Option<u32> {
        number(&self.0[GROUP_ID]).and_then(|id| u32::try_from(id).ok())
    }

    pub fn size(&self) -> Option<u64> {
        number(&self.0[SIZE]).and_then(|size| u64::try_from(size).ok())
    }

    /// In seconds since 1970.
    pub fn modified(&self) -> Option<i64> {
        number(&self.0[MODIFIED])
    }

    /// When the entry was last read, if known.
    pub fn accessed(&self) -> Option<i64> {
        let field = match self.dialect() {
            Dialect::Gnu => 345..357,
            Dialect::Star => 476..488,
            Dialect::Old | Dialect::Posix => return None,
        };
        number(&self.0[field]).filter(|time| *time != 0)
    }

    pub fn device(&self) -> (u32, u32) {
        let part = |field: Range<usize>| {
            let value = number(&self.0[field]).unwrap_or(0);
            u32::try_from(value).unwrap_or(0)
        };
        match self.dialect() {
            Dialect::Old => (0, 0),
            _ => (part(MAJOR), part(MINOR)),
        }
    }
}

/// Whether the data begins with a header.
pub(crate) fn is_header(data: &[u8]) -> bool {
    data.first_chunk()
        .is_some_and(|block| Header::new(block).is_some())
}

/// Like [`is_header`], but only accepts headers of which there is hardly any doubt.
pub(super) fn is_marked_header(data: &[u8]) -> bool {
    data.get(MAGIC)
        .is_some_and(|magic| magic.starts_with(b"ustar"))
        && is_header(data)
}

pub(super) fn until_zero(field: &[u8]) -> &[u8] {
    let len = field.iter().position(|byte| *byte == 0);
    &field[..len.unwrap_or(field.len())]
}

/// Read a number, which is 0 if nothing is there.
pub(super) fn number(field: &[u8]) -> Option<i64> {
    if let [first @ (0x80 | 0xff), rest @ ..] = field {
        let start = if *first == 0xff { -1i64 } else { 0 };
        return rest.iter().try_fold(start, |value, byte| {
            value.checked_mul(256)?.checked_add(i64::from(*byte))
        });
    }
    let is_blank = |byte: &u8| matches!(byte, b' ' | 0);
    let start = field.iter().position(|byte| !is_blank(byte));
    let digits = &field[start.unwrap_or(field.len())..];
    let end = digits.iter().position(is_blank).unwrap_or(digits.len());
    digits[..end]
        .iter()
        .try_fold(0i64, |value, digit| match digit {
            b'0'..=b'7' => value.checked_mul(8)?.checked_add(i64::from(digit - b'0')),
            _ => None,
        })
}

/// What goes into the header of a new entry. Everything has to fit.
#[derive(Debug, Clone, Default)]
pub(super) struct Fields<'a> {
    pub kind: u8,
    pub name: &'a [u8],
    pub prefix: &'a [u8],
    pub link: &'a [u8],
    pub mode: u32,
    pub user_id: u64,
    pub group_id: u64,
    pub user: &'a [u8],
    pub group: &'a [u8],
    pub size: u64,
    pub modified: u64,
    pub device: (u32, u32),
}

impl Fields<'_> {
    pub fn to_block(&self) -> Block {
        let mut block = [0; BLOCK_LEN];
        let mut put = |field: Range<usize>, text: &[u8]| {
            let len = text.len().min(field.len());
            block[field.start..field.start + len].copy_from_slice(&text[..len]);
        };
        put(NAME, self.name);
        put(LINK, self.link);
        put(MAGIC, b"ustar\x0000");
        put(USER, self.user);
        put(GROUP, self.group);
        put(PREFIX, self.prefix);
        let mut put_number = |field: Range<usize>, value: u64| {
            let digits = field.len() - 1;
            put(field, format!("{value:0digits$o}").as_bytes());
        };
        put_number(MODE, u64::from(self.mode));
        put_number(USER_ID, self.user_id);
        put_number(GROUP_ID, self.group_id);
        put_number(SIZE, self.size);
        put_number(MODIFIED, self.modified);
        put_number(MAJOR, u64::from(self.device.0));
        put_number(MINOR, u64::from(self.device.1));
        block[KIND] = self.kind;
        block[CHECKSUM].fill(b' ');
        let sum: u32 = block.iter().map(|byte| u32::from(*byte)).sum();
        block[CHECKSUM].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        block
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_come_in_many_forms() {
        let cases: &[(&[u8], Option<i64>)] = &[
            (b"0000644\0", Some(0o644)),
            (b"   644 \0", Some(0o644)),
            (b"644 \0   ", Some(0o644)),
            (b"77777777", Some(0o77_777_777)),
            (b"\0\0\0\0\0\0\0\0", Some(0)),
            (b"12x\0\0\0\0\0", None),
            (b"8\0\0\0\0\0\0\0", None),
            (b"\x80\0\0\0\0\0\x01\x02", Some(258)),
            (b"\xff\xff\xff\xff\xff\xff\xff\xfe", Some(-2)),
            (b"\x80\x7f\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff", None),
        ];
        for (field, expected) in cases {
            assert_eq!(number(field), *expected, "{field:?}");
        }
    }

    #[test]
    fn a_new_header_can_be_read() {
        let fields = Fields {
            kind: b'2',
            name: b"name",
            prefix: b"some/folder",
            link: b"../target",
            mode: 0o755,
            user_id: 1000,
            group_id: MAX_ID,
            user: b"user",
            group: b"group",
            size: MAX_SIZE,
            modified: 1_700_000_000,
            device: (8, 1),
        };
        let mut block = fields.to_block();
        let header = Header::new(&block).unwrap();
        assert_eq!(header.dialect(), Dialect::Posix);
        assert_eq!(header.kind(), b'2');
        assert_eq!(header.name(), b"some/folder/name");
        assert_eq!(header.link(), b"../target");
        assert_eq!(header.mode(), Some(0o755));
        assert_eq!(header.user_id(), Some(1000));
        assert_eq!(header.group_id(), Some(0o7_777_777));
        assert_eq!(
            (header.user(), header.group()),
            (&b"user"[..], &b"group"[..])
        );
        assert_eq!(header.size(), Some(MAX_SIZE));
        assert_eq!(header.modified(), Some(1_700_000_000));
        assert_eq!(header.device(), (8, 1));
        assert!(is_marked_header(&block));
        block[0] ^= 1;
        assert!(!is_header(&block));
    }

    #[test]
    fn sums_of_signed_bytes_are_accepted() {
        let mut block = Fields {
            name: "é".as_bytes(),
            ..Fields::default()
        }
        .to_block();
        let sum = number(&block[CHECKSUM]).unwrap() - 512;
        block[CHECKSUM].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        assert!(is_header(&block));
    }
}
