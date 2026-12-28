//! Remembering that files came from the internet.
//!
//! Windows ("Mark of the Web") and macOS (quarantine) tag downloaded files and
//! warn before running them. If an archiver drops the tag, malware inside an
//! archive runs without any warning (CVE-2025-0411 and friends), so everything that
//! comes out of an archive gets the mark of the archive: extracted files, archives
//! that are nested in it, and what is left of it after editing or converting it.

use std::{io, path::Path};

/// The download mark of a file, in the platform's own representation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OriginMark(Vec<u8>);

impl OriginMark {
    /// Read the mark of a file; `None` if it has none.
    pub fn of(path: &Path) -> Option<OriginMark> {
        if !imp::EXISTS {
            return None;
        }
        // It is on the file itself, not on a link that leads to it.
        let path = std::fs::canonicalize(path).ok()?;
        imp::read(&path).map(OriginMark)
    }

    pub fn apply(&self, path: &Path) -> io::Result<()> {
        imp::write(path, &self.0)
    }

    /// Mark a file, or on macOS also a folder, whose name may change.
    #[cfg(not(windows))]
    pub(crate) fn apply_to(&self, file: &std::fs::File) -> io::Result<()> {
        imp::write_to(file, &self.0)
    }
}

/// What to write into the stream `Zone.Identifier` of files extracted from an archive
/// that has this one, or `None` if the archive comes from a trustworthy place.
///
/// Only the zone is taken over. The addresses that browsers add may contain secrets,
/// which should not end up in every single file.
#[cfg(any(windows, test))]
fn zone_identifier(stream: &[u8]) -> Option<Vec<u8>> {
    let text = match stream {
        [0xff, 0xfe, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => utf16(rest, u16::from_be_bytes),
        _ => String::from_utf8_lossy(stream).into_owned(),
    };
    let zones = text.split(['\r', '\n']).filter_map(|line| {
        let (key, value) = line.split_once('=')?;
        let key = key.trim_matches(|c: char| c == '\u{feff}' || c.is_whitespace());
        key.eq_ignore_ascii_case("ZoneId").then(|| value.trim())
    });
    // From the own computer (0) over the local network and trusted sites to the
    // internet (3) and dangerous sites (4). What makes no sense is not trusted.
    let zone = zones.map(|zone| zone.parse().ok().filter(|zone| *zone <= 4).unwrap_or(3));
    let zone: u8 = zone.max().unwrap_or(3);
    (zone >= 3).then(|| format!("[ZoneTransfer]\r\nZoneId={zone}\r\n").into_bytes())
}

#[cfg(any(windows, test))]
fn utf16(data: &[u8], unit: fn([u8; 2]) -> u16) -> String {
    let units: Vec<u16> = data.as_chunks().0.iter().map(|&pair| unit(pair)).collect();
    String::from_utf16_lossy(&units)
}

#[cfg(windows)]
mod imp {
    use std::{
        ffi::OsString,
        io::{self, Read},
        path::{Path, PathBuf},
    };

    pub const EXISTS: bool = true;

    fn stream(path: &Path) -> PathBuf {
        let mut name = OsString::from(path);
        name.push(":Zone.Identifier");
        PathBuf::from(name)
    }

    pub fn read(path: &Path) -> Option<Vec<u8>> {
        let mut data = Vec::new();
        std::fs::File::open(stream(path))
            .ok()?
            .take(64 * 1024)
            .read_to_end(&mut data)
            .ok()?;
        super::zone_identifier(&data)
    }

    pub fn write(path: &Path, data: &[u8]) -> io::Result<()> {
        std::fs::write(stream(path), data)
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::{fs::File, io, path::Path};

    use xattr::FileExt;

    pub const EXISTS: bool = true;
    const NAME: &str = "com.apple.quarantine";

    pub fn read(path: &Path) -> Option<Vec<u8>> {
        xattr::get(path, NAME).ok().flatten()
    }

    pub fn write(path: &Path, data: &[u8]) -> io::Result<()> {
        xattr::set(path, NAME, data)
    }

    pub fn write_to(file: &File, data: &[u8]) -> io::Result<()> {
        file.set_xattr(NAME, data)
    }
}

/// Other systems know no such mark.
#[cfg(not(any(windows, target_os = "macos", test)))]
mod imp {
    use std::{fs::File, io, path::Path};

    pub const EXISTS: bool = false;

    pub fn read(_path: &Path) -> Option<Vec<u8>> {
        None
    }

    pub fn write(_path: &Path, _data: &[u8]) -> io::Result<()> {
        Ok(())
    }

    pub fn write_to(_file: &File, _data: &[u8]) -> io::Result<()> {
        Ok(())
    }
}

/// In our own tests they remember it for as long as the tests run, so that it
/// can be checked who gets a mark, and when.
#[cfg(all(test, not(any(windows, target_os = "macos"))))]
mod imp {
    use std::{
        collections::HashMap,
        fs::{File, Metadata},
        io,
        os::unix::fs::MetadataExt,
        path::Path,
        sync::Mutex,
        time::SystemTime,
    };

    pub const EXISTS: bool = true;

    /// File system, number of the file, and when it was made, because numbers are
    /// used again.
    type Id = (u64, u64, Option<SystemTime>);
    static MARKS: Mutex<Option<HashMap<Id, Vec<u8>>>> = Mutex::new(None);

    fn id(meta: &Metadata) -> Id {
        (meta.dev(), meta.ino(), meta.created().ok())
    }

    fn put(meta: &Metadata, data: &[u8]) -> io::Result<()> {
        if data == b"impossible" {
            return Err(io::Error::from(io::ErrorKind::Unsupported));
        }
        let mut marks = MARKS.lock().unwrap();
        let marks = marks.get_or_insert_default();
        marks.insert(id(meta), data.to_vec());
        Ok(())
    }

    pub fn read(path: &Path) -> Option<Vec<u8>> {
        let meta = std::fs::symlink_metadata(path).ok()?;
        let marks = MARKS.lock().unwrap();
        marks.as_ref()?.get(&id(&meta)).cloned()
    }

    pub fn write(path: &Path, data: &[u8]) -> io::Result<()> {
        put(&std::fs::symlink_metadata(path)?, data)
    }

    /// For files that are being extracted.
    pub fn write_to(file: &File, data: &[u8]) -> io::Result<()> {
        let meta = file.metadata()?;
        // Too late if there is already something that could be opened.
        assert!(meta.is_dir() || meta.len() == 0, "marked after writing");
        put(&meta, data)
    }
}

#[cfg(all(test, unix, not(target_os = "macos")))]
impl OriginMark {
    pub(crate) fn for_test(content: &str) -> OriginMark {
        OriginMark(content.as_bytes().to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_zone_is_taken_over() {
        let utf16 = |text: &str, bytes: fn(u16) -> [u8; 2]| -> Vec<u8> {
            "\u{feff}"
                .encode_utf16()
                .chain(text.encode_utf16())
                .flat_map(bytes)
                .collect()
        };
        let usual = "[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://example.com/?token=1\r\n";
        for (stream, zone) in [
            (usual.into(), Some(3)),
            (utf16(usual, u16::to_le_bytes), Some(3)),
            (utf16(usual, u16::to_be_bytes), Some(3)),
            (b"\xef\xbb\xbfZoneId=4".to_vec(), Some(4)),
            (b"[zonetransfer]\nZONEID = 4 \n".to_vec(), Some(4)),
            (b"ZoneId=0\r\nzoneid=3".to_vec(), Some(3)),
            (b"[ZoneTransfer]\r\nZoneId=0".to_vec(), None),
            (b"[ZoneTransfer]\r\nZoneId=1".to_vec(), None),
            (b"[ZoneTransfer]\r\nZoneId=2\r\n".to_vec(), None),
            // Nothing that anybody could understand.
            (b"ZoneId=300".to_vec(), Some(3)),
            (b"AppZoneId=0".to_vec(), Some(3)),
            (b"\xff\xfe\x00".to_vec(), Some(3)),
            (Vec::new(), Some(3)),
        ] {
            let expected = zone.map(|zone| format!("[ZoneTransfer]\r\nZoneId={zone}\r\n"));
            let found = zone_identifier(&stream);
            assert_eq!(found, expected.map(String::into_bytes), "{stream:?}");
        }
    }

    /// The real thing, on systems that have it.
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn marks_are_written_and_read() {
        let dir = tempfile::tempdir().unwrap();
        let [first, second] = ["a", "b"].map(|name| dir.path().join(name));
        std::fs::write(&first, "").unwrap();
        std::fs::write(&second, "").unwrap();
        assert_eq!(OriginMark::of(&first), None);
        let mark = OriginMark(match cfg!(windows) {
            true => b"[ZoneTransfer]\r\nZoneId=3\r\n".to_vec(),
            false => b"0081;00000000;Safari;".to_vec(),
        });
        mark.apply(&first).unwrap();
        let found = OriginMark::of(&first).unwrap();
        assert_eq!(found, mark);
        found.apply(&second).unwrap();
        assert_eq!(OriginMark::of(&second), Some(mark));
    }
}

#[cfg(all(test, feature = "testing", unix, not(target_os = "macos")))]
mod tests_with_fake_marks {
    use std::{fs, path::PathBuf, sync::Arc};

    use super::*;
    use crate::{
        ctx::Ctx,
        engine::Archive,
        entry::EntryKind,
        extract::{ConflictPolicy, ExtractOptions, FolderMode},
        format::{Input, OpenOptions},
        ops::{EditRequest, RepackRequest},
        testing::TestBox,
        writer::CreateOptions,
    };

    const FILE: EntryKind = EntryKind::File;

    /// An archive with another one in it.
    fn sample() -> Vec<u8> {
        let target = || "folder/a".to_owned();
        let inner = TestBox::build(&[("program.exe", FILE, b"MZ")]);
        TestBox::build(&[
            ("folder", EntryKind::Directory, b""),
            ("folder/a", FILE, b"content"),
            ("no folder/deep/b", FILE, b""),
            ("inner.tbox", FILE, &inner),
            ("hard link", EntryKind::Hardlink { target: target() }, b""),
            ("link", EntryKind::Symlink { target: target() }, b""),
        ])
    }

    /// A downloaded file.
    fn downloaded(dir: &Path, name: &str, data: &[u8]) -> (PathBuf, OriginMark) {
        let path = dir.join(name);
        fs::write(&path, data).unwrap();
        let mark = OriginMark::for_test("the internet");
        mark.apply(&path).unwrap();
        (path, mark)
    }

    fn open(path: &Path) -> Archive {
        let options = OpenOptions::default();
        TestBox::engine()
            .open(path, &options, &Ctx::default())
            .unwrap()
    }

    /// Files and folders below `dir`, with and without a mark.
    fn marked(dir: &Path) -> (usize, usize) {
        let items = walkdir::WalkDir::new(dir).min_depth(1).into_iter();
        let items = items.map(Result::unwrap);
        let (with, without): (Vec<_>, Vec<_>) = items
            .filter(|item| !item.file_type().is_symlink())
            .partition(|item| imp::read(item.path()).is_some());
        (with.len(), without.len())
    }

    #[test]
    fn the_mark_of_an_archive_is_found_through_links() {
        let dir = tempfile::tempdir().unwrap();
        let (file, link) = (dir.path().join("a.zip"), dir.path().join("link"));
        fs::write(&file, "").unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert_eq!(Input::from_path(&file).unwrap().origin, None);
        let mark = OriginMark::for_test("the internet");
        mark.apply(&file).unwrap();
        for path in [file, link] {
            assert_eq!(Input::from_path(path).unwrap().origin, Some(mark.clone()));
        }
    }

    #[test]
    fn everything_that_is_extracted_gets_the_mark() {
        let dir = tempfile::tempdir().unwrap();
        let (path, _) = downloaded(dir.path(), "x.tbox", &sample());
        for folder in [FolderMode::Smart, FolderMode::Always, FolderMode::Never] {
            for conflicts in [
                ConflictPolicy::Rename,
                ConflictPolicy::Overwrite,
                ConflictPolicy::Skip,
            ] {
                let place = tempfile::tempdir().unwrap();
                let new = place.path().join("new folder");
                let options = ExtractOptions {
                    folder,
                    conflicts,
                    ..ExtractOptions::new(&new)
                };
                // The second time there are files that are in the way.
                for _ in 0..2 {
                    let report = open(&path).extract(&options, &Ctx::default()).unwrap();
                    assert!(report.is_complete(), "{report:?}");
                    let (with, without) = marked(place.path());
                    assert!(with >= 8 && without == 0, "{with} and {without}");
                }

                let options = ExtractOptions {
                    propagate_origin: false,
                    ..ExtractOptions::new(place.path().join("unmarked"))
                };
                let before = marked(place.path()).0;
                open(&path).extract(&options, &Ctx::default()).unwrap();
                assert_eq!(marked(place.path()).0, before);
            }
        }
    }

    #[test]
    fn files_that_were_there_keep_what_they_had() {
        let dir = tempfile::tempdir().unwrap();
        let (path, _) = downloaded(dir.path(), "x.tbox", &sample());
        let place = tempfile::tempdir().unwrap();
        fs::create_dir(place.path().join("folder")).unwrap();
        fs::write(place.path().join("folder/mine"), "").unwrap();
        let options = ExtractOptions {
            folder: FolderMode::Never,
            ..ExtractOptions::new(place.path())
        };
        open(&path).extract(&options, &Ctx::default()).unwrap();
        for mine in ["folder", "folder/mine"] {
            assert_eq!(OriginMark::of(&place.path().join(mine)), None);
        }
    }

    #[test]
    fn a_nested_archive_is_no_way_around_the_mark() {
        let dir = tempfile::tempdir().unwrap();
        let (path, mark) = downloaded(dir.path(), "x.tbox", &sample());
        let mut outer = open(&path);
        let entry = outer.entries().iter().find(|e| e.path == "inner.tbox");
        let index = entry.unwrap().index;
        let (data, _) = outer.read_to_vec(index, u64::MAX, &Ctx::default()).unwrap();
        let input = Input {
            origin: outer.origin().cloned(),
            ..Input::from_source(Arc::new(data), "inner.tbox")
        };
        let mut inner = TestBox::engine()
            .open_input(input, &OpenOptions::default(), &Ctx::default())
            .unwrap();
        assert_eq!(inner.origin(), Some(&mark));
        let place = tempfile::tempdir().unwrap();
        let options = ExtractOptions::new(place.path());
        inner.extract(&options, &Ctx::default()).unwrap();
        assert_eq!(marked(place.path()), (1, 0));
    }

    #[test]
    fn a_changed_archive_keeps_its_mark() {
        let dir = tempfile::tempdir().unwrap();
        let large = vec![1; 200_000];
        let data = TestBox::build(&[("a", FILE, b"a"), ("b", FILE, &large), ("c", FILE, b"c")]);
        let (path, mark) = downloaded(dir.path(), "x.tbox", &data);
        let ctx = Ctx::default();
        let engine = TestBox::engine();

        let copy = dir.path().join("copy.tbox");
        let request = EditRequest {
            delete: [2].into(),
            output: Some(copy.clone()),
            ..EditRequest::default()
        };
        engine.edit(open(&path), &request, &ctx).unwrap();
        assert_eq!(OriginMark::of(&copy), Some(mark.clone()));
        let request = EditRequest {
            output: None,
            ..request
        };
        engine.edit(open(&path), &request, &ctx).unwrap();
        assert_eq!(OriginMark::of(&path), Some(mark.clone()));

        // One marked part is enough for all of them.
        let request = RepackRequest {
            output: dir.path().join("split.tbox"),
            options: CreateOptions {
                volume_size: Some(70_000),
                ..CreateOptions::default()
            },
            ..RepackRequest::default()
        };
        let report = engine.repack(&mut open(&path), &request, &ctx).unwrap();
        let files = report.summary.files;
        assert!(files.len() > 2);
        for file in &files {
            assert_eq!(OriginMark::of(file), Some(mark.clone()));
            fs::copy(file, dir.path().join("unmarked")).unwrap();
            fs::rename(dir.path().join("unmarked"), file).unwrap();
        }
        assert_eq!(open(&files[0]).origin(), None);
        mark.apply(&files[1]).unwrap();
        assert_eq!(open(&files[0]).origin(), Some(&mark));
    }
}
