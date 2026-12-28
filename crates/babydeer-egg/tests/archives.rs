//! Archives of ALZip and others, see `fixtures/README.md`.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use babydeer_core::{
    Archive, Ctx, Engine, Entry, EntryKind, ErrorCode, Password,
    format::OpenOptions,
    ops::RepackRequest,
    password::Passwords,
    reader::{Flow, Selection},
    testing::mutate,
    writer::CreateOptions,
};
use jiff::tz::TimeZone;

const EXPECTED: &str = include_str!("fixtures/expected.txt");

struct Fixture {
    name: &'static str,
    password: Option<&'static str>,
    entries: Vec<&'static str>,
}

impl Fixture {
    fn all() -> Vec<Fixture> {
        let mut all: Vec<Fixture> = Vec::new();
        for line in EXPECTED.lines() {
            if line.starts_with("alzip/") || line.starts_with("synthetic/") {
                let (name, password) = match line.split_once(' ') {
                    Some((name, password)) => (name, Some(password)),
                    None => (line, None),
                };
                all.push(Fixture {
                    name,
                    password,
                    entries: Vec::new(),
                });
            } else {
                all.last_mut().unwrap().entries.push(line);
            }
        }
        assert!(all.len() > 30);
        all
    }

    fn get(name: &str) -> Fixture {
        let mut all = Self::all().into_iter();
        all.find(|f| f.name == name).unwrap()
    }

    fn path(&self) -> PathBuf {
        path(self.name)
    }

    fn bytes(&self) -> Vec<u8> {
        fs::read(self.path()).unwrap()
    }

    fn options(&self) -> OpenOptions {
        with_password(self.password)
    }

    fn open(&self) -> Archive {
        engine()
            .open(self.path(), &self.options(), &Ctx::default())
            .unwrap_or_else(|e| panic!("{}: {e:?}", self.name))
    }
}

fn path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn with_password(password: Option<&str>) -> OpenOptions {
    OpenOptions {
        passwords: Arc::new(Passwords::new(password.map(Password::new))),
        ..OpenOptions::default()
    }
}

fn engine() -> Engine {
    Engine::new(babydeer_egg::handlers())
}

/// The content of all files and the errors that occurred.
fn contents(archive: &mut Archive, ctx: &Ctx) -> Vec<(String, Vec<u8>, Option<ErrorCode>)> {
    let mut all = Vec::new();
    let result = archive.read_entries(
        &Selection::All,
        ctx,
        &mut |entry: &Entry, data: &mut dyn std::io::Read| {
            let mut content = Vec::new();
            let error = data.read_to_end(&mut content).err();
            let error = error.map(|e| babydeer_core::Error::from(e).code());
            all.push((entry.path.clone(), content, error));
            Ok(Flow::Continue)
        },
    );
    result.unwrap();
    all
}

/// An entry in the notation of `expected.txt`.
fn describe(entry: &Entry, content: &[u8]) -> String {
    let modified = entry.meta.modified.unwrap();
    let time = TimeZone::system().to_datetime(modified);
    let attributes = match (entry.meta.unix_mode, entry.meta.dos_attributes) {
        (Some(mode), None) => {
            let (uid, gid) = (entry.meta.uid.unwrap(), entry.meta.gid.unwrap());
            format!("{:o}/{uid}/{gid}", 0o100_000 | mode)
        }
        (_, Some(bits)) if bits & 1 != 0 => "r".to_owned(),
        _ if entry.meta.kind == EntryKind::Directory => "d".to_owned(),
        _ => "-".to_owned(),
    };
    let method = entry.method.as_ref().map(|m| m.replace(' ', ":"));
    format!(
        "{} {:08x} {time} {attributes} {} {}",
        content.len(),
        crc32fast::hash(content),
        method.as_deref().unwrap_or("-"),
        entry.path
    )
}

/// All entries in this notation.
fn describe_all(archive: &mut Archive, ctx: &Ctx) -> Vec<String> {
    let entries = archive.entries().to_vec();
    let contents = contents(archive, ctx);
    assert_eq!(contents.len(), entries.len());
    let all = entries.iter().zip(&contents);
    all.map(|(entry, (_, content, error))| {
        assert_eq!(*error, None, "{}", entry.path);
        // The same UTF-8 sample is a whole file in some fixtures and the final
        // BZip2 block in others. Check the text independently of the CRC list.
        let sample = "안녕하세요 소나무 - hello egg\n".as_bytes();
        match entry.path.as_str() {
            "한글 폴더/안녕.txt" | "소나무.txt" | "小さい.txt" => {
                assert_eq!(content, sample, "{}", entry.path);
            }
            "mixed.bin" => assert!(content.ends_with(sample), "{}", entry.path),
            _ => {}
        }
        describe(entry, content)
    })
    .collect()
}

