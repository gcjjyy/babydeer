//! No program that writes this format can be had, so these archives are made after what is
//! known from a real one.

use std::io::Write;

use babydeer_core::{ErrorCode, testing};
use flate2::{Compression, write::DeflateEncoder};

use super::{engine, open, read_all};

fn member(name: &str, flags: u8, method: u8, data: &[u8]) -> Vec<u8> {
    let packed = if method == 8 {
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    } else {
        data.to_vec()
    };
    let mut bytes = b"BH\x05\x07".to_vec();
    bytes.extend((37 + name.len() as u16).to_le_bytes());
    bytes.extend([37, 0xd8, 0x0c, flags, method]);
    // 2001-02-03 04:05:06
    bytes.extend([0xa3, 0x20, 0x43, 0x2a]);
    bytes.extend((packed.len() as u32).to_le_bytes());
    bytes.extend((data.len() as u32).to_le_bytes());
    bytes.extend(crc32fast::hash(data).to_le_bytes());
    bytes.extend([0x20, 0, 0, 0, 0, 0]);
    bytes.extend((name.len() as u16).to_le_bytes());
    bytes.extend([0, 0]);
    bytes.extend(name.as_bytes());
    bytes.extend(packed);
    bytes
}

fn sample() -> Vec<u8> {
    [
        member("folder\\one.txt", 0, 8, &b"one ".repeat(100)),
        member("한글.txt", 0, 0, b"stored"),
        member("three.txt", 0, 8, &b"three ".repeat(50)),
    ]
    .concat()
}

#[test]
fn files_are_listed_and_unpacked() {
    let mut archive = open(sample(), "x.bh", false).unwrap();
    assert_eq!(archive.format().id, "bh");
    let entry = &archive.entries()[0];
    assert_eq!(entry.method.as_deref(), Some("Deflate"));
    assert_eq!(entry.meta.dos_attributes, Some(0x20));
    let found = read_all(&mut archive).into_iter();
    let found: Vec<_> = found.map(|(e, data)| (e.path, data.unwrap())).collect();
    let expected = [
        ("folder/one.txt".to_owned(), b"one ".repeat(100)),
        ("한글.txt".to_owned(), b"stored".to_vec()),
        ("three.txt".to_owned(), b"three ".repeat(50)),
    ];
    assert_eq!(found, expected);
}

#[test]
fn unknown_features_are_named() {
    let data = [member("a", 1, 8, b"a"), member("b", 0, 3, b"b")].concat();
    let mut archive = open(data, "x.bh", false).unwrap();
    for (_, data) in read_all(&mut archive) {
        assert_eq!(data.unwrap_err().code(), ErrorCode::UnsupportedMethod);
    }
}

#[test]
fn damaged_archives_are_read_if_asked_for() {
    let mut data = sample();
    let second = data.windows(2).rposition(|w| w == b"BH").unwrap();
    let second = data[..second].windows(2).rposition(|w| w == b"BH").unwrap();
    data[second] = 0;
    let error = open(data.clone(), "x.bh", false).unwrap_err();
    assert_eq!(error.code(), ErrorCode::Corrupt);
    let mut archive = open(data, "x.bh", true).unwrap();
    assert!(archive.info().damaged);
    let found = read_all(&mut archive);
    assert_eq!(found.len(), 2);
    assert!(found.iter().all(|(_, data)| data.is_ok()));
}

#[test]
fn damaged_input_does_no_harm() {
    testing::mutate(&engine(), &sample(), "x.bh", 500);
}
