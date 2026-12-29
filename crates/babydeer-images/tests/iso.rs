//! ISO 9660 and UDF: our own images, checked by the conformance suite, and those of
//! other programs.

mod common;

use std::{fs, process::Command};

use babydeer_core::{
    Ctx, EntryKind, ErrorCode, Metadata,
    format::OpenOptions,
    testing::{Conformance, mutate},
    writer::{CreateOptions, EntryData, NewEntry},
};
use common::{contents, engine, fixture, listing, open, open_with, text};

const ENTRY_TIME: &str = "2024-05-17T01:02:03Z";

fn create(path: &std::path::Path, options: &CreateOptions, files: &[(&str, &[u8])]) {
    let engine = engine();
    let ctx = Ctx::default();
    let mut writer = engine
        .create(path, Some("iso"), options, true, &ctx)
        .unwrap();
    for (name, content) in files {
        let entry = NewEntry {
            path: (*name).to_owned(),
            meta: Metadata {
                modified: ENTRY_TIME.parse().ok(),
                ..Metadata::default()
            },
            data: EntryData::Bytes(content.to_vec()),
        };
        writer.add(entry, &ctx).unwrap();
    }
    writer.finish(&ctx).unwrap();
}

#[test]
fn conformance() {
    let mut handlers = babydeer_images::handlers().into_iter();
    let handler = handlers.find(|handler| handler.formats().iter().any(|f| f.id == "iso"));
    Conformance::new(handler.unwrap(), "iso").all(300);
}

/// Plain ImgBurn parts have no header, even when a volume splits a directory or file.
#[test]
fn split_iso_from_first_or_later_part() {
    let dir = tempfile::tempdir().unwrap();
    let iso = dir.path().join("disc.iso");
    let data = babydeer_core::testing::Rng(1).bytes(120_000);
    create(&iso, &CreateOptions::default(), &[("사진.bin", &data)]);
    let mut bytes = fs::read(&iso).unwrap();
    // This is still the ISO's system area, not a compressed volume header.
    bytes[16_383..16_387].copy_from_slice(b"IsZ!");
    bytes[16_383 + 34] = 1;
    let engine = engine();
    let open = |path| engine.open(path, &OpenOptions::default(), &Ctx::default());
    for (base, letter, size) in [("a", 'i', 16_383), ("b", 'I', 65_536)] {
        let path = |n| dir.path().join(format!("{base}.{letter}{n:02}"));
        let parts: Vec<_> = bytes
            .chunks(size)
            .enumerate()
            .map(|(i, chunk)| {
                let file = path(i);
                fs::write(&file, chunk).unwrap();
                file
            })
            .collect();
        let extra = path(parts.len());
        fs::write(&extra, [0; 2048]).unwrap();
        for i in [0, 1, parts.len() - 1] {
            let mut archive = open(path(i)).unwrap();
            assert_eq!(archive.info().volumes, parts);
            assert_eq!(archive.info().format, "disc");
            assert_eq!(contents(&mut archive)["사진.bin"].as_ref().unwrap(), &data);
        }
        assert!(open(extra.clone()).is_err());
        fs::remove_file(extra).unwrap();
        let shorten = |n| {
            let file = path(n);
            let mut part = fs::read(&file).unwrap();
            part.pop();
            fs::write(file, part).unwrap();
            assert_eq!(open(path(0)).err().unwrap().code(), ErrorCode::Truncated);
        };
        let last = parts.last().unwrap();
        let saved = fs::read(last).unwrap();
        fs::remove_file(last).unwrap();
        assert_eq!(
            open(path(0)).err().unwrap().code(),
            ErrorCode::MissingVolume
        );
        fs::write(last, saved).unwrap();
        shorten(parts.len() - 1);
        shorten(1);
        fs::remove_file(path(1)).unwrap();
        for i in [0, 2] {
            let error = open(path(i)).err().unwrap();
            assert_eq!(error.code(), ErrorCode::MissingVolume);
            assert_eq!(error.path(), Some(path(1).as_path()));
        }
    }
}

#[cfg(unix)]
#[test]
fn split_iso_does_not_follow_a_link_to_another_directory() {
    let dir = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let first = dir.path().join("x.i00");
    let second = other.path().join("x.i01");
    let iso = fixture("rock-ridge.iso");
    let (a, b) = iso.split_at(iso.len() / 2);
    fs::write(&first, a).unwrap();
    fs::write(&second, b).unwrap();
    std::os::unix::fs::symlink(second, dir.path().join("x.i01")).unwrap();
    let error = engine()
        .open(first, &OpenOptions::default(), &Ctx::default())
        .err()
        .unwrap();
    assert_eq!(error.code(), ErrorCode::MissingVolume);
}

