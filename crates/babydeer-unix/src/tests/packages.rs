//! cpio, ar and the packages of Linux distributions, made by other programs.

use babydeer_core::EntryKind;

use super::*;

/// Files made by other programs, see the README there.
macro_rules! sample {
    ($name:literal) => {
        include_bytes!(concat!("../../tests/fixtures/", $name)).to_vec()
    };
}

/// One line for each entry.
fn describe(archive: &Archive) -> Vec<String> {
    let line = |entry: &Entry| {
        let kind = match &entry.meta.kind {
            EntryKind::File => format!("{} bytes", entry.size.unwrap()),
            EntryKind::Directory => "folder".to_owned(),
            EntryKind::Symlink { target } => format!("-> {target}"),
            EntryKind::Hardlink { target } => format!("= {target}"),
            other => format!("{other:?}"),
        };
        let mode = entry.meta.unix_mode.unwrap_or(0);
        format!("{mode:o} {}: {kind}", entry.path)
    };
    archive.entries().iter().map(line).collect()
}

/// The content of the entry with this path.
fn content(archive: &mut Archive, path: &str) -> Vec<u8> {
    let found = read_all(archive);
    let entry = found.into_iter().find(|(found, _)| found == path);
    entry.unwrap_or_else(|| panic!("no {path}")).1.unwrap()
}

fn readme() -> Vec<u8> {
    b"a longer text\n".repeat(9)
}

/// Read some of the entries.
fn read_some(archive: &mut Archive, selection: &Selection) -> Vec<(String, Vec<u8>)> {
    let mut found = Vec::new();
    let mut sink = |entry: &Entry, data: &mut dyn Read| {
        let mut content = Vec::new();
        data.read_to_end(&mut content)?;
        found.push((entry.path.clone(), content));
        Ok(Flow::Continue)
    };
    archive
        .read_entries(selection, &Ctx::default(), &mut sink)
        .unwrap();
    found
}

/// What is in the samples from the first entry on.
const START: [&str; 7] = [
    "755 empty-folder: folder",
    "755 usr: folder",
    "755 usr/bin: folder",
    "755 usr/bin/hello: 6 bytes",
    "777 usr/bin/link: -> ../share/doc/readme",
    "755 usr/share: folder",
    "755 usr/share/doc: folder",
];
/// What is in them at the end.
const END: [&str; 3] = [
    "644 usr/share/pipe: Special",
    "755 usr/share/한글: folder",
    "644 usr/share/한글/파일: 1 bytes",
];

#[test]
fn all_forms_of_cpio() {
    // The names of one file. Names without content are held back until it is there, those of
    // empty files until the end.
    let names = |first: &str| {
        ["readme", "same", "third"].map(|name| match name == first {
            true => format!("644 usr/share/doc/{name}: 126 bytes"),
            false => format!("644 usr/share/doc/{name}: = usr/share/doc/{first}"),
        })
    };
    let empty = [
        "644 usr/share/doc/empty: 0 bytes",
        "644 usr/share/doc/empty2: = usr/share/doc/empty",
    ];
    let little = sample!("cpio/bin.cpio");
    let big = big_endian(&little);
    for (data, variant, first) in [
        // The content comes with the last name here,
        (sample!("cpio/newc.cpio"), "newc", "third"),
        (sample!("cpio/bsd-newc.cpio"), "newc", "third"),
        (sample!("cpio/crc.cpio"), "crc", "third"),
        // and with all of them here.
        (sample!("cpio/odc.cpio"), "odc", "readme"),
        (little, "bin, little-endian", "readme"),
        (big, "bin, big-endian", "readme"),
    ] {
        let mut archive = open(data, "x").unwrap();
        assert_eq!(archive.format().id, "cpio");
        assert_eq!(archive.info().variant.as_deref(), Some(variant));
        let lines = describe(&archive);
        let names = names(first);
        let names = names.each_ref().map(String::as_str);
        let expected: Vec<&str> = [&START[..], &names, &END, &empty].concat();
        let mut sorted = (lines.clone(), expected.clone());
        sorted.0.sort();
        sorted.1.sort();
        assert_eq!(sorted.0, sorted.1, "{variant}");
        // Links have to come after what they refer to.
        for (i, line) in lines.iter().enumerate() {
            if let Some((_, target)) = line.split_once(": = ") {
                let is_target = |line: &String| line.contains(&format!(" {target}: "));
                assert!(lines[..i].iter().any(is_target), "{variant}: {line}");
            }
        }
        let meta = &archive.entries()[3].meta;
        assert_eq!((meta.uid, meta.gid), (Some(1001), Some(50)));
        assert_eq!(meta.modified.unwrap().to_string(), "2001-02-03T04:05:06Z");
        let first = format!("usr/share/doc/{first}");
        assert_eq!(content(&mut archive, &first), readme());
        assert_eq!(content(&mut archive, "usr/bin/hello"), b"hello\n");
        assert!(!archive.info().damaged);
    }
}

