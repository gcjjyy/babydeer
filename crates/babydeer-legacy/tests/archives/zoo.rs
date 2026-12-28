use babydeer_codecs::crc16::crc16;
use babydeer_core::{Ctx, ErrorCode, format::Input};

use super::{engine, fixture, fixture_names, helpers, open, read_all};

#[test]
fn methods_are_unpacked() {
    for (file, method, path) in [
        ("default", "LZW", "license"),
        ("high_per", "LZH", "../license"),
    ] {
        let mut archive = helpers::open_fixture(&format!("zoo/{file}.zoo"));
        let entry = &archive.entries()[0];
        assert_eq!(entry.method.as_deref(), Some(method));
        assert!(entry.meta.modified.is_some());
        let contents = helpers::contents(&mut archive);
        assert_eq!(contents, [(path.into(), 11357, 0x7b5d04bc)]);
    }
}

/// A file as it is described in the archive.
struct Member<'a> {
    path: (&'a str, &'a str),
    data: &'a [u8],
    deleted: bool,
    version: u16,
}

/// An archive with stored files and a comment.
fn build(members: &[Member<'_>]) -> Vec<u8> {
    let mut archive = b"ZOO 2.10 Archive.\x1a\0\0\xdc\xa7\xc4\xfd".to_vec();
    let comment = b"about this";
    let first = 42 + comment.len() as u32;
    archive.extend(first.to_le_bytes());
    archive.extend(first.wrapping_neg().to_le_bytes());
    archive.extend([2, 0, 1]);
    archive.extend(42u32.to_le_bytes());
    archive.extend((comment.len() as u16).to_le_bytes());
    archive.push(0x83);
    archive.extend(comment);
    let end = Member {
        path: ("", ""),
        data: b"",
        deleted: false,
        version: 0,
    };
    for member in members.iter().chain([&end]) {
        let (folder, name) = member.path;
        let start = archive.len() as u32;
        let mut variable = vec![name.len() as u8, folder.len() as u8];
        variable.extend(name.as_bytes());
        variable.extend(folder.as_bytes());
        // Unix permissions 0o640
        variable.extend([0, 0, 0xa0, 0x01, 0x40, 0x80]);
        variable.extend(member.version.to_le_bytes());
        let data = start + 56 + variable.len() as u32;
        let next = if name.is_empty() {
            0
        } else {
            data + member.data.len() as u32
        };
        let mut header = b"\xdc\xa7\xc4\xfd\x02\0".to_vec();
        header.extend(next.to_le_bytes());
        header.extend(data.to_le_bytes());
        // 2001-02-03 04:05:06
        header.extend([0x43, 0x2a, 0xa3, 0x20]);
        header.extend(crc16(member.data).to_le_bytes());
        header.extend((member.data.len() as u32).to_le_bytes());
        header.extend((member.data.len() as u32).to_le_bytes());
        header.extend([1, 0, member.deleted.into(), 0]);
        header.extend([0; 6]);
        header.extend(b"SHORT.TXT\0\0\0\0");
        header.extend((variable.len() as u16).to_le_bytes());
        // Nine hours east.
        header.push((-36i8).cast_unsigned());
        header.extend([0, 0]);
        header.extend(variable);
        let crc = crc16(&header);
        header[54..56].copy_from_slice(&crc.to_le_bytes());
        archive.extend(header);
        archive.extend(member.data);
    }
    archive
}

fn members() -> [Member<'static>; 4] {
    let member = |path, data, deleted, version| Member {
        path,
        data,
        deleted,
        version,
    };
    [
        member(("src/lib", "한글 이름.txt"), b"first", false, 1),
        member(("src/lib", "한글 이름.txt"), b"second", false, 2),
        member(("", "gone.txt"), b"gone", true, 1),
        member(("", "last.txt"), b"the end", false, 1),
    ]
}

#[test]
fn details_of_files_are_used() {
    let input = Input::from_source(std::sync::Arc::new(build(&members())), "x.zoo");
    let ctx = Ctx::default();
    let mut archive = engine()
        .open_input(input, &Default::default(), &ctx)
        .unwrap();
    assert_eq!(archive.info().comment.as_deref(), Some("about this"));
    let entry = &archive.entries()[0];
    assert_eq!(entry.meta.unix_mode, Some(0o640));
    let modified = entry.meta.modified.unwrap().to_string();
    assert_eq!(modified, "2001-02-02T19:05:06Z");
    let found = read_all(&mut archive).into_iter();
    let found: Vec<_> = found.map(|(e, data)| (e.path, data.unwrap())).collect();
    let expected = [
        ("src/lib/한글 이름.txt".to_owned(), b"second".to_vec()),
        ("last.txt".to_owned(), b"the end".to_vec()),
    ];
    assert_eq!(found, expected);
    assert_eq!(ctx.warnings()[0].code, "skipped_old_versions");
}

#[test]
fn damaged_archives_are_read_if_asked_for() {
    let whole = build(&members());
    let mut broken = whole.clone();
    let at = whole.windows(4).position(|w| w == b"gone").unwrap();
    broken[at] ^= 1;
    // The list goes back to its beginning.
    let mut endless = whole.clone();
    let at = whole.windows(4).rposition(|w| w == b"\xdc\xa7\xc4\xfd");
    let (last, first) = (at.unwrap(), 52u32);
    endless[last + 6..last + 10].copy_from_slice(&first.to_le_bytes());
    let mut header = endless[last..last + 64].to_vec();
    header[54..56].fill(0);
    let crc = crc16(&header).to_le_bytes();
    endless[last + 54..last + 56].copy_from_slice(&crc);
    // The place of the next file is lost, which old headers without a checksum allow.
    let mut lost = whole.clone();
    let at = whole.windows(4).position(|w| w == b"gone").unwrap() - 58;
    assert_eq!(lost[at..at + 5], *b"\xdc\xa7\xc4\xfd\x02");
    lost[at + 4] = 1;
    lost[at + 6..at + 10].copy_from_slice(&u32::MAX.to_le_bytes());
    for (data, code) in [
        (broken, ErrorCode::Corrupt),
        (endless, ErrorCode::Corrupt),
        (lost, ErrorCode::Truncated),
    ] {
        let error = open(data.clone(), "x.zoo", false).unwrap_err();
        assert_eq!(error.code(), code);
        let mut archive = open(data, "x.zoo", true).unwrap();
        assert!(archive.info().damaged);
        let found = read_all(&mut archive);
        assert!(found.iter().any(|(entry, _)| entry.path == "last.txt"));
    }
}

#[test]
fn archives_behind_a_program_are_found() {
    let data = [&b"MZ"[..], &[7; 3000], &fixture("zoo/default.zoo")].concat();
    let mut archive = open(data, "setup.exe", false).unwrap();
    assert_eq!(archive.info().sfx_offset, 3002);
    assert_eq!(helpers::contents(&mut archive)[0].2, 0x7b5d04bc);
}

#[test]
fn damaged_input_does_no_harm() {
    for name in fixture_names("zoo") {
        helpers::mutate(&name, 300);
    }
    let sample = build(&members());
    babydeer_core::testing::mutate(&engine(), &sample, "x.zoo", 500);
}
