use std::{io::Read, path::Path, sync::Arc};

use babydeer_core::{
    Ctx, EntryKind, ErrorCode, Metadata,
    entry::Entry,
    error::Error,
    format::{Input, OpenOptions},
    testing::{Conformance, Rng, mutate},
    time::from_dos,
    writer::{CreateOptions, EntryData, NewEntry, WriteSummary},
};

use super::{engine, fixture, fixture_path, open, read_all, unpack};

fn text(first: &str, hellos: usize) -> Vec<u8> {
    format!("{:26}{first} contents\n{}", "", "hello\n".repeat(hellos)).into_bytes()
}

#[test]
fn cabinets_of_makecab() {
    let empty = ("empty".to_owned(), Vec::new());
    let zeros = ("zero".to_owned(), vec![0; 33000]);
    let first = ("dir1/file1".to_owned(), text("file 1", 3));
    let second = ("dir2/file2".to_owned(), text("file 2", 6));
    let without_zeros = [empty.clone(), first.clone(), second.clone()];
    assert_eq!(unpack("cab/stored.cab"), without_zeros);
    let all = [empty, zeros, first, second];
    assert_eq!(unpack("cab/mszip.cab"), all);
    assert_eq!(unpack("cab/lzx.cab"), all);
}

#[test]
fn what_is_known_about_files() {
    let archive = open(fixture("cab/lzx.cab"), "lzx.cab", false).unwrap();
    assert!(archive.info().solid);
    assert_eq!(archive.format().id, "cab");
    let expected = Entry {
        index: 1,
        path: "zero".to_owned(),
        size: Some(33000),
        method: Some("LZX:18".to_owned()),
        ..Entry::default()
    };
    let mut entry = archive.entries()[1].clone();
    let meta = std::mem::take(&mut entry.meta);
    assert_eq!(entry, expected);
    assert_eq!(meta.dos_attributes, Some(0x20));
    assert_eq!(meta.modified, from_dos(0x0022, 0));

    let archive = open(fixture("cab/stored.cab"), "stored.cab", false).unwrap();
    let entry = &archive.entries()[1];
    assert_eq!(entry.method.as_deref(), Some("Store"));
    assert_eq!(entry.packed_size, entry.size);
}

#[test]
fn kinds_of_lzx_blocks() {
    let letters = ("lzx16.bin".to_owned(), b"AB".repeat(8));
    assert_eq!(unpack("cab/lzx-block.cab"), [letters]);
    let calls = b"\xe8\0\0\0\0\xe8\0\0\0\x80\xe8\xff\xff\xff\x7f\xe8\xff\0\0\0\xe8\x12\x34\x56\x78\xe8\x87\x65\x43\x21";
    assert_eq!(
        unpack("cab/lzx-calls.cab"),
        [("e8.bin".to_owned(), calls.to_vec())]
    );
}

#[test]
fn quantum() {
    let text = "Ten green bottles hanging on the wall, ten green bottles hanging on the wall";
    let bottles = ("bottles.txt".to_owned(), text.into());
    assert_eq!(unpack("cab/quantum.cab"), [bottles]);
}

/// The second byte of the first letter is a backslash.
#[test]
fn japanese_names() {
    let archive = open(fixture("cab/japanese.cab"), "japanese.cab", false).unwrap();
    let names: Vec<_> = archive.entries().iter().map(|e| &e.path[..]).collect();
    assert_eq!(names, ["表だよ/漢字.txt", "表だよ/一覧表.txt"]);
    assert!(archive.entries()[0].raw_path.is_some());
    assert_eq!(archive.info().name_encoding.as_deref(), Some("cp932"));
}

/// The first part names the second one in another case than it has on the disk.
#[test]
fn a_set_opens_from_every_part() {
    for part in [
        "test_read_format_cab_multi.p1.cab",
        "Test_Read_Format_cab_multi.p2.CAB",
    ] {
        let name = format!("cab/{part}");
        assert_eq!(unpack(&name), [("ones".to_owned(), vec![1; 512])], "{part}");
        let path = fixture_path(&name);
        let archive = engine().open(&path, &OpenOptions::default(), &Ctx::default());
        assert_eq!(archive.unwrap().info().volumes.len(), 2);
    }
}

