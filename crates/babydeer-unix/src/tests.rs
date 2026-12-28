//! Tests of whole archives, through the engine.

use std::{
    io::{Read, Write},
    sync::Arc,
};

use babydeer_core::{
    Archive, Ctx, Engine, Entry, Error, ErrorCode, Limits, Result,
    format::{Input, OpenOptions},
    reader::{Flow, Selection},
    testing::{Conformance, Rng, mutate},
};

use crate::handlers;

mod damage;
mod packages;
mod tar;

pub(crate) fn engine() -> Engine {
    Engine::new(handlers())
}

fn conformance(id: &str) -> Conformance {
    Conformance::with_engine(engine(), id)
}

/// Aspects of the suite. Archives of tar are nearly the same with any compression, and the
/// methods are the same with and without tar, so that the slow ones do not have to go through
/// everything.
macro_rules! conforms {
    ($($module:ident = $id:literal: $($aspect:ident $(($arg:expr))?),+;)+) => {$(
        mod $module {
            $(
                #[test]
                fn $aspect() {
                    super::conformance($id).$aspect($($arg)?);
                }
            )+
        }
    )+};
}

conforms! {
    tar_plain = "tar": all(400);
    tar_gz = "tar.gz": all(200);
    tar_bz2 = "tar.bz2": methods_and_levels, many_entries, empty_archive, hostile_input(200);
    tar_xz = "tar.xz": methods_and_levels, editing, empty_archive, hostile_input(200);
    tar_zst = "tar.zst": methods_and_levels, many_entries, cancellation, empty_archive,
        hostile_input(200);
    tar_lz4 = "tar.lz4": all(200);
    tar_lz = "tar.lz": methods_and_levels, empty_archive, hostile_input(200);
    tar_lzma = "tar.lzma": methods_and_levels, empty_archive, hostile_input(200);
    tar_br = "tar.br": methods_and_levels, empty_archive, hostile_input(100);
    tar_z = "tar.z": methods_and_levels, many_entries, empty_archive, hostile_input(200);
    gz = "gz": all(200);
    bz2 = "bz2": all(200);
    xz = "xz": volumes, unknown_sizes, unreadable_input, concurrent_readers, same_output,
        hostile_input(200);
    zst = "zst": volumes, unknown_sizes, unreadable_input, raw_copies, concurrent_readers,
        same_output, hostile_input(200);
    lz4 = "lz4": all(200);
    lz = "lz": volumes, unknown_sizes, unreadable_input, concurrent_readers, same_output,
        cancellation, hostile_input(200);
    lzma = "lzma": volumes, unknown_sizes, unreadable_input, concurrent_readers, same_output,
        hostile_input(200);
    br = "br": volumes, unknown_sizes, unreadable_input, raw_copies, concurrent_readers,
        same_output, cancellation, hostile_input(100);
    z = "z": all(200);
}

/// Open data as if it were a file with this name.
pub(crate) fn open_with(data: Vec<u8>, name: &str, options: &OpenOptions) -> Result<Archive> {
    let input = Input::from_source(Arc::new(data), name);
    engine().open_input(input, options, &Ctx::default())
}

pub(crate) fn open(data: Vec<u8>, name: &str) -> Result<Archive> {
    open_with(data, name, &OpenOptions::default())
}

/// The content of all entries, or what is wrong with them.
pub(crate) fn read_all(archive: &mut Archive) -> Vec<(String, Result<Vec<u8>>)> {
    let mut found = Vec::new();
    let mut sink = |entry: &Entry, data: &mut dyn Read| {
        let mut content = Vec::new();
        let result = data.read_to_end(&mut content);
        let result = result.map(|_| content).map_err(Error::from);
        found.push((entry.path.clone(), result));
        Ok(Flow::Continue)
    };
    archive
        .read_entries(&Selection::All, &Ctx::default(), &mut sink)
        .unwrap();
    found
}

