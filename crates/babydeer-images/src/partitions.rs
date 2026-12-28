//! Partition tables: where the volumes of a disk begin and end.
//!
//! Three kinds are in use. Which one a disk has is found out by looking for them in
//! this order, because the later ones also appear next to the earlier ones for the
//! benefit of older software.
//!
//! **GPT** (little-endian). The header is in the second sector, a copy of it in the
//! last one. Sectors have 512 or 4096 bytes; only the place of the header tells which.
//!
//! ```text
//!  0 "EFI PART"   8 u32 revision     12 u32 header length   16 u32 CRC-32 of the header
//! 24 u64 this sector     72 u64 first sector of the entries
//! 80 u32 number of entries          84 u32 length of an entry      88 u32 their CRC-32
//! entry: 0 type (GUID)  16 id (GUID)  32 u64 first  40 u64 last sector  56 UTF-16 name[36]
//! ```
//!
//! **Apple partition map** (big-endian). An optional driver map `ER` in the first block,
//! then one block for each partition, which includes the map itself and free space.
//!
//! ```text
//!  0 "ER"   2 u16 block length
//!  0 "PM"   4 u32 number of partitions   8 u32 first block   12 u32 number of blocks
//! 16 name[32]   48 type[32]
//! ```
//!
//! **MBR** (little-endian). Four entries in the first sector, which ends in 55 AA. One
//! of them can be an extended partition: a chain of sectors with the same layout, each
//! describing one more partition (relative to itself) and the next link (relative to the
//! beginning of the chain).
//!
//! ```text
//! 446 + 16 * i: u8 status (0 or 80), u24, u8 type, u24, u32 first sector, u32 number
//! ```
//!
//! Sources: the [UEFI specification](https://uefi.org/specifications), section 5, and
//! the documents of [libvsapm](https://github.com/libyal/libvsapm) and
//! [libvsmbr](https://github.com/libyal/libvsmbr).

use std::collections::HashSet;

use babydeer_core::{
    Error, Result,
    source::{SharedSource, SourceExt},
};

use crate::fields::Fields;

/// More entries than this are nonsense: GPT disks have 128, Apple's a few dozen.
const MAX_ENTRIES: u32 = 4096;
const MAX_LOGICAL: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scheme {
    Gpt,
    Apple,
    Mbr,
}

/// A partition as the table describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Partition {
    /// Its number as used by operating systems, beginning with 1.
    pub number: u32,
    /// Empty when it has none, which is always so with MBR.
    pub name: String,
    /// What the table says about its content, in words if known.
    pub kind: String,
    /// The table itself, free space, drivers or boot code: no volume to look into.
    pub is_service: bool,
    /// Position and length in bytes.
    pub start: u64,
    pub len: u64,
}

