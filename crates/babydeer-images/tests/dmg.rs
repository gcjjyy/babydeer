//! Disk images of the Mac and their file systems.

mod common;

use std::{
    io::{Read, Write},
    sync::Arc,
    time::{Duration, Instant},
};

use babydeer_core::{
    Archive, Ctx, Entry, EntryKind, ErrorCode, Limits,
    format::{Input, OpenOptions},
    mapped::{Extents, Piece},
    password::{Password, Passwords},
    reader::{Flow, Selection},
    source::SharedSource,
    testing,
};
use base64::Engine as _;
use common::{contents, engine, fixture, listing, open, open_with, text};
use flate2::{Compression, read::ZlibEncoder};
use sha2::{Digest, Sha256};

fn password(password: &str) -> OpenOptions {
    OpenOptions {
        passwords: Arc::new(Passwords::new(Some(Password::new(password)))),
        ..OpenOptions::default()
    }
}

fn lenient() -> OpenOptions {
    OpenOptions {
        lenient: true,
        ..OpenOptions::default()
    }
}

fn hash(data: &[u8]) -> String {
    let hash = Sha256::digest(data);
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn hash_of(archive: &mut Archive, path: &str) -> String {
    hash(contents(archive)[path].as_ref().unwrap())
}

fn put(image: &mut [u8], at: usize, bytes: &[u8]) {
    image[at..at + bytes.len()].copy_from_slice(bytes);
}

/// The only place in which something is.
fn find(image: &[u8], wanted: &[u8]) -> usize {
    let places = image.windows(wanted.len()).enumerate();
    let mut places = places.filter(|(_, part)| *part == wanted);
    let (at, _) = places.next().unwrap();
    assert!(places.next().is_none());
    at
}

fn wide(name: &str) -> Vec<u8> {
    name.encode_utf16().flat_map(u16::to_be_bytes).collect()
}

/// What a disk image says about a file or a piece: big-endian numbers.
fn numbers(numbers: &[u64]) -> Vec<u8> {
    numbers.iter().flat_map(|n| n.to_be_bytes()).collect()
}

/// A `.dmg` file whose pieces are packed in all ways for which there is an encoder.
fn udif(disk: &[u8]) -> Vec<u8> {
    const PIECE: usize = 16 << 10;
    let (mut packed, mut table) = (Vec::new(), Vec::new());
    let mut count = 0u32;
    for (i, piece) in disk.chunks(PIECE).enumerate() {
        let mut data = Vec::new();
        let kind = if piece.iter().all(|byte| *byte == 0) {
            2
        } else if i % 3 == 0 {
            data.extend(piece);
            1
        } else if i % 3 == 1 {
            let mut encoder = ZlibEncoder::new(piece, Compression::best());
            encoder.read_to_end(&mut data).unwrap();
            0x8000_0005
        } else {
            let mut encoder = bzip2::write::BzEncoder::new(&mut data, bzip2::Compression::best());
            encoder.write_all(piece).unwrap();
            encoder.finish().unwrap();
            0x8000_0006
        };
        table.extend(u32::to_be_bytes(kind));
        table.extend([0; 4]);
        let sectors = piece.len().div_ceil(512) as u64;
        let place = [packed.len() as u64, data.len() as u64];
        table.extend(numbers(&[
            (i * PIECE / 512) as u64,
            sectors,
            place[0],
            place[1],
        ]));
        packed.extend(data);
        count += 1;
    }
    table.extend(0xffff_ffffu32.to_be_bytes());
    table.extend([0; 36]);
    let sectors = disk.len().div_ceil(512) as u64;
    let mut head = vec![0; 204];
    put(&mut head, 0, b"mish\0\0\0\x01");
    put(&mut head, 8, &numbers(&[0, sectors, 0]));
    put(&mut head, 200, &(count + 1).to_be_bytes());
    let table = base64::engine::general_purpose::STANDARD.encode([head, table].concat());
    let list = format!(
        "<plist version=\"1.0\"><dict><key>resource-fork</key><dict><key>blkx</key><array>\
         <dict><key>Data</key><data>{table}</data></dict></array></dict></dict></plist>"
    );

    let mut trailer = vec![0; 512];
    put(&mut trailer, 0, b"koly\0\0\0\x04\0\0\x02\0");
    put(&mut trailer, 32, &(packed.len() as u64).to_be_bytes());
    put(&mut trailer, 60, &1u32.to_be_bytes());
    put(&mut trailer, 80, &2u32.to_be_bytes());
    put(&mut trailer, 88, &crc32fast::hash(&packed).to_be_bytes());
    put(
        &mut trailer,
        216,
        &numbers(&[packed.len() as u64, list.len() as u64]),
    );
    put(&mut trailer, 492, &sectors.to_be_bytes());
    [packed, list.into_bytes(), trailer].concat()
}

/// A disk with an old partition table.
fn disk_of(volumes: &[(u8, Vec<u8>)]) -> Vec<u8> {
    let mut disk = vec![0; 1024];
    disk[510..512].copy_from_slice(&[0x55, 0xaa]);
    for (i, (kind, volume)) in volumes.iter().enumerate() {
        let (start, len) = (disk.len() / 512, volume.len().div_ceil(512));
        disk[446 + 16 * i + 4] = *kind;
        put(&mut disk, 446 + 16 * i + 8, &(start as u32).to_le_bytes());
        put(&mut disk, 446 + 16 * i + 12, &(len as u32).to_le_bytes());
        disk.extend(volume);
        disk.resize((start + len) * 512, 0);
    }
    disk
}

const EMPTY: [(&str, &str); 5] = [
    ("adc.dmg", "ADC"),
    ("zlib.dmg", "zlib"),
    ("bzip2.dmg", "bzip2"),
    ("lzfse.dmg", "LZFSE"),
    ("lzma.dmg", "LZMA"),
];

#[test]
fn images_made_by_macos_in_every_compression() {
    for (name, method) in EMPTY {
        let mut archive = open(fixture(name), name).unwrap();
        let about = format!("{:?}", archive.info());
        assert!(about.contains("APFS"), "{name}: {about}");
        assert!(about.contains(method), "{name}: {about}");
        // Nobody has put a file into it.
        assert!(contents(&mut archive).is_empty(), "{name}");
    }
}

#[test]
fn an_encrypted_image() {
    let image = fixture("encrypted.dmg");
    let error = |options: &OpenOptions| {
        let result = open_with(image.clone(), "x.dmg", options);
        result.map(|_| ()).unwrap_err().code()
    };
    assert_eq!(error(&OpenOptions::default()), ErrorCode::PasswordRequired);
    assert_eq!(error(&password("wrong")), ErrorCode::WrongPassword);
    let archive = open_with(image.clone(), "x.dmg", &password("test123")).unwrap();
    assert!(format!("{:?}", archive.info()).contains("APFS"));
}

#[test]
fn hfs_plus() {
    let mut archive = open(fixture("hfs-plus.img"), "x.dmg").unwrap();
    let names = listing(&archive);
    assert_eq!(names.len(), 100);
    // Names are decomposed there, and the engine composes them when it unpacks.
    let decomposed = "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}.txt";
    for name in ["top.txt", "folder/", decomposed, "link -> folder/inner.txt"] {
        assert!(names.iter().any(|found| found == name), "{name}");
    }
    let entry = |path: &str| archive.entries().iter().find(|e| e.path == path).unwrap();
    let modified = entry("top.txt").meta.modified.unwrap();
    assert_eq!(modified.to_string(), "2024-05-06T07:08:10Z");
    assert_eq!(entry("top.txt").size, Some(4));
    let contents = contents(&mut archive);
    assert_eq!(text(&contents, "folder/inner.txt"), "inside a folder\n");
    let last = "folder/a file with a rather long name, number 89";
    assert_eq!(text(&contents, last), "file 89\n");
}

/// macOS moves files with several names into a hidden folder and leaves references. The
/// program that made the volume cannot, so its folder and two files are renamed to that.
#[test]
fn hard_links_of_hfs_plus() {
    let mut image = fixture("hfs-plus.img");
    let wanted = wide("zzzzHFS+ Private Data");
    let places = image.windows(wanted.len()).enumerate();
    let places: Vec<usize> = places
        .filter(|(_, p)| *p == wanted)
        .map(|(i, _)| i)
        .collect();
    assert!(!places.is_empty());
    for at in places {
        put(&mut image, at, &[0; 8]);
    }
    for name in ["first", "second"] {
        // The record of the file follows its name, which is there once more in its thread.
        let wanted = [&[0, name.len() as u8][..], &wide(name), &[0, 2]].concat();
        let record = find(&image, &wanted) + wanted.len() - 2;
        put(&mut image, record + 48, b"hlnkhfs+");
        put(&mut image, record + 44, &77u32.to_be_bytes());
    }
    let mut archive = open(image, "x.dmg").unwrap();
    let names = listing(&archive);
    assert!(
        !names.iter().any(|name| name.contains("Private")),
        "{names:?}"
    );
    let link = |name: &&String| name.contains(" = ");
    let links: Vec<&String> = names.iter().filter(link).collect();
    assert_eq!(links, ["folder/second = first"]);
    assert_eq!(
        text(&contents(&mut archive), "first"),
        "shared by two names\n"
    );
}

#[test]
fn classic_hfs() {
    let mut archive = open(fixture("hfs.img"), "x.dmg").unwrap();
    let names = listing(&archive);
    assert_eq!(names.len(), 64);
    // A slash is a normal letter there.
    assert!(names.iter().any(|name| name == "folder:x/"), "{names:?}");
    let contents = contents(&mut archive);
    assert_eq!(text(&contents, "top.txt"), "top\n");
    assert_eq!(
        text(&contents, "folder/a longer name, number 59"),
        "file 59\n"
    );
}

/// The checksums are those that macOS states for the files.
#[test]
fn apfs() {
    let mut archive = open(fixture("apfs.img"), "x.dmg").unwrap();
    let names = listing(&archive);
    for name in ["Dir1/", "Dir1/Beth.txt", "symlink_to_beth -> Dir1/Beth.txt"] {
        assert!(names.iter().any(|found| found == name), "{names:?}");
    }
    let expected = [
        // Packed, in a resource fork.
        (
            "compressed.txt",
            "3f58a41850c1096de883ada14c98c2375a85b473c80ccbef03c9e72c113abc78",
        ),
        (
            "plain.txt",
            "289af0a0b21ede77675f1173c65cc2388d3b26570dbaaa7f2506444e05abf86b",
        ),
        // Begins with a hole.
        (
            "sparse.bin",
            "fe0fc4fa9e8465dd74086a9e37d21d1a69c0f4d08cf6b9abbb288886d4cc822a",
        ),
        (
            "Dir1/Beth.txt",
            "ee7c26829909d9c7ea1bcb444908fff35c1254f3c51894bd49b8b175becfeb96",
        ),
    ];
    for (path, sum) in expected {
        assert_eq!(hash_of(&mut archive, path), sum, "{path}");
    }
}

#[test]
fn files_compressed_by_apfs() {
    let mut archive = open(fixture("apfs-compressed.img"), "x.dmg").unwrap();
    let expected = [
        (
            "hello.txt",
            "d8bfbcfd8b1bce61f3abbd65de37d13f354e2c73c7a6d5f362353317c2ffce42",
        ),
        (
            "привет.txt",
            "f509c862e2613c56f3b322e4b080e013ece8259a549ffd81113a335b67a840ca",
        ),
        (
            "big.txt",
            "df1515a6fad9ce2f8141ff97f1e14ca7873ca48e50a95185efd64a55df216bec",
        ),
        (
            "nested/deep/tiny.bin",
            "1455fb514dcd6af818919b765a99cbebf7d91d7994341cc1d4f350ecc65e0a36",
        ),
    ];
    for (path, sum) in expected {
        assert_eq!(hash_of(&mut archive, path), sum, "{path}");
    }
}

#[test]
fn files_compressed_by_hfs_plus() {
    let mut archive = open(fixture("hfs-compressed.img"), "x.dmg").unwrap();
    let entry = |path: &str| archive.entries().iter().find(|e| e.path == path).unwrap();
    let (packed, plain) = (entry("comp.bin"), entry("plain.bin"));
    assert_eq!((packed.size, plain.size), (Some(262_144), Some(262_144)));
    assert!(packed.packed_size < plain.packed_size);
    let contents = contents(&mut archive);
    let [packed, plain] = ["comp.bin", "plain.bin"].map(|path| contents[path].as_ref().unwrap());
    assert!(packed == plain);
}

#[test]
fn pieces_packed_in_different_ways() {
    for name in ["hfs-plus.img", "apfs.img"] {
        let volume = fixture(name);
        let mut plain = open(volume.clone(), "x.img").unwrap();
        let mut packed = open(udif(&volume), "x.dmg").unwrap();
        assert_eq!(listing(&packed), listing(&plain));
        let (found, expected) = (contents(&mut packed), contents(&mut plain));
        assert_eq!(found.len(), expected.len());
        for (path, content) in &expected {
            let found = found[path].as_ref().unwrap();
            assert!(found == content.as_ref().unwrap(), "{path}");
        }
    }
}

/// Stored pieces have no checksum of their own, so only that of the whole image tells.
#[test]
fn damage_to_a_stored_piece_is_noticed() {
    let volume = fixture("hfs-compressed.img");
    let image = udif(&volume);
    // Data of a file, which nothing else depends on.
    let pieces = volume.chunks(16 << 10).enumerate();
    let mut noticed = 0;
    for (_, piece) in pieces.filter(|(i, piece)| i % 3 == 0 && piece.iter().any(|b| *b != 0)) {
        let Some(at) = image.windows(piece.len()).position(|part| part == piece) else {
            continue;
        };
        let mut damaged = image.clone();
        damaged[at + 9000] ^= 1;
        let mut read_all = |_: &Entry, data: &mut dyn Read| {
            let _ = std::io::copy(data, &mut std::io::sink());
            Ok(Flow::Continue)
        };
        let result = open(damaged, "x.dmg").and_then(|mut archive| {
            let reader = archive.reader();
            reader.read_entries(&Selection::All, &Ctx::default(), &mut read_all)
        });
        assert_eq!(result.unwrap_err().code(), ErrorCode::ChecksumMismatch);
        noticed += 1;
    }
    assert!(noticed > 3, "{noticed}");
}

#[test]
fn several_volumes_become_folders() {
    let volumes = [
        (0xaf, fixture("hfs-plus.img")),
        (0x01, fixture("floppy.img")),
    ];
    let mut archive = open(disk_of(&volumes), "x.img").unwrap();
    let names = listing(&archive);
    let folders = names.iter().filter(|name| name.matches('/').count() == 1);
    let folders: Vec<_> = folders.filter(|name| name.ends_with('/')).collect();
    assert_eq!(folders, ["Apple/", "CAMERA/"], "{names:?}");
    let contents = contents(&mut archive);
    assert_eq!(text(&contents, "Apple/top.txt"), "top\n");
    assert!(contents.values().all(Result::is_ok));

    // A single one needs no folder.
    let archive = open(disk_of(&volumes[..1]), "x.img").unwrap();
    assert!(listing(&archive).contains(&"top.txt".to_owned()));
}

#[test]
fn a_cut_image_is_never_complete() {
    let image = udif(&fixture("hfs-plus.img"));
    for len in (0..image.len()).step_by(997) {
        for options in [OpenOptions::default(), lenient()] {
            let archive = open_with(image[..len].to_vec(), "x.dmg", &options);
            let Ok(mut archive) = archive else { continue };
            let is_damaged = archive.info().damaged;
            let contents = contents(&mut archive);
            assert!(is_damaged || contents.values().any(Result::is_err), "{len}");
        }
    }
    let volume = fixture("hfs-plus.img");
    let archive = open(volume[..volume.len() / 8].to_vec(), "x.dmg");
    assert!(archive.is_err());
}

#[test]
fn the_number_of_entries_is_limited() {
    let limits = Limits {
        max_entries: Some(50),
        ..Limits::default()
    };
    for name in ["hfs-plus.img", "hfs.img"] {
        let input = Input::from_source(Arc::new(fixture(name)), "x.dmg");
        let ctx = Ctx::builder().limits(limits).build();
        let result = engine().open_input(input, &OpenOptions::default(), &ctx);
        let error = result.map(|_| ()).unwrap_err();
        assert_eq!(error.code(), ErrorCode::LimitExceeded, "{name}");
    }
}

#[test]
fn links_stay_links() {
    let archive = open(fixture("apfs.img"), "x.dmg").unwrap();
    let link = |kind: &EntryKind| matches!(kind, EntryKind::Symlink { .. });
    let links = archive.entries().iter().filter(|e| link(&e.meta.kind));
    assert_eq!(links.count(), 1);
}

#[test]
fn damaged_images_do_no_harm() {
    let engine = engine();
    for name in ["hfs-plus.img", "hfs.img", "apfs.img", "apfs-compressed.img"] {
        testing::mutate(&engine, &fixture(name), "x.img", 300);
    }
    testing::mutate(&engine, &fixture("hfs-compressed.img"), "x.img", 60);
    testing::mutate(&engine, &udif(&fixture("hfs-plus.img")), "x.dmg", 300);
    for (name, _) in EMPTY {
        testing::mutate(&engine, &fixture(name), name, 150);
    }
}

/// Place of the record of a file or folder of HFS+, found by its name.
fn record_of(image: &[u8], name: &str, kind: u8) -> usize {
    let wanted = [&[0, name.len() as u8][..], &wide(name), &[0, kind]].concat();
    find(image, &wanted) + wanted.len() - 2
}

/// Aliases of the Finder to folders have the same type as links to folders.
#[test]
fn an_alias_to_a_folder_is_a_file() {
    let mut image = fixture("hfs-plus.img");
    let record = record_of(&image, "first", 2);
    put(&mut image, record + 48, b"fdrpMACS");
    let mut archive = open(image, "x.dmg").unwrap();
    assert_eq!(contents(&mut archive)["first"].as_ref().unwrap().len(), 1);
}

#[test]
fn a_broken_link_does_not_hide_the_other_files() {
    let volume = fixture("hfs-plus.img");
    let mut hard = volume.clone();
    let record = record_of(&hard, "first", 2);
    put(&mut hard, record + 48, b"hlnkhfs+");
    let mut symbolic = volume;
    let record = record_of(&symbolic, "link", 2);
    put(&mut symbolic, record + 88 + 16, &[0xff; 4]);
    for (image, name) in [(hard, "first"), (symbolic, "link")] {
        let contents = contents(&mut open(image, "x.dmg").unwrap());
        assert_eq!(text(&contents, "top.txt"), "top\n");
        assert!(contents[name].is_err(), "{name}");
    }
}

/// The names in folders that do not exist must not disappear without a word.
#[test]
fn files_in_missing_folders_are_noticed() {
    let mut image = fixture("hfs-plus.img");
    let record = record_of(&image, "folder", 1);
    put(&mut image, record + 8, &9999u32.to_be_bytes());
    let error = open(image.clone(), "x.dmg").map(|_| ()).unwrap_err();
    assert_eq!(error.code(), ErrorCode::Corrupt);
    let archive = open_with(image, "x.dmg", &lenient()).unwrap();
    let names = listing(&archive);
    let found = |name: &String| name.starts_with("lost+found/") && name.ends_with("/inner.txt");
    assert!(names.iter().any(found), "{names:?}");
}

#[test]
fn salvaging_an_intact_image_changes_nothing() {
    for name in ["apfs.img", "apfs-compressed.img", "hfs-plus.img", "hfs.img"] {
        let strict = open(fixture(name), "x.dmg").unwrap();
        let salvaged = open_with(fixture(name), "x.dmg", &lenient()).unwrap();
        assert_eq!(listing(&salvaged), listing(&strict), "{name}");
        assert!(!salvaged.info().damaged, "{name}");
    }
}

/// A file that claims to be compressed, but whose description is lost, looks empty.
#[test]
fn a_compressed_file_without_its_description_is_not_empty() {
    let mut image = fixture("hfs-compressed.img");
    let name = wide("com.apple.decmpfs");
    let places = image.windows(name.len()).enumerate();
    let places: Vec<usize> = places.filter(|(_, p)| *p == name).map(|(i, _)| i).collect();
    for at in places {
        put(&mut image, at, &wide("x"));
    }
    let contents = contents(&mut open(image, "x.dmg").unwrap());
    assert!(contents["comp.bin"].is_err());
    assert!(contents["plain.bin"].is_ok());
}

/// Neither memory nor time may depend on lengths that nothing stands behind.
#[test]
fn a_compressed_file_of_an_impossible_length() {
    let mut image = fixture("hfs-compressed.img");
    let record = record_of(&image, "comp.bin", 2);
    let fork = record + 168;
    put(&mut image, fork, &(1u64 << 46).to_be_bytes());
    for extent in 0..8 {
        put(
            &mut image,
            fork + 16 + 8 * extent,
            &[0, 0, 0, 9, 0xff, 0xff, 0xff, 0xff],
        );
    }
    let header = find(&image, b"fpmc");
    put(&mut image, header + 4, &8u32.to_le_bytes());
    put(&mut image, header + 8, &(1u64 << 55).to_le_bytes());
    let mut archive = open(image, "x.dmg").unwrap();
    let mut read = |entry: &Entry, data: &mut dyn Read| {
        if entry.path == "comp.bin" {
            assert!(data.read(&mut [0; 100]).is_err());
        }
        Ok(Flow::Continue)
    };
    let reader = archive.reader();
    reader
        .read_entries(&Selection::All, &Ctx::default(), &mut read)
        .unwrap();
}

/// A table whose nodes are linked in a circle, on a disk that is mostly made up.
#[test]
fn a_circle_in_a_table_of_a_huge_disk() {
    let mut image = fixture("hfs-plus.img");
    let len = image.len() as u64;
    let block_len = u64::from(u32::from_be_bytes(
        image[1024 + 40..][..4].try_into().unwrap(),
    ));
    // The table of extents: a header and an empty leaf that follows itself.
    let node_len = 4096u64;
    let mut table = vec![0; 2 * node_len as usize];
    table[8] = 1;
    put(&mut table, 24, &1u32.to_be_bytes());
    put(&mut table, 32, &(node_len as u16).to_be_bytes());
    put(&mut table, node_len as usize, &1u32.to_be_bytes());
    table[node_len as usize + 8] = 0xff;
    let blocks = u32::MAX / 2;
    put(
        &mut image,
        1024 + 192,
        &(u64::from(blocks) * block_len).to_be_bytes(),
    );
    let extent = [(len / block_len) as u32, blocks].map(u32::to_be_bytes);
    put(&mut image, 1024 + 192 + 16, &extent.concat());
    image.extend(table);
    let zeros = u64::from(blocks) * block_len * 2;
    let stored = image.len() as u64;
    let pieces = [
        Piece::Data { at: 0, len: stored },
        Piece::Zeros { len: zeros },
    ];
    let disk: SharedSource = Arc::new(Extents::new(Arc::new(image), pieces).unwrap());
    for options in [OpenOptions::default(), lenient()] {
        let start = Instant::now();
        let input = Input::from_source(Arc::clone(&disk), "x.dmg");
        let result = engine().open_input(input, &options, &Ctx::default());
        assert_eq!(result.is_ok(), options.lenient);
        assert!(start.elapsed() < Duration::from_secs(20));
    }
}

#[test]
fn partitions_at_the_same_place_are_not_read_again_and_again() {
    let volume = fixture("hfs-plus.img");
    const COUNT: usize = 4000;
    let start = (COUNT + 1) * 512;
    let mut disk = vec![0; start];
    for (number, block) in disk.chunks_mut(512).enumerate().skip(1) {
        let sectors = volume.len() / 512 - number % 8;
        let head = [COUNT, start / 512, sectors].map(|n| (n as u32).to_be_bytes());
        put(block, 0, b"PM");
        put(block, 4, &head.concat());
        put(block, 48, b"Apple_HFS");
    }
    disk.extend(volume);
    let error = open(disk, "x.img").map(|_| ()).unwrap_err();
    assert_eq!(error.code(), ErrorCode::Corrupt);
}

/// What a file takes up in the image is not known, and it is not "stored" either.
#[test]
fn packed_images_do_not_claim_that_files_are_stored() {
    let archive = open(udif(&fixture("hfs-plus.img")), "x.dmg").unwrap();
    let entry = archive
        .entries()
        .iter()
        .find(|e| e.path == "top.txt")
        .unwrap();
    assert_eq!(entry.packed_size, None);
    assert_eq!(entry.method.as_deref(), Some("bzip2"));
}

/// The checksum of a block of APFS.
fn seal(block: &mut [u8]) {
    const M: u64 = 0xffff_ffff;
    let (mut a, mut b) = (0u64, 0u64);
    for word in block[8..].chunks(4) {
        a = (a + u64::from(u32::from_le_bytes(word.try_into().unwrap()))) % M;
        b = (b + a) % M;
    }
    let low = M - (a + b) % M;
    let high = M - (a + low) % M;
    block[..8].copy_from_slice(&(high << 32 | low).to_le_bytes());
}

/// Nothing gets past the checksums by accident, but somebody can make them match.
#[test]
fn hostile_tables_of_apfs() {
    const BLOCK: usize = 4096;
    let engine = engine();
    for name in ["apfs.img", "apfs-compressed.img"] {
        let image = fixture(name);
        let is_sealed = |block: &[u8]| {
            let mut copy = block.to_vec();
            seal(&mut copy);
            copy == block && block.iter().any(|byte| *byte != 0)
        };
        let blocks: Vec<usize> = (0..image.len() / BLOCK)
            .filter(|number| is_sealed(&image[number * BLOCK..][..BLOCK]))
            .collect();
        assert!(blocks.len() > 5);
        for i in 0..400 {
            let mut hostile = image.clone();
            // The damage is anywhere in the block, so try a few of them at once.
            for turn in 0..3 {
                let number = blocks[(i * 7 + turn * 3) % blocks.len()];
                let block = &mut hostile[number * BLOCK..][..BLOCK];
                let mut damaged = testing::damaged(block, (i * 3 + turn) as u64);
                damaged.resize(BLOCK, 0);
                seal(&mut damaged);
                block.copy_from_slice(&damaged);
            }
            for options in [OpenOptions::default(), lenient()] {
                let input = Input::from_source(Arc::new(hostile.clone()), "x.dmg");
                if let Ok(mut archive) = engine.open_input(input, &options, &Ctx::default()) {
                    contents_up_to(&mut archive, 1 << 20);
                }
            }
        }
    }
}

/// Read the beginning of all files.
fn contents_up_to(archive: &mut Archive, len: u64) {
    let mut read = |_: &Entry, data: &mut dyn Read| {
        let _ = std::io::copy(&mut data.take(len), &mut std::io::sink());
        Ok(Flow::Continue)
    };
    let reader = archive.reader();
    let _ = reader.read_entries(&Selection::All, &Ctx::default(), &mut read);
}
