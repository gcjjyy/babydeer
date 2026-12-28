//! ACE archives made by WinACE and by a script, and damaged ones.

use std::{
    fs,
    io::{self, Read},
    path::Path,
    sync::Arc,
};

use babydeer_core::{
    ctx::{Ctx, Limits},
    engine::Archive,
    entry::{Entry, EntryKind},
    error::{ErrorCode, Result},
    extract::ExtractOptions,
    format::{Input, OpenOptions},
    reader::{Flow, Selection},
    testing, time,
};

use super::{
    engine, file, fixture, fixture_names, fixture_path, folder, kinds, open, read_all, unpack,
    with_password,
};

fn open_with(name: &str, options: &OpenOptions) -> Result<Archive> {
    engine().open(fixture_path(name), options, &Ctx::default())
}

fn names(archive: &Archive) -> String {
    let names = archive.entries().iter().map(|e| e.path.as_str());
    names.collect::<Vec<_>>().join(" ")
}

fn header(kind: u8, flags: u16, content: &[u8]) -> Vec<u8> {
    let content = [&[kind][..], &flags.to_le_bytes(), content].concat();
    let checksum = !crc32fast::hash(&content) as u16;
    let len = content.len() as u16;
    [&checksum.to_le_bytes()[..], &len.to_le_bytes(), &content].concat()
}

/// Of the main header of such archives.
const MAIN_LEN: usize = 31;

/// An archive with stored files.
fn stored_files(files: &[(&[u8], &[u8])]) -> Vec<u8> {
    let mut data = header(0, 0, &[b"**ACE**\x14\x14\x02\0", &[0; 13][..]].concat());
    for (name, content) in files {
        let size = (content.len() as u32).to_le_bytes();
        let mut fields = [size, size, [0; 4], [0x20, 0, 0, 0]].concat();
        fields.extend((!crc32fast::hash(content)).to_le_bytes());
        fields.extend([0; 6]);
        fields.extend((name.len() as u16).to_le_bytes());
        fields.extend(*name);
        data.extend(header(1, 1, &fields));
        data.extend(*content);
    }
    data
}

#[test]
fn files_of_winace_are_unpacked() {
    let license = unpack("ace/winace-lz77.ace").remove(0);
    assert_eq!(license.0, "LICENSE");
    assert_eq!(license.1.len(), 11_357);
    assert!(
        license
            .1
            .starts_with(b"                                 Apache License")
    );
    assert_eq!(unpack("ace/winace-blocked.ace"), [license]);

    let archive = open_with("ace/winace-blocked.ace", &OpenOptions::default()).unwrap();
    let info = archive.info();
    assert_eq!(info.variant.as_deref(), Some("2.0"));
    assert!(info.solid && !info.encrypted);
    let entry = &archive.entries()[0];
    assert_eq!(entry.method.as_deref(), Some("ACE 2.0"));
    assert_eq!((entry.size, entry.packed_size), (Some(11_357), Some(3952)));
    assert_eq!(entry.crc32, Some(0x7b5d_04bc));
    assert_eq!(entry.meta.dos_attributes, Some(0x20));
    let (date, time) = (44 << 9 | 5 << 5 | 16, 23 << 11 | 8 << 5 | 13);
    assert_eq!(entry.meta.modified, time::from_dos(date, time));
}

#[test]
fn every_mode_is_unpacked() {
    let name = "ace/modes.ace";
    let archive = open_with(name, &OpenOptions::default()).unwrap();
    let expected = [
        file("modes/all.bin"),
        file("modes/stored.txt"),
        folder("modes"),
        file("modes/copies.bin"),
    ];
    assert_eq!(kinds(&archive), expected);
    // The checksums are of what acefile has unpacked.
    let files = unpack(name);
    assert_eq!(files[0].1.len(), 11_397);
    assert_eq!(files[3].1.len(), 951);
}

