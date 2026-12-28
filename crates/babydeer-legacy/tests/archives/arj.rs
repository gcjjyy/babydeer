//! ARJ archives made by ARJ, and damaged ones.

use std::{fs, path::Path, sync::Arc};

use babydeer_core::{
    ctx::{Ctx, Limits},
    engine::Archive,
    entry::EntryKind,
    error::{ErrorCode, Result},
    extract::ExtractOptions,
    format::{Input, OpenOptions},
    password::{Password, Passwords},
    testing, time,
};

use super::{
    engine, file, fixture, fixture_names, fixture_path, folder, kinds, open, read_all, symlink,
    unpack, with_password,
};

fn open_with(name: &str, options: &OpenOptions) -> Result<Archive> {
    engine().open(fixture_path(name), options, &Ctx::default())
}

fn names(archive: &Archive) -> String {
    let names = archive.entries().iter().map(|e| e.path.as_str());
    names.collect::<Vec<_>>().join(" ")
}

#[test]
fn every_method_is_unpacked() {
    let expected = unpack("arj/method0.arj");
    assert_eq!(expected[0].0, "text.txt");
    let text = String::from_utf8(expected[0].1.clone()).unwrap();
    assert_eq!((text.len(), text.lines().count()), (10_221, 260));
    assert!(text.starts_with("1 little houses stand on "));
    for method in 1..=4 {
        assert_eq!(unpack(&format!("arj/method{method}.arj")), expected);
        let archive = open_with(&format!("arj/method{method}.arj"), &OpenOptions::default());
        let method = format!("Method {method}");
        assert_eq!(archive.unwrap().entries()[0].method, Some(method));
    }
}

#[test]
fn metadata_is_complete() {
    let archive = open_with("arj/unix.arj", &OpenOptions::default()).unwrap();
    let expected = [
        folder("folder/deep"),
        file("folder/noise.bin"),
        file("folder/한글.txt"),
        folder("folder"),
        file("text.txt"),
        file("empty"),
    ];
    assert_eq!(kinds(&archive), expected);
    let text = &archive.entries()[4];
    assert_eq!(text.meta.modified, time::from_unix(981_173_106));
    assert_eq!(text.meta.unix_mode, Some(0o640));
    assert_eq!(text.meta.dos_attributes, None);
    assert_eq!(text.meta.user.as_deref(), Some("root"));
    assert_eq!(text.meta.group.as_deref(), Some("root"));
    assert_eq!((text.size, text.packed_size), (Some(10_221), Some(1536)));
    assert_eq!(text.crc32, Some(0xc3d9_2ad1));
    assert!(archive.entries()[0].meta.accessed > text.meta.modified);

    // The same files with the headers ARJ makes for DOS. Their times are those of the
    // user's own time zone.
    let archive = open_with("arj/dos.arj", &OpenOptions::default()).unwrap();
    assert_eq!(kinds(&archive), expected);
    let text = &archive.entries()[4];
    let (date, time) = (21 << 9 | 2 << 5 | 3, 4 << 11 | 5 << 5 | 3);
    assert_eq!(text.meta.modified, time::from_dos(date, time));
    assert_eq!(text.meta.unix_mode, None);
    assert_eq!(text.meta.dos_attributes, Some(0x20));

    let archive = open_with("arj/comments.arj", &OpenOptions::default()).unwrap();
    let info = archive.info();
    let comment = info.comment.as_deref();
    assert_eq!(comment, Some("Archive comment\r\n둘째 줄"));
    let comment = archive.entries()[0].meta.comment.as_deref();
    assert_eq!(comment, Some("File comment"));
}

#[test]
fn links_are_understood() {
    let mut archive = open_with("arj/links.arj", &OpenOptions::default()).unwrap();
    let target = "sub/first.txt".to_owned();
    let hard = ("second.txt".to_owned(), EntryKind::Hardlink { target });
    assert_eq!(
        kinds(&archive),
        [
            file("sub/first.txt"),
            symlink("sub/link", "first.txt"),
            folder("sub"),
            hard,
            symlink("long", &"x".repeat(40)),
            ("pipe".to_owned(), EntryKind::Special),
        ]
    );
    let target = tempfile::tempdir().unwrap();
    let options = ExtractOptions::new(target.path());
    let report = archive.extract(&options, &Ctx::default()).unwrap();
    for name in ["sub/first.txt", "second.txt"] {
        assert_eq!(fs::read(report.dest.join(name)).unwrap(), b"hello\n");
    }
}

#[test]
fn only_the_current_state_is_listed() {
    let ctx = Ctx::default();
    let path = fixture_path("arj/chapters.arj");
    let mut archive = engine().open(path, &OpenOptions::default(), &ctx).unwrap();
    assert_eq!(names(&archive), "folder/noise.bin");
    assert_eq!(read_all(&mut archive)[0].1.as_ref().unwrap(), b"third\n");
    let warnings = ctx.warnings();
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].code, "skipped_old_versions");
}