/// Swap the bytes of all numbers in an archive of the oldest form.
fn big_endian(data: &[u8]) -> Vec<u8> {
    let mut data = data.to_vec();
    let mut at = 0;
    while data[at..].starts_with(b"\xc7\x71") {
        let number = |i: usize| usize::from(u16::from_le_bytes([data[at + i], data[at + i + 1]]));
        let name_len = number(20);
        let size = number(22) << 16 | number(24);
        for i in 0..13 {
            data.swap(at + 2 * i, at + 2 * i + 1);
        }
        at += 26 + name_len.next_multiple_of(2) + size.next_multiple_of(2);
    }
    assert!(at > 1000);
    data
}

#[test]
fn content_may_come_with_the_first_name() {
    // Like this, but not as other programs do it.
    let entry = |name: &str, links: u32, content: &str| {
        let mut entry = format!("070701{:08x}{:08x}", 7, 0o100644);
        entry += &format!("{:08x}{:08x}{links:08x}{:08x}", 0, 0, 0);
        entry += &format!(
            "{:08x}{:032x}{:08x}{:08x}",
            content.len(),
            0,
            name.len() + 1,
            0
        );
        entry += name;
        entry.push('\0');
        entry += &"\0".repeat(entry.len().next_multiple_of(4) - entry.len());
        entry += content;
        entry + &"\0".repeat(content.len().next_multiple_of(4) - content.len())
    };
    let data = entry("a", 3, "first") + &entry("b", 3, "") + &entry("c", 3, "");
    let end = entry("TRAILER!!!", 1, "");
    let mut archive = open((data.clone() + &end).into_bytes(), "x").unwrap();
    assert_eq!(
        describe(&archive),
        ["644 a: 5 bytes", "644 b: = a", "644 c: = a"]
    );
    assert_eq!(content(&mut archive, "a"), b"first");

    // Linux accepts several archives in one file, with zeros between them.
    let more = data + &end + &"\0".repeat(500) + &entry("d", 1, "more") + &end;
    let mut archive = open(more.into_bytes(), "x").unwrap();
    assert_eq!(describe(&archive)[3], "644 d: 4 bytes");
    assert_eq!(content(&mut archive, "d"), b"more");

    // The end has to be marked.
    let error = open(entry("d", 1, "more").into_bytes(), "x").unwrap_err();
    assert_eq!(error.code(), ErrorCode::Truncated);
}

/// The files in packages for the Mac. Parts may be stored as they are.
#[test]
fn cpio_in_pbzx() {
    let plain = sample!("cpio/newc.cpio");
    let mut packed = b"pbzx\0\0\0\0\0\0\x01\0".to_vec();
    for part in plain.chunks(256) {
        packed.extend(
            [part.len() as u64; 2]
                .iter()
                .flat_map(|len| len.to_be_bytes()),
        );
        packed.extend(part);
    }
    let mut archive = open(packed.clone(), "Payload").unwrap();
    assert_eq!(archive.format().id, "cpio");
    assert_eq!(describe(&archive), describe(&open(plain, "x").unwrap()));
    assert_eq!(content(&mut archive, "usr/share/doc/third"), readme());
    packed.truncate(packed.len() - 300);
    assert!(open(packed, "Payload").is_err());
}

#[test]
fn cpio_in_compressed_streams() {
    let plain = sample!("cpio/newc.cpio");
    let expected = describe(&open(plain.clone(), "x").unwrap());
    for codec in SINGLE.into_iter().filter(|codec| *codec != "br") {
        let packed = pack(codec, "x.cpio", &plain, 5, 1);
        let mut archive = open(packed.clone(), "initrd").unwrap();
        assert_eq!(archive.format().id, "cpio", "{codec}");
        assert_eq!(describe(&archive), expected);
        assert_eq!(content(&mut archive, "usr/share/doc/third"), readme());
        // The same while it is being listed.
        let options = OpenOptions {
            defer_listing: true,
            ..OpenOptions::default()
        };
        let mut archive = open_with(packed, "initrd", &options).unwrap();
        assert_eq!(content(&mut archive, "usr/share/doc/third"), readme());
        assert_eq!(describe(&archive), expected);
    }
}

