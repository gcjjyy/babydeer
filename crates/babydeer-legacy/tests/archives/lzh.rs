//! LZH archives made by other programs, and damaged ones.

use std::sync::Arc;

use babydeer_core::{
    ctx::{Ctx, Limits},
    error::ErrorCode,
    format::{Input, OpenOptions},
    testing, time,
};

use super::{engine, file, fixture, fixture_names, folder, kinds, open, read_all, symlink};

fn unpack(name: &str) -> Vec<(String, Vec<u8>)> {
    super::unpack(&format!("lzh/{name}"))
}

#[test]
fn every_method_is_unpacked() {
    // All archives have checksums, so an error would show up as such.
    let gpl = |name: &str| {
        let text = unpack(name).remove(0).1;
        let title = b"GNU GENERAL PUBLIC LICENSE\n";
        assert!(text.trim_ascii_start().starts_with(title), "{name}");
        text
    };
    let expected = gpl("lha-unix114i-lh7.lzh");
    assert_eq!(expected.len(), 18092);
    for name in [
        "generated-lzs.lzs",
        "lharc113-lh1.lzh",
        "unlha32-lhx.lzh",
        "lhark04d-lh7.lzh",
    ] {
        assert!(gpl(name) == expected, "{name}");
    }
    // CP/M pads files to full sectors.
    let padded = gpl("pmarc2-pm2.pma");
    assert_eq!(padded.len(), 18176);
    assert!(padded.starts_with(&expected));

    let license = unpack("unlha32-lh2.lzh");
    assert_eq!(license[0].1.len(), 2853);
    assert_eq!(license, unpack("unlha32-lh3.lzh"));

    let files = unpack("pmarc124-pm1.pma");
    assert_eq!(files[0].0, "MTCD.DOC");
    assert_eq!((files[0].1.len(), files[1].1.len()), (1403, 256));

    // This file consists of copies of what is in the window from the start.
    let initial = unpack("larc333-initial.lzs").remove(0).1;
    assert_eq!(initial.len(), 4234);
    for value in 0..=255 {
        assert!(initial.windows(13).any(|w| w.iter().all(|&b| b == value)));
    }

    let ice = unpack("apache-license.ice").remove(0);
    assert_eq!(ice.0, "apache-license");
    assert_eq!(ice.1.len(), 11357);
    assert!(ice.1.trim_ascii_start().starts_with(b"Apache License"));
}

#[test]
fn all_header_levels_are_understood() {
    let describe = |name: &str| {
        let archive = open(fixture(&format!("lzh/{name}")), name, false).unwrap();
        kinds(&archive)
    };
    assert_eq!(
        describe("larc333-subdir.lzs"),
        [file("SUBDIR/SUBDIR2/HELLO.TXT")]
    );
    assert_eq!(
        describe("lha-unix114i-symlink-level0.lzh"),
        [symlink("symlink", "target")]
    );
    assert_eq!(
        describe("lha-unix114i-symlink-level1.lzh"),
        [symlink("symlink", "path/to/target")]
    );
    assert_eq!(
        describe("lha-unix114i-symlink-level2.lzh"),
        [symlink("subdir/symlink", "/absolute/path")]
    );
    assert_eq!(
        describe("lharc-atari313a-level2.lzh"),
        [file("SUBDIR/SUBDIR2/HELLO.TXT")]
    );
    for (name, last) in [
        ("lha-os2-208-level3.lzh", "subdir/subdir2/HELLO.TXT"),
        ("lha-osk201-level2.lzh", "subdir/subdir2/hello.txt"),
    ] {
        let expected = [folder("subdir"), folder("subdir/subdir2"), file(last)];
        assert_eq!(describe(name), expected, "{name}");
    }
    assert_eq!(
        describe("lha-amiga122-dirs.lzh"),
        [
            file("MainDir/00_File.txt"),
            file("MainDir/01_Dir/File01.txt"),
            folder("MainDir/02_EmptyDir"),
            file("MainDir/03_Dir/File01.txt"),
            file("MainDir/04_File.txt"),
        ]
    );
}

