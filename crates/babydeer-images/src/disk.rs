//! What is on a disk, layer by layer.
//!
//! If there is one file system, its files are what the image contains. The files of
//! several ones are in a folder for each of them. Partitions with something that is not
//! known here are shown as files, so that nobody thinks they were empty.

use std::collections::HashSet;

use babydeer_core::{
    Ctx, EntryKind, Error, Result,
    format::Confidence,
    source::{SharedSource, SourceExt},
};

use crate::{
    apfs, fat,
    fields::Fields,
    hfs, optical,
    partitions::{self, Partition, Scheme},
    volume::{Content, Files, Name, Node},
};

/// Everything a [`probe`] of a file system wants to see.
const HEAD_LEN: usize = 64 << 10;

/// The partitions together may be so many times as long as the disk. Each of them takes
/// its time to read, and thousands could be at the same place.
const MAX_OVERLAP: u64 = 4;

/// Whether an image is a disk with partitions, or has a file system that has no format of
/// its own here.
pub(crate) fn probe(head: &[u8], image: &SharedSource) -> Option<Confidence> {
    if apfs::is_container(head) {
        return Some(Confidence::CERTAIN);
    }
    let volume = head.part(1024, 512);
    if hfs::is_header(volume) {
        return Some(match volume.starts_with(b"BD") {
            true => Confidence::STRONG,
            false => Confidence::CERTAIN,
        });
    }
    let has_other_format = optical::is_plain(head) || fat::is_volume(head);
    if has_other_format {
        return None;
    }
    let table = partitions::read(image).ok()??;
    Some(match table.scheme {
        Scheme::Gpt | Scheme::Apple => Confidence::STRONG,
        Scheme::Mbr => Confidence::WEAK,
    })
}

/// A part of the disk.
struct Volume {
    /// Position on the disk.
    start: u64,
    name: String,
    content: Found,
}

enum Found {
    Files(Files),
    /// Something else of this length, and what it could be.
    Unknown {
        len: u64,
        kind: Option<&'static str>,
    },
    Unreadable(Error),
}

/// The files on a disk, `None` if there is nothing that is known here.
pub(crate) fn read(disk: &SharedSource, lenient: bool, ctx: &Ctx) -> Result<Option<Files>> {
    read_disk(disk, lenient, false, ctx)
}

/// An outer container identifies the disk even if it is unformatted or its
/// file system is unknown. Offer the disk in that case, like an unknown partition.
pub(crate) fn read_virtual(disk: &SharedSource, lenient: bool, ctx: &Ctx) -> Result<Files> {
    let mut files = read_disk(disk, lenient, true, ctx)?
        .ok_or_else(|| Error::corrupt("the virtual disk has no volumes"))?;
    if files.variant.is_empty() {
        files.variant = "Raw".into();
    }
    Ok(files)
}

fn read_disk(
    disk: &SharedSource,
    lenient: bool,
    offer_raw: bool,
    ctx: &Ctx,
) -> Result<Option<Files>> {
    let volumes = volumes(disk, 0, String::new(), lenient, ctx)?;
    let is_known = |volume: &Volume| !matches!(volume.content, Found::Unknown { .. });
    if volumes.iter().any(is_known) {
        return join(volumes, ctx).map(Some);
    }
    let table = partitions::read(disk)?;
    let Some(table) = table else {
        if offer_raw {
            return join(volumes, ctx).map(Some);
        }
        return match volumes.first().map(|volume| &volume.content) {
            Some(Found::Unknown {
                kind: Some(kind), ..
            }) => {
                let error = format!("the disk has the file system {kind}, which is not supported");
                Err(Error::unsupported_format(error))
            }
            _ => Ok(None),
        };
    };
    let mut found = Vec::new();
    let (mut total, mut names) = (0u64, 0);
    for partition in table.partitions.iter().filter(|p| !p.is_service) {
        ctx.check_cancelled()?;
        let source = partition.open(disk)?;
        if source.size() == 0 {
            continue;
        }
        // Some disks have a partition that stands for all of them, but not many.
        total = total.saturating_add(source.size());
        if total > disk.size().saturating_mul(MAX_OVERLAP) {
            return Err(Error::corrupt("the partitions of the disk overlap"));
        }
        let name = partition_name(partition);
        for volume in self::volumes(&source, partition.start, name, lenient, ctx)? {
            if let Found::Files(files) = &volume.content {
                names += files.nodes.len();
                ctx.limits().check_entries(names as u64)?;
            }
            found.push(volume);
        }
    }
    if found.is_empty() {
        if offer_raw {
            return join(volumes, ctx).map(Some);
        }
        return Ok(None);
    }
    let mut files = join(found, ctx)?;
    let scheme = match table.scheme {
        Scheme::Gpt => "GPT",
        Scheme::Apple => "APM",
        Scheme::Mbr => "MBR",
    };
    files.variant = match files.variant.is_empty() {
        true => scheme.to_owned(),
        false => format!("{scheme}, {}", files.variant),
    };
    Ok(Some(files))
}

fn partition_name(partition: &Partition) -> String {
    match partition.name.trim() {
        "" => format!("{} {}", partition.number, partition.kind),
        // What `hdiutil` calls every partition.
        "disk image" => partition.kind.clone(),
        name => name.to_owned(),
    }
}

