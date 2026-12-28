//! Tests of the writer that look at its archives from the inside.

use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

use babydeer_core::{
    Ctx, Engine, EntryKind, ErrorCode, Limits, Metadata, Password,
    ctx::CancelToken,
    format::OpenOptions,
    ops::{EditRequest, RepackRequest},
    reader::{Flow, Selection},
    testing::{Rng, TestBox},
    writer::{CreateOptions, EntryData, NewEntry, WriteSummary},
};

use crate::{
    pack::{BLOCK_MAX, BlockPacker, PART, Packing},
    record::{FILE_LEN, Method, TEXT_LEGACY, magic},
};

/// Creates archives in a folder of its own.
struct Lab {
    engine: Engine,
    dir: tempfile::TempDir,
    ctx: Ctx,
}

type Content<'a> = (&'a str, EntryData<'a>);

impl Lab {
    fn new() -> Self {
        Self::with_threads(4)
    }

    fn with_threads(threads: usize) -> Self {
        Lab {
            engine: Engine::new(crate::handlers()),
            dir: tempfile::tempdir().unwrap(),
            ctx: Ctx::builder().threads(threads).build(),
        }
    }

    fn edit(&self, request: &EditRequest) {
        let opening = OpenOptions::default();
        let archive = self.engine.open(self.path(), &opening, &self.ctx);
        self.engine
            .edit(archive.unwrap(), request, &self.ctx)
            .unwrap();
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join("test.egg")
    }

    fn try_create<'a>(
        &self,
        options: &CreateOptions,
        entries: impl IntoIterator<Item = Content<'a>>,
    ) -> babydeer_core::Result<WriteSummary> {
        let entries = entries.into_iter().map(|(path, data)| NewEntry {
            path: path.to_owned(),
            meta: Metadata::default(),
            data,
        });
        self.try_add(options, entries)
    }

    fn try_add<'a>(
        &self,
        options: &CreateOptions,
        entries: impl IntoIterator<Item = NewEntry<'a>>,
    ) -> babydeer_core::Result<WriteSummary> {
        let mut writer = self
            .engine
            .create(self.path(), None, options, true, &self.ctx)?;
        for entry in entries {
            writer.add(entry, &self.ctx)?;
        }
        writer.finish(&self.ctx)
    }

    fn create<'a>(
        &self,
        options: &CreateOptions,
        entries: impl IntoIterator<Item = Content<'a>>,
    ) -> WriteSummary {
        self.try_create(options, entries).unwrap()
    }

    fn read(&self, path: &Path, password: Option<&str>) -> Vec<(String, Vec<u8>)> {
        let options = OpenOptions {
            passwords: std::sync::Arc::new(babydeer_core::password::Passwords::new(
                password.map(Password::new),
            )),
            ..OpenOptions::default()
        };
        let ctx = Ctx::default();
        let mut archive = self.engine.open(path, &options, &ctx).unwrap();
        let mut all = Vec::new();
        archive
            .read_entries(
                &Selection::All,
                &ctx,
                &mut |entry: &babydeer_core::Entry, data: &mut dyn Read| {
                    let mut content = Vec::new();
                    data.read_to_end(&mut content)?;
                    all.push((entry.path.clone(), content));
                    Ok(Flow::Continue)
                },
            )
            .unwrap();
        all
    }
}

/// Method and unpacked size of the blocks of an archive. Their content is skipped,
/// because encrypted data may contain anything, also what looks like the head of a
/// block.
fn blocks(archive: &[u8]) -> Vec<(u8, u64)> {
    let start = magic::BLOCK.to_le_bytes();
    let mut blocks = Vec::new();
    let mut at = 0;
    while let Some(head) = archive.get(at..at + 18) {
        if !head.starts_with(&start) {
            at += 1;
            continue;
        }
        let field = |i: usize| u32::from_le_bytes(head[i..i + 4].try_into().unwrap());
        blocks.push((head[4], field(6).into()));
        at += head.len() + field(10) as usize;
    }
    blocks
}

fn block_sizes(archive: &[u8]) -> Vec<u64> {
    blocks(archive).into_iter().map(|(_, size)| size).collect()
}

/// What `size` bytes become if they are cut into pieces of `len`.
fn pieces(size: u64, len: u64) -> Vec<u64> {
    let starts = (0..size).step_by(len as usize);
    starts.map(|start| len.min(size - start)).collect()
}

