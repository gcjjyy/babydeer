//! Compound files, a small file system in a file, which Windows calls structured storage.
//! Installer packages are such files, and so are the documents of older Office versions, those
//! of the Korean word processor HWP, and `Thumbs.db`.
//!
//! Source: [MS-CFB] (<https://learn.microsoft.com/openspecs/windows_protocols/ms-cfb>).
//!
//! # Layout
//!
//! All numbers are little-endian. The file consists of *sectors* of 512 bytes, or of 4096 in
//! version 4. Sector 0 begins behind the header, which fills a sector as well.
//!
//! | Header | |
//! |---|---|
//! | 0 | `D0 CF 11 E0 A1 B1 1A E1` |
//! | 26 u16 | version, 3 or 4 |
//! | 28 u16 | FFFE |
//! | 30 u16, u16 | logarithms of the lengths of a sector and of a mini sector (6) |
//! | 44 u32 | number of sectors of the allocation table |
//! | 48 u32 | first sector of the directory |
//! | 56 u32 | streams below this size (4096) are in the mini stream |
//! | 60 u32 | first sector of the allocation table for mini sectors |
//! | 68 u32 | first sector of the rest of the following list |
//! | 76 u32 × 109 | sectors of the allocation table |
//!
//! The *allocation table* has a number for every sector: that of the next sector in the same
//! stream, or FFFFFFFE at its end. If it has more than 109 sectors itself, the numbers of the
//! others are in sectors of their own, whose last number leads to the next one.
//!
//! | Directory entry, 128 bytes | |
//! |---|---|
//! | 0 | name in UTF-16, at most 31 units |
//! | 64 u16 | length of the name in bytes with the zero at its end |
//! | 66 u8 | 1: storage (a folder), 2: stream (a file), 5: the root |
//! | 68 u32 × 3 | entries before and after this one in the same folder, and one inside of it |
//! | 80 | class, 16 bytes |
//! | 100 u64, u64 | times of creation and of the last change |
//! | 116 u32 | first sector |
//! | 120 u64 | size; only the lower half counts in version 3 |
//!
//! The entries of a folder form a tree. Small streams are cut into *mini sectors* of 64 bytes,
//! with an allocation table of their own. All mini sectors together are the stream of the
//! root entry.

use std::{collections::HashSet, fmt, sync::Arc};

use babydeer_core::{
    Ctx, Error, Result,
    mapped::{Extents, Piece},
    source::{SharedSource, SourceExt},
};

use crate::fields::Fields;

pub(crate) const MAGIC: &[u8; 8] = &[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];

/// Entries that do not exist, and the largest sector that does.
const NOTHING: u32 = u32::MAX;
const LAST_SECTOR: u32 = 0xffff_fffa;

const ENTRY_LEN: usize = 128;
const IN_HEADER: usize = 109;
const MAX_DEPTH: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Storage,
    Stream,
}

/// A stream or a folder.
#[derive(Debug, Clone)]
pub(crate) struct Item {
    /// The folder it is in, which comes earlier in the list.
    pub parent: Option<usize>,
    pub name: Vec<u16>,
    pub kind: Kind,
    /// Times as Windows counts them, or 0.
    pub created: u64,
    pub modified: u64,
    pub size: u64,
    first: u32,
}

/// An opened compound file.
pub(crate) struct Compound {
    pub items: Vec<Item>,
    /// What kind of file it is.
    pub class: [u8; 16],
    pub damaged: bool,
    sectors: Sectors,
    mini: Sectors,
    /// Smaller streams consist of mini sectors.
    cutoff: u64,
}

impl fmt::Debug for Compound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} items", self.items.len())
    }
}

/// Equal pieces of a source, chained by a table.
struct Sectors {
    source: SharedSource,
    /// Where sector 0 begins.
    start: u64,
    bits: u32,
    next: Vec<u32>,
}

impl Sectors {
    /// The first `count` sectors of a chain, or all of them.
    fn chain(&self, first: u32, count: Option<u64>) -> Result<Vec<Piece>> {
        let most = self.next.len() as u64;
        let mut pieces = Vec::new();
        let mut sector = first;
        for _ in 0..count.unwrap_or(most) {
            if sector > LAST_SECTOR && count.is_none() {
                return Ok(pieces);
            }
            let at = self.start + (u64::from(sector) << self.bits);
            let Some(&next) = self.next.get(sector as usize) else {
                return Err(if sector <= LAST_SECTOR && at >= self.source.size() {
                    Error::truncated("the compound file ends too early")
                } else {
                    Error::corrupt("the sectors of a stream are damaged")
                });
            };
            pieces.push(Piece::Data {
                at,
                len: 1 << self.bits,
            });
            sector = next;
        }
        if count.is_none() && sector <= LAST_SECTOR {
            return Err(Error::corrupt("the sectors of a stream form a loop"));
        }
        Ok(pieces)
    }

