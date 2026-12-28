//! What ends up in new and edited archives.

use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

use babydeer_core::{
    Ctx, Engine, Entry, EntryKind, Error, ErrorCode, Metadata, Observer, Password,
    format::OpenOptions,
    ops::{CreateRequest, EditRequest, RepackRequest},
    output::Output,
    password::Passwords,
    reader::{Flow, Selection},
    testing::Rng,
    time::Timestamp,
    writer::{CreateOptions, EntryData, NewEntry, WriteSummary},
};

fn engine() -> Engine {
    Engine::new(babydeer_zip::handlers())
}

fn file<'a>(path: &str, content: impl Into<Vec<u8>>) -> NewEntry<'a> {
    NewEntry {
        path: path.to_owned(),
        meta: Metadata::default(),
        data: EntryData::Bytes(content.into()),
    }
}

fn create(
    path: &Path,
    options: &CreateOptions,
    ctx: &Ctx,
    entries: Vec<NewEntry<'_>>,
) -> Result<WriteSummary, Error> {
    let handler = babydeer_zip::handlers().remove(0);
    let (format, _) = (handler.formats().iter())
        .map(|f| (f, path.extension().unwrap().to_str().unwrap()))
        .find(|(f, ext)| f.extensions.contains(ext))
        .unwrap();
    let out = Output::create(
        path,
        options.volume_size,
        true,
        Output::naming_for(&handler, options),
    )?;
    let mut writer = handler.create(format, out, options, ctx)?;
    for entry in entries {
        writer.add(entry, ctx)?;
    }
    writer.finish(ctx)
}

fn edit(path: &Path, request: &EditRequest, ctx: &Ctx) {
    let archive = engine().open(path, &OpenOptions::default(), ctx).unwrap();
    engine().edit(archive, request, ctx).unwrap();
}

fn unpack(path: &Path, password: Option<&str>) -> Vec<(Entry, Vec<u8>)> {
    let options = OpenOptions {
        passwords: Arc::new(Passwords::new(password.map(Password::new))),
        ..OpenOptions::default()
    };
    let ctx = Ctx::default();
    let mut archive = engine().open(path, &options, &ctx).unwrap();
    let mut files = Vec::new();
    let mut sink = |entry: &Entry, data: &mut dyn Read| {
        let mut content = Vec::new();
        data.read_to_end(&mut content).unwrap();
        files.push((entry.clone(), content));
        Ok(Flow::Continue)
    };
    archive
        .read_entries(&Selection::All, &ctx, &mut sink)
        .unwrap();
    assert!(ctx.warnings().is_empty(), "{:?}", ctx.warnings());
    files
}

/// Files of every size and kind that is handled in its own way.
fn mixture() -> Vec<(&'static str, Vec<u8>)> {
    let mut rng = Rng(5);
    let noise = rng.bytes(700_000);
    let mut half = rng.text(600_000);
    half.extend(&noise);
    vec![
        ("small.txt", rng.text(1000)),
        ("empty", Vec::new()),
        ("noise.bin", noise),
        ("half.bin", half),
        ("large.txt", rng.text(5 << 20)),
        ("large.bin", rng.bytes(5 << 20)),
        // The content counts, not the name.
        ("photo.jpg", rng.text(3000)),
        ("last.txt", rng.text(100_000)),
    ]
}

#[test]
fn the_number_of_threads_makes_no_difference() {
    let dir = tempfile::tempdir().unwrap();
    let files = mixture();
    for method in ["deflate", "xz", "zstd", "bzip2", "lzma", "ppmd"] {
        let options = CreateOptions {
            method: Some(method.to_owned()),
            level: 1,
            ..CreateOptions::default()
        };
        let results = [1, 2, 7].map(|threads| {
            let path = dir.path().join(format!("{method}-{threads}.zipx"));
            let ctx = Ctx::builder().threads(threads).build();
            let entries = files
                .iter()
                .map(|(name, data)| file(name, &**data))
                .collect();
            create(&path, &options, &ctx, entries).unwrap();
            fs::read(path).unwrap()
        });
        assert!(
            results[0] == results[1] && results[1] == results[2],
            "{method}"
        );
        let unpacked = unpack(&dir.path().join(format!("{method}-2.zipx")), None);
        for ((entry, content), (name, expected)) in unpacked.iter().zip(&files) {
            assert_eq!(entry.path, *name);
            assert!(content == expected, "{method}: content of {name}");
            let incompressible = matches!(*name, "noise.bin" | "large.bin" | "empty");
            let stored = entry.method.as_deref() == Some("Store");
            assert_eq!(stored, incompressible, "{method} {name}");
        }
    }
}