fn options(method: &str, level: u8) -> CreateOptions {
    CreateOptions {
        method: Some(method.into()),
        level,
        ..CreateOptions::default()
    }
}

fn stream<'a>(reader: impl Read + 'a, size: Option<u64>) -> EntryData<'a> {
    let reader = Box::leak(Box::new(reader));
    EntryData::Stream { reader, size }
}

#[test]
fn large_files_have_several_blocks() {
    let lab = Lab::new();
    let data = Rng(1).text(1_000_000);
    let three = 3 * BLOCK_MAX;
    let file = lab.dir.path().join("data");
    fs::write(&file, &data).unwrap();
    for method in ["store", "deflate", "bzip2", "lzma"] {
        for encryption in [None, Some("zipcrypto"), Some("aes256"), Some("lea128")] {
            let password = encryption.map(|_| "secret");
            let options = CreateOptions {
                encryption: encryption.map(str::to_owned),
                password: password.map(Password::new),
                ..options(method, 1)
            };
            let entries = || {
                let file = EntryData::File {
                    file: File::open(&file).unwrap(),
                    path: file.clone(),
                };
                [
                    ("file", file),
                    ("stream", stream(&data[..], None)),
                    ("three blocks", stream((&data[..]).take(three), Some(three))),
                    ("wrong size", stream(&data[1..], Some(12_345))),
                ]
            };
            let what = format!("{method} {encryption:?}");
            let summary = lab.create(&options, entries());
            assert!(
                summary.failures.is_empty() && summary.entries == 4,
                "{what}"
            );
            let read = lab.read(&lab.path(), password);
            assert!(read[0].1 == data && read[1].1 == data, "{what}");
            assert!(read[2].1 == data[..three as usize], "{what}");
            assert!(read[3].1 == data[1..], "{what}");
            // Only one thread can work on an LZMA block, so they are smaller. Bandizip
            // cannot decrypt LEA in more than one block.
            let len = match (method, encryption) {
                ("lzma", None | Some("zipcrypto" | "aes256")) => PART,
                _ => BLOCK_MAX,
            };
            let lengths = [1_000_000, 1_000_000, three, 999_999];
            let sizes = lengths.map(|size| pieces(size, len)).concat();
            assert_eq!(block_sizes(&fs::read(lab.path()).unwrap()), sizes, "{what}");
        }
    }
}

#[test]
fn large_solid_archives_have_several_blocks() {
    let lab = Lab::new();
    let data = Rng(2).text(700_000);
    let options = CreateOptions {
        solid: Some(true),
        ..options("deflate", 3)
    };
    lab.create(
        &options,
        [
            ("first", stream(&data[..1000], None)),
            ("second", stream(&data[1000..], None)),
            ("third", EntryData::Bytes(b"end".to_vec())),
        ],
    );
    let sizes = [BLOCK_MAX, BLOCK_MAX, 700_003 - 2 * BLOCK_MAX];
    let bytes = fs::read(lab.path()).unwrap();
    assert_eq!(block_sizes(&bytes), sizes);
    let read = lab.read(&lab.path(), None);
    assert!(read[0].1 == data[..1000] && read[1].1 == data[1000..] && read[2].1 == b"end");

    // The blocks are taken over if nothing but a name changes.
    lab.edit(&EditRequest {
        rename: [(1, "2nd".into())].into(),
        options,
        ..EditRequest::default()
    });
    let edited = fs::read(lab.path()).unwrap();
    assert_eq!(edited.len(), bytes.len() - 3);
    assert!(edited.ends_with(&bytes[bytes.len() - 50_000..]));
    assert_eq!(lab.read(&lab.path(), None)[1].0, "2nd");
}

