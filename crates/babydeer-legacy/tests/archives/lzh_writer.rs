//! LZH archives that are created here.

use std::{
    io::{self, Read},
    path::Path,
};

use babydeer_core::{
    charset::{CodePage, NameEncoding},
    ctx::Ctx,
    engine::Archive,
    entry::{Entry, EntryKind, Metadata},
    error::{ErrorCode, Result},
    format::OpenOptions,
    reader::Selection,
    testing::{Conformance, Rng},
    time::Timestamp,
    writer::{CreateOptions, EntryData, NewEntry, WriteSummary},
};

use super::{engine, fixture_path, read_all};

#[test]
fn everything_expected_of_a_format() {
    Conformance::with_engine(engine(), "lzh").all(300);
}

fn file<'a>(path: &str, data: EntryData<'a>) -> NewEntry<'a> {
    NewEntry {
        path: path.to_owned(),
        meta: Metadata::default(),
        data,
    }
}

fn write<'a>(
    path: &Path,
    options: &CreateOptions,
    entries: impl IntoIterator<Item = NewEntry<'a>>,
    ctx: &Ctx,
) -> Result<WriteSummary> {
    let mut writer = engine().create(path, Some("lzh"), options, false, ctx)?;
    for entry in entries {
        writer.add(entry, ctx)?;
    }
    writer.finish(ctx)
}

fn open(path: &Path) -> Archive {
    let options = OpenOptions::default();
    engine().open(path, &options, &Ctx::default()).unwrap()
}

#[test]
fn names_are_stored_twice() {
    let dir = tempfile::tempdir().unwrap();
    let names = ["폴더/한글.txt", "폴더/日本語.txt", "plain.txt", "ภาษา.txt"];
    for (choice, page, raw) in [
        (None, 949, Some(CodePage::KOREAN)),
        (Some("cp949"), 949, Some(CodePage::KOREAN)),
        (Some("utf-8"), 65001, None),
    ] {
        let path = dir.path().join(format!("{page}{}.lzh", choice.is_some()));
        let mut options = CreateOptions::default();
        if let Some(choice) = choice {
            let entry = ("code-page".to_owned(), choice.to_owned());
            options.extra.extend([entry]);
        }
        let entries = names.map(|name| file(name, EntryData::Bytes(name.into())));
        write(&path, &options, entries, &Ctx::default()).unwrap();

        let archive = open(&path);
        let found: Vec<&str> = archive.entries().iter().map(|e| e.path.as_str()).collect();
        assert_eq!(found, names);
        // Programs without support for Unicode see this.
        let bytes = std::fs::read(&path).unwrap();
        let contains = |text: &[u8]| bytes.windows(text.len()).any(|part| part == text);
        let narrow = raw.unwrap_or(CodePage::UTF_8).encode("日本語.txt").unwrap();
        assert!(contains(&narrow));
        assert!(contains("ภาษา.txt".as_bytes()));
        let mark = [&[7, 0, 0x46][..], &u32::to_le_bytes(page)].concat();
        assert!(contains(&mark));
    }
    // Unicode is not a matter of taste.
    let options = OpenOptions {
        encoding: NameEncoding::Fixed(CodePage::WESTERN),
        ..OpenOptions::default()
    };
    let path = dir.path().join("949false.lzh");
    let archive = engine().open(&path, &options, &Ctx::default()).unwrap();
    assert_eq!(archive.entries()[0].path, names[0]);

    let mut options = CreateOptions::default();
    let unknown = ("code-page".to_owned(), "cp123".to_owned());
    options.extra.extend([unknown]);
    let error = write(&dir.path().join("x.lzh"), &options, [], &Ctx::default()).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
}

