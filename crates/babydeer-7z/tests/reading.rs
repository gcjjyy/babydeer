//! Reading archives that 7-Zip has written, see `fixtures/README.md`.

use std::{collections::BTreeMap, io::Read, path::Path, sync::Arc};

use babydeer_core::{
    Ctx, Error, ErrorCode, Limits, Password, Result,
    engine::{Archive, Engine},
    entry::{Entry, EntryKind},
    format::{Input, OpenOptions},
    ops::EditRequest,
    password::Passwords,
    reader::{Flow, Selection},
    source::SharedSource,
    testing::mutate,
};

fn engine() -> Engine {
    Engine::new(babydeer_7z::handlers())
}

fn fixture(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    std::fs::read(path.join(name)).expect("the fixture")
}

fn options(password: Option<&str>) -> OpenOptions {
    OpenOptions {
        passwords: Arc::new(Passwords::new(password.map(Password::new))),
        ..OpenOptions::default()
    }
}

fn open_data(data: Vec<u8>, name: &str, password: Option<&str>, ctx: &Ctx) -> Result<Archive> {
    let source: SharedSource = Arc::new(data);
    engine().open_input(Input::from_source(source, name), &options(password), ctx)
}

fn open(name: &str, password: Option<&str>) -> Archive {
    open_data(fixture(name), name, password, &Ctx::default())
        .unwrap_or_else(|e| panic!("{name}: {e:?}"))
}

/// What each of the selected entries contains, or the code of its error.
type Contents = Vec<(Entry, Result<Vec<u8>, ErrorCode>)>;

fn read_with(archive: &mut Archive, selection: &Selection, ctx: &Ctx) -> Contents {
    let mut contents = Vec::new();
    archive
        .read_entries(selection, ctx, &mut |entry: &Entry, data: &mut dyn Read| {
            let mut content = Vec::new();
            let result = data
                .read_to_end(&mut content)
                .map(|_| content)
                .map_err(|e| Error::from(e).code());
            contents.push((entry.clone(), result));
            Ok(Flow::Continue)
        })
        .unwrap();
    contents
}

fn read(archive: &mut Archive) -> BTreeMap<String, Vec<u8>> {
    let contents = read_with(archive, &Selection::All, &Ctx::default());
    assert_eq!(contents.len(), archive.entries().len());
    let content = |(entry, data): (Entry, Result<_, _>)| match data {
        Ok(data) => (entry.path, data),
        Err(e) => panic!("{}: {e}", entry.path),
    };
    contents.into_iter().map(content).collect()
}

#[test]
fn every_method_is_unpacked() {
    let mut archive = open("methods.7z", None);
    // Checksums are verified while reading.
    let contents = read(&mut archive);
    let greeting = "안녕하세요\n".repeat(5);
    assert_eq!(contents["solid/한글 이름.txt"], greeting.as_bytes());
    let text = std::str::from_utf8(&contents["swap4.txt"]).unwrap();
    assert!(
        text.starts_with("and small blocks and packs own "),
        "{text:?}"
    );

    let methods: BTreeMap<_, _> = archive
        .entries()
        .iter()
        .map(|e| (e.path.as_str(), e.method.as_deref().unwrap_or("-")))
        .collect();
    for (path, method) in [
        ("copy.txt", "Store"),
        ("lzma.txt", "LZMA:12"),
        ("lzma2.txt", "LZMA2:12"),
        ("ppmd.txt", "PPMd:o6:mem16"),
        ("bzip2.txt", "BZip2"),
        ("deflate.txt", "Deflate"),
        ("deflate64.txt", "Deflate64"),
        ("swap2.txt", "LZMA:12 Swap2"),
        ("swap4.txt", "LZMA:12 Swap4"),
        ("delta.txt", "LZMA:12 Delta:1"),
        ("delta4.pcm", "LZMA:12 Delta:4"),
        ("arm.bin", "LZMA:12 ARM"),
        ("armt.bin", "LZMA:12 ARMT"),
        ("arm64.bin", "LZMA:12 ARM64"),
        ("ppc.bin", "LZMA:12 PPC"),
        ("sparc.bin", "LZMA:12 SPARC"),
        ("ia64.bin", "LZMA:12 IA64"),
        ("bcj.exe", "LZMA2:12 BCJ Delta:1"),
        ("bcj2.exe", "LZMA2:12 LZMA:12 BCJ2"),
        ("bcj2-short.exe", "LZMA:12 Store Deflate BCJ2"),
        ("solid/empty.txt", "-"),
        ("folder/inner", "-"),
    ] {
        assert_eq!(methods[path], method, "{path}");
    }
    assert!(archive.info().solid);
}

