use std::{fs, path::Path};

use babydeer_core::{
    Ctx, Entry, ErrorCode, Limits, Metadata,
    engine::Archive,
    format::{Input, OpenOptions},
    reader::Selection,
    testing::{Conformance, damaged},
    writer::{CreateOptions, EntryData, NewEntry},
};

use crate::helpers::{
    contents, engine, fixture, lenient, mutate, open, open_fixture, password, read,
};

/// The files that most fixtures were made from: size, CRC-32 and Unix mode.
const TREE: [(&str, usize, u32, u32); 5] = [
    ("tree/empty", 0, 0, 0o644),
    ("tree/hello.txt", 2600, 0x20132ade, 0o640),
    ("tree/noise.bin", 700, 0x5d87e02e, 0o644),
    ("tree/prog.exe", 6000, 0xdb159c17, 0o755),
    ("tree/sub/한글.txt", 205, 0x0642fc55, 0o644),
];
const FOLDERS: [&str; 3] = ["tree", "tree/sub", "tree/sub/empty dir"];

const FIXTURES: [&str; 14] = [
    "encrypted",
    "hello-0",
    "hello-3",
    "index",
    "method-1",
    "method-2",
    "method-3",
    "method-5",
    "part001",
    "prog-1",
    "prog-2",
    "prog-3",
    "streaming",
    "versions",
];

fn path(name: &str) -> String {
    format!("zpaq/{name}.zpaq")
}

fn assert_is_tree(archive: &mut Archive) {
    for entry in archive.entries() {
        let time = entry.meta.modified.map(|t| t.as_second());
        assert_eq!(time, Some(1_700_000_001), "{}", entry.path);
        let mode = TREE.iter().find(|(path, ..)| *path == entry.path);
        let mode = mode.map_or(0o755, |(.., mode)| *mode);
        assert_eq!(entry.meta.unix_mode, Some(mode), "{}", entry.path);
    }
    let kind = |entry: &Entry| entry.meta.kind.is_dir();
    let folders: Vec<_> = archive.entries().iter().filter(|e| kind(e)).collect();
    if archive.info().variant.as_deref() != Some("streaming") {
        let folders: Vec<_> = folders.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(folders, FOLDERS);
    }
    let mut files = contents(archive);
    files.retain(|(path, ..)| !FOLDERS.contains(&path.as_str()));
    files.sort();
    let expected = TREE.map(|(path, size, crc, _)| (path.to_owned(), size, crc));
    assert_eq!(files, expected);
}

#[test]
fn methods_of_zpaq_are_unpacked() {
    for (name, method) in [
        ("method-1", "LZ77"),
        ("method-2", "LZ77"),
        ("method-3", "LZ77 CM"),
        ("method-5", "CM"),
        ("streaming", "BWT CM"),
    ] {
        let mut archive = open_fixture(&path(name));
        let info = archive.info();
        assert!(!info.damaged && !info.encrypted && info.sfx_offset == 0);
        let mut files = archive.entries().iter().filter(|e| e.is_file());
        assert!(
            files.all(|e| e.method.as_deref() == Some(method)),
            "{name}: {:?}",
            archive.entries()
        );
        assert_is_tree(&mut archive);
    }
}

#[test]
fn passwords_are_checked() {
    let data = fixture(&path("encrypted"));
    let mut archive = open(data.clone(), "x.zpaq", &password("secret")).unwrap();
    assert!(archive.info().encrypted && archive.info().names_encrypted);
    assert!(archive.entries().iter().all(|e| e.encrypted));
    assert_is_tree(&mut archive);
    for (options, code) in [
        (password("Secret"), ErrorCode::WrongPassword),
        (OpenOptions::default(), ErrorCode::PasswordRequired),
    ] {
        let error = open(data.clone(), "x.zpaq", &options).unwrap_err();
        assert_eq!(error.code(), code);
    }
}