/// The volumes that begin at the beginning of `image`. Only a container of APFS can have
/// more than one.
fn volumes(
    image: &SharedSource,
    start: u64,
    name: String,
    lenient: bool,
    ctx: &Ctx,
) -> Result<Vec<Volume>> {
    let volume = |name: &str, content| Volume {
        start,
        name: name.to_owned(),
        content,
    };
    let result = |name: &str, files: Result<Files>| match files {
        Err(error) if error.is_fatal() => Err(error),
        Err(error) => Ok(volume(name, Found::Unreadable(error))),
        Ok(files) => {
            let name = files.label.clone().unwrap_or_else(|| name.to_owned());
            Ok(volume(&name, Found::Files(files)))
        }
    };
    match apfs::read(image, lenient, ctx) {
        Ok(None) => {}
        Ok(Some(volumes)) => {
            let volumes = volumes
                .into_iter()
                .map(|(name, files)| result(&name, files));
            return volumes.collect();
        }
        Err(error) => return Ok(vec![result(&name, Err(error))?]),
    }
    let head = image.read_up_to_at(0, HEAD_LEN)?;
    let mut files = hfs::read(image, lenient, ctx);
    if matches!(files, Ok(None)) && optical::is_plain(&head) {
        files = optical::read(image, lenient, ctx);
    }
    if matches!(files, Ok(None)) {
        files = fat::read(image, lenient, ctx);
    }
    let volume = match files.transpose() {
        Some(files) => result(&name, files)?,
        None => volume(
            &name,
            Found::Unknown {
                len: image.size(),
                kind: other_file_system(&head),
            },
        ),
    };
    Ok(vec![volume])
}

/// File systems that are recognised, but cannot be read.
fn other_file_system(head: &[u8]) -> Option<&'static str> {
    let has = |at, magic: &[u8]| head.part(at, magic.len()) == magic;
    Some(match () {
        () if has(3, b"NTFS    ") => "NTFS",
        () if has(3, b"-FVE-FS-") => "BitLocker",
        () if has(3, b"ReFS") => "ReFS",
        () if has(0, b"LUKS\xba\xbe") => "LUKS",
        () if has(0, b"XFSB") => "XFS",
        () if has(0, b"hsqs") => "SquashFS",
        () if has(1080, b"\x53\xef") => "ext2, ext3 or ext4",
        () if has(1024, b"\xe2\xe1\xf5\xe0") => "EROFS",
        () if has(1024, b"\x10\x20\xf5\xf2") => "F2FS",
        () => return None,
    })
}

/// Everything that is on one disk.
fn join(mut volumes: Vec<Volume>, ctx: &Ctx) -> Result<Files> {
    let is_empty =
        |volume: &Volume| matches!(&volume.content, Found::Files(files) if files.nodes.is_empty());
    // The system partitions that Macs add to larger disks are of no interest.
    if volumes.iter().any(|volume| !is_empty(volume)) {
        volumes.retain(|volume| !is_empty(volume));
    } else {
        volumes.truncate(1);
    }
    if let [volume] = &mut volumes[..] {
        let start = volume.start;
        match std::mem::replace(&mut volume.content, Found::Unknown { len: 0, kind: None }) {
            Found::Files(mut files) => {
                for node in &mut files.nodes {
                    shift(&mut node.content, start);
                }
                return Ok(files);
            }
            Found::Unreadable(error) => return Err(error),
            unknown => volume.content = unknown,
        }
    }
    let mut all = Files {
        nodes: Vec::new(),
        label: None,
        variant: String::new(),
        damaged: false,
    };
    let mut names = HashSet::new();
    let mut variants: Vec<String> = Vec::new();
    for (number, volume) in (0u64..).zip(volumes) {
        let name = volume.name.replace('/', ":");
        let extension = match volume.content {
            Found::Files(_) => "",
            _ => ".img",
        };
        let base = if name.is_empty() { "disk" } else { &name };
        let mut name = format!("{base}{extension}");
        let mut again = 2;
        while !names.insert(name.to_lowercase()) {
            name = format!("{base} {again}{extension}");
            again += 1;
        }
        let first = all.nodes.len();
        let mut top = Node::new(None, Name::Text(name), EntryKind::File);
        match volume.content {
            Found::Unknown { len, kind } => {
                top.size = Some(len);
                top.method = Some("Store");
                top.meta.comment = kind.map(str::to_owned);
                top.content = Content::Piece {
                    at: volume.start,
                    len,
                };
                all.nodes.push(top);
            }
            Found::Unreadable(error) => {
                top.content = Content::Unreadable(error);
                all.nodes.push(top);
            }
            Found::Files(files) => {
                top.meta.kind = EntryKind::Directory;
                all.nodes.push(top);
                all.damaged |= files.damaged;
                if !variants.contains(&files.variant) {
                    variants.push(files.variant);
                }
                for mut node in files.nodes {
                    node.parent = Some(node.parent.map_or(first, |parent| parent + first + 1));
                    node.identity = node.identity.map(|identity| number << 56 ^ identity);
                    shift(&mut node.content, volume.start);
                    all.nodes.push(node);
                }
            }
        }
        ctx.limits().check_entries(all.nodes.len() as u64)?;
    }
    all.variant = variants.join(", ");
    Ok(all)
}

/// Turn a place on a volume into one on the disk. Files in several pieces know their
/// volume.
fn shift(content: &mut Content, start: u64) {
    match content {
        Content::Piece { at, .. } | Content::Made { at, .. } => *at = at.saturating_add(start),
        Content::Nothing | Content::Pieces(_) | Content::Unreadable(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn what_cannot_be_read_is_named() {
        let mut disk = vec![0; 100_000];
        disk[3..11].copy_from_slice(b"NTFS    ");
        let disk: SharedSource = Arc::new(disk);
        let error = read(&disk, false, &Ctx::default()).map(|_| ()).unwrap_err();
        assert!(error.message().contains("NTFS"));
        let empty: SharedSource = Arc::new(vec![0; 100_000]);
        assert!(read(&empty, false, &Ctx::default()).unwrap().is_none());
    }
}
