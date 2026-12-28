//! Damaged and hostile archives.

use std::fs;

use babydeer_core::{
    Limits,
    format::Input,
    testing::{self, Rng},
};

use super::*;

fn load(name: &str) -> Vec<u8> {
    fs::read(fixture(name)).unwrap()
}

fn open_bytes(data: Vec<u8>, options: &OpenOptions) -> Result<Archive, Error> {
    let input = Input::from_source(Arc::new(data), "x.alz");
    engine().open_input(input, options, &Ctx::default())
}

fn salvage(data: Vec<u8>) -> Vec<(String, Content)> {
    let mut archive = open_bytes(data, &lenient()).unwrap();
    assert!(archive.info().damaged);
    read_all(&mut archive)
}

/// For messages.
fn sizes(found: &[(String, Content)]) -> Vec<(&str, Result<usize, ErrorCode>)> {
    let size = |content: &Content| content.as_ref().map(Vec::len).map_err(|&code| code);
    found
        .iter()
        .map(|(p, content)| (&**p, size(content)))
        .collect()
}

/// Start of every member record.
fn records(data: &[u8]) -> Vec<usize> {
    let windows = data.windows(4).enumerate();
    windows
        .filter(|(_, w)| w == b"BLZ\x01")
        .map(|(at, _)| at)
        .collect()
}

#[test]
fn no_damage_leads_to_a_crash() {
    let engine = engine();
    for (name, iterations) in [
        ("alzip/bzip2.alz", 500),
        ("alzip/bzip2_dlz.alz", 500),
        ("own/standard_bzip2.alz", 300),
        ("alzip/dir_tree.alz", 1500),
        ("own/obfuscated.alz", 1500),
        ("own/comment.alz", 1500),
        ("own/widths.alz", 1500),
        ("alzip/enc_deflate.alz", 300),
        ("alzip/korean_names.alz", 1000),
        ("own/split.alz", 500),
    ] {
        testing::mutate(&engine, &load(name), "x.alz", iterations);
    }
}

#[test]
fn incomplete_archives() {
    for name in ["alzip/korean_names.alz", "alzip/bzip2.alz"] {
        let data = load(name);
        let intact = read_all(&mut open_bytes(data.clone(), &OpenOptions::default()).unwrap());
        let mut ends = records(&data).split_off(1);
        ends.push(data.len() - 16);
        assert_eq!(ends.len(), intact.len());
        for len in 13..data.len() {
            let part = data[..len].to_vec();
            let e = open_bytes(part.clone(), &OpenOptions::default()).unwrap_err();
            assert_eq!(e.code(), ErrorCode::Truncated, "{name}, {len}");
            // The members in front of the cut are all there.
            let complete = ends.iter().filter(|&&end| end <= len).count();
            let found = match open_bytes(part, &lenient()) {
                Ok(mut archive) => read_all(&mut archive),
                Err(e) => {
                    assert_eq!((e.code(), complete), (ErrorCode::Truncated, 0));
                    continue;
                }
            };
            assert!(
                found.get(..complete) == Some(&intact[..complete]),
                "{name}, {len}: {:?}",
                sizes(&found)
            );
            for (path, content) in &found[complete..] {
                assert!(content.is_err(), "{name}, {len}, {path}");
            }
        }
    }
}

/// Whatever happens to one header, all the other files can be saved, and its own
/// file is not taken for something else.
#[test]
fn a_broken_header_costs_one_file() {
    let data = load("alzip/korean_names.alz");
    let intact = read_all(&mut open_bytes(data.clone(), &OpenOptions::default()).unwrap());
    let records = records(&data);
    // The last two turn files into folders and the signature into another one.
    for change in [0x5a, 0x10, 0x01] {
        for (number, &at) in records.iter().enumerate() {
            for offset in 0..23 {
                let mut damaged = data.clone();
                damaged[at + offset] ^= change;
                let mut archive = open_bytes(damaged, &lenient()).unwrap();
                let found = read_all(&mut archive);
                for (i, (path, content)) in intact.iter().enumerate() {
                    let mut same_path = found.iter().filter(|(p, _)| p == path);
                    let is_good = if i == number {
                        same_path.all(|(_, c)| c.is_err() || c == content)
                    } else {
                        same_path.any(|(_, c)| c == content)
                    };
                    assert!(
                        is_good,
                        "{path} after changing file {number} at {offset} by {change:#x}: {:?}",
                        sizes(&found)
                    );
                }
            }
        }
    }
}

#[test]
fn a_broken_signature_does_not_pass_for_the_end() {
    let data = load("alzip/korean_names.alz");
    for at in records(&data) {
        let mut damaged = data.clone();
        damaged[at] = b'C';
        let e = open_bytes(damaged, &OpenOptions::default()).unwrap_err();
        assert_eq!(e.code(), ErrorCode::Corrupt);
    }
}

#[test]
fn a_hole_costs_what_was_in_it() {
    let data = load("alzip/korean_names.alz");
    let intact = read_all(&mut open_bytes(data.clone(), &OpenOptions::default()).unwrap());
    let records = records(&data);
    // Everything from the middle of the second file to that of the fourth.
    for replacement in [Vec::new(), vec![0; 50], Rng(8).bytes(3000)] {
        let mut damaged = data[..records[1] + 60].to_vec();
        damaged.extend(replacement);
        damaged.extend(&data[records[3] + 30..]);
        let found = salvage(damaged);
        assert_eq!(found[0], intact[0]);
        assert_eq!(found[found.len() - 5..], intact[4..]);
    }
}

