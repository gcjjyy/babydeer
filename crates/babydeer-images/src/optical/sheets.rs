//! Files that describe the tracks of a disc whose sectors are in another file.
//!
//! * CUE sheets, by far the most common ones. They are lines of text: `FILE "x.bin"
//!   BINARY` is followed by the tracks in this file, `TRACK 01 MODE1/2352`, and these by
//!   their positions in the file, `INDEX 01 00:02:00` (minutes, seconds, 1/75 seconds).
//!   `INDEX 00` is the beginning of the gap in front of a track, `PREGAP` the length of
//!   a gap that is not in the file. Described in the manual of CDRWIN.
//! * CCD files of CloneCD, in the form of Windows settings. The sectors are in an IMG file
//!   with 2352 bytes each. Every track has a section with its `Point` (number, or 0xA2
//!   for the end of a session) and `PLBA` (first sector).
//! * MDS files of Alcohol 120%, little-endian, for an MDF file:
//!
//! | MDS | | Session, 24 bytes | | Track, 80 bytes | |
//! |---|---|---|---|---|---|
//! | 0 | `MEDIA DESCRIPTOR` | 0 i32 | first sector | 0 u8 | mode, the lowest three bits count: 1 audio, 2 mode 1, others mode 2 |
//! | 16 u8 | version | 4 i32 | sector behind it | 4 u8 | number, if less than 100 |
//! | 20 u16 | sessions | 10 u8 | number of tracks | 12 u32 | place of u32 gap and u32 length |
//! | 80 u32 | place of the first session | 20 u32 | place of the first track | 16 u16, 36 u32, 40 u64 | length of a sector, first sector, place in the MDF file |
//!
//! The names of the image in these files are often wrong, because somebody has renamed
//! it. Then a file with the name of the sheet is taken.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use babydeer_core::{
    Error, Result,
    charset::NameDecoder,
    format::{Input, OpenOptions},
    source::{FileSource, SharedSource, SourceExt, is_same_file},
};

use super::{
    lcd,
    sectors::{LEAD, Mode, Run},
    split,
};
use crate::fields::{Fields, utf16_be};

const LARGEST_SHEET: u64 = 1 << 20;
pub(super) const MDS_MAGIC: &[u8] = b"MEDIA DESCRIPTOR";

/// The tracks of a disc and the files they are in.
#[derive(Debug, Default)]
pub(super) struct Layout {
    pub runs: Vec<Run>,
    /// Some of the tracks are not in the image.
    pub damaged: bool,
    pub files: Vec<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Cue,
    Ccd,
    Mds,
}

impl Kind {
    const ALL: [(Kind, &'static str); 3] =
        [(Kind::Cue, "cue"), (Kind::Ccd, "ccd"), (Kind::Mds, "mds")];

    /// What a file is that is not an image itself.
    pub fn of(head: &[u8], name: &str) -> Option<Self> {
        if head.starts_with(MDS_MAGIC) {
            return Some(Kind::Mds);
        }
        if head.is_empty() || head.contains(&0) {
            return None;
        }
        let named = |extension: &str| {
            let (_, found) = name.rsplit_once('.').unwrap_or_default();
            found.eq_ignore_ascii_case(extension)
        };
        let begins = |text: &[u8], word: &[u8]| {
            let start = text.trim_ascii_start().get(..word.len());
            start.is_some_and(|start| start.eq_ignore_ascii_case(word))
        };
        if begins(head, b"[CloneCD]") {
            return Some(Kind::Ccd);
        }
        let has_line = |word| head.split(|&b| b == b'\n').any(|line| begins(line, word));
        let is_cue = named("cue") && has_line(b"FILE ") && has_line(b"TRACK ");
        is_cue.then_some(Kind::Cue)
    }

    /// Extensions of the image, the usual one first.
    fn images(self) -> &'static [&'static str] {
        match self {
            Kind::Cue => &["bin", "img", "iso"],
            Kind::Ccd => &["img"],
            Kind::Mds => &["mdf", "i00"],
        }
    }
}

/// Finds the files that belong to an opened one.
struct Folder<'a> {
    input: &'a Input,
    files: Vec<PathBuf>,
}