#[test]
fn streams_give_the_same_archive_as_files() {
    let dir = tempfile::tempdir().unwrap();
    let options = CreateOptions::default();
    let ctx = Ctx::default();
    // Without a size there has to be room for a larger one, so only small ones.
    let small = |len: &usize| *len < 3 << 20;
    let files = mixture();
    let write =
        |name: &str, kind: usize| {
            let mut readers: Vec<&[u8]> = files.iter().map(|(_, data)| &**data).collect();
            let entries = files.iter().zip(&mut readers).enumerate().map(
                |(number, ((path, data), reader))| {
                    let size = (kind == 1 || !small(&data.len())).then_some(data.len() as u64);
                    let mut entry = file(path, Vec::new());
                    entry.data = match kind {
                        0 => EntryData::Bytes(data.clone()),
                        1 | 2 => EntryData::Stream { reader, size },
                        _ => {
                            let source = dir.path().join(number.to_string());
                            fs::write(&source, data).unwrap();
                            EntryData::File {
                                file: fs::File::open(&source).unwrap(),
                                path: source,
                            }
                        }
                    };
                    entry
                },
            );
            let path = dir.path().join(name);
            create(&path, &options, &ctx, entries.collect()).unwrap();
            path
        };
    let expected = fs::read(write("bytes.zip", 0)).unwrap();
    assert!(fs::read(write("files.zip", 3)).unwrap() == expected);
    for (name, kind) in [("sized.zip", 1), ("unsized.zip", 2)] {
        // A stream cannot be looked at in several places, so that large data that seems
        // to be incompressible may turn out as Deflate without any gain.
        let unpacked = unpack(&write(name, kind), None);
        for ((_, content), (path, expected)) in unpacked.iter().zip(&files) {
            assert!(content == expected, "{name}: {path}");
        }
    }
}

#[test]
fn a_stream_of_unknown_size_can_be_large() {
    let dir = tempfile::tempdir().unwrap();
    let data = Rng(9).text(6 << 20);
    for (n, encryption) in [None, Some("zipcrypto"), Some("aes128")]
        .into_iter()
        .enumerate()
    {
        let path = dir.path().join(format!("{n}.zip"));
        let options = CreateOptions {
            password: encryption.map(|_| Password::new("pw")),
            encryption: encryption.map(str::to_owned),
            ..CreateOptions::default()
        };
        let mut reader = &*data;
        let mut entry = file("data", Vec::new());
        entry.data = EntryData::Stream {
            reader: &mut reader,
            size: None,
        };
        let entries = vec![entry, file("behind", "it")];
        create(&path, &options, &Ctx::default(), entries).unwrap();
        let files = unpack(&path, Some("pw"));
        assert!(files[0].1 == data && files[1].1 == b"it", "{encryption:?}");
    }
}

/// Yields zeros for a while and then fails.
struct Broken(u64);

impl Read for Broken {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.0 == 0 {
            return Err(io::Error::other("bad sector"));
        }
        let n = buf.len().min(self.0 as usize);
        buf[..n].fill(1);
        self.0 -= n as u64;
        Ok(n)
    }
}

#[test]
fn unreadable_files_do_not_ruin_the_archive() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.zip");
    const LARGE: u64 = 6 << 20;
    let mut inputs = [Broken(100), Broken(0), Broken(5 << 20)];
    let sizes = [1000, LARGE, LARGE];
    let mut entries = vec![file("first", "1")];
    for (n, (reader, size)) in inputs.iter_mut().zip(sizes).enumerate() {
        let mut entry = file(&format!("broken {n}"), Vec::new());
        let size = Some(size);
        entry.data = EntryData::Stream { reader, size };
        entries.push(entry);
    }
    entries.push(file("last", "2"));
    let summary = create(&path, &CreateOptions::default(), &Ctx::default(), entries).unwrap();
    let failed: Vec<_> = summary
        .failures
        .iter()
        .map(|f| (&*f.path, f.code))
        .collect();
    let io = ErrorCode::Io;
    assert_eq!(
        failed,
        [("broken 0", io), ("broken 1", io), ("broken 2", io)]
    );

    // What was begun already is filled up.
    let files = unpack(&path, None);
    let names: Vec<_> = files.iter().map(|(entry, _)| &*entry.path).collect();
    assert_eq!(names, ["first", "broken 2", "last"]);
    let partial = &files[1].1;
    assert_eq!(partial.len() as u64, LARGE);
    assert!(partial[..5 << 20].iter().all(|&b| b == 1));
    assert!(partial[5 << 20..].iter().all(|&b| b == 0));
}