#[test]
fn metadata_is_complete() {
    let entries = |name: &str| {
        let archive = open(fixture(&format!("lzh/{name}")), name, false).unwrap();
        archive.entries().to_vec()
    };
    let unix = &entries("lha-unix114i-lh7.lzh")[0];
    assert_eq!(unix.meta.unix_mode, Some(0o444));
    assert_eq!((unix.meta.uid, unix.meta.gid), (Some(1000), Some(1000)));
    assert_eq!(unix.meta.modified, time::from_unix(1_262_304_000));
    assert_eq!((unix.size, unix.packed_size), (Some(18092), Some(6832)));
    assert_eq!(unix.method.as_deref(), Some("LH7"));

    // The time of DOS programs is that of the user's own time zone.
    let dos = &entries("lharc113-lh1.lzh")[0];
    assert_eq!(dos.meta.modified, time::from_dos(30 << 9 | 1 << 5 | 1, 0));
    assert_eq!(dos.meta.dos_attributes, Some(0x20));
    assert_eq!(dos.meta.unix_mode, None);

    let windows = &entries("unlha32-lh2.lzh")[0].meta;
    let modified = windows.modified.map(|t| time::to_unix_nanos(t).0);
    assert_eq!(modified, Some(1_636_560_539));
    assert!(windows.created < windows.modified);

    let os9 = &entries("lha-osk201-level2.lzh")[2];
    assert_eq!(os9.meta.unix_mode, Some(0o711));
    let morphos = &entries("lha-morphos2717-comment.lzh")[0];
    assert_eq!(
        morphos.meta.comment.as_deref(),
        Some("This is a comment on the file.")
    );
    let cpm = &entries("pmarc2-comment.pma")[0];
    assert_eq!(
        cpm.meta.comment.as_deref(),
        Some("This is a comment attached to the file hello.txt.")
    );
}

#[test]
fn macintosh_files_are_unwrapped() {
    let name = "maclha224-macbinary.lzh";
    let mut archive = open(fixture(&format!("lzh/{name}")), name, false).unwrap();
    assert_eq!(archive.entries()[0].size, Some(11));
    let (entry, data) = read_all(&mut archive).remove(0);
    assert_eq!(entry.path, "/Untitled/subdir/subdir2/hello.txt");
    assert_eq!(data.unwrap(), b"hello world");
}

#[test]
fn archives_are_found_inside_of_programs() {
    let archive = fixture("lzh/multiple.lzh");
    let level2 = fixture("lzh/lhmelt-level2.lzh");
    let dos = b"MZ\x90\0 This program contains the text -lh5- and more.";
    let mut amiga = b"\0\0\x03\xf3 A program with instructions: ".to_vec();
    amiga.extend(fixture("lzh/lha-morphos2717-comment.lzh"));
    amiga.extend(b" and the archive: ");
    let com = b"\xeb\x1c some machine code -lh0- \0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
    for (program, name) in [
        (&dos[..], "setup.exe"),
        (&amiga, "setup"),
        (com, "setup.com"),
    ] {
        for (content, entries) in [(&archive, 5), (&level2, 2)] {
            let data = [program, content].concat();
            let archive = open(data, name, false).unwrap();
            assert_eq!(archive.info().sfx_offset, program.len() as u64, "{name}");
            assert_eq!(archive.entries().len(), entries);
        }
    }
    assert!(open(com.to_vec(), "setup.com", false).is_err());
}

#[test]
fn other_files_are_not_claimed() {
    let error = |data: &[u8], name: &str| open(data.to_vec(), name, false).unwrap_err().code();
    let unknown = ErrorCode::UnknownFormat;
    assert_eq!(error(b"", "empty"), ErrorCode::EmptyFile);
    assert_eq!(error(b"plain text -lh5- and more", "a.txt"), unknown);
    assert_eq!(error(&[0; 100], "zeros.bin"), unknown);
    // The name alone makes it a damaged archive.
    assert_eq!(error(b"plain text", "a.lzh"), ErrorCode::Corrupt);
    assert_eq!(error(b"plain text", "a.ice"), ErrorCode::Corrupt);
    // A zero ends an archive, but these are not archives without files.
    assert_eq!(error(b"", "a.lzh"), ErrorCode::EmptyFile);
    assert_eq!(error(&[0; 100_000], "a.lzh"), ErrorCode::Corrupt);
    assert_eq!(error(b"\0 something else", "a.lzh"), ErrorCode::Corrupt);
    for empty in [&[0][..], &[0; 128]] {
        let archive = open(empty.to_vec(), "a.lzh", false).unwrap();
        assert_eq!(archive.entries().len(), 0);
    }
}

