//! Inline recovery in RAR 2 through 5. Only a salvage pass uses this.
//!
//! The [format notes](https://vadmium.github.io/rar#recovery-records) describe
//! the sector checks and interleaved XOR parity. The [RAR author](https://stackoverflow.com/questions/8126645/)
//! confirmed what the service checksum covers. Verified with RAR 2.50 and 3.00
//! archives and a three-volume archive from ReScene.
//!
//! In RAR 2 through 4 the data ends immediately before the recovery header. Checksums are the low
//! 16 bits of the unfinalized CRC-32 of each zero-padded 512-byte sector.
//! One sector per parity group can be restored. The resulting source shares
//! all untouched ranges with the input. The regular checks on headers,
//! volumes and decoded files still apply.

use std::{collections::BTreeMap, sync::Arc};

use babydeer_core::{
    Ctx, Result,
    source::{ConcatSource, SharedSource, SourceExt},
};

use crate::{fields::Fields, packed::Verifier};

const SECTOR: usize = 512;
const WIDTH: u64 = SECTOR as u64;
const PAGE: usize = 128 << 10;
const PER_PAGE: usize = PAGE / SECTOR;

/// Allow for the sector, indexing, slices and the temporary copy during
/// assembly. This budget is shared by all volumes of an archive.
const PER_REPAIR: u64 = 2048;

pub(crate) fn budget(ctx: &Ctx) -> u64 {
    let memory = ctx.limits().max_decoder_memory.unwrap_or(u64::MAX);
    memory.min(64 << 20).saturating_sub(2 * PAGE as u64)
}

struct Record {
    protected: u64,
    checks: u64,
    groups: u64,
    body: u64,
    checksum: Option<u32>,
}

impl Record {
    /// Find a valid recovery header even when a damaged file header has
    /// prevented the normal directory scan from reaching it.
    fn locate(source: &SharedSource, ctx: &Ctx) -> Result<Option<Self>> {
        let mut end = source.size();
        const OVERLAP: u64 = 53;
        while end > OVERLAP {
            ctx.check_cancelled()?;
            let start = end.saturating_sub(PAGE as u64);
            let page = source.read_vec_at(start, (end - start) as usize)?;
            for (index, word) in page.windows(8).enumerate().rev() {
                let (before, length) = match word {
                    b"Protect!" => (18, 26),
                    b"Protect+" => (34, 54),
                    _ => continue,
                };
                let Some(offset) = index.checked_sub(before) else {
                    continue;
                };
                let Some(header) = page.get(offset..offset + length) else {
                    continue;
                };
                let at = start + offset as u64;
                if let Some(record) = Self::parse(header, at, source.size()) {
                    return Ok(Some(record));
                }
            }
            if start == 0 {
                break;
            }
            end = start + OVERLAP;
        }
        Ok(None)
    }

    fn parse(header: &[u8], at: u64, size: u64) -> Option<Self> {
        let mut f = Fields::new(header);
        if at < 20 || f.u16().ok()? != crc32fast::hash(f.rest()) as u16 {
            return None;
        }
        let kind = f.u8().ok()?;
        let flags = f.u16().ok()?;
        let length = f.u16().ok()?;
        if flags & 0x8000 == 0 || usize::from(length) != header.len() {
            return None;
        }
        let body = u64::from(f.u32().ok()?);
        let (groups, count, checksum) = match (kind, length) {
            (0x78, 26) => {
                if f.u8().ok()? != 20 {
                    return None;
                }
                (u64::from(f.u16().ok()?), u64::from(f.u32().ok()?), None)
            }
            (0x7a, 54) => {
                if u64::from(f.u32().ok()?) != body {
                    return None;
                }
                f.u8().ok()?;
                let crc = f.u32().ok()?;
                f.take(5).ok()?;
                if f.u8().ok()? != 0x30 || f.u16().ok()? != 2 {
                    return None;
                }
                f.u32().ok()?;
                if f.take(10).ok()? != b"RRProtect+" {
                    return None;
                }
                (u64::from(f.u32().ok()?), f.u64().ok()?, Some(crc))
            }
            _ => return None,
        };
        let checks = at.checked_add(u64::from(length))?;
        let trailing = size.checked_sub(checks.checked_add(body)?)?;
        if count != at.div_ceil(WIDTH)
            || !(1..=524288).contains(&groups)
            || body != count * 2 + groups * WIDTH
            || trailing > u64::from(u16::MAX)
        {
            return None;
        }
        Some(Self {
            protected: at,
            checks,
            groups,
            body,
            checksum,
        })
    }

