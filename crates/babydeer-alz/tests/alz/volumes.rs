//! Archives that consist of several files.

use std::fs;

use babydeer_core::{
    testing::Rng,
    writer::{CreateOptions, EntryData, NewEntry, WriteSummary},
};

use super::*;

const VOLUME_SIZE: u64 = 64 << 10;
/// Room for data in a volume of this size.
const CAPACITY: usize = VOLUME_SIZE as usize - 24;

fn copy_fixtures(names: &[&str], dir: &Path) {
    for name in names {
        fs::copy(fixture(&format!("own/{name}")), dir.join(name)).unwrap();
    }
}

#[test]
fn any_part_opens_the_whole_set() {
    for name in ["split.alz", "split.a00", "split.a01"] {
        let mut archive = open(&fixture(&format!("own/{name}")));
        let volumes: Vec<_> = archive.info().volumes;
        let names = volumes.iter().map(|v| v.file_name().unwrap());
        assert!(names.eq(["split.alz", "split.a00", "split.a01"]));
        let found = read_all(&mut archive);
        let sizes = found.iter().map(|(_, c)| c.as_ref().unwrap().len());
        assert!(sizes.eq([60, 50]));
    }
    for name in ["nudged", "carried"] {
        let mut archive = open(&fixture(&format!("own/{name}.a00")));
        assert!(read_all(&mut archive).iter().all(|(_, c)| c.is_ok()));
    }
}

#[test]
fn names_in_capital_letters() {
    let dir = tempfile::tempdir().unwrap();
    for (from, to) in [("alz", "ALZ"), ("a00", "A00"), ("a01", "A01")] {
        let from = fixture(&format!("own/split.{from}"));
        fs::copy(from, dir.path().join(format!("OLD.{to}"))).unwrap();
    }
    for name in ["OLD.ALZ", "OLD.A01"] {
        let mut archive = open(&dir.path().join(name));
        assert_eq!(archive.info().volumes.len(), 3);
        assert!(read_all(&mut archive).iter().all(|(_, c)| c.is_ok()));
    }
}

#[test]
fn a_missing_volume_is_named() {
    let dir = tempfile::tempdir().unwrap();
    copy_fixtures(&["split.alz", "split.a01"], dir.path());
    let first = dir.path().join("split.alz");
    let e = try_open(&first, &OpenOptions::default()).unwrap_err();
    assert_eq!(e.code(), ErrorCode::MissingVolume);
    assert_eq!(e.path(), Some(&*dir.path().join("split.a00")));

    let mut archive = try_open(&first, &lenient()).unwrap();
    assert!(archive.info().damaged);
    assert!(read_all(&mut archive).iter().any(|(_, c)| c.is_err()));
}

#[test]
fn parts_of_another_archive_are_noticed() {
    let dir = tempfile::tempdir().unwrap();
    copy_fixtures(&["split.alz", "split.a01"], dir.path());
    fs::copy(fixture("own/split.a01"), dir.path().join("split.a00")).unwrap();
    let e = try_open(&dir.path().join("split.alz"), &OpenOptions::default()).unwrap_err();
    assert_eq!(e.code(), ErrorCode::MissingVolume);
    assert_eq!(e.path(), Some(&*dir.path().join("split.a00")));
}

#[test]
fn an_unrelated_volume_next_to_a_complete_archive_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    copy_fixtures(&["split.a00", "split.a01"], dir.path());
    fs::copy(fixture("alzip/bzip2.alz"), dir.path().join("split.alz")).unwrap();
    let mut archive = open(&dir.path().join("split.alz"));
    assert_eq!(archive.info().volumes.len(), 1);
    assert_eq!(read_all(&mut archive).len(), 2);
}

/// Write files into volumes of 64 KiB.
fn write_split(dir: &Path, files: &[(String, Vec<u8>)], options: CreateOptions) -> WriteSummary {
    let options = CreateOptions {
        volume_size: Some(VOLUME_SIZE),
        ..options
    };
    let ctx = Ctx::builder().threads(2).build();
    let path = dir.join("x.alz");
    let mut writer = engine().create(&path, None, &options, true, &ctx).unwrap();
    for (path, data) in files {
        let entry = NewEntry {
            path: path.clone(),
            meta: babydeer_core::Metadata::default(),
            data: EntryData::Bytes(data.clone()),
        };
        writer.add(entry, &ctx).unwrap();
    }
    writer.finish(&ctx).unwrap()
}

/// Read the volumes the simple way, and check that no member and no data of a
/// member begins together with a volume, because `unalz` cannot cope with that.
fn check_cuts(files: &[PathBuf], what: &str) {
    let mut stream = Vec::new();
    let mut cuts = Vec::new();
    for (index, file) in files.iter().enumerate() {
        let data = fs::read(file).unwrap();
        assert!(data.len() as u64 <= VOLUME_SIZE);
        assert_eq!(data[..4], *b"ALZ\x01");
        assert_eq!(usize::from(data[6]), index);
        let (rest, trailer) = data.split_at(data.len() - 16);
        assert_eq!(trailer[..4], *b"CLZ\x01");
        let last = index + 1 == files.len();
        assert_eq!(trailer[15], if last { 2 } else { 3 });
        if index > 0 {
            cuts.push(stream.len());
            assert!(!rest[8..].is_empty(), "{what}: an empty volume");
        }
        stream.extend_from_slice(&rest[8..]);
    }
    let mut at = 0;
    while at < stream.len() {
        assert!(!cuts.contains(&at), "{what}: a cut in front of a member");
        assert_eq!(stream[at..at + 4], *b"BLZ\x01");
        let name = usize::from(u16::from_le_bytes([stream[at + 4], stream[at + 5]]));
        let descriptor = stream[at + 11];
        let width = usize::from(descriptor >> 4);
        if width == 0 {
            at += 13 + name;
            continue;
        }
        let size = stream[at + 19..at + 19 + width].iter().rev();
        let size = size.fold(0, |size, &byte| size << 8 | usize::from(byte));
        let cipher = if descriptor & 1 == 1 { 12 } else { 0 };
        let data = at + 19 + 2 * width + name + cipher;
        assert!(!cuts.contains(&data), "{what}: a cut in front of the data");
        at = data + size;
    }
}