#[test]
fn solid_archives_stay_solid() {
    let lab = Lab::new();
    let added = lab.dir.path().join("added");
    fs::write(&added, "new content").unwrap();
    let data = Rng(5).text(90_000);
    let names = ["one", "two", "three", "four"];
    let entries = || {
        let empty = [("empty", EntryData::Bytes(Vec::new()))];
        let pieces = names.iter().zip(data.chunks(30_000 - 1));
        let files = pieces.map(|(name, piece)| (*name, stream(piece, None)));
        files.chain(empty)
    };
    let solid = CreateOptions {
        solid: Some(true),
        ..CreateOptions::default()
    };
    let requests = [
        EditRequest {
            delete: [1].into(),
            ..EditRequest::default()
        },
        EditRequest {
            delete: [4].into(),
            ..EditRequest::default()
        },
        EditRequest {
            add: vec![added],
            rename: [(3, "4".into())].into(),
            ..EditRequest::default()
        },
        EditRequest {
            new_folders: vec!["folder".into()],
            ..EditRequest::default()
        },
    ];
    let expected = [
        &["one", "three", "four", "empty"][..],
        &["one", "two", "three", "four"],
        &["one", "two", "three", "4", "empty", "added"],
        &["one", "two", "three", "four", "empty", "folder"],
    ];
    for (request, expected) in requests.iter().zip(expected) {
        lab.create(&solid, entries());
        lab.edit(request);
        let opening = OpenOptions::default();
        let archive = lab.engine.open(lab.path(), &opening, &lab.ctx).unwrap();
        assert!(archive.info().solid, "{expected:?}");
        let read = lab.read(&lab.path(), None);
        let found: Vec<_> = read.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(found, expected);
        for (name, content) in &read {
            let number = names.iter().position(|n| n == name);
            match (number, name.as_str()) {
                (Some(i), _) => assert!(*content == data.chunks(30_000 - 1).nth(i).unwrap()),
                (None, "4") => assert!(*content == data.chunks(30_000 - 1).nth(3).unwrap()),
                (None, "added") => assert_eq!(content, b"new content"),
                _ => assert!(content.is_empty()),
            }
        }
    }
}

/// Fails after `good` bytes.
struct Failing {
    good: usize,
}

impl Read for Failing {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.good == 0 {
            return Err(io::Error::other("bad sector"));
        }
        let n = buf.len().min(self.good);
        buf[..n].fill(b'x');
        self.good -= n;
        Ok(n)
    }
}

#[test]
fn input_that_cannot_be_read() {
    let lab = Lab::new();
    let failing = |good, size| stream(Failing { good }, size);
    for (method, solid, password) in [
        ("deflate", false, None),
        ("deflate", true, None),
        ("deflate", false, Some("aes256")),
        ("store", false, Some("zipcrypto")),
    ] {
        let options = CreateOptions {
            solid: Some(solid),
            encryption: password.map(str::to_owned),
            password: password.map(Password::new),
            ..options(method, 1)
        };
        let good = 400_000;
        let summary = lab.create(
            &options,
            [
                ("before", EntryData::Bytes(b"before".to_vec())),
                ("small", failing(1000, Some(5000))),
                ("large", failing(good, Some(600_000))),
                ("unknown size", failing(good, None)),
                ("after", EntryData::Bytes(b"after".to_vec())),
            ],
        );
        let failures: Vec<_> = summary.failures.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(failures, ["small", "large", "unknown size"]);
        assert!(summary.failures[0].message.contains("bad sector"));
        assert_eq!(summary.entries, 4);
        let read = lab.read(&lab.path(), password);
        let names: Vec<_> = read.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["before", "large", "unknown size", "after"]);
        assert!(read[0].1 == b"before" && read[3].1 == b"after");
        // Zeros stand for what is missing of the expected size.
        let (start, rest) = read[1].1.split_at(good);
        assert!(start.iter().all(|&b| b == b'x') && rest.iter().all(|&b| b == 0));
        assert_eq!(rest.len(), 200_000);
        assert_eq!(read[2].1.len(), good);
    }
}

/// Trying to pack photos and the like once more would only take time.
#[test]
fn noise_is_kept_as_it_is() {
    // Two percent of it are repetitions, so LZMA would save a little.
    let mut noise = Rng(5).bytes(3 * PART as usize);
    for at in (5_000..noise.len()).step_by(10_000) {
        noise.copy_within(at - 3_000..at - 2_800, at);
    }
    for store_incompressible in [true, false] {
        let lab = Lab::new();
        let options = CreateOptions {
            store_incompressible,
            ..options("lzma", 5)
        };
        let small = &noise[..50_000];
        let entries = [
            ("small", stream(small, None)),
            ("large", stream(&noise[..], None)),
        ];
        lab.create(&options, entries);
        let (method, len) = match store_incompressible {
            true => (Method::Store as u8, BLOCK_MAX),
            false => (Method::Lzma as u8, PART),
        };
        let mut expected = vec![(method, 50_000)];
        expected.extend(pieces(3 * PART, len).iter().map(|&size| (method, size)));
        assert_eq!(blocks(&fs::read(lab.path()).unwrap()), expected);
        let read = lab.read(&lab.path(), None);
        assert!(read[0].1 == small && read[1].1 == noise);
    }
}