#[test]
fn links_folders_and_metadata_survive() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.lzh");
    let time = |text: &str| Some(text.parse::<Timestamp>().unwrap());
    let link = |target: &str| EntryKind::Symlink {
        target: target.to_owned(),
    };
    let unix = |kind: EntryKind| Metadata {
        kind,
        modified: time("2024-02-29T12:34:56Z"),
        unix_mode: Some(0o4750),
        uid: Some(1000),
        gid: Some(100),
        user: Some("누군가".into()),
        group: Some("users".into()),
        ..Metadata::default()
    };
    let windows = Metadata {
        modified: time("2024-02-29T12:34:56.1234567Z"),
        created: time("2001-02-03T04:05:06Z"),
        dos_attributes: Some(0x21),
        comment: Some("설명 두 줄\n둘째 줄".into()),
        ..Metadata::default()
    };
    let long_ago = Metadata {
        modified: time("1950-01-01T00:00:00Z"),
        ..Metadata::default()
    };
    let expected = [
        ("folder", unix(EntryKind::Directory)),
        ("folder/file", unix(EntryKind::File)),
        ("folder/link", unix(link("../other|folder/"))),
        ("folder/absolute", unix(link("/etc/hosts"))),
        ("링크", unix(link("폴더//파일"))),
        ("windows.txt", windows),
        ("long ago.txt", long_ago),
        ("unknown.txt", Metadata::default()),
    ];
    let entries = expected.clone().map(|(path, meta)| NewEntry {
        path: path.to_owned(),
        meta,
        data: EntryData::Empty,
    });
    let ctx = Ctx::default();
    let summary = write(&path, &CreateOptions::default(), entries, &ctx).unwrap();
    assert_eq!(summary.entries, 8);
    assert!(ctx.warnings().is_empty());
    let archive = open(&path);
    let found = archive.entries().iter().map(|e| (&*e.path, e.meta.clone()));
    assert_eq!(found.collect::<Vec<_>>(), expected);

    // Nothing is changed in silence.
    let far_future = Metadata {
        modified: time("9999-01-01T00:00:00Z"),
        ..Metadata::default()
    };
    let too_early = Metadata {
        modified: time("1500-01-01T00:00:00Z"),
        ..Metadata::default()
    };
    let talkative = Metadata {
        comment: Some("x".repeat(100_000)),
        ..Metadata::default()
    };
    let entries = [
        ("a|b", unix(link("target"))),
        ("future", far_future),
        ("early", too_early),
        ("comment", talkative),
    ];
    let entries = entries.map(|(path, meta)| NewEntry {
        path: path.to_owned(),
        meta,
        data: EntryData::Empty,
    });
    write(
        &dir.path().join("b.lzh"),
        &CreateOptions::default(),
        entries,
        &ctx,
    )
    .unwrap();
    let warnings = ctx.warnings();
    let warnings = warnings
        .iter()
        .map(|w| (w.code, w.entry.as_deref().unwrap()));
    assert_eq!(
        warnings.collect::<Vec<_>>(),
        [
            ("name_changed", "a|b"),
            ("time_changed", "early"),
            ("comment_not_stored", "comment"),
        ]
    );
}

#[test]
fn files_are_stored_if_packing_makes_them_larger() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.lzh");
    let mut rng = Rng(1);
    let text = rng.text(20_000);
    let mut late = rng.bytes(5 << 20);
    late.extend(vec![0; 5 << 20]);
    let contents = [
        ("noise", rng.bytes(20_000), "Store"),
        ("long noise", rng.bytes(6_000_000), "Store"),
        ("short", b"abababab".to_vec(), "Store"),
        ("text", text.clone(), "LH7"),
        ("text.jpg", text, "Store"),
        // The start decides.
        ("late", late, "Store"),
        ("zeros", vec![0; 10_000_000], "LH7"),
    ];
    let entries = contents
        .each_ref()
        .map(|(name, data, _)| file(name, EntryData::Bytes(data.clone())));
    write(&path, &CreateOptions::default(), entries, &Ctx::default()).unwrap();
    let mut archive = open(&path);
    for ((entry, data), (name, content, method)) in read_all(&mut archive).iter().zip(&contents) {
        assert_eq!(entry.path, *name);
        assert_eq!(entry.method.as_deref(), Some(*method), "{name}");
        assert!(data.as_ref().unwrap() == content, "{name}");
        assert!(entry.packed_size <= entry.size, "{name}");
    }
}

/// Fails after the data.
struct Broken<'a>(&'a [u8]);

impl Read for Broken<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.0.read(buf)? {
            0 => Err(io::Error::other("bad sector")),
            n => Ok(n),
        }
    }
}

#[test]
fn unreadable_files_do_not_ruin_an_archive() {
    let dir = tempfile::tempdir().unwrap();
    let data = Rng(2).text(9_000_000);
    let options = CreateOptions {
        level: 1,
        ..CreateOptions::default()
    };
    for threads in [1, 3] {
        let path = dir.path().join(format!("{threads}.lzh"));
        let mut early = Broken(&data[..100_000]);
        let mut late = Broken(&data[..6_000_000]);
        let mut late_and_unknown = Broken(&data[..6_000_000]);
        let stream = |reader, size| EntryData::Stream { reader, size };
        let entries = [
            file("first", EntryData::Bytes(data[..1000].to_vec())),
            file("early", stream(&mut early, None)),
            file("late", stream(&mut late, Some(9_000_000))),
            file("unknown", stream(&mut late_and_unknown, None)),
            file("last", EntryData::Bytes(data[..2000].to_vec())),
        ];
        let ctx = Ctx::builder().threads(threads).build();
        let summary = write(&path, &options, entries, &ctx).unwrap();
        let failures = summary.failures.iter().map(|f| (&*f.path, &*f.message));
        let expected = ["early", "late", "unknown"].map(|name| (name, "bad sector"));
        assert_eq!(failures.collect::<Vec<_>>(), expected);
        assert_eq!(summary.entries, 2);

        let found = read_all(&mut open(&path));
        let sizes: Vec<_> = found
            .iter()
            .map(|(e, _)| (&*e.path, e.size.unwrap()))
            .collect();
        // Nothing is left of a file that turned out to be unreadable late.
        assert_eq!(sizes, [("first", 1000), ("last", 2000)]);
        for (_, content) in &found {
            let content = content.as_ref().unwrap();
            assert!(data.starts_with(content));
        }
    }
}