/// Files that Linux boots from often begin with an archive that is not compressed.
#[test]
fn a_compressed_archive_may_follow() {
    let first = sample!("cpio/odc.cpio");
    let second = sample!("cpio/newc.cpio");
    for codec in ["gz", "zst", "lz4", "lzma"] {
        let packed = pack(codec, "x", &second, 5, 1);
        let mut archive = open([&first[..], &packed].concat(), "initrd").unwrap();
        assert_eq!(archive.entries().len(), 30, "{codec}");
        let found = read_all(&mut archive);
        let readmes = found.iter().filter(|(_, found)| {
            let found = found.as_ref().unwrap();
            *found == readme()
        });
        assert_eq!(readmes.count(), 2);
        assert!(archive.info().solid);
    }
    // Something else may follow as well.
    let packed = pack("gz", "x", b"no archive", 5, 1);
    let archive = open([&first[..], &packed].concat(), "initrd").unwrap();
    assert_eq!(archive.entries().len(), 15);
    assert!(!archive.info().solid);
}

#[test]
fn sums_of_cpio_are_compared() {
    let mut data = sample!("cpio/crc.cpio");
    let at = data.windows(6).position(|bytes| bytes == b"hello\n");
    data[at.unwrap()] = b'j';
    let mut archive = open(data, "x").unwrap();
    let mut found = read_all(&mut archive);
    found.retain(|(_, content)| content.is_err());
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0, "usr/bin/hello");
    let error = found[0].1.as_ref().unwrap_err();
    assert_eq!(error.code(), ErrorCode::ChecksumMismatch);
}

#[test]
fn libraries() {
    let name = "a-name-that-is-longer-than-sixteen.txt";
    for (data, variant, uid) in [
        (sample!("ar/gnu.a"), "GNU", 0),
        (sample!("ar/bsd.a"), "BSD", 1001),
    ] {
        let mut archive = open(data, "x").unwrap();
        assert_eq!(archive.format().id, "ar");
        assert_eq!(archive.info().variant.as_deref(), Some(variant));
        assert_eq!(
            describe(&archive),
            [
                "644 short.txt: 4 bytes",
                &format!("644 {name}: 12 bytes"),
                "644 odd: 3 bytes",
                "644 with space: 1 bytes",
            ]
        );
        assert_eq!(archive.entries()[0].meta.uid, Some(uid));
        assert_eq!(content(&mut archive, name), b"second file\n");
        assert_eq!(content(&mut archive, "odd"), b"odd");
        let last = read_some(&mut archive, &Selection::from_iter([3]));
        assert_eq!(last, [("with space".to_owned(), b"x".to_vec())]);
    }
}

/// A member of an `ar` archive.
fn member(name: &str, content: &[u8]) -> Vec<u8> {
    let header = format!(
        "{name:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
        0,
        "",
        "",
        "",
        content.len()
    );
    let mut member = header.into_bytes();
    member.extend(content);
    if content.len() % 2 == 1 {
        member.push(b'\n');
    }
    member
}

#[test]
fn libraries_of_windows() {
    let names = b"D:\\a\\first.obj\0dir/second.obj\0";
    let data = [
        b"!<arch>\n".to_vec(),
        member("/", b"symbols"),
        member("/", b"more symbols"),
        member("//", names),
        member("/<XFGHASHMAP>/", b"hashes"),
        member("/0", b"one"),
        member("/15", b"two"),
        member("short.obj/", b"three"),
    ]
    .concat();
    let mut archive = open(data, "x.lib").unwrap();
    assert_eq!(archive.info().variant.as_deref(), Some("Microsoft"));
    let found = read_all(&mut archive);
    let found: Vec<_> = found
        .iter()
        .map(|(path, content)| (&path[..], &content.as_ref().unwrap()[..]))
        .collect();
    assert_eq!(
        found,
        [
            ("D:/a/first.obj", &b"one"[..]),
            ("dir/second.obj", b"two"),
            ("short.obj", b"three"),
        ]
    );
    assert_eq!(archive.entries()[0].meta.unix_mode, None);
}

