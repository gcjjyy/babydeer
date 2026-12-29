//! Archives of all versions in good condition.

use std::{io, sync::Mutex};

use babydeer_core::{
    CancelToken, EntryKind,
    extract::ExtractOptions,
    format::{Confidence, Probe},
    source::{SharedSource, Source},
    time,
};

use super::{
    blocks::{Block, blocks},
    build::{BitWriter, Code, NewFile, put_block, put_lengths, rar5},
    *,
};

/// The first or only file of every archive that [`PASSWORD`] opens.
pub const ARCHIVES: [&str; 23] = [
    "rar2-password.rar",
    "rar2.rar",
    "rar2-audio.rar",
    "rar4.rar",
    "rar4-filters.rar",
    "rar4-text.rar",
    "rar4-password.rar",
    "rar4-solid-password.rar",
    "rar4-changed.rar",
    "rar5.rar",
    "rar5-arm.rar",
    "rar5-solid.rar",
    "rar5-password.rar",
    "rar5-solid-password.rar",
    "rar5-stored.rar",
    "rar5-versions.rar",
    "rar7.rar",
    "rar2-volumes.rar",
    "rar4-hidden.rar",
    "rar4-volumes.part01.rar",
    "rar5-hidden.part01.rar",
    "rar5-stdin.part1.rar",
    "rar5-volumes.part01.rar",
];

/// 2009-02-13 23:31:30 UTC
const TIME: i64 = 1_234_567_890;

/// The same date and time in the zone of whoever opens the archive, which is what
/// old versions stored.
fn local_time() -> Option<time::Timestamp> {
    time::from_dos_u32(29 << 25 | 2 << 21 | 13 << 16 | 23 << 11 | 31 << 5 | 15)
}

#[test]
fn every_method() {
    /// Name and variant of the archive, then paths and methods of the files.
    type Expected<'a> = (&'a str, &'a str, &'a [(&'a str, &'a str)]);
    let expected: [Expected<'_>; 10] = [
        (
            "rar2.rar",
            "RAR 2.0",
            &[
                ("notes.txt", "RAR 2.0 Normal, 1 MiB"),
                ("empty.txt", "Store"),
            ],
        ),
        (
            "rar2-audio.rar",
            "RAR 2.0",
            &[
                ("sound.bin", "RAR 2.0 Normal, 1 MiB"),
                ("again/empty.txt", "RAR 2.0 Normal, 1 MiB"),
                ("again/sound.bin", "RAR 2.0 Normal, 1 MiB"),
            ],
        ),
        (
            "rar4.rar",
            "RAR 4",
            &[
                ("folder/한글.txt", "RAR 2.9 Normal, 4 MiB"),
                ("notes.txt", "RAR 2.9 Normal, 4 MiB"),
                ("sound.bin", "RAR 2.9 Normal, 4 MiB"),
                ("empty.txt", "RAR 2.9 Normal, 4 MiB"),
                ("copy.txt", "RAR 2.9 Normal, 4 MiB"),
                ("hard.txt", "RAR 2.9 Normal, 4 MiB"),
            ],
        ),
        (
            "rar4-filters.rar",
            "RAR 4",
            &[
                ("jumps/code.bin", "RAR 2.9 Best, 128 KiB"),
                ("calls/code.bin", "RAR 2.9 Best, 128 KiB"),
                ("delta/sound.bin", "RAR 2.9 Best, 128 KiB"),
                ("audio/sound.bin", "RAR 2.9 Best, 128 KiB"),
                ("rgb/picture.bin", "RAR 2.9 Best, 128 KiB"),
                ("itanium/itanium.bin", "RAR 2.9 Best, 128 KiB"),
            ],
        ),
        (
            "rar4-text.rar",
            "RAR 4",
            &[
                ("copy.txt", "RAR 2.9 Best, 1 MiB"),
                ("empty.txt", "RAR 2.9 Best, 1 MiB"),
                ("notes.txt", "RAR 2.9 Best, 1 MiB"),
                ("code.bin", "RAR 2.9 Best, 1 MiB"),
            ],
        ),
        (
            "rar5.rar",
            "RAR 5",
            &[
                ("folder/한글.txt", "Store"),
                ("notes.txt", "RAR 5 Normal, 128 KiB"),
                ("code.bin", "RAR 5 Normal, 128 KiB"),
                ("sound.bin", "RAR 5 Normal, 128 KiB"),
                ("picture.bin", "RAR 5 Normal, 128 KiB"),
                ("empty.txt", "Store"),
            ],
        ),
        (
            "rar5-arm.rar",
            "RAR 5",
            &[("arm.bin", "RAR 5 Normal, 128 KiB")],
        ),
        (
            "rar5-stored.rar",
            "RAR 5, locked, recovery record",
            &[("folder/한글.txt", "Store")],
        ),
        ("rar7.rar", "RAR 7", &[("x.txt", "RAR 7 Normal, 128 KiB")]),
        (
            "rar5-versions.rar",
            "RAR 5",
            &[("v.txt;1", "Store"), ("v.txt", "Store")],
        ),
    ];
    for (name, variant, files) in expected {
        let mut archive = open(&fixture(name));
        let info = archive.info();
        assert_eq!(info.format, "rar");
        assert_eq!(info.variant.as_deref(), Some(variant));
        assert!(!info.damaged && !info.encrypted, "{name}");
        let is_file = |e: &&Entry| e.meta.kind.is_file();
        let listed = archive.entries().iter().filter(is_file);
        let methods: Vec<_> = listed
            .map(|e| (&*e.path, e.method.as_deref().unwrap()))
            .collect();
        assert_eq!(methods, files, "{name}");
        for entry in archive.entries().iter().filter(is_file) {
            let data = content(&entry.path);
            assert_eq!(entry.size, Some(data.len() as u64));
            assert_eq!(entry.crc32, Some(crc32fast::hash(&data)));
        }
        let all = archive.entries().len();
        assert_eq!(intact(&read_all(&mut archive)).len(), all, "{name}");
    }
}

