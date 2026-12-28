//! FAT and exFAT, the file systems of floppy disks, memory cards and USB sticks.
//!
//! Based on Microsoft's "FAT: General Overview of On-Disk Format" (fatgen103) and on the
//! [exFAT specification](https://learn.microsoft.com/windows/win32/fileio/exfat-specification).
//!
//! # Layout
//!
//! All numbers are little-endian. The first sector describes the volume:
//!
//! | FAT12, FAT16, FAT32 | | exFAT | |
//! |---|---|---|---|
//! | 11 u16 | bytes in a sector | 3 | `EXFAT   ` |
//! | 13 u8 | sectors in a cluster | 80 u32 | sector of the allocation table |
//! | 14 u16 | sectors before the first allocation table | 88 u32 | sector of the first cluster |
//! | 16 u8 | number of copies of the table | 92 u32 | number of clusters |
//! | 17 u16 | records in the root folder, 0 on FAT32 | 96 u32 | first cluster of the root folder |
//! | 19 u16, 32 u32 | sectors of the volume, one of them is 0 | 108 u8 | logarithm of the bytes in a sector |
//! | 21 u8 | medium, which is also the first byte of the table | 109 u8 | logarithm of the sectors in a cluster |
//! | 22 u16, 36 u32 | sectors of a table, the first one is 0 on FAT32 | | |
//! | 44 u32 | first cluster of the root folder on FAT32 | | |
//!
//! The *file allocation table* has an entry of 12, 16 or 32 bits for every cluster: the
//! number of the next cluster of the same file. The first cluster has the number 2. The
//! number of clusters alone decides which kind of FAT it is.
//!
//! A folder is a list of records of 32 bytes, in the root folder of FAT12 and FAT16 at a
//! fixed place behind the tables. Long names of FAT are in extra records in front of the
//! one with the short name, thirteen characters in each, the last part first. In exFAT
//! a file has a record with its times (0x85), one with its size and first cluster (0xC0),
//! and one for every 15 characters of its name (0xC1).
//!
//! FAT knows only the local time of the computer that wrote it.

use std::{collections::HashSet, sync::Arc};

use babydeer_core::{
    Ctx, EntryKind, Error, Result,
    entry::ArchiveInfo,
    format::{Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe},
    mapped::{Extents, Piece},
    reader::ArchiveReader,
    source::{SharedSource, SourceExt},
    time::{Timestamp, from_dos},
};
use jiff::SignedDuration;

use crate::{
    fields::{Civil, Fields, trimmed},
    volume::{Content, Files, Name, Node, Volume},
};

/// Images of floppy disks and other volumes with FAT.
#[derive(Debug)]
pub(crate) struct Fat;

static FORMATS: [FormatInfo; 1] = [FormatInfo {
    id: "fat",
    name: "FAT disk image",
    extensions: &["ima", "img", "vfd", "flp"],
    mime_types: &["application/x-raw-floppy-disk-image"],
    write: None,
}];

const RECORD: usize = 32;
const MAX_DEPTH: usize = 256;

const HIDDEN_AND_OTHERS: u32 = 0x27;
const LABEL: u8 = 0x08;
const FOLDER: u8 = 0x10;

impl FormatHandler for Fat {
    fn formats(&self) -> &'static [FormatInfo] {
        &FORMATS
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        let geometry = Geometry::new(probe.head)?;
        let first = probe.source.read_up_to_at(geometry.table_at, 1).ok()?;
        let is_certain = geometry.bits == Bits::Extended || first == [probe.head.byte(21)];
        let confidence = match is_certain {
            true => Confidence::STRONG,
            false => Confidence::WEAK,
        };
        Some((&FORMATS[0], confidence))
    }

    fn open(
        &self,
        format: &'static FormatInfo,
        input: Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        let files = read(&input.source, options.lenient, ctx)?;
        let files = files.ok_or_else(|| Error::unsupported_format("not a FAT file system"))?;
        let info = ArchiveInfo {
            format: format.id.to_owned(),
            variant: Some(files.variant),
            comment: files.label,
            damaged: files.damaged,
            ..ArchiveInfo::default()
        };
        Ok(Volume::new(info, files.nodes, options, ctx)?.into_reader(input.source))
    }
}

