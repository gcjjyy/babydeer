//! UDF, the file system of DVDs, Blu-ray discs and installation discs of Windows.
//!
//! Based on [ECMA-167](https://ecma-international.org/publications-and-standards/standards/ecma-167/)
//! and the restrictions of the Optical Storage Technology Association in
//! [UDF 1.02 to 2.60](http://www.osta.org/specs/).
//!
//! # Finding the root folder
//!
//! All numbers are little-endian. Every structure begins with a tag of 16 bytes:
//!
//! | Tag | |
//! |---|---|
//! | 0 u16 | kind of the structure, see [`tag`] |
//! | 4 u8 | sum of the other 15 bytes |
//! | 8 u16, 10 u16 | CRC-16 of what follows, and how many bytes it covers |
//! | 12 u32 | number of the block the structure is in |
//!
//! An *anchor* is at one of a few well-known sectors. It tells where the sequence of
//! volume descriptors is: the *partitions* and the *logical volume*. The latter has a
//! list of maps, each of which makes a space with block numbers of its own:
//!
//! * a partition as it is,
//! * a *sparable* one (rewritable discs), of which some packets have been moved because
//!   their places were worn out,
//! * a *virtual* one (discs that can be written once), where a table at the end of the
//!   disc tells the current place of every block,
//! * a *metadata* one (Blu-ray), which is the content of a file in another partition.
//!
//! Here a [`Space`] translates such a number into a place in the image. The logical volume
//! also names the *file set*, and that one the root folder.
//!
//! # Files
//!
//! | File entry | 261 | 266 |
//! |---|---|---|
//! | 16 | ICB tag: 4 u16 strategy, 11 u8 kind of file, 18 u16 flags, the lowest three bits of which tell the kind of the extents | the same |
//! | 36 u32, 40 u32, 44 u32 | owner, group, permissions | the same |
//! | 48 u16 | number of names | the same |
//! | 56 u64 | size | the same |
//! | access, change, creation (12 bytes each) | 72, 84, - | 80, 92, 104 |
//! | length of the attributes, length of the extents | 168, 172 | 208, 212 |
//! | attributes, extents | 176 | 216 |
//!
//! Small files are stored in the place of the extents. A folder is a file with a list of
//! names and the places of their file entries. Named streams are not shown.

use std::{collections::HashSet, sync::Arc};

use babydeer_core::{
    Ctx, EntryKind, Error, Result,
    mapped::{Extents, Piece},
    source::{SharedSource, SourceExt},
    time::Timestamp,
};

use crate::{
    fields::{Civil, Fields, utf16_be},
    volume::{Content, Files, Name, Node},
};

/// Kinds of structures.
mod tag {
    pub const ANCHOR: u16 = 2;
    pub const POINTER: u16 = 3;
    pub const PARTITION: u16 = 5;
    pub const LOGICAL_VOLUME: u16 = 6;
    pub const UNALLOCATED: u16 = 7;
    pub const PRIMARY: u16 = 1;
    pub const IMPLEMENTATION: u16 = 4;
    pub const FILE_SET: u16 = 256;
    pub const FILE_IDENTIFIER: u16 = 257;
    pub const EXTENTS: u16 = 258;
    pub const INDIRECT: u16 = 259;
    pub const FILE: u16 = 261;
    pub const EXTENDED_FILE: u16 = 266;
}

/// Kinds of files.
mod kind {
    pub const UNKNOWN: u8 = 0;
    pub const FOLDER: u8 = 4;
    pub const FILE: u8 = 5;
    pub const LINK: u8 = 12;
    pub const VIRTUAL_TABLE: u8 = 248;
    pub const REAL_TIME: u8 = 249;
}

/// Chains of structures are never longer than this unless they do harm.
const MAX_CHAIN: usize = 1024;
const MAX_DEPTH: usize = 256;
/// Fragments of all files together. Each takes some memory, and a small image can
/// describe the same ones over and over again.
const MAX_PIECES: usize = 1 << 22;
const LARGEST_FOLDER: u64 = 256 << 20;
/// How far from the end of a disc its virtual allocation table is looked for.
const TABLE_REACH: u64 = 4096;

/// What the more significant byte of a checksum contributes to the next one.
const CRC_TABLE: [u16; 256] = {
    let mut table = [0; 256];
    let mut index = 0;
    while index < 256 {
        let mut crc = (index as u16) << 8;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 0x8000 == 0 {
                crc << 1
            } else {
                crc << 1 ^ 0x1021
            };
            bit += 1;
        }
        table[index] = crc;
        index += 1;
    }
    table
};

