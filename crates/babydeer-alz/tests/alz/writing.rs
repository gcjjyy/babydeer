//! What new archives look like, and what happens if something goes wrong.

use std::{fs, io};

use babydeer_codecs::zipcrypto::Keys;
use babydeer_core::{
    EntryKind, Metadata,
    charset::CodePage,
    ops::EditRequest,
    source::SharedSource,
    testing::Rng,
    time,
    writer::{ArchiveWriter, CreateOptions, EntryData, NewEntry, WriteSummary},
};

use super::*;

/// 2026-12-23 12:34:56, as the fixtures have it.
const TIME: u32 = 0x5d97_645c;

fn new_entry<'a>(path: &str, data: EntryData<'a>) -> NewEntry<'a> {
    NewEntry {
        path: path.to_owned(),
        meta: Metadata {
            modified: time::from_dos_u32(TIME),
            ..Metadata::default()
        },
        data,
    }
}

fn folder(path: &str) -> NewEntry<'static> {
    let mut entry = new_entry(path, EntryData::Empty);
    entry.meta.kind = EntryKind::Directory;
    entry
}

/// Write an archive and return its path, which is in `dir`.
fn write(
    dir: &Path,
    options: &CreateOptions,
    ctx: &Ctx,
    fill: impl FnOnce(&mut dyn ArchiveWriter, &Ctx),
) -> (PathBuf, WriteSummary) {
    let path = dir.join("new.alz");
    let mut writer = engine()
        .create(&path, Some("alz"), options, true, ctx)
        .unwrap();
    fill(&mut *writer, ctx);
    let summary = writer.finish(ctx).unwrap();
    (path, summary)
}

fn codes(ctx: &Ctx) -> Vec<&'static str> {
    ctx.warnings().iter().map(|w| w.code).collect()
}

/// The records of ALZip, with the script that made `own/` as a witness.
#[test]
fn stored_files_are_written_as_documented() {
    let dir = tempfile::tempdir().unwrap();
    let options = CreateOptions {
        level: 0,
        ..CreateOptions::default()
    };
    let (path, summary) = write(dir.path(), &options, &Ctx::default(), |writer, ctx| {
        let text = EntryData::Bytes(b"Hello, ALZ!\n".to_vec());
        writer.add(new_entry("폴더/a.txt", text), ctx).unwrap();
        writer.add(folder("빈 폴더"), ctx).unwrap();
        writer.add(folder("폴더"), ctx).unwrap();
        let empty = EntryData::Empty;
        writer.add(new_entry("폴더/empty", empty), ctx).unwrap();
    });
    let mut expected = b"ALZ\x01\x0a\0\0\0".to_vec();
    expected.extend(b"BLZ\x01\x0a\0\x20\x5c\x64\x97\x5d\x20\0\0\0\x7b\x8e\xff\xa2\x0c\0\x0c\0");
    expected.extend(b"\xc6\xfa\xb4\xf5/a.txtHello, ALZ!\n");
    expected.extend(b"BLZ\x01\x0a\0\x20\x5c\x64\x97\x5d\0\0\xc6\xfa\xb4\xf5/empty");
    // Only the empty folder, and without a slash.
    expected.extend(b"BLZ\x01\x07\0\x10\x5c\x64\x97\x5d\0\0\xba\xf3 \xc6\xfa\xb4\xf5");
    expected.extend(b"CLZ\x01\0\0\0\0\0\0\0\0CLZ\x02");
    let written = fs::read(&path).unwrap();
    assert_eq!(
        written.escape_ascii().to_string(),
        expected.escape_ascii().to_string()
    );
    assert_eq!(summary.entries, 4);
    assert_eq!(summary.input_bytes, 12);
    assert_eq!(summary.output_bytes, expected.len() as u64);
}