#[test]
fn parts_of_a_solid_block_are_read_alone() {
    let mut archive = open("methods.7z", None);
    let all = read(&mut archive);
    let ctx = Ctx::default();
    for index in 0..archive.entries().len() {
        let one = Selection::Indices([index].into());
        let contents = read_with(&mut archive, &one, &ctx);
        let [(entry, Ok(data))] = &contents[..] else {
            panic!("{index}: {contents:?}");
        };
        assert_eq!(entry.index, index);
        assert_eq!(*data, all[&entry.path]);
    }
    // Not reading an entry to its end makes no difference to the next one.
    let mut seen = 0;
    archive
        .read_entries(
            &Selection::Indices((0..200).collect()),
            &ctx,
            &mut |entry: &Entry, data: &mut dyn Read| {
                let mut start = [0; 5];
                if entry.size > Some(5) {
                    data.read_exact(&mut start)?;
                    assert_eq!(start, all[&entry.path][..5]);
                }
                seen += 1;
                Ok(Flow::Continue)
            },
        )
        .unwrap();
    assert_eq!(seen, all.len());
}

#[test]
fn forks_unpack_different_blocks_at_the_same_time() {
    let mut archive = open("methods.7z", None);
    let all = read(&mut archive);
    let mut blocks: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for index in 0..archive.entries().len() {
        let block = archive.reader().block(index);
        blocks.entry(block).or_default().push(index);
    }
    let solid = |b: &&Vec<usize>| b.len() > 1;
    assert_eq!(blocks.values().filter(solid).count(), 1);
    let mut forks: Vec<_> = blocks
        .into_values()
        .map(|members| (archive.reader().fork().unwrap(), members))
        .collect();
    std::thread::scope(|scope| {
        for (reader, members) in &mut forks {
            let all = &all;
            scope.spawn(move || {
                let selection = Selection::Indices(members.iter().copied().collect());
                let mut check = |entry: &Entry, data: &mut dyn Read| {
                    let mut content = Vec::new();
                    data.read_to_end(&mut content)?;
                    assert_eq!(content, all[&entry.path], "{}", entry.path);
                    Ok(Flow::Continue)
                };
                reader
                    .read_entries(&selection, &Ctx::default(), &mut check)
                    .unwrap();
            });
        }
    });
}

#[test]
fn passwords_are_told_apart() {
    let mut archive = open("encrypted.7z", Some("pass"));
    assert!(archive.info().encrypted && !archive.info().names_encrypted);
    let contents = read(&mut archive);
    assert_eq!(contents.len(), 10);
    assert!(contents["copy.txt"].starts_with(b"unpacks blocks "));

    for (password, expected) in [
        (Some("Pass"), ErrorCode::WrongPassword),
        (None, ErrorCode::PasswordRequired),
    ] {
        let mut archive = open("encrypted.7z", password);
        for (entry, data) in read_with(&mut archive, &Selection::All, &Ctx::default()) {
            assert_eq!(entry.encrypted, entry.size > Some(0));
            if entry.encrypted {
                assert_eq!(data, Err(expected), "{} {password:?}", entry.path);
            }
        }
    }
}

#[test]
fn names_can_be_encrypted() {
    let mut archive = open("hidden-names.7z", Some("pass"));
    assert!(archive.info().encrypted && archive.info().names_encrypted);
    assert_eq!(read(&mut archive).len(), 6);
    for (password, expected) in [
        (Some("wrong"), ErrorCode::WrongPassword),
        (None, ErrorCode::PasswordRequired),
    ] {
        let data = fixture("hidden-names.7z");
        let error = open_data(data, "x.7z", password, &Ctx::default()).unwrap_err();
        assert_eq!(error.code(), expected);
    }
}

#[test]
fn metadata_is_complete() {
    let mut archive = open("links.7z", None);
    let entry = |path: &str| {
        let found = archive.entries().iter().find(|e| e.path == path);
        found.unwrap_or_else(|| panic!("no {path}")).clone()
    };
    let link = entry("folder/link2");
    let target = "../solid/b.txt".to_owned();
    assert_eq!(link.meta.kind, EntryKind::Symlink { target });
    assert!(entry("folder/inner").is_dir());
    let file = entry("solid/b.txt");
    assert_eq!(file.meta.unix_mode, Some(0o750));
    assert_eq!(file.meta.dos_attributes, Some(0x20));
    assert_eq!(
        file.meta.modified,
        Some("2023-11-14T22:13:20Z".parse().unwrap())
    );
    assert!(file.meta.accessed.is_some());
    assert!(file.meta.created.is_some());
    assert_eq!(entry("solid/c.txt").meta.unix_mode, Some(0o444));
    let empty = entry("solid/empty.txt");
    assert_eq!((empty.size, empty.is_file()), (Some(0), true));
    // Links have no data of their own.
    assert_eq!(read(&mut archive)["link"], b"");

    let unnamed = open("unnamed.7z", None);
    assert_eq!(unnamed.entries()[0].path, "unnamed");
    assert_eq!(read(&mut open("plain-header.7z", None)).len(), 1);
}