/// How the numbers of clusters are stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bits {
    Twelve,
    Sixteen,
    ThirtyTwo,
    /// 32 bits of exFAT.
    Extended,
}

/// Where everything is, in bytes.
#[derive(Clone, Copy, Debug)]
struct Geometry {
    bits: Bits,
    table_at: u64,
    /// Beginning and length of the root folder of FAT12 and FAT16.
    root_area: (u64, u64),
    /// First cluster of the root folder of the others.
    root_cluster: u32,
    /// The beginning of cluster 2.
    clusters_at: u64,
    cluster_len: u64,
    clusters: u32,
}

impl Geometry {
    /// `None` if the first sector does not describe a volume with FAT.
    fn new(boot: &[u8]) -> Option<Self> {
        if boot.part(3, 8) == b"EXFAT   " {
            return Self::extended(boot);
        }
        let sector_len = u64::from(boot.u16_le(11));
        let cluster_sectors = u64::from(boot.byte(13));
        let reserved = u64::from(boot.u16_le(14));
        let tables = u64::from(boot.byte(16));
        let root_records = u64::from(boot.u16_le(17));
        let sectors = match boot.u16_le(19) {
            0 => u64::from(boot.u32_le(32)),
            sectors => sectors.into(),
        };
        let table_sectors = match boot.u16_le(22) {
            0 => u64::from(boot.u32_le(36)),
            sectors => sectors.into(),
        };
        let is_boot_sector =
            matches!(boot.byte(0), 0xeb | 0xe9) || boot.part(510, 2) == [0x55, 0xaa];
        let is_valid = is_boot_sector
            && matches!(sector_len, 512 | 1024 | 2048 | 4096)
            && cluster_sectors.is_power_of_two()
            && reserved > 0
            && (1..=4).contains(&tables)
            && table_sectors > 0
            && matches!(boot.byte(21), 0xf0 | 0xf8..=0xff);
        if !is_valid {
            return None;
        }
        let root = reserved + tables * table_sectors;
        let root_sectors = (root_records * RECORD as u64).div_ceil(sector_len);
        let first = root + root_sectors;
        let clusters = sectors.checked_sub(first)? / cluster_sectors;
        let is_32 = boot.u16_le(22) == 0 && root_records == 0;
        let bits = match clusters {
            0 => return None,
            _ if is_32 => Bits::ThirtyTwo,
            1..4085 => Bits::Twelve,
            _ => Bits::Sixteen,
        };
        Some(Geometry {
            bits,
            table_at: reserved * sector_len,
            root_area: (root * sector_len, root_records * RECORD as u64),
            root_cluster: if is_32 { boot.u32_le(44) } else { 0 },
            clusters_at: first * sector_len,
            cluster_len: cluster_sectors * sector_len,
            clusters: u32::try_from(clusters).ok()?,
        })
    }

    fn extended(boot: &[u8]) -> Option<Self> {
        let (sector, cluster) = (boot.byte(108), boot.byte(109));
        let is_valid = (9..=12).contains(&sector) && sector + cluster.min(32) <= 25;
        let second_table = match boot.u16_le(106) & 1 {
            0 => 0,
            _ => u64::from(boot.u32_le(84)),
        };
        is_valid.then(|| Geometry {
            bits: Bits::Extended,
            table_at: (u64::from(boot.u32_le(80)) + second_table) << sector,
            root_area: (0, 0),
            root_cluster: boot.u32_le(96),
            clusters_at: u64::from(boot.u32_le(88)) << sector,
            cluster_len: 1 << (sector + cluster),
            clusters: boot.u32_le(92),
        })
    }

    fn cluster_at(&self, cluster: u32) -> u64 {
        self.clusters_at + u64::from(cluster.saturating_sub(2)) * self.cluster_len
    }

    fn has(&self, cluster: u32) -> bool {
        (2..u64::from(self.clusters) + 2).contains(&cluster.into())
    }