fn crc16(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0, |crc: u16, &byte| {
        let [high, low] = crc.to_be_bytes();
        CRC_TABLE[usize::from(high ^ byte)] ^ u16::from(low) << 8
    })
}

/// The kind of a structure, if its checksums are right.
fn tag_of(structure: &[u8]) -> Option<u16> {
    let tag = structure.get(..16)?;
    let sum = (0..16).filter(|&i| i != 4);
    let sum = sum.fold(0u8, |sum, i| sum.wrapping_add(tag[i]));
    let covered = structure.get(16..16 + usize::from(tag.u16_le(10)))?;
    let is_valid = tag.u16_le(0) != 0 && sum == tag[4] && crc16(covered) == tag.u16_le(8);
    is_valid.then(|| tag.u16_le(0))
}

/// Text that begins with a byte telling how it is encoded.
fn text(bytes: &[u8]) -> String {
    match bytes {
        [16 | 255, rest @ ..] => utf16_be(rest),
        [8 | 254, rest @ ..] => rest.iter().map(|&b| char::from(b)).collect(),
        _ => String::new(),
    }
}

/// Text in a field whose last byte is the length of the text.
fn field_text(field: &[u8]) -> Option<String> {
    let len = usize::from(*field.last()?);
    let text = text(field.part(0, len));
    let text = text.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    (!text.is_empty()).then(|| text.to_owned())
}

fn time(field: &[u8]) -> Option<Timestamp> {
    const UNKNOWN: i32 = -2047;
    let zone = field.u16_le(0);
    // The lower 12 bits are a number with a sign.
    let minutes = i32::from((zone << 4).cast_signed() >> 4);
    Civil {
        year: field.u16_le(2).cast_signed().into(),
        month: field.byte(4),
        day: field.byte(5),
        hour: field.byte(6),
        minute: field.byte(7),
        second: field.byte(8),
        nanosecond: u32::from(field.byte(9).min(99)) * 10_000_000
            + u32::from(field.byte(10).min(99)) * 100_000
            + u32::from(field.byte(11).min(99)) * 1_000,
        minutes_east: match zone >> 12 {
            0 => Some(0),
            _ => Some(minutes).filter(|&minutes| minutes != UNKNOWN),
        },
    }
    .timestamp()
}

/// A block and the space whose numbers it uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Place {
    space: usize,
    block: u32,
}

impl Place {
    /// From the long form of an extent.
    fn new(long: &[u8]) -> Self {
        Place {
            block: long.u32_le(4),
            space: long.u16_le(8).into(),
        }
    }
}

/// Translates places in a partition into places in the image: stretches sorted by the
/// first byte, with nothing between them.
#[derive(Debug, Default)]
struct Space {
    /// First byte in the partition and first byte in the image, if there is any.
    runs: Vec<(u64, Option<u64>)>,
    len: u64,
}

impl Space {
    fn partition(at: u64) -> Self {
        Space {
            runs: vec![(0, Some(at))],
            len: u64::MAX - at,
        }
    }

    fn push(&mut self, at: Option<u64>, len: u64) {
        let joins = self
            .runs
            .last()
            .is_some_and(|&(start, before)| match (before, at) {
                (Some(before), Some(at)) => before.checked_add(self.len - start) == Some(at),
                (None, None) => true,
                _ => false,
            });
        if !joins {
            self.runs.push((self.len, at));
        }
        self.len = self.len.saturating_add(len);
    }

    fn map(&self, mut at: u64, mut len: u64, pieces: &mut Vec<Piece>) -> Result<()> {
        let mut index = self.runs.partition_point(|run| run.0 <= at);
        while len > 0 {
            let run = index.checked_sub(1).and_then(|i| self.runs.get(i));
            let (start, target) = match run {
                Some(&(start, Some(target))) if at < self.len => (start, target),
                _ => return Err(Error::corrupt("a block lies outside of its partition")),
            };
            let end = self.runs.get(index).map_or(self.len, |next| next.0);
            let part = len.min(end - at);
            let at_image = target
                .checked_add(at - start)
                .ok_or_else(|| Error::corrupt("a block lies outside of the image"))?;
            pieces.push(Piece::Data {
                at: at_image,
                len: part,
            });
            if pieces.len() > MAX_PIECES {
                return Err(Error::limit("a file has too many fragments"));
            }
            at += part;
            len -= part;
            index += 1;
        }
        Ok(())
    }
}

/// A file entry that has been read.
struct File {
    /// The block with the entry.
    entry: Vec<u8>,
    /// Where it is in the image.
    at: u64,
    space: usize,
}