impl Folder<'_> {
    /// An explicit companion of a CD image. Do not search for other files
    /// with the same stem when a recording has gone missing.
    fn wave(&self, name: &str) -> Result<SharedSource> {
        let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
        let path = Path::new(name);
        if path.file_name().is_none_or(|n| n != name)
            || !path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("wav"))
        {
            return Err(Error::unsupported_method("expected a WAVE companion file"));
        }
        let path = self
            .find(&[name.to_owned()])
            .filter(|p| !p.is_symlink())
            .ok_or_else(|| {
                Error::new(
                    babydeer_core::ErrorCode::MissingVolume,
                    format!("missing WAVE track: {name}"),
                )
            })?;
        // The original WAV may have more than PCM (tags, cover art). It
        // should not be deleted as one of the archive's volumes.
        wave_data(&FileSource::shared(&path)?)
    }

    /// A file with one of the names, preferring the first one. The case of the letters is
    /// often different; the result has the name that the file really has.
    fn find(&self, names: &[String]) -> Option<PathBuf> {
        let path = self.input.path.as_deref()?;
        let folder = path.parent().unwrap_or(Path::new(""));
        let here = folder.as_os_str().is_empty();
        let all = fs::read_dir(if here { Path::new(".") } else { folder });
        let all = all.into_iter().flatten().flatten();
        let all: Vec<_> = all.map(|entry| entry.file_name()).collect();
        let listed = |is_same: fn(&str, &str) -> bool| {
            names.iter().find_map(|name| {
                let found = all.iter().find(|f| is_same(&f.to_string_lossy(), name))?;
                Some(folder.join(found)).filter(|path| path.is_file())
            })
        };
        listed(|found, name| found == name)
            .or_else(|| listed(|found, name| found.to_lowercase() == name.to_lowercase()))
            // Not every folder may be listed, and macOS knows several ways to write "é".
            .or_else(|| {
                let mut paths = names.iter().map(|name| folder.join(name));
                paths.find(|path| path.is_file())
            })
    }

    /// The image that a sheet speaks of.
    fn image(
        &mut self,
        name: Option<&str>,
        kind: Kind,
        sectors: Option<u64>,
    ) -> Result<SharedSource> {
        let mut names = Vec::new();
        // Only the name counts, not the folder on the computer of the author.
        let stated = name.and_then(|name| name.rsplit(['/', '\\']).next());
        let stem = self
            .input
            .path
            .as_deref()
            .and_then(Path::file_stem)
            .unwrap_or_default()
            .to_string_lossy();
        if let Some(name) = stated.filter(|n| !n.is_empty()) {
            if let Some(extension) = name.strip_prefix("*.") {
                if kind
                    .images()
                    .iter()
                    .any(|e| extension.eq_ignore_ascii_case(e))
                {
                    names.push(format!("{stem}.{extension}"));
                }
            } else if Path::new(name).file_name().is_some_and(|n| n == name) {
                names.push(name.to_owned());
            }
        }
        names.extend(kind.images().iter().map(|image| format!("{stem}.{image}")));
        let wanted = names.first().cloned().unwrap_or_default();
        let path = self.find(&names).ok_or_else(|| {
            Error::new(
                babydeer_core::ErrorCode::MissingVolume,
                format!("the image with the sectors is missing: {wanted}"),
            )
        })?;
        if kind == Kind::Mds && split::number(&path).is_some() {
            let (source, parts) = split::open(&path, None, sectors)?;
            self.files.extend(parts);
            return Ok(source);
        }
        // It may be a part of something larger that has been opened already.
        let source = match &self.input.path {
            Some(own) if is_same_file(own, &path) => Arc::clone(&self.input.source),
            _ => FileSource::shared(&path)?,
        };
        if !self.files.contains(&path) {
            self.files.push(path);
        }
        Ok(source)
    }
}

/// Read a sheet and find its image.
pub(super) fn read(kind: Kind, input: &Input, options: &OpenOptions) -> Result<Layout> {
    if input.source.size() > LARGEST_SHEET {
        return Err(Error::corrupt("the description of the disc is too large"));
    }
    let sheet = input.source.read_vec_at(0, input.source.size() as usize)?;
    let mut folder = Folder {
        input,
        files: input.path.iter().cloned().collect(),
    };
    let sheet_text = || {
        let bytes = sheet.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&sheet);
        NameDecoder::new([bytes], options.encoding, options.locale.as_deref()).decode(bytes)
    };
    let mut damaged = false;
    let mut runs = match kind {
        Kind::Cue => {
            let runs;
            (runs, damaged) = cue(&sheet_text(), &mut folder, options.lenient)?;
            runs
        }
        Kind::Ccd => ccd(&sheet_text(), &mut folder)?,
        Kind::Mds => mds(&sheet, &mut folder)?,
    };
    runs.retain(|run| run.count > 0);
    if runs.is_empty() {
        return Err(Error::corrupt("the description of the disc has no tracks"));
    }
    Ok(Layout {
        runs,
        damaged,
        files: folder.files,
    })
}

