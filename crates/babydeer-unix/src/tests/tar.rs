//! tar archives of other programs, and unusual ones.

use babydeer_core::{
    EntryKind, Metadata,
    ops::EditRequest,
    writer::{CreateOptions, EntryData, NewEntry},
};

use super::*;

/// Archives of GNU tar, see the README there.
macro_rules! sample {
    ($name:literal) => {
        include_bytes!(concat!("../../tests/fixtures/tar/", $name, ".tar.gz"))
    };
}

/// The archive without its compression.
fn plain(packed: &[u8]) -> Vec<u8> {
    let mut data = Vec::new();
    flate2::read::GzDecoder::new(packed)
        .read_to_end(&mut data)
        .unwrap();
    data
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
        let mode = entry.meta.unix_mode.unwrap();
        format!("{mode:o} {}: {kind}", entry.path)
    };
    archive.entries().iter().map(line).collect()
}

const LONG: &str = "long-name-long-name-long-name-long-name-long-name-long-name-\
                    long-name-long-name-long-name-long-name-long-name-long-name-";

#[test]
fn the_old_format_of_gnu_tar() {
    for (data, name) in [
        (sample!("oldgnu").to_vec(), "x.tar.gz"),
        (plain(sample!("oldgnu")), "x.tar"),
    ] {
        let mut archive = open(data, name).unwrap();
        assert_eq!(archive.info().variant.as_deref(), Some("GNU"));
        assert_eq!(
            describe(&archive),
            [
                "755 dir: folder",
                "640 dir/hard: 6 bytes",
                &format!("644 dir/{LONG}: 5 bytes"),
                &format!("777 dir/longlink: -> {LONG}"),
                "640 hello.txt: = dir/hard",
                "644 holes: 786432 bytes",
                "777 link: -> hello.txt",
                "644 pipe: Special",
                "4755 run: 10 bytes",
                "644 한글 이름.txt: 7 bytes",
            ]
        );
        let meta = &archive.entries()[1].meta;
        assert_eq!(meta.modified.unwrap().to_string(), "2024-02-29T12:34:56Z");
        assert_eq!((meta.uid, meta.gid), (Some(1001), Some(50)));
        assert_eq!(meta.user.as_deref(), Some("alice"));
        assert_eq!(meta.group.as_deref(), Some("staff"));
        let found = read_all(&mut archive);
        let content = |i: usize| found[i].1.as_ref().unwrap();
        assert_eq!(content(1), b"hello\n");
        assert_eq!(content(9), "안녕\n".as_bytes());
        let mut holes = vec![0; 786_432];
        for i in 0..6 {
            holes[i * 131_072..][..4096].fill(b'A' + i as u8);
        }
        assert!(content(5) == &holes);
    }
}

#[test]
fn records_of_gnu_tar() {
    let mut archive = open(sample!("gnupax").to_vec(), "x").unwrap();
    assert_eq!(archive.info().variant.as_deref(), Some("PAX"));
    assert_eq!(archive.info().comment.as_deref(), Some("Volume 1"));
    let lines = describe(&archive);
    assert_eq!(lines.len(), 10);
    assert_eq!(lines[3], format!("644 dir/{LONG}: 5 bytes"));
    assert_eq!(lines[4], format!("777 dir/longlink: -> {LONG}"));
    assert_eq!(lines[7], "644 한글 이름.txt: 7 bytes");
    let modified = archive.entries()[0].meta.modified.unwrap();
    assert_eq!(modified.to_string(), "2024-02-29T12:34:56.789Z");
    let holes = read_all(&mut archive).remove(8).1.unwrap();
    assert_eq!(holes.len(), 786_432);
    assert_eq!(holes.iter().filter(|byte| **byte != 0).count(), 6 * 4096);
}

#[test]
fn archives_of_the_first_kind() {
    let archive = open(plain(sample!("v7")), "x").unwrap();
    assert_eq!(archive.info().variant.as_deref(), Some("v7"));
    assert_eq!(
        describe(&archive),
        [
            "640 hello.txt: 6 bytes",
            "640 dir/hard: = hello.txt",
            "777 link: -> hello.txt",
            "4755 run: 10 bytes",
        ]
    );
    assert_eq!(archive.entries()[0].meta.user, None);
}