#[test]
fn files_of_a_solid_archive_need_those_before() {
    let files = unpack("ace/modes.ace");
    let mut archive = open_with("ace/modes.ace", &OpenOptions::default()).unwrap();
    for wanted in [vec![3], vec![1, 3], vec![0], vec![2, 1]] {
        let mut found = Vec::new();
        let mut sink = |entry: &Entry, data: &mut dyn Read| {
            let mut content = Vec::new();
            // The rest is read by the archive itself if it is needed.
            if entry.index != 1 {
                data.read_to_end(&mut content)?;
                assert!(content == files[entry.index].1);
            }
            found.push(entry.index);
            Ok(Flow::Continue)
        };
        let selection = Selection::Indices(wanted.iter().copied().collect());
        archive
            .read_entries(&selection, &Ctx::default(), &mut sink)
            .unwrap();
        found.reverse();
        let mut wanted = wanted;
        wanted.sort_by(|a, b| b.cmp(a));
        assert_eq!(found, wanted);
    }
}

#[test]
fn names_have_an_old_code_page() {
    let mut archive = open_with("ace/winace-cp437.ace", &OpenOptions::default()).unwrap();
    let entry = &archive.entries()[0];
    assert_eq!(entry.path, "café.txt");
    assert_eq!(entry.raw_path.as_deref(), Some(&b"caf\x82.txt"[..]));
    assert_eq!(read_all(&mut archive)[0].1.as_ref().unwrap().len(), 29);
}

#[test]
fn comments_are_unpacked() {
    let archive = open_with("ace/comments.ace", &OpenOptions::default()).unwrap();
    let comment = "All these files, all of these files: \
                   여기에 있는 파일은 모두 여기에 있는 파일이다.\r\nThe end.";
    assert_eq!(archive.info().comment.as_deref(), Some(comment));
    let [first, second] = archive.entries() else {
        panic!("{}", names(&archive));
    };
    assert_eq!(first.path, "설명.txt");
    let comment = "파일 설명, 그리고 또 하나의 파일 설명";
    assert_eq!(first.meta.comment.as_deref(), Some(comment));
    assert_eq!(second.meta.comment, None);
    assert_eq!(unpack("ace/comments.ace")[1].1, b"second");

    let archive = open_with("ace/winace-comment.ace", &OpenOptions::default()).unwrap();
    assert_eq!(archive.info().comment.as_deref(), Some("default"));
    assert_eq!(archive.entries().len(), 3);
}

/// Bits as they are stored in ACE archives.
fn pack_bits(bits: &str) -> Vec<u8> {
    let bits: Vec<u8> = bits.bytes().filter(|b| *b != b' ').collect();
    let words = bits.chunks(32).map(|word| {
        let word = word.iter().rev().zip(32 - word.len()..);
        word.fold(0, |sum, (bit, place)| sum | u32::from(bit - b'0') << place)
    });
    words.flat_map(u32::to_le_bytes).collect()
}

#[test]
fn comments_do_not_fill_the_memory() {
    // The code has two symbols: a blank, and a copy of 29 bytes. Its lengths, 0 and 1, are
    // coded with 11 and 10, where 1 changes from one to the other, and zeros with 0 and
    // 4 bits.
    let zeros = "01111".repeat(13);
    let comment = [
        "111111111111111 100011011 0000 0010 010 010 001",
        "01111 01001 10 10",
        &zeros,
        "11 11 10",
        "000",
        &"1".repeat(1130),
    ];
    let comment = pack_bits(&comment.concat());
    assert!(comment.len() < 200);
    let mut data = stored_files(&[]);
    for _ in 0..1000 {
        let mut fields = [0; 4 + 4 + 4 + 4 + 4 + 6].to_vec();
        fields.extend([1, 0, b'a']);
        fields.extend((comment.len() as u16).to_le_bytes());
        fields.extend(&comment);
        data.extend(header(1, 3, &fields));
    }
    let archive = open(data, "a.ace", false).unwrap();
    assert_eq!(archive.entries().len(), 1000);
    let comments = archive.entries().iter().map(|e| e.meta.comment.as_ref());
    let comments = comments.map(|comment| comment.map_or(0, |text| text.len()));
    assert_eq!(comments.clone().next(), Some(32767));
    assert_eq!(comments.sum::<usize>(), 512 * 32767);
}

