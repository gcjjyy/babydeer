//! Files of which only the parts that are not empty are stored.
//!
//! The parts follow each other in the content of the entry. A map tells where they belong:
//!
//! * Old versions of GNU tar give the entry the type `S`. The header has room for four
//!   parts, and blocks behind it for 21 more each.
//! * PAX records `GNU.sparse.offset` and `GNU.sparse.numbytes` for each part (version 0.0).
//! * A single record `GNU.sparse.map` with all these numbers (version 0.1).
//! * The numbers are lines of text in front of the first part, filled up to a multiple of
//!   512 bytes (version 1.0). This is what GNU tar writes today, and so does Baby Deer.

use std::ops::Range;

use babydeer_core::{Error, Result, mapped::Piece};

use super::{
    header::{BLOCK_LEN, Block, number},
    pax::{Records, decimal},
};

/// A place in the file and how much is stored there.
type Part = (u64, u64);

/// Where the stored parts belong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Map {
    parts: Vec<Part>,
    /// Size of the file.
    pub size: u64,
}

fn damaged() -> Error {
    Error::corrupt("the map of a sparse file is damaged")
}

impl Map {
    /// `stored` is how much the entry contains.
    pub fn new(parts: Vec<Part>, size: u64, stored: u64) -> Result<Map> {
        let (mut end, mut sum) = (0u64, 0u64);
        for (at, len) in &parts {
            if *at < end {
                return Err(damaged());
            }
            end = at.checked_add(*len).ok_or_else(damaged)?;
            sum += len;
        }
        if end > size || sum != stored {
            return Err(damaged());
        }
        Ok(Map { parts, size })
    }

    /// How to put the file together if its first part is at `at`.
    pub fn pieces(&self, mut at: u64) -> Vec<Piece> {
        let mut pieces = Vec::with_capacity(2 * self.parts.len() + 1);
        let mut end = 0;
        for (offset, len) in &self.parts {
            pieces.push(Piece::Zeros { len: offset - end });
            pieces.push(Piece::Data { at, len: *len });
            at += len;
            end = offset + len;
        }
        pieces.push(Piece::Zeros {
            len: self.size - end,
        });
        pieces
    }

    /// The map as it stands in front of the content.
    pub fn to_content(&self) -> Vec<u8> {
        let mut text = format!("{}\n", self.parts.len());
        for (offset, len) in &self.parts {
            text.push_str(&format!("{offset}\n{len}\n"));
        }
        let mut content = text.into_bytes();
        content.resize(content.len().next_multiple_of(BLOCK_LEN), 0);
        content
    }
}

const FIRST_PARTS: Range<usize> = 386..482;
const IS_CONTINUED: usize = 482;
const SIZE: Range<usize> = 483..495;
/// The same in the following blocks.
const MORE_PARTS: Range<usize> = 0..504;
const IS_CONTINUED_AGAIN: usize = 504;

/// Read the header of old versions of GNU tar, and blocks behind it as far as needed.
/// Returns the parts and the size of the file.
pub(super) fn from_header(
    header: &Block,
    mut next_block: impl FnMut() -> Result<Block>,
) -> Result<(Vec<Part>, u64)> {
    let mut parts = Vec::new();
    push_parts(&mut parts, &header[FIRST_PARTS])?;
    let mut is_continued = header[IS_CONTINUED] != 0;
    while is_continued {
        let block = next_block()?;
        push_parts(&mut parts, &block[MORE_PARTS])?;
        is_continued = block[IS_CONTINUED_AGAIN] != 0;
    }
    let size = number(&header[SIZE]).and_then(|size| u64::try_from(size).ok());
    Ok((parts, size.ok_or_else(damaged)?))
}

fn push_parts(parts: &mut Vec<Part>, fields: &[u8]) -> Result<()> {
    for part in fields.as_chunks::<24>().0 {
        let (offset, len) = part.split_at(12);
        if len[0] == 0 {
            break;
        }
        let read = |field| number(field).and_then(|value| u64::try_from(value).ok());
        let part = read(offset).zip(read(len)).ok_or_else(damaged)?;
        parts.push(part);
    }
    Ok(())
}

/// Read the records of the versions 0.0 and 0.1.
pub(super) fn from_records(records: &Records) -> Result<Option<Vec<Part>>> {
    if let Some(map) = records.get("GNU.sparse.map") {
        let numbers = map.split(|byte| *byte == b',').map(decimal);
        let numbers: Option<Vec<u64>> = match map {
            b"" => Some(Vec::new()),
            _ => numbers.collect(),
        };
        return pairs(numbers.ok_or_else(damaged)?).map(Some);
    }
    let mut numbers = Vec::new();
    for (key, value) in records.iter() {
        let is_expected = match key {
            b"GNU.sparse.offset" => numbers.len() % 2 == 0,
            b"GNU.sparse.numbytes" => numbers.len() % 2 == 1,
            _ => continue,
        };
        let value = decimal(value).filter(|_| is_expected);
        numbers.push(value.ok_or_else(damaged)?);
    }
    if numbers.is_empty() {
        return Ok(None);
    }
    pairs(numbers).map(Some)
}