#[test]
fn only_the_latest_version_is_listed() {
    let mut archive = open_fixture(&path("versions"));
    assert_eq!(
        archive.info().variant.as_deref(),
        Some("journaling, 3 versions")
    );
    let mut found = contents(&mut archive);
    found.retain(|(_, size, _)| *size > 0);
    found.sort();
    assert_eq!(
        found.iter().map(|(p, n, _)| (&**p, *n)).collect::<Vec<_>>(),
        [
            ("one/hello.txt", 2605),
            ("one/renamed.bin", 700),
            ("one/sub/한글.txt", 205)
        ]
    );
    // It was only moved, so its data is in the first update.
    assert_eq!(found[1].2, 0x5d87e02e);
}

#[test]
fn an_archive_continues_in_numbered_files() {
    let folder = tempfile::tempdir().unwrap();
    let parts = ["part001", "part002"].map(|name| {
        let file = folder.path().join(format!("{name}.zpaq"));
        fs::write(&file, fixture(&path(name))).unwrap();
        file
    });
    let open = |path: &Path| {
        let options = OpenOptions::default();
        engine().open(path, &options, &Ctx::default()).unwrap()
    };
    for part in &parts {
        let mut archive = open(part);
        assert_eq!(archive.info().volumes, parts);
        let mut found = contents(&mut archive);
        found.sort();
        let expected = [1, 3].map(|i| (TREE[i].0.to_owned(), TREE[i].1, TREE[i].2));
        assert_eq!(found, expected);
    }
    // The first one is complete without the second.
    fs::remove_file(&parts[1]).unwrap();
    assert_eq!(contents(&mut open(&parts[0])).len(), 1);
    // A file that has nothing to do with it does no harm.
    fs::write(&parts[1], fixture(&path("method-1"))).unwrap();
    assert_eq!(contents(&mut open(&parts[0])).len(), 1);
    assert_is_tree(&mut open(&parts[1]));
}

/// Without the password nobody can tell whether numbered files belong together.
#[test]
fn encrypted_archives_continue_only_in_their_own_files() {
    let folder = tempfile::tempdir().unwrap();
    let files = ["key1", "key2"].map(|name| {
        let file = folder.path().join(format!("{name}.zpaq"));
        fs::write(&file, fixture(&path(name))).unwrap();
        file
    });
    let [one, two] = &files;
    let open = |path: &Path| engine().open(path, &password("secret"), &Ctx::default());
    for part in &files {
        let mut archive = open(part).unwrap();
        assert_eq!(archive.info().volumes, files);
        let mut found = contents(&mut archive);
        found.sort();
        let expected = [1, 3].map(|i| (TREE[i].0.to_owned(), TREE[i].1, TREE[i].2));
        assert_eq!(found, expected);
    }
    // Another archive with the same password.
    fs::write(two, fixture(&path("encrypted"))).unwrap();
    assert_eq!(contents(&mut open(one).unwrap()).len(), 1);
    let mut other = open(two).unwrap();
    assert_eq!(other.info().volumes, std::slice::from_ref(two));
    assert_is_tree(&mut other);
    // A part that has lost the first one.
    fs::write(two, fixture(&path("key2"))).unwrap();
    fs::remove_file(one).unwrap();
    assert_eq!(open(two).unwrap_err().code(), ErrorCode::WrongPassword);
}

#[test]
fn a_missing_earlier_part_is_named_as_such() {
    let mut archive = open_fixture(&path("part002"));
    for (entry, data) in read(&mut archive, &Selection::All) {
        match entry.path.as_str() {
            "tree/hello.txt" => {
                assert_eq!(data.unwrap_err().code(), ErrorCode::MissingVolume);
            }
            _ => assert!(data.is_ok(), "{}", entry.path),
        }
    }
}

#[test]
fn an_index_without_data_is_listed() {
    let mut archive = open_fixture(&path("index"));
    for (entry, data) in read(&mut archive, &Selection::All) {
        match entry.size {
            Some(0) => assert!(data.unwrap().is_empty()),
            _ => assert_eq!(data.unwrap_err().code(), ErrorCode::MissingVolume),
        }
    }
    assert_eq!(archive.entries().len(), TREE.len() + FOLDERS.len());
}