impl File {
    fn is_extended(&self) -> bool {
        self.entry.u16_le(0) == tag::EXTENDED_FILE
    }

    fn kind(&self) -> u8 {
        self.entry.byte(16 + 11)
    }

    fn flags(&self) -> u16 {
        self.entry.u16_le(16 + 18)
    }

    fn size(&self) -> u64 {
        self.entry.u64_le(56)
    }

    /// Where the extents begin in the entry, and how many bytes they have.
    fn extents(&self) -> (usize, usize) {
        let at = if self.is_extended() { 208 } else { 168 };
        let start = (at + 8) as u64 + u64::from(self.entry.u32_le(at));
        let len = u64::from(self.entry.u32_le(at + 4));
        let start = usize::try_from(start).unwrap_or(usize::MAX);
        (start, usize::try_from(len).unwrap_or(usize::MAX))
    }

    fn apply(&self, node: &mut Node) {
        const NOBODY: u32 = u32::MAX;
        let entry = &self.entry;
        let meta = &mut node.meta;
        let times = if self.is_extended() { 80 } else { 72 };
        meta.accessed = time(entry.part(times, 12));
        meta.modified = time(entry.part(times + 12, 12));
        if self.is_extended() {
            meta.created = time(entry.part(times + 24, 12));
        }
        let permissions = entry.u32_le(44);
        let special = u32::from(self.flags() >> 6 & 7);
        // Set-uid, set-gid and sticky have the opposite order.
        let special = (special & 1) << 2 | special & 2 | special >> 2;
        let mode = [10, 5, 0].map(|shift| permissions >> shift & 7);
        meta.unix_mode = Some(special << 9 | mode[0] << 6 | mode[1] << 3 | mode[2]);
        meta.uid = Some(entry.u32_le(36)).filter(|&id| id != NOBODY);
        meta.gid = Some(entry.u32_le(40)).filter(|&id| id != NOBODY);
    }
}

struct Reader<'a> {
    image: &'a SharedSource,
    ctx: &'a Ctx,
    lenient: bool,
    sector_len: u64,
    block_len: u64,
    spaces: Vec<Space>,
    pieces: usize,
    /// Blocks with extents that did not fit into the entries of their files.
    lists: u64,
    /// Size of all folders.
    folder_bytes: u64,
    nodes: Vec<Node>,
    damaged: bool,
}

/// What the volume descriptors say.
#[derive(Default)]
struct Descriptors {
    /// Number and first sector. If there are several with the same number, the last one
    /// counts.
    partitions: Vec<(u16, u32)>,
    volume: Option<Vec<u8>>,
}

/// Whether the sectors behind the first 16 announce a UDF file system.
pub(crate) fn is_announced(image: &SharedSource, session: u64) -> bool {
    const FIRST: u64 = 16;
    for sector in session + FIRST..session + FIRST + 64 {
        let Ok(id) = image.read_up_to_at(sector * 2048 + 1, 5) else {
            break;
        };
        match &id[..] {
            b"NSR02" | b"NSR03" => return true,
            b"BEA01" | b"CD001" | b"BOOT2" | b"CDW02" | b"TEA01" | [0, 0, 0, 0, 0] => {}
            _ => break,
        }
    }
    false
}

/// Whether a plain split DVD without an ISO descriptor has reached its end.
/// A closed disc repeats the anchor at the end. A write-once disc instead
/// finishes with the file entry of its virtual allocation table (UDF 2.00+).
pub(crate) fn is_disc_end(image: &SharedSource) -> Result<bool> {
    const SECTOR: u64 = 2048;
    let last = (image.size() / SECTOR).saturating_sub(1);
    if last <= 256 {
        return Ok(false);
    }
    let tail = image.read_vec_at(last * SECTOR, SECTOR as usize)?;
    let tag = tag_of(&tail);
    let anchor = tag == Some(tag::ANCHOR) && u64::from(tail.u32_le(12)) == last;
    let table =
        matches!(tag, Some(tag::FILE | tag::EXTENDED_FILE)) && tail.byte(27) == kind::VIRTUAL_TABLE;
    if !anchor && !table {
        return Ok(false);
    }
    let first = image.read_vec_at(256 * SECTOR, 512)?;
    if tag_of(&first) != Some(tag::ANCHOR) || first.u32_le(12) != 256 {
        return Ok(false);
    }
    if anchor {
        return Ok(first.part(16, 16) == tail.part(16, 16));
    }
    let found = Descriptors::read(image, SECTOR, first.u32_le(16), first.u32_le(20))?;
    let block = u64::from(tail.u32_le(12));
    Ok(found
        .partitions
        .iter()
        .any(|&(_, start)| u64::from(start) + block == last))
}