/// LZMA hands over its output byte by byte, and each write to a file takes time.
#[test]
fn packed_data_is_written_in_large_pieces() {
    #[derive(Default)]
    struct Count(usize);
    impl Write for Count {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.0 += 1;
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let data = Rng(9).bytes(BLOCK_MAX as usize);
    for method in [Method::Store, Method::Deflate, Method::Bzip2, Method::Lzma] {
        let packing = Packing {
            method,
            level: 1,
            ..Packing::STORE
        };
        let mut packer = BlockPacker::new(packing, None, 1, Count::default()).unwrap();
        packer.feed(&mut &data[..]).unwrap();
        let (block, writes) = packer.finish().unwrap();
        assert!(block.packed as usize >= data.len(), "{method:?}");
        assert!(writes.0 < 100, "{method:?}: {} times", writes.0);
    }
}

/// Bandizip unpacks all blocks of a file with the method of the first one.
#[test]
fn all_blocks_of_a_file_have_the_same_method() {
    let lab = Lab::new();
    let mut rng = Rng(7);
    let (text, noise) = (rng.text(PART as usize), rng.bytes(2 * PART as usize));
    let text_first = [&text[..], &noise].concat();
    let noise_first = [&noise[..], &text].concat();
    let file = |name: &str, content: &[u8]| {
        let path = lab.dir.path().join(name);
        fs::write(&path, content).unwrap();
        let file = File::open(&path).unwrap();
        EntryData::File { file, path }
    };
    for encryption in [None, Some("zipcrypto"), Some("aes256")] {
        let password = encryption.map(|_| "secret");
        let options = CreateOptions {
            encryption: encryption.map(str::to_owned),
            password: password.map(Password::new),
            ..options("lzma", 5)
        };
        let entries = [
            ("text first", file("text", &text_first)),
            ("noise first", file("noise", &noise_first)),
            ("text first in a stream", stream(&text_first[..], None)),
            // What comes later is not known when the first block is written.
            ("noise first in a stream", stream(&noise_first[..], None)),
        ];
        lab.create(&options, entries);
        let mut expected = vec![(Method::Lzma as u8, PART); 9];
        let kept = pieces(3 * PART, BLOCK_MAX);
        expected.extend(kept.iter().map(|&size| (Method::Store as u8, size)));
        let found = blocks(&fs::read(lab.path()).unwrap());
        assert_eq!(found, expected, "{encryption:?}");
        let read = lab.read(&lab.path(), password);
        let contents = [&text_first, &noise_first, &text_first, &noise_first];
        assert!(read.iter().map(|(_, content)| content).eq(contents));
    }
}

/// Bandizip cannot open such archives, and there is little to gain.
#[test]
fn archives_with_bzip2_are_not_solid() {
    let lab = Lab::new();
    for (method, solid) in [("bzip2", false), ("deflate", true), ("lzma", true)] {
        let options = CreateOptions {
            solid: Some(true),
            ..options(method, 5)
        };
        let entries = ["first", "second"].map(|name| (name, stream(&b"content"[..], None)));
        lab.create(&options, entries);
        let opening = OpenOptions::default();
        let archive = lab.engine.open(lab.path(), &opening, &lab.ctx).unwrap();
        assert_eq!(archive.info().solid, solid, "{method}");
        let read = lab.read(&lab.path(), None);
        assert!(read.iter().all(|(_, content)| content == b"content"));
    }
}

/// Packing takes much longer than reading, so the latter must not count as progress.
#[test]
fn progress_is_complete_at_the_end() {
    let text = Rng(6).text(1_000_000);
    let lab = Lab::new();
    let file = lab.dir.path().join("data");
    fs::write(&file, &text).unwrap();
    for method in ["store", "deflate", "bzip2", "lzma"] {
        for solid in [false, true] {
            let options = CreateOptions {
                solid: Some(solid),
                ..options(method, 1)
            };
            let ctx = Ctx::default();
            let mut writer = lab
                .engine
                .create(lab.path(), None, &options, true, &ctx)
                .unwrap();
            let entries = [
                ("large", stream(&text[..], None)),
                ("small", stream(&text[..5_000], Some(5_000))),
                (
                    "file",
                    EntryData::File {
                        file: File::open(&file).unwrap(),
                        path: file.clone(),
                    },
                ),
            ];
            for (path, data) in entries {
                let entry = NewEntry {
                    path: path.into(),
                    meta: Metadata::default(),
                    data,
                };
                writer.add(entry, &ctx).unwrap();
            }
            writer.finish(&ctx).unwrap();
            assert_eq!(ctx.done_bytes(), 2_005_000, "{method} {solid}");
        }
    }
}

#[test]
fn threads_make_no_difference() {
    let data = Rng(3).text(1_000_000);
    for (method, solid, volume_size) in [
        ("deflate", false, None),
        ("lzma", false, None),
        ("deflate", true, None),
        ("deflate", false, Some(100_000)),
    ] {
        let archives = [1, 2, 5].map(|threads| {
            let lab = Lab::with_threads(threads);
            let options = CreateOptions {
                solid: Some(solid),
                volume_size,
                ..options(method, 1)
            };
            let names: Vec<String> = (0..40).map(|i| format!("{i}.txt")).collect();
            let small = names.iter().enumerate();
            let small = small.map(|(i, name)| (&**name, stream(&data[i * 999..i * 5000], None)));
            let large = [("large", stream(&data[..], None))];
            let summary = lab.create(&options, small.chain(large));
            let volumes = summary.files.iter().map(|path| fs::read(path).unwrap());
            volumes.collect::<Vec<_>>()
        });
        assert!(archives[0].len() > 1 || volume_size.is_none());
        assert!(archives[0] == archives[1] && archives[0] == archives[2]);
    }
}

/// Put every byte of the records between two files at the end of a volume once.
#[test]
fn volumes_end_anywhere() {
    const SIZE: usize = 64 << 10;
    const PREFIX: usize = 33;
    let end = 4;
    let describing = [
        (magic::FILE, 16),
        (magic::NAME, 7 + "second".len()),
        (magic::WINDOWS_INFO, 16),
        (magic::END, end),
        (magic::BLOCK, 18 + end),
    ];
    let head = |name: &str| 16 + 7 + name.len() + 16 + end + 18 + end;
    let lab = Lab::new();
    let options = CreateOptions {
        volume_size: Some(SIZE as u64),
        ..options("store", 0)
    };
    let second = b"content of the second file";
    for before in 0..head("second") + 4 {
        let first = Rng(4).bytes(SIZE - PREFIX - head("first") - before);
        let entries = [
            ("first", stream(&first[..], None)),
            ("second", EntryData::Bytes(second.to_vec())),
        ];
        let summary = lab.create(&options, entries);
        let read = lab.read(&summary.files[0], None);
        assert!(read[0].1 == first && read[1].1 == second, "{before}");
        let volumes: Vec<_> = summary.files.iter().map(|f| fs::read(f).unwrap()).collect();
        let [one, two] = &volumes[..] else {
            panic!("two volumes expected");
        };
        // The first record that does not fit begins the next volume, and nothing
        // fills the hole it leaves.
        let mut room = before;
        let moved = describing.iter().find(|(_, len)| {
            let rest = room.checked_sub(*len);
            room = rest.unwrap_or(room);
            rest.is_none()
        });
        match moved {
            Some((magic, _)) => {
                assert_eq!(one.len(), SIZE - room, "{before}");
                assert_eq!(two[PREFIX..PREFIX + 4], magic.to_le_bytes(), "{before}");
            }
            None => assert_eq!(one.len(), SIZE, "{before}"),
        }
    }
}

/// Some programs look in the whole folder for the volume with the number they need.
#[test]
fn volumes_of_other_sizes_have_other_numbers() {
    let data = Rng(8).bytes(200_000);
    let numbers = |size: u64| {
        let options = CreateOptions {
            volume_size: Some(size),
            ..options("store", 0)
        };
        let lab = Lab::new();
        let summary = lab.create(&options, [("file", stream(&data[..], None))]);
        let number = |path| u32::from_le_bytes(fs::read(path).unwrap()[6..10].try_into().unwrap());
        summary.files.iter().map(number).collect::<Vec<_>>()
    };
    let (one, two) = (numbers(70_000), numbers(80_000));
    assert_eq!((one.len(), two.len()), (3, 3));
    assert!(one.iter().all(|number| !two.contains(number)));
    assert_eq!(one, numbers(70_000));
}

#[test]
fn only_empty_folders_are_stored() {
    let lab = Lab::new();
    let folder = |path: &str| NewEntry {
        path: path.to_owned(),
        meta: Metadata {
            kind: EntryKind::Directory,
            ..Metadata::default()
        },
        data: EntryData::Empty,
    };
    let file = |path: &str| NewEntry {
        path: path.to_owned(),
        meta: Metadata::default(),
        data: EntryData::Bytes(path.as_bytes().to_vec()),
    };
    let names = |entries: Vec<NewEntry<'_>>| {
        lab.try_add(&CreateOptions::default(), entries).unwrap();
        let entries = lab.read(&lab.path(), None);
        entries
            .into_iter()
            .map(|(path, _)| path)
            .collect::<Vec<_>>()
    };
    let nested = vec![
        folder("a"),
        folder("a/b"),
        file("a/b/c.txt"),
        folder("a/empty"),
        folder("d"),
        folder("d/e"),
    ];
    assert_eq!(names(nested), ["a/b/c.txt", "a/empty", "d/e"]);
    let late = vec![file("x/y"), folder("x"), folder("xy"), folder("z")];
    assert_eq!(names(late), ["x/y", "xy", "z"]);
}