#[test]
fn metadata_in_both_formats() {
    let precise = time::from_unix_nanos(TIME, 123_456_700);
    for (name, modified) in [("rar5.rar", precise), ("rar4.rar", local_time())] {
        let archive = open(&fixture(name));
        let comment = "A comment.\nSecond line: 한글\n";
        assert_eq!(archive.info().comment.as_deref(), Some(comment));
        for entry in archive.entries() {
            let meta = &entry.meta;
            assert_eq!(meta.modified, modified, "{name}");
            // The files were made shortly before the archives.
            for time in [meta.accessed.unwrap(), meta.created.unwrap()] {
                let days = time::to_unix_nanos(time).0 / 86_400;
                assert!((20_811..=20_813).contains(&days), "{days}");
            }
            assert_eq!(meta.user.as_deref(), Some("root"));
            assert_eq!(meta.group.as_deref(), Some("root"));
            assert_eq!(entry.raw_path, None);
        }
        let mode = |path| entry(&archive, path).meta.unix_mode;
        assert_eq!(mode("notes.txt"), Some(0o640));
        assert_eq!(mode("empty.txt"), Some(0o644));
        assert_eq!(mode("folder"), Some(0o755));
        let kind = |path| entry(&archive, path).meta.kind.clone();
        assert_eq!(kind("folder/empty"), EntryKind::Directory);
        let target = || "notes.txt".to_owned();
        assert_eq!(kind("link"), EntryKind::Symlink { target: target() });
        if name == "rar5.rar" {
            assert_eq!(kind("hard.txt"), EntryKind::Hardlink { target: target() });
            assert_eq!(kind("copy.txt"), EntryKind::Copy { target: target() });
        }
    }
}

/// When RAR 3 or 4 adds a file to an archive, it leaves out the precise times of
/// all the others, but not the flag that announces them.
#[test]
fn archives_that_were_changed_later() {
    let mut archive = open(&fixture("rar4-changed.rar"));
    assert_eq!(intact(&read_all(&mut archive)), ["notes.txt", "copy.txt"]);
    let notes = &entry(&archive, "notes.txt").meta;
    assert_eq!((notes.modified, notes.accessed), (local_time(), None));
}