#[test]
fn folders_may_have_content() {
    let mut archive = open(sample!("incremental").to_vec(), "x").unwrap();
    let lines = describe(&archive);
    assert_eq!(lines[..2], ["755 dir: folder", "640 hello.txt: 6 bytes"]);
    let found = read_all(&mut archive);
    assert_eq!(found[0].1.as_ref().unwrap(), b"");
    assert_eq!(found[1].1.as_ref().unwrap(), b"hello\n");
}

#[test]
fn files_from_an_earlier_volume_are_refused() {
    let mut archive = open(plain(sample!("vol2")), "x").unwrap();
    assert_eq!(archive.entries()[0].path, "part");
    let error = read_all(&mut archive).remove(0).1.unwrap_err();
    assert_eq!(error.code(), ErrorCode::UnsupportedMethod);
}

#[test]
fn all_names_together_tell_their_encoding() {
    let expected = [
        "바로가기",
        "보고서",
        "보고서/2024년 결산.txt",
        "보고서/회의록 (최종).hwp",
        // In code page 949 this is two bytes that are valid in UTF-8, too.
        "토.txt",
    ];
    let options = OpenOptions {
        locale: Some("ko-KR".into()),
        ..OpenOptions::default()
    };
    for data in [sample!("cp949").to_vec(), plain(sample!("cp949"))] {
        let archive = open_with(data, "x", &options).unwrap();
        let names: Vec<_> = archive.entries().iter().map(|e| &e.path).collect();
        assert_eq!(names, expected);
        assert_eq!(archive.info().name_encoding.as_deref(), Some("cp949"));
        let link = &archive.entries()[0].meta.kind;
        assert_eq!(
            *link,
            EntryKind::Symlink {
                target: expected[2].into()
            }
        );
        assert_eq!(
            archive.entries()[4].raw_path.as_deref(),
            Some(&b"\xc5\xe4.txt"[..])
        );
    }
    // The same without knowing what follows.
    let options = OpenOptions {
        defer_listing: true,
        ..options
    };
    let mut archive = open_with(sample!("cp949").to_vec(), "x", &options).unwrap();
    assert!(archive.entries().is_empty());
    let found = read_all(&mut archive);
    let names: Vec<_> = found.iter().map(|(name, _)| name).collect();
    assert_eq!(names, expected);
    assert_eq!(archive.entries().len(), 5);
}

#[test]
fn a_chosen_encoding_is_used() {
    use babydeer_core::charset::{CodePage, NameEncoding};
    for defer_listing in [false, true] {
        let options = OpenOptions {
            encoding: NameEncoding::Fixed(CodePage::WESTERN),
            defer_listing,
            ..OpenOptions::default()
        };
        let mut archive = open_with(sample!("cp949").to_vec(), "x", &options).unwrap();
        read_all(&mut archive);
        assert_eq!(archive.entries()[4].path, "Åä.txt");
    }
}

/// An archive with these entries, all of them without owner and time.
fn make(id: &str, options: &CreateOptions, entries: Vec<(&str, EntryKind, &[u8])>) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("made");
    let ctx = Ctx::default();
    let mut writer = engine()
        .create(&path, Some(id), options, false, &ctx)
        .unwrap();
    for (name, kind, data) in entries {
        let entry = NewEntry {
            path: name.to_owned(),
            meta: Metadata {
                kind,
                ..Metadata::default()
            },
            data: EntryData::Bytes(data.to_vec()),
        };
        writer.add(entry, &ctx).unwrap();
    }
    writer.finish(&ctx).unwrap();
    std::fs::read(path).unwrap()
}

fn files(id: &str, entries: &[(&str, &[u8])]) -> Vec<u8> {
    let entries = entries
        .iter()
        .map(|(name, data)| (*name, EntryKind::File, *data));
    make(id, &CreateOptions::default(), entries.collect())
}