#[test]
fn what_the_format_lacks_is_reported() {
    let lab = Lab::new();
    let entry = |path: &str, meta: Metadata| NewEntry {
        path: path.to_owned(),
        meta,
        data: EntryData::Bytes(b"x".to_vec()),
    };
    let time = |text: &str| Metadata {
        modified: Some(text.parse().unwrap()),
        comment: Some("two\nlines\r\n".into()),
        ..Metadata::default()
    };
    let long = Metadata {
        comment: Some("x".repeat(65_536)),
        ..Metadata::default()
    };
    let entries = [
        entry("back\\slash", time("2024-05-06T07:08:09.75Z")),
        entry("too early", time("1600-05-06T07:08:09Z")),
        entry("comment", long),
    ];
    lab.try_add(&CreateOptions::default(), entries).unwrap();
    let mut codes: Vec<_> = lab.ctx.warnings().into_iter().map(|w| w.code).collect();
    codes.sort();
    assert_eq!(codes, ["comment_dropped", "name_changed", "time_changed"]);

    let archive = lab
        .engine
        .open(lab.path(), &OpenOptions::default(), &lab.ctx)
        .unwrap();
    let [first, second, third] = archive.entries() else {
        panic!("three entries expected");
    };
    assert_eq!(first.path, "back_slash");
    assert_eq!(first.meta.modified, time("2024-05-06T07:08:09Z").modified);
    let lines = first
        .meta
        .comment
        .as_deref()
        .map(|c| c.replace("\r\n", "|"));
    assert_eq!(lines.as_deref(), Some("two|lines|"));
    assert_eq!(second.meta.modified, None);
    assert_eq!(third.meta.comment, None);

    let link = Metadata {
        kind: EntryKind::Symlink { target: "x".into() },
        ..Metadata::default()
    };
    for (path, meta, code) in [
        ("link", link, ErrorCode::UnsupportedOperation),
        (
            &*"n".repeat(65_536),
            Metadata::default(),
            ErrorCode::InvalidArgument,
        ),
    ] {
        let result = lab.try_add(&CreateOptions::default(), [entry(path, meta)]);
        assert_eq!(result.unwrap_err().code(), code);
    }
}

