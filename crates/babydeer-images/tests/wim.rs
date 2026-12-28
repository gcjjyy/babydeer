//! Images of Windows made by wimlib.

mod common;

use std::path::{Path, PathBuf};

use babydeer_core::{
    Archive, Ctx, EntryKind, ErrorCode, Limits, format::OpenOptions, testing::mutate,
    time::from_unix,
};
use common::{contents, engine, listing, open, open_with};

const ALL: [&str; 4] = ["xpress.wim", "lzx.wim", "lzms.wim", "solid.esd"];

fn path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/wim")
        .join(name)
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(path(name)).unwrap()
}

fn open_path(path: &Path) -> (Archive, Ctx) {
    let ctx = Ctx::default();
    let archive = engine().open(path, &OpenOptions::default(), &ctx).unwrap();
    (archive, ctx)
}

fn text() -> Vec<u8> {
    let line = |i: u32| format!("{} green bottles\n", i * 7919 % 997);
    (0..2100).map(line).collect::<String>().into_bytes()
}

/// Calls of the same function from many places.
fn code() -> Vec<u8> {
    let mut code = Vec::new();
    while code.len() < 3000 {
        let at = code.len() as i32;
        code.push(0xe8);
        code.extend((9000 - at - 5).to_le_bytes());
        code.extend([(at / 7 % 5) as u8, 0x90]);
    }
    code
}

fn table() -> Vec<u8> {
    let row = |i: u32| {
        [
            &(i as u16 * 3).to_le_bytes()[..],
            &(1000 + i * i).to_le_bytes(),
        ]
        .concat()
    };
    (0..700).flat_map(row).collect()
}

#[test]
fn all_methods() {
    for name in ALL {
        let mut archive = open(fixture(name), name).unwrap();
        let expected = [
            "code.bin",
            "empty.txt",
            "link -> 폴더/작은 파일.txt",
            "table.bin",
            "text.txt",
            "폴더/",
            "폴더/empty/",
            "폴더/same.bin = code.bin",
            "폴더/작은 파일.txt",
        ];
        let mut found = listing(&archive);
        found.sort();
        assert_eq!(found, expected, "{name}");
        let contents = contents(&mut archive);
        let content = |path: &str| contents[path].as_ref().unwrap();
        assert!(*content("text.txt") == text(), "{name}");
        assert!(*content("code.bin") == code(), "{name}");
        assert!(*content("table.bin") == table(), "{name}");
        assert_eq!(content("empty.txt").len(), 0);
        assert_eq!(content("폴더/작은 파일.txt"), "작은 파일\n".as_bytes());
    }
}

#[test]
fn what_is_known_about_files() {
    let archive = open(fixture("xpress.wim"), "x.wim").unwrap();
    let info = archive.info();
    assert_eq!(info.variant.as_deref(), Some("WIM 1.13, XPRESS"));
    assert_eq!(info.comment.as_deref(), Some("1. Bottles: Ten & more"));
    assert!(!info.solid);

    let archive = open(fixture("lzx.wim"), "x.wim").unwrap();
    let mut entries = archive.entries().iter();
    let entry = entries.find(|entry| entry.path == "code.bin").unwrap();
    assert_eq!(entry.size, Some(code().len() as u64));
    assert!(entry.packed_size < entry.size);
    assert_eq!(entry.method.as_deref(), Some("LZX"));
    assert_eq!(entry.meta.modified, from_unix(1_714_980_000));
    assert_eq!(entry.meta.unix_mode, Some(0o755));
    assert!(entry.meta.uid.is_some());

    let archive = open(fixture("solid.esd"), "x.esd").unwrap();
    assert!(archive.info().solid);
    assert_eq!(archive.info().variant.as_deref(), Some("ESD, LZMS"));
    let mut entries = archive.entries().iter();
    let entry = entries.find(|entry| entry.path == "text.txt").unwrap();
    assert_eq!(entry.packed_size, None);
}

#[test]
fn a_split_image_with_two_images() {
    let folder = tempfile::tempdir().unwrap();
    for name in ["parts.swm", "parts2.swm"] {
        let (mut archive, _) = open_path(&path(name));
        assert_eq!(archive.info().volumes.len(), 2);
        let contents = contents(&mut archive);
        assert!(contents.values().all(|content| content.is_ok()));
        assert!(*contents["1 src/text.txt"].as_ref().unwrap() == text());
        assert!(*contents["2 Folder/same.bin"].as_ref().unwrap() == code());
        std::fs::write(folder.path().join(name), fixture(name)).unwrap();
    }

    std::fs::remove_file(folder.path().join("parts2.swm")).unwrap();
    let (mut archive, ctx) = open_path(&folder.path().join("parts.swm"));
    assert_eq!(ctx.warnings()[0].code, "missing_volume");
    let contents = contents(&mut archive);
    let errors: Vec<_> = contents.values().filter_map(|c| c.as_ref().err()).collect();
    assert!(!errors.is_empty() && errors.len() < contents.len());
    for error in errors {
        assert_eq!(error.code(), ErrorCode::MissingVolume);
        assert!(error.message().contains("parts2.swm"));
    }

    let first = folder.path().join("parts.swm");
    std::fs::rename(&first, folder.path().join("other.swm")).unwrap();
    let second = folder.path().join("parts2.swm");
    std::fs::write(&second, fixture("parts2.swm")).unwrap();
    let error = engine().open(&second, &OpenOptions::default(), &Ctx::default());
    let error = error.err().unwrap();
    assert_eq!(error.code(), ErrorCode::MissingVolume);
    assert_eq!(error.path(), Some(&*first));
}

