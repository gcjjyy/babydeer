//! NRG, the images of Nero Burning ROM.
//!
//! The sectors come first, the description of the tracks last. Numbers are big-endian.
//! The file ends with `NERO` and u32, or in newer versions with `NER5` and u64: the
//! place of the first of several chunks. Each has a name of four letters and a u32 for
//! the length of its content; the last one is `END!`.
//!
//! | Chunk | |
//! |---|---|
//! | `ETNF`, `ETN2` | tracks that were written one at a time: place and length of the data (u32 or u64 each), 3 bytes, u8 mode, u32 first sector, and 4 or 8 bytes. The two seconds in front of every track but the first are not counted |
//! | `DAOI`, `DAOX` | a disc written at once: 22 bytes, then for every track 12 bytes, u16 length of a sector, u8 mode, 3 bytes, and the places of its gap, its beginning and its end (u32 or u64 each) |
//! | `CUES`, `CUEX` | the first sectors for `DAO`: u8, u8 track (BCD), u8 index (BCD), u8, i32 sector. The older one has minute, second and 1/75 second in the last three bytes instead |
//!
//! There is no description by the makers of the program. This one comes from comparing
//! images with the discs that were made of them.

use std::sync::Arc;

use babydeer_core::{
    Error, Result,
    source::{SharedSource, SourceExt},
};

use super::sectors::{LEAD, Mode, Run};
use crate::fields::Fields;

/// Where the chunks begin, if this is such an image.
pub(super) fn chunks_at(file: &SharedSource) -> Result<Option<u64>> {
    let size = file.size();
    let tail = file.read_up_to_at(size.saturating_sub(12), 12)?;
    let at = if tail.starts_with(b"NER5") {
        tail.u64_be(4)
    } else if tail.part(4, 4) == b"NERO" {
        tail.u32_be(8).into()
    } else {
        return Ok(None);
    };
    Ok(Some(at).filter(|&at| at < size))
}

/// Length of a sector, place of the user data in it, and mode.
fn mode(number: u8) -> Result<(u64, u64, Mode)> {
    Ok(match number {
        0 | 2 => (2048, 0, Mode::Data),
        3 => (2336, 8, Mode::Mode2),
        5 => (2352, 16, Mode::Data),
        6 => (2352, 24, Mode::Mode2),
        7 => (2352, 0, Mode::Audio),
        0x0f => (2448, 16, Mode::Data),
        0x10 => (2448, 0, Mode::Audio),
        0x11 => (2448, 24, Mode::Mode2),
        _ => return Err(Error::unsupported_method("a track of an unknown kind")),
    })
}

fn bcd(number: u8) -> u8 {
    (number >> 4).wrapping_mul(10).wrapping_add(number & 15)
}

/// The tracks of the image.
pub(super) fn read(file: &SharedSource, chunks: u64) -> Result<Vec<Run>> {
    const MOST: usize = 1 << 20;
    let damaged = || Error::corrupt("the description at the end of the image is damaged");
    let list = file.read_up_to_at(chunks, MOST)?;
    let mut rest = &list[..];
    let mut runs: Vec<Run> = Vec::new();
    // First sectors of the tracks of the next disc-at-once chunk.
    let mut starts: Vec<(u8, u64)> = Vec::new();
    let mut session = 0;
    loop {
        let (name, len) = (rest.array::<4>(0), rest.u32_be(4) as usize);
        if &name == b"END!" {
            break;
        }
        let content = rest.get(8..).and_then(|rest| rest.get(..len));
        let content = content.ok_or_else(damaged)?;
        rest = &rest[8 + len..];
        match &name {
            b"CUEX" | b"CUES" => {
                starts.clear();
                for entry in content
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .filter(|entry| entry[2] == 1)
                {
                    let sector = match &name {
                        b"CUEX" => i64::from(entry.u32_be(4).cast_signed()),
                        _ => {
                            let [_, minute, second, frame] = entry.array(4).map(i64::from);
                            (minute * 60 + second) * 75 + frame - LEAD as i64
                        }
                    };
                    starts.push((bcd(entry[1]), u64::try_from(sector).unwrap_or(0)));
                }
            }
            b"DAOX" | b"DAOI" => {
                session += 1;
                let is_wide = &name == b"DAOX";
                let number = |track: &[u8], index: usize| match is_wide {
                    true => track.u64_be(18 + 8 * index),
                    false => track.u32_be(18 + 4 * index).into(),
                };
                let first = content.byte(20);
                let tracks = content.get(22..).unwrap_or_default();
                let tracks = tracks.chunks_exact(if is_wide { 42 } else { 30 });
                for (index, track) in tracks.enumerate() {
                    let (sector_len, data_at, mode) = mode(track.byte(14))?;
                    let (start, end) = (number(track, 1), number(track, 2));
                    let count = end.checked_sub(start).ok_or_else(damaged)? / sector_len;
                    let track = first.saturating_add(index as u8);
                    let listed = starts.iter().find(|entry| entry.0 == track);
                    let follows = runs.last().map_or(0, |run| run.first + run.count);
                    runs.push(Run {
                        track,
                        session,
                        first: listed.map_or(follows, |entry| entry.1),
                        count,
                        file: Arc::clone(file),
                        at: start,
                        sector_len,
                        data_at,
                        mode,
                        is_swapped: false,
                    });
                }
            }
            b"ETN2" | b"ETNF" => {
                session += 1;
                let is_wide = &name == b"ETN2";
                for track in content.chunks_exact(if is_wide { 32 } else { 20 }) {
                    let (at, len, rest) = match is_wide {
                        true => (track.u64_be(0), track.u64_be(8), &track[16..]),
                        false => (
                            u64::from(track.u32_be(0)),
                            u64::from(track.u32_be(4)),
                            &track[8..],
                        ),
                    };
                    let (sector_len, data_at, mode) = mode(rest.byte(3))?;
                    let index = runs.len();
                    runs.push(Run {
                        track: u8::try_from(index + 1).unwrap_or(u8::MAX),
                        session,
                        first: u64::from(rest.u32_be(4)) + LEAD * index as u64,
                        count: len / sector_len,
                        file: Arc::clone(file),
                        at,
                        sector_len,
                        data_at,
                        mode,
                        is_swapped: false,
                    });
                }
            }
            _ => {}
        }
    }
    // The gap between two pieces of music belongs to the first one, see the CUE sheets.
    for index in 1..runs.len() {
        let next = runs[index].clone();
        let run = &mut runs[index - 1];
        let is_music = run.mode == Mode::Audio && next.mode == Mode::Audio;
        if is_music && run.sector_len == next.sector_len && next.at > run.at {
            run.count = run.count.max((next.at - run.at) / run.sector_len);
        }
    }
    // Behind the end there may be nothing to read, but the description is right.
    let is_inside = |run: &Run| run.at <= chunks;
    if runs.is_empty() || !runs.iter().all(is_inside) {
        return Err(damaged());
    }
    Ok(runs)
}
