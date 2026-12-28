//! From the records of the central directory to what the engine knows of an entry.

use std::borrow::Cow;

use babydeer_core::{
    Entry, EntryKind, Metadata,
    charset::NameDecoder,
    format::OpenOptions,
    time::{self, Timestamp},
};

use crate::{
    directory::{Directory, Record},
    methods::{self, AesInfo},
    records::{Fields, extra, find_extra, flag},
};

/// Systems in the high byte of "made by".
pub(crate) mod system {
    pub const DOS: u8 = 0;
    pub const UNIX: u8 = 3;
    pub const MACOS: u8 = 19;
}

/// File types in the upper bits of Unix modes.
pub(crate) mod mode {
    pub const TYPE: u32 = 0o170_000;
    pub const FIFO: u32 = 0o010_000;
    pub const CHARACTER: u32 = 0o020_000;
    pub const FOLDER: u32 = 0o040_000;
    pub const BLOCK: u32 = 0o060_000;
    pub const FILE: u32 = 0o100_000;
    pub const LINK: u32 = 0o120_000;
    pub const SOCKET: u32 = 0o140_000;
}

pub(crate) const DOS_FOLDER: u32 = 0x10;

/// The entries of an archive and what they share.
pub(crate) struct Listing {
    pub entries: Vec<Entry>,
    pub decoder: NameDecoder,
    /// Some names were neither ASCII nor marked as Unicode.
    pub guessed: bool,
}

pub(crate) fn describe(directory: &Directory, options: &OpenOptions) -> Listing {
    let unmarked = directory.records.iter().filter_map(|record| {
        let name = directory.name(record);
        (!name.is_ascii() && unicode_name(directory, record).is_none()).then_some(name)
    });
    let decoder = NameDecoder::new(
        unmarked.clone(),
        options.encoding,
        options.locale.as_deref(),
    );
    Listing {
        guessed: unmarked.clone().next().is_some(),
        entries: directory
            .records
            .iter()
            .enumerate()
            .map(|(index, record)| entry(index, directory, record, decoder))
            .collect(),
        decoder,
    }
}

/// A name or comment that is known to be Unicode.
fn unicode<'a>(raw: &'a [u8], marked: bool, field: Option<&'a [u8]>) -> Option<&'a str> {
    // Info-ZIP's field repeats the text in UTF-8. It is out of date if a program that
    // does not know it has changed the original.
    let replacement = field.and_then(|field| {
        let mut f = Fields(field);
        let valid = f.u8()? == 1 && f.u32()? == crc32fast::hash(raw);
        valid.then(|| std::str::from_utf8(f.0).ok()).flatten()
    });
    replacement.or_else(|| marked.then(|| std::str::from_utf8(raw).ok()).flatten())
}

fn unicode_name<'a>(directory: &'a Directory, record: &Record) -> Option<&'a str> {
    unicode(
        directory.name(record),
        record.header.has(flag::UTF8),
        find_extra(directory.extra(record), extra::UNICODE_NAME),
    )
}

fn entry(index: usize, directory: &Directory, record: &Record, decoder: NameDecoder) -> Entry {
    let header = &record.header;
    let area = directory.extra(record);
    let raw = directory.name(record);
    let known = unicode_name(directory, record);
    let name = match known {
        Some(name) => Cow::Borrowed(name),
        None => Cow::Owned(decoder.decode(raw)),
    };
    let (path, is_folder) = clean(&name, header.system());

    let comment = directory.comment(record);
    let comment = (!comment.is_empty()).then(|| {
        let field = find_extra(area, extra::UNICODE_COMMENT);
        match unicode(comment, header.has(flag::UTF8), field) {
            Some(text) => text.to_owned(),
            None => decoder.decode(comment),
        }
    });
    let is_unix = matches!(header.system(), system::UNIX | system::MACOS);
    let mode = Some(header.external >> 16).filter(|&mode| is_unix && mode != 0);
    let kind = match mode.map_or(0, |mode| mode & mode::TYPE) {
        _ if is_folder => EntryKind::Directory,
        mode::FOLDER if header.size == 0 => EntryKind::Directory,
        // Info-ZIP says so also about data that it got through a pipe.
        mode::FIFO | mode::CHARACTER | mode::BLOCK | mode::SOCKET if header.size == 0 => {
            EntryKind::Special
        }
        _ if !is_unix && header.external & DOS_FOLDER != 0 && header.size == 0 => {
            EntryKind::Directory
        }
        // Links become links as soon as their target has been read.
        _ => EntryKind::File,
    };
    let is_folder = kind.is_dir();
    let times = Times::read(area, header.date, header.time);
    let owner = find_extra(area, extra::OWNER).and_then(owner);
    let aes = AesInfo::of(header, area);
    Entry {
        index,
        path,
        meta: Metadata {
            kind,
            modified: times.modified,
            accessed: times.accessed,
            created: times.created,
            unix_mode: mode.map(|mode| mode & 0o7777),
            dos_attributes: (!is_unix).then_some(header.external & 0xffff),
            uid: owner.map(|(uid, _)| uid),
            gid: owner.map(|(_, gid)| gid),
            comment,
            ..Metadata::default()
        },
        size: Some(header.size).filter(|&size| {
            let cut_off = record.truncated_sizes && size < header.packed;
            !record.unverified && !cut_off
        }),
        packed_size: Some(header.packed),
        crc32: (!is_folder && !record.unverified && aes.is_none_or(|aes| aes.has_crc))
            .then_some(header.crc),
        method: (!is_folder).then(|| methods::describe(header, aes)),
        encrypted: header.is_encrypted(),
        raw_path: (known.is_none() && !raw.is_ascii()).then(|| raw.to_vec()),
    }
}