#[test]
fn volumes_are_never_cut_where_unalz_gets_lost() {
    // What the first file leaves of the first volume, so that every byte of what
    // follows comes to lie at the boundary once.
    let check = |left: usize| {
        let mut rng = Rng(left as u64);
        for (password, sizes) in [
            (None, [0, 0, 1, 0]),
            (None, [1, 1, 2, 1]),
            (None, [5, 0, 1, 30]),
            (Some(Password::new("pw")), [1, 3, 0, 1]),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let mut files = vec![("0".to_owned(), rng.bytes(CAPACITY - 24 - left))];
            for (i, &size) in sizes.iter().enumerate() {
                files.push((format!("{}", i + 1), rng.bytes(size)));
            }
            files.push(("last".to_owned(), rng.bytes(100)));
            let options = CreateOptions {
                level: 0,
                password: password.clone(),
                ..CreateOptions::default()
            };
            let summary = write_split(dir.path(), &files, options);
            check_cuts(&summary.files, &format!("{left} bytes left, {sizes:?}"));
            let mut archive = try_open(&summary.files[0], &with_password("pw")).unwrap();
            let found = read_all(&mut archive);
            for ((_, data), (path, content)) in files.iter().zip(found) {
                assert!(
                    content.as_ref() == Ok(data),
                    "{path} with {left} bytes left"
                );
            }
        }
    };
    // Most of the time is spent waiting for the disk.
    std::thread::scope(|scope| {
        for first in 0..8 {
            scope.spawn(move || (first..130).step_by(8).for_each(check));
        }
    });
}

#[test]
fn large_files_are_cut_well_too() {
    let mut rng = Rng(6);
    let mut large = rng.bytes(9 << 20);
    for i in 0..4 {
        let dir = tempfile::tempdir().unwrap();
        large.extend(rng.bytes(i));
        let files = [
            ("large.bin".to_owned(), large.clone()),
            ("empty".to_owned(), Vec::new()),
            ("text".to_owned(), rng.text(200_000)),
        ];
        let summary = write_split(dir.path(), &files, CreateOptions::default());
        check_cuts(&summary.files, "large");
        let found = read_all(&mut open(&summary.files[2]));
        assert!(
            found
                .iter()
                .zip(&files)
                .all(|(a, b)| a.1.as_ref() == Ok(&b.1))
        );
    }
}

#[test]
fn there_are_never_more_volumes_than_alzip_can_read() {
    let dir = tempfile::tempdir().unwrap();
    // A byte more than what 2,600 volumes hold in addition to the header.
    let size = 2600 * CAPACITY as u64 - (19 + 2 * 4 + 5) + 1;
    let mut zeros = std::io::repeat(0).take(size);
    let options = CreateOptions {
        level: 0,
        volume_size: Some(VOLUME_SIZE),
        ..CreateOptions::default()
    };
    let path = dir.path().join("x.alz");
    let write = |data| {
        let ctx = Ctx::default();
        let mut writer = engine().create(&path, None, &options, true, &ctx)?;
        let entry = NewEntry {
            path: "zeros".to_owned(),
            meta: babydeer_core::Metadata::default(),
            data,
        };
        writer.add(entry, &ctx)?;
        writer.finish(&ctx)
    };
    let data = EntryData::Stream {
        reader: &mut zeros,
        size: Some(size),
    };
    assert_eq!(write(data).unwrap_err().code(), ErrorCode::LimitExceeded);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn many_volumes_are_warned_about() {
    let dir = tempfile::tempdir().unwrap();
    let options = CreateOptions {
        level: 0,
        volume_size: Some(VOLUME_SIZE),
        ..CreateOptions::default()
    };
    let ctx = Ctx::default();
    let path = dir.path().join("x.alz");
    let mut writer = engine().create(&path, None, &options, true, &ctx).unwrap();
    let entry = NewEntry {
        path: "zeros".to_owned(),
        meta: babydeer_core::Metadata::default(),
        data: EntryData::Bytes(vec![0; 300 * CAPACITY]),
    };
    writer.add(entry, &ctx).unwrap();
    let summary = writer.finish(&ctx).unwrap();
    assert_eq!(summary.files.len(), 301);
    assert_eq!(ctx.warnings()[0].code, "many_volumes");
    // The last one has a name that is hard to guess.
    assert!(summary.files[300].ends_with("x.c99"));
    let mut archive = open(&summary.files[300]);
    let info = archive.info();
    assert_eq!(info.volumes.len(), 301);
    let content = read_all(&mut archive).remove(0).1.unwrap();
    assert!(content.len() == 300 * CAPACITY && content.iter().all(|&b| b == 0));
}