/// Files of all sizes and kinds that take different ways through the writer.
fn mixture() -> Vec<(String, Vec<u8>)> {
    let mut rng = Rng(9);
    let mut files = vec![
        ("large.txt".into(), rng.text(9 << 20)),
        ("photo.jpg".into(), rng.bytes(700_000)),
        ("noise".into(), rng.bytes(600_000)),
        ("large noise".into(), rng.bytes(9 << 20)),
        ("large.mp4".into(), rng.text((8 << 20) + 1)),
        ("just kept back".into(), rng.text(8 << 20)),
        ("zeros".into(), vec![0; 3 << 20]),
    ];
    for i in 0..60 {
        let len = rng.below(1 << (i % 20));
        let data = if i % 3 == 0 {
            rng.bytes(len)
        } else {
            rng.text(len)
        };
        files.insert(rng.below(files.len()), (format!("small/{i}"), data));
    }
    files
}

#[test]
fn the_number_of_threads_makes_no_difference() {
    let files = mixture();
    let mut archives = Vec::new();
    for threads in [1, 2, 7] {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Ctx::builder().threads(threads).build();
        let options = CreateOptions {
            level: 1,
            ..CreateOptions::default()
        };
        let (path, summary) = write(dir.path(), &options, &ctx, |writer, ctx| {
            for (path, data) in &files {
                let data = EntryData::Bytes(data.clone());
                writer.add(new_entry(path, data), ctx).unwrap();
            }
        });
        assert_eq!(summary.entries, files.len() as u64);
        if threads == 1 {
            let found = read_all(&mut open(&path));
            assert_eq!(found.len(), files.len());
            for ((path, data), (found_path, content)) in files.iter().zip(found) {
                assert_eq!(*path, found_path);
                assert!(content.unwrap() == *data, "{path}");
            }
        }
        archives.push(fs::read(&path).unwrap());
    }
    assert!(archives[0] == archives[1], "2 threads");
    assert!(archives[0] == archives[2], "7 threads");
}

#[test]
fn methods_are_chosen_by_what_they_achieve() {
    let dir = tempfile::tempdir().unwrap();
    let mut rng = Rng(3);
    let cases = [
        ("text", rng.text(5000), "Deflate"),
        ("noise", rng.bytes(5000), "Store"),
        ("a.zip", rng.text(5000), "Store"),
        ("tiny", b"abc".to_vec(), "Store"),
    ];
    let (path, _) = write(
        dir.path(),
        &CreateOptions::default(),
        &Ctx::default(),
        |writer, ctx| {
            for (path, data, _) in &cases {
                let data = EntryData::Bytes(data.clone());
                writer.add(new_entry(path, data), ctx).unwrap();
            }
        },
    );
    for (entry, (path, _, method)) in open(&path).entries().iter().zip(cases) {
        assert_eq!(entry.method.as_deref(), Some(method), "{path}");
        assert!(entry.packed_size <= entry.size, "{path}");
    }
}

/// Fails after a number of bytes.
struct Failing {
    good: io::Take<io::Repeat>,
}

fn failing_after(len: u64) -> Failing {
    Failing {
        good: io::repeat(b'x').take(len),
    }
}

impl Read for Failing {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.good.read(buf)? {
            0 => Err(io::Error::other("bad sector")),
            n => Ok(n),
        }
    }
}

#[test]
fn unreadable_files_do_not_spoil_the_archive() {
    const LARGE: u64 = 12 << 20;
    for password in [None, Some(Password::new(PASSWORD))] {
        let dir = tempfile::tempdir().unwrap();
        let options = CreateOptions {
            password: password.clone(),
            ..CreateOptions::default()
        };
        let ctx = Ctx::default();
        let (path, summary) = write(dir.path(), &options, &ctx, |writer, ctx| {
            let good = |path| new_entry(path, EntryData::Bytes(b"good".repeat(9)));
            writer.add(good("first"), ctx).unwrap();
            for (path, after, size) in [
                ("small", 100, Some(1000)),
                ("at once", 0, Some(LARGE)),
                ("early", 5 << 20, Some(LARGE)),
                ("late", 10 << 20, Some(LARGE)),
                ("unknown", 10 << 20, None),
            ] {
                let mut reader = failing_after(after);
                let data = EntryData::Stream {
                    reader: &mut reader,
                    size,
                };
                writer.add(new_entry(path, data), ctx).unwrap();
            }
            writer.add(good("last"), ctx).unwrap();
        });
        let failed: Vec<_> = summary.failures.iter().map(|f| &*f.path).collect();
        assert_eq!(failed, ["small", "at once", "early", "late", "unknown"]);
        assert!(summary.failures[0].message.contains("bad sector"));
        assert_eq!(summary.entries, 2);
        let mut archive = open(&path);
        assert!(!archive.info().damaged);
        let found = read_all(&mut archive);
        let names: Vec<_> = found.iter().map(|(path, _)| &**path).collect();
        // What has been written already is filled up.
        if password.is_none() {
            assert_eq!(names, ["first", "late", "last"]);
            let content = found[1].1.as_ref().unwrap();
            assert_eq!(content.len() as u64, LARGE);
            assert!(content[..10 << 20].iter().all(|&b| b == b'x'));
            assert!(content[10 << 20..].iter().all(|&b| b == 0));
        } else {
            assert_eq!(names, ["first", "last"]);
        }
        assert!(found.iter().all(|(_, content)| content.is_ok()));
    }
}