    /// A stream of `size` bytes, or of all there are.
    fn stream(&self, first: u32, size: Option<u64>) -> Result<Extents> {
        if size.is_some_and(|size| size > self.source.size()) {
            return Err(Error::truncated("a stream is larger than the file"));
        }
        let mut pieces = self.chain(first, size.map(|size| size.div_ceil(1 << self.bits)))?;
        if let (Some(size), Some(Piece::Data { len, .. })) = (size, pieces.last_mut()) {
            // The number of sectors was made to fit.
            *len -= size.next_multiple_of(1 << self.bits) - size;
        }
        Extents::new(Arc::clone(&self.source), pieces)
    }
}

fn numbers(data: &[u8]) -> impl Iterator<Item = u32> {
    data.as_chunks().0.iter().copied().map(u32::from_le_bytes)
}

impl Compound {
    pub fn read(source: &SharedSource, lenient: bool, ctx: &Ctx) -> Result<Self> {
        let damaged = || Error::corrupt("the header of the compound file is damaged");
        let header = source.read_vec_at(0, 512)?;
        let at = |at: usize| Fields(header.get(at..).unwrap_or_default());
        if !header.starts_with(MAGIC) {
            return Err(Error::unsupported_format("this is not a compound file"));
        }
        let version = at(26).u16().ok_or_else(damaged)?;
        let bits = u32::from(at(30).u16().ok_or_else(damaged)?);
        let mini_bits = u32::from(at(32).u16().ok_or_else(damaged)?);
        if !(7..=20).contains(&bits) || !(2..bits).contains(&mini_bits) {
            return Err(damaged());
        }
        let directory = at(48).u32().ok_or_else(damaged)?;
        let cutoff = at(56).u32().ok_or_else(damaged)?;
        let mini_table = at(60).u32().ok_or_else(damaged)?;

        let sector_len = 1usize << bits;
        // The last sector may be cut off, if the rest of it is not used.
        let count = (source.size() >> bits).min(LAST_SECTOR.into());
        ctx.limits().check_decoder_memory(4 * count)?;
        let count = count as usize;
        let tables = table_sectors(source, &header, bits, count)?;
        let mut next = Vec::new();
        for sector in tables {
            ctx.check_cancelled()?;
            if next.len() > count {
                break;
            }
            let at = (u64::from(sector) + 1) << bits;
            let table = source.read_vec_at(at, sector_len);
            match table {
                Ok(table) => next.extend(numbers(&table)),
                Err(e) if !lenient || e.is_fatal() => return Err(e),
                Err(_) => break,
            }
        }
        let sectors = Sectors {
            source: Arc::clone(source),
            start: sector_len as u64,
            bits,
            next,
        };

        let mut compound = Compound {
            items: Vec::new(),
            class: [0; 16],
            damaged: false,
            mini: Sectors {
                source: Arc::new(Vec::new()),
                start: 0,
                bits: mini_bits,
                next: Vec::new(),
            },
            sectors,
            cutoff: cutoff.into(),
        };
        let table = compound.sectors.stream(directory, None)?;
        let table = all(Arc::new(table), ctx)?;
        let mini = compound.read_directory(&table, version < 4, lenient, ctx)?;
        if let Some((first, size)) = mini
            && size > 0
        {
            let result = compound.read_mini(first, size, mini_table, ctx);
            match result {
                Err(e) if lenient && !e.is_fatal() => compound.damaged = true,
                result => result?,
            }
        }
        Ok(compound)
    }

    fn read_mini(&mut self, first: u32, size: u64, table: u32, ctx: &Ctx) -> Result<()> {
        // Only as many bytes as are used have to be there.
        self.mini.source = Arc::new(self.sectors.stream(first, Some(size))?);
        let table = all(Arc::new(self.sectors.stream(table, None)?), ctx)?;
        self.mini.next = numbers(&table).collect();
        Ok(())
    }