#[test]
fn editing_keeps_what_only_tar_knows() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = Ctx::default();
    for (name, data) in [
        ("oldgnu.tar", plain(sample!("oldgnu"))),
        ("gnupax.tar.gz", sample!("gnupax").to_vec()),
        ("xattr.tar", plain(sample!("xattr"))),
    ] {
        let path = dir.path().join(name);
        std::fs::write(&path, &data).unwrap();
        let mut before = open(data, name).unwrap();
        let request = EditRequest {
            rename: [(0, "renamed".to_owned())].into(),
            new_folders: vec!["new".into()],
            ..EditRequest::default()
        };
        let options = OpenOptions::default();
        let archive = engine().open(&path, &options, &ctx).unwrap();
        engine().edit(archive, &request, &ctx).unwrap();
        let mut after = engine().open(&path, &options, &ctx).unwrap();
        let count = before.entries().len();
        assert_eq!(after.entries().len(), count + 1);
        let (old, new) = (read_all(&mut before), read_all(&mut after));
        for i in 0..count {
            assert_eq!(old[i].1.as_ref().unwrap(), new[i].1.as_ref().unwrap());
            let (old, new) = (&before.entries()[i], &after.entries()[i]);
            assert_eq!(old.size, new.size);
            // The names of links to it change as well.
            if !old.path.starts_with("dir") && i != 0 && old.meta.kind.data_source().is_none() {
                assert_eq!(old.path, new.path);
                assert_eq!(old.meta, new.meta);
            }
        }
        assert_eq!(after.entries()[0].path, "renamed");
        assert_eq!(after.info().comment, before.info().comment);
        let written = std::fs::read(&path).unwrap();
        if name == "xattr.tar" {
            let record = b"38 SCHILY.xattr.user.note=kept\0binary\n";
            assert!(written.windows(record.len()).any(|part| part == record));
        }
        // Holes stay holes.
        assert!(written.len() < 100_000);
    }
}

#[test]
fn new_archives_end_like_those_of_gnu_tar() {
    let data = files("tar", &[("a", b"1")]);
    assert_eq!(data.len(), 10240);
    assert_eq!(&data[..2], b"a\0");
    assert_eq!(&data[257..265], b"ustar\x0000");
    assert!(data[1024..].iter().all(|byte| *byte == 0));
}

#[test]
fn comments_are_global_records() {
    let options = CreateOptions {
        comment: Some("한 줄".into()),
        ..CreateOptions::default()
    };
    let data = make("tar", &options, vec![("a", EntryKind::File, b"1")]);
    assert_eq!(data[156], b'g');
    assert!(data[512..].starts_with("19 comment=한 줄\n".as_bytes()));
    let archive = open(data, "x").unwrap();
    assert_eq!(archive.info().comment.as_deref(), Some("한 줄"));
    assert_eq!(archive.entries().len(), 1);
}

#[test]
fn fractions_of_seconds_are_optional() {
    let time: babydeer_core::time::Timestamp = "2024-02-29T12:34:56.789Z".parse().unwrap();
    for (value, expected) in [(None, "56Z"), (Some("no"), "56Z"), (Some("yes"), "56.789Z")] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.tar");
        let ctx = Ctx::default();
        let mut options = CreateOptions::default();
        if let Some(value) = value {
            options.extra.insert("precise-times".into(), value.into());
        }
        let mut writer = engine().create(&path, None, &options, false, &ctx).unwrap();
        let entry = NewEntry {
            path: "a".into(),
            meta: Metadata {
                modified: Some(time),
                ..Metadata::default()
            },
            data: EntryData::Empty,
        };
        writer.add(entry, &ctx).unwrap();
        writer.finish(&ctx).unwrap();
        let archive = engine().open(&path, &OpenOptions::default(), &ctx).unwrap();
        let modified = archive.entries()[0].meta.modified.unwrap();
        assert_eq!(modified.to_string(), format!("2024-02-29T12:34:{expected}"));
    }
}