#[test]
fn damaged_content_is_reported_for_its_file_only() {
    let mut data = load("alzip/korean_names.alz");
    let records = records(&data);
    data[records[2] - 5] ^= 1;
    let mut archive = open_bytes(data, &OpenOptions::default()).unwrap();
    let found = read_all(&mut archive);
    let failed = found.iter().filter(|(_, content)| content.is_err());
    let failed: Vec<_> = failed.map(|(path, _)| &**path).collect();
    assert_eq!(failed, ["뷁테스트.txt"]);
}

#[test]
fn unknown_methods_do_not_hide_other_files() {
    let mut data = load("alzip/korean_names.alz");
    let at = records(&data)[1];
    data[at + 13] = 9;
    let mut archive = open_bytes(data, &OpenOptions::default()).unwrap();
    let method = archive.entries()[1].method.clone();
    assert_eq!(method.as_deref(), Some("Unknown (9)"));
    let found = read_all(&mut archive);
    assert_eq!(found[1].1, Err(ErrorCode::UnsupportedMethod));
    assert_eq!(found.iter().filter(|(_, c)| c.is_ok()).count(), 8);
}

#[test]
fn whatever_follows_the_end_is_ignored() {
    let mut data = load("alzip/korean_names.alz");
    data.extend(b"-- \nsent by mail");
    let mut archive = open_bytes(data, &OpenOptions::default()).unwrap();
    assert!(!archive.info().damaged);
    assert_eq!(read_all(&mut archive).len(), 9);
}

/// The records of an archive inside of an archive are not files of the outer one.
#[test]
fn stored_archives_are_not_mixed_up_with_the_one_around_them() {
    let inner = load("alzip/bzip2.alz");
    let outer = load("own/widths.alz");
    let second = records(&outer)[1];
    let mut data = outer[..second].to_vec();
    data.extend(b"BLZ\x01\x09\0\x20\0\0\x21\0\x20\0\0\0");
    data.extend(crc32fast::hash(&inner).to_le_bytes());
    data.extend((inner.len() as u16).to_le_bytes().repeat(2));
    data.extend(b"inner.alz");
    data.extend(&inner);
    data.extend(&outer[second..]);
    let names = |found: Vec<(String, Content)>| -> Vec<String> {
        let good = found.into_iter().filter(|(_, content)| content.is_ok());
        good.map(|(path, _)| path).collect()
    };
    let expected = names(read_all(&mut open_bytes(data.clone(), &lenient()).unwrap()));
    assert_eq!(expected.len(), 5);
    // Damage in front of it, right behind it and at the end.
    let behind = second + 23 + 9 + inner.len();
    for (at, lost) in [(8, 0), (behind, 2), (data.len() - 16, 5)] {
        let mut damaged = data.clone();
        damaged[at..at + 14].fill(0);
        let mut expected = expected.clone();
        if lost < expected.len() {
            expected.remove(lost);
        }
        assert_eq!(names(salvage(damaged)), expected);
    }
    // If a part of it is missing, it seems to reach into the file behind it.
    let mut damaged = data.clone();
    damaged.drain(behind - 100..behind - 80);
    let mut expected = expected.clone();
    expected.remove(1);
    assert_eq!(names(salvage(damaged)), expected);
}

#[test]
fn limits_are_respected() {
    let open_with = |limits: Limits, data: Vec<u8>| {
        let ctx = Ctx::builder().limits(limits).build();
        let input = Input::from_source(Arc::new(data), "x.alz");
        let mut archive = engine().open_input(input, &OpenOptions::default(), &ctx)?;
        archive.test(&Selection::All, &ctx)
    };
    let few = Limits {
        max_entries: Some(5),
        ..Limits::default()
    };
    let e = open_with(few, load("alzip/korean_names.alz")).unwrap_err();
    assert_eq!(e.code(), ErrorCode::LimitExceeded);
    let small = Limits {
        max_decoder_memory: Some(1 << 20),
        ..Limits::default()
    };
    let report = open_with(small, load("alzip/bzip2.alz")).unwrap();
    let e = report.stopped_by.unwrap();
    assert_eq!(e.code(), ErrorCode::LimitExceeded);
}

/// A size field may claim anything.
#[test]
fn impossible_sizes_do_not_allocate_memory() {
    let mut data = b"ALZ\x01\x0a\0\0\0BLZ\x01\x01\0\x20\0\0\x21\0\x80\0\x02\0\0\0\0\0".to_vec();
    data.extend((1u64 << 60).to_le_bytes());
    data.extend((1u64 << 62).to_le_bytes());
    data.extend(b"x\x03\0CLZ\x01\0\0\0\0\0\0\0\0CLZ\x02");
    let e = open_bytes(data.clone(), &OpenOptions::default()).unwrap_err();
    assert_eq!(e.code(), ErrorCode::Truncated);
    let found = salvage(data);
    assert!(found.iter().all(|(_, content)| content.is_err()));
}

/// Every header claims the rest of the file. Checking all of them completely would
/// take hours.
#[test]
fn many_wrong_sizes_do_not_take_forever() {
    const COUNT: u32 = 50_000;
    const RECORD: u32 = 23 + 5;
    let mut data = b"ALZ\x01\x0a\0\0\0".to_vec();
    for i in 0..COUNT {
        let rest = (COUNT - i - 1) * RECORD + 6;
        data.extend(b"BLZ\x01\x01\0\x20\0\0\x21\0\x40\0\0\0\0\0\0\0");
        data.extend(rest.to_le_bytes().repeat(2));
        data.extend(b"x");
    }
    data.extend(b"no end");
    let archive = open_bytes(data, &lenient()).unwrap();
    assert!(archive.info().damaged);
}