#[test]
fn encrypted_files_need_the_right_password() {
    let license = &unpack("ace/winace-lz77.ace")[0].1;
    let read = |name: &str, options: &OpenOptions| {
        let mut archive = open_with(name, options).unwrap();
        assert!(archive.info().encrypted);
        let files = read_all(&mut archive).into_iter();
        files
            .map(|(entry, data)| (entry.path, data.map_err(|e| e.code())))
            .collect::<Vec<_>>()
    };
    let files = read("ace/encrypted.ace", &with_password("secret"));
    assert_eq!(files[0], ("first.txt".into(), Ok(b"public\n".to_vec())));
    assert!(files[1].1.as_ref().unwrap() == license);
    assert_eq!(files[2].1.as_deref(), Ok(&b"A secret note."[..]));
    for (options, code) in [
        (OpenOptions::default(), ErrorCode::PasswordRequired),
        (with_password("Secret"), ErrorCode::WrongPassword),
    ] {
        let files = read("ace/encrypted.ace", &options);
        assert!(files[0].1.is_ok());
        assert_eq!(files[1].1, Err(code));
        assert_eq!(files[2].1, Err(code));
    }
    // Neither the names nor passwords are in Unicode.
    let files = read("ace/encrypted-korean.ace", &with_password("암호"));
    assert_eq!(files, [("비밀.txt".into(), Ok(b"A secret note.".to_vec()))]);
}

const VOLUMES: [&str; 3] = ["ace", "c00", "c01"];

/// Copy volumes into a new folder.
fn copy_volumes(names: &[(&str, &str)]) -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    for (volume, name) in names {
        let volume = fixture_path(&format!("ace/volumes.{volume}"));
        fs::copy(volume, folder.path().join(name)).unwrap();
    }
    folder
}

fn open_volume(folder: &Path, name: &str, lenient: bool) -> Result<Archive> {
    let options = OpenOptions {
        lenient,
        ..with_password("secret")
    };
    engine().open(folder.join(name), &options, &Ctx::default())
}

#[test]
fn volumes_can_be_opened_through_each_of_them() {
    let license = &unpack("ace/winace-lz77.ace")[0].1;
    for names in [["x.ace", "x.c00", "x.c01"], ["X.ACE", "X.C00", "X.C01"]] {
        let volumes: Vec<_> = VOLUMES.into_iter().zip(names).collect();
        let folder = copy_volumes(&volumes);
        // Something else with a suitable name.
        fs::write(folder.path().join("x.c02"), "text").unwrap();
        fs::write(folder.path().join("X.C02"), "text").unwrap();
        for name in names {
            let mut archive = open_volume(folder.path(), name, false).unwrap();
            assert_eq!(archive.info().volumes.len(), 3, "{name}");
            let files = read_all(&mut archive);
            assert_eq!(files.len(), 3);
            assert!(files[1].1.as_ref().unwrap() == license, "{name}");
            assert_eq!(files[2].1.as_ref().unwrap(), b"The last file.\r\n");
            assert_eq!(files[1].0.crc32, Some(0x7b5d_04bc));
        }
    }
}

#[test]
fn missing_volumes_are_reported() {
    let missing = ErrorCode::MissingVolume;
    let folder = copy_volumes(&[("ace", "x.ace"), ("c00", "x.c00")]);
    let error = open_volume(folder.path(), "x.ace", false).unwrap_err();
    assert_eq!(error.code(), missing);
    assert!(error.path().unwrap().ends_with("x.c01"));
    let mut archive = open_volume(folder.path(), "x.ace", true).unwrap();
    assert!(archive.info().damaged);
    let files = read_all(&mut archive);
    assert_eq!(files.len(), 2);
    assert!(files[0].1.is_ok());
    assert_eq!(files[1].1.as_ref().unwrap_err().code(), missing);

    let folder = copy_volumes(&[("c00", "x.c00"), ("c01", "x.c01")]);
    let error = open_volume(folder.path(), "x.c00", false).unwrap_err();
    assert_eq!(error.code(), missing);
    let mut archive = open_volume(folder.path(), "x.c00", true).unwrap();
    assert_eq!(names(&archive), "LICENSE last.txt");
    let files = read_all(&mut archive);
    assert_eq!(files[0].1.as_ref().unwrap_err().code(), missing);
    // This one does not need the one before, although the archive is solid.
    assert_eq!(files[1].1.as_ref().unwrap(), b"The last file.\r\n");

    let folder = copy_volumes(&[("ace", "x.ace"), ("c01", "x.c00")]);
    let error = open_volume(folder.path(), "x.ace", false).unwrap_err();
    assert_eq!(error.code(), ErrorCode::Corrupt);
}

