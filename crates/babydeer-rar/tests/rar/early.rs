//! Synthetic RAR 1.3 layout verified with RAR 4.20 for Linux. The first file
//! now uses neutral sample text and an independently calculated rolling sum.

use super::*;
use babydeer_core::testing::mutate;

fn sample() -> Vec<u8> {
    let mut bytes = b"RE~^\x07\x00\x80".to_vec();
    for (name, data, sum) in [
        ("HELLO.TXT", b"Archive\r\n".to_vec(), 0x5771u16),
        ("DIR\\TEST.BIN", (0..=255).collect(), 0xc1ffu16),
    ] {
        let len = data.len() as u32;
        bytes.extend(len.to_le_bytes());
        bytes.extend(len.to_le_bytes());
        bytes.extend(sum.to_le_bytes());
        bytes.extend((21 + name.len() as u16).to_le_bytes());
        bytes.extend(0x50006000u32.to_le_bytes());
        bytes.extend([0x20, 0, 2, name.len() as u8, 0]);
        bytes.extend(name.as_bytes());
        bytes.extend(data);
    }
    bytes
}

#[test]
fn pre_15_stored_files_use_a_rolling_sum() {
    let mut archive = open_bytes(sample(), &OpenOptions::default()).unwrap();
    assert_eq!(archive.info().variant.as_deref(), Some("RAR 1.3"));
    assert_eq!(archive.entries()[0].crc32, None);
    assert_eq!(
        read_all(&mut archive),
        [
            ("HELLO.TXT".into(), Ok(b"Archive\r\n".to_vec())),
            ("DIR/TEST.BIN".into(), Ok((0..=255).collect())),
        ]
    );
    let mut data = sample();
    data[7 + 21 + 9] ^= 1;
    let mut damaged = open_bytes(data, &OpenOptions::default()).unwrap();
    let read = read_all(&mut damaged);
    assert_eq!(read[0].1, Err(ErrorCode::ChecksumMismatch));
    assert!(read[1].1.is_ok());
}

#[test]
fn early_unknown_methods_and_missing_passwords_do_not_hide_the_next_member() {
    for (at, value, expected) in [
        (20, 6, ErrorCode::UnsupportedMethod),
        (17, 4, ErrorCode::PasswordRequired),
    ] {
        let mut data = sample();
        data[7 + at] = value;
        let mut archive = open_bytes(data, &OpenOptions::default()).unwrap();
        assert_eq!(archive.entries()[0].encrypted, at == 17);
        let read = read_all(&mut archive);
        assert_eq!(read[0].1, Err(expected));
        assert!(read[1].1.is_ok());
    }
}

#[test]
fn early_damage_keeps_the_prefix() {
    let mut data = sample();
    data.truncate(55);
    assert!(open_bytes(data.clone(), &OpenOptions::default()).is_err());
    let mut archive = open_bytes(data, &lenient()).unwrap();
    assert!(archive.info().damaged);
    assert_eq!(
        read_all(&mut archive),
        [("HELLO.TXT".into(), Ok(b"Archive\r\n".to_vec()))]
    );
    mutate(&engine(), &sample(), "x.rar", 200);
}

/// The flags 11100 give three literals followed by a short match. The
/// canonical codes of A, B and C are 0xe5, 0xe6 and 0xe7. The short match
/// has length 3 (101) and distance 3 (000100).
fn abc() -> Vec<u8> {
    vec![0x57, 0xcb, 0xcd, 0xcf, 0x44]
}

fn rar13(packed: &[u8], plain: &[u8], encrypted: bool) -> Vec<u8> {
    let mut bytes = sample()[..7 + 21 + 9].to_vec();
    let sum = plain.iter().fold(0u16, |sum, &b| {
        sum.wrapping_add(u16::from(b)).rotate_left(1)
    });
    bytes[7..11].copy_from_slice(&(packed.len() as u32).to_le_bytes());
    bytes[11..15].copy_from_slice(&(plain.len() as u32).to_le_bytes());
    bytes[15..17].copy_from_slice(&sum.to_le_bytes());
    bytes[24] = if encrypted { 4 } else { 0 };
    bytes[27] = 3;
    bytes.extend(packed);
    bytes
}

fn rar15(packed: &[u8], plain: &[u8], encrypted: bool) -> Vec<u8> {
    let mut bytes = build::rar4(&[build::PackedFile {
        size: plain.len() as u32,
        solid: false,
        data: packed.to_vec(),
    }]);
    let header = &mut bytes[20..53];
    header[3] = if encrypted { 4 } else { 0 };
    header[16..20].copy_from_slice(&crc32fast::hash(plain).to_le_bytes());
    header[24] = 15;
    let crc = crc32fast::hash(&header[2..]) as u16;
    header[..2].copy_from_slice(&crc.to_le_bytes());
    bytes
}

#[test]
fn rar1_short_match() {
    let plain = b"ABCABC";
    for make in [rar13, rar15] {
        let data = make(&abc(), plain, false);
        let mut archive = open_bytes(data.clone(), &OpenOptions::default()).unwrap();
        assert_eq!(read_all(&mut archive)[0].1.as_deref(), Ok(&plain[..]));
        mutate(&engine(), &data, "x.rar", 200);
    }
}