/// A cabinet of a set of stored files. `files` are name, size, position and folder.
fn cabinet(
    number: u16,
    count: u16,
    files: &[(&str, u32, u32, u16)],
    folders: &[&[Record]],
) -> Vec<u8> {
    let mut flags = 0;
    let mut names = Vec::new();
    for (flag, exists, other) in [
        (1, number > 0, number.wrapping_sub(1)),
        (2, number + 1 < count, number + 1),
    ] {
        if exists {
            flags |= flag;
            names.extend(format!("disk{other}.cab\0Disk {other}\0").bytes());
        }
    }
    let mut list = Vec::new();
    for (name, size, offset, folder) in files {
        list.extend(size.to_le_bytes());
        list.extend(offset.to_le_bytes());
        list.extend(folder.to_le_bytes());
        list.extend([0x21, 0x5a, 0, 0, 0x20, 0]);
        list.extend(name.bytes().chain([0]));
    }
    let files_at = 36 + names.len() + 8 * folders.len();
    let mut data = Vec::new();
    let mut heads = Vec::new();
    for records in folders {
        heads.extend(((files_at + list.len() + data.len()) as u32).to_le_bytes());
        heads.extend((records.len() as u16).to_le_bytes());
        heads.extend([0, 0]);
        for (content, unpacked) in *records {
            data.extend([0; 4]);
            data.extend((content.len() as u16).to_le_bytes());
            data.extend(unpacked.to_le_bytes());
            data.extend(content);
        }
    }
    let mut cabinet = b"MSCF\0\0\0\0".to_vec();
    let size = files_at + list.len() + data.len();
    cabinet.extend((size as u32).to_le_bytes());
    cabinet.extend([0; 4]);
    cabinet.extend((files_at as u32).to_le_bytes());
    cabinet.extend([0, 0, 0, 0, 3, 1]);
    for number in [folders.len() as u16, files.len() as u16, flags, 77, number] {
        cabinet.extend(number.to_le_bytes());
    }
    [cabinet, names, heads, list, data].concat()
}

/// Data, and its length without the parts in other cabinets, which is 0 if there is one more.
type Record = (Vec<u8>, u16);

/// Three cabinets: `long` is in all of them, `first` and `last` only in one.
fn write_set(folder: &Path) {
    const LONG: u32 = 32768 + 100;
    let record = |byte: u8, len: usize, unpacked: u16| (vec![byte; len], unpacked);
    let mut first = record(1, 10, 32768);
    first.0.resize(32768, 2);
    let parts = [
        cabinet(
            0,
            3,
            &[("first", 10, 0, 0), ("long", LONG, 10, 0xfffe)],
            &[&[first, record(3, 50, 0)]],
        ),
        cabinet(1, 3, &[("long", LONG, 10, 0xffff)], &[&[record(4, 30, 0)]]),
        cabinet(
            2,
            3,
            &[("long", LONG, 10, 0xfffd), ("last", 5, 0, 1)],
            &[&[record(5, 30, 110)], &[record(6, 5, 5)]],
        ),
    ];
    for (number, part) in parts.iter().enumerate() {
        std::fs::write(folder.join(format!("disk{number}.cab")), part).unwrap();
    }
}

#[test]
fn a_file_in_three_cabinets() {
    let folder = tempfile::tempdir().unwrap();
    write_set(folder.path());
    for number in 0..3 {
        let path = folder.path().join(format!("disk{number}.cab"));
        let mut archive = engine()
            .open(&path, &OpenOptions::default(), &Ctx::default())
            .unwrap();
        let all = read_all(&mut archive);
        let names: Vec<_> = all.iter().map(|(entry, _)| &entry.path[..]).collect();
        assert_eq!(names, ["first", "long", "last"]);
        let long = all[1].1.as_ref().unwrap();
        let mut expected = vec![2; 32758];
        expected.extend([[3; 50].as_slice(), &[4; 30], &[5; 30]].concat());
        assert!(*long == expected);
        assert_eq!(all[2].1.as_ref().unwrap(), &[6; 5]);
    }
}

