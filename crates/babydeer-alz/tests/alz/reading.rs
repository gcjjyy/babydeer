//! Archives made by other programs.

use babydeer_core::{
    EntryKind,
    charset::{CodePage, NameEncoding},
    format::{Confidence, FormatHandler, Input, Probe},
    source::SharedSource,
    testing::Rng,
    time,
};

use super::*;

const FOX: &str = "The quick brown fox jumps over the lazy dog. ";

/// Since all checksums were calculated by ALZip, data that can be read without an
/// error is right.
#[test]
fn everything_alzip_has_written_can_be_read() {
    for (name, count, bytes) in [
        ("bzip2", 2, 4500),
        ("bzip2_dlz", 1, 3600),
        ("deflate_empty", 5, 9401),
        ("dir_tree", 5, 42),
        ("enc_deflate", 2, 3662),
        ("enc_store", 1, 3600),
        ("korean_names", 9, 2122),
        ("enc_korean_names", 9, 2122),
    ] {
        let mut archive = open(&fixture(&format!("alzip/{name}.alz")));
        assert!(!archive.info().damaged);
        assert_eq!(archive.info().volumes.len(), 1);
        assert_eq!(archive.info().encrypted, name.starts_with("enc"));
        let found = read_all(&mut archive);
        assert_eq!(found.len(), count, "{name}");
        let sizes = found.iter().map(|(path, content)| match content {
            Ok(content) => content.len(),
            Err(e) => panic!("{name}, {path}: {e}"),
        });
        assert_eq!(sizes.sum::<usize>(), bytes, "{name}");
    }
}

#[test]
fn known_content_and_metadata() {
    let mut archive = open(&fixture("alzip/bzip2_dlz.alz"));
    let text = entry(&archive, "text.txt");
    assert_eq!(text.size, Some(3600));
    assert_eq!(text.packed_size, Some(119));
    assert_eq!(text.crc32, Some(0x2c19_aec0));
    assert_eq!(text.method.as_deref(), Some("BZip2"));
    assert_eq!(text.meta.dos_attributes, Some(0x20));
    let date = (2026 - 1980) << 9 | 7 << 5 | 27;
    let modified = time::from_dos(date, 3 << 11 | 37 << 5 | 24);
    assert_eq!(text.meta.modified, modified);
    assert_eq!(text.raw_path, None);
    let found = read_all(&mut archive);
    assert_eq!(found[0].1.as_deref(), Ok(FOX.repeat(80).as_bytes()));

    let mut archive = open(&fixture("alzip/dir_tree.alz"));
    let folder = &archive.entries()[0];
    assert_eq!(folder.meta.kind, EntryKind::Directory);
    assert_eq!((folder.size, &folder.method), (None, &None));
    assert!(!folder.path.ends_with('/'));
    let found = read_all(&mut archive);
    assert_eq!(found[1].1.as_deref(), Ok(&b"level 3 deepest\n"[..]));
}

#[test]
fn korean_names_are_decoded() {
    for locale in [None, Some("de-DE"), Some("ko")] {
        let options = OpenOptions {
            locale: locale.map(str::to_owned),
            ..OpenOptions::default()
        };
        let archive = try_open(&fixture("alzip/korean_names.alz"), &options).unwrap();
        let paths: Vec<_> = archive.entries().iter().map(|e| &*e.path).collect();
        assert_eq!(
            paths,
            [
                "repeated.txt",
                "뷁테스트.txt",
                "한글파일.txt",
                "subdir/nested/deep.txt",
                "subdir/inner.txt",
                "binary.bin",
                "empty.txt",
                "euckr_content.txt",
                "hello.txt"
            ]
        );
        let raw = entry(&archive, "뷁테스트.txt").raw_path.as_deref();
        assert_eq!(raw, Some(&b"\x94\xee\xc5\xd7\xbd\xba\xc6\xae.txt"[..]));
        let label = CodePage::KOREAN.label();
        assert_eq!(archive.info().name_encoding, Some(label));
    }
    let options = OpenOptions {
        encoding: NameEncoding::Fixed(CodePage::WESTERN),
        ..OpenOptions::default()
    };
    let archive = try_open(&fixture("alzip/korean_names.alz"), &options).unwrap();
    assert_eq!(archive.entries()[2].path, "ÇÑ±ÛÆÄÀÏ.txt");
}

#[test]
fn rare_forms() {
    let mut archive = open(&fixture("own/widths.alz"));
    let found = read_all(&mut archive);
    assert_eq!(found.len(), 4);
    assert!(
        found
            .iter()
            .all(|(_, c)| c.as_deref() == Ok(b"Hello, ALZ!\n"))
    );

    let text = "ALZ bzip2 variant test. ".repeat(12);
    let found = read_all(&mut open(&fixture("own/standard_bzip2.alz")));
    assert_eq!(found[0].1.as_deref(), Ok(text.as_bytes()));

    let mut archive = open(&fixture("own/obfuscated.alz"));
    assert_eq!(
        archive.entries()[0].method.as_deref(),
        Some("Obfuscated Deflate")
    );
    let found = read_all(&mut archive);
    assert_eq!(found[0].1.as_ref().map(Vec::len), Ok(210));

    let mut archive = open(&fixture("own/comment.alz"));
    assert_eq!(archive.info().comment.as_deref(), Some("보관 comment"));
    let comment = archive.entries()[0].meta.comment.as_deref();
    assert_eq!(comment, Some("file note"));
    assert_eq!(
        read_all(&mut archive)[0].1.as_deref(),
        Ok(&b"Hello, ALZ!\n"[..])
    );
}