#[test]
fn metadata_from_windows() {
    let archive = open(&fixture("rar2.rar"));
    let comment = "A comment.\r\nSecond line.\r\n";
    assert_eq!(archive.info().comment.as_deref(), Some(comment));
    let notes = &entry(&archive, "notes.txt").meta;
    assert_eq!(notes.comment.as_deref(), Some("About a file.\r\n"));
    assert_eq!(notes.dos_attributes, Some(0x20));
    assert_eq!(notes.unix_mode, None);
    assert_eq!(notes.modified, local_time());
    assert_eq!(
        entry(&archive, "folder/empty").meta.kind,
        EntryKind::Directory
    );
}

#[test]
fn files_and_links_are_restored() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["rar4.rar", "rar5.rar"] {
        let dest = dir.path().join(name);
        fs::create_dir(&dest).unwrap();
        let options = ExtractOptions::new(&dest);
        let mut archive = open(&fixture(name));
        let report = archive.extract(&options, &Ctx::default()).unwrap();
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        for name in ["notes.txt", "copy.txt", "hard.txt", "folder/한글.txt"] {
            let file = report.dest.join(name);
            assert_eq!(fs::read(&file).unwrap(), content(name), "{name}");
            let modified = fs::metadata(&file).unwrap().modified().unwrap();
            let since = modified.duration_since(std::time::UNIX_EPOCH).unwrap();
            let expected = entry(&archive, name).meta.modified.unwrap();
            assert_eq!(since.as_secs() as i64, time::to_unix_nanos(expected).0);
        }
        assert!(report.dest.join("folder/empty").is_dir());
        #[cfg(unix)]
        assert_eq!(
            fs::read_link(report.dest.join("link")).unwrap(),
            Path::new("notes.txt")
        );
    }
}

/// RAR gives such files the largest dictionary and learns the size too late.
#[test]
fn files_of_unknown_size() {
    let mut archive = open(&fixture("rar5-stdin.part1.rar"));
    let notes = &archive.entries()[0];
    assert_eq!(notes.size, Some(content("notes.txt").len() as u64));
    assert_eq!(notes.method.as_deref(), Some("RAR 5 Normal, 32 MiB"));
    assert_eq!(intact(&read_all(&mut archive)), ["notes.txt"]);
}

/// Files of solid archives need those before them, whatever was read last.
#[test]
fn any_selection_of_solid_archives() {
    for name in [
        "rar2-audio.rar",
        "rar2-volumes.rar",
        "rar4-text.rar",
        "rar4-hidden.rar",
        "rar5-solid.rar",
        "rar5-hidden.part01.rar",
    ] {
        let mut archive = open(&fixture(name));
        assert!(archive.info().solid, "{name}");
        let count = archive.entries().len();
        let paths: Vec<_> = archive.entries().iter().map(|e| e.path.clone()).collect();
        for set in 0..1u32 << count {
            let chosen = |i: &usize| set >> i & 1 != 0;
            let selection: Selection = (0..count).filter(chosen).collect();
            let expected: Vec<_> = (0..count).filter(chosen).map(|i| &*paths[i]).collect();
            let found = read_selected(&mut archive, &selection);
            assert_eq!(intact(&found), expected, "{name}");
        }
        let reader = archive.reader();
        assert!((0..count).all(|i| reader.block(i) == 0));
    }
}

/// A slow disk, and somebody who loses patience when a place has been reached.
struct Slow {
    data: Vec<u8>,
    patience: Mutex<(usize, CancelToken)>,
}

impl Slow {
    fn open(data: Vec<u8>) -> (Arc<Slow>, Archive) {
        let patience = Mutex::new((usize::MAX, CancelToken::new()));
        let source = Arc::new(Slow { data, patience });
        let input = Input::from_source(source.clone(), "x.rar");
        let archive = engine().open_input(input, &OpenOptions::default(), &Ctx::default());
        (source, archive.unwrap())
    }