    /// The pieces of a file, `most` clusters at most. The second value tells whether the
    /// chain ends properly.
    ///
    /// No file has more clusters than the image, but a chain can be a loop.
    fn chain(&self, image: &SharedSource, first: u32, most: u64) -> Result<(Vec<Piece>, bool)> {
        let mut table = Table {
            image,
            geometry: self,
            window_at: 0,
            window: Vec::new(),
        };
        let mut pieces: Vec<Piece> = Vec::new();
        let mut cluster = first;
        let stored = image.size().saturating_sub(self.clusters_at);
        let most = most.min(stored.div_ceil(self.cluster_len));
        for _ in 0..most.min(self.clusters.into()) {
            if !self.has(cluster) {
                return Ok((pieces, table.is_end(cluster)));
            }
            let at = self.cluster_at(cluster);
            match pieces.last_mut() {
                Some(Piece::Data { at: start, len }) if *start + *len == at => {
                    *len += self.cluster_len;
                }
                _ => pieces.push(Piece::Data {
                    at,
                    len: self.cluster_len,
                }),
            }
            cluster = table.next(cluster)?;
        }
        Ok((pieces, table.is_end(cluster)))
    }
}

/// Reads the allocation table in larger parts.
struct Table<'a> {
    image: &'a SharedSource,
    geometry: &'a Geometry,
    window_at: u64,
    window: Vec<u8>,
}

impl Table<'_> {
    fn next(&mut self, cluster: u32) -> Result<u32> {
        const WINDOW: usize = 16 << 10;
        let number = u64::from(cluster);
        let at = self.geometry.table_at
            + match self.geometry.bits {
                Bits::Twelve => number + number / 2,
                Bits::Sixteen => number * 2,
                Bits::ThirtyTwo | Bits::Extended => number * 4,
            };
        let len = match self.geometry.bits {
            Bits::Twelve | Bits::Sixteen => 2,
            Bits::ThirtyTwo | Bits::Extended => 4,
        };
        let end = self.window_at + self.window.len() as u64;
        if at < self.window_at || at + len > end {
            self.window = self.image.read_up_to_at(at, WINDOW)?;
            self.window_at = at;
            if (self.window.len() as u64) < len {
                return Err(Error::truncated("the table of the files is cut off"));
            }
        }
        let entry = &self.window[(at - self.window_at) as usize..];
        Ok(match self.geometry.bits {
            Bits::Twelve if cluster % 2 == 1 => u32::from(entry.u16_le(0) >> 4),
            Bits::Twelve => u32::from(entry.u16_le(0) & 0xfff),
            Bits::Sixteen => entry.u16_le(0).into(),
            Bits::ThirtyTwo => entry.u32_le(0) & 0x0fff_ffff,
            Bits::Extended => entry.u32_le(0),
        })
    }

    fn is_end(&self, cluster: u32) -> bool {
        cluster
            >= match self.geometry.bits {
                Bits::Twelve => 0xff8,
                Bits::Sixteen => 0xfff8,
                Bits::ThirtyTwo => 0x0fff_fff8,
                Bits::Extended => 0xffff_fff8,
            }
    }
}

struct Pending {
    node: Option<usize>,
    depth: usize,
    place: FolderPlace,
}

enum FolderPlace {
    /// The root folder of FAT12 and FAT16.
    Area(u64, u64),
    Chain(u32),
    /// Clusters that follow each other and are not in the table.
    Piece {
        first: u32,
        len: u64,
    },
}

struct Reader<'a> {
    image: &'a SharedSource,
    geometry: Geometry,
    ctx: &'a Ctx,
    lenient: bool,
    visited: HashSet<u32>,
    folder_bytes: u64,
    nodes: Vec<Node>,
    label: Option<Vec<u8>>,
    damaged: bool,
}

/// Whether an image begins like a volume with FAT or exFAT.
pub(crate) fn is_volume(head: &[u8]) -> bool {
    Geometry::new(head).is_some()
}

