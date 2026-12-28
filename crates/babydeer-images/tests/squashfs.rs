//! SquashFS and AppImage.

mod common;

use babydeer_core::{ErrorCode, format::OpenOptions, testing::mutate};
use common::{contents, engine, fixture, listing, open, open_with, text};

fn image(name: &str) -> Vec<u8> {
    fixture(&format!("squashfs/{name}.sqfs"))
}

fn check(data: Vec<u8>, name: &str) {
    let mut archive = open(data, name).unwrap();
    let mut expected = vec![
        "bin/",
        "bin/run",
        "empty",
        "holes.bin",
        "large.bin",
        "noise.bin",
        "null Special",
        "readme.txt",
        "same.txt = readme.txt",
        "아기사슴/",
        "아기사슴/link -> ../readme.txt",
        "아기사슴/나무.txt",
    ];
    let has_owner = !name.contains("plain");
    if !has_owner {
        expected.retain(|line| !line.starts_with("null"));
    }
    assert_eq!(listing(&archive), expected, "{name}");
    let entries = archive.entries();
    let program = &entries[1].meta;
    assert_eq!(program.unix_mode, Some(0o4755));
    assert_eq!(program.modified.unwrap().as_second(), 1_700_000_000);
    if has_owner {
        assert_eq!((program.uid, program.gid), (Some(1000), Some(70_000)));
    }

    let files = contents(&mut archive);
    assert_eq!(text(&files, "bin/run"), "#!/bin/sh\necho hi\n");
    assert_eq!(text(&files, "아기사슴/나무.txt"), "아기사슴\n");
    let line = |i: u32| format!("{} green bottles\n", i * 7919 % 997);
    assert_eq!(
        text(&files, "readme.txt"),
        (0..40).map(line).collect::<String>()
    );
    let number = |i: u64| format!("{},", i * i * i % 9973);
    assert_eq!(
        text(&files, "large.bin"),
        (0..2000).map(number).collect::<String>()
    );
    let hole = [&b"begin"[..], &[0; 20_000], b"end"].concat();
    assert!(*files["holes.bin"].as_ref().unwrap() == hole, "{name}");
    assert_eq!(files["noise.bin"].as_ref().unwrap().len(), 100);
    assert_eq!(text(&files, "empty"), "");
}

#[test]
fn every_compression() {
    for (name, method) in [
        ("gzip", "Deflate"),
        ("lzma", "LZMA"),
        ("lzo", "LZO"),
        ("xz", "XZ"),
        ("lz4", "LZ4"),
        ("zstd", "Zstandard"),
        ("plain", "Store"),
    ] {
        let data = image(name);
        let archive = open(data.clone(), "x").unwrap();
        assert_eq!(archive.format().id, "squashfs");
        let mut entries = archive.entries().iter();
        let large = entries.find(|entry| entry.path == "large.bin").unwrap();
        assert_eq!(large.method.as_deref(), Some(method));
        check(data, name);
    }
}

/// The smallest program for Linux: nothing but a header and a table of sections.
fn program() -> Vec<u8> {
    let mut program = vec![0; 128];
    program[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    program[8..11].copy_from_slice(b"AI\x02");
    program[0x28] = 64;
    program[0x3a] = 64;
    program[0x3c] = 1;
    program
}

#[test]
fn an_appimage() {
    for gap in [0, 24] {
        let mut data = program();
        data.resize(data.len() + gap, 0);
        let start = data.len() as u64;
        data.extend(image("zstd"));
        let archive = open(data.clone(), "x.AppImage").unwrap();
        assert_eq!(archive.format().id, "appimage");
        assert_eq!(archive.info().sfx_offset, start);
        check(data, "x.AppImage");
    }
    let mut data = program();
    data.extend(b"DWARFS\x02\x05");
    let error = open(data, "x.AppImage").err().unwrap();
    assert_eq!(error.code(), ErrorCode::UnsupportedFormat);
}

#[test]
fn what_is_not_supported_has_a_name() {
    let mut old = image("gzip");
    old[28] = 3;
    let error = open(old, "x").err().unwrap();
    assert_eq!(error.code(), ErrorCode::UnsupportedFormat);
    let mut other = image("gzip");
    other[..4].copy_from_slice(b"sqsh");
    let error = open(other, "x").err().unwrap();
    assert_eq!(error.code(), ErrorCode::UnsupportedFormat);
    let mut unknown = image("gzip");
    unknown[20] = 9;
    let error = open(unknown, "x").err().unwrap();
    assert_eq!(error.code(), ErrorCode::UnsupportedMethod);
}

#[test]
fn damage_is_noticed() {
    let whole = image("gzip");
    let error = open(whole[..whole.len() - 10].to_vec(), "x").err().unwrap();
    assert_eq!(error.code(), ErrorCode::Truncated);

    // Data begins right behind the header, with the first file of more than a block.
    let mut data = whole;
    data[200..260].fill(0xff);
    let mut archive = open(data, "x").unwrap();
    let files = contents(&mut archive);
    let failed = files.values().filter(|content| content.is_err()).count();
    assert!((1..files.len()).contains(&failed), "{failed}");
}

/// In an image that is not compressed, everything can be changed.
#[test]
fn a_folder_that_contains_itself() {
    let mut data = image("plain");
    let number = |at: usize| u64::from_le_bytes(data[at..at + 8].try_into().unwrap());
    let (inodes, folders, root) = (number(64), number(72), number(32));
    assert_eq!(root >> 16, 0);
    // The first name is `bin`. Its entry is behind the header of the group.
    let names = &data[folders as usize..];
    let at = folders as usize + names.windows(3).position(|w| w == b"bin").unwrap();
    assert!(folders > inodes);
    data[at - 8..at - 6].copy_from_slice(&(root as u16).to_le_bytes());
    let error = open(data.clone(), "x").err().unwrap();
    assert_eq!(error.code(), ErrorCode::Corrupt);

    let options = OpenOptions {
        lenient: true,
        ..OpenOptions::default()
    };
    let archive = open_with(data, "x", &options).unwrap();
    assert!(archive.info().damaged);
    let names = listing(&archive);
    assert!(names.contains(&"readme.txt".to_owned()));
    assert!(!names.contains(&"bin/".to_owned()));
}

#[test]
fn hostile_input() {
    for name in ["gzip", "lzma", "lzo", "xz", "lz4", "zstd", "plain"] {
        mutate(&engine(), &image(name), "x.sqfs", 150);
    }
}
