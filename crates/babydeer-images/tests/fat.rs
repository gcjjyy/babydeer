//! FAT and exFAT.

mod common;

use babydeer_core::{ErrorCode, format::OpenOptions, testing::mutate};
use common::{contents, engine, fixture, listing, open, open_with, text};

#[test]
fn a_floppy_disk() {
    let mut archive = open(fixture("floppy.img"), "x.img").unwrap();
    let info = archive.info();
    assert_eq!(info.variant.as_deref(), Some("FAT12"));
    assert_eq!(info.comment.as_deref(), Some("CAMERA"));
    // The deleted file is not there, and the new one is in the place it left and
    // somewhere else.
    let expected = [
        "one.txt",
        "사진/",
        "A long name in pieces.txt",
        "사진/가족 여행 사진 모음.txt",
    ];
    assert_eq!(listing(&archive), expected);
    let one = archive
        .entries()
        .iter()
        .find(|e| e.path == "one.txt")
        .unwrap();
    assert_eq!(one.meta.dos_attributes.unwrap() & 2, 2);
    let time = one.meta.modified.unwrap();
    // The clock of the computer that made the image.
    let local = jiff::tz::TimeZone::system().to_datetime(time);
    assert_eq!(local.to_string(), "2024-05-17T01:02:02");
    let contents = contents(&mut archive);
    for name in ["A long name in pieces.txt", "one.txt"] {
        assert_eq!(text(&contents, name), "compress me ".repeat(2000));
    }
    assert_eq!(text(&contents, "사진/가족 여행 사진 모음.txt"), "one\n");
}

#[test]
fn a_memory_card() {
    let mut archive = open(fixture("exfat.img"), "x.img").unwrap();
    assert_eq!(archive.info().variant.as_deref(), Some("exFAT"));
    assert_eq!(archive.info().comment.as_deref(), Some("TESTEXFAT"));
    let found = listing(&archive);
    for expected in ["subdir/", "subdir/nested.txt", "日本語.txt"] {
        assert!(found.iter().any(|line| line == expected), "{found:?}");
    }
    let all = contents(&mut archive);
    assert!(all.values().all(Result::is_ok));
    let hello = archive
        .entries()
        .iter()
        .find(|e| e.path == "hello.txt")
        .unwrap();
    assert_eq!(
        all["hello.txt"].as_ref().unwrap().len() as u64,
        hello.size.unwrap()
    );
}

#[test]
fn a_damaged_chain_is_reported() {
    let mut image = fixture("floppy.img");
    // Both copies of the table, behind the entries that say what the disk is.
    let table_len = usize::from(image[22]) * 512;
    image[512 + 3..512 + 2 * table_len].fill(0);
    // The table has the pieces of folders as well.
    let error = open(image.clone(), "x.img").err().unwrap();
    assert_eq!(error.code(), ErrorCode::Corrupt);
    let options = OpenOptions {
        lenient: true,
        ..OpenOptions::default()
    };
    let mut archive = open_with(image, "x.img", &options).unwrap();
    assert!(archive.info().damaged);
    let contents = contents(&mut archive);
    let error = contents["one.txt"].as_ref().unwrap_err();
    assert_eq!(error.code(), ErrorCode::Corrupt);
}

#[test]
fn damaged_images_do_no_harm() {
    let engine = engine();
    mutate(&engine, &fixture("floppy.img"), "x.img", 500);
    // The interesting part of the large one.
    let mut image = fixture("exfat.img");
    image.truncate(1 << 20);
    mutate(&engine, &image, "x.img", 200);
}