#[test]
fn unreadable_files_do_not_ruin_an_archive() {
    /// Fails after some bytes.
    struct Broken(usize);
    impl Read for Broken {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = buf.len().min(self.0);
            self.0 -= n;
            buf[..n].fill(b'x');
            match n {
                0 => Err(std::io::Error::other("bad sector")),
                n => Ok(n),
            }
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.tar");
    let ctx = Ctx::default();
    let mut writer = engine()
        .create(&path, None, &CreateOptions::default(), false, &ctx)
        .unwrap();
    for (name, good) in [("early", 0), ("late", 300_000), ("fine", 1_000_000)] {
        let mut reader = Broken(good);
        let entry = NewEntry {
            path: name.into(),
            meta: Metadata::default(),
            data: EntryData::Stream {
                reader: &mut reader,
                size: Some(1_000_000),
            },
        };
        writer.add(entry, &ctx).unwrap();
    }
    let summary = writer.finish(&ctx).unwrap();
    let failed: Vec<_> = summary.failures.iter().map(|f| &f.path[..]).collect();
    assert_eq!(failed, ["early", "late"]);
    let mut archive = engine().open(&path, &OpenOptions::default(), &ctx).unwrap();
    let found = read_all(&mut archive);
    let names: Vec<_> = found.iter().map(|(name, _)| &name[..]).collect();
    assert_eq!(names, ["late", "fine"]);
    let late = found[0].1.as_ref().unwrap();
    assert!(late[..262_144].iter().all(|byte| *byte == b'x'));
    assert!(late[300_000..].iter().all(|byte| *byte == 0));
    assert_eq!(late.len(), 1_000_000);
    assert!(
        found[1]
            .1
            .as_ref()
            .unwrap()
            .iter()
            .all(|byte| *byte == b'x')
    );
}

#[test]
fn members_of_alpine_packages_are_one_archive() {
    use std::io::Write;
    // Parts of the archive, without the zeros at the end, are packed one by one.
    let mut packed = Vec::new();
    for (i, name) in [".SIGN.RSA.key.pub", ".PKGINFO", "usr/bin/tool"]
        .iter()
        .enumerate()
    {
        let data = files("tar", &[(name, name.as_bytes())]);
        let part = if i < 2 { &data[..1024] } else { &data[..] };
        let mut writer = flate2::write::GzEncoder::new(Vec::new(), Default::default());
        writer.write_all(part).unwrap();
        packed.extend(writer.finish().unwrap());
    }
    let mut archive = open(packed, "tool-1.0-r0.apk").unwrap();
    assert_eq!(archive.format().id, "tar.gz");
    let found = read_all(&mut archive);
    assert_eq!(found.len(), 3);
    assert_eq!(found[2].1.as_ref().unwrap(), b"usr/bin/tool");
}

#[test]
fn single_files_with_the_extension_of_archives_are_not_archives() {
    let packed = pack("gz", "notes", b"no archive at all", 5, 1);
    let mut archive = open(packed, "backup.tgz").unwrap();
    assert_eq!(archive.format().id, "gz");
    assert_eq!(read_all(&mut archive)[0].0, "notes");
    let packed = pack("xz", "notes", b"no archive at all", 5, 1);
    assert_eq!(
        open(packed, "backup.txz").unwrap().entries()[0].path,
        "backup.tar"
    );
}

#[test]
fn what_follows_the_end_is_reported_but_no_error() {
    let mut data = files("tar", &[("a", b"1")]);
    data.extend(files("tar", &[("b", b"2")]));
    data.extend(b"something else");
    for (data, name) in [
        (pack("gz", "x", &data, 5, 1), "x.tar.gz"),
        (data.clone(), "x.tar"),
    ] {
        let ctx = Ctx::default();
        let input = Input::from_source(Arc::new(data.clone()), name);
        let archive = engine()
            .open_input(input, &OpenOptions::default(), &ctx)
            .unwrap();
        assert_eq!(archive.entries().len(), 1);
        assert_eq!(ctx.warnings()[0].code, "trailing_data");
        // `tar --ignore-zeros` finds both.
        let lenient = OpenOptions {
            lenient: true,
            ..OpenOptions::default()
        };
        let archive = open_with(data, name, &lenient).unwrap();
        assert_eq!(archive.entries().len(), 2, "{name}");
        assert!(!archive.info().damaged);
    }
}

#[test]
fn links_with_a_size_may_or_may_not_have_content() {
    let link = EntryKind::Hardlink { target: "a".into() };
    let entries = vec![
        ("a", EntryKind::File, &b"content"[..]),
        ("b", link, b""),
        ("c", EntryKind::File, b"more"),
    ];
    let data = make("tar", &CreateOptions::default(), entries);
    // The header of the link is at 1024. Old programs repeat the size of the file there.
    let mut stated = data.clone();
    stated[1024 + 124..1024 + 135].copy_from_slice(b"00000000007");
    fix_checksum(&mut stated[1024..1536]);
    // Others store the content once more.
    let mut stored = stated.clone();
    stored.splice(1536..1536, data[512..1024].to_vec());
    for data in [stated, stored] {
        let mut archive = open(data, "x").unwrap();
        let names: Vec<_> = archive.entries().iter().map(|e| e.path.clone()).collect();
        assert_eq!(names, ["a", "b", "c"]);
        assert_eq!(read_all(&mut archive)[2].1.as_ref().unwrap(), b"more");
    }
}

/// Make a changed header valid again.
fn fix_checksum(header: &mut [u8]) {
    header[148..156].fill(b' ');
    let sum: u32 = header.iter().map(|byte| u32::from(*byte)).sum();
    header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
}

#[test]
fn records_override_the_header() {
    // The record states a size, so that the following header is found only with it.
    let mut data = files("tar", &[("a", b"12345"), ("b", b"6")]);
    let record = b"11 size=5\n";
    let mut special = data[..1024].to_vec();
    special[156] = b'x';
    special[124..135].copy_from_slice(b"00000000012");
    special[512..1024].fill(0);
    special[512..522].copy_from_slice(b"10 size=5\n");
    assert_eq!(record.len(), 11 - 1);
    fix_checksum(&mut special[..512]);
    data[124..135].copy_from_slice(b"00000000000");
    fix_checksum(&mut data[..512]);
    special.extend(data);
    let mut archive = open(special, "x").unwrap();
    let found = read_all(&mut archive);
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].1.as_ref().unwrap(), b"12345");
}