#[test]
fn encrypted_files_need_the_right_password() {
    let noise = unpack("arj/unix.arj").remove(1).1;
    for (name, password) in [
        ("garbled", "secret"),
        ("garbled-korean", "암호"),
        ("gost", "secret"),
        (
            "gost-long",
            "a much longer password than thirty-two characters",
        ),
        ("gost40", "secret"),
    ] {
        let name = format!("arj/{name}.arj");
        let mut archive = open_with(&name, &with_password(password)).unwrap();
        assert!(archive.info().encrypted, "{name}");
        let files = read_all(&mut archive);
        assert!(files.iter().all(|(_, data)| data.is_ok()), "{name}");
        let found = files.iter().find(|(e, _)| e.path == "folder/noise.bin");
        assert!(*found.unwrap().1.as_ref().unwrap() == noise, "{name}");
        for (options, code) in [
            (OpenOptions::default(), ErrorCode::PasswordRequired),
            (with_password("Secret"), ErrorCode::WrongPassword),
        ] {
            for (entry, data) in read_all(&mut open_with(&name, &options).unwrap()) {
                match entry.size {
                    Some(0) => assert_eq!(data.unwrap(), b""),
                    _ => assert_eq!(data.unwrap_err().code(), code, "{name}"),
                }
            }
        }
    }
}

/// Copy the volumes under other names into a new folder.
#[test]
fn files_can_have_different_passwords() {
    let name = "arj/two-passwords.arj";
    let sizes = |options: &OpenOptions| {
        let files = read_all(&mut open_with(name, options).unwrap());
        let codes = files.into_iter().map(|(entry, data)| {
            (
                entry.path,
                data.map(|data| data.len()).map_err(|e| e.code()),
            )
        });
        codes.collect::<Vec<_>>()
    };
    let expected = |found: [Result<usize, ErrorCode>; 4]| {
        let names = ["one", "ab", "zeros", "exe.sh"].map(str::to_owned);
        names.into_iter().zip(found).collect::<Vec<_>>()
    };
    let both = Passwords::new(["first", "second"].map(Password::new));
    let options = OpenOptions {
        passwords: Arc::new(both),
        ..OpenOptions::default()
    };
    assert_eq!(
        sizes(&options),
        expected([Ok(1), Ok(600_000), Ok(700_000), Ok(18)])
    );
    // The others are not damaged.
    let wrong = Err(ErrorCode::WrongPassword);
    assert_eq!(
        sizes(&with_password("first")),
        expected([Ok(1), Ok(600_000), wrong, wrong])
    );
}

fn copy_volumes(names: &[&str]) -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    for (volume, name) in ["arj", "a01"].iter().zip(names) {
        let volume = fixture_path(&format!("arj/volumes.{volume}"));
        fs::copy(volume, folder.path().join(name)).unwrap();
    }
    folder
}

#[test]
fn volumes_can_be_opened_through_each_of_them() {
    let expected = unpack("arj/method0.arj").remove(0);
    let check = |path: &Path| {
        let options = OpenOptions::default();
        let mut archive = engine().open(path, &options, &Ctx::default()).unwrap();
        assert_eq!(archive.info().volumes.len(), 2, "{path:?}");
        assert_eq!(names(&archive), "text.txt folder/noise.bin empty");
        assert_eq!(archive.entries()[0].crc32, Some(0xc3d9_2ad1));
        assert_eq!(archive.entries()[0].size, Some(10_221));
        let files = read_all(&mut archive);
        assert!(files[0].1.as_ref().unwrap() == &expected.1, "{path:?}");
        assert!(files.iter().all(|(_, data)| data.is_ok()), "{path:?}");
    };
    for names in [["x.arj", "x.a01"], ["X.ARJ", "X.A01"], ["x.001", "x.002"]] {
        let folder = copy_volumes(&names);
        for name in names {
            check(&folder.path().join(name));
        }
    }
    // Several volumes in one file, with something behind each of them.
    let volumes = ["arj", "a01"].map(|ext| fixture(&format!("arj/volumes.{ext}")));
    let joined = volumes.map(|volume| [volume, b"padding".to_vec()].concat());
    let mut archive = open(joined.concat(), "joined.arj", false).unwrap();
    assert!(read_all(&mut archive)[0].1.as_ref().unwrap() == &expected.1);
}