    /// Cancel when everything before `place` has been read.
    fn cancel_at(&self, place: usize) -> Ctx {
        let token = CancelToken::new();
        *self.patience.lock().unwrap() = (place, token.clone());
        Ctx::builder().cancel(token).build()
    }

    fn cancel_now(&self) {
        self.patience.lock().unwrap().1.cancel();
    }
}

impl Source for Slow {
    fn size(&self) -> u64 {
        self.data.len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let patience = self.patience.lock().unwrap();
        let left = patience.0.saturating_sub(offset as usize);
        let len = buf.len().min(5).min(left.max(1));
        if len >= left {
            patience.1.cancel();
        }
        self.data.read_at(offset, &mut buf[..len])
    }
}

/// Whatever was going on when it was cancelled, the open archive stays usable.
#[test]
fn cancelling_and_trying_again() {
    for name in ["rar2-audio.rar", "rar4-text.rar", "rar5-solid.rar"] {
        let (source, mut archive) = Slow::open(load(name));
        let last = archive.entries().len() - 1;
        for place in (0..source.data.len()).step_by(97) {
            for first_try in [last - 1, last] {
                let ctx = source.cancel_at(place);
                let mut sink = |_: &Entry, data: &mut dyn Read| {
                    data.read_to_end(&mut Vec::new())?;
                    Ok(Flow::Continue)
                };
                let selection = [first_try].into_iter().collect();
                if let Err(error) = archive.read_entries(&selection, &ctx, &mut sink) {
                    assert_eq!(error.code(), ErrorCode::Cancelled, "{name}, {place}");
                }
                source.cancel_at(usize::MAX);
                let found = read_selected(&mut archive, &[last].into_iter().collect());
                assert_eq!(found[0].1.as_ref().err(), None, "{name}, {place}");
                intact(&found);
            }
        }
    }
}

/// Later files depend on the end of the one that is cancelled, no matter whether
/// it was wanted itself.
#[test]
fn cancelling_in_the_middle_of_a_solid_archive() {
    const ZEROS: usize = 1_100_000;
    let codes = [
        Code::of(306, &[(0, 1), (1, 2), (262, 2)]),
        Code::of(64, &[(0, 1)]),
        Code::of(16, &[(0, 1)]),
        Code::of(44, &[(0, 1)]),
    ];
    let [main, distances, ..] = &codes;
    let file = |size: usize, solid, data| NewFile {
        size: size as u64,
        method: 3 << 7,
        solid,
        data,
    };

    // The last byte has a block of its own.
    let mut zeros = BitWriter::default();
    put_lengths(&mut zeros, &codes.each_ref());
    (0..ZEROS).for_each(|_| main.put(&mut zeros, 0));
    let mut one = BitWriter::default();
    main.put(&mut one, 1);
    let mut large = Vec::new();
    put_block(&mut large, &zeros, true, false);
    let before_last = large.len();
    put_block(&mut large, &one, false, true);

    let twice_the_byte_before = || {
        let mut bits = BitWriter::default();
        put_lengths(&mut bits, &codes.each_ref());
        main.put(&mut bits, 262);
        distances.put(&mut bits, 0);
        let mut data = Vec::new();
        put_block(&mut data, &bits, true, true);
        file(2, true, data)
    };
    let archive = rar5(&[
        file(ZEROS + 1, false, large),
        twice_the_byte_before(),
        twice_the_byte_before(),
    ]);
    let first = blocks(&archive).into_iter().find(Block::is_file).unwrap();
    let place = first.data.start + before_last;

    let (source, mut archive) = Slow::open(archive);
    let read = |archive: &mut Archive, index, ctx: &Ctx, len| {
        let mut found = Vec::new();
        let mut sink = |_: &Entry, data: &mut dyn Read| {
            data.take(len).read_to_end(&mut found)?;
            Ok(Flow::Continue)
        };
        let result = archive.read_entries(&Selection::from_iter([index]), ctx, &mut sink);
        result.map(|()| found)
    };

    // Somebody has seen enough, and what was left of it is cancelled.
    let ctx = source.cancel_at(usize::MAX);
    assert_eq!(read(&mut archive, 0, &ctx, 2).unwrap(), [0, 0]);
    source.cancel_now();
    let last = read(&mut archive, 2, &Ctx::default(), u64::MAX);
    assert_eq!(last.unwrap(), [1, 1]);

    for index in [0, 1] {
        let ctx = source.cancel_at(place);
        let error = read(&mut archive, index, &ctx, u64::MAX).unwrap_err();
        assert_eq!(error.code(), ErrorCode::Cancelled);
        let last = read(&mut archive, 2, &Ctx::default(), u64::MAX);
        assert_eq!(last.unwrap(), [1, 1], "after {index}");
    }
}

