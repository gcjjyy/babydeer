//! Images of discs that contain more than the user data of each sector.
//!
//! A sector of a CD has 2352 bytes. All of them are music on an audio track, a little
//! more than 1/75 of a second. On data tracks 2048 are left for the user (ECMA-130):
//!
//! | Sector | |
//! |---|---|
//! | 0, 12 bytes | `00`, ten times `FF`, `00` |
//! | 12, 3 bytes | position on the disc: minute, second and 1/75 of a second in BCD. The first sector of the data area is 00:02:00 |
//! | 15 u8 | mode, 1 or 2 |
//! | mode 1: 16, 2048 bytes | user data, followed by checksums |
//! | mode 2: 16, 8 bytes | subheader; the bit 0x20 of its third byte tells the form |
//! | form 1: 24, 2048 bytes | user data, followed by checksums |
//! | form 2: 24, 2324 bytes | user data without protection, for video and sound |
//!
//! Programs that copy discs store all of that, or without the first 16 bytes (2336), or
//! with 96 bytes of subchannels behind each sector (2448). Here such sectors become a
//! [`Source`] with nothing but the user data, so that file systems need not care.

use std::{io, sync::Arc};

use babydeer_core::{
    Error, Result,
    source::{SharedSource, Source, SourceExt},
};

use super::{HEAD, is_plain};
use crate::{fields::Fields, iso::SECTOR};

/// What every sector with its complete content begins with.
pub(super) const SYNC: [u8; 12] = [
    0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0,
];

/// Sectors in front of the first one on the disc, which has the time 00:02:00.
pub(super) const LEAD: u64 = 150;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Audio,
    /// 2048 bytes in each sector.
    Data,
    /// A CDSpace record with a tag in front of each sector.
    Lcd,
    /// Sectors have either form.
    Mode2,
}

/// Consecutive sectors in a file.
#[derive(Clone)]
pub(crate) struct Run {
    /// Number of the track, 0 if nobody knows.
    pub track: u8,
    pub session: u16,
    /// Number of the first sector on the disc.
    pub first: u64,
    pub count: u64,
    pub file: SharedSource,
    /// Where they begin in the file.
    pub at: u64,
    pub sector_len: u64,
    /// Where the user data begins in each sector.
    pub data_at: u64,
    pub mode: Mode,
    /// The two bytes of every sample of the sound have the other order.
    pub is_swapped: bool,
}

impl Run {
    /// The sectors tell themselves what they are. Trust them more than a description,
    /// which is often made for another image.
    pub fn check(&mut self) -> Result<()> {
        // No disc has more sectors, and the numbers of bytes stay far from overflowing.
        const MOST: u64 = u32::MAX as u64;
        (self.first, self.count) = (self.first.min(MOST), self.count.min(MOST));
        if matches!(self.mode, Mode::Audio | Mode::Lcd) {
            return Ok(());
        }
        let head = self.file.read_up_to_at(self.at, HEAD)?;
        // The image may have been converted without its description.
        let is_raw = head.starts_with(&SYNC);
        let is_next_raw = head.part(2352, SYNC.len()) == SYNC;
        let other_len = match self.sector_len {
            ..2352 if is_raw && is_next_raw => Some(2352),
            2352.. if !is_raw && is_plain(&head) => Some(SECTOR),
            _ => None,
        };
        if let Some(len) = other_len {
            self.sector_len = len;
            (self.data_at, self.mode) = (0, Mode::Data);
            self.count = self.file.size().saturating_sub(self.at) / len;
        }
        if !is_raw || self.sector_len < 2352 {
            return Ok(());
        }
        (self.data_at, self.mode) = kind(&head);
        if let Some(first) = position(&head[12..]).and_then(|n| n.checked_sub(LEAD)) {
            self.first = first;
        }
        Ok(())
    }