#[test]
fn missing_volumes_are_reported() {
    let open = |folder: &Path, name: &str, lenient| {
        let options = OpenOptions {
            lenient,
            ..OpenOptions::default()
        };
        engine().open(folder.join(name), &options, &Ctx::default())
    };
    let first = copy_volumes(&["x.arj"]);
    let error = open(first.path(), "x.arj", false).unwrap_err();
    assert_eq!(error.code(), ErrorCode::MissingVolume);
    let mut archive = open(first.path(), "x.arj", true).unwrap();
    assert!(archive.info().damaged);
    assert_eq!(names(&archive), "text.txt");
    let error = read_all(&mut archive).remove(0).1.unwrap_err();
    assert_eq!(error.code(), ErrorCode::MissingVolume);

    let second = copy_volumes(&["unused", "x.a01"]);
    let error = open(second.path(), "x.a01", false).unwrap_err();
    assert_eq!(error.code(), ErrorCode::MissingVolume);
    let mut archive = open(second.path(), "x.a01", true).unwrap();
    assert_eq!(names(&archive), "text.txt folder/noise.bin empty");
    let files = read_all(&mut archive);
    let error = files[0].1.as_ref().unwrap_err();
    assert_eq!(error.code(), ErrorCode::MissingVolume);
    assert!(files[1].1.is_ok());
}

#[test]
fn damaged_archives_are_recovered_as_far_as_possible() {
    let data = fixture("arj/unix.arj");
    let names = |data: Vec<u8>, lenient| -> std::result::Result<(String, bool), ErrorCode> {
        let archive = open(data, "a.arj", lenient).map_err(|e| e.code())?;
        Ok((names(&archive), archive.info().damaged))
    };
    let code = |data: Vec<u8>| names(data, false).unwrap_err();
    let all = "folder/deep folder/noise.bin folder/한글.txt folder text.txt empty";
    assert_eq!(names(data.clone(), true), Ok((all.into(), false)));

    let middle = data.windows(9).position(|w| w == b"noise.bin").unwrap();
    let mut broken = data.clone();
    broken[middle] ^= 1;
    let rest = all.replace("folder/noise.bin ", "");
    assert_eq!(code(broken.clone()), ErrorCode::ChecksumMismatch);
    assert_eq!(names(broken, true), Ok((rest.clone(), true)));
    // Some bytes of the packed data are missing.
    let mut shorter = data.clone();
    shorter.drain(middle + 100..middle + 110);
    assert_eq!(code(shorter.clone()), ErrorCode::Corrupt);
    assert_eq!(names(shorter, true), Ok((all.into(), true)));
    let mut headless = data.clone();
    headless[20] ^= 1;
    assert_eq!(code(headless.clone()), ErrorCode::UnsupportedFormat);
    assert_eq!(names(headless, true), Ok((all.into(), true)));
    assert!(names(b"\x60\xea is not enough".to_vec(), true).is_err());

    // The end is missing: its mark, or more.
    let end = data.len() - 4;
    assert_eq!(code(data[..end].to_vec()), ErrorCode::Truncated);
    assert_eq!(names(data[..end].to_vec(), true), Ok((all.into(), true)));
    let in_data = data.windows(8).rposition(|w| w == b"text.txt").unwrap() + 200;
    assert_eq!(code(data[..in_data].to_vec()), ErrorCode::Truncated);
    let mut archive = open(data[..in_data].to_vec(), "a.arj", true).unwrap();
    let files = read_all(&mut archive);
    assert_eq!(files.len(), 5);
    assert!(files[..4].iter().all(|(_, data)| data.is_ok()));
    let error = files[4].1.as_ref().unwrap_err();
    assert_eq!(error.code(), ErrorCode::Truncated);
}

#[test]
fn archives_are_found_behind_other_data() {
    let archive = fixture("arj/unix.arj");
    for (program, name) in [
        (
            &b"MZ\x90\0 a program, \x60\xea\x20\0 not a header"[..],
            "a.exe",
        ),
        (b"\x60\xea\0\0 something else", "a.arj"),
    ] {
        let archive = open([program, &archive].concat(), name, false).unwrap();
        assert_eq!(archive.info().sfx_offset, program.len() as u64, "{name}");
        assert_eq!(archive.entries().len(), 6);
    }
    // ARJ can add data for repairs.
    assert_eq!(unpack("arj/protected.arj").len(), 1);
}

#[test]
fn other_files_are_not_claimed() {
    let error = |data: &[u8], name: &str| open(data.to_vec(), name, false).unwrap_err().code();
    assert_eq!(error(b"\x60\xea\x20\0 text", "a"), ErrorCode::UnknownFormat);
    assert_eq!(error(b"plain text", "a.arj"), ErrorCode::UnsupportedFormat);
    assert_eq!(error(b"\x60\xea", "a.arj"), ErrorCode::UnsupportedFormat);
}

#[test]
fn the_number_of_entries_is_limited() {
    let limits = Limits {
        max_entries: Some(5),
        ..Limits::default()
    };
    let ctx = Ctx::builder().limits(limits).build();
    let input = Input::from_source(Arc::new(fixture("arj/unix.arj")), "a.arj");
    let result = engine().open_input(input, &OpenOptions::default(), &ctx);
    assert_eq!(result.unwrap_err().code(), ErrorCode::LimitExceeded);
}

#[test]
fn hostile_input_is_harmless() {
    let engine = engine();
    for name in fixture_names("arj") {
        testing::mutate(&engine, &fixture(&name), &name, 200);
    }
}