#[test]
fn a_missing_cabinet_affects_only_its_files() {
    let folder = tempfile::tempdir().unwrap();
    write_set(folder.path());
    std::fs::remove_file(folder.path().join("disk1.cab")).unwrap();
    let missing = |result: &Result<Vec<u8>, Error>| {
        let error = result.as_ref().unwrap_err();
        assert_eq!(error.code(), ErrorCode::MissingVolume);
        assert!(error.message().contains("disk1.cab"), "{error}");
    };
    let read = |name: &str| {
        let ctx = Ctx::default();
        let path = folder.path().join(name);
        let mut archive = engine().open(&path, &OpenOptions::default(), &ctx).unwrap();
        assert_eq!(ctx.warnings()[0].code, "missing_volume");
        read_all(&mut archive)
    };
    let all = read("disk0.cab");
    assert_eq!(all[0].1.as_ref().unwrap(), &[1; 10]);
    missing(&all[1].1);
    let all = read("disk2.cab");
    missing(&all[0].1);
    assert_eq!(all[1].1.as_ref().unwrap(), &[6; 5]);
}

/// Some programs begin to count with 1 even if there is no set.
#[test]
fn a_single_cabinet_with_a_number() {
    let mut data = cabinet(0, 1, &[("a", 3, 0, 0)], &[&[(b"abc".to_vec(), 3)]]);
    data[34] = 1;
    let ctx = Ctx::default();
    let input = Input::from_source(Arc::new(data), "x.cab");
    engine()
        .open_input(input, &OpenOptions::default(), &ctx)
        .unwrap();
    assert_eq!(ctx.warnings(), []);
}

/// Installers store a file once that they need at several places.
#[test]
fn files_can_share_data() {
    let content: Vec<u8> = (0..100).collect();
    let files = [
        ("a", 60, 10, 0),
        ("b", 60, 10, 0),
        ("c", 20, 30, 0),
        ("d", 30, 70, 0),
    ];
    let data = cabinet(0, 1, &files, &[&[(content.clone(), 100)]]);
    let all = read_all(&mut open(data, "shared.cab", false).unwrap());
    let expected = [10..70, 10..70, 30..50, 70..100];
    for ((_, data), range) in all.iter().zip(expected) {
        assert_eq!(data.as_ref().unwrap(), &content[range]);
    }
}

#[test]
fn damage() {
    // One of the last bytes belongs to the last file.
    let mut data = fixture("cab/stored.cab");
    let last = data.len() - 3;
    data[last] ^= 1;
    let all = read_all(&mut open(data, "stored.cab", false).unwrap());
    let error = all[2].1.as_ref().unwrap_err();
    assert_eq!(error.code(), ErrorCode::ChecksumMismatch);

    let mut data = fixture("cab/mszip.cab");
    data.truncate(data.len() - 20);
    let all = read_all(&mut open(data.clone(), "mszip.cab", false).unwrap());
    let error = all[3].1.as_ref().unwrap_err();
    assert_eq!(error.code(), ErrorCode::Truncated);

    data.truncate(100);
    let error = open(data.clone(), "mszip.cab", false).err().unwrap();
    assert_eq!(error.code(), ErrorCode::Truncated);
    let archive = open(data, "mszip.cab", true).unwrap();
    assert!(archive.info().damaged && !archive.entries().is_empty());
}

fn without_checksums(mut cabinet: Vec<u8>) -> Vec<u8> {
    let number = |data: &[u8], at: usize, len: usize| {
        let bytes = data[at..at + len].iter().rev();
        bytes.fold(0, |n, byte| n << 8 | usize::from(*byte))
    };
    assert_eq!(cabinet[30], 0, "there is something in front of the folders");
    for folder in 0..number(&cabinet, 26, 2) {
        let mut at = number(&cabinet, 36 + 8 * folder, 4);
        for _ in 0..number(&cabinet, 40 + 8 * folder, 2) {
            cabinet[at..at + 4].fill(0);
            at += 8 + number(&cabinet, at + 4, 2);
        }
    }
    cabinet
}

#[test]
fn hostile_input() {
    for name in [
        "stored",
        "mszip",
        "lzx",
        "lzx-block",
        "lzx-calls",
        "quantum",
        "japanese",
    ] {
        let name = format!("cab/{name}.cab");
        let data = fixture(&name);
        mutate(&engine(), &data, &name, 300);
        // Without checksums the damage gets through to the decoders.
        mutate(&engine(), &without_checksums(data), &name, 300);
    }
}

#[test]
fn conformance() {
    let handlers = babydeer_packages::handlers();
    Conformance::new(handlers[0].clone(), "cab").all(300);
}