/// The difference between two states of a folder also says which files are gone. Extracting
/// that must not leave empty files in their place.
#[test]
fn marks_of_deleted_files_are_no_files() {
    let kinds = |archive: &Archive| -> Vec<(String, EntryKind)> {
        let entries = archive.entries().iter();
        entries
            .map(|e| (e.path.clone(), e.meta.kind.clone()))
            .collect()
    };
    let before = kinds(&open("deleted.7z", None));
    let kind_of = |path: &str| {
        let found = before.iter().find(|(name, _)| name == path);
        found
            .unwrap_or_else(|| panic!("{path} is missing"))
            .1
            .clone()
    };
    for (path, kind) in [
        ("d", EntryKind::Directory),
        ("d/new", EntryKind::File),
        ("d/one", EntryKind::File),
        ("d/two", EntryKind::Special),
        ("d/gone", EntryKind::Special),
        ("d/gone/x", EntryKind::Special),
    ] {
        assert_eq!(kind_of(path), kind, "{path}");
    }

    // They stay what they are when something else is changed.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.7z");
    std::fs::write(&path, fixture("deleted.7z")).unwrap();
    let ctx = Ctx::default();
    let archive = engine().open(&path, &options(None), &ctx).unwrap();
    let request = EditRequest {
        new_folders: vec!["other".into()],
        ..EditRequest::default()
    };
    engine().edit(archive, &request, &ctx).unwrap();
    assert!(ctx.warnings().is_empty(), "{:?}", ctx.warnings());
    let archive = engine().open(&path, &options(None), &ctx).unwrap();
    let mut after = kinds(&archive);
    after.retain(|(path, _)| path != "other");
    after.sort_by(|a, b| a.0.cmp(&b.0));
    let mut before = before;
    before.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(after, before);
}

#[test]
fn damage_is_confined_to_a_block() {
    let good = fixture("methods.7z");
    let mut archive = open("methods.7z", None);
    let entries = archive.entries().to_vec();
    let position = |path: &str| entries.iter().position(|e| e.path == path).unwrap();
    let blocks: Vec<_> = (0..entries.len())
        .map(|i| archive.reader().block(i))
        .collect();
    let solid = blocks[position("solid/a.txt")];
    // Find out where that block is by destroying one place after the other.
    let mut hits = 0;
    for at in (32..good.len() - 700).step_by(97) {
        let mut bad = good.clone();
        bad[at..at + 8].fill(0x55);
        let mut archive = open_data(bad, "x.7z", None, &Ctx::default()).unwrap();
        let contents = read_with(&mut archive, &Selection::All, &Ctx::default());
        let failed: Vec<usize> = contents
            .iter()
            .filter(|(_, data)| data.is_err())
            .map(|(entry, _)| blocks[entry.index])
            .collect();
        // Eight bytes can touch two blocks.
        let first = failed.first().copied();
        assert!(
            failed
                .iter()
                .all(|b| Some(*b) == first || Some(*b) == first.map(|f| f + 1)),
            "{at}: {failed:?}"
        );
        for (_, data) in &contents {
            if let Err(code) = data {
                assert!(
                    matches!(
                        code,
                        ErrorCode::Corrupt | ErrorCode::ChecksumMismatch | ErrorCode::Truncated
                    ),
                    "{code}"
                );
            }
        }
        hits += usize::from(first == Some(solid));
    }
    assert!(hits > 0);
}

#[test]
fn incomplete_archives_are_recognised() {
    let good = fixture("methods.7z");
    let code = |data: &[u8]| {
        let result = open_data(data.to_vec(), "x.7z", None, &Ctx::default());
        result.unwrap_err().code()
    };
    assert_eq!(code(&good[..good.len() - 1]), ErrorCode::Truncated);
    assert_eq!(code(&good[..5000]), ErrorCode::Truncated);
    let mut unfinished = good.clone();
    unfinished[8..32].fill(0);
    assert_eq!(code(&unfinished), ErrorCode::Truncated);
    let mut damaged = good.clone();
    damaged[25] ^= 1;
    assert_eq!(code(&damaged), ErrorCode::Corrupt);
    let mut damaged = good;
    *damaged.last_mut().unwrap() ^= 1;
    assert_eq!(code(&damaged), ErrorCode::Corrupt);
}