#[test]
fn archives_behind_a_program_are_found() {
    let mut data = b"MZ".to_vec();
    data.extend([7; 5000]);
    data.extend(fixture(&path("method-1")));
    let mut archive = open(data, "setup.exe", &OpenOptions::default()).unwrap();
    assert_eq!(archive.info().sfx_offset, 5002);
    assert_is_tree(&mut archive);
}

/// Where the name of a journaling block of this type and number is.
fn find_block(data: &[u8], kind: char, number: u32) -> usize {
    let tail = format!("{kind}{number:010}\0");
    let mut names = data.windows(tail.len());
    names.position(|w| w == tail.as_bytes()).unwrap() - 17
}

#[test]
fn damage_is_contained() {
    // The second update consists of this block.
    let mut data = fixture(&path("versions"));
    let at = find_block(&data, 'd', 6) + 200;
    data[at] ^= 0x55;
    let mut archive = open(data.clone(), "x.zpaq", &OpenOptions::default()).unwrap();
    for (entry, data) in read(&mut archive, &Selection::All) {
        if entry.path == "one/hello.txt" {
            let code = data.unwrap_err().code();
            assert!(matches!(
                code,
                ErrorCode::ChecksumMismatch | ErrorCode::Corrupt | ErrorCode::Truncated
            ));
        } else {
            assert!(data.is_ok(), "{}", entry.path);
        }
    }
}

#[test]
fn damaged_archives_are_read_if_asked_for() {
    let original = fixture(&path("versions"));
    let strict = |data: &[u8]| {
        let result = open(data.to_vec(), "x.zpaq", &OpenOptions::default());
        result.map(|_| ()).unwrap_err().code()
    };
    let recover = |data: &[u8]| {
        let mut archive = open(data.to_vec(), "x.zpaq", &lenient()).unwrap();
        assert!(archive.info().damaged);
        let mut good = read(&mut archive, &Selection::All);
        good.retain(|(entry, data)| entry.is_file() && data.is_ok());
        let mut good: Vec<_> = good.into_iter().map(|(entry, _)| entry.path).collect();
        good.sort();
        good
    };

    // The end is missing: what the last update changed.
    let cut = &original[..find_block(&original, 'c', 7) + 40];
    assert_eq!(strict(cut), ErrorCode::Truncated);
    let expected = [
        "one/hello.txt",
        "one/prog.exe",
        "one/renamed.bin",
        "one/sub/한글.txt",
    ];
    assert_eq!(recover(cut), expected);

    // The table of the data blocks of the first update is destroyed. Data blocks
    // have a copy of it.
    let mut data = original.clone();
    let at = find_block(&original, 'h', 1);
    data[at..at + 60].fill(0);
    assert_eq!(strict(&data), ErrorCode::Corrupt);
    let expected = ["one/hello.txt", "one/renamed.bin", "one/sub/한글.txt"];
    assert_eq!(recover(&data), expected);

    // Something is missing in the middle.
    let mut data = original.clone();
    data.drain(at + 40..at + 52);
    strict(&data);
    assert_eq!(recover(&data), expected);
}

/// A block with one segment that needs `1 << bits` numbers of 4 bytes for its model.
fn demanding_block(name: &str, bits: u8) -> Vec<u8> {
    let mut data = b"\x37\x6b\x53\x74\xa0\x31\x83\xd3\x8c\xb2\x28\xb0\xd3zPQ".to_vec();
    let header = [0, 0, 0, 0, 1, 2, bits, 255, 0, 56, 0];
    data.extend([1, 1, header.len() as u8, 0]);
    data.extend(header);
    data.push(1);
    data.extend(name.as_bytes());
    data.extend(b"\x008 jDC\x01\0\0");
    data.extend([1, 2, 3, 4, 5, 6, 7, 8, 9, 0, 0, 0, 0, 254, 255]);
    data
}