    fn valid_body(&self, source: &SharedSource, ctx: &Ctx) -> Result<bool> {
        let Some(crc) = self.checksum else {
            return Ok(true);
        };
        // The RR service starts CRC-32 with 0x0fffffff before inversion.
        let mut hash = crc32fast::Hasher::new_with_initial(0xf000_0000);
        let mut used = 0;
        while used < self.body {
            ctx.check_cancelled()?;
            let count = (self.body - used).min(PAGE as u64);
            hash.update(&source.read_vec_at(self.checks + used, count as usize)?);
            used += count;
        }
        Ok(hash.finalize() == crc)
    }

    /// Walk in disk order with fixed scratch space, including for sparse damage.
    fn sectors(
        &self,
        source: &SharedSource,
        ctx: &Ctx,
        mut visit: impl FnMut(u64, &[u8; SECTOR], u16) -> bool,
    ) -> Result<bool> {
        let mut page = vec![0u8; PAGE];
        let mut tags = [0u8; 2 * PER_PAGE];
        let mut pos = 0;
        while pos < self.protected {
            ctx.check_cancelled()?;
            let used = (self.protected - pos).min(PAGE as u64) as usize;
            let count = used.div_ceil(SECTOR);
            source.read_exact_at(pos, &mut page[..used])?;
            page[used..count * SECTOR].fill(0);
            let first = pos / WIDTH;
            source.read_exact_at(self.checks + first * 2, &mut tags[..count * 2])?;
            let entries = page
                .as_chunks::<SECTOR>()
                .0
                .iter()
                .zip(tags.as_chunks::<2>().0);
            for (i, (data, tag)) in entries.take(count).enumerate() {
                if !visit(first + i as u64, data, u16::from_le_bytes(*tag)) {
                    return Ok(false);
                }
            }
            pos += used as u64;
        }
        Ok(true)
    }
}

struct Missing {
    index: u64,
    expected: u16,
    bytes: Box<[u8; SECTOR]>,
}

fn tag(bytes: &[u8; SECTOR]) -> u16 {
    !crc32fast::hash(bytes) as u16
}

/// An absent or unusable record leaves the normal salvage path available.
pub(crate) fn repair(
    source: &SharedSource,
    ctx: &Ctx,
    remaining: &mut u64,
) -> Result<Option<SharedSource>> {
    if *remaining < PER_REPAIR || !crate::header4::may_recover(source) {
        return Ok(None);
    }
    let Some(record) = Record::locate(source, ctx)? else {
        return Ok(None);
    };
    if !record.valid_body(source, ctx)? {
        return Ok(None);
    }

    let mut bad = BTreeMap::<u64, Option<Missing>>::new();
    let enough = record.sectors(source, ctx, |index, bytes, expected| {
        if tag(bytes) != expected {
            let group = index % record.groups;
            if let Some(place) = bad.get_mut(&group) {
                // At least two failures in this group. Other groups remain usable.
                *place = None;
            } else if bad.len() as u64 >= *remaining / PER_REPAIR {
                return false;
            } else {
                bad.insert(
                    group,
                    Some(Missing {
                        index,
                        expected,
                        bytes: Box::new([0; SECTOR]),
                    }),
                );
            }
        }
        true
    })?;
    if !enough {
        return Ok(None);
    }
    bad.retain(|_, v| v.is_some());
    if bad.is_empty() {
        return Ok(None);
    }
    let parity = record.checks + 2 * record.protected.div_ceil(WIDTH);
    for (&group, missing) in &mut bad {
        ctx.check_cancelled()?;
        if let Some(missing) = missing {
            source.read_exact_at(parity + group * WIDTH, &mut *missing.bytes)?;
        }
    }
    record.sectors(source, ctx, |index, bytes, _| {
        if let Some(Some(missing)) = bad.get_mut(&(index % record.groups))
            && index != missing.index
        {
            for (value, &byte) in missing.bytes.iter_mut().zip(bytes) {
                *value ^= byte;
            }
        }
        true
    })?;

    let mut repaired: Vec<_> = bad
        .into_values()
        .flatten()
        .filter(|m| tag(&m.bytes) == m.expected)
        .collect();
    if repaired.is_empty() {
        return Ok(None);
    }
    repaired.sort_unstable_by_key(|m| m.index);
    *remaining -= repaired.len() as u64 * PER_REPAIR;
    let mut parts = Vec::new();
    let mut at = 0;
    for sector in repaired {
        let start = sector.index * WIDTH;
        if start > at {
            parts.push(source.slice(at, start - at)?);
        }
        let length = (record.protected - start).min(WIDTH);
        parts.push(Arc::new(sector.bytes[..length as usize].to_vec()));
        at = start + length;
    }
    parts.push(source.slice(at, source.size() - at)?);
    Ok(Some(Arc::new(ConcatSource::new(parts))))
}

