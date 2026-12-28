//! Virtual hard disks created by QEMU.
mod common;
use babydeer_core::{ErrorCode, format::OpenOptions, testing::mutate};
use common::{contents, engine, fixture, listing, open, open_with, text};

#[test]
fn a_disk_and_its_files_are_recognised_without_an_extension() {
    let original = open(fixture("floppy.img"), "floppy.img").unwrap();
    for name in ["fixed.vhd", "dynamic.vhd"] {
        let mut disk = open(fixture(name), "unknown").unwrap();
        assert_eq!(disk.format().id, "vhd");
        assert_eq!(listing(&disk), listing(&original));
        assert_eq!(disk.info().comment.as_deref(), Some("CAMERA"));
        assert_eq!(
            text(&contents(&mut disk), "사진/가족 여행 사진 모음.txt"),
            "one\n"
        );
    }
}

fn seal(block: &mut [u8], field: usize) {
    block[field..field + 4].fill(0);
    let sum: u32 = block.iter().map(|b| u32::from(*b)).sum();
    block[field..field + 4].copy_from_slice(&(!sum).to_be_bytes());
}

#[test]
fn holes_and_the_last_partial_block() {
    let mut file = fixture("dynamic.vhd");
    let last = file.len() - 512;
    const BLOCK: usize = 2 << 20;
    let size = (2 * BLOCK + 512) as u64;
    for pos in [0, last] {
        file[pos + 48..pos + 56].copy_from_slice(&size.to_be_bytes());
        seal(&mut file[pos..pos + 512], 64);
    }
    file[540..544].copy_from_slice(&3u32.to_be_bytes());
    seal(&mut file[512..1536], 36);
    file[1536..1540].fill(255);
    file[1540..1544].copy_from_slice(&4u32.to_be_bytes());
    let mut disk = open(file.clone(), "x.vhd").unwrap();
    let data = contents(&mut disk);
    let bytes = data["disk.img"].as_ref().unwrap();
    assert_eq!(bytes.len(), size as usize);
    assert!(bytes[..BLOCK].iter().all(|b| *b == 0));
    assert!(bytes[BLOCK..].starts_with(&fixture("floppy.img")));
    assert!(bytes[2 * BLOCK..].iter().all(|b| *b == 0));
    // Two allocated blocks must never point to the same sectors.
    file[1544..1548].copy_from_slice(&4u32.to_be_bytes());
    assert_eq!(
        open(file, "x.vhd").err().unwrap().code(),
        ErrorCode::Corrupt
    );
}

#[test]
fn a_bad_footer_can_be_recovered_but_not_a_bad_block_table() {
    let mut file = fixture("dynamic.vhd");
    let last = file.len() - 512;
    file[last + 64] ^= 1;
    assert_eq!(
        open(file.clone(), "x.vhd").err().unwrap().code(),
        ErrorCode::ChecksumMismatch
    );
    let recovery = OpenOptions {
        lenient: true,
        ..OpenOptions::default()
    };
    let mut disk = open_with(file, "x.vhd", &recovery).unwrap();
    assert!(disk.info().damaged);
    assert_eq!(
        text(&contents(&mut disk), "one.txt"),
        "compress me ".repeat(2000)
    );
    let mut file = fixture("dynamic.vhd");
    file[548] ^= 1;
    assert_eq!(
        open(file, "x.vhd").err().unwrap().code(),
        ErrorCode::ChecksumMismatch
    );
    for sector in [1, 3, u32::MAX - 1] {
        let mut file = fixture("dynamic.vhd");
        file[1536..1540].copy_from_slice(&sector.to_be_bytes());
        assert!(open_with(file, "x.vhd", &recovery).is_err());
    }
}

#[test]
fn invalid_geometry_and_parents_are_rejected() {
    for (at, n) in [(32, 0u32), (32, 513), (28, u32::MAX)] {
        let mut file = fixture("dynamic.vhd");
        file[512 + at..516 + at].copy_from_slice(&n.to_be_bytes());
        seal(&mut file[512..1536], 36);
        assert!(open(file, "x.vhd").is_err());
    }
    let mut file = fixture("dynamic.vhd");
    let last = file.len() - 512;
    for pos in [0, last] {
        file[pos + 63] = 4;
        seal(&mut file[pos..pos + 512], 64);
    }
    assert_eq!(
        open(file, "x.vhd").err().unwrap().code(),
        ErrorCode::UnsupportedFormat
    );
}

#[test]
fn damaged_disks_do_no_harm() {
    let mut file = fixture("dynamic.vhd");
    file.truncate(2048);
    file[1536..1540].fill(255);
    file.extend_from_within(..512);
    open(file.clone(), "x.vhd").unwrap();
    mutate(&engine(), &file, "x.vhd", 200);
}