#[test]
fn impossible_sizes_are_refused() {
    let good = files("tar", &[("a", b"12345"), ("b", b"6")]);
    for size in [
        &b"77777777777\0"[..],
        b"\x80\0\0\0\x7f\xff\xff\xff\xff\xff\xff\xff",
        b"\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff",
        b"not a number",
    ] {
        let mut data = good.clone();
        data[124..136].copy_from_slice(size);
        fix_checksum(&mut data[..512]);
        for data in [data.clone(), pack("gz", "x", &data, 5, 1)] {
            let error = open(data, "x").unwrap_err();
            assert!(
                matches!(error.code(), ErrorCode::Truncated | ErrorCode::Corrupt),
                "{error:?}"
            );
        }
    }
}

/// An entry with any header, whether or not the size there is that of the content.
pub(super) fn member(kind: u8, name: &str, size: usize, content: &[u8]) -> Vec<u8> {
    let mut out = vec![0; 512];
    out[..name.len()].copy_from_slice(name.as_bytes());
    out[100..108].copy_from_slice(b"0000644\0");
    out[124..136].copy_from_slice(format!("{size:011o}\0").as_bytes());
    out[156] = kind;
    out[257..265].copy_from_slice(b"ustar\x0000");
    fix_checksum(&mut out);
    out.extend(content);
    out.resize(out.len().next_multiple_of(512), 0);
    out
}

pub(super) fn file(name: &str, content: &[u8]) -> Vec<u8> {
    member(b'0', name, content.len(), content)
}

/// A link of the kind `1` or `2`.
fn link(kind: u8, name: &str, target: &str) -> Vec<u8> {
    let mut out = member(kind, name, 0, b"");
    out[157..157 + target.len()].copy_from_slice(target.as_bytes());
    fix_checksum(&mut out[..512]);
    out
}

/// Records for the following entry.
fn extended(records: &[(&str, &str)]) -> Vec<u8> {
    let mut data = String::new();
    for (key, value) in records {
        let rest = key.len() + value.len() + 3;
        let len = (rest..).find(|len| *len == rest + len.to_string().len());
        data.push_str(&format!("{} {key}={value}\n", len.unwrap()));
    }
    member(b'x', "PaxHeaders/x", data.len(), data.as_bytes())
}

/// Records for all following entries.
fn global(records: &[(&str, &str)]) -> Vec<u8> {
    let mut out = extended(records);
    out[156] = b'g';
    fix_checksum(&mut out[..512]);
    out
}

/// The names in an archive made of these parts, plain and compressed.
fn names_in(parts: &[Vec<u8>]) -> Vec<String> {
    let mut data = parts.concat();
    data.resize(data.len() + 1024, 0);
    let names = |data, name| -> Vec<String> {
        let archive = open(data, name).unwrap();
        archive.entries().iter().map(|e| e.path.clone()).collect()
    };
    let found = names(data.clone(), "x.tar");
    assert_eq!(names(pack("gz", "x", &data, 1, 1), "x.tar.gz"), found);
    found
}

// What GNU tar and bsdtar take for content must not be an entry here. Otherwise somebody
// could show different files to different programs.

