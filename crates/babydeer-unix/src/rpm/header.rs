//! The header of a package: a table of values.
//!
//! ```text
//! 8e ad e8 01  reserved (4)  number of items (4)  length of the data (4)
//! for each item: tag (4)  type (4)  offset in the data (4)  number of values (4)
//! data
//! ```

use std::collections::HashMap;

use babydeer_core::{
    Error, Result,
    source::{SharedSource, SourceExt},
};

const MAGIC: &[u8; 4] = b"\x8e\xad\xe8\x01";
const INTRO_LEN: usize = 16;
const ITEM_LEN: usize = 16;
/// The limits of the program `rpm`.
const MAX_ITEMS: u32 = 0xffff;
const MAX_DATA_LEN: u32 = 0x0fff_ffff;

/// What a value is about.
pub(super) mod tag {
    // In the header with the signatures.
    pub const HEADER_SHA1: u32 = 269;
    pub const HEADER_SHA256: u32 = 273;
    // In the other one.
    pub const IMMUTABLE: u32 = 63;
    pub const NAME: u32 = 1000;
    pub const VERSION: u32 = 1001;
    pub const RELEASE: u32 = 1002;
    pub const EPOCH: u32 = 1003;
    pub const SUMMARY: u32 = 1004;
    pub const DESCRIPTION: u32 = 1005;
    pub const LICENSE: u32 = 1014;
    pub const URL: u32 = 1020;
    pub const ARCHITECTURE: u32 = 1022;
    pub const OLD_PATHS: u32 = 1027;
    pub const SIZES: u32 = 1028;
    pub const MODES: u32 = 1030;
    pub const TIMES: u32 = 1034;
    pub const DIGESTS: u32 = 1035;
    pub const LINK_TARGETS: u32 = 1036;
    pub const FLAGS: u32 = 1037;
    pub const USERS: u32 = 1039;
    pub const GROUPS: u32 = 1040;
    pub const DEVICES: u32 = 1095;
    pub const INODES: u32 = 1096;
    pub const SOURCE_PACKAGE: u32 = 1106;
    pub const FOLDER_INDICES: u32 = 1116;
    pub const NAMES: u32 = 1117;
    pub const FOLDERS: u32 = 1118;
    pub const PAYLOAD_FORMAT: u32 = 1124;
    pub const LONG_SIZES: u32 = 5008;
    pub const DIGEST_ALGORITHM: u32 = 5011;
    pub const RPM_FORMAT: u32 = 5114;
}

#[derive(Debug, Clone, Copy)]
struct Item {
    kind: u32,
    offset: usize,
    count: usize,
}

#[derive(Debug)]
pub(super) struct Header {
    /// All of it, as it is in the file.
    bytes: Vec<u8>,
    data: usize,
    items: HashMap<u32, Item>,
}

impl Header {
    /// Read the header at `start`. Returns the offset of what follows as well.
    pub fn read(source: &SharedSource, start: u64) -> Result<(Header, u64)> {
        let mut intro = [0; INTRO_LEN];
        source.read_exact_at(start, &mut intro)?;
        let [_, _, count, len] = words(&intro);
        if !intro.starts_with(MAGIC) || count > MAX_ITEMS || len > MAX_DATA_LEN {
            return Err(Error::corrupt("the header of the package is damaged"));
        }
        let data = INTRO_LEN + count as usize * ITEM_LEN;
        let bytes = source.read_vec_at(start, data + len as usize)?;
        let (items, _) = bytes[INTRO_LEN..data].as_chunks::<ITEM_LEN>();
        let items = items.iter().map(|item| {
            let [tag, kind, offset, count] = words(item);
            let item = Item {
                kind,
                offset: offset as usize,
                count: count as usize,
            };
            (tag, item)
        });
        let header = Header {
            items: items.collect(),
            data,
            bytes,
        };
        let end = start + header.bytes.len() as u64;
        Ok((header, end))
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn has(&self, tag: u32) -> bool {
        self.items.contains_key(&tag)
    }

    /// The type and number of the values, and the data from there on.
    fn find(&self, tag: u32) -> (u32, usize, &[u8]) {
        let found = self.items.get(&tag).and_then(|item| {
            let data = self.bytes.get(self.data..)?.get(item.offset..)?;
            Some((item.kind, item.count, data))
        });
        found.unwrap_or((0, 0, &[]))
    }

    /// Numbers of any size. There are none if something else is stored there.
    pub fn numbers(&self, tag: u32) -> impl Iterator<Item = u64> + '_ {
        let (kind, count, data) = self.find(tag);
        let len = match kind {
            2 => 1,
            3 => 2,
            4 => 4,
            5 => 8,
            _ => 0,
        };
        let count = if len == 0 { 0 } else { count };
        let values = data.chunks_exact(len.max(1)).take(count);
        values.map(|bytes| {
            let value = |value, byte: &u8| value << 8 | u64::from(*byte);
            bytes.iter().fold(0, value)
        })
    }