    /// The sound of the track, 2352 bytes of each sector.
    pub fn sound(&self) -> SharedSource {
        let run = Run {
            first: 0,
            ..self.clone()
        };
        let view: SharedSource = Arc::new(View {
            runs: Arc::new([run]),
            part: Part::Audio,
        });
        match self.is_swapped {
            true => Arc::new(Swapped(view)),
            false => view,
        }
    }
}

/// Place of the user data and mode of a sector that begins like this.
fn kind(sector: &[u8]) -> (u64, Mode) {
    match sector.byte(15) {
        1 => (16, Mode::Data),
        _ => (24, Mode::Mode2),
    }
}

/// The same bytes, but those of each pair have changed their places.
struct Swapped(SharedSource);

impl Source for Swapped {
    fn size(&self) -> u64 {
        self.0.size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        const MOST_AT_ONCE: usize = 64 << 10;
        let start = offset & !1;
        let skip = (offset - start) as usize;
        let wanted = buf.len().min(MOST_AT_ONCE);
        let mut pairs = self
            .0
            .read_up_to_at(start, (skip + wanted).next_multiple_of(2))?;
        pairs
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .for_each(|pair| pair.reverse());
        let pairs = pairs.get(skip..).unwrap_or_default();
        let len = pairs.len().min(wanted);
        buf[..len].copy_from_slice(&pairs[..len]);
        Ok(len)
    }
}

impl std::fmt::Debug for Run {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} sectors {:?} from {} at {}, {} bytes each",
            self.count, self.mode, self.first, self.at, self.sector_len
        )
    }
}

/// What to take out of each sector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    Data,
    /// The larger user data of form 2.
    Form2,
    /// Everything from the subheader on, for files in which both forms take turns.
    Whole,
    Audio,
}

impl Part {
    pub fn len(self) -> u64 {
        match self {
            Part::Data => SECTOR,
            Part::Form2 => 2324,
            Part::Whole => 2336,
            Part::Audio => 2352,
        }
    }

    /// Where it begins in a sector.
    fn start(self, run: &Run) -> u64 {
        match self {
            Part::Whole => run.data_at.saturating_sub(8),
            _ => run.data_at,
        }
    }
}

/// One part of the sectors of a disc, by the numbers they have on the disc.
#[derive(Clone)]
pub(super) struct View {
    pub runs: Arc<[Run]>,
    pub part: Part,
}

impl View {
    fn run(&self, sector: u64) -> Option<&Run> {
        let index = self.runs.partition_point(|run| run.first <= sector);
        let run = self.runs.get(index.checked_sub(1)?)?;
        (sector - run.first < run.count).then_some(run)
    }
}

impl Source for View {
    fn size(&self) -> u64 {
        let end = self.runs.last().map(|run| run.first + run.count);
        end.unwrap_or(0) * self.part.len()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        const MOST_AT_ONCE: u64 = 64;
        let part_len = self.part.len();
        if offset >= self.size() || buf.is_empty() {
            return Ok(0);
        }
        let (sector, within) = (offset / part_len, offset % part_len);
        let run = self
            .run(sector)
            .ok_or_else(|| Error::truncated("a sector is not in the image"))?;
        let start = run.at + (sector - run.first) * run.sector_len + self.part.start(run);
        let left = (run.first + run.count - sector) * part_len - within;
        let wanted = buf.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        if run.sector_len == part_len {
            return run.file.read_at(start + within, &mut buf[..wanted]);
        }

        let count = (within + wanted as u64)
            .div_ceil(part_len)
            .min(MOST_AT_ONCE);
        // Not beyond the last part, because that can be the end of the file.
        let raw_len = (count - 1) * run.sector_len + part_len;
        // Include the first LCD tag as well as those between sectors.
        let tag = u64::from(run.mode == Mode::Lcd);
        let raw = run
            .file
            .read_up_to_at(start.saturating_sub(tag), (raw_len + tag) as usize)?;
        let mut done = 0;
        let mut within = within as usize;
        for sector in raw.chunks(run.sector_len as usize) {
            let sector = if run.mode == Mode::Lcd {
                sector.strip_prefix(super::lcd::MARKER).ok_or_else(|| {
                    Error::unsupported_method("unsupported CDSpace LCD sector encoding")
                })?
            } else {
                sector
            };
            let data = sector.part(within, part_len as usize - within);
            let n = data.len().min(wanted - done);
            buf[done..done + n].copy_from_slice(&data[..n]);
            done += n;
            within = 0;
        }
        match done {
            0 => Err(Error::truncated("the image is cut off").into()),
            n => Ok(n),
        }
    }
}