#[test]
fn recorded_sizes_count_for_every_kind_of_entry() {
    let hidden = file("hidden", b"not an entry");
    let recorded = extended(&[("size", &hidden.len().to_string())]);
    for kind in b'0'..=b'7' {
        for content in [&hidden[..], &vec![0; hidden.len()]] {
            let entry = member(kind, "entry", 0, content);
            let parts = [recorded.clone(), entry, file("last", b"1")];
            assert_eq!(names_in(&parts), ["entry", "last"], "{}", kind as char);
        }
    }
}

#[test]
fn labels_can_have_content() {
    for content in [file("hidden", b"not an entry"), vec![0; 1024]] {
        let label = member(b'V', "label", content.len(), &content);
        assert_eq!(names_in(&[label, file("last", b"1")]), ["last"]);
    }
}

#[test]
fn only_the_last_extended_header_counts() {
    let parts = [
        extended(&[("size", "1024"), ("path", "first")]),
        extended(&[("mtime", "1")]),
        file("a", b""),
        file("b", b"not content"),
    ];
    assert_eq!(names_in(&parts), ["a", "b"]);
}

#[test]
fn sparse_files_without_a_known_map_are_refused() {
    let name = ("GNU.sparse.name", "real");
    let parts = [extended(&[name]), file("stand-in", b"whole"), vec![0; 1024]];
    let found = read_all(&mut open(parts.concat(), "x").unwrap());
    assert_eq!(found[0].0, "real");
    assert_eq!(found[0].1.as_ref().unwrap(), b"whole");
    for records in [
        &[
            name,
            ("GNU.sparse.major", "2"),
            ("GNU.sparse.realsize", "9"),
        ][..],
        &[name, ("GNU.sparse.major", "1"), ("GNU.sparse.minor", "0")],
        &[("GNU.sparse.size", "9")],
    ] {
        let parts = [
            extended(records),
            file("real", b"part"),
            file("other", b"1"),
            vec![0; 1024],
        ];
        let found = read_all(&mut open(parts.concat(), "x").unwrap());
        assert_eq!(found[0].0, "real");
        let error = found[0].1.as_ref().unwrap_err();
        assert_eq!(error.code(), ErrorCode::UnsupportedMethod, "{records:?}");
        assert_eq!(found[1].1.as_ref().unwrap(), b"1");
    }
}

#[test]
fn symbolic_links_can_have_several_names() {
    let parts = [
        file("a", b"1"),
        link(b'2', "s", "a"),
        link(b'1', "./t", "./s"),
        link(b'1', "u", "t"),
        file("s", b"no link any more"),
        link(b'1', "v", "s"),
        vec![0; 1024],
    ];
    let archive = open(parts.concat(), "x").unwrap();
    assert_eq!(
        describe(&archive),
        [
            "644 a: 1 bytes",
            "644 s: -> a",
            "644 t: -> a",
            "644 u: -> a",
            "644 s: 16 bytes",
            "644 v: = s",
        ]
    );
}

#[test]
fn names_cannot_take_up_all_memory() {
    // GNU tar allows any length. Compressed, all of this would be a few hundred bytes.
    let name = vec![b'n'; 1 << 20];
    let long = member(b'L', "././@LongLink", name.len(), &name);
    let entry = [long, file("cut off", b"")].concat();
    let error = open(entry.repeat(80), "x").unwrap_err();
    assert_eq!(error.code(), ErrorCode::LimitExceeded);
    assert_eq!(open(entry.repeat(20), "x").unwrap().entries().len(), 20);
}

#[test]
fn many_global_headers_take_no_time() {
    let keys: Vec<String> = (0..4000).map(|i| format!("k{i}")).collect();
    let records: Vec<_> = keys.iter().map(|key| (&key[..], "")).collect();
    let mut data = global(&records);
    for count in 0..5000 {
        data.extend(global(&[("comment", &count.to_string())]));
    }
    data.extend(file("a", b""));
    // With all of them being copied for every header, this would take a minute.
    let archive = open(data.clone(), "x").unwrap();
    assert_eq!(archive.info().comment.as_deref(), Some("4999"));
    let more: Vec<String> = (0..4000).map(|i| format!("other{i}")).collect();
    let more: Vec<_> = more.iter().map(|key| (&key[..], "value")).collect();
    data.extend(global(&more));
    let error = open(data, "x").unwrap_err();
    assert_eq!(error.code(), ErrorCode::LimitExceeded);
}