/// The description next to an image that has been opened instead of it.
pub(super) fn beside(input: &Input, options: &OpenOptions) -> Option<Layout> {
    let path = input.path.as_deref()?;
    let (stem, extension) = input.name.rsplit_once('.')?;
    let extension = extension.to_ascii_lowercase();
    let kinds = Kind::ALL.iter();
    let kinds = kinds.filter(|(kind, _)| {
        kind.images().contains(&&extension[..]) || (*kind == Kind::Cue && extension == "lcd")
    });
    let folder = Folder {
        input,
        files: Vec::new(),
    };
    for &(kind, extension) in kinds {
        let Some(sheet) = folder.find(&[format!("{stem}.{extension}")]) else {
            continue;
        };
        let Ok(source) = FileSource::shared(&sheet) else {
            continue;
        };
        let name = sheet
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        let sheet = Input {
            source,
            path: Some(sheet),
            name: name.unwrap_or_default(),
            origin: None,
        };
        let head = sheet.source.read_up_to_at(0, 1 << 16).ok()?;
        // Without a description that fits, the image has to speak for itself.
        if Kind::of(&head, &sheet.name) == Some(kind)
            && let Ok(layout) = read(kind, &sheet, options)
            && layout.files.iter().any(|file| is_same_file(file, path))
        {
            return Some(layout);
        }
    }
    None
}

/// The words of a line. Quotation marks keep those of a name together.
fn words(line: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut rest = line.trim();
    while !rest.is_empty() {
        let (word, tail) = match rest.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"').unwrap_or((quoted, "")),
            None => rest.split_once(char::is_whitespace).unwrap_or((rest, "")),
        };
        words.push(word);
        rest = tail.trim_start();
    }
    words
}

/// Minutes, seconds and 1/75 seconds as a number of sectors.
fn sectors(time: &str) -> Option<u64> {
    let mut parts = time.split(':').map(|part| part.parse::<u32>().ok());
    let (minutes, seconds, frames) = (parts.next()??, parts.next()??, parts.next()??);
    let is_valid = minutes < 1000 && seconds < 60 && frames < 75 && parts.next().is_none();
    is_valid.then(|| (u64::from(minutes) * 60 + u64::from(seconds)) * 75 + u64::from(frames))
}

/// Length of a sector, place of the user data in it, and mode.
fn cue_mode(name: &str) -> Option<(u64, u64, Mode)> {
    Some(match name.to_ascii_uppercase().as_str() {
        "AUDIO" => (2352, 0, Mode::Audio),
        "CDG" => (2448, 0, Mode::Audio),
        "MODE1/2048" | "MODE2/2048" => (2048, 0, Mode::Data),
        "MODE1/2352" => (2352, 16, Mode::Data),
        "MODE1/2448" => (2448, 16, Mode::Data),
        "MODE2/2336" | "CDI/2336" => (2336, 8, Mode::Mode2),
        "MODE2/2352" | "CDI/2352" => (2352, 24, Mode::Mode2),
        "MODE2/2448" => (2448, 24, Mode::Mode2),
        _ => return None,
    })
}

struct CueTrack {
    number: u8,
    mode: (u64, u64, Mode),
    /// Where the gap and the track begin in the file.
    gap: Option<u64>,
    start: Option<u64>,
    /// Length of a gap that is not in the file.
    pregap: u64,
}

struct CueFile<'a> {
    /// `None` if the sound is in a format of its own.
    source: Option<SharedSource>,
    wave: Option<&'a str>,
    is_swapped: bool,
    tracks: Vec<CueTrack>,
}