/// The same five packed bytes as above, with the two DOS stream ciphers.
/// Calculated independently using the password "pw", then the CP949 bytes of "암호".
#[test]
fn rar1_encrypted_members() {
    let plain = b"ABCABC";
    for (data, password) in [
        (rar13(&[0xf3, 0xca, 0xdd, 0x9e, 0x80], plain, true), "pw"),
        (rar15(&[0x0f, 0x7f, 0x20, 0xfc, 0xfb], plain, true), "pw"),
        (rar15(&[0xd9, 0x0d, 0xc2, 0x42, 0xf2], plain, true), "암호"),
    ] {
        for (options, expected) in [
            (OpenOptions::default(), Err(ErrorCode::PasswordRequired)),
            (with_password("wrong"), Err(ErrorCode::WrongPassword)),
            (with_password(password), Ok(plain.to_vec())),
        ] {
            let mut archive = open_bytes(data.clone(), &options).unwrap();
            assert!(archive.info().encrypted);
            assert_eq!(read_all(&mut archive)[0].1, expected);
        }
    }
}

#[test]
fn rar1_truncated_match_and_excess_output() {
    for make in [rar13, rar15] {
        let data = make(&abc()[..4], b"ABCABC", false);
        let mut archive = open_bytes(data, &OpenOptions::default()).unwrap();
        assert_eq!(read_all(&mut archive)[0].1, Err(ErrorCode::Truncated));
        let data = make(&abc(), b"ABCAB", false);
        let mut archive = open_bytes(data, &OpenOptions::default()).unwrap();
        assert_eq!(read_all(&mut archive)[0].1, Err(ErrorCode::Corrupt));
    }
}

/// The stream cipher and the running checksum continue across volume boundaries.
#[test]
fn rar13_split_cipher() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("abc.rar");
    let last = dir.path().join("abc.r00");
    let make = |data: &[u8], flag| {
        let mut bytes = rar13(data, b"ABCABC", true);
        bytes[6] |= 1;
        bytes[24] |= flag;
        bytes
    };
    fs::write(&first, make(&[0xf3, 0xca], 2)).unwrap();
    let error = try_open(&first, &with_password(PASSWORD)).unwrap_err();
    assert_eq!(error.code(), ErrorCode::MissingVolume);
    fs::write(&last, make(&[0xdd, 0x9e, 0x80], 1)).unwrap();
    for path in [first, last] {
        let mut archive = open(&path);
        assert_eq!(archive.info().volumes.len(), 2);
        assert_eq!(read_all(&mut archive)[0].1, Ok(b"ABCABC".to_vec()));
    }
}

/// A 0xa0 flag byte selects literal A, a long match at distance one with
/// base length zero (11 bytes), then a repeat of the same match.
#[test]
fn rar1_long_match_and_repeat() {
    for make in [rar13, rar15] {
        let data = make(&[0xab, 0xe5, 0x80, 0x1c], &[b'A'; 23], false);
        let mut archive = open_bytes(data, &OpenOptions::default()).unwrap();
        assert_eq!(read_all(&mut archive)[0].1, Ok(vec![b'A'; 23]));
    }
}

/// The second file starts with an exact repeat of the first file's match.
/// The flag byte 0 is now at rank 32. Neither member has a solid flag of
/// its own. Only the main header identifies the chain.
#[test]
fn rar1_solid_selection() {
    for make in [rar13, rar15] {
        let mut data = make(&abc(), b"ABCABC", false);
        let next = make(&[0x57, 0x80], b"ABC", false);
        if data.starts_with(b"RE~^") {
            data[6] |= 8;
            data.extend(&next[7..]);
        } else {
            data.truncate(data.len() - 7);
            data.extend(&next[20..]);
        }
        let mut archive = open_bytes(data, &OpenOptions::default()).unwrap();
        assert!(archive.info().solid);
        let second = read_selected(&mut archive, &Selection::from_iter([1]));
        assert_eq!(second[0].1, Ok(b"ABC".to_vec()));
        let all = read_all(&mut archive);
        assert_eq!(all[0].1, Ok(b"ABCABC".to_vec()));
        assert_eq!(all[1].1, Ok(b"ABC".to_vec()));
    }
}

#[test]
fn an_unsupported_member_does_not_decide_a_different_members_password() {
    let mut data = rar13(&[1], b"x", true);
    data[27] = 6;
    data[28..37].copy_from_slice(b"OTHER.TXT");
    let good = rar13(&[0xf3, 0xca, 0xdd, 0x9e, 0x80], b"ABCABC", true);
    data.extend(&good[7..]);
    let mut archive = open_bytes(data, &with_password(PASSWORD)).unwrap();
    let only = read_selected(&mut archive, &Selection::from_iter([1]));
    assert_eq!(only[0].1, Ok(b"ABCABC".to_vec()));
}

#[test]
fn an_inconsistent_stored_member_leaves_the_next_one_readable() {
    let mut data = sample();
    data[11] = 8;
    for settings in [OpenOptions::default(), lenient()] {
        let mut archive = open_bytes(data.clone(), &settings).unwrap();
        let files = read_all(&mut archive);
        assert_eq!(files[0].1, Err(ErrorCode::Corrupt));
        assert_eq!(files[1].1, Ok((0..=255).collect()));
    }
}