#[test]
fn damaged_archives_are_recovered_as_far_as_possible() {
    let data = stored_files(&[
        (b"a.txt", b"first"),
        (b"b\\c.txt", b"second"),
        (b"d.txt", b"third"),
    ]);
    let names = |data: Vec<u8>, lenient| -> std::result::Result<(String, bool), ErrorCode> {
        let archive = open(data, "a.ace", lenient).map_err(|e| e.code())?;
        Ok((names(&archive), archive.info().damaged))
    };
    let code = |data: Vec<u8>| names(data, false).unwrap_err();
    let all = "a.txt b/c.txt d.txt";
    assert_eq!(names(data.clone(), false), Ok((all.into(), false)));

    let second = data.windows(7).position(|w| w == b"b\\c.txt").unwrap();
    let mut broken = data.clone();
    broken[second] ^= 1;
    assert_eq!(code(broken.clone()), ErrorCode::ChecksumMismatch);
    assert_eq!(names(broken, true), Ok(("a.txt d.txt".into(), true)));
    let mut shorter = data.clone();
    shorter.drain(second - 3..second + 4);
    assert_eq!(names(shorter, true), Ok(("a.txt d.txt".into(), true)));
    let mut headless = data.clone();
    headless[25] ^= 1;
    assert_eq!(code(headless.clone()), ErrorCode::UnsupportedFormat);
    assert_eq!(names(headless, true), Ok((all.into(), true)));

    // The end is missing, in the data and in the header.
    let cut = |len: usize| data[..data.len() - len].to_vec();
    assert_eq!(code(cut(2)), ErrorCode::Truncated);
    let mut archive = open(cut(2), "a.ace", true).unwrap();
    let files = read_all(&mut archive);
    assert_eq!(files.len(), 3);
    assert_eq!(
        files[2].1.as_ref().unwrap_err().code(),
        ErrorCode::Truncated
    );
    assert_eq!(code(cut(12)), ErrorCode::Truncated);
    assert_eq!(names(cut(12), true), Ok(("a.txt b/c.txt".into(), true)));
}

#[test]
fn a_damaged_file_of_a_solid_archive_does_not_affect_all_others() {
    let mut data = fixture("ace/modes.ace");
    data[5000] ^= 1;
    let mut archive = open(data, "a.ace", false).unwrap();
    let files = read_all(&mut archive);
    let error = files[0].1.as_ref().unwrap_err();
    assert!(
        matches!(
            error.code(),
            ErrorCode::Corrupt | ErrorCode::ChecksumMismatch | ErrorCode::Truncated
        ),
        "{error}"
    );
    assert!(files[1].1.is_ok() && files[2].1.is_ok());

    // An unknown method concerns only one file, too.
    let mut data = stored_files(&[(b"a.txt", b"first"), (b"b.txt", &b"second"[..])]);
    let start = MAIN_LEN + 4;
    data[start + 23] = 9;
    let checksum = !crc32fast::hash(&data[start..start + 36]) as u16;
    data[MAIN_LEN..][..2].copy_from_slice(&checksum.to_le_bytes());
    let mut archive = open(data, "a.ace", false).unwrap();
    let files = read_all(&mut archive);
    let error = files[0].1.as_ref().unwrap_err();
    assert_eq!(error.code(), ErrorCode::UnsupportedMethod);
    assert_eq!(files[1].1.as_ref().unwrap(), b"second");
}

#[test]
fn absurd_sizes_are_harmless() {
    let mut data = stored_files(&[]);
    let packed = b"first";
    for _ in 0..3 {
        // Sizes of 64 bits, and the file needs the one before.
        let mut fields = [5, u64::MAX].map(u64::to_le_bytes).concat();
        fields.extend([[0; 4], [0x20, 0, 0, 0], [0; 4]].concat());
        fields.extend([0, 3, 0xc, 0, 0, 0, 1, 0, b'a']);
        data.extend(header(3, 0x8005, &fields));
        data.extend(packed);
    }
    let mut archive = open(data, "a.ace", false).unwrap();
    let files = read_all(&mut archive);
    assert_eq!(files.len(), 3);
    for (entry, content) in files {
        assert_eq!(entry.size, Some(u64::MAX));
        assert_eq!(content.unwrap_err().code(), ErrorCode::Truncated);
    }
}