/// Another program may write to a file while it is being read.
#[test]
fn files_that_change_their_length() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("log");
    let open_file = || {
        let file = fs::File::open(&source).unwrap();
        // The writer asks for the length when it gets the file.
        (file, source.clone())
    };
    fs::write(&source, vec![b'a'; 1000]).unwrap();
    let mut grown = io::repeat(b'a');
    let mut cut_off = io::repeat(b'a').take(500);
    let (path, summary) = write(
        dir.path(),
        &CreateOptions::default(),
        &Ctx::default(),
        |writer, ctx| {
            let (file, path) = open_file();
            let data = EntryData::File { file, path };
            writer.add(new_entry("unchanged", data), ctx).unwrap();
            let data = EntryData::Stream {
                reader: &mut grown,
                size: Some(1000),
            };
            writer.add(new_entry("longer", data), ctx).unwrap();
            let data = EntryData::Stream {
                reader: &mut cut_off,
                size: Some(1000),
            };
            writer.add(new_entry("shorter", data), ctx).unwrap();
        },
    );
    assert_eq!(summary.failures.len(), 1);
    assert_eq!(summary.failures[0].path, "shorter");
    let found = read_all(&mut open(&path));
    let expected = Ok(vec![b'a'; 1000]);
    assert_eq!(
        found,
        [
            ("unchanged".to_owned(), expected.clone()),
            ("longer".to_owned(), expected)
        ]
    );
}

#[test]
fn streams_of_unknown_size() {
    const PIECE: usize = 512 << 10;
    let mut rng = Rng(4);
    // The last one is too much for memory.
    let sizes = [0, 1, PIECE - 1, PIECE, 2 * PIECE, 17 << 20];
    let contents: Vec<_> = sizes.iter().map(|&len| rng.bytes(len)).collect();
    for password in [None, Some(Password::new(PASSWORD))] {
        let dir = tempfile::tempdir().unwrap();
        let options = CreateOptions {
            password,
            level: 1,
            ..CreateOptions::default()
        };
        let (path, summary) = write(dir.path(), &options, &Ctx::default(), |writer, ctx| {
            for content in &contents {
                let mut reader = content.as_slice();
                let data = EntryData::Stream {
                    reader: &mut reader,
                    size: None,
                };
                let path = content.len().to_string();
                writer.add(new_entry(&path, data), ctx).unwrap();
            }
        });
        assert!(summary.failures.is_empty());
        let mut archive = open(&path);
        for entry in archive.entries() {
            assert_eq!(entry.size.unwrap().to_string(), entry.path);
            assert_eq!(
                entry.encrypted,
                options.password.is_some() && entry.path != "0"
            );
        }
        for ((path, found), content) in read_all(&mut archive).iter().zip(&contents) {
            assert!(found.as_ref().unwrap() == content, "{path}");
        }
    }
}