/// Read the lines in front of the content, one block at a time.
pub(super) fn from_content(mut next_block: impl FnMut() -> Result<Block>) -> Result<Vec<Part>> {
    let mut numbers = Vec::new();
    let mut line = Vec::new();
    // The number of parts comes first.
    let mut missing = 1;
    while missing > 0 {
        for byte in next_block()? {
            if byte != b'\n' {
                line.push(byte);
                continue;
            }
            let value = decimal(&line).ok_or_else(damaged)?;
            line.clear();
            missing -= 1;
            if numbers.is_empty() {
                missing = value.checked_mul(2).ok_or_else(damaged)?;
            }
            numbers.push(value);
            if missing == 0 {
                break;
            }
        }
        if line.len() > 20 {
            return Err(damaged());
        }
    }
    numbers.remove(0);
    pairs(numbers)
}

fn pairs(numbers: Vec<u64>) -> Result<Vec<Part>> {
    let (pairs, []) = numbers.as_chunks::<2>() else {
        return Err(damaged());
    };
    Ok(pairs.iter().map(|[at, len]| (*at, *len)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_have_to_make_sense() {
        assert!(Map::new(vec![(0, 5), (10, 5), (20, 0)], 20, 10).is_ok());
        assert!(Map::new(vec![], 1 << 40, 0).is_ok());
        for (parts, size, stored) in [
            // Overlapping, too long, more or less than what is stored, too large.
            (vec![(0, 5), (4, 5)], 20, 10),
            (vec![(0, 5), (10, 5)], 14, 10),
            (vec![(0, 5)], 20, 4),
            (vec![(0, 5)], 20, 6),
            (vec![(5, u64::MAX)], u64::MAX, u64::MAX),
        ] {
            assert!(Map::new(parts.clone(), size, stored).is_err(), "{parts:?}");
        }
    }

    #[test]
    fn parts_and_holes_alternate() {
        let map = Map::new(vec![(0, 5), (10, 5)], 20, 10).unwrap();
        let expected = [
            Piece::Zeros { len: 0 },
            Piece::Data { at: 100, len: 5 },
            Piece::Zeros { len: 5 },
            Piece::Data { at: 105, len: 5 },
            Piece::Zeros { len: 5 },
        ];
        assert_eq!(map.pieces(100), expected);
    }

    #[test]
    fn maps_in_the_content_can_be_long() {
        let parts: Vec<Part> = (0..500).map(|i| (i * 1000, 3)).collect();
        let map = Map::new(parts.clone(), 1_000_000, 1500).unwrap();
        let content = map.to_content();
        assert!(content.len() > 4096 && content.len().is_multiple_of(512));
        let mut blocks = content.as_chunks::<512>().0.iter();
        let read = from_content(|| blocks.next().copied().ok_or_else(damaged)).unwrap();
        assert_eq!(read, parts);
        assert!(blocks.next().is_none());

        for bad in [
            "x\n",
            "\n",
            "2\n1\n2\n3\n",
            "1\n-1\n5\n",
            "123456789012345678901",
        ] {
            let mut block = [0; 512];
            block[..bad.len()].copy_from_slice(bad.as_bytes());
            let mut blocks = [block].into_iter();
            let read = from_content(|| blocks.next().ok_or_else(damaged));
            assert!(read.is_err(), "{bad:?}");
        }
    }

    #[test]
    fn records_describe_maps_in_two_ways() {
        let mut records = Records::default();
        assert_eq!(from_records(&records).unwrap(), None);
        for (key, value) in [
            ("GNU.sparse.offset", "0"),
            ("GNU.sparse.numbytes", "5"),
            ("GNU.sparse.offset", "10"),
            ("GNU.sparse.numbytes", "6"),
        ] {
            records.push(key, value);
        }
        assert_eq!(from_records(&records).unwrap(), Some(vec![(0, 5), (10, 6)]));
        records.push("GNU.sparse.offset", "20");
        assert!(from_records(&records).is_err());
        records.push("GNU.sparse.map", "1,2,3,4");
        assert_eq!(from_records(&records).unwrap(), Some(vec![(1, 2), (3, 4)]));
        records.push("GNU.sparse.map", "1,2,3");
        assert!(from_records(&records).is_err());
    }
}