#[test]
fn unusual_libraries() {
    assert!(
        open(b"!<arch>\n".to_vec(), "x")
            .unwrap()
            .entries()
            .is_empty()
    );
    let error = open([&b"!<thin>\n"[..], &member("a/", b"")].concat(), "x").unwrap_err();
    assert_eq!(error.code(), ErrorCode::UnsupportedFormat);
    let start = b"!<arch>\n".to_vec();
    for (data, code) in [
        // A name that is not in the table.
        (member("/5", b"x"), ErrorCode::Corrupt),
        (member("#1/9", b"x"), ErrorCode::Corrupt),
        (b"garbage".repeat(20), ErrorCode::Corrupt),
        (member("a/", b"long")[..62].to_vec(), ErrorCode::Truncated),
        (member("a/", b"")[..30].to_vec(), ErrorCode::Truncated),
    ] {
        let error = open([start.clone(), data].concat(), "x").unwrap_err();
        assert_eq!(error.code(), code, "{error:?}");
    }
}

/// What `dpkg-deb` says about the package.
const CONTROL: &str = "\
Package: babydeer-sample
Version: 1:2.0-3
Architecture: all
Maintainer: Alice Example <alice@example.org>
Homepage: https://example.org/
Description: Sample for tests
This package has a few files.

It does nothing.";

#[test]
fn debian_packages() {
    let files = [
        "755 empty-folder: folder",
        "755 usr: folder",
        "755 usr/bin: folder",
        "755 usr/bin/hello: 6 bytes",
        "755 usr/share: folder",
        "755 usr/share/doc: folder",
        "644 usr/share/doc/empty: 0 bytes",
        "644 usr/share/doc/empty2: = usr/share/doc/empty",
        "644 usr/share/doc/readme: 126 bytes",
        "644 usr/share/doc/same: = usr/share/doc/readme",
        "644 usr/share/doc/third: = usr/share/doc/readme",
        "644 usr/share/pipe: Special",
        "755 usr/share/한글: folder",
        "644 usr/share/한글/파일: 1 bytes",
        // Links come last, so that they never refer to something that is not there yet.
        "777 usr/bin/link: -> ../share/doc/readme",
    ];
    for (data, method) in [
        (sample!("deb/xz.deb"), "LZMA2"),
        (sample!("deb/gzip.deb"), "Deflate"),
        (sample!("deb/zstd.deb"), "Zstandard"),
        // In a tar archive.
        (sample!("deb/sample.ipk"), "Deflate"),
    ] {
        for defer_listing in [false, true] {
            let options = OpenOptions {
                defer_listing,
                ..OpenOptions::default()
            };
            let mut archive = open_with(data.clone(), "x", &options).unwrap();
            assert_eq!(archive.format().id, "deb");
            assert_eq!(archive.info().variant.as_deref(), Some("2.0"));
            assert_eq!(archive.info().comment.as_deref(), Some(CONTROL));
            let found = read_all(&mut archive);
            let lines = describe(&archive);
            assert_eq!(
                lines[..2],
                [
                    "644 DEBIAN/control: 252 bytes",
                    "755 DEBIAN/postinst: 17 bytes"
                ]
            );
            assert_eq!(lines[2..], files, "{method}");
            for (i, entry) in archive.entries().iter().enumerate() {
                assert_eq!((entry.index, &entry.path), (i, &found[i].0));
            }
            assert_eq!(found[1].1.as_ref().unwrap(), b"#!/bin/sh\nexit 0\n");
            assert_eq!(found[10].1.as_ref().unwrap(), &readme());
            let entry = &archive.entries()[5];
            assert_eq!(entry.method.as_deref(), Some(method));
            assert_eq!(entry.meta.user.as_deref(), Some("root"));
            // One from each part.
            let some = read_some(&mut archive, &Selection::from_iter([1, 5]));
            assert_eq!(some[0].0, "DEBIAN/postinst");
            assert_eq!(some[1], ("usr/bin/hello".to_owned(), b"hello\n".to_vec()));
            assert_eq!(some.len(), 2);
        }
    }
}