/// The files of a UDF file system, `None` if there is none in the session that begins
/// with the given sector.
pub(crate) fn read(
    image: &SharedSource,
    session: u64,
    lenient: bool,
    ctx: &Ctx,
) -> Result<Option<Files>> {
    let Some((sector_len, anchor)) = find_anchor(image, session)? else {
        let error = "the disc has a UDF file system without its beginning";
        return match is_announced(image, session) {
            true => Err(Error::corrupt(error)),
            false => Ok(None),
        };
    };
    let mut reader = Reader {
        image,
        ctx,
        lenient,
        sector_len,
        block_len: sector_len,
        spaces: Vec::new(),
        pieces: 0,
        lists: 0,
        folder_bytes: 0,
        nodes: Vec::new(),
        damaged: false,
    };
    // The second sequence is a copy of the first one.
    let mut found = Descriptors::default();
    for at in [16, 24] {
        found = Descriptors::read(image, sector_len, anchor.u32_le(at), anchor.u32_le(at + 4))?;
        if found.volume.is_some() && !found.partitions.is_empty() {
            break;
        }
    }
    let volume = found
        .volume
        .ok_or_else(|| Error::corrupt("the disc has no intact description of its volume"))?;
    let label = field_text(volume.part(84, 128));
    let revision = volume.u16_le(216 + 24);
    let root = reader.mount(&volume, &found.partitions)?;
    reader.tree(root)?;
    reader.forget_uniform_modes();
    Ok(Some(Files {
        nodes: reader.nodes,
        label,
        variant: match revision {
            0x0100..=0x0999 => format!("UDF {:x}.{:02x}", revision >> 8, revision & 0xff),
            _ => "UDF".to_owned(),
        },
        damaged: reader.damaged,
    }))
}

/// The length of a sector and the anchor.
fn find_anchor(image: &SharedSource, session: u64) -> Result<Option<(u64, Vec<u8>)>> {
    for sector_len in [2048, 512, 4096, 1024] {
        let count = image.size() / sector_len;
        let from_end = [257, 1, 256].map(|n| count.checked_sub(n));
        let places = [Some(session + 256), Some(session + 512)];
        for sector in places.into_iter().chain(from_end).flatten() {
            // Between the tracks of a disc there may be nothing at all.
            let at = sector.saturating_mul(sector_len);
            let Ok(anchor) = image.read_up_to_at(at, 512) else {
                continue;
            };
            let is_here = u64::from(anchor.u32_le(12)) == sector;
            if is_here && tag_of(&anchor) == Some(tag::ANCHOR) {
                return Ok(Some((sector_len, anchor)));
            }
        }
    }
    Ok(None)
}

impl Descriptors {
    fn read(image: &SharedSource, sector_len: u64, len: u32, sector: u32) -> Result<Self> {
        let mut found = Descriptors::default();
        let mut newest = 0;
        let mut sector = u64::from(sector);
        let mut left = u64::from(len) / sector_len;
        for _ in 0..MAX_CHAIN {
            if left == 0 {
                break;
            }
            let descriptor = image.read_up_to_at(sector * sector_len, sector_len as usize)?;
            (sector, left) = (sector + 1, left - 1);
            match tag_of(&descriptor) {
                Some(tag::PARTITION) => {
                    let number = descriptor.u16_le(22);
                    found.partitions.retain(|partition| partition.0 != number);
                    found.partitions.push((number, descriptor.u32_le(188)));
                }
                Some(tag::LOGICAL_VOLUME) if descriptor.u32_le(16) >= newest => {
                    newest = descriptor.u32_le(16);
                    found.volume = Some(descriptor);
                }
                Some(tag::POINTER) => {
                    left = u64::from(descriptor.u32_le(20)) / sector_len;
                    sector = descriptor.u32_le(24).into();
                }
                Some(
                    tag::PRIMARY | tag::IMPLEMENTATION | tag::UNALLOCATED | tag::LOGICAL_VOLUME,
                ) => {}
                _ => break,
            }
        }
        Ok(found)
    }
}

