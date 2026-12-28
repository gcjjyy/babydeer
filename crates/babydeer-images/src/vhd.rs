//! Fixed and dynamic Virtual Hard Disks (VHD).
//!
//! [Microsoft's specification](https://www.microsoft.com/en-us/download/details.aspx?id=23850),
//! sections "Hard Disk Footer Format" and "Dynamic Disk Header Format". All numbers
//! are big endian, the addresses in the allocation table count sectors of 512 bytes.
//! A differencing disk is never followed to a parent named in untrusted data.

use std::{collections::BTreeSet, sync::Arc};

use babydeer_core::{
    ArchiveInfo, Ctx, Error, Result,
    format::{Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe},
    mapped::{Extents, Piece},
    reader::ArchiveReader,
    source::{SharedSource, SourceExt},
};

use crate::{disk, fields::Fields, volume::Volume};

pub(crate) struct Vhd;

static VHD: FormatInfo = FormatInfo {
    id: "vhd",
    name: "Virtual Hard Disk",
    extensions: &["vhd"],
    mime_types: &["application/x-vhd"],
    write: None,
};

const MAGIC: &[u8] = b"conectix";
const SECTOR: u64 = 512;
const VERSION: u32 = 0x10000;

impl FormatHandler for Vhd {
    fn formats(&self) -> &'static [FormatInfo] {
        std::slice::from_ref(&VHD)
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        if probe.starts_with(MAGIC) && probe.head.u32_be(12) == VERSION {
            return Some((&VHD, Confidence::CERTAIN));
        }
        // Fixed images have no signature at the beginning. Older writers used
        // a footer one byte shorter than a sector.
        let at = footer_at(probe.source.size())?;
        let prefix = probe.source.read_up_to_at(at, 16).ok()?;
        (prefix.starts_with(MAGIC) && prefix.u32_be(12) == VERSION)
            .then_some((&VHD, Confidence::CERTAIN))
    }

    fn open(
        &self,
        _: &'static FormatInfo,
        input: Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        let file = &input.source;
        let at = footer_at(file.size()).ok_or_else(|| Error::truncated("missing VHD footer"))?;
        let trailer = file.read_up_to_at(at, SECTOR as usize)?;
        let (footer, end, damaged) = match check_footer(&trailer) {
            Ok(()) => (trailer, at, false),
            Err(e) if options.lenient => {
                let copy = file.read_vec_at(0, SECTOR as usize)?;
                if check_footer(&copy).is_err() || copy.u32_be(60) != 3 {
                    return Err(e);
                }
                // A missing final footer may leave the last sector of data at EOF.
                let end = if trailer.starts_with(MAGIC) {
                    at
                } else {
                    file.size()
                };
                (copy, end, true)
            }
            Err(e) => return Err(e),
        };
        let size = footer.u64_be(48);
        if size == 0 || size > (2 << 40) || !size.is_multiple_of(SECTOR) {
            return Err(Error::corrupt("invalid VHD disk size"));
        }
        let (image, kind) = match footer.u32_be(60) {
            2 if size <= end => (file.slice(0, size)?, "Fixed"),
            2 => return Err(Error::truncated("the fixed VHD is incomplete")),
            3 => (dynamic(file, footer.u64_be(16), end, size, ctx)?, "Dynamic"),
            4 => {
                return Err(Error::unsupported_format(
                    "a differencing VHD needs its parent disk",
                ));
            }
            _ => return Err(Error::unsupported_format("unknown VHD disk type")),
        };
        let files = disk::read_virtual(&image, options.lenient, ctx)?;
        let info = ArchiveInfo {
            format: VHD.id.into(),
            variant: Some(format!("{kind}, {}", files.variant)),
            comment: files.label,
            damaged: damaged || files.damaged,
            ..ArchiveInfo::default()
        };
        let volume = Volume::new(info, files.nodes, options, ctx)?;
        Ok(volume.into_reader(image))
    }
}