impl Partition {
    /// The part of `disk` which is the partition, or what is left of it when the disk
    /// is incomplete.
    pub fn open(&self, disk: &SharedSource) -> Result<SharedSource> {
        let start = self.start.min(disk.size());
        disk.slice(start, self.len.min(disk.size() - start))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Table {
    pub scheme: Scheme,
    /// In the order of the table.
    pub partitions: Vec<Partition>,
}

/// Read the partition table of a disk, `None` if there is none.
///
/// A volume without a partition table may look like one with an MBR, so make sure
/// first that there is no file system at the beginning of `disk`.
pub(crate) fn read(disk: &SharedSource) -> Result<Option<Table>> {
    for read in [read_gpt, read_apple, read_mbr] {
        if let Some(table) = read(disk)? {
            return Ok(Some(table));
        }
    }
    Ok(None)
}

fn read_gpt(disk: &SharedSource) -> Result<Option<Table>> {
    let mut found = false;
    for sector_len in [512, 4096, 2048, 1024] {
        let last = (disk.size() / sector_len).saturating_sub(1);
        for sector in [1, last] {
            let header = disk.read_up_to_at(sector * sector_len, 512)?;
            if !header.starts_with(b"EFI PART") {
                continue;
            }
            found = true;
            if let Some(partitions) = gpt_entries(disk, header, sector_len)? {
                return Ok(Some(Table {
                    scheme: Scheme::Gpt,
                    partitions,
                }));
            }
        }
    }
    if found {
        return Err(Error::corrupt(
            "both copies of the partition table are damaged",
        ));
    }
    Ok(None)
}

/// The partitions of one of the two copies, `None` if it is damaged.
fn gpt_entries(
    disk: &SharedSource,
    mut header: Vec<u8>,
    sector_len: u64,
) -> Result<Option<Vec<Partition>>> {
    let (header_len, header_crc) = (header.u32_le(12), header.u32_le(16));
    let first = header.u64_le(72);
    let (count, entry_len, crc) = (header.u32_le(80), header.u32_le(84), header.u32_le(88));
    if !(92..=512).contains(&header_len)
        || header.len() < header_len as usize
        || !(128..=4096).contains(&entry_len)
        || count > MAX_ENTRIES
    {
        return Ok(None);
    }
    header[16..20].fill(0);
    if crc32fast::hash(&header[..header_len as usize]) != header_crc {
        return Ok(None);
    }
    let at = first.saturating_mul(sector_len);
    let entries = disk.read_up_to_at(at, (count * entry_len) as usize)?;
    if crc32fast::hash(&entries) != crc {
        return Ok(None);
    }
    let partitions = entries.chunks_exact(entry_len as usize).zip(1..);
    let partitions = partitions.filter_map(|(entry, number)| {
        let kind = guid(entry.array(0));
        if kind == "00000000-0000-0000-0000-000000000000" {
            return None;
        }
        let (first, last) = (entry.u64_le(32), entry.u64_le(40));
        let name = entry[56..128].as_chunks().0.iter();
        let name = name.map(|unit| u16::from_le_bytes(*unit));
        let name: Vec<u16> = name.take_while(|&unit| unit != 0).collect();
        let (kind, is_service) = gpt_kind(kind);
        Some(Partition {
            number,
            name: String::from_utf16_lossy(&name),
            kind,
            is_service,
            start: first.saturating_mul(sector_len),
            len: (last.saturating_add(1).saturating_sub(first)).saturating_mul(sector_len),
        })
    });
    Ok(Some(partitions.collect()))
}

fn guid(bytes: [u8; 16]) -> String {
    let [a, b, c, d, e, f, g, h, rest @ ..] = bytes;
    let start = u32::from_le_bytes([a, b, c, d]);
    let (second, third) = (u16::from_le_bytes([e, f]), u16::from_le_bytes([g, h]));
    let [i, j, node @ ..] = rest;
    let node: String = node.iter().map(|b| format!("{b:02X}")).collect();
    format!("{start:08X}-{second:04X}-{third:04X}-{i:02X}{j:02X}-{node}")
}

/// Name of a type, and whether such partitions hold something else than a volume.
fn gpt_kind(guid: String) -> (String, bool) {
    let (name, is_service) = match guid.as_str() {
        "C12A7328-F81F-11D2-BA4B-00A0C93EC93B" => ("EFI system partition", false),
        "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7" => ("Windows data", false),
        "DE94BBA4-06D1-4D40-A16A-BFD50179D6AC" => ("Windows recovery", false),
        "E3C9E316-0B5C-4DB8-817D-F92DF00215AE" => ("Microsoft reserved", true),
        "21686148-6449-6E6F-744E-656564454649" => ("BIOS boot", true),
        "0FC63DAF-8483-4772-8E79-3D69D8477DE4" => ("Linux data", false),
        "0657FD6D-A4AB-43C4-84E5-0933C84B4F4F" => ("Linux swap", true),
        "E6D6D379-F507-44C2-A23C-238F2A3DF928" => ("Linux LVM", false),
        "48465300-0000-11AA-AA11-00306543ECAC" => ("Apple HFS+", false),
        "7C3457EF-0000-11AA-AA11-00306543ECAC" => ("Apple APFS", false),
        "426F6F74-0000-11AA-AA11-00306543ECAC" => ("Apple boot", false),
        "516E7CB5-6ECF-11D6-8FF8-00022D09712B" => ("FreeBSD swap", true),
        "516E7CB6-6ECF-11D6-8FF8-00022D09712B" => ("FreeBSD UFS", false),
        _ => return (guid, false),
    };
    (name.into(), is_service)
}

fn read_apple(disk: &SharedSource) -> Result<Option<Table>> {
    let head = disk.read_up_to_at(0, 4)?;
    let stated = match head.as_slice() {
        [b'E', b'R', len @ ..] => Some(u64::from(len.u16_be(0))),
        _ => None,
    };
    // Discs for two kinds of drives have a second map for the other block length, and
    // some state a length that is not the one of the map.
    let lens = stated.into_iter().chain([512, 1024, 2048, 4096]);
    for block_len in lens.filter(|len| (512..=4096).contains(len) && len.is_power_of_two()) {
        let mut partitions = Vec::new();
        let mut count = 1;
        while (partitions.len() as u32) < count {
            let number = partitions.len() as u32 + 1;
            let block = disk.read_up_to_at(u64::from(number) * block_len, 512)?;
            if !block.starts_with(b"PM") {
                break;
            }
            let (total, first, blocks) = (block.u32_be(4), block.u32_be(8), block.u32_be(12));
            if number == 1 {
                count = total.min(MAX_ENTRIES);
            }
            let text = |at: usize| {
                let text = block
                    .part(at, 32)
                    .split(|&b| b == 0)
                    .next()
                    .unwrap_or_default();
                String::from_utf8_lossy(text).into_owned()
            };
            let kind = text(48);
            partitions.push(Partition {
                number,
                name: text(16),
                is_service: ["_map", "_Free", "_Driver", "_Patches", "_FWDriver"]
                    .iter()
                    .any(|part| kind.contains(part)),
                kind,
                start: u64::from(first) * block_len,
                len: u64::from(blocks) * block_len,
            });
        }
        if !partitions.is_empty() {
            return Ok(Some(Table {
                scheme: Scheme::Apple,
                partitions,
            }));
        }
    }
    Ok(None)
}

const SECTOR_LEN: u64 = 512;

struct MbrEntry {
    kind: u8,
    first: u64,
    count: u64,
}

impl MbrEntry {
    fn is_extended(&self) -> bool {
        matches!(self.kind, 0x05 | 0x0f | 0x85)
    }

    /// `first` is relative to the sector `base`.
    fn partition(&self, number: u32, base: u64) -> Partition {
        Partition {
            number,
            name: String::new(),
            kind: mbr_kind(self.kind),
            is_service: self.is_extended() || matches!(self.kind, 0x82 | 0xee),
            start: (base + self.first) * SECTOR_LEN,
            len: self.count * SECTOR_LEN,
        }
    }
}

/// The used ones of the four entries in a sector, `None` if it is something else.
fn mbr_entries(sector: &[u8]) -> Option<Vec<(u32, MbrEntry)>> {
    if sector.part(510, 2) != [0x55, 0xaa] {
        return None;
    }
    let mut entries = Vec::new();
    for (number, entry) in (1..).zip(sector.part(446, 64).as_chunks::<16>().0) {
        let (kind, first, count) = (entry[4], entry.u32_le(8), entry.u32_le(12));
        if kind == 0 || count == 0 {
            continue;
        }
        // The sector is program code in truth if the status is something else.
        if !matches!(entry[0], 0 | 0x80) {
            return None;
        }
        entries.push((
            number,
            MbrEntry {
                kind,
                first: first.into(),
                count: count.into(),
            },
        ));
    }
    Some(entries)
}

fn read_mbr(disk: &SharedSource) -> Result<Option<Table>> {
    let sector = |number: u64| disk.read_up_to_at(number * SECTOR_LEN, SECTOR_LEN as usize);
    let Some(entries) = mbr_entries(&sector(0)?) else {
        return Ok(None);
    };
    let is_plausible = entries.iter().all(|(_, e)| {
        // An image can be cut off, but its first partition should begin inside.
        e.first > 0 && e.first < u64::from(u32::MAX)
    }) && entries
        .iter()
        .any(|(_, e)| e.first * SECTOR_LEN < disk.size());
    if !is_plausible {
        return Ok(None);
    }
    let mut partitions = Vec::new();
    let mut logical = Vec::new();
    for (number, entry) in &entries {
        partitions.push(entry.partition(*number, 0));
        if !entry.is_extended() {
            continue;
        }
        let mut seen = HashSet::new();
        let mut link = Some(entry.first);
        while let Some(at) = link.take()
            && logical.len() < MAX_LOGICAL
            && seen.insert(at)
        {
            for (_, next) in mbr_entries(&sector(at)?).unwrap_or_default() {
                if next.is_extended() {
                    link = Some(entry.first + next.first);
                } else {
                    logical.push(next.partition(5 + logical.len() as u32, at));
                }
            }
        }
    }
    partitions.extend(logical);
    Ok(Some(Table {
        scheme: Scheme::Mbr,
        partitions,
    }))
}

fn mbr_kind(kind: u8) -> String {
    let name = match kind {
        0x01 | 0x11 => "FAT12",
        0x04 | 0x06 | 0x0e | 0x14 | 0x16 | 0x1e => "FAT16",
        0x0b | 0x0c | 0x1b | 0x1c => "FAT32",
        0x07 | 0x17 => "NTFS or exFAT",
        0x05 | 0x0f | 0x85 => "extended partition",
        0x27 => "Windows recovery",
        0x82 => "Linux swap",
        0x83 => "Linux data",
        0x8e => "Linux LVM",
        0xa5 => "FreeBSD",
        0xa6 => "OpenBSD",
        0xa8 => "Apple UFS",
        0xab => "Apple boot",
        0xaf => "Apple HFS+",
        0xee => "protection of a GPT",
        0xef => "EFI system partition",
        _ => return format!("type {kind:02X}"),
    };
    name.into()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use babydeer_core::ErrorCode;

    use super::*;

    fn places(disk: Vec<u8>) -> Vec<(u32, u64, u64, bool)> {
        let table = read(&disk).unwrap().unwrap();
        let partitions = table.partitions.iter();
        partitions
            .map(|p| (p.number, p.start / 512, p.len / 512, p.is_service))
            .collect()
    }

    fn read(disk: &[u8]) -> Result<Option<Table>> {
        super::read(&(Arc::new(disk.to_vec()) as SharedSource))
    }

    fn mbr(entries: &[(u8, u32, u32)]) -> Vec<u8> {
        let mut sector = vec![0; 512];
        for (i, (kind, first, count)) in entries.iter().enumerate() {
            let entry = &mut sector[446 + 16 * i..][..16];
            entry[4] = *kind;
            entry[8..12].copy_from_slice(&first.to_le_bytes());
            entry[12..].copy_from_slice(&count.to_le_bytes());
        }
        sector[510..].copy_from_slice(&[0x55, 0xaa]);
        sector
    }

    #[test]
    fn logical_partitions_of_an_mbr() {
        let mut disk = vec![0; 100 * 512];
        disk[..512].copy_from_slice(&mbr(&[(0x0c, 2, 8), (0x05, 20, 70)]));
        disk[20 * 512..][..512].copy_from_slice(&mbr(&[(0x83, 1, 9), (0x05, 30, 20)]));
        disk[50 * 512..][..512].copy_from_slice(&mbr(&[(0x07, 2, 5)]));
        let expected = [
            (1, 2, 8, false),
            (2, 20, 70, true),
            (5, 21, 9, false),
            (6, 52, 5, false),
        ];
        assert_eq!(places(disk.clone()), expected);
        // The chain may be a loop.
        disk[50 * 512..][..512].copy_from_slice(&mbr(&[(0x07, 2, 5), (0x05, 0, 70)]));
        assert_eq!(places(disk).len(), 4);
    }

    #[test]
    fn code_at_the_end_of_a_boot_sector_is_no_mbr() {
        let mut sector = mbr(&[(0x83, 1, 9)]);
        sector.resize(2048, 0);
        assert!(read(&sector).unwrap().is_some());
        sector[446] = 0x33;
        assert_eq!(read(&sector).unwrap(), None);
        assert_eq!(read(&[0; 2048]).unwrap(), None);
    }

    #[test]
    fn a_gpt_has_a_copy_at_the_end() {
        let mut entry = vec![0; 128];
        entry[..16].copy_from_slice(&[
            0xef, 0x57, 0x34, 0x7c, 0, 0, 0xaa, 0x11, 0xaa, 0x11, 0, 0x30, 0x65, 0x43, 0xec, 0xac,
        ]);
        entry[32] = 40;
        entry[40] = 59;
        entry[56] = b'x';
        let header = |entries_at: u8| {
            let mut header = vec![0; 512];
            header[..8].copy_from_slice(b"EFI PART");
            header[12] = 92;
            header[72] = entries_at;
            header[80] = 1;
            header[84] = 128;
            header[88..92].copy_from_slice(&crc32fast::hash(&entry).to_le_bytes());
            let crc = crc32fast::hash(&header[..92]);
            header[16..20].copy_from_slice(&crc.to_le_bytes());
            header
        };
        let mut disk = vec![0; 100 * 512];
        disk[512..1024].copy_from_slice(&header(2));
        disk[1024..][..128].copy_from_slice(&entry);
        disk[98 * 512..][..128].copy_from_slice(&entry);
        disk[99 * 512..].copy_from_slice(&header(98));
        let table = read(&disk).unwrap().unwrap();
        let partition = &table.partitions[0];
        assert_eq!((&*partition.name, &*partition.kind), ("x", "Apple APFS"));
        assert_eq!((partition.start, partition.len), (40 * 512, 20 * 512));
        let source: SharedSource = Arc::new(disk.clone());
        assert_eq!(partition.open(&source).unwrap().size(), 20 * 512);

        disk[600] ^= 1;
        assert_eq!(read(&disk).unwrap().unwrap(), table);
        disk[98 * 512] ^= 1;
        assert_eq!(read(&disk).unwrap_err().code(), ErrorCode::Corrupt);
    }
}