#[test]
fn split_udf_ends_at_the_last_anchor_or_virtual_table() {
    for (name, label) in [
        ("rewritable.udf", "Rewritable"),
        ("write-once.udf", "Write-once"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let image = fixture(name);
        let halves = image.chunks(image.len() / 2);
        let path = |n| dir.path().join(format!("x.i{n:02}"));
        for (n, data) in halves.enumerate() {
            fs::write(path(n), data).unwrap();
        }
        fs::write(path(2), [0; 2048]).unwrap();
        let open = || engine().open(path(0), &OpenOptions::default(), &Ctx::default());
        let archive = open().unwrap();
        assert_eq!(archive.info().comment.as_deref(), Some(label));
        assert_eq!(archive.info().volumes, [path(0), path(1)]);
        drop(archive);
        // Damage the checksum in the last sector. The first anchor alone
        // should not let the reader accept a cut-off image.
        let mut last = fs::read(path(1)).unwrap();
        let checksum = last.len() - 2048 + 4;
        last[checksum] ^= 1;
        fs::write(path(1), last).unwrap();
        assert!(open().is_err());
    }
}

#[test]
fn rock_ridge_has_everything_unix_knows() {
    let mut archive = open(fixture("rock-ridge.iso"), "x.iso").unwrap();
    let info = archive.info();
    assert_eq!(info.variant.as_deref(), Some("ISO 9660, Rock Ridge"));
    assert_eq!(info.comment.as_deref(), Some("Holiday 2024"));
    let found = listing(&archive);
    let long = format!("{}.data", "n".repeat(200));
    for expected in [
        "deep/link -> ../readme.txt",
        // Too deep for the standard, so it is stored somewhere else.
        "deep/1/2/3/4/5/6/7/8/9/file.txt",
        "사진/가족 여행 사진 모음.txt",
        "readme.txt = hard.txt",
        "empty/",
        &long,
    ] {
        assert!(
            found.iter().any(|line| line == expected),
            "{expected}: {found:#?}"
        );
    }
    assert!(
        !found.iter().any(|line| line.contains("moved")),
        "{found:#?}"
    );
    let deep = archive.entries().iter().find(|e| e.path == "deep").unwrap();
    assert_eq!(deep.meta.unix_mode, Some(0o750));
    assert_eq!(deep.meta.modified, ENTRY_TIME.parse().ok());
    let contents = contents(&mut archive);
    assert_eq!(text(&contents, "hard.txt"), "hello\n");
    assert_eq!(text(&contents, "text.txt"), "compress me ".repeat(2000));
    assert_eq!(text(&contents, "deep/1/2/3/4/5/6/7/8/9/file.txt"), "deep\n");
}

#[test]
fn targets_of_links_may_need_several_fields() {
    let archive = open(fixture("links.iso"), "x.iso").unwrap();
    let target = ["c"; 6].map(|c| c.repeat(70)).join("/");
    let expected = [
        "absolute -> /abs/path".to_owned(),
        "dots -> ../up/./x".to_owned(),
        format!("long-link -> {target}"),
    ];
    assert_eq!(listing(&archive), expected);
}

#[test]
fn udf_is_better_than_plain_names() {
    let mut archive = open(fixture("udf-bridge.iso"), "x.iso").unwrap();
    let info = archive.info();
    assert_eq!(info.variant.as_deref(), Some("UDF 1.02"));
    assert_eq!(info.comment.as_deref(), Some("Holiday 2024"));
    let entry = archive
        .entries()
        .iter()
        .find(|e| e.path == "text.txt")
        .unwrap();
    assert_eq!(entry.meta.modified, ENTRY_TIME.parse().ok());
    // All files have the same permissions on such a disc, which means nothing.
    assert_eq!(entry.meta.unix_mode, None);
    let contents = contents(&mut archive);
    assert_eq!(text(&contents, "사진/가족 여행 사진 모음.txt"), "one\n");
    assert_eq!(text(&contents, "text.txt"), "compress me ".repeat(2000));
}

#[test]
fn names_in_an_old_code_page_are_decoded() {
    let mut archive = open(fixture("korean.iso"), "x.iso").unwrap();
    assert!(archive.info().name_encoding.is_some());
    let mut entries = archive.entries().iter();
    let entry = entries.find(|e| e.path == "사진").unwrap();
    assert_eq!(
        entry.raw_path.as_deref(),
        Some(&[0xbb, 0xe7, 0xc1, 0xf8][..])
    );
    assert_eq!(text(&contents(&mut archive), "사진/가족 여행.txt"), "one\n");
}

#[test]
fn zisofs_is_unpacked() {
    let mut archive = open(fixture("zisofs.iso"), "x.iso").unwrap();
    let entry = &archive.entries()[0];
    assert_eq!(entry.method.as_deref(), Some("zisofs"));
    assert_eq!(entry.size, Some(24_000));
    assert!(
        entry
            .packed_size
            .is_some_and(|size| (100..1000).contains(&size))
    );
    let contents = contents(&mut archive);
    assert_eq!(text(&contents, "text.txt"), "compress me ".repeat(2000));
}

#[test]
fn boot_images_have_a_folder_of_their_own() {
    let mut archive = open(fixture("boot.iso"), "x.iso").unwrap();
    let found = listing(&archive);
    let expected = [
        "bios.img",
        "boot.catalog",
        "readme.txt",
        "[BOOT]/",
        "[BOOT]/BIOS.img",
    ];
    assert_eq!(found, expected);
    let contents = contents(&mut archive);
    let image = contents["[BOOT]/BIOS.img"].as_ref().unwrap();
    assert_eq!((image.len(), &image[..2]), (2048, &[0xfa, 0xf4][..]));
}

#[test]
fn the_last_session_counts() {
    let archive = open(fixture("sessions.iso"), "x.iso").unwrap();
    assert_eq!(listing(&archive), ["first.txt", "second.txt"]);
}

#[test]
fn discs_that_are_written_in_packets_can_be_read() {
    for (name, label) in [
        ("write-once.udf", "Write-once"),
        ("rewritable.udf", "Rewritable"),
    ] {
        // Usually other programs append zeros.
        for padding in [0, 1 << 20] {
            let mut image = fixture(name);
            image.resize(image.len() + padding, 0);
            let archive = open(image, name).unwrap();
            assert_eq!(archive.info().comment.as_deref(), Some(label));
            assert_eq!(archive.info().variant.as_deref(), Some("UDF 2.01"));
            assert!(archive.entries().is_empty());
        }
    }
}

#[test]
fn the_rest_of_an_image_that_was_cut_off_can_be_saved() {
    let whole = fixture("rock-ridge.iso");
    let expected = contents(&mut open(whole.clone(), "x.iso").unwrap());
    // Folders come first in this image.
    let cut = whole[..whole.len() - 20_000].to_vec();
    let error = open(cut.clone(), "x.iso").err().unwrap();
    assert_eq!(error.code(), ErrorCode::Truncated);
    let options = OpenOptions {
        lenient: true,
        ..OpenOptions::default()
    };
    let mut archive = open_with(cut, "x.iso", &options).unwrap();
    assert!(archive.info().damaged);
    let found = contents(&mut archive);
    assert_eq!(found.len(), expected.len());
    let (good, bad): (Vec<_>, Vec<_>) = found.iter().partition(|(_, data)| data.is_ok());
    assert!(!good.is_empty() && !bad.is_empty());
    for (path, data) in good {
        assert_eq!(data.as_ref().ok(), expected[path].as_ref().ok(), "{path}");
    }
    for (path, data) in bad {
        assert_eq!(
            data.as_ref().unwrap_err().code(),
            ErrorCode::Truncated,
            "{path}"
        );
    }
}

#[test]
fn damaged_images_do_no_harm() {
    let engine = engine();
    for name in [
        "rock-ridge.iso",
        "zisofs.iso",
        "boot.iso",
        "sessions.iso",
        "write-once.udf",
    ] {
        mutate(&engine, &fixture(name), name, 300);
    }
    mutate(&engine, &fixture("udf-bridge.iso"), "x.iso", 600);
}

#[test]
fn a_label_can_be_chosen() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("x.iso");
    let label = |text: Option<&str>| {
        let mut options = CreateOptions::default();
        if let Some(text) = text {
            options.extra.insert("label".into(), text.into());
        }
        create(&path, &options, &[("Fotos/a.txt", b"a")]);
        let archive = open(fs::read(&path).unwrap(), "x.iso").unwrap();
        archive.info().comment.clone().unwrap()
    };
    assert_eq!(label(Some("가족 사진 2024")), "가족 사진 2024");
    assert_eq!(label(None), "Fotos");
}