fn footer_at(size: u64) -> Option<u64> {
    match size % SECTOR {
        0 => size.checked_sub(SECTOR),
        511 => size.checked_sub(SECTOR - 1),
        _ => None,
    }
}

fn check_footer(footer: &[u8]) -> Result<()> {
    if !footer.starts_with(MAGIC) || footer.u32_be(12) != VERSION {
        return Err(Error::corrupt("invalid VHD footer"));
    }
    check_sum(footer, 64)
}

/// Ones' complement of the sum of the bytes, omitting the checksum itself.
fn check_sum(bytes: &[u8], field: usize) -> Result<()> {
    let mut sum = 0u32;
    for (i, byte) in bytes.iter().enumerate() {
        if !(field..field + 4).contains(&i) {
            sum += u32::from(*byte);
        }
    }
    if !sum != bytes.u32_be(field) {
        return Err(Error::checksum(
            "the VHD header or footer checksum is wrong",
        ));
    }
    Ok(())
}

fn dynamic(file: &SharedSource, at: u64, end: u64, size: u64, ctx: &Ctx) -> Result<SharedSource> {
    let bad_table = || Error::corrupt("invalid VHD block allocation table");
    let header = file.read_vec_at(at, 1024)?;
    if !header.starts_with(b"cxsparse") || header.u32_be(24) != VERSION {
        return Err(Error::corrupt("invalid dynamic VHD header"));
    }
    check_sum(&header, 36)?;
    let table = header.u64_be(16);
    let count = u64::from(header.u32_be(28));
    let block = u64::from(header.u32_be(32));
    // The largest ordinary VHD has about a million 2 MiB blocks. Allow
    // smaller blocks but keep a bound on the work even for a sparse input.
    if at < SECTOR
        || !at.is_multiple_of(SECTOR)
        || table < at + 1024
        || !table.is_multiple_of(SECTOR)
        || block < SECTOR
        || !block.is_power_of_two()
        || count > (1 << 22)
        || count < size.div_ceil(block)
    {
        return Err(bad_table());
    }
    let first = table
        .checked_add((4 * count).next_multiple_of(SECTOR))
        .filter(|n| *n <= end)
        .ok_or_else(bad_table)?;
    // Dynamic disks have no parent. Their bitmap occupies whole sectors
    // but only differencing disks use it to choose a source for each sector.
    let bitmap = (block / SECTOR).div_ceil(8).next_multiple_of(SECTOR);
    let mut pieces = Vec::new();
    let mut used = BTreeSet::new();
    let mut cursor = 0;
    let needed = size.div_ceil(block);
    const BATCH: u64 = 4096;
    for start in (0..needed).step_by(BATCH as usize) {
        ctx.check_cancelled()?;
        let amount = (needed - start).min(BATCH) as usize;
        let page = file.read_vec_at(table + start * 4, amount * 4)?;
        for (index, bytes) in (start..).zip(page.as_chunks().0) {
            let sector = u32::from_be_bytes(*bytes);
            if sector == u32::MAX {
                continue;
            }
            let physical = u64::from(sector) * SECTOR;
            let after = physical + bitmap + block;
            if physical < first
                || after > end
                || used
                    .range(physical.saturating_sub(bitmap + block - 1)..after)
                    .next()
                    .is_some()
            {
                return Err(bad_table());
            }
            ctx.limits()
                .check_decoder_memory((used.len() as u64 + 1) * 192)?;
            used.insert(physical);
            let offset = index * block;
            let len = block.min(size - offset);
            if offset > cursor {
                pieces.push(Piece::Zeros {
                    len: offset - cursor,
                });
            }
            pieces.push(Piece::Data {
                at: physical + bitmap,
                len,
            });
            cursor = offset + len;
        }
    }
    pieces.push(Piece::Zeros { len: size - cursor });
    Ok(Arc::new(Extents::new(Arc::clone(file), pieces)?))
}