#[test]
fn padding_and_a_missing_end_mark_are_no_damage() {
    let mut data = fixture("lzh/multiple.lzh");
    assert_eq!(data.pop(), Some(0));
    for padding in [&[][..], &[0x1a; 90], &[0; 1000], b"\0 something else"] {
        let data = [&data[..], padding].concat();
        let archive = open(data, "a.lzh", false).unwrap();
        assert_eq!(archive.entries().len(), 5);
        assert!(!archive.info().damaged);
    }
}

#[test]
fn damaged_archives_are_recovered_as_far_as_possible() {
    let data = fixture("lzh/multiple.lzh");
    let names = |data: Vec<u8>, lenient| -> std::result::Result<(String, bool), ErrorCode> {
        let archive = open(data, "a.lzh", lenient).map_err(|e| e.code())?;
        let names = archive.entries().iter().map(|e| e.path.clone());
        let names = names.collect::<Vec<_>>().join(" ");
        Ok((names, archive.info().damaged))
    };
    let code = |data: Vec<u8>| names(data, false).unwrap_err();
    let complete = "file1.txt file2-1.txt file2-2.txt file3.txt file4.txt";
    assert_eq!(names(data.clone(), true), Ok((complete.into(), false)));

    // The third header has a wrong checksum.
    let third = data.windows(9).position(|w| w == b"file2-2.t").unwrap();
    let mut broken = data.clone();
    broken[third] ^= 1;
    assert_eq!(code(broken.clone()), ErrorCode::ChecksumMismatch);
    let rest = "file1.txt file2-1.txt file3.txt file4.txt";
    assert_eq!(names(broken, true), Ok((rest.into(), true)));

    // A part is missing, another one was overwritten.
    let mut shorter = data.clone();
    shorter.drain(third - 30..third + 5);
    assert_eq!(names(shorter, true), Ok((rest.into(), true)));
    let mut erased = data.clone();
    erased[third - 30..third + 40].fill(0);
    assert_eq!(names(erased, true).unwrap().0, rest);

    // The end is missing, in the data and in the header.
    let last = data.len() - 5;
    assert_eq!(code(data[..last].to_vec()), ErrorCode::Truncated);
    let (found, damaged) = names(data[..last].to_vec(), true).unwrap();
    assert_eq!((found.as_str(), damaged), (complete, true));
    let mut archive = open(data[..last].to_vec(), "a.lzh", true).unwrap();
    let results = read_all(&mut archive);
    assert!(results[..4].iter().all(|(_, data)| data.is_ok()));
    assert_eq!(
        results[4].1.as_ref().unwrap_err().code(),
        ErrorCode::Truncated
    );
    let in_header = data.len() - 40;
    assert_eq!(code(data[..in_header].to_vec()), ErrorCode::Truncated);
    let (found, damaged) = names(data[..in_header].to_vec(), true).unwrap();
    assert!(damaged && complete.starts_with(&found) && found.ends_with("file3.txt"));
}

#[test]
fn damaged_data_is_reported_by_its_entry() {
    let mut data = fixture("lzh/lha-unix114i-lh7.lzh");
    let middle = data.len() / 2;
    data[middle] ^= 0x10;
    let mut archive = open(data, "a.lzh", false).unwrap();
    let error = read_all(&mut archive).remove(0).1.unwrap_err();
    assert!(
        matches!(
            error.code(),
            ErrorCode::ChecksumMismatch | ErrorCode::Corrupt
        ),
        "{error}"
    );

    // An unknown method concerns only the entry that uses it.
    let mut data = fixture("lzh/multiple.lzh");
    data[5] = b'9';
    data[1] = data[1].wrapping_add(9);
    let mut archive = open(data, "a.lzh", false).unwrap();
    let results = read_all(&mut archive);
    assert_eq!(
        results[0].1.as_ref().unwrap_err().code(),
        ErrorCode::UnsupportedMethod
    );
    assert!(results[1..].iter().all(|(_, data)| data.is_ok()));
}

#[test]
fn the_number_of_entries_is_limited() {
    let ctx = Ctx::builder()
        .limits(Limits {
            max_entries: Some(4),
            ..Default::default()
        })
        .build();
    let input = Input::from_source(Arc::new(fixture("lzh/multiple.lzh")), "a.lzh");
    let result = engine().open_input(input, &OpenOptions::default(), &ctx);
    assert_eq!(result.unwrap_err().code(), ErrorCode::LimitExceeded);
}

#[test]
fn hostile_input_is_harmless() {
    let engine = engine();
    for name in fixture_names("lzh") {
        testing::mutate(&engine, &fixture(&name), &name, 150);
    }
}