#[test]
fn names_that_do_not_fit_are_changed_with_a_warning() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = Ctx::default();
    let names = [
        "😀/한글.txt",
        "😀/caf\u{e9}.txt",
        "plain",
        // Decomposed, as macOS does it.
        "\u{1112}\u{1161}\u{11ab}",
    ];
    let (path, _) = write(
        dir.path(),
        &CreateOptions::default(),
        &ctx,
        |writer, ctx| {
            for name in names {
                let data = EntryData::Bytes(b"x".to_vec());
                writer.add(new_entry(name, data), ctx).unwrap();
            }
        },
    );
    // The folder is mentioned once.
    let warnings = ctx.warnings();
    assert_eq!(codes(&ctx), ["name_changed"; 3]);
    for (warning, (name, part)) in warnings.iter().zip([
        (names[0], "&#128512;"),
        (names[1], "caf&#233;.txt"),
        (names[3], "composed"),
    ]) {
        assert_eq!(warning.entry.as_deref(), Some(name));
        assert!(warning.message.contains(part), "{}", warning.message);
    }

    let archive = open(&path);
    let found: Vec<_> = archive.entries().iter().map(|e| &*e.path).collect();
    assert_eq!(found, [names[0], names[1], names[2], "한"]);
    // This is what others show.
    let raw = archive.entries()[1].raw_path.as_ref();
    assert!(raw.is_none(), "only ASCII is left");
    let raw = archive.entries()[0].raw_path.as_ref().unwrap();
    assert_eq!(CodePage::KOREAN.decode(raw), "&#128512;/한글.txt");
}

#[test]
fn impossible_names_are_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let long = "x/".repeat(33_000) + "y";
    let (path, summary) = write(
        dir.path(),
        &CreateOptions::default(),
        &Ctx::default(),
        |writer, ctx| {
            for name in [&*long, "good"] {
                let data = EntryData::Bytes(b"x".to_vec());
                writer.add(new_entry(name, data), ctx).unwrap();
            }
        },
    );
    assert_eq!(summary.failures[0].code, ErrorCode::InvalidArgument);
    assert_eq!(open(&path).entries().len(), 1);
}

#[test]
fn times_and_attributes() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = Ctx::default();
    let cases = [
        // Time, Unix mode, DOS attributes, and which ones are stored.
        ("2001-02-03T04:05:07Z", None, None, 0x20),
        ("1970-01-01T00:00:00Z", Some(0o644), None, 0x20),
        ("2024-01-01T00:00:00Z", Some(0o444), None, 0x21),
        ("2020-02-29T23:59:59Z", Some(0o444), Some(0x2022), 0x22),
        // A hidden folder.
        ("2107-12-30T00:00:00Z", Some(0o555), Some(0x12), 0x12),
    ];
    let options = CreateOptions::default();
    let (path, _) = write(dir.path(), &options, &ctx, |writer, ctx| {
        for (modified, unix_mode, dos_attributes, stored) in cases {
            let mut entry = match stored & 0x10 {
                0 => new_entry("file", EntryData::Bytes(b"x".to_vec())),
                _ => folder("folder"),
            };
            entry.meta.modified = Some(modified.parse().unwrap());
            entry.meta.unix_mode = unix_mode;
            entry.meta.dos_attributes = dos_attributes;
            writer.add(entry, ctx).unwrap();
        }
        let mut undated = new_entry("undated", EntryData::Empty);
        undated.meta.modified = None;
        writer.add(undated, ctx).unwrap();
    });
    assert_eq!(codes(&ctx), ["time_changed"]);
    let archive = open(&path);
    let earliest = time::from_dos_u32(0x0021_0000);
    let undated = entry(&archive, "undated");
    assert_eq!(undated.meta.modified, earliest);
    let entries = archive.entries().iter().filter(|e| e.path != "undated");
    for (entry, (modified, _, _, attributes)) in entries.zip(cases) {
        assert_eq!(entry.meta.dos_attributes, Some(attributes));
        let modified: time::Timestamp = modified.parse().unwrap();
        let found = entry.meta.modified.unwrap();
        if modified == time::Timestamp::UNIX_EPOCH {
            assert_eq!(Some(found), earliest);
        } else {
            // Odd seconds are rounded down.
            let seconds = modified.as_second();
            assert_eq!(found.as_second(), seconds - seconds % 2);
        }
    }
}