#[test]
fn content_is_what_other_programs_find() {
    for fixture in Fixture::all() {
        let mut archive = fixture.open();
        let ctx = Ctx::default();
        let found = describe_all(&mut archive, &ctx);
        assert_eq!(found, fixture.entries, "{}", fixture.name);

        let threads = Ctx::builder().threads(4).build();
        let report = archive.test(&Selection::All, &threads).unwrap();
        assert!(report.failures.is_empty(), "{}", fixture.name);
        assert_eq!(ctx.warnings(), [], "{}", fixture.name);
    }
}

#[test]
fn comments_are_read() {
    let archive = Fixture::get("synthetic/comments.egg").open();
    assert_eq!(
        archive.info().comment.as_deref(),
        Some("아카이브 주석 / archive comment")
    );
    let entry = &archive.entries()[0];
    assert_eq!(entry.meta.comment.as_deref(), Some("파일 주석"));
}

#[test]
fn volumes_are_found_from_each_of_them() {
    let ctx = Ctx::default();
    let expected = Fixture::get("synthetic/split_store.vol1.egg").entries;
    for volume in 1..=4 {
        let path = path(&format!("synthetic/split_store.vol{volume}.egg"));
        let mut archive = engine().open(&path, &OpenOptions::default(), &ctx).unwrap();
        assert_eq!(archive.info().volumes.len(), 4);
        assert_eq!(describe_all(&mut archive, &ctx), expected);
    }
}

#[test]
fn archives_behind_a_program_are_read() {
    // The program may contain the magic number as well, even with a number after it.
    let mut program = b"MZ".to_vec();
    program.resize(5_000, 0x90);
    program.extend(b"EGGA\0\x01\x01\0\0\0\0\0\0\0 is how archives begin");
    program.resize(20_000, 0);
    let dir = tempfile::tempdir().unwrap();
    let whole = dir.path().join("whole.exe");
    let split = dir.path().join("split.vol1.exe");
    for volume in 2..=4 {
        let name = format!("vol{volume}.egg");
        let source = path(&format!("synthetic/split_store.{name}"));
        fs::copy(source, dir.path().join(format!("split.{name}"))).unwrap();
    }
    for (name, target, opened) in [
        ("alzip/solid.egg", &whole, "whole.exe"),
        ("alzip/enc_lea256.egg", &whole, "whole.exe"),
        ("synthetic/split_store.vol1.egg", &split, "split.vol1.exe"),
        ("synthetic/split_store.vol1.egg", &split, "split.vol3.egg"),
    ] {
        let fixture = Fixture::get(name);
        fs::write(target, [&program[..], &fixture.bytes()].concat()).unwrap();
        let ctx = Ctx::default();
        let mut archive = engine()
            .open(dir.path().join(opened), &fixture.options(), &ctx)
            .unwrap();
        assert!(!archive.info().damaged);
        let found = describe_all(&mut archive, &ctx);
        assert_eq!(found, fixture.entries, "{opened}");
    }
}

#[test]
fn missing_volumes_are_named() {
    let dir = tempfile::tempdir().unwrap();
    for volume in [1, 2, 4] {
        let name = format!("split_store.vol{volume}.egg");
        fs::copy(path(&format!("synthetic/{name}")), dir.path().join(&name)).unwrap();
    }
    let first = dir.path().join("split_store.vol1.egg");
    let strict = OpenOptions::default();
    let error = engine().open(&first, &strict, &Ctx::default()).unwrap_err();
    assert_eq!(error.code(), ErrorCode::MissingVolume);
    assert!(
        error.to_string().contains("split_store.vol3.egg"),
        "{error}"
    );

    // The beginning of the first file is there.
    let lenient = OpenOptions {
        lenient: true,
        ..strict
    };
    let ctx = Ctx::default();
    let mut archive = engine().open(&first, &lenient, &ctx).unwrap();
    assert!(archive.info().damaged);
    let whole = contents(
        &mut Fixture::get("synthetic/split_store.vol1.egg").open(),
        &Ctx::default(),
    );
    let part = contents(&mut archive, &ctx);
    assert_eq!(part[0].0, "random.bin");
    assert!(part[0].1.len() > 700 && whole[0].1.starts_with(&part[0].1));
    assert_eq!(part[0].2, Some(ErrorCode::MissingVolume));
}

#[test]
fn passwords_are_checked() {
    for fixture in Fixture::all() {
        let Some(password) = fixture.password else {
            continue;
        };
        for (password, code) in [
            (None, ErrorCode::PasswordRequired),
            (Some(format!("{password}!")), ErrorCode::WrongPassword),
        ] {
            let options = with_password(password.as_deref());
            let ctx = Ctx::default();
            let mut archive = engine().open(fixture.path(), &options, &ctx).unwrap();
            let encrypted = |e: &&Entry| e.encrypted && e.size != Some(0);
            let index = archive.entries().iter().find(encrypted).unwrap().index;
            let error = archive.read_to_vec(index, 1 << 20, &ctx).unwrap_err();
            assert_eq!(error.code(), code, "{}", fixture.name);
        }
    }
}