/// Changes the length of a file when the one in front of it has been written. By then the
/// beginning of a large file has usually been read, but a fast thread may be done with the one
/// in front before the length of the next is known.
struct Resize(Vec<(File, u64)>);

impl Observer for Resize {
    fn entry_finished(&self, path: &str, _result: Result<(), &Error>) {
        if let Some(n) = path.strip_prefix("before ") {
            let (file, len) = &self.0[n.parse::<usize>().unwrap()];
            file.set_len(*len).unwrap();
        }
    }
}

#[test]
fn files_may_change_while_they_are_read() {
    const LEN: u64 = 5 << 20;
    let dir = tempfile::tempdir().unwrap();
    let input = |n: usize| dir.path().join(format!("input {n}"));
    let mut rng = Rng(3);
    let before = rng.text(1 << 20);
    let content = rng.text(1 << 16).repeat(80);
    let lengths = [LEN + 1000, LEN - 1000, 10];
    let grown = [&content[..], &[0; 1000]].concat();
    for method in ["store", "deflate", "bzip2", "lzma", "xz", "zstd", "ppmd"] {
        let mut entries = Vec::new();
        let mut files = Vec::new();
        for (n, len) in lengths.into_iter().enumerate() {
            fs::write(input(n), &content).unwrap();
            files.push((File::options().write(true).open(input(n)).unwrap(), len));
            entries.push(file(&format!("before {n}"), &*before));
            let mut changing = file(&format!("changing {n}"), Vec::new());
            changing.data = EntryData::File {
                file: File::open(input(n)).unwrap(),
                path: input(n),
            };
            entries.push(changing);
        }
        let ctx = Ctx::builder().observer(Arc::new(Resize(files))).build();
        let options = CreateOptions {
            method: Some(method.to_owned()),
            level: 1,
            ..CreateOptions::default()
        };
        let path = dir.path().join("a.zipx");
        let summary = create(&path, &options, &ctx, entries);
        let summary = summary.unwrap_or_else(|e| panic!("{method}: {e:?}"));
        assert!(summary.failures.is_empty(), "{method}");
        let files = unpack(&path, None);
        let found: Vec<_> = files.iter().map(|(_, data)| data.len() as u64).collect();
        let small = before.len() as u64;
        let (last, others) = found.split_last().unwrap();
        let first = others[1];
        assert!([LEN, LEN + 1000].contains(&first), "{method}: {first}");
        assert_eq!(
            *others,
            [small, first, small, LEN - 1000, small],
            "{method}"
        );
        // Usually the first MiB was read in time.
        assert!([10, 1 << 20].contains(last), "{method}: {last}");
        assert!(
            files
                .iter()
                .skip(1)
                .step_by(2)
                .all(|(_, data)| grown.starts_with(data))
        );
    }
}

#[test]
fn metadata_survives() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.zip");
    let time = |text: &str| Some(text.parse::<Timestamp>().unwrap());
    let metas = [
        Metadata {
            modified: time("2026-07-08T09:10:11.1234567Z"),
            created: time("2001-01-01T00:00:01Z"),
            unix_mode: Some(0o4751),
            uid: Some(70_000),
            gid: Some(5),
            comment: Some("설명".to_owned()),
            ..Metadata::default()
        },
        Metadata {
            // Before what DOS knows and after what 32 bits can hold.
            modified: time("1955-01-02T03:04:05Z"),
            dos_attributes: Some(0x21),
            ..Metadata::default()
        },
        Metadata {
            modified: time("2107-01-02T03:04:05Z"),
            kind: EntryKind::Directory,
            dos_attributes: Some(0x12),
            ..Metadata::default()
        },
        Metadata {
            kind: EntryKind::Symlink {
                target: "../어디/로".to_owned(),
            },
            modified: time("2026-07-08T09:10:12Z"),
            unix_mode: Some(0o777),
            ..Metadata::default()
        },
    ];
    let entries = metas.iter().enumerate().map(|(n, meta)| {
        let mut entry = file(&n.to_string(), if n < 2 { "x" } else { "" });
        entry.meta = meta.clone();
        entry
    });
    let options = CreateOptions::default();
    create(&path, &options, &Ctx::default(), entries.collect()).unwrap();
    let found = unpack(&path, None);
    for ((entry, _), meta) in found.iter().zip(&metas) {
        assert_eq!(entry.meta, *meta);
    }
}