#[test]
fn damaged_archives_can_be_opened_nevertheless() {
    let open = |data: &[u8], password: Option<&str>| {
        let source: SharedSource = Arc::new(data.to_vec());
        let options = OpenOptions {
            lenient: true,
            ..options(password)
        };
        engine().open_input(
            Input::from_source(source, "x.7z"),
            &options,
            &Ctx::default(),
        )
    };
    for (name, password) in [
        ("methods.7z", None),
        ("plain-header.7z", None),
        ("hidden-names.7z", Some("pass")),
    ] {
        let good = fixture(name);
        let mut expected = open(&good, password).unwrap();
        assert!(!expected.info().damaged);
        let expected = read(&mut expected);
        let mut unfinished = good.clone();
        unfinished[8..32].fill(0);
        let mut damaged = good.clone();
        damaged[25] ^= 1;
        // Some file systems fill up what was not written any more.
        let mut longer = unfinished.clone();
        longer.resize(good.len() + 5000, 0);
        for bad in [unfinished, damaged, longer] {
            let mut archive = open(&bad, password).unwrap();
            assert!(archive.info().damaged);
            assert_eq!(read(&mut archive), expected, "{name}");
        }
    }
    let bad = |mut data: Vec<u8>| {
        data[8..32].fill(0);
        data
    };
    let hidden = open(&bad(fixture("hidden-names.7z")), None).unwrap_err();
    assert_eq!(hidden.code(), ErrorCode::PasswordRequired);
    // Without a table of contents there is nothing to go by.
    let lost = open(&bad(fixture("methods.7z")[..5000].to_vec()), None);
    assert_eq!(lost.unwrap_err().code(), ErrorCode::Truncated);

    // A damaged name.
    let mut data = fixture("plain-header.7z");
    let name: Vec<u8> = "a.txt".encode_utf16().flat_map(u16::to_le_bytes).collect();
    let at = data.windows(name.len()).position(|w| w == name).unwrap();
    data[at] += 1;
    let mut archive = open(&data, None).unwrap();
    assert!(archive.info().damaged);
    assert!(read(&mut archive).contains_key("solid/b.txt"));
}

#[test]
fn volumes_and_programs_contain_archives() {
    let good = fixture("methods.7z");
    let dir = tempfile::tempdir().unwrap();
    let mut paths = Vec::new();
    for (number, part) in good.chunks(3000).enumerate() {
        let path = dir.path().join(format!("x.7z.{:03}", number + 1));
        std::fs::write(&path, part).unwrap();
        paths.push(path);
    }
    let ctx = Ctx::default();
    let mut archive = engine().open(&paths[1], &options(None), &ctx).unwrap();
    assert_eq!(archive.info().volumes, paths);
    read(&mut archive);
    drop(archive);
    std::fs::remove_file(paths.last().unwrap()).unwrap();
    let error = engine().open(&paths[0], &options(None), &ctx).unwrap_err();
    assert_eq!(error.code(), ErrorCode::MissingVolume);

    let mut program = b"MZ".to_vec();
    program.resize(70_000, 0x90);
    program.extend(good);
    let path = dir.path().join("setup.exe");
    std::fs::write(&path, program).unwrap();
    let mut archive = engine().open(&path, &options(None), &ctx).unwrap();
    assert_eq!(archive.info().sfx_offset, 70_000);
    read(&mut archive);
}

#[test]
fn memory_is_limited() {
    let limits = Limits {
        max_decoder_memory: Some(100 << 10),
        ..Limits::default()
    };
    let ctx = Ctx::builder().limits(limits).build();
    let mut archive = open_data(fixture("methods.7z"), "x.7z", None, &ctx).unwrap();
    for (entry, data) in read_with(&mut archive, &Selection::All, &ctx) {
        // The only one that always needs more.
        let refused = entry.path == "bzip2.txt";
        assert_eq!(data.is_err(), refused, "{}: {data:?}", entry.path);
        if let Err(code) = data {
            assert_eq!(code, ErrorCode::LimitExceeded);
        }
    }
}

#[test]
fn hostile_archives_do_no_harm() {
    for name in [
        "methods.7z",
        "encrypted.7z",
        "links.7z",
        "plain-header.7z",
        "unnamed.7z",
    ] {
        mutate(&engine(), &fixture(name), name, 600);
        // Now the table of contents is looked for.
        let mut unfinished = fixture(name);
        unfinished[8..32].fill(0);
        mutate(&engine(), &unfinished, name, 200);
    }
}