#[cfg(unix)]
#[test]
fn links_become_what_they_point_to() {
    use std::os::unix::fs::symlink;

    use babydeer_core::ops::CreateRequest;

    let lab = Lab::new();
    let folder = lab.dir.path().join("folder");
    fs::create_dir_all(folder.join("sub")).unwrap();
    fs::write(folder.join("file"), "content").unwrap();
    fs::write(folder.join("sub/other"), "more").unwrap();
    symlink("file", folder.join("link")).unwrap();
    symlink("sub", folder.join("to folder")).unwrap();
    symlink("nowhere", folder.join("broken")).unwrap();
    let request = CreateRequest {
        output: lab.path(),
        inputs: vec![folder],
        ..CreateRequest::default()
    };
    let report = lab.engine.create_from_files(&request, &lab.ctx).unwrap();
    assert_eq!(report.unreadable.len(), 1);
    let read = lab.read(&lab.path(), None);
    let read: Vec<_> = read.iter().map(|(p, c)| (&**p, &**c)).collect();
    let expected: [(&str, &[u8]); 4] = [
        ("folder/file", b"content"),
        ("folder/link", b"content"),
        ("folder/sub/other", b"more"),
        ("folder/to folder/other", b"more"),
    ];
    assert_eq!(read, expected);
}