#[test]
fn names_for_old_programs() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.zip");
    let options = CreateOptions {
        extra: [("names".to_owned(), "cp949".to_owned())].into(),
        comment: Some("한국어".to_owned()),
        ..CreateOptions::default()
    };
    let names = ["ascii.txt", "문서/똠방.txt", "日本😀.txt"];
    let entries = names.iter().map(|name| file(name, *name)).collect();
    create(&path, &options, &Ctx::default(), entries).unwrap();
    let raw = fs::read(&path).unwrap();
    let contains = |needle: &[u8]| raw.windows(needle.len()).any(|w| w == needle);
    assert!(contains(b"\xb9\xae\xbc\xad/\x8cc\xb9\xe6.txt"));
    assert!(raw.ends_with(b"\xc7\xd1\xb1\xb9\xbe\xee"));
    for ((entry, content), name) in unpack(&path, None).iter().zip(names) {
        assert_eq!(entry.path, name);
        assert_eq!(content, name.as_bytes());
        assert_eq!(entry.raw_path, None, "the Unicode name is there as well");
    }
}

/// Otherwise an archive in the folder it is made of would grow with every new version.
/// How other characters than those of ASCII become a key is not specified, so programs
/// do it in different ways.
#[test]
fn passwords_may_contain_any_character() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.zip");
    let passwords = [
        "비밀번호 1",
        "パスワード",
        "пароль",
        "contraseña",
        "密码",
        "🔑",
    ];
    for cipher in ["aes256", "zipcrypto"] {
        for names in [None, Some("cp949")] {
            for password in passwords.into_iter().chain(["Password 1!"]) {
                let mut options = CreateOptions {
                    password: Some(Password::new(password)),
                    encryption: Some(cipher.to_owned()),
                    ..CreateOptions::default()
                };
                let names = names.map(|page: &str| ("names".to_owned(), page.to_owned()));
                options.extra.extend(names);
                let ctx = Ctx::default();
                create(&path, &options, &ctx, vec![file("a", "content")]).unwrap();
                let codes: Vec<_> = ctx.warnings().iter().map(|w| w.code).collect();
                let expected = (!password.is_ascii()).then_some("password_not_ascii");
                assert_eq!(codes, Vec::from_iter(expected), "{password}");
                assert_eq!(unpack(&path, Some(password))[0].1, b"content");
            }
        }
    }
}

#[test]
fn older_volumes_are_not_archived() {
    let dir = tempfile::tempdir().unwrap();
    for split in ["zip", "pieces"] {
        let folder = dir.path().join(split);
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("data"), Rng(4).bytes(200_000)).unwrap();
        let request = CreateRequest {
            output: folder.join("a.zip"),
            inputs: vec![folder.clone()],
            options: CreateOptions {
                volume_size: Some(65_536),
                extra: [("split".to_owned(), split.to_owned())].into(),
                ..CreateOptions::default()
            },
            overwrite: true,
            ..CreateRequest::default()
        };
        let create = || {
            let report = engine().create_from_files(&request, &Ctx::default());
            report.unwrap().summary
        };
        let first = create();
        let second = create();
        assert_eq!((first.entries, second.entries), (2, 2), "{split}");
        assert_eq!(first.files, second.files);
        assert_eq!(first.files.len(), 4);
    }
}

#[test]
fn volumes_in_either_scheme() {
    let dir = tempfile::tempdir().unwrap();
    let data = Rng(3).bytes(150_000);
    for (scheme, names) in [
        ("zip", ["a.z01", "a.z02", "a.zip"]),
        ("pieces", ["a.zip.001", "a.zip.002", "a.zip.003"]),
    ] {
        let path = dir.path().join(scheme).join("a.zip");
        fs::create_dir(path.parent().unwrap()).unwrap();
        let options = CreateOptions {
            volume_size: Some(65_536),
            extra: [("split".to_owned(), scheme.to_owned())].into(),
            ..CreateOptions::default()
        };
        let entries = vec![file("noise", &*data), file("end", "end")];
        let summary = create(&path, &options, &Ctx::default(), entries).unwrap();
        let found: Vec<_> = summary
            .files
            .iter()
            .map(|p| p.file_name().unwrap())
            .collect();
        assert_eq!(found, names);
        let files = unpack(&summary.files[0], None);
        assert!(files[0].1 == data && files[1].1 == b"end");
    }
}