/// Reading the files for the first image changes the times of the last access.
#[test]
fn times_of_access_make_no_difference() {
    let folder = tempfile::tempdir().unwrap();
    let ctx = Ctx::default();
    let images = ["2024-05-17T01:02:03Z", "2024-05-18T01:02:03Z"].map(|time| {
        let path = folder.path().join("x.iso");
        let mut writer = engine()
            .create(&path, Some("iso"), &CreateOptions::default(), true, &ctx)
            .unwrap();
        let entry = NewEntry {
            path: "a".to_owned(),
            meta: Metadata {
                modified: ENTRY_TIME.parse().ok(),
                accessed: time.parse().ok(),
                ..Metadata::default()
            },
            data: EntryData::Bytes(b"a".to_vec()),
        };
        writer.add(entry, &ctx).unwrap();
        writer.finish(&ctx).unwrap();
        fs::read(&path).unwrap()
    });
    assert!(images[0] == images[1]);
}

/// Windows shows other names than those that were given, so the user has to know.
#[test]
fn names_that_joliet_does_not_allow_are_reported() {
    let folder = tempfile::tempdir().unwrap();
    let ctx = Ctx::default();
    let engine = engine();
    let path = folder.path().join("x.iso");
    let mut writer = engine
        .create(&path, Some("iso"), &CreateOptions::default(), true, &ctx)
        .unwrap();
    for name in ["a;b", "사진 (1).jpg", "12:30"] {
        let entry = NewEntry {
            path: name.to_owned(),
            meta: Metadata::default(),
            data: EntryData::Empty,
        };
        writer.add(entry, &ctx).unwrap();
    }
    writer.finish(&ctx).unwrap();
    let warnings = ctx.warnings();
    let changed: Vec<_> = warnings
        .iter()
        .filter(|warning| warning.code == "name_changed")
        .map(|warning| warning.entry.as_deref().unwrap())
        .collect();
    assert_eq!(changed, ["a;b", "12:30"]);
}