/// Copy the entries of an archive without unpacking them.
fn copy_raw(source: &Path, dir: &Path, options: &CreateOptions) -> PathBuf {
    // No password: it must not be needed.
    let mut archive = try_open(source, &OpenOptions::default()).unwrap();
    let ctx = Ctx::default();
    let (path, _) = write(dir, options, &ctx, |writer, ctx| {
        let rest = archive
            .reader()
            .read_raw(&Selection::All, ctx, &mut |entry, raw| {
                let new = NewEntry {
                    path: entry.path.clone(),
                    meta: entry.meta.clone(),
                    data: EntryData::Raw(raw),
                };
                writer.add(new, ctx)
            });
        assert!(rest.unwrap().is_empty());
    });
    path
}

#[test]
fn raw_copies_are_what_alzip_wrote() {
    for name in ["bzip2", "deflate_empty", "enc_store", "enc_korean_names"] {
        let dir = tempfile::tempdir().unwrap();
        let source = fixture(&format!("alzip/{name}.alz"));
        let copy = copy_raw(&source, dir.path(), &CreateOptions::default());
        assert!(
            fs::read(&copy).unwrap() == fs::read(&source).unwrap(),
            "{name}"
        );
    }
}

/// Folders with data are unusual, but must not spoil a new version of the archive.
#[test]
fn raw_folders_lose_their_data() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.alz");
    let mut data = b"ALZ\x01\x0a\0\0\0".to_vec();
    // Encrypted, two bytes for each size: two packed bytes, none unpacked.
    data.extend(b"BLZ\x01\x06\0\x10\x5c\x64\x97\x5d\x21\0\x02\0\0\0\0\0\x02\0\0\0folder");
    data.extend([0; 12]);
    data.extend(b"\x03\0CLZ\x01\0\0\0\0\0\0\0\0CLZ\x02");
    fs::write(&source, &data).unwrap();
    let copy = copy_raw(&source, dir.path(), &CreateOptions::default());
    let archive = open(&copy);
    assert_eq!(archive.entries()[0].path, "folder");
    assert!(archive.entries()[0].is_dir());
    let mut expected = b"ALZ\x01\x0a\0\0\0BLZ\x01\x06\0\x10\x5c\x64\x97\x5d\0\0folder".to_vec();
    expected.extend(b"CLZ\x01\0\0\0\0\0\0\0\0CLZ\x02");
    assert!(fs::read(&copy).unwrap() == expected);
}

/// Nothing may get lost when an archive is edited.
#[test]
fn unreadable_raw_data_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.alz");
    fs::copy(fixture("alzip/deflate_empty.alz"), &source).unwrap();
    let mut archive = open(&source);
    let file = fs::File::options().write(true).open(&source).unwrap();
    file.set_len(3000).unwrap();
    let ctx = Ctx::default();
    let options = CreateOptions::default();
    let new = dir.path().join("new.alz");
    let mut writer = engine().create(&new, None, &options, false, &ctx).unwrap();
    let result = archive
        .reader()
        .read_raw(&Selection::All, &ctx, &mut |entry, raw| {
            writer.add(new_entry(&entry.path, EntryData::Raw(raw)), &ctx)
        });
    let e = result.unwrap_err();
    assert!(e.entry().is_some(), "{e}");
}

#[test]
fn raw_copies_can_be_split_and_joined() {
    let dirs = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let options = CreateOptions {
        level: 1,
        ..CreateOptions::default()
    };
    let files = mixture();
    let (whole, _) = write(dirs[0].path(), &options, &Ctx::default(), |writer, ctx| {
        for (path, data) in &files {
            let data = EntryData::Bytes(data.clone());
            writer.add(new_entry(path, data), ctx).unwrap();
        }
    });
    let split = CreateOptions {
        volume_size: Some(1 << 20),
        ..CreateOptions::default()
    };
    let parts = copy_raw(&whole, dirs[1].path(), &split);
    assert!(open(&parts).info().volumes.len() > 10);
    let joined = copy_raw(&parts, dirs[2].path(), &options);
    assert_eq!(open(&joined).info().volumes.len(), 1);
    assert!(read_all(&mut open(&joined)) == read_all(&mut open(&whole)));
}