#[test]
fn damage_is_noticed() {
    // The contents of the files come first.
    let mut image = fixture("xpress.wim");
    image[250] ^= 1;
    let mut archive = open(image, "x.wim").unwrap();
    let contents = contents(&mut archive);
    let errors: Vec<_> = contents.values().filter_map(|c| c.as_ref().err()).collect();
    assert_eq!(errors.len(), 1);

    let mut image = fixture("lzx.wim");
    let old = image.clone();
    image[12..16].copy_from_slice(&0x0001_0b00u32.to_le_bytes());
    let error = open(image, "x.wim").err().unwrap();
    assert_eq!(error.code(), ErrorCode::UnsupportedFormat);
    let error = open(old[..old.len() / 2].to_vec(), "x.wim").err().unwrap();
    assert_eq!(error.code(), ErrorCode::Truncated);
}

#[test]
fn a_damaged_link_is_an_unreadable_file() {
    let mut image = fixture("xpress.wim");
    let name: Vec<u8> = "파일".encode_utf16().flat_map(u16::to_le_bytes).collect();
    let at = image.windows(name.len()).position(|part| part == name);
    image[at.unwrap()] ^= 1;
    let mut archive = open(image, "x.wim").unwrap();
    let contents = contents(&mut archive);
    let error = contents["link"].as_ref().unwrap_err();
    assert_eq!(error.code(), ErrorCode::ChecksumMismatch);
}

#[test]
fn memory_is_limited() {
    let limits = Limits {
        max_decoder_memory: Some(20 << 10),
        ..Limits::default()
    };
    let ctx = Ctx::builder().limits(limits).build();
    // The target of the link is in the solid block.
    let result = engine().open(path("solid.esd"), &OpenOptions::default(), &ctx);
    assert_eq!(result.err().unwrap().code(), ErrorCode::LimitExceeded);
}

/// An image without compression, piece by piece.
struct Builder {
    data: Vec<u8>,
    table: Vec<u8>,
}

const FILES: u8 = 2;
const PACKED: u8 = 4;
const SOLID: u8 = 0x10;

impl Builder {
    fn new() -> Self {
        Builder {
            data: vec![0; 208],
            table: Vec::new(),
        }
    }

    /// Append data, and tell where it is.
    fn put(&mut self, data: &[u8]) -> (u64, u64) {
        let at = self.data.len() as u64;
        self.data.extend(data);
        (at, data.len() as u64)
    }

    fn describe(&mut self, (at, len): (u64, u64), flags: u8, size: u64, hash: [u8; 20]) {
        self.table
            .extend((len | u64::from(flags) << 56).to_le_bytes());
        self.table.extend(at.to_le_bytes());
        self.table.extend(size.to_le_bytes());
        self.table.extend([1, 0, 1, 0, 0, 0]);
        self.table.extend(hash);
    }

    fn finish(mut self, chunk_len: u32) -> Vec<u8> {
        let table = std::mem::take(&mut self.table);
        let (at, len) = self.put(&table);
        self.data[..8].copy_from_slice(b"MSWIM\0\0\0");
        let numbers = [208, 0x10d00, 0x8_0002, chunk_len];
        self.data[8..24].copy_from_slice(&numbers.map(u32::to_le_bytes).concat());
        self.data[40..48].copy_from_slice(&[1, 0, 1, 0, 1, 0, 0, 0]);
        self.data[48..72].copy_from_slice(&[len, at, len].map(u64::to_le_bytes).concat());
        self.data
    }
}

const FOLDER: u32 = 0x10;
const LINK: u32 = 0x400;

/// A list of files, given by name, attributes, position of the files in it, and hash.
fn list(files: &[(&str, u32, u64, [u8; 20])]) -> Vec<u8> {
    let mut list = vec![8, 0, 0, 0, 0, 0, 0, 0];
    let mut add = |(name, attributes, children, hash): (&str, u32, u64, [u8; 20])| {
        let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut record = vec![0; 102];
        record[8..12].copy_from_slice(&attributes.to_le_bytes());
        record[16..24].copy_from_slice(&children.to_le_bytes());
        record[64..84].copy_from_slice(&hash);
        if attributes & LINK != 0 {
            record[88..92].copy_from_slice(&0xa000_000cu32.to_le_bytes());
        }
        record[100] = name.len() as u8;
        record.extend(name);
        record.resize((record.len() + 2).next_multiple_of(8), 0);
        let len = record.len() as u64;
        record[..8].copy_from_slice(&len.to_le_bytes());
        list.extend(record);
    };
    add(("", FOLDER, ROOT, [0; 20]));
    files.iter().copied().for_each(&mut add);
    list.extend([0; 8]);
    list
}