#[test]
fn other_data_may_follow() {
    let archive = stored_files(&[(b"a.txt", b"first")]);
    for (rest, warnings) in [
        (&b"\0\0\0"[..], 0),
        (&[0; 3000], 0),
        (b"a signature or something else", 1),
    ] {
        let ctx = Ctx::default();
        let input = Input::from_source(Arc::new([&archive, rest].concat()), "a.ace");
        let result = engine().open_input(input, &OpenOptions::default(), &ctx);
        assert_eq!(result.unwrap().entries().len(), 1);
        assert_eq!(ctx.warnings().len(), warnings);
    }
}

#[test]
fn archives_are_found_inside_of_programs() {
    let archive = fixture("ace/winace-blocked.ace");
    for (program, name) in [
        (
            &b"MZ\x90\0 A program that looks for ***ACE*** and **ACE**. "[..],
            "a.exe",
        ),
        (b"Something else, but the name helps. ", "a.ace"),
    ] {
        let archive = open([program, &archive].concat(), name, false).unwrap();
        assert_eq!(archive.info().sfx_offset, program.len() as u64, "{name}");
        assert_eq!(archive.entries().len(), 1);
    }
}

#[test]
fn hostile_names_stay_inside_of_the_target() {
    let data = stored_files(&[
        (b"..\\..\\up.txt", b"1"),
        (b"C:\\Windows\\drive.txt", b"2"),
        (b"\\\\server\\share\\net.txt", b"3"),
        (b"C:\\C:C:..\\..\\startup\\evil.exe", b"4"),
        (b"good\\file.txt", b"5"),
    ]);
    let parent = tempfile::tempdir().unwrap();
    let target = parent.path().join("a/b/target");
    fs::create_dir_all(&target).unwrap();
    let mut archive = open(data, "a.ace", false).unwrap();
    let ctx = Ctx::default();
    // Some names may be refused, others changed.
    let report = archive
        .extract(&ExtractOptions::new(&target), &ctx)
        .unwrap();
    assert_eq!(fs::read(report.dest.join("good/file.txt")).unwrap(), b"5");
    let mut folders = vec![parent.path().to_path_buf()];
    while let Some(folder) = folders.pop() {
        for item in fs::read_dir(folder).unwrap() {
            let path = item.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                assert!(path.starts_with(&target), "{path:?}");
            }
        }
    }
}

#[test]
fn other_files_are_not_claimed() {
    let error = |data: &[u8], name: &str| open(data.to_vec(), name, false).unwrap_err().code();
    let not_ace = b"1234567**ACE** is a text";
    assert_eq!(error(not_ace, "a"), ErrorCode::UnknownFormat);
    assert_eq!(error(not_ace, "a.ace"), ErrorCode::UnsupportedFormat);
    assert_eq!(error(b"**ACE**", "a.ace"), ErrorCode::UnsupportedFormat);
    assert_eq!(error(b"", "a.ace"), ErrorCode::EmptyFile);
}

#[test]
fn folders_are_recognised() {
    let archive = open_with("ace/modes.ace", &OpenOptions::default()).unwrap();
    let folder = &archive.entries()[2];
    assert_eq!(folder.meta.kind, EntryKind::Directory);
    assert_eq!((folder.size, folder.crc32), (Some(0), None));
}

#[test]
fn limits_are_respected() {
    let read = |limits| {
        let ctx = Ctx::builder().limits(limits).build();
        let input = Input::from_source(Arc::new(fixture("ace/modes.ace")), "a.ace");
        let mut archive = engine().open_input(input, &OpenOptions::default(), &ctx)?;
        let mut sink = |_: &Entry, data: &mut dyn Read| {
            io::copy(data, &mut io::sink())?;
            Ok(Flow::Continue)
        };
        archive.read_entries(&Selection::All, &ctx, &mut sink)
    };
    let limits = Limits::default();
    for limits in [
        Limits {
            max_entries: Some(3),
            ..limits
        },
        Limits {
            max_decoder_memory: Some(1 << 20),
            ..limits
        },
    ] {
        assert_eq!(read(limits).unwrap_err().code(), ErrorCode::LimitExceeded);
    }
    read(limits).unwrap();
}

#[test]
fn hostile_input_is_harmless() {
    let engine = engine();
    for name in fixture_names("ace") {
        testing::mutate(&engine, &fixture(&name), &name, 300);
    }
}