/// Programs that read an archive from front to back expect an entry at the beginning,
/// not a mark that says that this is only a part of it.
#[test]
fn an_archive_that_fits_into_one_volume_is_an_ordinary_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.zip");
    let large = Rng(8).bytes(5 << 20);
    for files in [
        vec![],
        vec![("small", &b"text"[..])],
        vec![("large", &*large), ("small", b"text")],
    ] {
        let options = CreateOptions {
            volume_size: Some(10 << 20),
            ..CreateOptions::default()
        };
        let entries = files.iter().map(|(name, data)| file(name, *data));
        let summary = create(&path, &options, &Ctx::default(), entries.collect()).unwrap();
        assert_eq!(summary.files, [&*path]);
        let data = fs::read(&path).unwrap();
        let mut at = 0;
        for entry in layout(&data) {
            assert_eq!(entry.position, at);
            at = entry.data + entry.packed;
        }
        assert_eq!(at, directory(&data).0);
        let unpacked = unpack(&path, None);
        let unpacked = unpacked.iter().map(|(entry, data)| (&*entry.path, &**data));
        assert!(unpacked.eq(files));
    }
}

/// It is better to know before a million files have been compressed.
#[test]
fn a_comment_that_is_too_long_is_refused_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.zip");
    let handler = babydeer_zip::handlers().remove(0);
    let comment = |len| CreateOptions {
        comment: Some("x".repeat(len)),
        ..CreateOptions::default()
    };
    let start = |options: &CreateOptions| {
        let out = Output::create(&path, None, false, Output::naming_for(&handler, options))?;
        let format = &handler.formats()[0];
        handler.create(format, out, options, &Ctx::default())
    };
    assert!(start(&comment(65_535)).is_ok());
    let error = start(&comment(65_536)).map(drop).unwrap_err();
    assert_eq!(error.code(), ErrorCode::UnsupportedOperation);
}

/// A stored file as another program might have written it.
#[derive(Clone, Default)]
struct Foreign<'a> {
    name: &'a str,
    content: &'a [u8],
    /// Extra fields of the two headers.
    local: Vec<u8>,
    central: Vec<u8>,
    comment: &'a str,
    /// The data is moved to a multiple of this by zeros in the local header.
    align: usize,
}

fn numbers(values: &[(u32, usize)]) -> Vec<u8> {
    let bytes = |&(value, len): &(u32, usize)| value.to_le_bytes().into_iter().take(len);
    values.iter().flat_map(bytes).collect()
}

