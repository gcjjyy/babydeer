//! CDSpace 5.0 images. The header holds both an MMC full table of contents
//! (see CDROM_TOC_FULL_TOC_DATA in ntddcdrm.h) and little-endian track
//! records. The latter count bytes without the per-sector storage tags.
//! See docs/formats/lcd.md for observations and the limits of the test data.

use std::{
    io::{self, Write},
    sync::Arc,
};

use babydeer_core::{
    Error, Result,
    source::{SharedSource, Source, SourceExt},
};

use super::{Mode, Run, SECTOR, sectors};
use crate::fields::Fields;

pub(super) const MAGIC: &[u8] = b"Shin, Joon-il. SPACE INTERNATIONAL/SOUTH KOREA\x1a\xff";

const HEADER: usize = 4096;
const TRACKS: usize = 0x934;

fn invalid() -> Error {
    Error::corrupt("inconsistent CDSpace LCD track information")
}

/// MMC reports binary minutes, seconds and frames, including the lead-in.
fn position(entry: &[u8]) -> Result<u64> {
    let [m, s, f] = entry.array(8).map(u64::from);
    if s >= 60 || f >= 75 {
        return Err(invalid());
    }
    ((m * 60 + s) * 75 + f)
        .checked_sub(sectors::LEAD)
        .ok_or_else(invalid)
}

/// Each session describes its first and last track (A0 and A1), the first
/// sector after its last track (A2), and the beginning of each track.
fn entry(toc: &[u8], session: u8, point: u8) -> Result<&[u8]> {
    let mut entries = toc
        .as_chunks::<11>()
        .0
        .iter()
        .filter(|row| row.byte(0) == session && row.byte(1) >> 4 == 1 && row.byte(3) == point);
    let found = entries.next().ok_or_else(invalid)?;
    if entries.next().is_some() {
        return Err(invalid());
    }
    Ok(found)
}

pub(super) fn tracks(file: &SharedSource, head: &[u8]) -> Result<Vec<Run>> {
    if head.len() < HEADER {
        return Err(Error::truncated("incomplete CDSpace LCD header"));
    }
    if head.u16_le(0x30) != 0x0210 {
        return Err(Error::unsupported_format("unknown CDSpace LCD version"));
    }
    let len = usize::from(head.u16_be(0x98))
        .checked_sub(2)
        .ok_or_else(invalid)?;
    let sessions = head.byte(0x9b);
    if head.byte(0x9a) != 1
        || !(1..=99).contains(&sessions)
        || len > TRACKS - 0x9c
        || !len.is_multiple_of(11)
    {
        return Err(invalid());
    }
    let toc = head.part(0x9c, len);
    let mut runs = Vec::new();
    let mut end = 0;
    let mut bytes = HEADER as u64;
    let mut tags = 0;
    for session in 1..=sessions {
        let first = entry(toc, session, 0xa0)?.byte(8);
        let last = entry(toc, session, 0xa1)?.byte(8);
        let lead_out = position(entry(toc, session, 0xa2)?)?;
        if usize::from(first) != runs.len() + 1 || last < first || last > 99 {
            return Err(invalid());
        }
        for number in first..=last {
            let row = entry(toc, session, number)?;
            let start = position(row)?;
            let record = head.part(TRACKS + runs.len() * 16, 32);
            let count = u64::from(record.u32_le(8));
            let size = u64::from(record.u32_le(12));
            if count == 0
                || start < end
                || (number != first && start != end)
                || u64::from(record.u32_le(0)) != bytes
                || u64::from(record.u32_le(4)) != start
            {
                return Err(invalid());
            }
            let audio = row.byte(1) & 4 == 0;
            let (data_at, mode) = match (audio, size) {
                (false, SECTOR) => (0, Mode::Data),
                (true, 2352) => (0, Mode::Audio),
                (false, 2352) => (16, Mode::Data),
                _ => {
                    return Err(Error::unsupported_format(
                        "unknown CDSpace LCD sector layout",
                    ));
                }
            };
            // At most 99 tracks with u32 counts and at most 2352 bytes per sector.
            end = start + count;
            let at = bytes + tags;
            bytes += count * size;
            tags += count;
            if number == last && end != lead_out {
                return Err(invalid());
            }
            if number == last
                && session == sessions
                && (u64::from(record.u32_le(16)) != bytes
                    || u64::from(record.u32_le(20)) != end
                    || record.u32_le(24) != 0
                    || u64::from(record.u32_le(28)) != size)
            {
                return Err(invalid());
            }
            let data: SharedSource = Arc::new(Records {
                raw: file.slice(at, count * (size + 1))?,
                sector: size,
                len: count * size,
            });
            // In particular, never expose an unknown encoding as audio.
            let prefix = data.read_vec_at(0, sectors::SYNC.len())?;
            if !audio && size != SECTOR && prefix != sectors::SYNC {
                return Err(invalid());
            }
            data.read_vec_at(data.size() - 1, 1)?;
            runs.push(Run {
                track: number,
                session: u16::from(session),
                first: start,
                count,
                file: data,
                at: 0,
                sector_len: size,
                data_at,
                mode,
                is_swapped: false,
            });
        }
    }
    Ok(runs)
}

/// A track without its storage tags, for both file systems and CD audio.
struct Records {
    raw: SharedSource,
    sector: u64,
    len: u64,
}

impl Source for Records {
    fn size(&self) -> u64 {
        self.len
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        if offset >= self.len || buf.is_empty() {
            return Ok(0);
        }
        let within = offset % self.sector;
        let len = (self.len - offset)
            .min(buf.len() as u64)
            .min(64 * self.sector - within);
        let count = (within + len).div_ceil(self.sector);
        let stride = self.sector + 1;
        let raw = self
            .raw
            .read_vec_at((offset / self.sector) * stride, (count * stride) as usize)?;
        let mut rest = &mut buf[..len as usize];
        let mut skip = within as usize;
        for record in raw.chunks_exact(stride as usize) {
            let sector = record.strip_prefix(b"S").ok_or_else(|| {
                Error::unsupported_method("unsupported CDSpace LCD sector encoding")
            })?;
            let part = sector.part(skip, rest.len());
            rest.write_all(part)?;
            skip = 0;
        }
        Ok(len as usize)
    }
}