#[test]
fn a_file_without_a_name_is_mentioned() {
    let ctx = Ctx::default();
    let open = |parts: &[Vec<u8>]| {
        let input = Input::from_source(Arc::new(parts.concat()), "x");
        engine().open_input(input, &OpenOptions::default(), &ctx)
    };
    // The folder that was packed has no name either.
    let end = vec![0; 1024];
    let archive = open(&[member(b'5', "./", 0, b""), file("a", b""), end.clone()]).unwrap();
    assert_eq!(archive.entries().len(), 1);
    assert_eq!(ctx.warnings().len(), 0);
    let archive = open(&[file("", b"lost"), file("./", b""), file("a", b""), end]).unwrap();
    assert_eq!(archive.entries().len(), 1);
    let codes: Vec<_> = ctx.warnings().iter().map(|w| w.code).collect();
    assert_eq!(codes, ["hidden_data"]);
}

#[test]
fn what_nobody_announced_is_limited() {
    let ctx = Ctx::builder()
        .limits(Limits {
            max_ratio: Some(100),
            ratio_floor_bytes: 1 << 20,
            ..Limits::default()
        })
        .build();
    let open = |zeros: usize| {
        let archive = [file("a", b"content"), vec![0; zeros]].concat();
        let packed = pack("gz", "x", &archive, 9, 1);
        let input = Input::from_source(Arc::new(packed), "x.tar.gz");
        engine().open_input(input, &OpenOptions::default(), &ctx)
    };
    assert_eq!(open(1 << 19).unwrap().entries().len(), 1);
    let error = open(8 << 20).unwrap_err();
    assert_eq!(error.code(), ErrorCode::LimitExceeded);
}

#[test]
fn a_cut_between_two_files_is_mentioned() {
    let whole = [file("a", b"1"), file("b", b"2"), vec![0; 1024]].concat();
    let codes = |data: &[u8], name| {
        let ctx = Ctx::default();
        let input = Input::from_source(Arc::new(data.to_vec()), name);
        let archive = engine().open_input(input, &OpenOptions::default(), &ctx);
        let codes: Vec<_> = ctx.warnings().iter().map(|w| w.code).collect();
        (archive.unwrap().entries().len(), codes)
    };
    // Some programs write a single block of zeros.
    for len in [whole.len(), whole.len() - 512] {
        assert_eq!(codes(&whole[..len], "x"), (2, vec![]));
    }
    for (len, count) in [(1024, 1), (2048, 2)] {
        let cut = &whole[..len];
        assert_eq!(codes(cut, "x"), (count, vec!["missing_end"]));
        assert_eq!(
            codes(&pack("gz", "x", cut, 5, 1), "x"),
            (count, vec!["missing_end"])
        );
    }
}

#[cfg(unix)]
#[test]
fn a_file_with_two_names_is_stored_once() {
    use babydeer_core::{extract::ExtractOptions, ops::CreateRequest};
    use std::{fs, os::unix::fs::MetadataExt};

    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("folder");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("a"), "text").unwrap();
    fs::hard_link(folder.join("a"), folder.join("b")).unwrap();
    let ctx = Ctx::default();
    let request = CreateRequest {
        output: dir.path().join("x.tar.gz"),
        inputs: vec![folder],
        ..CreateRequest::default()
    };
    engine().create_from_files(&request, &ctx).unwrap();
    let options = OpenOptions::default();
    let mut archive = engine().open(&request.output, &options, &ctx).unwrap();
    let target = "folder/a".to_owned();
    let last = &archive.entries()[2];
    assert_eq!(last.meta.kind, EntryKind::Hardlink { target });

    let out = dir.path().join("out");
    archive.extract(&ExtractOptions::new(&out), &ctx).unwrap();
    let file = |name: &str| {
        let path = walk(&out).into_iter().find(|path| path.ends_with(name));
        fs::metadata(path.unwrap()).unwrap()
    };
    assert_eq!(file("a").ino(), file("b").ino());
    assert_eq!(file("b").len(), 4);
}

/// All files in a folder.
#[cfg(unix)]
fn walk(folder: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    for item in std::fs::read_dir(folder).unwrap() {
        let path = item.unwrap().path();
        match path.is_dir() {
            true => found.extend(walk(&path)),
            false => found.push(path),
        }
    }
    found
}