/// RIFF stores chunks with even padding, and may contain metadata before
/// and after the PCM. Only expose complete stereo CD-DA sectors.
fn wave_data(file: &SharedSource) -> Result<SharedSource> {
    let head = file.read_vec_at(0, 12)?;
    let end = u64::from(head.u32_le(4)) + 8;
    if !head.starts_with(b"RIFF") || head.part(8, 4) != b"WAVE" {
        return Err(Error::corrupt("invalid RIFF WAVE companion"));
    }
    if end > file.size() {
        return Err(Error::truncated("incomplete WAVE track"));
    }
    let mut at = 12;
    let mut pcm = false;
    for _ in 0..1024 {
        if at + 8 > end {
            break;
        }
        let chunk = file.read_vec_at(at, 8)?;
        let len = u64::from(chunk.u32_le(4));
        at += 8;
        if at + len > end {
            return Err(Error::corrupt("WAVE chunk exceeds RIFF size"));
        }
        match chunk.part(0, 4) {
            b"fmt " => {
                if pcm || len < 16 || file.read_vec_at(at, 16)? != super::wav_header(0).part(20, 16)
                {
                    return Err(Error::unsupported_method(
                        "expected 44.1 kHz stereo 16-bit PCM",
                    ));
                }
                pcm = true;
            }
            b"data" => {
                if !pcm || len == 0 || !len.is_multiple_of(2352) {
                    return Err(Error::corrupt("invalid WAVE sector data"));
                }
                return file.slice(at, len);
            }
            _ => {}
        }
        at += len.next_multiple_of(2);
    }
    Err(Error::corrupt("missing WAVE sector data"))
}

/// The tracks, and whether some of them are missing, which is allowed if `lenient` is.
fn cue(sheet: &str, folder: &mut Folder<'_>, lenient: bool) -> Result<(Vec<Run>, bool)> {
    let wrong = |line: &str| {
        Error::corrupt(format!(
            "a line of the CUE sheet makes no sense: {}",
            line.trim()
        ))
    };
    let mut files: Vec<CueFile> = Vec::new();
    for line in sheet.lines() {
        let words = words(line);
        let Some((command, words)) = words.split_first() else {
            continue;
        };
        let track = files.last_mut().and_then(|file| file.tracks.last_mut());
        match (command.to_ascii_uppercase().as_str(), words) {
            ("FILE", [name, .., kind]) => {
                let kind = kind.to_ascii_uppercase();
                let source = match &kind[..] {
                    "BINARY" | "MOTOROLA" => Some(folder.image(Some(name), Kind::Cue, None)?),
                    _ => None,
                };
                files.push(CueFile {
                    source,
                    wave: (kind == "WAVE").then_some(*name),
                    is_swapped: kind == "MOTOROLA",
                    tracks: Vec::new(),
                });
            }
            ("TRACK", [number, mode]) => {
                let number = number
                    .parse()
                    .ok()
                    .filter(|number| (1..=99).contains(number));
                let file = files.last_mut().ok_or_else(|| wrong(line))?;
                file.tracks.push(CueTrack {
                    number: number.ok_or_else(|| wrong(line))?,
                    mode: cue_mode(mode).ok_or_else(|| {
                        Error::unsupported_method(format!("tracks of the kind {mode}"))
                    })?,
                    gap: None,
                    start: None,
                    pregap: 0,
                });
            }
            ("INDEX", [index, time]) => {
                let track = track.ok_or_else(|| wrong(line))?;
                let at = sectors(time).ok_or_else(|| wrong(line))?;
                match index.parse::<u8>() {
                    Ok(0) => track.gap = Some(at),
                    Ok(1) => track.start = Some(at),
                    Ok(_) => {}
                    Err(_) => return Err(wrong(line)),
                }
            }
            ("PREGAP", [time]) => {
                let track = track.ok_or_else(|| wrong(line))?;
                track.pregap = sectors(time).ok_or_else(|| wrong(line))?;
            }
            _ => {}
        }
    }

    // A playlist alone is not a disc image.
    if !files.is_empty() && files.iter().all(|file| file.source.is_none()) {
        return Err(Error::unsupported_format(
            "a list of music tracks that are ordinary sound files",
        ));
    }

    let (mut runs, mut damaged) = (Vec::new(), false);
    // First sector on the disc of the file, plus the gaps that no file has.
    let mut base = 0;
    for file in files {
        let source = if let Some(source) = file.source {
            if source.read_up_to_at(0, lcd::MAGIC.len())? == lcd::MAGIC {
                let head = source.read_up_to_at(0, 4096)?;
                let runs = lcd::tracks(&source, &head)?;
                let ([run], [track]) = (&runs[..], &file.tracks[..]) else {
                    return Err(Error::unsupported_format(
                        "CUE needs a single LCD data track",
                    ));
                };
                if run.mode != Mode::Data
                    || track.mode.0 != run.sector_len
                    || track.mode.2 == Mode::Audio
                {
                    return Err(Error::corrupt("CUE does not describe the LCD data track"));
                }
                Arc::clone(&run.file)
            } else {
                source
            }
        } else {
            if file.tracks.iter().any(|track| track.mode.2 != Mode::Audio) {
                return Err(Error::unsupported_method("a data track in a sound file"));
            }
            let Some(name) = file.wave else { continue };
            if file.tracks.iter().any(|track| track.mode.0 != 2352) {
                return Err(Error::unsupported_method("expected CD-DA tracks in WAVE"));
            }
            match folder.wave(name) {
                Ok(source) => source,
                Err(e) if lenient && !e.is_fatal() => {
                    damaged = true;
                    continue;
                }
                Err(e) => return Err(e),
            }
        };
        // The position in sectors and in bytes, as tracks can have different sectors.
        let mut at = (0u64, 0u64);
        let mut tracks = file.tracks.iter().peekable();
        while let Some(track) = tracks.next() {
            let (sector_len, data_at, mode) = track.mode;
            let start = track.start.ok_or_else(|| {
                Error::corrupt(format!("track {} has no beginning", track.number))
            })?;
            let left = source.size().saturating_sub(at.1);
            let rest = at.0 + left / sector_len;
            let end = match tracks.peek() {
                None => rest,
                // The gap between two pieces of music belongs to the first one. Often
                // it is not silent.
                Some(next) if mode == Mode::Audio && next.mode.2 == Mode::Audio => {
                    next.start.unwrap_or(rest).min(rest)
                }
                Some(next) => next.gap.or(next.start).unwrap_or(rest).min(rest),
            };
            if at.0 > start || start > end {
                if lenient {
                    damaged = true;
                    break;
                }
                let error = format!("track {} is not in the image", track.number);
                return Err(Error::truncated(error));
            }
            // That of the first track comes before the sector with the number 0.
            base += match runs.is_empty() {
                true => track.pregap.saturating_sub(LEAD),
                false => track.pregap,
            };
            runs.push(Run {
                track: track.number,
                session: 1,
                first: base + start,
                count: end - start,
                file: Arc::clone(&source),
                at: at.1 + (start - at.0) * sector_len,
                sector_len,
                data_at,
                mode,
                is_swapped: file.is_swapped,
            });
            at = (end, at.1 + (end - at.0) * sector_len);
        }
        base += at.0;
    }
    Ok((runs, damaged))
}

