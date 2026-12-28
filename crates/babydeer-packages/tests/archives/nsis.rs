use std::{
    io::{self, Read, Write},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use babydeer_core::{
    Ctx, Entry, EntryKind, ErrorCode, Result,
    engine::Archive,
    format::{Input, OpenOptions},
    reader::{Flow, Selection},
    source::Source,
    testing::mutate,
};

use super::{engine, fixture, open, read_all};

/// Where the data begins in the installers that the fixtures come from.
const PROGRAM_LEN: usize = 97_792;

/// A program with nothing in it, that ends after `len` bytes.
fn program(len: usize) -> Vec<u8> {
    let mut program = vec![0; len];
    program[..2].copy_from_slice(b"MZ");
    program[0x3c] = 0x40;
    program[0x40..0x44].copy_from_slice(b"PE\0\0");
    // One section, whose table follows at once.
    program[0x46] = 1;
    program[0x58 + 16..][..4].copy_from_slice(&(len as u32).to_le_bytes());
    program
}

fn with_program(data: &[u8], len: usize) -> Vec<u8> {
    let mut installer = program(len);
    installer.extend(data);
    fix_checksum(&mut installer);
    installer
}

fn fix_checksum(installer: &mut [u8]) {
    let end = installer.len() - 4;
    let checksum = crc32fast::hash(&installer[512..end]);
    installer[end..].copy_from_slice(&checksum.to_le_bytes());
}

fn installer(name: &str) -> Vec<u8> {
    with_program(&fixture(&format!("nsis/{name}.nsis")), 1024)
}

fn unpack(data: Vec<u8>) -> Vec<(Entry, Vec<u8>)> {
    let mut archive = open(data, "setup.exe", false).unwrap();
    assert_eq!(archive.format().id, "nsis");
    let targets = archive.link_targets();
    let all = read_all(&mut archive);
    let content = |index: usize| all[index].1.as_ref().unwrap().clone();
    let files = all.iter().map(|(entry, _)| {
        let holder = targets.get(&entry.index).unwrap_or(&entry.index);
        (entry.clone(), content(*holder))
    });
    files.collect()
}

fn readme() -> Vec<u8> {
    let line = |i: u32| format!("{} green bottles\r\n", i * 7919 % 997);
    (0..60).map(line).collect::<String>().into_bytes()
}

/// Read some of the files without looking at them.
fn skim(archive: &mut Archive, selection: &Selection) -> Result<usize> {
    let mut read = 0;
    let result = archive.read_entries(
        selection,
        &Ctx::default(),
        &mut |_: &Entry, data: &mut dyn Read| {
            io::copy(data, &mut io::sink())?;
            read += 1;
            Ok(Flow::Continue)
        },
    );
    result.map(|()| read)
}

/// A solid installer for NSIS 3 without Unicode, with these instructions and strings, and
/// with `items` behind the script.
fn solid(instructions: &[[u32; 7]], strings: &[u8], items: &[u8]) -> Vec<u8> {
    let start = 4 + 8 * 8;
    let end = start + instructions.len() * 28;
    let mut script = 0u32.to_le_bytes().to_vec();
    let blocks = [
        (start, 0),
        (start, 0),
        (start, instructions.len()),
        (end, strings.len()),
        (end + strings.len(), 0),
    ];
    for (at, count) in blocks {
        script.extend((at as u32).to_le_bytes());
        script.extend((count as u32).to_le_bytes());
    }
    script.resize(start, 0);
    let numbers = instructions.iter().flatten();
    script.extend(numbers.flat_map(|number| number.to_le_bytes()));
    script.extend(strings);

    let level = flate2::Compression::fast();
    let mut packed = flate2::write::DeflateEncoder::new(Vec::new(), level);
    let script_len = script.len() as u32;
    packed.write_all(&script_len.to_le_bytes()).unwrap();
    packed.write_all(&script).unwrap();
    packed.write_all(items).unwrap();
    let packed = packed.finish().unwrap();

    // Without a checksum.
    let mut data = 4u32.to_le_bytes().to_vec();
    data.extend(b"\xef\xbe\xad\xdeNullsoftInst");
    data.extend(script_len.to_le_bytes());
    data.extend((28 + packed.len() as u32).to_le_bytes());
    data.extend(packed);
    data
}

/// Of `noise.bin`.
const NOISE: u32 = 3_036_897_856;

#[test]
fn every_method() {
    for method in ["deflate", "bzip2", "lzma"] {
        for kind in ["", "-solid"] {
            let name = format!("{method}{kind}");
            let files = unpack(installer(&name));
            let names: Vec<&str> = files.iter().map(|(entry, _)| &entry.path[..]).collect();
            let expected = [
                "readme.txt",
                "noise.bin",
                "empty.dat",
                "sub/a.ini",
                "아기사슴.txt",
                "Lang/copy.txt",
                "Lang/extra/b.ini",
                "$APPDATA/Test/c$d.ini",
                "$PROGRAMFILES64/x.ini",
            ];
            assert_eq!(names, expected, "{name}");
            for (index, (entry, data)) in files.iter().enumerate() {
                match index {
                    0 | 5 => assert!(*data == readme(), "{name}"),
                    1 => assert_eq!(crc32fast::hash(data), NOISE, "{name}"),
                    2 => assert!(data.is_empty()),
                    _ => assert_eq!(data, b"[a]\nb=1\n", "{name}"),
                }
                assert!(entry.meta.modified.is_some());
                let is_copy = matches!(entry.meta.kind, EntryKind::Copy { .. });
                assert!(!is_copy || !kind.is_empty());
            }
        }
    }
}

#[test]
fn an_uninstaller_is_put_together() {
    let data = with_program(&fixture("nsis/uninstaller.nsis"), PROGRAM_LEN);
    let mut files = unpack(data);
    let (entry, uninstaller) = files.pop().unwrap();
    assert_eq!(entry.path, "uninst.exe");
    assert_eq!(uninstaller.len(), 98_370);
    // As 7-Zip has it, except for the missing program.
    let (program, data) = uninstaller.split_at(PROGRAM_LEN);
    assert_eq!(crc32fast::hash(data), 3_932_905_617);
    assert!(program.starts_with(b"MZ"));
    let icons = &program[95_165..96_549];
    assert!(icons.iter().filter(|byte| **byte != 0).count() > 400);
}

/// Data that was found in something that is not a program as we know it.
#[test]
fn an_uninstaller_needs_the_program() {
    let data = fixture("nsis/uninstaller.nsis");
    let mut archive = open(data, "x", false).unwrap();
    let all = read_all(&mut archive);
    let (last, others) = all.split_last().unwrap();
    let error = last.1.as_ref().unwrap_err();
    assert_eq!(error.code(), ErrorCode::UnsupportedMethod);
    assert!(others.iter().all(|(_, data)| data.is_ok()));
}

#[test]
fn names_in_a_code_page() {
    let mut data = fixture("nsis/stored-ansi.nsis");
    let at = data.windows(7).position(|w| w == b"ABCDEFG").unwrap();
    // The second half of the last character is a backslash in Japanese.
    data[at..at + 7].copy_from_slice(b"\x95\x5c\x8e\xa6\x83\x5c_");
    let mut archive = open(with_program(&data, 512), "setup.exe", false).unwrap();
    let entry = &archive.entries()[4];
    assert_eq!(entry.path, "表示ソ_.txt");
    assert_eq!(
        entry.raw_path.as_deref(),
        Some(&b"\x95\x5c\x8e\xa6\x83\x5c_.txt"[..])
    );
    assert_eq!(archive.info().variant.as_deref(), Some("NSIS 3"));
    assert_eq!(archive.entries()[0].size, Some(readme().len() as u64));
    assert!(read_all(&mut archive).iter().all(|(_, data)| data.is_ok()));
}

/// The first number in the data of bzip2 is 0x80 here, which is also the mark of an installer
/// that is not solid.
#[test]
fn solid_data_that_looks_like_a_length() {
    let files = unpack(installer("bzip2-solid-80"));
    let files = files
        .iter()
        .map(|(entry, data)| (&entry.path[..], &data[..]));
    let expected = [("a.ini", &b"[a]\n"[..]), ("b.txt", b"hello\n")];
    assert!(files.eq(expected));
}

/// Counts what is read of it.
struct Counted(Vec<u8>, Arc<AtomicU64>);

impl Source for Counted {
    fn size(&self) -> u64 {
        self.0.size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read_at(offset, buf)?;
        self.1.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

/// Two files that replace each other under many names. No entry can be a copy of an earlier
/// one then, but the data is still unpacked only once.
#[test]
fn files_that_are_needed_again_and_again() {
    const NAMES: u32 = 200;
    let mut strings = vec![0];
    let mut instructions = Vec::new();
    for i in 0..NAMES {
        let name = strings.len() as u32;
        strings.extend(format!("{i}\0").into_bytes());
        for item in [0, 9] {
            instructions.push([20, 0, name, item, 0, 0, 0]);
        }
    }
    let noise: Vec<u8> = (0..100_000u32)
        .map(|i| (i.wrapping_mul(i).wrapping_mul(7919) >> 9) as u8)
        .collect();
    let mut items = b"\x05\0\0\0first".to_vec();
    items.extend((noise.len() as u32).to_le_bytes());
    items.extend(&noise);
    let data = solid(&instructions, &strings, &items);

    let (len, read) = (data.len() as u64, Arc::new(AtomicU64::new(0)));
    let input = Input::from_source(Arc::new(Counted(data, Arc::clone(&read))), "setup.exe");
    let mut archive = engine()
        .open_input(input, &OpenOptions::default(), &Ctx::default())
        .unwrap();
    assert_eq!(archive.entries().len(), 2 * NAMES as usize);
    let targets = archive.link_targets();
    read.store(0, Ordering::Relaxed);
    let all = read_all(&mut archive);
    let read = read.load(Ordering::Relaxed);
    assert!(read < 2 * len, "{read} bytes of {len}");
    for (index, (entry, _)) in all.iter().enumerate() {
        let holder = targets.get(&entry.index).unwrap_or(&index);
        let expected = [b"first", &noise[..]][index % 2];
        assert!(all[*holder].1.as_ref().unwrap() == expected, "{index}");
    }
}

/// Instructions take up nothing in packed form, but each makes a long name.
#[test]
fn folders_do_not_keep_the_computer_busy() {
    let strings = [&[0][..], &[b'a'; 8000], &[0]].concat();
    let folders = vec![[11, 1, 1, 0, 0, 0, 0]; 200_000];
    let data = solid(&folders, &strings, b"");
    let error = open(data, "setup.exe", false).err().unwrap();
    assert_eq!(error.code(), ErrorCode::LimitExceeded);
}

#[test]
fn damage_is_noticed() {
    let whole = installer("stored-ansi");
    let mut data = whole.clone();
    let at = data.windows(5).position(|w| w == b"green").unwrap();
    data[at] = b'G';
    let mut archive = open(data.clone(), "setup.exe", false).unwrap();
    // The checksum is that of the whole installer, so one file alone says nothing.
    let first = Selection::Indices([0].into());
    assert_eq!(skim(&mut archive, &first).unwrap(), 1);
    let error = skim(&mut archive, &Selection::All).unwrap_err();
    assert_eq!(error.code(), ErrorCode::ChecksumMismatch);
    let mut archive = open(data, "setup.exe", true).unwrap();
    assert!(read_all(&mut archive).iter().all(|(_, data)| data.is_ok()));

    let cut = whole[..whole.len() - 100].to_vec();
    let error = open(cut.clone(), "setup.exe", false).err().unwrap();
    assert_eq!(error.code(), ErrorCode::Truncated);
    let mut archive = open(cut, "setup.exe", true).unwrap();
    assert!(archive.info().damaged);
    let all = read_all(&mut archive);
    assert!(all[0].1.is_ok());
    let failed = all.iter().filter_map(|(_, data)| data.as_ref().err());
    let codes: Vec<ErrorCode> = failed.map(|e| e.code()).collect();
    assert!(!codes.is_empty());
    assert!(codes.iter().all(|code| *code == ErrorCode::Truncated));
}

/// Every folder is twice as long as the one before.
#[test]
fn names_do_not_grow_without_end() {
    let mut data = fixture("nsis/stored-ansi.nsis");
    let mut set_folder = 11u32.to_le_bytes().to_vec();
    // `$OUTDIR\extra`
    let at = data.windows(6).position(|w| w == b"\\extra").unwrap() - 3;
    data[at..at + 9].copy_from_slice(b"\x03\x96\x80\x03\x96\x80\x03\x96\x80");
    let script = 28 + 4;
    let block = |i: usize| {
        let at = script + 4 + 8 * i;
        u32::from_le_bytes(data[at..at + 4].try_into().unwrap()) as usize
    };
    let (instructions, strings) = (script + block(2), script + block(3));
    set_folder.extend(((at - strings) as u32).to_le_bytes());
    set_folder.extend(1u32.to_le_bytes());
    set_folder.resize(28, 0);
    for at in (instructions + 28..strings - 28 * 4).step_by(28) {
        data[at..at + 28].copy_from_slice(&set_folder);
    }
    let archive = open(with_program(&data, 512), "setup.exe", false).unwrap();
    let longest = archive.entries().iter().map(|entry| entry.path.len()).max();
    assert!(longest.unwrap() <= 8192, "{longest:?}");
}

#[test]
fn hostile_input() {
    for name in [
        "deflate",
        "bzip2-solid",
        "lzma",
        "lzma-solid",
        "stored-ansi",
    ] {
        mutate(&engine(), &installer(name), "setup.exe", 150);
    }
}