/// The files of a volume with FAT or exFAT, `None` if it is something else.
pub(crate) fn read(image: &SharedSource, lenient: bool, ctx: &Ctx) -> Result<Option<Files>> {
    let boot = image.read_up_to_at(0, 512)?;
    let Some(geometry) = Geometry::new(&boot) else {
        return Ok(None);
    };
    let mut reader = Reader {
        image,
        geometry,
        ctx,
        lenient,
        visited: HashSet::new(),
        folder_bytes: 0,
        nodes: Vec::new(),
        label: None,
        damaged: false,
    };
    let is_extended = geometry.bits == Bits::Extended;
    if is_extended {
        reader.check_boot_sectors(1 << boot.byte(108))?;
    }
    let mut pending = vec![Pending {
        node: None,
        depth: 0,
        place: match geometry.bits {
            Bits::Twelve | Bits::Sixteen => {
                FolderPlace::Area(geometry.root_area.0, geometry.root_area.1)
            }
            _ => FolderPlace::Chain(geometry.root_cluster),
        },
    }];
    while let Some(folder) = pending.pop() {
        ctx.check_cancelled()?;
        let known = pending.len();
        let content = reader.content(&folder)?;
        if is_extended {
            reader.extended_folder(&content, &folder, &mut pending)?;
        } else {
            reader.folder(&content, &folder, &mut pending)?;
        }
        pending[known..].reverse();
    }
    let label = reader.label.map(|label| match is_extended {
        true => String::from_utf8_lossy(&label).into_owned(),
        // Only the program that wrote it knows the code page.
        false => String::from_utf8_lossy(trimmed(&label)).into_owned(),
    });
    Ok(Some(Files {
        nodes: reader.nodes,
        label: label.filter(|label| !label.is_empty()),
        variant: match geometry.bits {
            Bits::Twelve => "FAT12",
            Bits::Sixteen => "FAT16",
            Bits::ThirtyTwo => "FAT32",
            Bits::Extended => "exFAT",
        }
        .to_owned(),
        damaged: reader.damaged,
    }))
}