#[test]
fn rpm_packages() {
    let facts = "\
Package: babydeer-sample
Version: 1:2.0-3
Architecture: noarch
License: MIT
Homepage: https://example.org/
Description: Sample for tests
This package has a few files.

It does nothing.";
    for (data, method) in [
        (sample!("rpm/zstd.rpm"), "Zstandard"),
        (sample!("rpm/lzma.rpm"), "LZMA"),
    ] {
        let mut archive = open(data, "x").unwrap();
        assert_eq!(archive.format().id, "rpm");
        assert_eq!(archive.info().variant.as_deref(), Some("4"));
        assert_eq!(archive.info().comment.as_deref(), Some(facts));
        assert_eq!(
            describe(&archive),
            [
                "755 empty-folder: folder",
                "755 usr/bin/hello: 6 bytes",
                "777 usr/bin/link: -> ../share/doc/readme",
                "644 usr/share/doc/empty2: 0 bytes",
                "644 usr/share/doc/empty: = usr/share/doc/empty2",
                // The last name has the content.
                "644 usr/share/doc/third: 126 bytes",
                "644 usr/share/doc/readme: = usr/share/doc/third",
                "644 usr/share/doc/same: = usr/share/doc/third",
                "644 usr/share/pipe: Special",
                "755 usr/share/한글: folder",
                "644 usr/share/한글/파일: 1 bytes",
            ]
        );
        let entry = &archive.entries()[1];
        assert_eq!(entry.method.as_deref(), Some(method));
        assert_eq!(entry.meta.user.as_deref(), Some("alice"));
        assert_eq!(entry.meta.group.as_deref(), Some("staff"));
        let modified = entry.meta.modified.unwrap().to_string();
        assert_eq!(modified, "2001-02-03T04:05:06Z");
        assert_eq!(content(&mut archive, "usr/share/doc/third"), readme());
        assert_eq!(content(&mut archive, "usr/share/한글/파일"), b"x");
        let some = read_some(&mut archive, &Selection::from_iter([1, 6]));
        assert_eq!(some[0], ("usr/bin/hello".to_owned(), b"hello\n".to_vec()));
        assert_eq!(some[1], ("usr/share/doc/readme".to_owned(), Vec::new()));
    }
}

#[test]
fn rpm_packages_without_names_in_the_payload() {
    let mut archive = open(sample!("rpm/v6-hardlinks.rpm"), "x").unwrap();
    assert_eq!(archive.info().variant.as_deref(), Some("6"));
    assert_eq!(
        describe(&archive),
        [
            "644 opt/rpm-hardlinks/alpha-3: 21 bytes",
            "644 opt/rpm-hardlinks/alpha-1: = opt/rpm-hardlinks/alpha-3",
            "644 opt/rpm-hardlinks/alpha-2: = opt/rpm-hardlinks/alpha-3",
            "644 opt/rpm-hardlinks/beta-2: 20 bytes",
            "644 opt/rpm-hardlinks/beta-1: = opt/rpm-hardlinks/beta-2",
            "644 opt/rpm-hardlinks/standalone: 11 bytes",
        ]
    );
    // This verifies the checksums.
    let found = read_all(&mut archive);
    assert!(found.iter().all(|(_, content)| content.is_ok()));
    assert_eq!(
        content(&mut archive, "opt/rpm-hardlinks/standalone").len(),
        11
    );
}

#[test]
fn checksums_of_rpm_packages_are_compared() {
    let data = sample!("rpm/zstd.rpm");
    // The summary, which is in the header.
    let at = data
        .windows(16)
        .position(|bytes| bytes == b"Sample for tests");
    let mut bad = data.clone();
    bad[at.unwrap()] = b's';
    let error = open(bad.clone(), "x").unwrap_err();
    assert_eq!(error.code(), ErrorCode::ChecksumMismatch);
    let options = OpenOptions {
        lenient: true,
        ..OpenOptions::default()
    };
    let mut archive = open_with(bad, "x", &options).unwrap();
    assert!(archive.info().damaged);
    assert_eq!(content(&mut archive, "usr/share/doc/third"), readme());

    // The checksum of a file, digits of which are changed together with nothing else.
    let hello = b"5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03";
    let at = data.windows(64).position(|bytes| bytes == hello).unwrap();
    let mut bad = data;
    bad[at] = b'6';
    let mut archive = open_with(bad, "x", &options).unwrap();
    let found = read_all(&mut archive);
    for (path, content) in found {
        match content {
            Err(error) => assert_eq!(error.code(), ErrorCode::ChecksumMismatch),
            Ok(_) => assert_ne!(path, "usr/bin/hello"),
        }
    }
}