    /// Returns first sector and size of the mini stream.
    fn read_directory(
        &mut self,
        table: &[u8],
        has_short_sizes: bool,
        lenient: bool,
        ctx: &Ctx,
    ) -> Result<Option<(u32, u64)>> {
        struct Record {
            left: u32,
            right: u32,
            child: u32,
            class: [u8; 16],
            kind: u8,
            item: Item,
        }
        let records = table.as_chunks::<ENTRY_LEN>().0;
        let record = |id: u32| {
            let mut fields = Fields(records.get(id as usize)?);
            let name = fields.bytes(64)?;
            let name_len = usize::from(fields.u16()?).saturating_sub(2).min(62);
            let kind = fields.u8()?;
            fields.u8()?;
            let (left, right, child) = (fields.u32()?, fields.u32()?, fields.u32()?);
            let class = fields.array()?;
            fields.u32()?;
            let (created, modified) = (fields.u64()?, fields.u64()?);
            let first = fields.u32()?;
            let size = fields.u64()?;
            let units = name.get(..name_len)?.as_chunks().0.iter();
            Some(Record {
                left,
                right,
                child,
                class,
                kind,
                item: Item {
                    parent: None,
                    name: units.copied().map(u16::from_le_bytes).collect(),
                    kind: if kind == 1 {
                        Kind::Storage
                    } else {
                        Kind::Stream
                    },
                    created,
                    modified,
                    size: if has_short_sizes {
                        size & 0xffff_ffff
                    } else {
                        size
                    },
                    first,
                },
            })
        };
        let Some(root) = record(0) else {
            return Err(Error::corrupt("the compound file has no directory"));
        };
        self.class = root.class;

        // Entries whose neighbours have still to be visited, with folder and depth.
        let mut visited = HashSet::from([0]);
        let mut pending = vec![(root.child, None, 0)];
        while let Some((id, parent, depth)) = pending.pop() {
            if id == NOTHING {
                continue;
            }
            let found = record(id).filter(|_| visited.insert(id) && depth < MAX_DEPTH);
            let Some(mut record) = found else {
                if !lenient {
                    return Err(Error::corrupt("the directory of the file is damaged"));
                }
                self.damaged = true;
                continue;
            };
            pending.push((record.right, parent, depth));
            pending.push((record.left, parent, depth));
            if !matches!(record.kind, 1 | 2) {
                continue;
            }
            if record.kind == 1 {
                pending.push((record.child, Some(self.items.len()), depth + 1));
            }
            record.item.parent = parent;
            self.items.push(record.item);
            ctx.limits().check_entries(self.items.len() as u64)?;
        }
        Ok(Some((root.item.first, root.item.size)))
    }

    /// The content of a stream.
    pub fn stream(&self, index: usize) -> Result<SharedSource> {
        let item = self
            .items
            .get(index)
            .filter(|item| item.kind == Kind::Stream);
        let item = item.ok_or_else(|| Error::internal("this stream does not exist"))?;
        if item.size == 0 {
            return Ok(Arc::new(Vec::new()));
        }
        let sectors = match item.size < self.cutoff {
            true => &self.mini,
            false => &self.sectors,
        };
        Ok(Arc::new(sectors.stream(item.first, Some(item.size))?))
    }
}

/// What kind of compound file this is, without opening it.
pub(crate) fn class(source: &SharedSource) -> Option<[u8; 16]> {
    let header = source.read_vec_at(0, 52).ok()?;
    let bits = Fields(header.get(30..)?).u16()?;
    let directory = Fields(header.get(48..)?).u32()?;
    let at = u64::from(directory)
        .checked_add(1)?
        .checked_mul(1 << bits.min(20))?;
    let class = source.read_vec_at(at + 80, 16).ok()?;
    class.try_into().ok()
}

/// The sectors of the allocation table.
fn table_sectors(source: &SharedSource, header: &[u8], bits: u32, most: usize) -> Result<Vec<u32>> {
    let mut fields = Fields(header.get(44..).unwrap_or_default());
    let wanted = fields.u32().unwrap_or_default() as usize;
    let mut more = Fields(header.get(68..).unwrap_or_default())
        .u32()
        .unwrap_or(NOTHING);
    let list = header.get(76..).unwrap_or_default();
    let mut tables: Vec<u32> = numbers(list).take(IN_HEADER.min(wanted)).collect();
    while tables.len() < wanted.min(most) && more <= LAST_SECTOR {
        let list = source.read_vec_at((u64::from(more) + 1) << bits, 1 << bits)?;
        let Some((last, list)) = list.split_last_chunk().map(|(list, last)| (last, list)) else {
            break;
        };
        tables.extend(numbers(list));
        more = u32::from_le_bytes(*last);
    }
    tables.truncate(wanted);
    tables.retain(|sector| *sector <= LAST_SECTOR);
    Ok(tables)
}

/// The whole content of a source that is needed in memory.
pub(crate) fn all(source: SharedSource, ctx: &Ctx) -> Result<Vec<u8>> {
    ctx.limits().check_decoder_memory(source.size())?;
    let len = usize::try_from(source.size());
    let len = len.map_err(|_| Error::limit("a table is too large for this computer"))?;
    source.read_vec_at(0, len)
}