impl Reader<'_> {
    fn damage(&mut self, error: Error) -> Result<()> {
        if !self.lenient || error.is_fatal() {
            return Err(error);
        }
        self.damaged = true;
        Ok(())
    }

    /// The first eleven sectors of exFAT are protected by a checksum in the next one.
    fn check_boot_sectors(&mut self, sector_len: usize) -> Result<()> {
        const COVERED: usize = 11;
        // These change while the volume is in use.
        const LEFT_OUT: [usize; 3] = [106, 107, 112];
        let sectors = self.image.read_up_to_at(0, (COVERED + 1) * sector_len)?;
        let covered = sectors.part(0, COVERED * sector_len).iter().enumerate();
        let covered = covered.filter(|(at, _)| !LEFT_OUT.contains(at));
        let sum = covered.fold(0u32, |sum, (_, &byte)| {
            sum.rotate_right(1).wrapping_add(byte.into())
        });
        match sum == sectors.u32_le(COVERED * sector_len) {
            true => Ok(()),
            false => self.damage(Error::checksum(
                "the first sectors of the volume are damaged",
            )),
        }
    }

    fn content(&mut self, folder: &Pending) -> Result<Vec<u8>> {
        // FAT allows 65536 records, exFAT 256 MiB.
        let largest = match self.geometry.bits {
            Bits::Extended => 256 << 20,
            _ => 65536 * RECORD as u64,
        };
        let clusters = (largest / self.geometry.cluster_len).max(1);
        let pieces = match folder.place {
            FolderPlace::Area(at, len) => vec![Piece::Data { at, len }],
            FolderPlace::Piece { first, len } if self.geometry.has(first) => {
                let at = self.geometry.cluster_at(first);
                vec![Piece::Data {
                    at,
                    len: len.min(largest),
                }]
            }
            FolderPlace::Piece { .. } => Vec::new(),
            FolderPlace::Chain(first) => {
                let (pieces, is_complete) = self.geometry.chain(self.image, first, clusters)?;
                if !is_complete {
                    self.damage(Error::corrupt("a part of a folder is missing"))?;
                }
                pieces
            }
        };
        let len: u64 = pieces.iter().map(|piece| piece.len()).sum();
        // Chains can lead into each other.
        self.folder_bytes = self.folder_bytes.saturating_add(len);
        if self.folder_bytes > self.image.size().max(largest) {
            self.damage(Error::corrupt("the folders do not fit into the image"))?;
            return Ok(Vec::new());
        }
        let left = |piece: &Piece| match piece {
            Piece::Data { at, .. } => self.image.size().saturating_sub(*at),
            Piece::Zeros { .. } => 0,
        };
        let is_cut_off = pieces.iter().any(|piece| left(piece) < piece.len());
        let mut content = Vec::new();
        for piece in pieces {
            if let Piece::Data { at, len } = piece {
                content.extend(self.image.read_up_to_at(at, len as usize)?);
            }
        }
        // What is behind the end of the list does not matter.
        let is_ended = content
            .as_chunks::<RECORD>()
            .0
            .iter()
            .any(|record| record[0] == 0);
        if is_cut_off && !is_ended {
            let error = format!("the image is cut off in a folder of {len} bytes");
            self.damage(Error::truncated(error))?;
        }
        Ok(content)
    }

    /// Clusters may be used by one folder only.
    fn enter(
        &mut self,
        folder: &Pending,
        first: u32,
        place: FolderPlace,
        pending: &mut Vec<Pending>,
    ) -> Result<()> {
        if first == 0 {
            return Ok(());
        }
        if folder.depth >= MAX_DEPTH || !self.visited.insert(first) {
            return self.damage(Error::corrupt("the folders of the image form a loop"));
        }
        pending.push(Pending {
            node: Some(self.nodes.len() - 1),
            depth: folder.depth + 1,
            place,
        });
        Ok(())
    }

    fn push(&mut self, node: Node) -> Result<()> {
        self.nodes.push(node);
        self.ctx.limits().check_entries(self.nodes.len() as u64)
    }

    /// The content of a file. Its clusters are collected when it is read, because that
    /// takes a while for all files of a large disk.
    fn file(&self, first: u32, size: u64, valid: u64, is_contiguous: bool) -> Content {
        if size == 0 {
            return Content::Nothing;
        }
        let broken = || Error::corrupt("the clusters of the file are damaged");
        if !self.geometry.has(first) {
            return Content::Unreadable(broken());
        }
        let at = self.geometry.cluster_at(first);
        let stored = valid.min(size);
        if is_contiguous && stored == size {
            return Content::Piece { at, len: size };
        }
        let (image, geometry) = (Arc::clone(self.image), self.geometry);
        Content::made(at, move || {
            let pieces = match is_contiguous {
                true => vec![Piece::Data { at, len: stored }],
                false => {
                    let clusters = stored.div_ceil(geometry.cluster_len);
                    geometry.chain(&image, first, clusters)?.0
                }
            };
            let found: u64 = pieces.iter().map(|piece| piece.len()).sum();
            let mut left = stored;
            let mut exact = Vec::with_capacity(pieces.len() + 1);
            for piece in pieces {
                let len = piece.len().min(left);
                left -= len;
                if let Piece::Data { at, .. } = piece {
                    exact.push(Piece::Data { at, len });
                }
            }
            if left > 0 {
                let end = image.size();
                if found < end.saturating_sub(geometry.clusters_at) {
                    return Err(broken());
                }
                // The file is larger than what is left of the image. Its beginning can
                // still be read.
                exact.push(Piece::Data { at: end, len: left });
            }
            exact.push(Piece::Zeros { len: size - stored });
            Ok(Arc::new(Extents::new(Arc::clone(&image), exact)?))
        })
    }

    fn folder(
        &mut self,
        records: &[u8],
        folder: &Pending,
        pending: &mut Vec<Pending>,
    ) -> Result<()> {
        const DELETED: u8 = 0xe5;
        let mut long = LongName::default();
        for record in records.as_chunks::<RECORD>().0 {
            let attributes = record[11];
            match record[0] {
                0 => break,
                DELETED => {
                    long = LongName::default();
                    continue;
                }
                _ if attributes & 0x3f == 0x0f => {
                    long.add(record);
                    continue;
                }
                _ => {}
            }
            let long = std::mem::take(&mut long).finish(&record[..11]);
            if attributes & LABEL != 0 {
                if folder.node.is_none() && self.label.is_none() {
                    self.label = Some(record[..11].to_vec());
                }
                continue;
            }
            let short = short_name(record);
            if matches!(&short[..], b"." | b"..") {
                continue;
            }
            let name = long.map_or(Name::Raw(short), Name::Text);
            let is_folder = attributes & FOLDER != 0;
            let mut first = u32::from(record.u16_le(26));
            if self.geometry.bits == Bits::ThirtyTwo {
                first |= u32::from(record.u16_le(20)) << 16;
            }
            let kind = match is_folder {
                true => EntryKind::Directory,
                false => EntryKind::File,
            };
            let mut node = Node::new(folder.node, name, kind);
            let meta = &mut node.meta;
            meta.dos_attributes = Some(u32::from(attributes & 0x3f));
            meta.modified = from_dos(record.u16_le(24), record.u16_le(22));
            meta.accessed = from_dos(record.u16_le(18), 0);
            meta.created = from_dos(record.u16_le(16), record.u16_le(14))
                .and_then(|time| later(time, record[13]));
            if is_folder {
                self.push(node)?;
                self.enter(folder, first, FolderPlace::Chain(first), pending)?;
            } else {
                let size = u64::from(record.u32_le(28));
                (node.size, node.method) = (Some(size), Some("Store"));
                node.content = self.file(first, size, size, false);
                self.push(node)?;
            }
        }
        Ok(())
    }

    fn extended_folder(
        &mut self,
        records: &[u8],
        folder: &Pending,
        pending: &mut Vec<Pending>,
    ) -> Result<()> {
        const LABEL_RECORD: u8 = 0x83;
        const FILE: u8 = 0x85;
        const STREAM: u8 = 0xc0;
        const NAME: u8 = 0xc1;
        let units = |bytes: &[u8]| -> Vec<u16> {
            bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| b.u16_le(0))
                .collect()
        };
        let mut rest = records;
        while rest.len() >= RECORD && rest[0] != 0 {
            let kind = rest[0];
            let count = match kind {
                FILE => 1 + usize::from(rest[1]),
                _ => 1,
            };
            if kind == LABEL_RECORD {
                let text = units(rest.part(2, 2 * usize::from(rest[1].min(11))));
                self.label = Some(String::from_utf16_lossy(&text).into_bytes());
            }
            let set = rest.part(0, count * RECORD);
            if kind != FILE {
                rest = &rest[set.len()..];
                continue;
            }
            // The checksum does not cover itself.
            let covered = set
                .iter()
                .enumerate()
                .filter(|(at, _)| !matches!(at, 2 | 3));
            let sum = covered.fold(0u16, |sum, (_, &byte)| {
                sum.rotate_right(1).wrapping_add(byte.into())
            });
            let stream = set.part(RECORD, RECORD);
            if sum != set.u16_le(2) || stream.byte(0) != STREAM {
                self.damage(Error::checksum("the description of a file is damaged"))?;
                rest = &rest[RECORD..];
                continue;
            }
            rest = &rest[set.len()..];
            let mut name = Vec::new();
            for part in set
                .as_chunks::<RECORD>()
                .0
                .iter()
                .skip(2)
                .filter(|part| part[0] == NAME)
            {
                name.extend(units(&part[2..]));
            }
            name.truncate(stream.byte(3).into());

            let attributes = u32::from(set.u16_le(4));
            let is_folder = attributes & u32::from(FOLDER) != 0;
            let kind = match is_folder {
                true => EntryKind::Directory,
                false => EntryKind::File,
            };
            let name = Name::Text(String::from_utf16_lossy(&name));
            let mut node = Node::new(folder.node, name, kind);
            let meta = &mut node.meta;
            meta.dos_attributes = Some(attributes & (HIDDEN_AND_OTHERS | u32::from(FOLDER)));
            meta.created = extended_time(set.u32_le(8), set[20], set[22]);
            meta.modified = extended_time(set.u32_le(12), set[21], set[23]);
            meta.accessed = extended_time(set.u32_le(16), 0, set[24]);
            let is_contiguous = stream.byte(1) & 2 != 0;
            let (first, size) = (stream.u32_le(20), stream.u64_le(24));
            if is_folder {
                self.push(node)?;
                let place = match is_contiguous {
                    true => FolderPlace::Piece { first, len: size },
                    false => FolderPlace::Chain(first),
                };
                self.enter(folder, first, place, pending)?;
            } else {
                (node.size, node.method) = (Some(size), Some("Store"));
                node.content = self.file(first, size, stream.u64_le(8), is_contiguous);
                self.push(node)?;
            }
        }
        Ok(())
    }
}