fn foreign(files: &[Foreign<'_>]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut list = Vec::new();
    for file in files {
        let size = file.content.len() as u32;
        let common = |extra: usize| {
            numbers(&[
                (10, 2),
                (0, 4),
                (0x5000_6000, 4),
                (crc32fast::hash(file.content), 4),
                (size, 4),
                (size, 4),
                (file.name.len() as u32, 2),
                (extra as u32, 2),
            ])
        };
        let mut local = file.local.clone();
        let data = out.len() + 30 + file.name.len() + local.len();
        local.resize(
            local.len() + data.next_multiple_of(file.align.max(1)) - data,
            0,
        );
        list.extend(b"PK\x01\x02\x14\x00");
        list.extend(common(file.central.len()));
        let comment = file.comment.len() as u32;
        list.extend(numbers(&[
            (comment, 2),
            (0, 4),
            (0, 4),
            (out.len() as u32, 4),
        ]));
        list.extend(file.name.as_bytes());
        list.extend(&file.central);
        list.extend(file.comment.as_bytes());
        out.extend(b"PK\x03\x04");
        out.extend(common(local.len()));
        out.extend(file.name.as_bytes());
        out.extend(&local);
        out.extend(file.content);
    }
    let (start, len, count) = (out.len() as u32, list.len() as u32, files.len() as u32);
    out.extend(list);
    out.extend(b"PK\x05\x06");
    out.extend(numbers(&[
        (0, 4),
        (count, 2),
        (count, 2),
        (len, 4),
        (start, 4),
        (0, 2),
    ]));
    out
}

/// What the headers of an entry say.
#[derive(Debug)]
struct Layout {
    name: String,
    method: usize,
    packed: usize,
    /// Extra fields of the two headers.
    local: Vec<u8>,
    central: Vec<u8>,
    comment: Vec<u8>,
    /// Where the local header and the data begin.
    position: usize,
    data: usize,
}

fn number<const N: usize>(data: &[u8], at: usize) -> usize {
    let bytes: [u8; N] = data[at..at + N].try_into().unwrap();
    bytes.iter().rev().fold(0, |n, &b| n << 8 | usize::from(b))
}

/// Position and length of the central directory.
fn directory(data: &[u8]) -> (usize, usize) {
    let end = &data[data.len() - 22..];
    assert!(end.starts_with(b"PK\x05\x06"));
    (number::<4>(end, 16), number::<4>(end, 12))
}

fn layout(data: &[u8]) -> Vec<Layout> {
    let (start, len) = directory(data);
    let mut rest = &data[start..start + len];
    let mut entries = Vec::new();
    while !rest.is_empty() {
        assert!(rest.starts_with(b"PK\x01\x02"));
        let (header, behind) = rest.split_at(46);
        let (name, behind) = behind.split_at(number::<2>(header, 28));
        let (central, behind) = behind.split_at(number::<2>(header, 30));
        let (comment, behind) = behind.split_at(number::<2>(header, 32));
        rest = behind;
        let position = number::<4>(header, 42);
        let local = &data[position..];
        assert!(local.starts_with(b"PK\x03\x04"));
        let extra = 30 + number::<2>(local, 26);
        assert_eq!(&local[30..extra], name);
        let end = extra + number::<2>(local, 28);
        entries.push(Layout {
            name: String::from_utf8(name.to_vec()).unwrap(),
            method: number::<2>(header, 10),
            packed: number::<4>(header, 20),
            local: local[extra..end].to_vec(),
            central: central.to_vec(),
            comment: comment.to_vec(),
            position,
            data: position + end,
        });
    }
    entries
}

/// The header at the beginning cannot grow. Then the mark for this case has to do.
#[test]
fn an_archive_with_a_full_header_that_fits_into_one_volume() {
    let dir = tempfile::tempdir().unwrap();
    let [old, new] = ["old.zip", "new.zip"].map(|name| dir.path().join(name));
    let mut field = vec![0x77; 65_535];
    field[2..4].copy_from_slice(&65_531u16.to_le_bytes());
    let entry = Foreign {
        name: "name",
        content: b"content",
        local: field,
        ..Foreign::default()
    };
    fs::write(&old, foreign(&[entry])).unwrap();
    let ctx = Ctx::default();
    let mut archive = engine().open(&old, &OpenOptions::default(), &ctx).unwrap();
    let request = RepackRequest {
        output: new.clone(),
        options: CreateOptions {
            volume_size: Some(1 << 20),
            ..CreateOptions::default()
        },
        raw: true,
        ..RepackRequest::default()
    };
    engine().repack(&mut archive, &request, &ctx).unwrap();
    assert!(fs::read(&new).unwrap().starts_with(b"PK00PK\x03\x04"));
    assert_eq!(unpack(&new, None)[0].1, b"content");
}

/// The program in a self-extracting archive knows neither code pages nor time zones.
#[test]
fn programs_get_names_in_unicode_and_exact_times() {
    let old = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/python-cp949.zip");
    let dir = tempfile::tempdir().unwrap();
    let new = dir.path().join("new.zip");
    let ctx = Ctx::default();
    let mut archive = engine().open(&old, &OpenOptions::default(), &ctx).unwrap();
    let request = RepackRequest {
        output: new.clone(),
        options: CreateOptions {
            stub: Some(Arc::new(b"program".to_vec())),
            ..CreateOptions::default()
        },
        raw: true,
        ..RepackRequest::default()
    };
    engine().repack(&mut archive, &request, &ctx).unwrap();
    let contents = |path: &Path| {
        let files = unpack(path, None).into_iter();
        files.map(|(entry, content)| (entry.path, entry.meta.modified, content))
    };
    assert!(contents(&new).eq(contents(&old)));
    let content = fs::read(&new).unwrap();
    let contains = |bytes: &[u8]| content.windows(bytes.len()).any(|part| part == bytes);
    for entry in archive.entries() {
        assert!(contains(entry.path.as_bytes()), "{}", entry.path);
        let seconds = entry.meta.modified.unwrap().as_second() as u32;
        let field = [b"UT\x05\0\x01", &seconds.to_le_bytes()[..]].concat();
        assert!(contains(&field), "{}", entry.path);
    }
}

/// Files in a folder that take the place of entries.
fn replacements(dir: &Path, files: &[(&str, &str)]) -> Vec<PathBuf> {
    let paths = files.iter().map(|(name, content)| {
        let path = dir.join(name);
        fs::write(&path, content).unwrap();
        path
    });
    paths.collect()
}

/// An EPUB or OpenDocument file is identified by the beginning of the archive.
#[test]
fn documents_keep_their_order_when_edited() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.epub");
    let entries = vec![
        file("mimetype", "application/epub+zip"),
        file("META-INF/container.xml", "<container/>"),
        file("text/1.xhtml", "one"),
        file("text/2.xhtml", "two"),
    ];
    create(&path, &CreateOptions::default(), &Ctx::default(), entries).unwrap();
    let is_epub = |path: &PathBuf| {
        let data = fs::read(path).unwrap();
        data[30..58] == *b"mimetypeapplication/epub+zip"
    };
    assert!(is_epub(&path));
    let request = EditRequest {
        delete: [2].into(),
        rename: [(3, "text/zwei.xhtml".to_owned())].into(),
        new_folders: vec!["images".to_owned()],
        ..EditRequest::default()
    };
    edit(&path, &request, &Ctx::default());
    assert!(is_epub(&path));
    let files = unpack(&path, None);
    let names: Vec<_> = files.iter().map(|(entry, _)| &*entry.path).collect();
    let expected = [
        "mimetype",
        "META-INF/container.xml",
        "text/zwei.xhtml",
        "images",
    ];
    assert_eq!(names, expected);
}