/// Pack a single file and return the result.
fn pack(id: &str, name: &str, content: &[u8], level: u8, threads: usize) -> Vec<u8> {
    use babydeer_core::{
        Metadata,
        writer::{CreateOptions, EntryData, NewEntry},
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("packed");
    let ctx = Ctx::builder().threads(threads).build();
    let options = CreateOptions {
        level,
        ..CreateOptions::default()
    };
    let mut writer = engine()
        .create(&path, Some(id), &options, false, &ctx)
        .unwrap();
    let entry = NewEntry {
        path: name.to_owned(),
        meta: Metadata::default(),
        data: EntryData::Bytes(content.to_vec()),
    };
    writer.add(entry, &ctx).unwrap();
    writer.finish(&ctx).unwrap();
    std::fs::read(path).unwrap()
}

const SINGLE: [&str; 9] = ["gz", "bz2", "xz", "zst", "lz4", "lz", "lzma", "br", "z"];

#[test]
fn single_files_come_back() {
    let long = Rng(1).text(300_000);
    for id in SINGLE {
        // Brotli takes a lot of time.
        let len = if id == "br" { 50_000 } else { long.len() };
        for content in [&b""[..], b"x", &long[..len]] {
            for level in [0, 1, 5, 9] {
                let packed = pack(id, "folder/name.txt", content, level, 4);
                let mut archive = open(packed, &format!("other.{id}")).unwrap();
                assert_eq!(archive.format().id, id);
                // Only gzip stores the name.
                let name = if id == "gz" { "name.txt" } else { "other" };
                let [(path, data)] = &read_all(&mut archive)[..] else {
                    panic!("{id} contains one file");
                };
                assert_eq!(path, name);
                assert!(data.as_ref().unwrap() == content, "{id} at level {level}");
            }
        }
    }
}

#[test]
fn the_number_of_threads_does_not_show() {
    let content = Rng(2).text(9_000_000);
    for id in SINGLE {
        let one = pack(id, "x", &content, 2, 1);
        assert!(pack(id, "x", &content, 2, 3) == one, "{id}");
    }
}

#[test]
fn damaged_single_files_do_no_harm() {
    let content = Rng(3).text(20_000);
    for id in SINGLE {
        let packed = pack(id, "x", &content, 5, 1);
        mutate(&engine(), &packed, &format!("x.{id}"), 200);
        // A checksum or the decoder notices any damage in the middle.
        for damage in [1, 0x80] {
            let mut bad = packed.clone();
            bad[packed.len() / 2] ^= damage;
            let mut archive = open(bad, &format!("x.{id}")).unwrap();
            let result = read_all(&mut archive).remove(0).1;
            // These have no checksum.
            if matches!(id, "br" | "z") && result.is_ok() {
                continue;
            }
            let error = result.unwrap_err();
            // Wrong lengths in Brotli data may lead beyond its end.
            assert!(
                matches!(
                    error.code(),
                    ErrorCode::Corrupt | ErrorCode::ChecksumMismatch
                ) || id == "br" && error.code() == ErrorCode::Truncated,
                "{id}: {error:?}"
            );
        }
        // Nothing marks the end here.
        if id == "z" {
            continue;
        }
        let name = format!("x.{id}");
        let mut archive = open(packed[..packed.len() - 1].to_vec(), &name).unwrap();
        let error = read_all(&mut archive).remove(0).1.unwrap_err();
        assert_eq!(error.code(), ErrorCode::Truncated, "{id}: {error:?}");
    }
}

/// A member as the program bgzip makes it. It says how long it is.
fn block(content: &[u8]) -> Vec<u8> {
    let pack = |len: u16| {
        let extra = [&b"BC\x02\0"[..], &len.to_le_bytes()].concat();
        let writer = flate2::GzBuilder::new().extra(extra);
        let mut writer = writer.write(Vec::new(), flate2::Compression::fast());
        writer.write_all(content).unwrap();
        writer.finish().unwrap()
    };
    let len = pack(0).len() - 1;
    pack(len.try_into().unwrap())
}

/// The content of a single file, unpacked with this many threads.
fn content_with(threads: usize, packed: &[u8], name: &str) -> Result<Vec<u8>> {
    let ctx = Ctx::builder().threads(threads).build();
    let input = Input::from_source(Arc::new(packed.to_vec()), name);
    let mut archive = engine().open_input(input, &OpenOptions::default(), &ctx)?;
    read_all(&mut archive).remove(0).1
}

#[test]
fn blocks_of_bgzip_belong_together() {
    let content = Rng(5).text(1_500_000);
    let mut packed: Vec<u8> = content.chunks(60_000).flat_map(block).collect();
    packed.extend(block(b""));
    packed.extend(pack("gz", "x", b"made by another program", 5, 1));
    let expected = [&content[..], b"made by another program"].concat();
    for threads in [1, 4] {
        let found = content_with(threads, &packed, "x.gz").unwrap();
        assert!(found == expected, "{threads} threads");
    }
}

#[test]
fn blocks_of_bgzip_are_what_they_seem() {
    let good = block(b"content");
    // Without a limit, a few megabytes would fill the memory.
    let large = block(&vec![0; 100_000]);
    let mut short = good.clone();
    short[16] -= 1;
    let mut long = [&good[..], b"?"].concat();
    long[16] += 1;
    for bad in [large, short, long] {
        let packed = [&good[..], &bad, &good].concat();
        for threads in [1, 4] {
            let error = content_with(threads, &packed, "x.gz").unwrap_err();
            let is_damage = matches!(error.code(), ErrorCode::Corrupt | ErrorCode::Truncated);
            assert!(is_damage, "{threads} threads: {error}");
        }
    }
}

#[test]
fn names_in_gzip_headers_can_be_in_any_encoding() {
    // The second byte of the first character is that of a backslash.
    let names: [(&str, &[u8], &str); 3] = [
        ("ja-JP", b"\x95\x5c.txt", "表.txt"),
        ("zh-TW", b"C:\\\xb3\x5c\\\xa5\x5c.txt", "功.txt"),
        ("ko-KR", b"/home/\xc7\xd1\xb1\xdb.txt", "한글.txt"),
    ];
    for (locale, stored, expected) in names {
        let writer = flate2::GzBuilder::new().filename(stored);
        let mut writer = writer.write(Vec::new(), flate2::Compression::fast());
        writer.write_all(b"content").unwrap();
        let options = OpenOptions {
            locale: Some(locale.to_owned()),
            ..OpenOptions::default()
        };
        let archive = open_with(writer.finish().unwrap(), "x.gz", &options).unwrap();
        assert_eq!(archive.entries()[0].path, expected);
    }
}

#[test]
fn times_that_gzip_cannot_store_are_mentioned() {
    use babydeer_core::{
        Metadata, time,
        writer::{CreateOptions, EntryData, NewEntry},
    };
    for (seconds, codes) in [
        (1, &[][..]),
        (-1, &["time_changed"]),
        (1 << 32, &["time_changed"]),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Ctx::default();
        let mut writer = engine()
            .create(
                dir.path().join("a.gz"),
                Some("gz"),
                &CreateOptions::default(),
                false,
                &ctx,
            )
            .unwrap();
        let entry = NewEntry {
            path: "a".to_owned(),
            meta: Metadata {
                modified: time::from_unix(seconds),
                ..Metadata::default()
            },
            data: EntryData::Bytes(b"content".to_vec()),
        };
        writer.add(entry, &ctx).unwrap();
        writer.finish(&ctx).unwrap();
        let found: Vec<_> = ctx.warnings().iter().map(|w| w.code).collect();
        assert_eq!(found, codes, "{seconds}");
    }
}

#[test]
fn the_smallest_dictionaries_work() {
    use babydeer_core::{
        Metadata,
        writer::{CreateOptions, EntryData, NewEntry},
    };
    // Packing this makes it larger, which is where encoders need more room.
    let content = Rng(15).bytes(200_000);
    let dir = tempfile::tempdir().unwrap();
    for (id, size) in [("xz", "64K"), ("lz", "4K"), ("lzma", "4K")] {
        let path = dir.path().join("packed");
        let options = CreateOptions {
            extra: [("dictionary".to_owned(), size.to_owned())].into(),
            ..CreateOptions::default()
        };
        let ctx = Ctx::default();
        let mut writer = engine()
            .create(&path, Some(id), &options, true, &ctx)
            .unwrap();
        let entry = NewEntry {
            path: "a".to_owned(),
            meta: Metadata::default(),
            data: EntryData::Bytes(content.clone()),
        };
        writer.add(entry, &ctx).unwrap();
        writer.finish(&ctx).unwrap();
        let mut archive = open(std::fs::read(&path).unwrap(), "a").unwrap();
        assert!(
            read_all(&mut archive).remove(0).1.unwrap() == content,
            "{id}"
        );
    }
}