#[test]
fn links_in_other_archives_are_left_out() {
    let mut lab = Lab::new();
    let mut handlers = crate::handlers();
    handlers.push(std::sync::Arc::new(TestBox));
    lab.engine = Engine::new(handlers);
    let link = EntryKind::Symlink {
        target: "file".into(),
    };
    let data = TestBox::build(&[("file", EntryKind::File, b"x"), ("link", link, b"file")]);
    let source = lab.dir.path().join("source");
    fs::write(&source, data).unwrap();
    let mut source = lab
        .engine
        .open(&source, &OpenOptions::default(), &lab.ctx)
        .unwrap();
    let request = RepackRequest {
        output: lab.path(),
        ..RepackRequest::default()
    };
    lab.engine.repack(&mut source, &request, &lab.ctx).unwrap();
    assert_eq!(lab.read(&lab.path(), None).len(), 1);
    assert_eq!(lab.ctx.warnings()[0].code, "skipped_link");
}

#[test]
fn options_are_checked() {
    let lab = Lab::new();
    let extra = |key: &str, value: &str| CreateOptions {
        extra: [(key.to_owned(), value.to_owned())].into(),
        ..CreateOptions::default()
    };
    let entries = || [("x", EntryData::Bytes(vec![b'x'; 100_000]))];
    for dictionary in ["64k", "1M", "2MB", "268435456"] {
        lab.create(&extra("dictionary", dictionary), entries());
        assert_eq!(lab.read(&lab.path(), None)[0].1.len(), 100_000);
    }
    for (key, value) in [
        ("dictionary", ""),
        ("dictionary", "63K"),
        ("dictionary", "257M"),
        ("dictionary", "99999999999999999999"),
        ("dictionary", "4294967296M"),
        ("dictionary", "1MM"),
        ("posix", "maybe"),
    ] {
        let error = lab.try_create(&extra(key, value), entries()).unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidArgument, "{key}={value}");
    }
    let solid = CreateOptions {
        solid: Some(true),
        ..CreateOptions::default()
    };
    let with_password = CreateOptions {
        password: Some(Password::new("x")),
        ..solid.clone()
    };
    let in_volumes = CreateOptions {
        volume_size: Some(1 << 20),
        ..solid
    };
    for options in [with_password, in_volumes] {
        let error = lab.try_create(&options, entries()).unwrap_err();
        assert_eq!(error.code(), ErrorCode::UnsupportedOperation);
    }
}

#[test]
fn limits_are_respected() {
    let lab = Lab::new();
    let data = Rng(8).text(300_000);
    let entries = ["a", "b", "c"].map(|name| (name, stream(&data[..], None)));
    lab.create(&options("lzma", 5), entries);
    let with = |limits| Ctx::builder().limits(limits).build();
    let open = |ctx: &Ctx| lab.engine.open(lab.path(), &OpenOptions::default(), ctx);

    for (max, enough) in [(2, false), (3, true)] {
        let ctx = with(Limits {
            max_entries: Some(max),
            ..Limits::default()
        });
        match open(&ctx) {
            Ok(archive) => assert!(enough && archive.entries().len() == 3),
            Err(e) => assert!(!enough && e.code() == ErrorCode::LimitExceeded, "{e:?}"),
        }
    }
    // The archive names a dictionary of 16 MiB, but no block needs more than its size.
    for (max, enough) in [(PART - 1_000, false), (PART + 100_000, true)] {
        let ctx = with(Limits {
            max_decoder_memory: Some(max),
            ..Limits::default()
        });
        match open(&ctx).unwrap().read_to_vec(1, 1 << 20, &ctx) {
            Ok((content, _)) => assert!(enough && content == data),
            Err(e) => assert!(!enough && e.code() == ErrorCode::LimitExceeded, "{e:?}"),
        }
    }
}