/// The tracks of an image of which nothing is known.
pub(super) fn tracks(file: &SharedSource, reach: usize) -> Result<Vec<Run>> {
    const MOST: usize = 99;
    let Some(run) = find(file, reach)? else {
        return Ok(Vec::new());
    };
    let mut runs = vec![run];
    while let Some(last) = runs.last_mut()
        && let Some(next) = divide(last)?
    {
        let is_music = next.mode == Mode::Audio;
        runs.push(next);
        if is_music || runs.len() == MOST {
            break;
        }
    }
    Ok(runs)
}

/// Every sector tells its number. If those at the end do not continue the first ones,
/// something else begins in between: another session, as the gap in front of it is
/// usually not copied, or music.
fn divide(run: &mut Run) -> Result<Option<Run>> {
    if run.sector_len < 2352 {
        return Ok(None);
    }
    // The number of a sector, or `None` if it does not have a header.
    let number = |index: u64| -> Result<Option<u64>> {
        let head = run
            .file
            .read_up_to_at(run.at + index * run.sector_len, 16)?;
        let position = head.strip_prefix(&SYNC).and_then(position);
        Ok(position.and_then(|position| position.checked_sub(LEAD)))
    };
    let continues = |index: u64| -> Result<bool> { Ok(number(index)? == Some(run.first + index)) };
    if run.count < 2 || !continues(0)? || continues(run.count - 1)? {
        return Ok(None);
    }
    let (mut same, mut other) = (0, run.count - 1);
    while other - same > 1 {
        let middle = same.midpoint(other);
        if continues(middle)? {
            same = middle;
        } else {
            other = middle;
        }
    }
    let mut next = Run {
        at: run.at + other * run.sector_len,
        count: run.count - other,
        ..run.clone()
    };
    match number(other)? {
        Some(first) if first > run.first + other => {
            next.first = first;
            next.session += 1;
        }
        // Some sectors of an old disc may be damaged.
        None if number(other + 1)?.is_none() && number(run.count - 1)?.is_none() => {
            next.track = 2;
            next.first = run.first + other;
            (next.data_at, next.mode) = (0, Mode::Audio);
        }
        _ => return Ok(None),
    }
    run.count = other;
    Ok(Some(next))
}

/// Look for complete sectors.
///
/// `reach` tells how far from the beginning they may start. Something else can come
/// before them, for example the header of a program that is not known here.
fn find(file: &SharedSource, reach: usize) -> Result<Option<Run>> {
    let head = file.read_up_to_at(0, reach.max(SYNC.len()))?;
    let Some(start) = head.windows(SYNC.len()).position(|w| w == SYNC) else {
        return find_without_header(file);
    };
    let start = start as u64;
    let is_sector = |at: u64| -> Result<bool> { Ok(file.read_up_to_at(at, 12)? == SYNC) };
    let mut sector_len = None;
    for len in [2352, 2448, 2368] {
        if is_sector(start + len)? && is_sector(start + 2 * len)? {
            sector_len = Some(len);
            break;
        }
    }
    let Some(sector_len) = sector_len else {
        return find_without_header(file);
    };
    let header = file.read_up_to_at(start, 16)?;
    let (data_at, mode) = kind(&header);
    let count = (file.size() - start) / sector_len;
    let (first, at) = match position(&header[12..]) {
        Some(position) if position >= LEAD => (position - LEAD, start),
        // The gap in front of the first track was copied as well.
        Some(position) => (0, start + (LEAD - position) * sector_len),
        None => (0, start),
    };
    let skipped = (at - start) / sector_len;
    Ok(Some(Run {
        track: 0,
        session: 1,
        is_swapped: false,
        first,
        count: count.saturating_sub(skipped),
        file: Arc::clone(file),
        at,
        sector_len,
        data_at,
        mode,
    }))
}

