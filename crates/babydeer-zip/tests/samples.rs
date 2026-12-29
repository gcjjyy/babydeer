//! Archives made by other programs. How is described in `fixtures/README.md`.

use std::{collections::BTreeMap, io::Read, path::PathBuf, sync::Arc};

use babydeer_core::{
    Archive, Ctx, Engine, Entry, EntryKind, Error, ErrorCode, Password,
    format::{Input, OpenOptions},
    password::Passwords,
    reader::{Flow, Selection},
    source::SharedSource,
    time::Timestamp,
};

fn engine() -> Engine {
    Engine::new(babydeer_zip::handlers())
}

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"))
}

fn options(password: Option<&str>) -> OpenOptions {
    OpenOptions {
        passwords: Arc::new(Passwords::new(password.map(Password::new))),
        locale: Some("ko-KR".into()),
        ..OpenOptions::default()
    }
}

fn open(name: &str, password: Option<&str>) -> Archive {
    let source: SharedSource = Arc::new(fixture(name));
    engine()
        .open_input(
            Input::from_source(source, name),
            &options(password),
            &Ctx::default(),
        )
        .unwrap_or_else(|e| panic!("{name}: {e:?}"))
}

type Content = Result<Vec<u8>, ErrorCode>;

/// What is in the files, by name.
fn read(archive: &mut Archive) -> BTreeMap<String, (EntryKind, Content)> {
    let mut found = BTreeMap::new();
    let mut sink = |entry: &Entry, data: &mut dyn Read| {
        let mut content = Vec::new();
        let result = data.read_to_end(&mut content);
        let result = result.map(|_| content).map_err(|e| Error::from(e).code());
        let old = found.insert(entry.path.clone(), (entry.meta.kind.clone(), result));
        assert!(old.is_none(), "{} is there twice", entry.path);
        Ok(Flow::Continue)
    };
    let ctx = Ctx::default();
    archive
        .read_entries(&Selection::All, &ctx, &mut sink)
        .unwrap();
    assert!(ctx.warnings().is_empty(), "{:?}", ctx.warnings());
    found
}

/// The text in most of the samples.
fn text() -> Vec<u8> {
    let mut archive = open("infozip-stream.zip", None);
    let (_, content) = read(&mut archive).remove("-").unwrap();
    let text = content.unwrap();
    assert_eq!(text.len(), 3004);
    assert_eq!(crc32fast::hash(&text), 0x8618_4c6c);
    text
}

fn entry<'a>(archive: &'a Archive, path: &str) -> &'a Entry {
    let found = archive.entries().iter().find(|e| e.path == path);
    found.unwrap_or_else(|| panic!("no {path} in {:?}", archive.entries()))
}

#[test]
fn info_zip_on_unix() {
    for name in ["infozip.zip", "infozip-extras.zip"] {
        let mut archive = open(name, None);
        let files = read(&mut archive);
        let file = |path: &str| {
            let (kind, content) = &files[path];
            assert_eq!(*kind, EntryKind::File);
            content.as_deref().unwrap()
        };
        assert_eq!(files.len(), 7);
        assert_eq!(file("folder/run.sh"), b"echo hi\n");
        assert_eq!(file("folder/nothing"), b"");
        assert_eq!(file("한글 폴더/읽어 보기.txt"), text());
        assert_eq!(files["folder/empty"].0, EntryKind::Directory);
        let target = "run.sh".to_owned();
        assert_eq!(files["folder/link"].0, EntryKind::Symlink { target });

        let script = entry(&archive, "folder/run.sh");
        assert_eq!(script.meta.unix_mode, Some(0o750));
        assert_eq!(script.method.as_deref(), Some("Store"));
        let time: Timestamp = "2021-02-03T04:05:06Z".parse().unwrap();
        let is_exact = name == "infozip-extras.zip";
        if is_exact {
            assert_eq!(script.meta.modified, Some(time));
            assert_eq!((script.meta.uid, script.meta.gid), (Some(0), Some(0)));
        }
        let comment = (!is_exact).then_some("a comment\r\non two lines");
        assert_eq!(archive.info().comment.as_deref(), comment);
    }
}

#[test]
fn every_method_of_seven_zip_and_python() {
    let text = text();
    let methods = [
        ("Copy", "Store"),
        ("Deflate", "Deflate"),
        ("Deflate64", "Deflate64"),
        ("BZip2", "BZip2"),
        ("LZMA", "LZMA"),
        ("PPMd", "PPMd"),
    ];
    let mut archive = open("7zip-methods.zip", None);
    for (name, method) in methods {
        let entry = entry(&archive, &format!("{name}.txt"));
        assert_eq!(entry.method.as_deref(), Some(method));
    }
    for (name, (_, content)) in read(&mut archive) {
        assert_eq!(content.as_ref(), Ok(&text), "{name}");
    }
    let mut archive = open("7zip-xz.zip", None);
    assert_eq!(entry(&archive, "text.txt").method.as_deref(), Some("XZ"));
    assert_eq!(read(&mut archive)["text.txt"].1.as_ref(), Ok(&text));

    let mut archive = open("python-methods.zip", None);
    assert_eq!(archive.info().comment.as_deref(), Some("파이썬"));
    let files = read(&mut archive);
    assert_eq!(files.len(), 5);
    for name in ["lzma.txt", "bzip2.txt", "deflate.txt", "stored.txt"] {
        assert_eq!(files[name].1.as_ref(), Ok(&text), "{name}");
    }
    // Stored in single letters, as macOS does it. Putting them together is up to the
    // engine, which has to know if another file has the composed name.
    let decomposed = "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}.txt";
    assert_eq!(files[decomposed].1.as_deref(), Ok(&b"decomposed"[..]));
}