#[test]
fn too_many_folders_are_refused_at_once() {
    let folder = tempfile::tempdir().unwrap();
    let ctx = Ctx::default();
    let engine = engine();
    let path = folder.path().join("x.iso");
    let mut writer = engine
        .create(&path, Some("iso"), &CreateOptions::default(), true, &ctx)
        .unwrap();
    let mut add = |number: usize| {
        let entry = NewEntry {
            path: format!("{}/{number}", number / 1000),
            meta: Metadata {
                kind: EntryKind::Directory,
                ..Metadata::default()
            },
            data: EntryData::Empty,
        };
        writer.add(entry, &ctx)
    };
    // One for each thousand, and the root folder.
    for number in 0..65535 - 66 - 1 {
        add(number).unwrap();
    }
    assert!(add(65535 - 66 - 1).is_err());
}

/// Names that are the same once they have been shortened, and names that only just fit.
#[test]
fn similar_names_stay_apart() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("x.iso");
    let mut names = Vec::new();
    for i in 0..300 {
        names.push(format!(
            "한글 {}.txt",
            "이름 ".repeat(1 + i / 10) + &i.to_string()
        ));
        names.push(format!("{}{i}.txt", "n".repeat(i % 240)));
    }
    let files: Vec<(&str, &[u8])> = names.iter().map(|n| (&n[..], n.as_bytes())).collect();
    create(&path, &CreateOptions::default(), &files);
    let image = fs::read(&path).unwrap();
    let mut archive = open(image.clone(), "x.iso").unwrap();
    let found = contents(&mut archive);
    assert_eq!(found.len(), names.len());
    for name in &names {
        assert_eq!(&text(&found, name), name);
    }

    // The Joliet tree, which Windows shows. Without its announcement in the record of
    // the root folder nobody looks for Rock Ridge.
    let mut joliet = image;
    let root = u32::from_le_bytes(joliet[0x8000 + 158..][..4].try_into().unwrap());
    let fields = root as usize * 2048 + 34;
    joliet[fields..fields + 200].fill(0);
    let mut archive = open(joliet, "x.iso").unwrap();
    assert_eq!(archive.info().variant.as_deref(), Some("ISO 9660, Joliet"));
    let found = contents(&mut archive);
    assert_eq!(found.len(), names.len());
    let mut texts: Vec<_> = found.values().map(|data| data.clone().unwrap()).collect();
    let mut expected: Vec<_> = names.iter().map(|name| name.as_bytes().to_vec()).collect();
    texts.sort_unstable();
    expected.sort_unstable();
    assert_eq!(texts, expected);
}