#[test]
fn a_sink_may_leave_files_unread() {
    for name in ["rar4-text.rar", "rar5-solid.rar"] {
        let mut archive = open(&fixture(name));
        let mut last = Vec::new();
        let mut sink = |entry: &Entry, data: &mut dyn Read| {
            if entry.path == "copy.txt" {
                data.read_to_end(&mut last)?;
            } else {
                data.read_exact(&mut [0; 5]).ok();
            }
            Ok(Flow::Continue)
        };
        archive
            .read_entries(&Selection::All, &Ctx::default(), &mut sink)
            .unwrap();
        assert_eq!(last, content("copy.txt"), "{name}");
    }
}

#[test]
fn several_threads() {
    let ctx = Ctx::builder().threads(3).build();
    for name in ARCHIVES {
        let mut archive = open(&fixture(name));
        let report = archive.test(&Selection::All, &ctx).unwrap();
        assert!(report.is_ok(), "{name}: {report:?}");
    }
    let mut archive = open(&fixture("rar4-filters.rar"));
    let reader = archive.reader();
    assert!((0..6).all(|i| reader.block(i) == i));
    let mut other = reader.fork().unwrap();
    let mut count = 0;
    let mut sink = |entry: &Entry, data: &mut dyn Read| {
        let mut found = Vec::new();
        data.read_to_end(&mut found)?;
        assert_eq!(found, content(&entry.path));
        count += 1;
        Ok(Flow::Continue)
    };
    let last_first = Selection::from_iter([5]);
    for selection in [last_first, Selection::All] {
        other
            .read_entries(&selection, &Ctx::default(), &mut sink)
            .unwrap();
    }
    assert_eq!(count, 7);
}

/// The part in front is a program in reality.
#[test]
fn self_extracting_archives() {
    for name in ["rar2.rar", "rar4-password.rar", "rar5-solid.rar"] {
        let mut data = b"MZ".to_vec();
        data.resize(70_000, 0x90);
        // Something that only looks like the beginning of an archive.
        data.extend(b"Rar!\x1a\x07\x00 and Rar!\x1a\x07\x01\x00");
        data.resize(99_999, 0x90);
        data.extend(load(name));
        let mut archive = open_bytes(data, &with_password(PASSWORD)).unwrap();
        assert_eq!(archive.info().sfx_offset, 99_999);
        let all = archive.entries().len();
        assert_eq!(intact(&read_all(&mut archive)).len(), all);
    }
}

#[test]
fn recognition_by_content() {
    let handler = &babydeer_rar::handlers()[0];
    let confidence = |head: &[u8]| {
        let source: SharedSource = Arc::new(head.to_vec());
        let probe = Probe {
            head,
            source: &source,
            name: "",
        };
        handler.probe(&probe).map(|(_, confidence)| confidence)
    };
    for name in ["rar2.rar", "rar4.rar", "rar5.rar", "rar5-hidden.part01.rar"] {
        assert_eq!(confidence(&load(name)), Some(Confidence::CERTAIN));
    }
    assert_eq!(confidence(b"Rar!\x1a\x07\x00"), Some(Confidence::STRONG));
    assert_eq!(confidence(b"RE~^\x07\x00"), Some(Confidence::WEAK));
    assert_eq!(confidence(b"Rar!\x1a"), None);
    assert_eq!(confidence(b""), None);
}