impl Reader<'_> {
    fn damage(&mut self, error: Error) -> Result<()> {
        if !self.lenient || error.is_fatal() {
            return Err(error);
        }
        self.damaged = true;
        Ok(())
    }

    /// Set up the spaces. Returns the place of the root folder.
    fn mount(&mut self, volume: &[u8], partitions: &[(u16, u32)]) -> Result<Place> {
        let block_len = u64::from(volume.u32_le(212));
        if !(512..=32768).contains(&block_len) || !block_len.is_power_of_two() {
            return Err(Error::corrupt("a disc with an impossible block length"));
        }
        self.block_len = block_len;
        let start = |number: u16| {
            let mut found = partitions.iter().filter(|partition| partition.0 == number);
            let (_, sector) = found
                .next()
                .ok_or_else(|| Error::corrupt("a partition of the disc is missing"))?;
            Ok::<u64, Error>(u64::from(*sector) * self.sector_len)
        };
        let mut maps = volume.part(440, volume.u32_le(264) as usize);
        // The spaces made of a file, which can be found only when the others are there.
        let mut files = Vec::new();
        for _ in 0..volume.u32_le(268) {
            let len = usize::from(maps.byte(1));
            if len < 6 || len > maps.len() {
                return Err(Error::corrupt("the list of partitions is damaged"));
            }
            let (map, rest) = maps.split_at(len);
            maps = rest;
            let mut space = match map.byte(0) {
                1 => Space::partition(start(map.u16_le(4))?),
                2 => Space::partition(start(map.u16_le(38))?),
                _ => return Err(Error::unsupported_method("an unknown kind of partition")),
            };
            if map.byte(0) == 2 {
                match map.part(5, 23) {
                    b"*UDF Sparable Partition" => space = self.sparable(map, &space)?,
                    b"*UDF Metadata Partition"
                    | [
                        b'*',
                        b'U',
                        b'D',
                        b'F',
                        b' ',
                        b'V',
                        b'i',
                        b'r',
                        b't',
                        b'u',
                        b'a',
                        b'l',
                        ..,
                    ] => files.push((self.spaces.len(), map)),
                    _ => return Err(Error::unsupported_method("an unknown kind of partition")),
                }
            }
            self.spaces.push(space);
        }
        for (index, map) in files {
            // Until now it has been the partition with the file.
            let space = match map.byte(10) {
                b'V' => self.virtual_space(index)?,
                _ => self.metadata_space(map, index)?,
            };
            self.spaces[index] = space;
        }

        let set = self.block(Place::new(volume.part(248, 16)))?.0;
        if tag_of(&set) != Some(tag::FILE_SET) {
            return Err(Error::corrupt("the disc has no intact list of its files"));
        }
        Ok(Place::new(set.part(400, 16)))
    }

    fn sparable(&self, map: &[u8], partition: &Space) -> Result<Space> {
        const HEAD: usize = 56;
        const NOT_USED: u32 = 0xffff_fff0;
        let packet = u64::from(map.u16_le(40));
        let table_len = map.u32_le(44) as usize;
        let mut best: Option<Vec<u8>> = None;
        for table in 0..usize::from(map.byte(42)).min(4) {
            let sector = u64::from(map.u32_le(48 + 4 * table));
            let len = table_len.min(HEAD + 8 * usize::from(u16::MAX));
            let table = self.image.read_up_to_at(sector * self.sector_len, len)?;
            let is_table = table.part(16 + 1, 18) == b"*UDF Sparing Table";
            let is_newer = |best: &Vec<u8>| table.u32_le(52) > best.u32_le(52);
            if is_table && best.as_ref().is_none_or(is_newer) {
                best = Some(table);
            }
        }
        let Some(table) = best.filter(|_| packet > 0) else {
            return Err(Error::corrupt("the table of replaced sectors is missing"));
        };
        let count = usize::from(table.u16_le(48));
        let entries = table.part(HEAD, 8 * count).as_chunks::<8>().0;
        let mut moved: Vec<(u32, u32)> = entries
            .iter()
            .map(|entry| (entry.u32_le(0), entry.u32_le(4)))
            .filter(|&(block, _)| block < NOT_USED)
            .collect();
        moved.sort_unstable();
        moved.dedup_by_key(|entry| entry.0);
        let Some(&(_, Some(start))) = partition.runs.first() else {
            return Err(Error::corrupt("a partition of the disc is missing"));
        };
        let mut space = Space::default();
        for (block, sector) in moved {
            let at = u64::from(block) * self.block_len;
            // Overlapping ones cannot be right.
            if at < space.len {
                continue;
            }
            if at > space.len {
                space.push(Some(start + space.len), at - space.len);
            }
            let target = u64::from(sector) * self.sector_len;
            space.push(Some(target), packet * self.block_len);
        }
        let behind = start.saturating_add(space.len);
        space.push(Some(behind), u64::MAX - behind);
        Ok(space)
    }

    /// The content of a file that describes a space.
    fn metadata_space(&mut self, map: &[u8], index: usize) -> Result<Space> {
        let mut result = Err(Error::corrupt("the disc has no intact metadata"));
        // The second one is a copy.
        for at in [40, 44] {
            let place = Place {
                space: index,
                block: map.u32_le(at),
            };
            let pieces = self.file(place).and_then(|file| self.pieces(&file));
            match pieces {
                Ok(pieces) => {
                    let mut space = Space::default();
                    for piece in pieces {
                        match piece {
                            Piece::Data { at, len } => space.push(Some(at), len),
                            Piece::Zeros { len } => space.push(None, len),
                        }
                    }
                    return Ok(space);
                }
                Err(e) if e.is_fatal() => return Err(e),
                Err(e) => result = Err(e),
            }
        }
        result
    }

    /// The end of the image without the zeros that some programs add.
    fn end_of_data(&self) -> Result<u64> {
        const STEP: u64 = 256 << 10;
        const MOST_ZEROS: u64 = 256 << 20;
        let mut end = self.image.size();
        let least = end.saturating_sub(MOST_ZEROS);
        while end > least {
            self.ctx.check_cancelled()?;
            let start = end.saturating_sub(STEP);
            let part = self.image.read_vec_at(start, (end - start) as usize)?;
            if let Some(last) = part.iter().rposition(|&byte| byte != 0) {
                return Ok(start + last as u64 + 1);
            }
            end = start;
        }
        Ok(end)
    }

    /// The table that tells the place of every block is what was written last.
    fn virtual_space(&mut self, index: usize) -> Result<Space> {
        let start = match self.spaces[index].runs.first() {
            Some(&(_, Some(start))) => start / self.sector_len,
            _ => 0,
        };
        let sectors = self.end_of_data()?.div_ceil(self.sector_len);
        let first = sectors.saturating_sub(TABLE_REACH).max(start);
        for sector in (first..sectors).rev() {
            self.ctx.check_cancelled()?;
            let at = sector * self.sector_len;
            let head = self.image.read_up_to_at(at, 16)?;
            let is_here = u64::from(head.u32_le(12)) == sector - start;
            if !is_here || !matches!(head.u16_le(0), tag::FILE | tag::EXTENDED_FILE) {
                continue;
            }
            let place = Place {
                space: index,
                block: head.u32_le(12),
            };
            let Ok(file) = self.file(place) else {
                continue;
            };
            if !matches!(file.kind(), kind::VIRTUAL_TABLE | kind::UNKNOWN) {
                continue;
            }
            let table = self.content(&file)?;
            // The first version has its description at the end.
            let entries = match file.kind() {
                kind::VIRTUAL_TABLE => table.get(usize::from(table.u16_le(0))..),
                _ => {
                    let end = table.len().saturating_sub(36);
                    let is_table = table.part(end + 1, 22) == b"*UDF Virtual Alloc Tbl";
                    is_table.then(|| &table[..end])
                }
            };
            let Some(entries) = entries else {
                continue;
            };
            let mut space = Space::default();
            for entry in entries.as_chunks::<4>().0 {
                let block = Some(entry.u32_le(0)).filter(|&block| block != u32::MAX);
                let at =
                    block.map(|block| start * self.sector_len + u64::from(block) * self.block_len);
                space.push(at, self.block_len);
            }
            return Ok(space);
        }
        Err(Error::corrupt(
            "the disc has not been closed or is cut off, its table of blocks is missing",
        ))
    }

    /// A block and its place in the image.
    fn block(&self, place: Place) -> Result<(Vec<u8>, u64)> {
        let space = self.spaces.get(place.space);
        let space = space.ok_or_else(|| Error::corrupt("a file in an unknown partition"))?;
        let mut pieces = Vec::new();
        space.map(
            u64::from(place.block) * self.block_len,
            self.block_len,
            &mut pieces,
        )?;
        match pieces[..] {
            [Piece::Data { at, len }] => Ok((self.image.read_vec_at(at, len as usize)?, at)),
            _ => Err(Error::corrupt("a block of the disc is in several pieces")),
        }
    }

    fn file(&self, mut place: Place) -> Result<File> {
        const REWRITTEN: u16 = 4096;
        for _ in 0..MAX_CHAIN {
            let (entry, at) = self.block(place)?;
            if !matches!(tag_of(&entry), Some(tag::FILE | tag::EXTENDED_FILE)) {
                break;
            }
            // Discs that can be written only once may have a newer version of the entry,
            // to which the next block points.
            if entry.u16_le(16 + 4) == REWRITTEN {
                let next = Place {
                    block: place.block.saturating_add(1),
                    ..place
                };
                if let Ok((pointer, _)) = self.block(next)
                    && tag_of(&pointer) == Some(tag::INDIRECT)
                {
                    place = Place::new(pointer.part(36, 16));
                    continue;
                }
            }
            return Ok(File {
                entry,
                at,
                space: place.space,
            });
        }
        Err(Error::corrupt("the description of a file is damaged"))
    }

    /// Where the content of a file is, exactly as long as the file.
    fn pieces(&mut self, file: &File) -> Result<Vec<Piece>> {
        const SHORT: u16 = 0;
        const LONG: u16 = 1;
        const EXTENDED: u16 = 2;
        const EMBEDDED: u16 = 3;
        let mut left = file.size();
        let (start, len) = file.extents();
        let list = file.entry.get(start..).and_then(|rest| rest.get(..len));
        let list = list.ok_or_else(|| Error::corrupt("the description of a file is damaged"))?;
        let form = file.flags() & 7;
        let mut pieces = Vec::new();
        let entry_len = match form {
            SHORT => 8,
            LONG => 16,
            EXTENDED => 20,
            EMBEDDED if left <= len as u64 => {
                let at = file.at + start as u64;
                return Ok(vec![Piece::Data { at, len: left }]);
            }
            _ => return Err(Error::corrupt("the description of a file is damaged")),
        };
        let mut list = list.to_vec();
        loop {
            self.ctx.check_cancelled()?;
            let mut next = None;
            for extent in list.chunks_exact(entry_len) {
                let kind = extent.u32_le(0) >> 30;
                let len = u64::from(extent.u32_le(0) & 0x3fff_ffff);
                if len == 0 || left == 0 {
                    break;
                }
                let place = match form {
                    SHORT => Place {
                        block: extent.u32_le(4),
                        space: file.space,
                    },
                    LONG => Place::new(extent),
                    // Two more lengths come before the place.
                    _ => Place::new(extent.part(8, 12)),
                };
                if kind == 3 {
                    next = Some(place);
                    break;
                }
                let len = len.min(left);
                left -= len;
                if kind == 0 {
                    let space = self.spaces.get(place.space);
                    let space =
                        space.ok_or_else(|| Error::corrupt("a file in an unknown partition"))?;
                    space.map(u64::from(place.block) * self.block_len, len, &mut pieces)?;
                } else {
                    pieces.push(Piece::Zeros { len });
                }
                if self.pieces.saturating_add(pieces.len()) > MAX_PIECES {
                    return Err(Error::limit(
                        "the files of the disc have too many fragments",
                    ));
                }
            }
            let Some(place) = next else {
                break;
            };
            // Each of these blocks belongs to one file only, unless they form a loop.
            self.lists += 1;
            let (block, _) = self.block(place)?;
            if tag_of(&block) != Some(tag::EXTENTS)
                || self.lists > self.image.size() / self.block_len
            {
                return Err(Error::corrupt(
                    "the list of the pieces of a file is damaged",
                ));
            }
            list = block.part(24, block.u32_le(20) as usize).to_vec();
        }
        self.pieces += pieces.len();
        // Holes are in the list, too, so this is not one of them.
        if left > 0 {
            return Err(Error::corrupt("a part of a file is not in the image"));
        }
        Ok(pieces)
    }

    /// The content of a file that describes something.
    fn content(&mut self, file: &File) -> Result<Vec<u8>> {
        let pieces = self.pieces(file)?;
        let len = file.size();
        if len > LARGEST_FOLDER.min(self.image.size()) {
            return Err(Error::corrupt("a folder does not fit into the image"));
        }
        let content: SharedSource = Arc::new(Extents::new(Arc::clone(self.image), pieces)?);
        content.read_vec_at(0, len as usize)
    }

    fn tree(&mut self, root: Place) -> Result<()> {
        let mut visited = HashSet::from([root]);
        let file = self.file(root)?;
        let mut pending = vec![(file, None, 0)];
        while let Some((file, parent, depth)) = pending.pop() {
            let known = pending.len();
            self.folder_bytes = self.folder_bytes.saturating_add(file.size());
            if self.folder_bytes > self.image.size() {
                self.damage(Error::corrupt("the folders do not fit into the image"))?;
                break;
            }
            let content = match self.content(&file) {
                Ok(content) => content,
                Err(e) => {
                    self.damage(e)?;
                    continue;
                }
            };
            let mut rest = &content[..];
            while !rest.is_empty() {
                self.ctx.check_cancelled()?;
                let record_len = 38 + usize::from(rest.u16_le(36)) + usize::from(rest.byte(19));
                let record = rest.part(0, record_len.next_multiple_of(4));
                if record.len() < record_len || tag_of(record) != Some(tag::FILE_IDENTIFIER) {
                    self.damage(Error::corrupt("the list of a folder is damaged"))?;
                    break;
                }
                rest = &rest[record.len()..];
                const DELETED: u8 = 4;
                const ABOVE: u8 = 8;
                if record.byte(18) & (DELETED | ABOVE) != 0 {
                    continue;
                }
                let place = Place::new(record.part(20, 16));
                let file = match self.file(place) {
                    Ok(file) => file,
                    Err(e) => {
                        self.damage(e)?;
                        continue;
                    }
                };
                let index = self.nodes.len();
                self.node(record, place, &file, parent)?;
                if file.kind() == kind::FOLDER {
                    if depth >= MAX_DEPTH || !visited.insert(place) {
                        let error = "the folders of the image form a loop";
                        self.damage(Error::corrupt(error))?;
                        continue;
                    }
                    pending.push((file, Some(index), depth + 1));
                }
            }
            pending[known..].reverse();
        }
        Ok(())
    }

    fn node(
        &mut self,
        record: &[u8],
        place: Place,
        file: &File,
        parent: Option<usize>,
    ) -> Result<()> {
        let name_len = usize::from(record.byte(19));
        let name = text(record.part(38 + usize::from(record.u16_le(36)), name_len));
        let entry_kind = match file.kind() {
            kind::FOLDER => EntryKind::Directory,
            kind::UNKNOWN | kind::FILE | kind::REAL_TIME | kind::LINK => EntryKind::File,
            _ => EntryKind::Special,
        };
        let mut node = Node::new(parent, Name::Text(name), entry_kind);
        file.apply(&mut node);
        if record.byte(18) & 1 != 0 {
            node.meta.dos_attributes = Some(0x02);
        }
        if file.kind() == kind::LINK {
            match self.content(file) {
                Ok(target) => node.target = Some(Name::Text(link_target(&target))),
                Err(e) => {
                    self.damage(e.clone())?;
                    node.content = Content::Unreadable(e);
                }
            }
        } else if node.meta.kind.is_file() {
            node.size = Some(file.size());
            node.method = Some("Store");
            node.identity = Some((place.space as u64) << 32 | u64::from(place.block));
            node.content = match self.pieces(file) {
                Ok(pieces) => match pieces[..] {
                    [] => Content::Nothing,
                    [Piece::Data { at, len }] => Content::Piece { at, len },
                    _ => match Extents::new(Arc::clone(self.image), pieces) {
                        Ok(pieces) => Content::Pieces(pieces),
                        Err(e) => Content::Unreadable(e),
                    },
                },
                Err(e) if e.is_fatal() => return Err(e),
                Err(e) => Content::Unreadable(e),
            };
        }
        self.nodes.push(node);
        self.ctx.limits().check_entries(self.nodes.len() as u64)
    }

    /// Programs that make discs give all files the same permissions, without the one to
    /// write. That says nothing about the files, and it would be a nuisance.
    fn forget_uniform_modes(&mut self) {
        const MAY_WRITE: u32 = 0o200;
        for is_folder in [true, false] {
            let of_kind = |node: &&mut Node| node.meta.kind.is_dir() == is_folder;
            let mut modes = HashSet::new();
            for node in self.nodes.iter_mut().filter(of_kind) {
                modes.insert(node.meta.unix_mode);
            }
            let is_uniform = modes.len() == 1;
            if is_uniform
                && modes
                    .into_iter()
                    .flatten()
                    .all(|mode| mode & MAY_WRITE == 0)
            {
                for node in self.nodes.iter_mut().filter(of_kind) {
                    node.meta.unix_mode = None;
                }
            }
        }
    }
}

/// The target of a link, which is stored as a list of components.
fn link_target(mut list: &[u8]) -> String {
    let mut target = String::new();
    while let [kind, len, _, _, rest @ ..] = list {
        let name = text(rest.part(0, (*len).into()));
        list = rest.get((*len).into()..).unwrap_or_default();
        if !target.is_empty() && !target.ends_with('/') {
            target.push('/');
        }
        match kind {
            1 | 2 => "/".clone_into(&mut target),
            3 => target.push_str(".."),
            4 => target.push('.'),
            _ => target.push_str(&name),
        }
    }
    target
}