/// The data must be behind the fields with the name, for libarchive.
#[test]
fn a_long_name_for_a_link_moves_the_data() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("x.iso");
    create_long_link(&path);
    let image = fs::read(&path).unwrap();
    let last = |text: &[u8]| {
        let at = image.windows(text.len()).rposition(|part| part == text);
        at.unwrap()
    };
    assert!(last(b"content of the file") > last(&[b'n'; 200]));
    let mut archive = open(image, "x.iso").unwrap();
    let long = "n".repeat(230);
    assert_eq!(
        listing(&archive),
        ["a".to_owned(), "b".to_owned(), format!("{long} = a")]
    );
    let contents = contents(&mut archive);
    assert_eq!(text(&contents, "a"), "content of the file");
    assert_eq!(text(&contents, "b"), "another");
}

fn create_long_link(path: &std::path::Path) {
    let ctx = Ctx::default();
    let options = CreateOptions::default();
    let engine = engine();
    let mut writer = engine
        .create(path, Some("iso"), &options, true, &ctx)
        .unwrap();
    let target = "a".to_owned();
    let files = [
        ("a".to_owned(), EntryKind::File, &b"content of the file"[..]),
        ("b".to_owned(), EntryKind::File, b"another"),
        ("n".repeat(230), EntryKind::Hardlink { target }, b""),
    ];
    for (path, kind, content) in files {
        let entry = NewEntry {
            path,
            meta: Metadata {
                kind,
                ..Metadata::default()
            },
            data: EntryData::Bytes(content.to_vec()),
        };
        writer.add(entry, &ctx).unwrap();
    }
    writer.finish(&ctx).unwrap();
}

/// Links whose targets need several areas, in front of a file with a long name.
fn create_long_targets(path: &std::path::Path) {
    let ctx = Ctx::default();
    let engine = engine();
    let mut writer = engine
        .create(path, Some("iso"), &CreateOptions::default(), true, &ctx)
        .unwrap();
    for name in ["a", "b"] {
        let target = vec!["z".repeat(150); 25].join("/");
        let entry = NewEntry {
            path: name.to_owned(),
            meta: Metadata {
                kind: EntryKind::Symlink { target },
                ..Metadata::default()
            },
            data: EntryData::Empty,
        };
        writer.add(entry, &ctx).unwrap();
    }
    let entry = NewEntry {
        path: "n".repeat(230),
        meta: Metadata::default(),
        data: EntryData::Bytes(b"long".to_vec()),
    };
    writer.add(entry, &ctx).unwrap();
    writer.finish(&ctx).unwrap();
}

/// The tar of Windows and macOS is that of libarchive, which reads ISO images. It is
/// strict about the order of the parts.
#[test]
fn libarchive_reads_our_images() {
    let tar = ["bsdtar", "tar"].into_iter().find(|tar| {
        let version = Command::new(tar).arg("--version").output();
        version.is_ok_and(|v| String::from_utf8_lossy(&v.stdout).contains("bsdtar"))
    });
    let Some(tar) = tar else {
        eprintln!("skipped, there is no bsdtar");
        return;
    };
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("x.iso");
    // Names of all lengths, so that their fields are in all possible places.
    let names: Vec<String> = (1..=240).map(|n| format!("d/{}", "x".repeat(n))).collect();
    let files: Vec<(&str, &[u8])> = names.iter().map(|n| (&n[..], n.as_bytes())).collect();
    create(&path, &CreateOptions::default(), &files);
    let output = Command::new(tar).arg("-tf").arg(&path).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let listed = String::from_utf8_lossy(&output.stdout).into_owned();
    let listed: Vec<&str> = listed
        .lines()
        .map(|line| line.trim_start_matches("./"))
        .collect();
    for name in &names {
        assert!(listed.contains(&&name[..]), "{name}");
    }

    create_long_targets(&path);
    let output = Command::new(tar).arg("-tvf").arg(&path).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let listed = String::from_utf8_lossy(&output.stdout).into_owned();
    for name in ["n".repeat(230), "z".repeat(150)] {
        assert!(listed.contains(&name), "{name}");
    }

    create_long_link(&path);
    let output = Command::new(tar)
        .arg("-xOf")
        .arg(&path)
        .arg("a")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"content of the file");
}