    pub fn number(&self, tag: u32) -> Option<u64> {
        self.numbers(tag).next()
    }

    /// Texts, of which translations may be the second and all following ones.
    pub fn texts(&self, tag: u32) -> impl Iterator<Item = &[u8]> + '_ {
        let (kind, count, data) = self.find(tag);
        let count = match kind {
            6 => 1,
            8 | 9 => count,
            _ => 0,
        };
        let mut texts = data.split(|byte| *byte == 0);
        // What follows the last zero has no end.
        texts.next_back();
        texts.take(count)
    }

    pub fn text(&self, tag: u32) -> Option<&[u8]> {
        self.texts(tag).next()
    }
}

/// Split 16 bytes into numbers.
fn words(bytes: &[u8; 16]) -> [u32; 4] {
    let mut words = [0; 4];
    for (word, bytes) in words.iter_mut().zip(bytes.as_chunks().0) {
        *word = u32::from_be_bytes(*bytes);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(items: &[[u32; 4]], data: &[u8]) -> Result<Header> {
        let mut bytes = MAGIC.to_vec();
        bytes.extend([0; 4]);
        bytes.extend((items.len() as u32).to_be_bytes());
        bytes.extend((data.len() as u32).to_be_bytes());
        for word in items.iter().flatten() {
            bytes.extend(word.to_be_bytes());
        }
        bytes.extend(data);
        let len = bytes.len() as u64;
        let source: SharedSource = std::sync::Arc::new(bytes);
        let (header, end) = Header::read(&source, 0)?;
        assert_eq!(end, len);
        Ok(header)
    }

    #[test]
    fn values_have_types() {
        let data = b"\x12\x34\0\x01\0\0one\0two\0rest";
        let items = [
            [1, 3, 0, 2],
            [2, 4, 0, 1],
            [3, 8, 6, 2],
            [4, 6, 10, 1],
            [5, 8, 6, 9],
            [6, 7, 0, 4],
        ];
        let header = read(&items, data).unwrap();
        assert_eq!(header.numbers(1).collect::<Vec<_>>(), [0x1234, 1]);
        assert_eq!(header.number(2), Some(0x1234_0001));
        assert_eq!(header.texts(3).collect::<Vec<_>>(), [b"one", b"two"]);
        assert_eq!(header.text(4), Some(&b"two"[..]));
        // Not more than there is.
        assert_eq!(header.texts(5).count(), 2);
        assert_eq!((header.number(6), header.text(6)), (None, None));
        assert_eq!((header.number(7), header.has(7)), (None, false));
        assert_eq!(header.number(3), None);
    }

    #[test]
    fn values_outside_of_the_data_do_not_exist() {
        let header = read(
            &[[1, 4, 3, 1], [2, 6, 99, 1], [3, 8, 0, u32::MAX]],
            b"\0\0\0\0",
        )
        .unwrap();
        assert_eq!(header.number(1), None);
        assert_eq!(header.text(2), None);
        assert_eq!(header.texts(3).count(), 4);
    }
}