#[test]
fn zstandard_of_winzip() {
    let mut archive = open("winzip-zstd.zipx", None);
    assert_eq!(archive.info().format, "zipx");
    let method = entry(&archive, "тест.txt").method.as_deref();
    assert_eq!(method, Some("Zstandard"));
    let content = read(&mut archive).remove("тест.txt").unwrap().1.unwrap();
    assert_eq!(content.len(), 15_498);
    assert!(content.starts_with(b"using System;\r\n"));
}

/// The first program for the format had other methods.
#[test]
fn methods_of_the_first_pkzip() {
    for (name, method, path, content) in [
        (
            "zip_shrink.zip",
            "Shrink",
            "lorem.txt",
            "lorem ipsum dolor sit amet ".repeat(4),
        ),
        (
            "zip_reduce4.zip",
            "Reduce 4",
            "hello.txt",
            "hello world".to_owned(),
        ),
        (
            "zip_implode.zip",
            "Implode",
            "fox.txt",
            "The quick brown fox jumps over the lazy dog. ".repeat(5),
        ),
    ] {
        let mut archive = open(name, None);
        assert_eq!(entry(&archive, path).method.as_deref(), Some(method));
        let found = read(&mut archive).remove(path).unwrap().1.unwrap();
        assert_eq!(String::from_utf8(found).unwrap(), content);
    }
}

#[test]
fn encryption_of_other_programs() {
    let text = text();
    let entries = [
        ("infozip-crypt.zip", "text.txt", "ZipCrypto Deflate"),
        ("7zip-crypt.zip", "ZipCrypto.txt", "ZipCrypto Deflate"),
        ("7zip-crypt.zip", "AES128.txt", "AES-128 Deflate"),
        ("7zip-crypt.zip", "AES192.txt", "AES-192 Deflate"),
        ("7zip-crypt.zip", "AES256.txt", "AES-256 Deflate"),
    ];
    for (name, path, method) in entries {
        let mut archive = open(name, Some("secret"));
        assert!(archive.info().encrypted);
        let entry = entry(&archive, path);
        assert_eq!(entry.method.as_deref(), Some(method));
        assert!(entry.encrypted);
        assert_eq!(read(&mut archive)[path].1.as_ref(), Ok(&text), "{path}");
        for (password, code) in [
            (Some("Secret"), ErrorCode::WrongPassword),
            (None, ErrorCode::PasswordRequired),
        ] {
            let files = read(&mut open(name, password));
            assert!(files.values().all(|(_, content)| *content == Err(code)));
        }
    }
}

#[test]
fn names_of_old_windows_programs() {
    let mut archive = open("python-cp949.zip", None);
    assert_eq!(archive.info().name_encoding.as_deref(), Some("cp949"));
    let files = read(&mut archive);
    assert_eq!(files["새 폴더"].0, EntryKind::Directory);
    assert_eq!(files["새 폴더/사진 목록.txt"].1.as_ref(), Ok(&text()));
    // With a backslash in the archive.
    assert_eq!(
        files["새 폴더/보고서 최종.hwp"].1.as_deref(),
        Ok(&b"report"[..])
    );
    // Letters that Microsoft added to the Korean standard.
    assert_eq!(files["똠방각하.txt"].1.as_deref(), Ok(&b"x"[..]));
    let raw = entry(&archive, "똠방각하.txt").raw_path.as_deref();
    assert_eq!(raw, Some(&b"\x8cc\xb9\xe6\xb0\xa2\xc7\xcf.txt"[..]));

    let mut archive = open("python-cp932.zip", None);
    let files = read(&mut archive);
    assert_eq!(
        files["新しいフォルダ/ソフト表.txt"].1.as_deref(),
        Ok(&b"soft"[..])
    );
}

#[cfg(feature = "full")]
#[test]
fn winzip_media() {
    for (name, length, crc) in [
        ("winzip21-96.zipx", 7823, 0x7422_fe59),
        ("winzip21-94.zipx", 55587, 0xe6cd_b0ac),
        ("packmp3-mono_44100_032.zipx", 4180, 0x8939_084d),
        ("packmp3-mono_44100_040.zipx", 5224, 0xb184_f6fe),
        ("packmp3-stereo_intensity.zipx", 2085, 0x180b_0e34),
    ] {
        let files = read(&mut open(name, None));
        assert_eq!(files.len(), 1);
        let (_, result) = files.values().next().unwrap();
        let bytes = result.as_ref().unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert_eq!((bytes.len(), crc32fast::hash(bytes)), (length, crc));
    }
}