#[test]
fn size_of_a_file_is_read_when_it_is_added() {
    let lab = Lab::new();
    let path = lab.dir.path().join("log");
    let mut log = File::create(&path).unwrap();
    log.write_all(b"one line\n").unwrap();
    let file = EntryData::File {
        file: File::open(&path).unwrap(),
        path: path.clone(),
    };
    log.write_all(b"another line\n").unwrap();
    lab.create(&options("deflate", 5), [("log", file)]);
    let read = lab.read(&lab.path(), None);
    assert_eq!(read[0].1, b"one line\nanother line\n");
}

#[test]
fn damage_is_passed_only_once() {
    let lab = Lab::new();
    let data = || EntryData::Bytes(b"text ".repeat(100));
    lab.create(
        &options("deflate", 5),
        [("a.txt", data()), ("b.txt", data())],
    );
    let mut bytes = fs::read(lab.path()).unwrap();
    let find = |bytes: &[u8], number: u32| {
        let places = bytes.windows(4).enumerate();
        let mut places = places.filter(|(_, b)| **b == number.to_le_bytes());
        places.nth(1).unwrap().0
    };
    // The data of the first file is followed by a name that is too short for what it says
    // about itself, but looks like a record otherwise.
    let (file, name) = (find(&bytes, magic::FILE), find(&bytes, magic::NAME));
    assert_eq!(name, file + 4 + FILE_LEN);
    let end = name + 7 + usize::from(bytes[name + 5]);
    bytes.splice(
        name..end,
        [&magic::NAME.to_le_bytes()[..], &[TEXT_LEGACY, 0, 0]].concat(),
    );
    bytes.drain(file..name);
    fs::write(lab.path(), bytes).unwrap();

    let stop = CancelToken::new();
    let ctx = Ctx::builder().cancel(stop.clone()).build();
    let patience = thread::spawn(move || {
        thread::park_timeout(Duration::from_secs(20));
        stop.cancel();
    });
    let opening = OpenOptions {
        lenient: true,
        ..OpenOptions::default()
    };
    let mut archive = lab.engine.open(lab.path(), &opening, &ctx).unwrap();
    archive.list(&ctx).unwrap();
    assert_eq!(archive.entries()[0].path, "a.txt");
    patience.thread().unpark();
    patience.join().unwrap();
}

#[test]
fn a_damaged_metadata_tag_is_reported_and_recovered() {
    let lab = Lab::new();
    let item = NewEntry {
        path: "여행/a.txt".into(),
        meta: Metadata {
            comment: Some("note".into()),
            dos_attributes: Some(2),
            unix_mode: Some(0o640),
            ..Metadata::default()
        },
        data: EntryData::Bytes(b"text".to_vec()),
    };
    let mut options = options("deflate", 5);
    options.extra.insert("posix".into(), "yes".into());
    lab.try_add(&options, [item]).unwrap();
    let good = fs::read(lab.path()).unwrap();
    let opening = OpenOptions {
        lenient: true,
        ..OpenOptions::default()
    };
    for tag in [
        magic::NAME,
        magic::COMMENT,
        magic::WINDOWS_INFO,
        magic::POSIX_INFO,
    ] {
        let place = good
            .windows(4)
            .position(|p| p == tag.to_le_bytes())
            .unwrap();
        for i in 0..4 {
            let mut damaged = good.clone();
            damaged[place + i] ^= 0x80;
            fs::write(lab.path(), damaged).unwrap();
            let result = lab
                .engine
                .open(lab.path(), &OpenOptions::default(), &lab.ctx);
            assert_eq!(result.err().unwrap().code(), ErrorCode::Corrupt);
            let mut archive = lab.engine.open(lab.path(), &opening, &lab.ctx).unwrap();
            assert!(archive.info().damaged);
            let [entry] = archive.entries() else { panic!() };
            assert_eq!(entry.path, "여행/a.txt");
            assert_eq!(entry.meta.comment.as_deref(), Some("note"));
            assert_eq!(entry.meta.dos_attributes, Some(2));
            assert_eq!(entry.meta.unix_mode, Some(0o640));
            assert!(archive.test(&Selection::All, &lab.ctx).unwrap().is_ok());
        }
    }
    // An extension unrelated to the known records is still a valid extra field.
    let mut extra = good;
    let place = extra
        .windows(4)
        .position(|p| p == magic::NAME.to_le_bytes())
        .unwrap();
    extra.splice(place..place, crate::record::record(0x7777_7777, b"abc"));
    fs::write(lab.path(), extra).unwrap();
    assert_eq!(lab.read(&lab.path(), None)[0].0, "여행/a.txt");
}