#[test]
fn passwords() {
    for name in ["enc_store", "enc_deflate", "enc_korean_names"] {
        let path = fixture(&format!("alzip/{name}.alz"));
        for (options, expected) in [
            (OpenOptions::default(), ErrorCode::PasswordRequired),
            (with_password("guess"), ErrorCode::WrongPassword),
        ] {
            let mut archive = try_open(&path, &options).unwrap();
            let entries = archive.entries().to_vec();
            for (entry, (path, content)) in entries.iter().zip(read_all(&mut archive)) {
                // The empty one needs no password.
                let expected = if entry.encrypted {
                    Err(expected)
                } else {
                    Ok(Vec::new())
                };
                assert_eq!(content, expected, "{name}, {path}");
            }
        }
    }
}

/// One in 256 wrong passwords has the right check byte.
#[test]
fn wrong_passwords_are_told_from_damage() {
    let path = fixture("alzip/enc_deflate.alz");
    let candidates = (0..3000).map(|i| Password::new(format!("guess {i}")));
    let options = OpenOptions {
        passwords: Arc::new(Passwords::new(candidates.chain([Password::new(PASSWORD)]))),
        ..OpenOptions::default()
    };
    let mut archive = try_open(&path, &options).unwrap();
    let found = read_all(&mut archive);
    assert!(found.iter().all(|(_, content)| content.is_ok()));
}

#[test]
fn only_what_was_asked_for_is_read() {
    let mut archive = open(&fixture("alzip/korean_names.alz"));
    let selection: Selection = [2, 8, 99].into_iter().collect();
    let found = read_selected(&mut archive, &selection);
    let paths: Vec<_> = found.iter().map(|(path, _)| &**path).collect();
    assert_eq!(paths, ["한글파일.txt", "hello.txt"]);
}

#[test]
fn archives_are_recognised_by_their_content() {
    let handlers = babydeer_alz::handlers();
    let handler: &dyn FormatHandler = &*handlers[0];
    let probe = |head: &[u8], name: &str| {
        let source: SharedSource = Arc::new(head.to_vec());
        let probe = Probe {
            head,
            source: &source,
            name,
        };
        handler.probe(&probe).map(|(_, confidence)| confidence)
    };
    let sample = std::fs::read(fixture("alzip/dir_tree.alz")).unwrap();
    assert_eq!(probe(&sample, "x"), Some(Confidence::CERTAIN));
    let mut empty = b"ALZ\x01\x0a\0\0\0CLZ\x01".to_vec();
    empty.extend(b"\0\0\0\0\0\0\0\0CLZ\x02");
    assert_eq!(probe(&empty, "x"), Some(Confidence::CERTAIN));
    let later = std::fs::read(fixture("own/split.a00")).unwrap();
    assert_eq!(probe(&later, "x.a00"), Some(Confidence::STRONG));
    assert_eq!(probe(&sample[..10], "x.alz"), Some(Confidence::STRONG));
    assert_eq!(probe(&sample[..4], "x.alz"), Some(Confidence::WEAK));
    // Without its beginning, a file needs the right name.
    assert_eq!(probe(&sample[1..], "x.alz"), Some(Confidence::NAME_ONLY));
    assert_eq!(probe(&sample[1..], "x.bin"), None);
    for other in [&b"EGGA\0\x01"[..], b"ALZ", b"ALZ\x02", b"PK\x03\x04", b""] {
        assert_eq!(probe(other, "x.alz"), None);
    }
}

#[test]
fn self_extracting_programs() {
    let dir = tempfile::tempdir().unwrap();
    // Not a program that runs, but one that begins like it.
    let mut program = b"MZ".to_vec();
    program.extend(Rng(1).text(100_000));
    program.extend(std::fs::read(fixture("alzip/enc_korean_names.alz")).unwrap());
    let path = dir.path().join("setup.exe");
    std::fs::write(&path, &program).unwrap();
    let mut archive = open(&path);
    assert_eq!(archive.format().id, "alz");
    let found = read_all(&mut archive);
    assert_eq!(found.len(), 9);
    assert!(found.iter().all(|(_, content)| content.is_ok()));
}

#[test]
fn an_archive_does_not_have_to_be_a_file() {
    let data = std::fs::read(fixture("alzip/dir_tree.alz")).unwrap();
    let input = Input::from_source(Arc::new(data), "x.alz");
    let mut archive = engine()
        .open_input(input, &OpenOptions::default(), &Ctx::default())
        .unwrap();
    assert_eq!(read_all(&mut archive).len(), 5);
}