/// Add a number of hundredths of a second.
fn later(time: Timestamp, hundredths: u8) -> Option<Timestamp> {
    let more = SignedDuration::from_millis(i64::from(hundredths.min(199)) * 10);
    time.checked_add(more).ok()
}

/// Times of exFAT tell how far the clock is ahead of UTC, unless nobody knew it.
fn extended_time(time: u32, hundredths: u8, zone: u8) -> Option<Timestamp> {
    const IS_KNOWN: u8 = 0x80;
    let part = |shift: u32, bits: u32| (time >> shift & ((1 << bits) - 1)) as u8;
    let time = Civil {
        year: 1980 + i64::from(part(25, 7)),
        month: part(21, 4),
        day: part(16, 5),
        hour: part(11, 5),
        minute: part(5, 6),
        second: part(0, 5) * 2,
        nanosecond: 0,
        // The lower seven bits are a number with a sign.
        minutes_east: (zone & IS_KNOWN != 0)
            .then(|| i32::from((zone << 1).cast_signed() >> 1) * 15),
    };
    later(time.timestamp()?, hundredths)
}

/// The short name of a record. Windows NT stores names in small letters as if they were
/// in capital ones, and makes a note of it.
fn short_name(record: &[u8]) -> Vec<u8> {
    const SMALL_STEM: u8 = 0x08;
    const SMALL_EXTENSION: u8 = 0x10;
    let part = |bytes: &[u8], is_small: bool| -> Vec<u8> {
        let end = bytes
            .iter()
            .rposition(|&b| b != b' ')
            .map_or(0, |last| last + 1);
        let bytes = bytes[..end].to_vec();
        if is_small {
            bytes.to_ascii_lowercase()
        } else {
            bytes
        }
    };
    let mut name = part(record.part(0, 8), record.byte(12) & SMALL_STEM != 0);
    // The real first byte would mean that the file has been deleted.
    if name.first() == Some(&0x05) {
        name[0] = 0xe5;
    }
    let extension = part(record.part(8, 3), record.byte(12) & SMALL_EXTENSION != 0);
    if !extension.is_empty() {
        name.push(b'.');
        name.extend(extension);
    }
    name
}