/// The file that identifies the document is only recognised where it is, uncompressed
/// and without anything between its name and its content.
#[test]
fn the_type_of_a_document_can_be_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("text.odt");
    // Long enough to become smaller by compression.
    let old = "application/vnd.oasis.opendocument.text-template".repeat(2);
    let new = "application/vnd.oasis.opendocument.text-master".repeat(2);
    let text = "<text/>".repeat(100);
    let entries = vec![file("mimetype", old), file("content.xml", text.clone())];
    create(&path, &CreateOptions::default(), &Ctx::default(), entries).unwrap();
    let request = EditRequest {
        add: replacements(dir.path(), &[("new.xml", &text), ("mimetype", &new)]),
        ..EditRequest::default()
    };
    edit(&path, &request, &Ctx::default());
    let data = fs::read(&path).unwrap();
    assert!(data[30..].starts_with(format!("mimetype{new}").as_bytes()));
    let methods: Vec<_> = layout(&data).iter().map(|entry| entry.method).collect();
    assert_eq!(methods, [0, 8, 8]);
    assert_eq!(unpack(&path, None)[2].1, text.as_bytes());
}

/// Java looks for the manifest at the beginning, and some programs do not find files
/// inside an archive that is compressed.
#[test]
fn a_replaced_file_keeps_its_place_and_properties() {
    let dir = tempfile::tempdir().unwrap();
    let text = "text ".repeat(100);
    let files = ["META-INF", "inner.jar", "stored", "last"].map(|name| Foreign {
        name,
        content: b"old",
        comment: name,
        ..Foreign::default()
    });
    let add = replacements(
        dir.path(),
        &[("META-INF", &text), ("stored", &text), ("new", &text)],
    );
    let request = EditRequest {
        add,
        ..EditRequest::default()
    };
    for (archive, method) in [("a.jar", 0), ("a.apk", 0), ("a.zip", 8)] {
        let path = dir.path().join(archive);
        fs::write(&path, foreign(&files)).unwrap();
        edit(&path, &request, &Ctx::default());
        let entries = layout(&fs::read(&path).unwrap());
        let found: Vec<_> = entries
            .iter()
            .map(|entry| (&*entry.name, entry.method, &*entry.comment))
            .collect();
        let expected: [(&str, usize, &[u8]); 5] = [
            ("META-INF", method, b"META-INF"),
            ("inner.jar", 0, b"inner.jar"),
            ("stored", method, b"stored"),
            ("last", 0, b"last"),
            ("new", method, b""),
        ];
        assert_eq!(found, expected, "{archive}");
        assert_eq!(unpack(&path, None)[2].1, text.as_bytes());
    }
}

/// Android maps files of an app into memory, which only works at certain positions.
#[test]
fn stored_files_stay_aligned_when_edited() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.apk");
    // The field of the Android tools: what the data is aligned to, and zeros.
    let field = [0x35, 0xd9, 4, 0, 0, 0x40, 0, 0].to_vec();
    let aligned = [
        ("AndroidManifest.xml", 1),
        ("lib/arm64-v8a/a.so", 16_384),
        ("lib/x86/b.so", 4096),
        ("resources.arsc", 4),
        ("res/c.png", 4),
    ];
    let files = aligned.map(|(name, align)| Foreign {
        name,
        content: b"12345",
        local: if align == 16_384 {
            field.clone()
        } else {
            Vec::new()
        },
        align,
        ..Foreign::default()
    });
    fs::write(&path, foreign(&files)).unwrap();
    for step in ["one", "two", "three"] {
        let mut request = EditRequest {
            new_folders: vec![step.to_owned()],
            ..EditRequest::default()
        };
        match step {
            "one" => request.delete = [0].into(),
            "two" => request.rename = [(1, "lib/x86/new name.so".to_owned())].into(),
            _ => request.add = replacements(dir.path(), &[("resources.arsc", "replaced")]),
        }
        edit(&path, &request, &Ctx::default());
        let entries = layout(&fs::read(&path).unwrap());
        for (entry, (name, align)) in entries.iter().zip(&aligned[1..]) {
            assert!(
                entry.data.is_multiple_of(*align),
                "{step}: {entry:?} {name}"
            );
            assert_eq!(entry.method, 0);
            // Nothing is added to the padding of the version before.
            assert!(entry.local.len() < align + 100, "{step}: {entry:?}");
        }
    }
    let files = unpack(&path, None);
    let names: Vec<_> = files.iter().map(|(entry, _)| &*entry.path).collect();
    assert_eq!(names[..2], ["lib/arm64-v8a/a.so", "lib/x86/new name.so"]);
}

