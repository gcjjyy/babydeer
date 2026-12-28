use babydeer_core::ErrorCode;

use super::{fixture, fixture_names, helpers, open, read_all, with_password};

/// Name, size and CRC-32 of what the archives were made from.
const FILES: [(&str, usize, u32); 5] = [
    ("empty", 0, 0),
    ("noise.bin", 300, 0x29c4855f),
    ("runs.dat", 1009, 0xe6a358fc),
    ("skewed.dat", 1200, 0x1810103a),
    ("text.txt", 3002, 0x14cac933),
];
const LICENSE: (usize, u32) = (11357, 0x7b5d04bc);

fn expected(numbers: &[usize]) -> Vec<(String, usize, u32)> {
    let files = numbers.iter().map(|&i| FILES[i]);
    files
        .map(|(name, size, crc)| (name.into(), size, crc))
        .collect()
}

#[test]
fn methods_of_arc_are_unpacked() {
    let mut archive = helpers::open_fixture("arc/basic.arc");
    let methods: Vec<_> = archive
        .entries()
        .iter()
        .map(|entry| entry.method.clone().unwrap())
        .collect();
    assert_eq!(methods, ["Store", "Store", "Pack", "Squeeze", "Crunch"]);
    assert!(!archive.info().encrypted && archive.entries()[4].meta.modified.is_some());
    assert_eq!(helpers::contents(&mut archive), expected(&[0, 1, 2, 3, 4]));

    let mut archive = helpers::open_fixture("arc/squash.arc");
    assert_eq!(archive.entries()[0].method.as_deref(), Some("Squash"));
    assert_eq!(helpers::contents(&mut archive), expected(&[4]));
}

#[test]
fn methods_of_pak_are_unpacked() {
    for (name, method) in [("license", "Distill"), ("license_crushed", "Crush")] {
        let mut archive = helpers::open_fixture(&format!("arc/{name}.pak"));
        assert_eq!(archive.info().variant.as_deref(), Some("PAK"));
        assert_eq!(archive.entries()[0].method.as_deref(), Some(method));
        let contents = helpers::contents(&mut archive);
        assert_eq!(contents, [("LICENSE".into(), LICENSE.0, LICENSE.1)]);
    }
}

#[test]
fn passwords_are_found_out_by_unpacking() {
    let data = fixture("arc/locked.arc");
    // MS-DOS made capitals of them.
    for password in ["SECRET", "secret"] {
        let options = with_password(password);
        let mut archive = helpers::open(data.clone(), "x.arc", &options).unwrap();
        assert!(archive.info().encrypted);
        assert_eq!(helpers::contents(&mut archive), expected(&[2, 3, 4]));
    }
    for (options, code) in [
        (with_password("wrong"), ErrorCode::WrongPassword),
        (Default::default(), ErrorCode::PasswordRequired),
    ] {
        let mut archive = helpers::open(data.clone(), "x.arc", &options).unwrap();
        for (_, data) in read_all(&mut archive) {
            assert_eq!(data.unwrap_err().code(), code);
        }
    }
}

#[test]
fn the_only_file_is_cut_off() {
    let mut data = fixture("arc/squash.arc");
    data.truncate(1000);
    let cut = open(data.clone(), "x.arc", false).map(|_| ());
    assert_eq!(cut.unwrap_err().code(), ErrorCode::Truncated);
    let mut archive = open(data.clone(), "x.arc", true).unwrap();
    assert!(!read_all(&mut archive).is_empty());
    let unknown = open(data, "x.bin", false).map(|_| ());
    assert_eq!(unknown.unwrap_err().code(), ErrorCode::UnknownFormat);
}

/// A member that is not packed, or a folder.
fn member(method: u8, name: &str, data: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0x1a, method];
    bytes.extend(name.as_bytes());
    bytes.resize(15, 0);
    bytes.extend((data.len() as u32).to_le_bytes());
    // 2001-02-03 04:05:06
    bytes.extend([0x43, 0x2a, 0xa3, 0x20]);
    let crc = babydeer_codecs::crc16::crc16(data);
    bytes.extend(crc.to_le_bytes());
    bytes.extend((data.len() as u32).to_le_bytes());
    [&bytes, data].concat()
}

