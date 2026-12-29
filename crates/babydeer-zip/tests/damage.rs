//! Archives that are damaged, incomplete, contradictory or made to do harm.

use std::{
    io::{self, Read},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use babydeer_core::{
    Archive, Ctx, Engine, Entry, Error, ErrorCode, Password,
    ctx::Limits,
    format::{Input, OpenOptions},
    password::Passwords,
    reader::{Flow, Selection},
    source::{SharedSource, Source},
    testing::mutate,
};

fn engine() -> Engine {
    Engine::new(babydeer_zip::handlers())
}

fn numbers(values: &[(u32, usize)]) -> Vec<u8> {
    let bytes = |&(value, len): &(u32, usize)| value.to_le_bytes().into_iter().take(len);
    values.iter().flat_map(bytes).collect()
}

/// What local and central headers of a stored file have in common.
fn common(name: &str, content: &[u8]) -> Vec<u8> {
    let size = content.len() as u32;
    numbers(&[
        (10, 2),
        (0, 2),
        (0, 2),
        (0x6000, 2),
        (0x5000, 2),
        (crc32fast::hash(content), 4),
        (size, 4),
        (size, 4),
        (name.len() as u32, 2),
        (0, 2),
    ])
}

/// Local header and data of a stored file.
fn local(name: &str, content: &[u8]) -> Vec<u8> {
    [
        b"PK\x03\x04",
        &*common(name, content),
        name.as_bytes(),
        content,
    ]
    .concat()
}

/// The entry for it in the central directory.
fn central(name: &str, content: &[u8], offset: usize) -> Vec<u8> {
    let rest = numbers(&[(0, 2), (0, 2), (0, 2), (0, 4), (offset as u32, 4)]);
    let made_by = [20, 0];
    let common = common(name, content);
    [b"PK\x01\x02", &made_by[..], &common, &rest, name.as_bytes()].concat()
}

/// Local headers with data, then the directory made of `list`.
fn join(mut data: Vec<u8>, list: &[Vec<u8>]) -> Vec<u8> {
    let start = data.len() as u32;
    let count = list.len() as u32;
    let list = list.concat();
    data.extend(&list);
    data.extend(b"PK\x05\x06");
    let size = list.len() as u32;
    data.extend(numbers(&[
        (0, 4),
        (count, 2),
        (count, 2),
        (size, 4),
        (start, 4),
        (0, 2),
    ]));
    data
}

fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut data = Vec::new();
    let mut list = Vec::new();
    for (name, content) in files {
        list.push(central(name, content, data.len()));
        data.extend(local(name, content));
    }
    join(data, &list)
}

fn position(data: &[u8], needle: &[u8]) -> usize {
    let found = data.windows(needle.len()).position(|w| w == needle);
    found.expect("the archive should contain this")
}

fn open_with(data: Vec<u8>, lenient: bool, ctx: &Ctx) -> Result<Archive, Error> {
    let source: SharedSource = Arc::new(data);
    let options = OpenOptions {
        lenient,
        passwords: Arc::new(Passwords::new([Password::new("secret")])),
        ..OpenOptions::default()
    };
    engine().open_input(Input::from_source(source, "test.zip"), &options, ctx)
}