/// RAR 5 stores a verbatim copy for the special case of one data sector
/// and one recovery sector. This layout was measured in the RAR 7.00
/// fixture `rar5-stored.rar`. Only a complete, stored member whose original
/// header supplies its own matching checksum may use the copy. No names,
/// headers or metadata are taken from the redundant data.
pub(crate) fn single_sector(
    scan: &mut crate::headers::Scan<'_>,
    source: &SharedSource,
    volume: usize,
    protected: u64,
    range: std::ops::Range<u64>,
) -> Result<()> {
    const HEADER: usize = 80;
    let length = range.end.saturating_sub(range.start);
    if length > PAGE as u64
        || length < HEADER as u64
        || scan.ctx.limits().check_decoder_memory(length * 2).is_err()
    {
        return Ok(());
    }
    let bytes = source.read_vec_at(range.start, length as usize)?;
    let mut f = Fields::new(&bytes);
    if f.take(4)? != b"{RB}" {
        return Ok(());
    }
    f.take(8)?;
    let sector = length - HEADER as u64;
    if u64::from(f.u32()?) != length
        || f.u32()? != HEADER as u32
        || f.take(2)? != [1, 1]
        || f.u64()? != 0
        || u64::from(f.u32()?) != sector
        || f.u64()? != protected
        || f.u64()? != sector
        || f.u64()? != length
        || f.u16()? != 1
        || f.u16()? != 1
        || f.u16()? != 0
        || protected.checked_next_multiple_of(2) != Some(sector)
    {
        return Ok(());
    }
    f.take(16)?;
    let mirror = f.rest();
    if !mirror.starts_with(b"Rar!\x1a\x07\x01\0") {
        return Ok(());
    }
    let original = source.read_vec_at(0, protected as usize)?;
    let base = range.start + HEADER as u64;
    for member in scan.out.in_volume(volume) {
        scan.ctx.check_cancelled()?;
        if member.codec.is_some()
            || !matches!(member.encryption, crate::archive::Encryption::None)
            || member.cut.is_some()
            || member.headless.is_some()
            || member.check.keyed
        {
            continue;
        }
        let intact = |bytes: &[u8]| {
            let mut verifier = Verifier::new(&member.check, None);
            verifier.update(bytes);
            verifier.is_decisive() && verifier.finish().is_ok()
        };
        let [part] = member.parts.as_mut_slice() else {
            continue;
        };
        if part.range.end > protected || member.size != Some(part.len()) {
            continue;
        }
        let indices = part.range.start as usize..part.range.end as usize;
        if original.get(indices.clone()).is_some_and(|d| !intact(d))
            && mirror.get(indices).is_some_and(intact)
        {
            part.range = base + part.range.start..base + part.range.end;
        }
    }
    Ok(())
}