#[test]
fn the_index_cannot_ask_for_more_memory_than_allowed() {
    let limits = Limits {
        max_decoder_memory: Some(16 << 20),
        ..Limits::default()
    };
    let ctx = Ctx::builder().limits(limits).build();
    let data = demanding_block("jDC20240101000000c0000000001", 24);
    let input = Input::from_source(std::sync::Arc::new(data), "x.zpaq");
    let result = engine().open_input(input, &OpenOptions::default(), &ctx);
    assert_eq!(result.unwrap_err().code(), ErrorCode::LimitExceeded);
}

/// Sets all dates in the names of blocks to zero.
fn without_dates(mut data: Vec<u8>) -> Vec<u8> {
    let names: Vec<usize> = data
        .windows(3)
        .enumerate()
        .filter(|(_, w)| w == b"jDC")
        .map(|(i, _)| i + 3)
        .collect();
    for at in names {
        if let Some(date) = data.get_mut(at..at + 14)
            && date.iter().all(u8::is_ascii_digit)
        {
            date.fill(b'0');
        }
    }
    data
}

#[test]
fn archives_are_the_same_as_those_of_zpaq() {
    let folder = tempfile::tempdir().unwrap();
    for (name, level) in [
        ("hello-0", 0),
        ("prog-1", 1),
        ("prog-2", 5),
        ("prog-3", 9),
        ("hello-3", 9),
    ] {
        let original = fixture(&path(name));
        let mut archive = open(original.clone(), "x.zpaq", &OpenOptions::default()).unwrap();
        let entry = archive.entries()[0].clone();
        let (content, _) = archive.read_to_vec(0, 1 << 20, &Ctx::default()).unwrap();

        let ours = folder.path().join(format!("{name}.zpaq"));
        let options = CreateOptions {
            level,
            ..CreateOptions::default()
        };
        let ctx = Ctx::default();
        let engine = engine();
        let mut writer = engine.create(&ours, None, &options, false, &ctx).unwrap();
        let new = NewEntry {
            path: entry.path,
            meta: entry.meta,
            data: EntryData::Bytes(content),
        };
        writer.add(new, &ctx).unwrap();
        writer.finish(&ctx).unwrap();
        assert!(
            without_dates(fs::read(&ours).unwrap()) == without_dates(original),
            "{name}"
        );
    }
}

#[test]
fn unusual_dates_are_announced() {
    let folder = tempfile::tempdir().unwrap();
    let archive = folder.path().join("x.zpaq");
    let ctx = Ctx::default();
    let engine = engine();
    let options = CreateOptions::default();
    let mut writer = engine
        .create(&archive, None, &options, false, &ctx)
        .unwrap();
    for (name, date) in [
        ("old", "1601-01-01T00:00:00Z"),
        ("moon", "1969-07-20T20:17:40.5Z"),
        ("new", "2999-12-31T00:00:00Z"),
    ] {
        let new = NewEntry {
            path: name.into(),
            meta: Metadata {
                modified: Some(date.parse().unwrap()),
                ..Metadata::default()
            },
            data: EntryData::Empty,
        };
        writer.add(new, &ctx).unwrap();
    }
    writer.finish(&ctx).unwrap();
    let warnings = ctx.warnings();
    let warnings: Vec<_> = warnings
        .iter()
        .map(|w| (w.code, w.entry.as_deref()))
        .collect();
    assert_eq!(warnings, [("time_changed", Some("old"))]);
}

#[test]
fn damaged_input_does_no_harm() {
    for name in FIXTURES {
        mutate(&path(name), 60);
    }
}