/// Packages that are archives of other formats under another name.
#[test]
fn packages_in_common_formats() {
    let dir = tempfile::tempdir().unwrap();
    for (name, id) in [
        ("tool-1.0-1-x86_64.pkg.tar.zst", "tar.zst"),
        ("tool-1.0-1-any.pkg.tar.xz", "tar.xz"),
        ("tool-1.0.crate", "tar.gz"),
        ("tool-1.0.gem", "tar"),
    ] {
        let path = dir.path().join(name);
        let ctx = Ctx::default();
        let mut writer = engine()
            .create(&path, None, &Default::default(), false, &ctx)
            .unwrap();
        for file in [".PKGINFO", "tool"] {
            let entry = babydeer_core::writer::NewEntry {
                path: file.to_owned(),
                meta: Default::default(),
                data: babydeer_core::writer::EntryData::Bytes(b"text".to_vec()),
            };
            writer.add(entry, &ctx).unwrap();
        }
        writer.finish(&ctx).unwrap();
        // The content tells what it is, whatever the name.
        for name in [name, "x"] {
            let mut archive = open(std::fs::read(&path).unwrap(), name).unwrap();
            assert_eq!(archive.format().id, id);
            assert_eq!(content(&mut archive, "tool"), b"text");
        }
    }
}

#[test]
fn the_number_of_entries_is_limited() {
    let limits = Limits {
        max_entries: Some(1),
        ..Limits::default()
    };
    let ctx = Ctx::builder().limits(limits).build();
    for sample in [
        sample!("cpio/newc.cpio"),
        sample!("cpio/bin.cpio"),
        sample!("ar/gnu.a"),
        sample!("deb/xz.deb"),
        sample!("deb/sample.ipk"),
        sample!("rpm/zstd.rpm"),
    ] {
        let input = Input::from_source(Arc::new(sample), "x");
        let result = engine().open_input(input, &OpenOptions::default(), &ctx);
        assert_eq!(result.unwrap_err().code(), ErrorCode::LimitExceeded);
    }
}

#[test]
fn hostile_packages() {
    let engine = engine();
    for (name, sample) in [
        ("x.cpio", sample!("cpio/newc.cpio")),
        ("x.cpio", sample!("cpio/crc.cpio")),
        ("x.cpio", sample!("cpio/odc.cpio")),
        ("x.cpio", sample!("cpio/bin.cpio")),
        ("x.a", sample!("ar/gnu.a")),
        ("x.a", sample!("ar/bsd.a")),
        ("x.deb", sample!("deb/xz.deb")),
        ("x.deb", sample!("deb/gzip.deb")),
        ("x.ipk", sample!("deb/sample.ipk")),
        ("x.rpm", sample!("rpm/zstd.rpm")),
        ("x.rpm", sample!("rpm/v6-hardlinks.rpm")),
    ] {
        mutate(&engine, &sample, name, 300);
    }
}

#[test]
fn damaged_packages_are_searched_for_files() {
    let options = OpenOptions {
        lenient: true,
        ..OpenOptions::default()
    };
    // The header of the third entry of each.
    let mut bad = sample!("cpio/newc.cpio");
    let at = bad
        .windows(6)
        .enumerate()
        .filter(|(_, bytes)| bytes == b"070701");
    let at = at.map(|(at, _)| at).nth(2).unwrap();
    bad[at + 20] = b'?';
    assert_eq!(
        open(bad.clone(), "x").unwrap_err().code(),
        ErrorCode::Corrupt
    );
    let mut archive = open_with(bad, "x", &options).unwrap();
    assert!(archive.info().damaged);
    assert_eq!(archive.entries().len(), 14);
    assert_eq!(content(&mut archive, "usr/share/doc/third"), readme());

    let mut bad = sample!("ar/gnu.a");
    let at = bad.windows(4).position(|bytes| bytes == b"odd/").unwrap();
    bad[at + 58] = b'?';
    assert_eq!(
        open(bad.clone(), "x").unwrap_err().code(),
        ErrorCode::Corrupt
    );
    let mut archive = open_with(bad, "x", &options).unwrap();
    assert!(archive.info().damaged);
    assert_eq!(archive.entries().len(), 3);
    assert_eq!(content(&mut archive, "with space"), b"x");
}