/// New names have to be readable together with the old ones.
#[test]
fn edited_archives_keep_their_code_page() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.alz");
    let page = CodePage::WESTERN;
    // Put a name of a Western computer into an existing archive.
    let mut data = fs::read(fixture("own/obfuscated.alz")).unwrap();
    let at = data.windows(4).position(|w| w == b".txt").unwrap();
    data[at - 1] = 0xe9;
    fs::write(&path, &data).unwrap();
    let new = dir.path().join("Übung.txt");
    fs::write(&new, "new").unwrap();
    let options = OpenOptions {
        encoding: babydeer_core::charset::NameEncoding::Fixed(page),
        ..OpenOptions::default()
    };
    let request = EditRequest {
        add: vec![new],
        ..EditRequest::default()
    };
    let ctx = Ctx::default();
    let archive = try_open(&path, &options).unwrap();
    engine().edit(archive, &request, &ctx).unwrap();
    let archive = try_open(&path, &options).unwrap();
    let raw = archive.entries()[1].raw_path.as_deref();
    assert_eq!(raw, Some(&b"\xdcbung.txt"[..]));
    assert_eq!(archive.entries()[1].path, "Übung.txt");
    assert!(ctx.warnings().is_empty());
}

#[test]
fn folders_are_dropped_when_something_is_put_into_them() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.alz");
    fs::copy(fixture("alzip/dir_tree.alz"), &path).unwrap();
    let archive = open(&path);
    let folder = archive.entries()[0].path.clone();
    let request = EditRequest {
        rename: [(1, format!("{folder}/inside.txt"))].into(),
        ..EditRequest::default()
    };
    engine().edit(archive, &request, &Ctx::default()).unwrap();
    let archive = open(&path);
    assert_eq!(archive.entries().len(), 4);
    assert!(archive.entries().iter().all(Entry::is_file));
}

#[test]
fn passwords_beyond_ascii_are_warned_about() {
    let dir = tempfile::tempdir().unwrap();
    for (password, expected) in [("abc 123!", 0), ("암호", 1), ("пароль é", 1)] {
        let ctx = Ctx::default();
        let options = CreateOptions {
            password: Some(Password::new(password)),
            ..CreateOptions::default()
        };
        let (path, _) = write(dir.path(), &options, &ctx, |writer, ctx| {
            let data = EntryData::Bytes(b"secret".to_vec());
            writer.add(new_entry("x", data), ctx).unwrap();
        });
        assert_eq!(codes(&ctx), vec!["password_not_ascii"; expected]);
        let mut archive = try_open(&path, &with_password(password)).unwrap();
        assert_eq!(read_all(&mut archive)[0].1.as_deref(), Ok(&b"secret"[..]));
    }
}

/// Where nothing is compressed, only the checksum tells that a password is wrong
/// although it has the right check byte.
#[test]
fn wrong_passwords_for_large_stored_files_are_noticed() {
    let dir = tempfile::tempdir().unwrap();
    let options = CreateOptions {
        password: Some(Password::new(PASSWORD)),
        level: 0,
        ..CreateOptions::default()
    };
    let content = vec![0; 17 << 20];
    let [.., check] = crc32fast::hash(&content).to_le_bytes();
    let (path, _) = write(dir.path(), &options, &Ctx::default(), |writer, ctx| {
        let data = EntryData::Bytes(content);
        writer.add(new_entry("x", data), ctx).unwrap();
    });
    let record = fs::read(&path).unwrap().split_off(8);
    let guess = (0..).map(|i| format!("guess {i}")).find(|guess| {
        let mut header = record[19 + 2 * 4 + 1..][..12].to_vec();
        Keys::new(guess.as_bytes()).decrypt(&mut header);
        header[11] == check
    });
    let mut archive = try_open(&path, &with_password(&guess.unwrap())).unwrap();
    let found = read_all(&mut archive);
    assert_eq!(found[0].1, Err(ErrorCode::WrongPassword));
}