#[test]
fn wrong_sizes_in_streaming_archives_are_noticed() {
    let data = fixture(&path("streaming"));
    // The comment of a file starts with its size.
    let at = |name: &str| {
        let start = data.windows(name.len()).position(|w| w == name.as_bytes());
        start.unwrap() + name.len()
    };
    let replace = |at: usize, len: usize, text: &str| {
        [&data[..at], text.as_bytes(), &data[at + len..]].concat()
    };
    let (empty, hello) = (at("tree/empty\0"), at("tree/hello.txt\0"));
    assert_eq!((data[empty], &data[hello..hello + 4]), (b'0', &b"2600"[..]));
    for (data, name) in [
        (replace(empty, 1, "231114221321"), "tree/empty"),
        (replace(hello, 4, "0"), "tree/hello.txt"),
        (replace(hello, 4, "2601"), "tree/hello.txt"),
    ] {
        let mut archive = open(data, "x.zpaq", &OpenOptions::default()).unwrap();
        let all = read(&mut archive, &Selection::All);
        let (_, content) = all.into_iter().find(|(e, _)| e.path == name).unwrap();
        assert!(content.is_err(), "{name}");
    }
}

/// A block that is not compressed, with one segment.
fn plain_block(kind: char, number: u32, content: &[u8]) -> Vec<u8> {
    let mut data = b"\x37\x6b\x53\x74\xa0\x31\x83\xd3\x8c\xb2\x28\xb0\xd3zPQ".to_vec();
    data.extend([2, 1, 7, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
    data.extend(format!("jDC20240101000000{kind}{number:010}\0").as_bytes());
    data.extend(format!("{} jDC\x01\0\0", content.len()).as_bytes());
    data.extend((content.len() as u32 + 1).to_be_bytes());
    data.push(0);
    data.extend(content);
    data.extend([0, 0, 0, 0, 254, 255]);
    data
}

#[test]
fn damaged_tables_do_no_harm() {
    let mut content = b"first second third ".to_vec();
    for number in [6u32, 7, 6, 0, 3] {
        content.extend(number.to_le_bytes());
    }
    let block = plain_block('d', 1, &content);
    let mut fragments = (block.len() as u32).to_le_bytes().to_vec();
    for size in [6u32, 7, 6] {
        fragments.extend([0; 20]);
        fragments.extend(size.to_le_bytes());
    }
    let mut files = Vec::new();
    for (name, numbers) in [("a", &[1u32, 2, 3][..]), ("b/", &[]), ("b/c", &[3, 1])] {
        files.extend(20240101000000u64.to_le_bytes());
        files.extend(name.as_bytes());
        files.extend([0, 3, 0, 0, 0, b'u', 0xa4, 0x81]);
        files.extend((numbers.len() as u32).to_le_bytes());
        files.extend(numbers.iter().flat_map(|n| n.to_le_bytes()));
    }
    let build = |size: &[u8], fragments: &[u8], files: &[u8]| {
        [
            plain_block('c', 1, size),
            block.clone(),
            plain_block('h', 1, fragments),
            plain_block('i', 1, files),
        ]
        .concat()
    };
    let size = (block.len() as u64).to_le_bytes();
    let whole = build(&size, &fragments, &files);
    let mut archive = open(whole, "x.zpaq", &OpenOptions::default()).unwrap();
    let mut found = contents(&mut archive);
    found.sort();
    let sizes: Vec<_> = found
        .iter()
        .map(|(path, size, _)| (&**path, *size))
        .collect();
    assert_eq!(sizes, [("a", 19), ("b", 0), ("b/c", 12)]);

    // Damage of the file itself hardly ever gets here, because of the checksums.
    for seed in 0..3000u64 {
        let change = |table: &[u8], part: u32| match (seed % 7) >> part & 1 {
            0 => damaged(table, seed),
            _ => table.to_vec(),
        };
        let data = build(
            &change(&size, 0),
            &change(&fragments, 1),
            &change(&files, 2),
        );
        for options in [OpenOptions::default(), lenient()] {
            if let Ok(mut archive) = open(data.clone(), "x.zpaq", &options) {
                read(&mut archive, &Selection::All);
            }
        }
    }
}

#[test]
fn conformance() {
    Conformance::with_engine(engine(), "zpaq").all(200);
}
