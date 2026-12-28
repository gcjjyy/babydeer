//! XAR archives and the packages made of them.

use std::{collections::BTreeMap, io::Read, io::Write, path::Path, sync::Arc};

use babydeer_core::{
    Archive, Ctx, Engine, Entry, EntryKind, ErrorCode, Limits, Result,
    format::{Input, OpenOptions},
    reader::{Flow, Selection},
    testing,
};
use flate2::{Compression, write::ZlibEncoder};
use sha1::{Digest, Sha1};

const ALL: [&str; 6] = ["gzip", "bzip2", "lzma", "xz", "none", "md5"];

fn engine() -> Engine {
    Engine::new(babydeer_packages::handlers())
}

/// An archive made by another program, see the README there.
fn fixture(name: &str) -> Vec<u8> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/xar");
    std::fs::read(folder.join(format!("{name}.xar"))).unwrap()
}

fn open(data: Vec<u8>, lenient: bool) -> Result<Archive> {
    open_within(data, lenient, &Ctx::default())
}

fn open_within(data: Vec<u8>, lenient: bool, ctx: &Ctx) -> Result<Archive> {
    let options = OpenOptions {
        lenient,
        ..OpenOptions::default()
    };
    engine().open_input(Input::from_source(Arc::new(data), "x.xar"), &options, ctx)
}

fn contents(archive: &mut Archive) -> BTreeMap<String, Result<Vec<u8>>> {
    let mut contents = BTreeMap::new();
    let mut sink = |entry: &Entry, data: &mut dyn Read| {
        let mut content = Vec::new();
        let result = data.read_to_end(&mut content);
        if entry.is_file() {
            let result = result.map(|_| content).map_err(Into::into);
            contents.insert(entry.path.clone(), result);
        }
        Ok(Flow::Continue)
    };
    let reader = archive.reader();
    reader
        .read_entries(&Selection::All, &Ctx::default(), &mut sink)
        .unwrap();
    contents
}

/// An archive with this list of files.
fn xar(files: &str, heap: &[u8]) -> Vec<u8> {
    let toc = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><xar><toc><checksum style=\"sha1\">\
         <offset>0</offset><size>20</size></checksum>{files}</toc></xar>"
    );
    xar_of(&toc, heap)
}

fn xar_of(toc: &str, heap: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(toc.as_bytes()).unwrap();
    let packed = encoder.finish().unwrap();
    let mut data = b"xar!\0\x1c\0\x01".to_vec();
    data.extend((packed.len() as u64).to_be_bytes());
    data.extend((toc.len() as u64).to_be_bytes());
    data.extend(1u32.to_be_bytes());
    data.extend(&packed);
    data.extend(Sha1::digest(&packed));
    data.extend(heap);
    data
}

#[test]
fn every_encoding() {
    let numbers: String = (1..=3000).map(|number| format!("{number}\n")).collect();
    for name in ALL {
        let mut archive = open(fixture(name), false).unwrap();
        assert_eq!(archive.info().format, "xar");
        let entry = |path: &str| {
            let mut entries = archive.entries().iter();
            entries.find(|e| e.path == path).unwrap().clone()
        };
        assert_eq!(entry("folder").meta.unix_mode, Some(0o750));
        assert_eq!(entry("folder/deep").meta.kind, EntryKind::Directory);
        let target = |path: &str| match entry(path).meta.kind {
            EntryKind::Symlink { target } | EntryKind::Hardlink { target } => target,
            other => panic!("{other:?}"),
        };
        assert_eq!(target("link"), "top.txt");
        assert_eq!(target("folder/numbers.txt"), "again.txt");
        let top = entry("top.txt");
        assert_eq!(top.size, Some(4));
        assert_eq!((top.meta.uid, top.meta.gid), (Some(501), Some(20)));
        assert_eq!(top.meta.user.as_deref(), Some("user"));
        assert_eq!(top.meta.group.as_deref(), Some("staff"));
        let modified = top.meta.modified.unwrap().to_string();
        assert_eq!(modified, "2024-05-06T07:08:10Z");

        let contents = contents(&mut archive);
        assert_eq!(contents.len(), 5, "{name}");
        let content = |path: &str| contents[path].as_deref().unwrap();
        assert!(content("again.txt") == numbers.as_bytes(), "{name}");
        assert_eq!(content("a & <b>.txt"), b"a & b\n");
        assert_eq!(content("한글.txt"), b"k");
        assert_eq!(content("empty"), b"");
    }
}

#[test]
fn every_wrong_byte_is_noticed() {
    for name in ["gzip", "none"] {
        let data = fixture(name);
        for at in (0..data.len()).step_by(61) {
            let mut damaged = data.clone();
            damaged[at] ^= 0x10;
            let Ok(mut archive) = open(damaged, false) else {
                continue;
            };
            // Only the kind of the first checksum is there twice.
            let is_known = (24..28).contains(&at);
            let contents = contents(&mut archive);
            assert!(
                is_known || contents.values().any(Result::is_err),
                "{name} {at}"
            );
        }
    }
}