/// The random bytes in front of the data must not repeat, or the encrypted files
/// could be compared with each other.
#[test]
fn equal_files_are_encrypted_differently() {
    let dir = tempfile::tempdir().unwrap();
    let options = CreateOptions {
        password: Some(Password::new(PASSWORD)),
        level: 0,
        ..CreateOptions::default()
    };
    let (path, _) = write(dir.path(), &options, &Ctx::default(), |writer, ctx| {
        for name in ["a", "b"] {
            let data = EntryData::Bytes(vec![0; 100]);
            writer.add(new_entry(name, data), ctx).unwrap();
        }
    });
    let data = fs::read(&path).unwrap();
    let record = 23 + 1 + 12 + 100;
    let (a, b) = (&data[8..8 + record], &data[8 + record..8 + 2 * record]);
    let same = a[24..].iter().zip(&b[24..]).filter(|(a, b)| a == b).count();
    assert!(same < 10, "{same}");
}

#[test]
fn a_volume_of_an_older_archive_is_pointed_out() {
    let dir = tempfile::tempdir().unwrap();
    fs::copy(fixture("own/split.a00"), dir.path().join("new.a00")).unwrap();
    let options = CreateOptions::default();
    let ctx = Ctx::default();
    let (path, _) = write(dir.path(), &options, &ctx, |writer, ctx| {
        let data = EntryData::Bytes(Rng(1).bytes(100_000));
        writer.add(new_entry("noise", data), ctx).unwrap();
    });
    assert_eq!(codes(&ctx), ["stale_volume"]);
    assert!(ctx.warnings()[0].message.contains("new.a00"));
    let mut archive = open(&path);
    assert_eq!(archive.info().volumes.len(), 1);
    assert!(read_all(&mut archive)[0].1.is_ok());
}

/// Otherwise the last one of the old volumes would seem to belong to the new archive.
#[test]
fn volumes_of_two_archives_do_not_mix() {
    let dir = tempfile::tempdir().unwrap();
    let (path, stale) = (dir.path().join("x.alz"), dir.path().join("x.a01"));
    fs::copy(fixture("own/split.a00"), &stale).unwrap();
    let options = CreateOptions {
        volume_size: Some(64 << 10),
        ..CreateOptions::default()
    };
    let ctx = Ctx::default();
    let refused = engine().create(&path, None, &options, false, &ctx);
    assert_eq!(refused.err().unwrap().code(), ErrorCode::AlreadyExists);
    let mut writer = engine().create(&path, None, &options, true, &ctx).unwrap();
    let data = EntryData::Bytes(Rng(1).bytes(100_000));
    writer.add(new_entry("noise", data), &ctx).unwrap();
    writer.finish(&ctx).unwrap();
    assert!(ctx.warnings().is_empty());
    assert!(!stale.exists());
    let mut archive = open(&path);
    assert_eq!(archive.info().volumes.len(), 2);
    assert!(read_all(&mut archive)[0].1.is_ok());
}

#[test]
fn links_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = Ctx::default();
    let mut writer = engine()
        .create(
            dir.path().join("x.alz"),
            None,
            &CreateOptions::default(),
            false,
            &ctx,
        )
        .unwrap();
    let mut entry = new_entry("link", EntryData::Empty);
    entry.meta.kind = EntryKind::Symlink {
        target: "x".to_owned(),
    };
    let e = writer.add(entry, &ctx).unwrap_err();
    assert_eq!(e.code(), ErrorCode::UnsupportedOperation);
}

#[test]
fn an_archive_in_memory_can_be_copied_as_well() {
    let data = fs::read(fixture("alzip/korean_names.alz")).unwrap();
    let source: SharedSource = Arc::new(data);
    let input = babydeer_core::format::Input::from_source(source, "x.alz");
    let mut archive = engine()
        .open_input(input, &OpenOptions::default(), &Ctx::default())
        .unwrap();
    let mut names = Vec::new();
    let keep: Selection = [1, 2, 70].into_iter().collect();
    let rest = archive
        .reader()
        .read_raw(&keep, &Ctx::default(), &mut |entry, raw| {
            assert_eq!((raw.format, raw.size), ("alz", entry.size));
            names.push(entry.path.clone());
            Ok(())
        })
        .unwrap();
    assert_eq!(names, ["뷁테스트.txt", "한글파일.txt"]);
    assert!(rest.is_empty());
}