/// Other programs know what they mean.
#[test]
fn unknown_fields_and_comments_survive() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.vsix");
    let field = |id: u8, text: &[u8]| [&[id, 0x77, text.len() as u8, 0], text].concat();
    let files = ["b", "a", "c"].map(|name| Foreign {
        name,
        content: name.as_bytes(),
        local: field(1, b"local"),
        central: field(2, b"central"),
        comment: "comment",
        ..Foreign::default()
    });
    fs::write(&path, foreign(&files)).unwrap();
    let request = EditRequest {
        rename: [(1, "z".to_owned())].into(),
        ..EditRequest::default()
    };
    edit(&path, &request, &Ctx::default());
    let entries = layout(&fs::read(&path).unwrap());
    let names: Vec<_> = entries.iter().map(|entry| &*entry.name).collect();
    assert_eq!(names, ["b", "z", "c"]);
    for (entry, old) in entries.iter().zip(&files) {
        assert_eq!((&entry.local, &entry.central), (&old.local, &old.central));
        assert_eq!(entry.comment, b"comment");
    }
}

#[test]
fn editing_a_signed_archive_gives_a_warning() {
    let dir = tempfile::tempdir().unwrap();
    for (name, signature) in [
        ("a.jar", Some("META-INF/KEY.SF")),
        ("a.docx", Some("_xmlsignatures/origin.sigs")),
        ("b.jar", None),
    ] {
        let path = dir.path().join(name);
        let mut entries = vec![file("content", "x")];
        entries.extend(signature.map(|name| file(name, "signature")));
        create(&path, &CreateOptions::default(), &Ctx::default(), entries).unwrap();
        let ctx = Ctx::default();
        let request = EditRequest {
            new_folders: vec!["new".to_owned()],
            ..EditRequest::default()
        };
        edit(&path, &request, &ctx);
        let codes: Vec<_> = ctx.warnings().iter().map(|w| w.code).collect();
        let expected = signature.map(|_| "signature_invalid");
        assert_eq!(codes, Vec::from_iter(expected), "{name}");
    }
}

/// Entries are copied as they are, whatever program made them.
#[test]
fn editing_keeps_foreign_entries() {
    let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "infozip-extras.zip",
        "infozip-crypt.zip",
        "infozip-stream.zip",
        "7zip-methods.zip",
        "7zip-crypt.zip",
        "python-cp949.zip",
        "python-methods.zip",
        "zip_implode.zip",
    ] {
        let path = dir.path().join(name);
        fs::copy(samples.join(name), &path).unwrap();
        let password = name.contains("crypt").then_some("secret");
        let before = unpack(&path, password);
        let request = EditRequest {
            new_folders: vec!["new".to_owned()],
            ..EditRequest::default()
        };
        // Not even the password is needed.
        edit(&path, &request, &Ctx::default());
        let mut after = unpack(&path, password);
        assert_eq!(after.pop().unwrap().0.path, "new");
        assert_eq!(after, before, "{name}");
    }
}

#[test]
fn zopfli_writes_ordinary_deflate() {
    let place = tempfile::tempdir().unwrap();
    let path = place.path().join("small.zip");
    let options = CreateOptions {
        method: Some("zopfli".into()),
        level: 1,
        ..Default::default()
    };
    let original = b"hello world\n".repeat(500);
    create(
        &path,
        &options,
        &Ctx::default(),
        vec![file("note", original.clone())],
    )
    .unwrap();
    let (entry, bytes) = unpack(&path, None).remove(0);
    assert_eq!(entry.method.as_deref(), Some("Deflate"));
    assert_eq!(bytes, original);
}