/// The path of an entry without what only separates or ends it, and whether it is
/// that of a folder.
fn clean(name: &str, made_on: u8) -> (String, bool) {
    // File names of DOS and Windows cannot contain a backslash. Careless programs
    // there use it instead of the slash that ZIP demands.
    let windows = matches!(made_on, system::DOS | 6 | 10 | 11 | 14);
    let mut path = if windows && name.contains('\\') {
        name.replace('\\', "/")
    } else {
        name.to_owned()
    };
    let len = path.trim_end_matches('/').len();
    let is_folder = len < path.len();
    if len > 0 {
        path.truncate(len);
    }
    (path, is_folder)
}

fn owner(field: &[u8]) -> Option<(u32, u32)> {
    let mut f = Fields(field);
    let _version = f.u8().filter(|&v| v == 1)?;
    let mut id = || {
        let len = f.u8()?;
        let digits = f.bytes(len.into())?;
        let (low, high) = digits.split_at_checked(4).unwrap_or((digits, &[]));
        let mut bytes = [0; 4];
        bytes[..low.len()].copy_from_slice(low);
        high.iter()
            .all(|&b| b == 0)
            .then_some(u32::from_le_bytes(bytes))
    };
    Some((id()?, id()?))
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Times {
    pub modified: Option<Timestamp>,
    pub accessed: Option<Timestamp>,
    pub created: Option<Timestamp>,
}

impl Times {
    /// The best that is known about the times of an entry.
    fn read(area: &[u8], date: u16, clock: u16) -> Self {
        let local = time::from_dos(date, clock);
        if let Some(times) = find_extra(area, extra::NTFS).and_then(Self::ntfs) {
            return times;
        }
        let seconds = |id, skip| {
            let mut f = Fields(find_extra(area, id)?);
            f.bytes(skip)?;
            f.u32().map(|seconds| from_seconds(seconds, local))?
        };
        let modified = find_extra(area, extra::TIMES)
            .filter(|field| field.first().is_some_and(|flags| flags & 1 != 0))
            .and_then(|_| seconds(extra::TIMES, 1));
        let old = |skip| seconds(extra::OLD_UNIX, skip);
        Times {
            modified: modified.or_else(|| old(4)).or(local),
            accessed: old(0),
            created: None,
        }
    }

    fn ntfs(field: &[u8]) -> Option<Self> {
        let mut f = Fields(field);
        f.u32()?;
        let (tag, _len) = (f.u16()?, f.u16()?);
        if tag != 1 {
            return None;
        }
        let mut next = || f.u64().and_then(time::from_filetime);
        let times = Times {
            modified: next(),
            accessed: next(),
            created: next(),
        };
        times.modified.is_some().then_some(times)
    }
}

/// Seconds since 1970. The field is signed for some programs and unsigned for others,
/// which matters from 2038 on; the DOS time tells which one it is.
fn from_seconds(value: u32, local: Option<Timestamp>) -> Option<Timestamp> {
    let signed = i64::from(value.cast_signed());
    let unsigned = i64::from(value);
    let distance = |seconds: i64| local.map_or(0, |local| (seconds - local.as_second()).abs());
    time::from_unix(if distance(unsigned) < distance(signed) {
        unsigned
    } else {
        signed
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_cleaned_by_the_rules_of_their_system() {
        assert_eq!(
            clean("a\\b\\c.txt", system::DOS),
            ("a/b/c.txt".into(), false)
        );
        assert_eq!(clean("a\\b", system::UNIX), ("a\\b".into(), false));
        assert_eq!(clean("a/b/", system::UNIX), ("a/b".into(), true));
        assert_eq!(clean("a\\", system::DOS), ("a".into(), true));
        assert_eq!(clean("/", system::DOS), ("/".into(), true));
    }

    #[test]
    fn the_finest_time_wins() {
        let unix: Timestamp = "2026-05-06T07:08:09Z".parse().unwrap();
        let fine: Timestamp = "2026-05-06T07:08:09.1234567Z".parse().unwrap();
        let mut area = Vec::new();
        assert_eq!(Times::read(&area, 0, 0), Times::default());
        let mut field = vec![3];
        field.extend((unix.as_second() as i32).to_le_bytes());
        crate::records::push_extra(&mut area, extra::TIMES, &field);
        assert_eq!(Times::read(&area, 0, 0).modified, Some(unix));
        let mut field = vec![0; 4];
        field.extend([1, 0, 24, 0]);
        for time in [fine, unix, unix] {
            field.extend(time::to_filetime(time).to_le_bytes());
        }
        crate::records::push_extra(&mut area, extra::NTFS, &field);
        let times = Times::read(&area, 0, 0);
        assert_eq!((times.modified, times.created), (Some(fine), Some(unix)));
    }

    #[test]
    fn seconds_beyond_2038() {
        let late: Timestamp = "2040-01-01T00:00:00Z".parse().unwrap();
        let value = late.as_second() as u32;
        assert_eq!(from_seconds(value, Some(late)), Some(late));
        let early = time::from_unix(i64::from(value.cast_signed()));
        assert_eq!(from_seconds(value, early), early);
    }

    #[test]
    fn owners_of_different_width() {
        assert_eq!(
            owner(&[1, 4, 0xe8, 3, 0, 0, 4, 100, 0, 0, 0]),
            Some((1000, 100))
        );
        assert_eq!(owner(&[1, 2, 0xe8, 3, 1, 5]), Some((1000, 5)));
        assert_eq!(owner(&[1, 8, 1, 0, 0, 0, 1, 0, 0, 0, 0]), None);
        assert_eq!(owner(&[1, 9]), None);
    }
}