fn ccd(sheet: &str, folder: &mut Folder<'_>) -> Result<Vec<Run>> {
    const IS_DATA: i64 = 4;
    const END_OF_SESSION: i64 = 0xa2;
    #[derive(Default)]
    struct Entry {
        session: i64,
        point: i64,
        control: i64,
        sector: i64,
    }
    let mut entries: Vec<Entry> = Vec::new();
    let mut is_entry = false;
    for line in sheet.lines().map(str::trim) {
        if line.starts_with('[') {
            is_entry = line.to_ascii_uppercase().starts_with("[ENTRY");
            if is_entry {
                entries.push(Entry::default());
            }
            continue;
        }
        let (Some(entry), Some((key, value))) = (entries.last_mut(), line.split_once('=')) else {
            continue;
        };
        let value = value.trim();
        let number = match value.strip_prefix("0x") {
            Some(digits) => i32::from_str_radix(digits, 16),
            None => value.parse(),
        };
        let place = match key.trim().to_ascii_uppercase().as_str() {
            "SESSION" => &mut entry.session,
            "POINT" => &mut entry.point,
            "CONTROL" => &mut entry.control,
            "PLBA" => &mut entry.sector,
            _ => continue,
        };
        if is_entry {
            let number = number.map_err(|_| Error::corrupt("a number in the CCD file is damaged"));
            *place = number?.into();
        }
    }
    entries.retain(|entry| (1..=99).contains(&entry.point) || entry.point == END_OF_SESSION);
    entries.sort_by_key(|entry| (entry.session, entry.sector));
    let source = folder.image(None, Kind::Ccd, None)?;
    let mut runs: Vec<Run> = Vec::new();
    // What lies between two sessions is not in the image.
    let mut done = 0;
    for pair in entries.windows(2) {
        let [entry, next] = pair else {
            continue;
        };
        let count = u64::try_from(next.sector - entry.sector).unwrap_or(0);
        if entry.point == END_OF_SESSION || entry.session != next.session {
            continue;
        }
        let (Ok(first), Ok(track)) = (u64::try_from(entry.sector), u8::try_from(entry.point))
        else {
            continue;
        };
        let (data_at, mode) = match entry.control & IS_DATA {
            0 => (0, Mode::Audio),
            _ => (16, Mode::Data),
        };
        runs.push(Run {
            track,
            session: u16::try_from(entry.session).unwrap_or(1),
            first,
            count: count.min((source.size() / 2352).saturating_sub(done)),
            file: Arc::clone(&source),
            at: done * 2352,
            sector_len: 2352,
            data_at,
            mode,
            is_swapped: false,
        });
        done = done.saturating_add(count);
    }
    Ok(runs)
}