#[test]
fn large_files_are_the_same_for_any_number_of_threads() {
    let dir = tempfile::tempdir().unwrap();
    let mut rng = Rng(3);
    // Sizes around the limits of pieces, some of them not known beforehand.
    let sizes = [
        1,
        32 << 10,
        512 << 10,
        (512 + 32) << 10,
        ((512 + 32) << 10) + 1,
        1 << 20,
        8 * (512 << 10),
        8 * (512 << 10) + 100_000,
    ];
    let contents = sizes.map(|size| {
        let mut data = rng.text(size);
        data.resize(size, b' ');
        data
    });
    let mut first: Option<Vec<u8>> = None;
    for threads in [1, 2, 5] {
        let path = dir.path().join(format!("{threads}.lzh"));
        let mut streams = contents.each_ref().map(|data| data.as_slice());
        let streams = streams.iter_mut().enumerate().map(|(i, data)| {
            let size = (i % 2 == 0).then_some(data.len() as u64);
            file(&i.to_string(), EntryData::Stream { reader: data, size })
        });
        let options = CreateOptions {
            level: 3,
            ..CreateOptions::default()
        };
        let ctx = Ctx::builder().threads(threads).build();
        write(&path, &options, streams, &ctx).unwrap();
        for ((_, found), expected) in read_all(&mut open(&path)).iter().zip(&contents) {
            assert!(found.as_ref().unwrap() == expected);
        }
        let bytes = std::fs::read(&path).unwrap();
        assert!(*first.get_or_insert_with(|| bytes.clone()) == bytes);
    }
}

#[test]
fn files_become_as_small_as_with_lha() {
    // Made by LHa for UNIX 1.14i from the same file.
    let mut original = open(&fixture_path("lzh/lha-unix114i-lh7.lzh"));
    let (entry, data) = read_all(&mut original).remove(0);
    let data = data.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.lzh");
    let entries = [file("gpl-2", EntryData::Bytes(data))];
    write(&path, &CreateOptions::default(), entries, &Ctx::default()).unwrap();
    let packed_size = open(&path).entries()[0].packed_size;
    assert!(packed_size <= entry.packed_size, "{packed_size:?}");
}

#[test]
fn packed_data_moves_to_another_archive_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    // Methods that are not used for new files.
    for name in [
        "lharc113-lh1.lzh",
        "generated-lzs.lzs",
        "unlha32-lh3.lzh",
        "unlha32-lhx.lzh",
        "pmarc2-pm2.pma",
    ] {
        let mut original = open(&fixture_path(&format!("lzh/{name}")));
        let path = dir.path().join(name);
        let ctx = Ctx::default();
        let options = CreateOptions::default();
        let mut writer = engine()
            .create(&path, Some("lzh"), &options, false, &ctx)
            .unwrap();
        let mut copy = |entry: &Entry, raw| {
            let entry = NewEntry {
                path: format!("copy/{}", entry.path),
                meta: entry.meta.clone(),
                data: EntryData::Raw(raw),
            };
            writer.add(entry, &ctx)
        };
        let reader = original.reader();
        let left_over = reader.read_raw(&Selection::All, &ctx, &mut copy).unwrap();
        assert!(left_over.is_empty());
        writer.finish(&ctx).unwrap();

        let mut copy = open(&path);
        for (before, after) in read_all(&mut original).iter().zip(read_all(&mut copy)) {
            assert_eq!(after.0.path, format!("copy/{}", before.0.path));
            assert_eq!(after.0.meta, before.0.meta);
            assert_eq!(after.0.method, before.0.method);
            assert_eq!(after.0.packed_size, before.0.packed_size);
            assert!(&after.1.unwrap() == before.1.as_ref().unwrap(), "{name}");
        }
        assert_eq!(copy.entries().len(), original.entries().len());
    }
    // Other programs cannot unpack what LHARK calls -lh7-, so it has to be packed
    // again.
    let mut lhark = open(&fixture_path("lzh/lhark04d-lh7.lzh"));
    let mut sink = |_: &Entry, _| panic!("copied as it is");
    let reader = lhark.reader();
    let left_over = reader
        .read_raw(&Selection::All, &Ctx::default(), &mut sink)
        .unwrap();
    assert!(left_over.contains(0));
}