#[test]
fn damaged_archives_do_no_harm() {
    for fixture in Fixture::all() {
        let name = fixture.name.rsplit('/').next().unwrap();
        mutate(&engine(), &fixture.bytes(), name, 60);
    }
}

#[test]
fn beginning_of_a_cut_archive_is_usable() {
    let fixture = Fixture::get("alzip/store5.egg");
    let whole = contents(&mut fixture.open(), &Ctx::default());
    let bytes = fixture.bytes();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cut.egg");
    for len in (120..bytes.len()).step_by(977) {
        fs::write(&path, &bytes[..len]).unwrap();
        let ctx = Ctx::default();
        let strict = engine().open(&path, &OpenOptions::default(), &ctx);
        assert_eq!(strict.unwrap_err().code(), ErrorCode::Truncated, "{len}");
        let lenient = OpenOptions {
            lenient: true,
            ..OpenOptions::default()
        };
        let mut archive = engine().open(&path, &lenient, &ctx).unwrap();
        let part = contents(&mut archive, &ctx);
        assert!(!part.is_empty());
        for (found, original) in part.iter().zip(&whole) {
            assert_eq!(found.0, original.0);
            assert!(original.1.starts_with(&found.1));
            assert_eq!(found.2.is_none(), found.1.len() == original.1.len());
        }
    }
}

/// The number of the archive is random.
fn without_id(bytes: &[u8]) -> Vec<u8> {
    let mut bytes = bytes.to_vec();
    bytes[6..10].fill(0);
    bytes
}

/// ALZip 8.6 writes seven too much as the size of its ENCRYPT records.
fn with_correct_sizes(mut bytes: Vec<u8>) -> Vec<u8> {
    for (method, size) in [(0, 17), (1, 21), (2, 29), (5, 21), (6, 29)] {
        let wrong = [0x0f, 0x47, 0xd1, 0x08, 0, size + 7, 0, method];
        for i in 0..bytes.len() - wrong.len() {
            if bytes[i..].starts_with(&wrong) {
                bytes[i + 5] = size;
            }
        }
    }
    bytes
}

fn repack(fixture: &Fixture, options: CreateOptions, raw: bool) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let request = RepackRequest {
        output: dir.path().join("copy.egg"),
        options,
        raw,
        ..RepackRequest::default()
    };
    let ctx = Ctx::default();
    let result = engine().repack(&mut fixture.open(), &request, &ctx);
    result.unwrap_or_else(|e| panic!("{}: {e:?}", fixture.name));
    fs::read(&request.output).unwrap()
}

#[test]
fn packed_copies_are_identical() {
    // These say the same in a way that ALZip does not use.
    let others = ["areacode", "foreign", "prefix", "split"];
    let mut count = 0;
    for fixture in Fixture::all() {
        if others.iter().any(|name| fixture.name.contains(name)) {
            continue;
        }
        let options = CreateOptions {
            comment: fixture.open().info().comment.clone(),
            ..CreateOptions::default()
        };
        let copy = repack(&fixture, options, true);
        let original = with_correct_sizes(without_id(&fixture.bytes()));
        assert!(without_id(&copy) == original, "{}", fixture.name);
        count += 1;
    }
    assert!(count > 25);
}

/// Pack the content of an archive of ALZip again. Whatever does not depend on the
/// compression has to come out as ALZip has written it.
#[test]
fn new_archives_are_like_those_of_alzip() {
    for (name, method, level) in [
        ("alzip/store5.egg", "store", 0),
        ("alzip/empty_noblock.egg", "lzma", 5),
        ("alzip/bzip2_big.egg", "bzip2", 5),
    ] {
        let fixture = Fixture::get(name);
        let options = CreateOptions {
            method: Some(method.into()),
            level,
            store_incompressible: false,
            ..CreateOptions::default()
        };
        let new = repack(&fixture, options, false);
        assert!(without_id(&new) == without_id(&fixture.bytes()), "{name}");
    }
}

/// The method can be read, so the message must not claim that it is unknown.
#[test]
fn azo_is_never_written() {
    let dir = tempfile::tempdir().unwrap();
    let options = CreateOptions {
        method: Some("azo".into()),
        ..CreateOptions::default()
    };
    let new = dir.path().join("new.egg");
    let created = engine().create(&new, Some("egg"), &options, false, &Ctx::default());
    let e = created.err().unwrap();
    assert_eq!(e.code(), ErrorCode::InvalidArgument);
    assert!(e.message().starts_with("cannot write EGG"), "{e}");

    let fixture = Fixture::get("alzip/azo.egg");
    // The record of a block begins with its method.
    let block = [0x13, 0x0c, 0xb5, 0x02, 3];
    let azo = |bytes: &[u8]| bytes.windows(5).filter(|w| *w == block).count();
    assert_eq!(azo(&fixture.bytes()), 1);
    assert_eq!(azo(&repack(&fixture, CreateOptions::default(), true)), 1);
    assert_eq!(azo(&repack(&fixture, CreateOptions::default(), false)), 0);
}