#[test]
fn what_is_left_of_a_cut_archive() {
    let data = fixture("none");
    let cut = data[..data.len() - 8000].to_vec();
    let mut archive = open(cut, false).unwrap();
    let contents = contents(&mut archive);
    assert!(contents.values().any(Result::is_err));
    assert!(contents.values().any(Result::is_ok));

    // Within the list of files.
    let cut = data[..400].to_vec();
    assert_eq!(open(cut, false).unwrap_err().code(), ErrorCode::Truncated);
}

#[test]
fn an_unknown_encoding_is_named() {
    let file = "<file id=\"1\"><name>x</name><type>file</type><data><offset>20</offset>\
                <length>3</length><size>3</size><encoding style=\"application/x-new\"/>\
                </data></file>";
    let mut archive = open(xar(file, b"abc"), false).unwrap();
    let contents = contents(&mut archive);
    let error = contents["x"].as_ref().unwrap_err();
    assert_eq!(error.code(), ErrorCode::UnsupportedMethod);
    assert!(error.message().contains("application/x-new"));
}

/// Attributes and signatures have elements with the same names as those of files.
#[test]
fn only_what_belongs_to_a_file_counts() {
    let file = "<file id=\"1\"><name enctype=\"base64\">w6Q=</name><type>file</type>\
                <ea id=\"0\"><name>com.apple.x</name><offset>0</offset><size>9</size></ea>\
                <FinderCreateTime><time>1970-01-01T00:00:00</time></FinderCreateTime>\
                <data><offset>20</offset><length>3</length><size>3</size></data></file>\
                <file id=\"2\"><name>later</name><type link=\"1\">hardlink</type></file>";
    let mut archive = open(xar(file, b"abc"), false).unwrap();
    let paths: Vec<_> = archive.entries().iter().map(|e| e.path.clone()).collect();
    assert_eq!(paths, ["ä", "later"]);
    assert_eq!(contents(&mut archive)["ä"].as_deref().unwrap(), b"abc");
}

/// Such files must not come out empty.
#[test]
fn a_hard_link_to_nothing_is_no_empty_file() {
    for target in ["7", "2", "1", "3"] {
        let files = format!(
            "<file id=\"1\"><name>folder</name><type>directory</type></file>\
             <file id=\"2\"><name>a</name><type link=\"{target}\">hardlink</type></file>\
             <file id=\"3\"><name>b</name><type link=\"7\">hardlink</type></file>"
        );
        let mut archive = open(xar(&files, b""), false).unwrap();
        let contents = contents(&mut archive);
        assert!(contents["b"].is_err(), "{target}");
        // A file that refers to itself has its own data, namely none.
        assert_eq!(contents["a"].is_err(), target != "2", "{target}");
    }
}

#[test]
fn a_list_that_ends_too_early_is_noticed() {
    let empty = open(xar("", b""), false).unwrap();
    assert!(empty.entries().is_empty());
    let toc = "<xar><toc><file id=\"1\"><name>x</name></file><file id=\"2\"><name>y</name>";
    let error = open(xar_of(toc, b""), false).map(|_| ()).unwrap_err();
    assert_eq!(error.code(), ErrorCode::Corrupt);
    let archive = open(xar_of(toc, b""), true).unwrap();
    assert_eq!((archive.entries().len(), archive.info().damaged), (2, true));
}

#[test]
fn absurd_numbers_and_depths() {
    let mut data = fixture("gzip");
    data[16..24].copy_from_slice(&u64::MAX.to_be_bytes());
    assert_eq!(open(data, true).unwrap_err().code(), ErrorCode::Corrupt);

    let far = "<file id=\"1\"><name>x</name><type>file</type><data><offset>18446744073709551615\
               </offset><length>18446744073709551615</length><size>5</size></data></file>";
    let mut archive = open(xar(far, b""), false).unwrap();
    assert!(contents(&mut archive)["x"].is_err());

    let deep = "<file><name>a</name>".repeat(100_000);
    assert_eq!(
        open(xar(&deep, b""), false).unwrap_err().code(),
        ErrorCode::Corrupt
    );
    let archive = open(xar(&deep, b""), true).unwrap();
    assert!(archive.info().damaged);

    let limits = Limits {
        max_entries: Some(5),
        ..Limits::default()
    };
    let ctx = Ctx::builder().limits(limits).build();
    let error = open_within(fixture("gzip"), true, &ctx).unwrap_err();
    assert_eq!(error.code(), ErrorCode::LimitExceeded);
}

#[test]
fn damaged_archives_do_no_harm() {
    for name in ALL {
        testing::mutate(&engine(), &fixture(name), "x.xar", 300);
    }
    // Damage behind the compression.
    let text = "<file id=\"1\"><name>x</name><type>file</type><data><offset>20</offset>\
                <length>3</length><size>3</size></data></file>";
    for at in 0..text.len() {
        for byte in [b'<', b'>', b'&', b'/', b'"', 0, b'9'] {
            let mut damaged = text.as_bytes().to_vec();
            damaged[at] = byte;
            let damaged = xar(&String::from_utf8(damaged).unwrap(), b"abc");
            if let Ok(mut archive) = open(damaged, at % 2 == 0) {
                contents(&mut archive);
            }
        }
    }
}