/// The number of sectors a time in BCD stands for.
fn position(time: &[u8]) -> Option<u64> {
    let number = |digits: u8| {
        let (high, low) = (digits >> 4, digits & 15);
        (high < 10 && low < 10).then(|| u64::from(high * 10 + low))
    };
    let (minutes, seconds) = (number(time.byte(0))?, number(time.byte(1))?);
    let frames = number(time.byte(2))?;
    (seconds < 60 && frames < 75).then_some((minutes * 60 + seconds) * 75 + frames)
}

/// Sectors without the first 16 bytes are only found by the file system in them.
fn find_without_header(file: &SharedSource) -> Result<Option<Run>> {
    for (sector_len, data_at, mode) in [
        (2336, 8, Mode::Mode2),
        (2056, 8, Mode::Data),
        (2448, 0, Mode::Data),
    ] {
        for lead in [0, LEAD] {
            let at = (lead + 16) * sector_len + data_at + 1;
            if matches!(&file.read_up_to_at(at, 5)?[..], b"CD001" | b"BEA01") {
                let at = lead * sector_len;
                return Ok(Some(Run {
                    track: 0,
                    session: 1,
                    is_swapped: false,
                    first: 0,
                    count: (file.size() - at) / sector_len,
                    file: Arc::clone(file),
                    at,
                    sector_len,
                    data_at,
                    mode,
                }));
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_and_music_are_divided() {
        let mut image = raw(0, 40, 2352);
        image.extend(raw(100, 25, 2352));
        image.extend(vec![7; 10 * 2352]);
        let file: SharedSource = Arc::new(image);
        let runs = tracks(&file, 1000).unwrap();
        let found: Vec<_> = runs
            .iter()
            .map(|run| (run.first, run.count, run.session, run.mode))
            .collect();
        let expected = [
            (0, 40, 1, Mode::Data),
            (100, 25, 2, Mode::Data),
            (125, 10, 2, Mode::Audio),
        ];
        assert_eq!(found, expected);
    }

    /// Sectors as a program that copies discs would store them, with the number of the
    /// sector in all of its user data.
    fn raw(first: u64, count: u64, sector_len: usize) -> Vec<u8> {
        let bcd = |n: u64| (n / 10 * 16 + n % 10) as u8;
        let mut image = Vec::new();
        for sector in first..first + count {
            let position = sector + LEAD;
            image.extend(SYNC);
            image.extend([
                bcd(position / 75 / 60),
                bcd(position / 75 % 60),
                bcd(position % 75),
                1,
            ]);
            image.extend([sector as u8; 2048]);
            image.resize(image.len().next_multiple_of(sector_len), 0xee);
        }
        image
    }

    #[test]
    fn user_data_is_found_and_read_at_any_place() {
        for sector_len in [2352, 2448] {
            let file: SharedSource = Arc::new(raw(20, 100, sector_len));
            let run = find(&file, 1000).unwrap().unwrap();
            assert_eq!((run.first, run.count, run.mode), (20, 100, Mode::Data));
            let view: SharedSource = Arc::new(View {
                runs: Arc::new([run]),
                part: Part::Data,
            });
            assert_eq!(view.size(), 120 * 2048);
            let expected: Vec<u8> = (20..120u8).flat_map(|n| [n; 2048]).collect();
            let start = 20 * 2048;
            for (at, len) in [(0, 100 * 2048), (2047, 2), (5000, 150_000), (204_799, 1)] {
                let found = view.read_vec_at(start + at as u64, len).unwrap();
                assert!(found == expected[at..at + len], "{len} bytes at {at}");
            }
            assert!(view.read_vec_at(start - 1, 2).is_err());
        }
    }
}