#[test]
fn encryption_shows_in_the_checksums_if_in_nothing_else() {
    let data = fixture("arc/squash-locked.arc");
    let mut archive = helpers::open(data.clone(), "x.arc", &with_password("SECRET")).unwrap();
    assert_eq!(helpers::contents(&mut archive), expected(&[1, 4]));
    let mut archive = open(data.clone(), "x.arc", false).unwrap();
    assert!(archive.info().encrypted);
    for (_, data) in read_all(&mut archive) {
        assert_eq!(data.unwrap_err().code(), ErrorCode::PasswordRequired);
    }

    // A single file can as well be damaged.
    let end = 29 + FILES[1].1;
    let single = [&data[..end], &[0x1a, 0]].concat();
    let mut archive = helpers::open(single.clone(), "x.arc", &with_password("SECRET")).unwrap();
    assert_eq!(helpers::contents(&mut archive), expected(&[1]));
    for options in [with_password("wrong"), Default::default()] {
        let mut archive = helpers::open(single.clone(), "x.arc", &options).unwrap();
        assert!(!archive.info().encrypted);
        let (_, data) = read_all(&mut archive).remove(0);
        assert_eq!(data.unwrap_err().code(), ErrorCode::ChecksumMismatch);
    }
}

#[test]
fn folders_are_archives_in_archives() {
    let inner = [&member(2, "B.TXT", b"inside"), &[0x1a, 31][..]].concat();
    let inner = [member(30, "SUB", &inner), vec![0x1a, 31]].concat();
    let archive = [
        member(30, "DIR", &inner),
        member(2, "A.TXT", b"outside"),
        vec![0x1a, 0],
    ];
    let mut archive = open(archive.concat(), "x.arc", false).unwrap();
    let mut found = read_all(&mut archive).into_iter();
    let found: Vec<_> = found
        .by_ref()
        .map(|(entry, data)| (entry.path, data.unwrap()))
        .collect();
    let expected: [(&str, &[u8]); 4] = [
        ("DIR", b""),
        ("DIR/SUB", b""),
        ("DIR/SUB/B.TXT", b"inside"),
        ("A.TXT", b"outside"),
    ];
    assert_eq!(found, expected.map(|(p, d)| (p.to_owned(), d.to_vec())));
}

#[test]
fn folders_contain_nothing_behind_their_end() {
    // Each folder claims to be empty, so what follows is not in it. Otherwise it would be
    // read once in the folder and again behind it, twice as often with every folder.
    let mut data = Vec::new();
    for _ in 0..16 {
        data.extend(member(30, "DIR", b""));
    }
    data.extend([0x1a, 0]);
    let archive = open(data, "x.arc", false).unwrap();
    assert_eq!(archive.entries().len(), 16);

    // A member that is longer than the folder around it.
    let inner = member(2, "B.TXT", b"inside");
    let mut data = member(30, "DIR", &inner[..inner.len() - 3]);
    data.extend(b"ide");
    data.extend(member(2, "A.TXT", b"outside"));
    data.extend([0x1a, 0]);
    let error = open(data, "x.arc", false).unwrap_err();
    assert_eq!(error.code(), ErrorCode::Corrupt);
}

#[test]
fn damaged_archives_are_read_if_asked_for() {
    let whole = fixture("arc/basic.arc");
    // The header of the third file.
    let at = whole.windows(4).position(|w| w == b"runs").unwrap() - 2;
    let mut broken = whole.clone();
    broken[at] = 0;
    let cut = whole[..whole.len() - 500].to_vec();
    for (data, code, good) in [
        (broken, ErrorCode::Corrupt, &[0, 1, 3, 4][..]),
        (cut, ErrorCode::Truncated, &[0, 1, 2, 3]),
    ] {
        assert_eq!(open(data.clone(), "x.arc", false).unwrap_err().code(), code);
        let mut archive = open(data, "x.arc", true).unwrap();
        assert!(archive.info().damaged);
        let mut found = read_all(&mut archive);
        found.retain(|(_, data)| data.is_ok());
        let found: Vec<_> = found.into_iter().map(|(entry, _)| entry.path).collect();
        let good: Vec<_> = good.iter().map(|&i| FILES[i].0).collect();
        assert_eq!(found, good);
    }
}

#[test]
fn one_byte_is_not_enough_to_be_recognised() {
    let mut data = vec![0x1a, 8];
    data.extend(b"a text that begins in this way is no archive at all");
    for name in ["x.arc", "x.bin"] {
        let error = open(data.clone(), name, false).unwrap_err();
        assert_eq!(error.code(), ErrorCode::UnknownFormat);
    }
}

#[test]
fn damaged_input_does_no_harm() {
    for name in fixture_names("arc") {
        helpers::mutate(&name, 200);
    }
}