fn mds(sheet: &[u8], folder: &mut Folder<'_>) -> Result<Vec<Run>> {
    if sheet.byte(16) != 1 {
        return Err(Error::unsupported_format(
            "a newer version of the MDS format",
        ));
    }
    let mut image: Option<SharedSource> = None;
    let mut runs = Vec::new();
    let sessions = sheet.u32_le(80) as usize;
    for session in 0..usize::from(sheet.u16_le(20)) {
        let session = sheet.part(sessions + session * 24, 24);
        let end = u64::from(session.u32_le(4));
        let tracks = session.u32_le(20) as usize;
        let first_run = runs.len();
        for track in 0..usize::from(session.byte(10)) {
            let track = sheet.part(tracks + track * 80, 80);
            let number = track.byte(4);
            if !(1..=99).contains(&number) {
                continue;
            }
            if image.is_none() {
                let footer = sheet.part(track.u32_le(52) as usize, 16);
                let name = sheet.get(footer.u32_le(0) as usize..).unwrap_or_default();
                let name = match footer.u32_le(4) {
                    0 => {
                        let name = name.split(|&b| b == 0).next().unwrap_or_default();
                        String::from_utf8_lossy(name).into_owned()
                    }
                    // The other way round than in the function.
                    _ => {
                        let units = name.as_chunks::<2>().0.iter().take(512);
                        utf16_be(&units.flat_map(|b| [b[1], b[0]]).collect::<Vec<u8>>())
                    }
                };
                let sectors = (sheet.u16_le(20) == 1 && end > 0).then_some(end);
                image = Some(folder.image(Some(&name), Kind::Mds, sectors)?);
            }
            let Some(image) = &image else {
                continue;
            };
            let sector_len = u64::from(track.u16_le(16));
            let (data_at, mode) = match (track.byte(0) & 7, sector_len) {
                (1, _) => (0, Mode::Audio),
                (_, 2048) => (0, Mode::Data),
                (2, 2352 | 2448) => (16, Mode::Data),
                (_, 2352 | 2448) => (24, Mode::Mode2),
                (_, 2336) => (8, Mode::Mode2),
                _ => return Err(Error::unsupported_method("sectors of an unknown length")),
            };
            if sector_len < 2048 {
                return Err(Error::corrupt("the MDS file is damaged"));
            }
            let at = track.u64_le(40);
            let first = u64::from(track.u32_le(36));
            let stored = image.size().saturating_sub(at) / sector_len;
            // On discs other than CDs the length is in the description of the session.
            let len = match sheet.u32_le(track.u32_le(12) as usize + 4) {
                _ if track.u32_le(12) == 0 => end.saturating_sub(first),
                0 => end.saturating_sub(first),
                len => len.into(),
            };
            runs.push(Run {
                track: number,
                session: session.u16_le(8),
                first,
                count: len.min(stored),
                file: Arc::clone(image),
                at,
                sector_len,
                data_at,
                mode,
                is_swapped: false,
            });
        }
        // An image of a DVD has a single track, whose length may be missing altogether.
        if let [run] = &mut runs[first_run..]
            && run.count == 0
        {
            run.count = run.file.size().saturating_sub(run.at) / run.sector_len;
        }
    }
    Ok(runs)
}