/// A long name, collected from the records in front of the one it belongs to.
#[derive(Default)]
struct LongName {
    /// In the order of the name.
    units: Vec<u16>,
    /// The number of the part that has to come next, 0 after the last one.
    next: u8,
    sum: u8,
}

impl LongName {
    fn add(&mut self, record: &[u8]) {
        const LAST: u8 = 0x40;
        const MOST_PARTS: u8 = 20;
        let number = record[0] & 0x3f;
        if record[0] & LAST != 0 {
            *self = LongName {
                units: Vec::new(),
                next: number,
                sum: record[13],
            };
        }
        if number == 0 || number > MOST_PARTS || number != self.next || record[13] != self.sum {
            *self = LongName::default();
            self.next = u8::MAX;
            return;
        }
        let parts = [&record[1..11], &record[14..26], &record[28..32]].concat();
        let part = parts.as_chunks::<2>().0.iter().map(|b| b.u16_le(0));
        let mut units: Vec<u16> = part.collect();
        units.append(&mut self.units);
        self.units = units;
        self.next -= 1;
    }

    /// The name, if it is complete and belongs to the file with this short name.
    fn finish(self, short: &[u8]) -> Option<String> {
        let sum = short
            .iter()
            .fold(0u8, |sum, &byte| sum.rotate_right(1).wrapping_add(byte));
        if self.units.is_empty() || self.next != 0 || sum != self.sum {
            return None;
        }
        let units: Vec<u16> = self
            .units
            .into_iter()
            .take_while(|&unit| unit != 0)
            .collect();
        Some(String::from_utf16_lossy(&units)).filter(|name| !name.is_empty())
    }
}