/// Names with contents or error codes, and the codes of all warnings.
type Found = (Vec<(String, Result<Vec<u8>, ErrorCode>)>, Vec<&'static str>);

fn read(archive: &mut Archive, ctx: &Ctx) -> Found {
    let mut files = Vec::new();
    let mut sink = |entry: &Entry, data: &mut dyn Read| {
        let mut content = Vec::new();
        let result = data.read_to_end(&mut content);
        let result = result.map(|_| content).map_err(|e| Error::from(e).code());
        files.push((entry.path.clone(), result));
        Ok(Flow::Continue)
    };
    archive
        .read_entries(&Selection::All, ctx, &mut sink)
        .unwrap();
    let warnings = ctx.warnings().iter().map(|w| w.code).collect();
    (files, warnings)
}

fn unpack(data: Vec<u8>, lenient: bool) -> Result<Found, ErrorCode> {
    let ctx = Ctx::default();
    let mut archive = open_with(data, lenient, &ctx).map_err(|e| e.code())?;
    Ok(read(&mut archive, &ctx))
}

fn good(name: &str, content: &[u8]) -> (String, Result<Vec<u8>, ErrorCode>) {
    (name.to_owned(), Ok(content.to_vec()))
}

fn bad(name: &str, code: ErrorCode) -> (String, Result<Vec<u8>, ErrorCode>) {
    (name.to_owned(), Err(code))
}

const FILES: &[(&str, &[u8])] = &[("a.txt", b"first"), ("dir/", b""), ("dir/b.txt", b"second")];

fn all_good() -> Vec<(String, Result<Vec<u8>, ErrorCode>)> {
    let name = |name: &str| name.trim_end_matches('/').to_owned();
    FILES.iter().map(|(n, c)| good(&name(n), c)).collect()
}

#[test]
fn the_archives_of_these_tests_are_valid() {
    assert_eq!(unpack(archive(FILES), false), Ok((all_good(), vec![])));
}

#[test]
fn data_around_the_archive() {
    let program = [b"MZ", &*vec![0x90; 1000]].concat();
    // Offsets counting from the beginning of the archive or of the file.
    let mut moved = archive(FILES);
    let end = moved.len() - 22;
    for at in [0, 1, 2] {
        let mut rest = 0;
        for _ in 0..=at {
            rest += position(&moved[rest..], b"PK\x01\x02") + 4;
        }
        let offset = &mut moved[rest + 38..rest + 42];
        let value = u32::from_le_bytes(offset.try_into().unwrap()) + 1002;
        offset.copy_from_slice(&value.to_le_bytes());
    }
    let start = u32::from_le_bytes(moved[end + 16..end + 20].try_into().unwrap()) + 1002;
    moved[end + 16..end + 20].copy_from_slice(&start.to_le_bytes());
    for data in [archive(FILES), moved] {
        let data = [&*program, &data].concat();
        let ctx = Ctx::default();
        let mut archive = open_with(data, false, &ctx).unwrap();
        assert_eq!(archive.info().sfx_offset, 1002);
        assert_eq!(read(&mut archive, &ctx), (all_good(), vec![]));
    }

    let mut data = archive(FILES);
    data.extend([0; 500]);
    assert_eq!(unpack(data, false), Ok((all_good(), vec!["trailing_data"])));
}

/// Some programs unpack what they come across instead of what is listed.
#[test]
fn files_that_are_not_listed_are_reported() {
    let hidden = local("hidden", b"evil");
    let (first, folder, last) = (FILES[0], FILES[1], FILES[2]);
    for place in 0..4 {
        let mut data = Vec::new();
        let mut list = Vec::new();
        for (n, (name, content)) in [first, folder, last].into_iter().enumerate() {
            if n == place {
                data.extend(&hidden);
            }
            list.push(central(name, content, data.len()));
            data.extend(local(name, content));
        }
        if place == 3 {
            data.extend(&hidden);
        }
        let found = unpack(join(data, &list), false);
        assert_eq!(found, Ok((all_good(), vec!["hidden_data"])), "{place}");
    }
    let found = unpack(join(hidden, &[]), false);
    assert_eq!(found, Ok((vec![], vec!["hidden_data"])));
}

#[test]
fn sizes_behind_the_data_are_nothing_hidden() {
    for in_both in [true, false] {
        let mut data = Vec::new();
        let mut list = Vec::new();
        for (name, content) in FILES {
            let mut central = central(name, content, data.len());
            let mut local = local(name, content);
            let sums = local[14..26].to_vec();
            local[14..26].fill(0);
            local[6] |= 8;
            if in_both {
                central[8] |= 8;
            }
            list.push(central);
            data.extend(local);
            data.extend(b"PK\x07\x08");
            data.extend(sums);
        }
        let found = unpack(join(data, &list), false);
        assert_eq!(found, Ok((all_good(), vec![])), "{in_both}");
    }
}

#[test]
fn something_like_an_end_inside_the_comment() {
    let with_comment = |comment: &[u8]| {
        let mut data = archive(FILES);
        let at = data.len() - 2;
        data[at..].copy_from_slice(&(comment.len() as u16).to_le_bytes());
        data.extend(comment);
        data
    };
    // It does not lead to a list of files.
    let end = numbers(&[(0, 4), (1, 2), (1, 2), (50, 4), (10, 4), (0, 2)]);
    let fake = [b"PK\x05\x06", &*end].concat();
    let ctx = Ctx::default();
    let mut archive_with_fake = open_with(with_comment(&fake), false, &ctx).unwrap();
    assert!(archive_with_fake.info().comment.is_some());
    assert_eq!(read(&mut archive_with_fake, &ctx), (all_good(), vec![]));
    // It is an archive of its own. Info-ZIP and Python show that one, too.
    let inner = archive(&[("inner", b"text")]);
    let found = unpack(with_comment(&inner), false);
    let files = vec![good("inner", b"text")];
    assert_eq!(found, Ok((files, vec!["hidden_data"])));
}

#[test]
fn headers_that_contradict_each_other() {
    let patched = |offset: usize, bytes: &[u8]| {
        let mut data = archive(FILES);
        data[offset..offset + bytes.len()].copy_from_slice(bytes);
        data
    };
    let with_first = |code| {
        let mut files = all_good();
        files[0] = bad("a.txt", code);
        files
    };
    // The name in the local header.
    let result = unpack(patched(30, b"X"), false);
    assert_eq!(result, Ok((all_good(), vec!["header_mismatch"])));
    // The size.
    let result = unpack(patched(22, &[9]), false);
    assert_eq!(result, Ok((all_good(), vec!["header_mismatch"])));
    // The method.
    let result = unpack(patched(8, &[8]), false);
    assert_eq!(result, Ok((with_first(ErrorCode::Corrupt), vec![])));
    // The flag for encryption.
    let result = unpack(patched(6, &[1]), false);
    assert_eq!(result, Ok((with_first(ErrorCode::Corrupt), vec![])));
    // No header at all.
    let result = unpack(patched(0, b"XX"), false);
    assert_eq!(result, Ok((with_first(ErrorCode::Corrupt), vec![])));
}

#[test]
fn one_bad_byte_of_a_local_signature_can_be_recovered() {
    for i in 0..4 {
        let mut data = archive(FILES);
        data[i] ^= 0x40;
        assert_eq!(
            unpack(data.clone(), false).unwrap().0[0],
            bad("a.txt", ErrorCode::Corrupt)
        );
        assert_eq!(
            unpack(data.clone(), true),
            Ok((all_good(), vec!["header_mismatch"]))
        );
        // A second disagreement means it may be a different file.
        for at in [(i + 1) % 4, 6, 8, 14, 18, 22, 30] {
            let mut other = data.clone();
            other[at] ^= 1;
            assert_eq!(
                unpack(other, true).unwrap().0[0],
                bad("a.txt", ErrorCode::Corrupt)
            );
        }
        data[35] ^= 1;
        assert_eq!(
            unpack(data, true).unwrap().0[0],
            bad("a.txt", ErrorCode::ChecksumMismatch)
        );
    }
}

/// Other files stay readable, and the user learns what is missing.
#[test]
fn wrong_and_unsupported_methods_are_named() {
    let encrypted = 1 | 1 << 6;
    // The actual contents are plain text, too short even for a WavPack block.
    for (method, flags, name, code) in [
        (94, 0, "MP3 (packMP3)", ErrorCode::Corrupt),
        (96, 0, "JPEG (WinZip)", ErrorCode::Corrupt),
        (97, 0, "WavPack", ErrorCode::Truncated),
        (10, 0, "PKWARE Implode", ErrorCode::UnsupportedMethod),
        (200, 0, "method 200", ErrorCode::UnsupportedMethod),
        (
            8,
            encrypted,
            "PKWARE encryption Deflate",
            ErrorCode::UnsupportedMethod,
        ),
    ] {
        let mut data = archive(FILES);
        let list = position(&data, b"PK\x01\x02");
        for at in [6, list + 8] {
            data[at..at + 4].copy_from_slice(&[flags, 0, method, 0]);
        }
        let ctx = Ctx::default();
        let mut archive = open_with(data, false, &ctx).unwrap();
        assert_eq!(archive.entries()[0].method.as_deref(), Some(name));
        let mut files = all_good();
        files[0] = bad("a.txt", code);
        assert_eq!(read(&mut archive, &ctx), (files, vec![]), "{name}");
    }
}

/// Not only in the middle, but also where the decoders begin.
#[test]
fn packed_data_that_ends_too_early() {
    let starts: [(u8, &[u8]); 4] = [
        (8, &[0x4b]),
        (12, b"BZh91AY&"),
        (14, &[9, 20, 5, 0, 0x5d, 0, 0, 1, 0, 0]),
        (98, &[0x17, 0, 0]),
    ];
    for (method, start) in starts {
        let mut data = archive(&[("a", start)]);
        for (at, size) in [(8, 22), (position(&data, b"PK\x01\x02") + 10, 24)] {
            data[at] = method;
            // What it would be unpacked.
            let size = if at == 8 { size } else { at - 10 + size };
            data[size..size + 4].copy_from_slice(&1000u32.to_le_bytes());
        }
        let expected = vec![bad("a", ErrorCode::Truncated)];
        assert_eq!(unpack(data, false), Ok((expected, vec![])), "{method}");
    }
}

#[test]
fn wrong_checksums_and_sizes() {
    let content = b"first";
    let mut data = archive(FILES);
    let at = position(&data, content);
    data[at] ^= 1;
    let (files, _) = unpack(data, false).unwrap();
    assert_eq!(files[0], bad("a.txt", ErrorCode::ChecksumMismatch));
    assert_eq!(files[1..], all_good()[1..]);

    // The first file claims to be longer than there is room.
    let mut data = archive(FILES);
    let list = position(&data, b"PK\x01\x02");
    for at in [18, 22, list + 20, list + 24] {
        data[at] = 50;
    }
    let (files, _) = unpack(data, false).unwrap();
    assert_eq!(files[0], bad("a.txt", ErrorCode::Corrupt));
    assert_eq!(files[2], all_good()[2]);
}

#[test]
fn files_that_share_data() {
    let content = b"shared by two";
    let data = local("a", content);
    let list = [central("a", content, 0), central("a", content, 0)];
    let data = join(data, &list);
    let corrupt = bad("a", ErrorCode::Corrupt);
    let result = unpack(data.clone(), false).unwrap().0;
    assert_eq!(result, [corrupt.clone(), corrupt]);
    let result = unpack(data, true).unwrap().0;
    assert_eq!(result, [good("a", content), good("a", content)]);

    // One file inside of another.
    let inner = local("inner", b"small");
    let data = local("outer", &inner);
    let offset = data.len() - inner.len();
    let list = [
        central("outer", &inner, 0),
        central("inner", b"small", offset),
    ];
    let result = unpack(join(data, &list), false).unwrap().0;
    let outer = bad("outer", ErrorCode::Corrupt);
    assert_eq!(result, [outer, good("inner", b"small")]);
}

#[test]
fn cut_off_archives_can_be_salvaged() {
    let whole = archive(FILES);
    let list = position(&whole, b"PK\x01\x02");
    for len in [list, list + 60, whole.len() - 1] {
        let data = whole[..len].to_vec();
        assert_eq!(unpack(data.clone(), false), Err(ErrorCode::Truncated));
        let ctx = Ctx::default();
        let mut archive = open_with(data, true, &ctx).unwrap();
        assert!(archive.info().damaged);
        assert_eq!(read(&mut archive, &ctx).0, all_good());
    }
    // In the middle of the last file.
    let data = whole[..list - 3].to_vec();
    let (files, _) = unpack(data, true).unwrap();
    assert_eq!(files[..2], all_good()[..2]);
    assert_eq!(files[2], bad("dir/b.txt", ErrorCode::Truncated));
}

#[test]
fn salvaging_finds_sizes_behind_the_data() {
    for (signature, wide) in [(true, false), (false, false), (true, true), (false, true)] {
        let mut data = Vec::new();
        for (name, content) in FILES {
            let mut entry = local(name, content);
            entry[6] = 8;
            entry[14..26].fill(0);
            if signature {
                entry.extend(b"PK\x07\x08");
            }
            entry.extend(crc32fast::hash(content).to_le_bytes());
            for _ in 0..2 {
                entry.extend((content.len() as u32).to_le_bytes());
                entry.extend(vec![0; if wide { 4 } else { 0 }]);
            }
            data.extend(entry);
        }
        // The beginning of what follows tells where an entry ends.
        data.extend(b"PK\x01\x02");
        let result = unpack(data, true).unwrap().0;
        assert_eq!(result, all_good(), "signature {signature}, wide {wide}");
    }
}

#[test]
fn a_wrong_size_does_not_hide_the_files_behind() {
    // Some programs write the sizes in front of the data as well as behind it.
    for (flags, descriptor) in [(0, 0), (8, 12), (8, 16), (8, 20), (8, 24)] {
        let mut data = Vec::new();
        for (name, content) in FILES {
            let mut entry = local(name, content);
            entry[6] = flags;
            let mut behind = Vec::new();
            if descriptor % 8 == 0 {
                behind.extend(b"PK\x07\x08");
            }
            behind.extend(crc32fast::hash(content).to_le_bytes());
            behind.extend([0; 16]);
            entry.extend(&behind[..descriptor]);
            data.extend(entry);
        }
        assert_eq!(unpack(data.clone(), true).unwrap().0, all_good());
        data[19] = 1;
        let (files, _) = unpack(data, true).unwrap();
        assert!(files[0].1.is_err());
        assert_eq!(files[1..], all_good()[1..], "descriptor: {descriptor}");
    }
}

#[test]
fn salvaging_copes_with_impossible_sizes() {
    for flags in [0, 8] {
        for size in [u64::MAX, u64::MAX - 40, 1 << 63] {
            let mut data = local("huge", b"");
            data[6] = flags;
            data[18..26].fill(0xff);
            data[28] = 20;
            data.extend(numbers(&[(1, 2), (16, 2)]));
            data.extend(size.to_le_bytes().repeat(2));
            data.extend(local("a", b"behind"));
            let (files, _) = unpack(data, true).unwrap();
            assert!(files[0].1.is_err());
            assert_eq!(files[1..], [good("a", b"behind")]);
        }
    }
}

/// Counts what is read from an archive.
struct Counting {
    data: Vec<u8>,
    read: Arc<AtomicU64>,
}

impl Source for Counting {
    fn size(&self) -> u64 {
        self.data.size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.data.read_at(offset, buf)?;
        self.read.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

#[test]
fn headers_leading_nowhere_do_not_take_long_to_salvage() {
    const SIZE: usize = 4 << 20;
    // The first ones tell of too much data, the others of a size that never comes.
    for (flags, packed) in [(0, SIZE as u32 / 2), (8, 0)] {
        let mut header = local("a", b"");
        header[6] = flags;
        header[18..22].copy_from_slice(&packed.to_le_bytes());
        let mut data = header.repeat(2000);
        data.resize(SIZE, 0);
        let read = Arc::new(AtomicU64::new(0));
        let source = Counting {
            data,
            read: Arc::clone(&read),
        };
        let options = OpenOptions {
            lenient: true,
            ..OpenOptions::default()
        };
        let input = Input::from_source(Arc::new(source), "test.zip");
        let archive = engine().open_input(input, &options, &Ctx::default());
        assert_eq!(archive.unwrap().entries().len(), 2000);
        let read = read.load(Ordering::Relaxed) / SIZE as u64;
        assert!(read < 20, "read {read} times");
    }
}

#[test]
fn files_in_other_volumes_stay_readable() {
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let contents: [&[u8]; 3] = [b"one", b"two", b"three"];
    let mut first = b"PK\x07\x08".to_vec();
    first.extend(local("1", contents[0]));
    let second = local("2", contents[1]);
    let mut last = local("3", contents[2]);
    let start = last.len() as u32;
    for (volume, offset) in [(0, 4), (1, 0), (2, 0)] {
        let name = (volume + 1).to_string();
        let mut record = central(&name, contents[volume], offset);
        record[34] = volume as u8;
        last.extend(record);
    }
    let size = last.len() as u32 - start;
    last.extend(b"PK\x05\x06");
    last.extend(numbers(&[
        (2, 2),
        (2, 2),
        (3, 2),
        (3, 2),
        (size, 4),
        (start, 4),
        (0, 2),
    ]));
    let write = |name: &str, data: &[u8]| std::fs::write(path(name), data).unwrap();
    write("a.z01", &first);
    write("a.z02", &second);
    write("a.zip", &last);
    let read_from = |name: &str| {
        let ctx = Ctx::default();
        let mut archive = engine().open(path(name), &OpenOptions::default(), &ctx)?;
        let (files, warnings) = read(&mut archive, &ctx);
        let volumes = archive.info().volumes.len();
        Ok::<_, Error>((files, warnings, volumes))
    };
    let complete = [good("1", b"one"), good("2", b"two"), good("3", b"three")];
    for name in ["a.z01", "a.z02", "a.zip"] {
        let (files, warnings, volumes) = read_from(name).unwrap();
        assert_eq!((&files[..], volumes), (&complete[..], 3), "{name}");
        assert!(warnings.is_empty());
    }

    std::fs::remove_file(path("a.z02")).unwrap();
    for name in ["a.z01", "a.zip"] {
        let (files, warnings, volumes) = read_from(name).unwrap();
        assert_eq!(files[0], complete[0]);
        assert_eq!(files[1], bad("2", ErrorCode::MissingVolume));
        assert_eq!(files[2], complete[2]);
        assert_eq!((warnings, volumes), (vec!["missing_volume"], 2));
    }

    std::fs::remove_file(path("a.zip")).unwrap();
    let error = read_from("a.z01").unwrap_err();
    assert_eq!(error.code(), ErrorCode::MissingVolume);
    assert_eq!(error.path().and_then(Path::file_name).unwrap(), "a.zip");
}

#[test]
fn archives_cut_into_pieces_by_other_programs() {
    let dir = tempfile::tempdir().unwrap();
    let data = archive(FILES);
    let third = data.len() / 3;
    let pieces = [&data[..third], &data[third..2 * third], &data[2 * third..]];
    for names in [
        ["w.zip", "w.z01", "w.z02"],
        ["x.zip", "x.z02", "x.z03"],
        ["h.haozip01.zip", "h.haozip02.zip", "h.haozip03.zip"],
        ["n.zip.001", "n.zip.002", "n.zip.003"],
    ] {
        for (name, piece) in names.iter().zip(pieces) {
            std::fs::write(dir.path().join(name), piece).unwrap();
        }
        for name in names {
            let ctx = Ctx::default();
            let archive = engine().open(dir.path().join(name), &OpenOptions::default(), &ctx);
            let mut archive = archive.unwrap_or_else(|e| panic!("{name}: {e:?}"));
            assert_eq!(archive.info().volumes.len(), 3, "{name}");
            assert_eq!(read(&mut archive, &ctx), (all_good(), vec![]), "{name}");
        }
    }
}

#[test]
fn limits_are_kept() {
    let sample = |name: &str| {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        std::fs::read(dir.join(name)).unwrap()
    };
    let limits = Limits {
        max_decoder_memory: Some(10_000),
        ..Limits::default()
    };
    let ctx = Ctx::builder().limits(limits).build();
    let mut methods = open_with(sample("7zip-methods.zip"), false, &ctx).unwrap();
    let files = read(&mut methods, &ctx).0;
    let refused: Vec<_> = files
        .iter()
        .filter(|(_, result)| *result == Err(ErrorCode::LimitExceeded))
        .map(|(name, _)| &**name)
        .collect();
    assert_eq!(refused, ["LZMA.txt", "PPMd.txt"]);

    let limits = Limits {
        max_entries: Some(2),
        ..Limits::default()
    };
    let ctx = Ctx::builder().limits(limits).build();
    let error = open_with(archive(FILES), false, &ctx).unwrap_err();
    assert_eq!(error.code(), ErrorCode::LimitExceeded);
}

/// Damaged versions of a sample for every method must not cause any trouble.
#[test]
fn damaged_samples() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    for file in std::fs::read_dir(&dir).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "zip") {
            let data = std::fs::read(&path).unwrap();
            mutate(&engine(), &data, "x.zip", 250);
        }
    }
    for name in [
        "packmp3-mono_44100_032.zipx",
        "winzip21-96.zipx",
        "wavpack/waves.zipx",
    ] {
        let data = std::fs::read(dir.join(name)).unwrap();
        mutate(&engine(), &data, "x.zipx", 64);
    }
}