/// Where the files of the root folder begin. There is nothing between them and the root.
const ROOT: u64 = 8 + 104;

#[test]
fn empty_folders_can_share_their_end() {
    let files = |end| {
        list(&[
            ("a", FOLDER, end, [0; 20]),
            ("b", FOLDER, end, [0; 20]),
            ("c", FOLDER, 0, [0; 20]),
        ])
    };
    let end = files(0).len() as u64 - 8;
    let mut image = Builder::new();
    let place = image.put(&files(end));
    image.describe(place, FILES, place.1, [0; 20]);
    let archive = open(image.finish(0), "x.wim").unwrap();
    assert_eq!(listing(&archive), ["a/", "b/", "c/"]);
}

#[test]
fn equal_files_are_stored_once() {
    let mut image = Builder::new();
    let place = image.put(&list(&[("a", 0, 0, [1; 20]), ("b", 0, 0, [1; 20])]));
    image.describe(place, FILES, place.1, [0; 20]);
    let place = image.put(b"content");
    image.describe(place, 0, place.1, [1; 20]);
    let archive = open(image.finish(0), "x.wim").unwrap();
    let sizes = archive.entries().iter();
    let sizes: Vec<_> = sizes.map(|entry| (entry.size, entry.packed_size)).collect();
    assert_eq!(sizes, [(Some(7), Some(7)), (Some(7), None)]);
}

/// A small file must not keep the computer busy when it is opened.
#[test]
fn work_that_is_described_more_than_once() {
    // Many images with the same list of files.
    let mut image = Builder::new();
    let place = image.put(&list(&[("a", 0, 0, [0; 20])]));
    for _ in 0..100 {
        image.describe(place, FILES, place.1, [0; 20]);
    }
    let image = image.finish(0);
    let error = open(image.clone(), "x.wim").err().unwrap();
    assert_eq!(error.code(), ErrorCode::Corrupt);
    let lenient = OpenOptions {
        lenient: true,
        ..OpenOptions::default()
    };
    assert!(open_with(image, "x.wim", &lenient).unwrap().info().damaged);

    // Many solid resources with the same chunks.
    let mut image = Builder::new();
    let place = image.put(&list(&[]));
    image.describe(place, FILES, place.1, [0; 20]);
    let mut solid = [1u64 << 20, 1 << 10 | 3 << 32]
        .map(u64::to_le_bytes)
        .concat();
    solid.resize(8 << 10, 0);
    let place = image.put(&solid);
    for _ in 0..100 {
        image.describe(place, SOLID | PACKED, 1 << 32, [0; 20]);
    }
    let error = open(image.finish(0), "x.wim").err().unwrap();
    assert_eq!(error.code(), ErrorCode::Corrupt);
}

#[test]
fn a_target_that_is_too_long() {
    let mut image = Builder::new();
    let place = image.put(&list(&[("link", LINK, 0, [1; 20])]));
    image.describe(place, FILES, place.1, [0; 20]);
    let place = image.put(&[0; 100]);
    // The memory for such a chunk is more than what is allowed.
    image.describe(place, PACKED, 1 << 30, [1; 20]);
    let archive = open(image.finish(1 << 30), "x.wim").unwrap();
    assert_eq!(archive.entries()[0].meta.kind, EntryKind::Special);
}

#[test]
fn hostile_input() {
    for name in ALL {
        mutate(&engine(), &fixture(name), name, 150);
    }
    // Nothing here is packed, so that all damage gets through to the lists.
    let mut image = Builder::new();
    let end = ROOT + 4 * 112;
    let place = image.put(&list(&[
        ("a", 0, 0, [1; 20]),
        ("b", LINK, 0, [2; 20]),
        ("c", FOLDER, end, [0; 20]),
        ("d", 0, 0, [2; 20]),
    ]));
    image.describe(place, FILES, place.1, [0; 20]);
    let place = image.put(b"content");
    image.describe(place, 0, place.1, [1; 20]);
    let place = image.put(&[0, 0, 2, 0, 2, 0, 2, 0, 1, 0, 0, 0, b'x', 0, b'x', 0]);
    image.describe(place, 0, place.1, [2; 20]);
    mutate(&engine(), &image.finish(0), "plain.wim", 1000);
    let options = OpenOptions {
        lenient: true,
        ..OpenOptions::default()
    };
    // Nothing but the first part.
    assert!(open_with(fixture("parts.swm"), "parts.swm", &options).is_ok());
}