fn create(method: &str, entries: Vec<NewEntry<'_>>, ctx: &Ctx) -> (Vec<u8>, WriteSummary) {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("x.cab");
    let options = CreateOptions {
        method: Some(method.to_owned()),
        ..CreateOptions::default()
    };
    let engine = engine();
    let mut writer = engine
        .create(&path, Some("cab"), &options, false, ctx)
        .unwrap();
    for entry in entries {
        writer.add(entry, ctx).unwrap();
    }
    let summary = writer.finish(ctx).unwrap();
    (std::fs::read(path).unwrap(), summary)
}

fn new<'a>(path: &str, data: EntryData<'a>) -> NewEntry<'a> {
    NewEntry {
        path: path.to_owned(),
        meta: Metadata::default(),
        data,
    }
}

#[test]
fn several_folders() {
    let mut rng = Rng(1);
    let large = rng.text(20 << 20);
    let entries = vec![
        new("empty", EntryData::Empty),
        new("large", EntryData::Bytes(large.clone())),
        new("later", EntryData::Bytes(b"later".to_vec())),
        new("last", EntryData::Empty),
    ];
    let (cabinet, _) = create("mszip", entries, &Ctx::default());
    let mut archive = open(cabinet, "x.cab", false).unwrap();
    let reader = archive.reader();
    let blocks: Vec<usize> = (0..4).map(|index| reader.block(index)).collect();
    assert!(blocks[1] == blocks[0] && blocks[1] != blocks[2] && blocks[2] == blocks[3]);
    let all = read_all(&mut archive);
    assert!(all[1].1.as_ref().unwrap() == &large);
    assert_eq!(all[2].1.as_ref().unwrap(), b"later");
}

/// Fails after some bytes.
struct Broken(usize);

impl Read for Broken {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let len = buf.len().min(self.0);
        if len == 0 {
            return Err(std::io::Error::other("no more"));
        }
        buf[..len].fill(7);
        self.0 -= len;
        Ok(len)
    }
}

#[test]
fn files_that_cannot_be_read() {
    let ctx = Ctx::default();
    let (mut short, mut long) = (Broken(1000), Broken(3 << 20));
    let stream = |path, reader, size| {
        let data = EntryData::Stream {
            reader,
            size: Some(size),
        };
        NewEntry {
            path: String::from(path),
            meta: Metadata::default(),
            data,
        }
    };
    let entries = vec![
        stream("short", &mut short, 5000),
        new("empty", EntryData::Empty),
        new("a", EntryData::Bytes(vec![1; 10])),
        stream("long", &mut long, 5 << 20),
        new("b", EntryData::Bytes(vec![2; 10])),
    ];
    let (cabinet, summary) = create("store", entries, &ctx);
    let failures: Vec<&str> = summary.failures.iter().map(|f| &f.path[..]).collect();
    assert_eq!((failures, summary.entries), (vec!["short", "long"], 3));
    let all = read_all(&mut open(cabinet, "x.cab", false).unwrap());
    // The one that had been written in part already has to stay.
    let names: Vec<&str> = all.iter().map(|(entry, _)| &entry.path[..]).collect();
    assert_eq!(names, ["empty", "a", "long", "b"]);
    assert_eq!(all[3].1.as_ref().unwrap(), &[2; 10]);
}

#[test]
fn what_cabinets_cannot_hold() {
    let ctx = Ctx::default();
    let folder = |path: &str| {
        let mut entry = new(path, EntryData::Empty);
        entry.meta.kind = EntryKind::Directory;
        entry
    };
    let entries = vec![
        folder("full"),
        new("full/a\\b", EntryData::Empty),
        folder("empty"),
    ];
    let (cabinet, _) = create("mszip", entries, &ctx);
    let archive = open(cabinet, "x.cab", false).unwrap();
    assert_eq!(archive.entries()[0].path, "full/a_b");
    let warnings = ctx.warnings().into_iter().map(|w| (w.code, w.entry));
    let mut warnings: Vec<_> = warnings
        .map(|(code, entry)| (code, entry.unwrap()))
        .collect();
    warnings.sort();
    let expected = [
        ("name_changed", "full/a\\b"),
        ("skipped_empty_folder", "empty"),
    ];
    assert!(warnings.iter().map(|(a, b)| (&a[..], &b[..])).eq(expected));
}
