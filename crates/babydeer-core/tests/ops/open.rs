//! Finding, opening and listing archives, some of which only pretend to be one.

use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};

use babydeer_core::{
    Ctx, Engine, EntryKind, Error, ErrorCode, Limits, Result,
    engine::Archive,
    format::{Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe},
    reader::{ArchiveReader, Selection},
    testing::TestBox,
};

use crate::{
    DIR, FILE, PATIENCE, encrypt_with, engine,
    fake::{self, Fake},
    files, hardlink, in_memory, open, store, with_password,
};

fn open_data(engine: &Engine, data: Vec<u8>, name: &str) -> Result<Archive> {
    let input = Input::from_source(Arc::new(data), name);
    engine.open_input(input, &OpenOptions::default(), &Ctx::default())
}

/// Takes everything with its magic number for an archive and then cannot open
/// it.
#[derive(Default)]
struct Hopeful {
    probed: AtomicUsize,
    opened: AtomicUsize,
    first_volume: Option<&'static str>,
}

static HOPEFUL: [FormatInfo; 1] = [FormatInfo {
    id: "hopeful",
    name: "Hopeful",
    extensions: &["hope"],
    mime_types: &[],
    write: None,
}];

impl FormatHandler for Hopeful {
    fn formats(&self) -> &'static [FormatInfo] {
        &HOPEFUL
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        self.probed.fetch_add(1, Ordering::Relaxed);
        let found = probe.starts_with(b"HOPE!");
        found.then_some((&HOPEFUL[0], Confidence::STRONG))
    }

    fn embedded_magic(&self) -> &'static [&'static [u8]] {
        &[b"HOPE"]
    }

    fn open(
        &self,
        _format: &'static FormatInfo,
        _input: Input,
        _options: &OpenOptions,
        _ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        self.opened.fetch_add(1, Ordering::Relaxed);
        Err(Error::corrupt("this is not what it looked like"))
    }

    fn first_volume(&self, path: &Path) -> Option<PathBuf> {
        let is_volume = path.extension().is_some_and(|ext| ext == "v02");
        let first = self.first_volume.filter(|_| is_volume)?;
        Some(path.with_extension(first))
    }
}

/// A Windows program that ends at `len`, according to its only section.
fn program(len: usize) -> Vec<u8> {
    let mut program = vec![0; len];
    program[..2].copy_from_slice(b"MZ");
    program[0x3c] = 0x40;
    program[0x40..0x44].copy_from_slice(b"PE\0\0");
    program[0x46] = 1;
    let section = 0x40 + 24;
    let start = 0x200u32;
    program[section + 16..section + 20].copy_from_slice(&(len as u32 - start).to_le_bytes());
    program[section + 20..section + 24].copy_from_slice(&start.to_le_bytes());
    program
}

#[test]
fn an_archive_behind_a_program_of_any_size_is_found() {
    let mut data = program(9 << 20);
    data.extend(b"some padding");
    let offset = data.len() as u64;
    data.extend(TestBox::build(&[("a.txt", FILE, b"inside")]));
    let archive = open_data(&engine(), data, "setup.exe").unwrap();
    assert_eq!(archive.info().sfx_offset, offset);
    assert_eq!(archive.entries()[0].path, "a.txt");
}

#[test]
fn programs_that_do_not_say_where_they_end_are_searched() {
    for program in [
        &b"MZ this is a fake program "[..],
        b"#!/bin/sh\ntail -c +9\n",
    ] {
        let mut data = program.repeat(100);
        let offset = data.len() as u64;
        data.extend(TestBox::build(&[("a.txt", FILE, b"inside")]));
        let mut archive = open_data(&engine(), data, "setup.exe").unwrap();
        assert_eq!(archive.info().sfx_offset, offset);
        let view = archive.read_to_vec(0, 100, &Ctx::default()).unwrap();
        assert_eq!(view, (b"inside".to_vec(), false));
    }
}

/// The test box, but recognised by something in the middle of its signature.
struct KnownLater;

impl FormatHandler for KnownLater {
    fn formats(&self) -> &'static [FormatInfo] {
        TestBox.formats()
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        TestBox.probe(probe)
    }

    fn open(
        &self,
        format: &'static FormatInfo,
        input: Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        TestBox.open(format, input, options, ctx)
    }

    fn embedded_magic(&self) -> &'static [&'static [u8]] {
        &[b"BOX1"]
    }

    fn embedded_magic_offset(&self) -> usize {
        4
    }
}

#[test]
fn a_signature_need_not_be_at_the_beginning_of_an_archive() {
    let engine = Engine::new(vec![Arc::new(KnownLater)]);
    // The second one begins with a signature that has nothing in front of it.
    for mut data in [program(100_000), b"MZBOX1 and more".repeat(100)] {
        let offset = data.len() as u64;
        data.extend(TestBox::build(&[("a.txt", FILE, b"inside")]));
        let archive = open_data(&engine, data, "setup.exe").unwrap();
        assert_eq!(archive.info().sfx_offset, offset);
        assert_eq!(archive.entries()[0].path, "a.txt");
    }
}

#[test]
fn an_archive_among_the_resources_of_a_program_is_found() {
    let mut data = program(100_000);
    let inner = TestBox::build(&[("a.txt", FILE, b"inside")]);
    let offset = data.len() - inner.len();
    data[offset..].copy_from_slice(&inner);
    // Such as a signature.
    data.extend([1; 1000]);
    // The test box reads up to the end of the file, so the signature is garbage
    // to it, and only a tolerant reader accepts that.
    let options = OpenOptions {
        lenient: true,
        ..OpenOptions::default()
    };
    let input = Input::from_source(Arc::new(data), "setup.exe");
    let archive = engine().open_input(input, &options, &Ctx::default());
    assert_eq!(archive.unwrap().info().sfx_offset, offset as u64);
}

#[test]
fn searching_a_program_for_archives_does_not_take_forever() {
    // Full of beginnings of archives that cannot be opened, or do not even look
    // like one on closer inspection.
    for (content, opened) in [("HOPE!", 32), ("HOPE?", 0)] {
        let hopeful = Arc::new(Hopeful::default());
        let engine = Engine::new(vec![hopeful.clone(), Arc::new(TestBox)]);
        let mut data = program(1000);
        data.extend(content.repeat(1_000_000).bytes());
        let started = Instant::now();
        let e = open_data(&engine, data, "setup.exe").unwrap_err();
        assert!(started.elapsed() < PATIENCE);
        assert_eq!(e.code(), ErrorCode::UnknownFormat);
        assert_eq!(hopeful.opened.load(Ordering::Relaxed), opened);
        assert!(hopeful.probed.load(Ordering::Relaxed) <= 1001);
    }
}

#[test]
fn problems_of_an_embedded_archive_are_reported() {
    let dir = tempfile::tempdir().unwrap();
    let request = babydeer_core::ops::CreateRequest {
        output: dir.path().join("a.tbox"),
        inputs: files(dir.path(), &[("a.txt", "a")]),
        options: babydeer_core::writer::CreateOptions {
            encrypt_names: true,
            ..encrypt_with("pw")
        },
        ..babydeer_core::ops::CreateRequest::default()
    };
    engine()
        .create_from_files(&request, &Ctx::default())
        .unwrap();
    let mut data = program(1000);
    data.extend(fs::read(&request.output).unwrap());
    let path = dir.path().join("setup.exe");
    fs::write(&path, data).unwrap();
    let result = engine().open(&path, &OpenOptions::default(), &Ctx::default());
    assert_eq!(result.unwrap_err().code(), ErrorCode::PasswordRequired);
    let archive = open(&path, &with_password("pw"));
    assert_eq!(archive.entries().len(), 1);
}

#[test]
fn a_failed_download_is_called_that_whatever_its_name_is() {
    for (data, code) in [
        ("", ErrorCode::EmptyFile),
        ("<!DOCTYPE html><title>Sign in</title>", ErrorCode::WebPage),
        ("Sign in, please", ErrorCode::UnknownFormat),
    ] {
        for name in ["photos.tbox", "photos"] {
            let e = open_data(&engine(), data.into(), name).unwrap_err();
            assert_eq!(e.code(), code, "{name}: {data:?}");
        }
    }
}

#[test]
fn text_is_not_searched_for_archives() {
    let hopeful = Arc::new(Hopeful::default());
    let engine = Engine::new(vec![hopeful.clone()]);
    let data = "about HOPE! in archives ".repeat(100).into_bytes();
    let e = open_data(&engine, data, "a.txt").unwrap_err();
    assert_eq!(e.code(), ErrorCode::UnknownFormat);
    assert_eq!(hopeful.probed.load(Ordering::Relaxed), 1);
}

#[test]
fn formats_with_the_same_volume_names_do_not_get_in_each_others_way() {
    let dir = tempfile::tempdir().unwrap();
    let handler = |first| -> Arc<dyn FormatHandler> {
        Arc::new(Hopeful {
            first_volume: Some(first),
            ..Hopeful::default()
        })
    };
    let handlers = vec![handler("v00"), handler("v01"), Arc::new(TestBox)];
    let engine = Engine::new(handlers);
    let open = |name: &str| {
        let path = dir.path().join(name);
        engine.open(path, &OpenOptions::default(), &Ctx::default())
    };
    fs::write(dir.path().join("a.v02"), "second").unwrap();
    let e = open("a.v02").unwrap_err();
    assert_eq!(e.code(), ErrorCode::MissingVolume);
    assert_eq!(e.path(), Some(&*dir.path().join("a.v00")));

    let first = store(dir.path().join("a.v01"), &[("x", FILE, b"x")]);
    let archive = open("a.v02").unwrap();
    assert_eq!(archive.path(), Some(&*first));
}

#[test]
fn the_packed_size_is_that_of_all_volumes() {
    let dir = tempfile::tempdir().unwrap();
    let data = TestBox::build(&[("a", FILE, &[1; 1000])]);
    for (number, part) in data.chunks(400).enumerate() {
        let name = format!("a.tbox.{:03}", number + 1);
        fs::write(dir.path().join(name), part).unwrap();
    }
    let archive = open(&dir.path().join("a.tbox.002"), &OpenOptions::default());
    assert_eq!(archive.packed_size(), data.len() as u64);
    assert_eq!(archive.info().volumes.len(), 3);
    assert_eq!(archive.stem(), "a");

    // Also if the format looks for them itself.
    let mut fake = Fake::new(&[]);
    let volumes = files(dir.path(), &[("x.1", "FAKE one"), ("x.2", "two")]);
    fake.info.volumes = volumes.clone();
    let archive = fake
        .engine()
        .open(&volumes[0], &OpenOptions::default(), &Ctx::default());
    assert_eq!(archive.unwrap().packed_size(), 11);
}

#[test]
fn an_absurd_number_of_entries_is_refused() {
    let limits = Limits {
        max_entries: Some(2),
        ..Limits::default()
    };
    let ctx = Ctx::builder().limits(limits).build();
    for (count, allowed) in [(2, true), (3, false)] {
        let fake = Fake::with_sizes(&vec![0; count]);
        let input = Input::from_source(Arc::new(fake::MAGIC.to_vec()), "x.fake");
        let archive = fake
            .engine()
            .open_input(input, &OpenOptions::default(), &ctx);
        assert_eq!(archive.is_ok(), allowed);

        // The same for streams, which are listed later.
        let names: Vec<String> = (0..count).map(|i| i.to_string()).collect();
        let entries: Vec<_> = names.iter().map(|n| (&**n, FILE, &b""[..])).collect();
        let input = Input::from_source(Arc::new(TestBox::build(&entries)), "x.tbox");
        let options = OpenOptions {
            defer_listing: true,
            ..OpenOptions::default()
        };
        let mut archive = engine().open_input(input, &options, &ctx).unwrap();
        let listed = archive.list(&ctx).map_err(|e| e.code());
        let expected = if allowed {
            Ok(())
        } else {
            Err(ErrorCode::LimitExceeded)
        };
        assert_eq!(listed, expected);
    }
}

#[test]
fn viewing_a_file_takes_no_more_memory_than_allowed() {
    let ctx = Ctx::default();
    let mut fake = Fake::with_sizes(&[u64::MAX, 5]);
    fake.content = Arc::new(|_| Box::new(io::repeat(b'x')));
    let mut archive = fake.open();
    let view = archive.read_to_vec(0, 10, &ctx).unwrap();
    assert_eq!(view, (b"x".repeat(10), true));
    // An exact fit is complete.
    fake.content = Arc::new(|_| Box::new(io::repeat(b'x').take(10)));
    let view = fake.open().read_to_vec(0, 10, &ctx).unwrap();
    assert_eq!(view, (b"x".repeat(10), false));

    let limits = Limits {
        max_total_bytes: Some(1000),
        ..Limits::default()
    };
    let strict = Ctx::builder().limits(limits).build();
    let e = archive.read_to_vec(0, u64::MAX, &strict).unwrap_err();
    assert_eq!(e.code(), ErrorCode::LimitExceeded);
    let e = archive.read_to_vec(2, 10, &ctx).unwrap_err();
    assert_eq!(e.code(), ErrorCode::NotFound);
}

#[test]
fn a_file_in_a_stream_can_be_viewed_before_it_is_listed() {
    let entries = [("a", FILE, &b"content"[..]), ("b", hardlink("a"), b"")];
    let input = Input::from_source(Arc::new(TestBox::build(&entries)), "x.tbox");
    let options = OpenOptions {
        defer_listing: true,
        ..OpenOptions::default()
    };
    let ctx = Ctx::default();
    let mut archive = engine().open_input(input, &options, &ctx).unwrap();
    let view = archive.read_to_vec(1, 100, &ctx).unwrap();
    assert_eq!(view, (b"content".to_vec(), false));
}

#[test]
fn choosing_a_folder_includes_its_content() {
    let archive = in_memory(&[
        ("a", DIR, b""),
        ("a/x", FILE, b""),
        ("a/b/y", FILE, b""),
        ("ab", FILE, b""),
        ("A/z", FILE, b""),
    ]);
    let chosen = |indices: &[usize]| {
        let selection = indices.iter().copied().collect();
        archive.with_children(&selection)
    };
    assert_eq!(chosen(&[0]), Selection::from_iter([0, 1, 2]));
    assert_eq!(chosen(&[2, 3]), Selection::from_iter([2, 3]));
    assert_eq!(archive.with_children(&Selection::All), Selection::All);
}

#[test]
fn choosing_folders_is_quick_however_deep_they_are() {
    // Thousands of folders in each other, a long name in every one of them.
    let slashes = "/".repeat(1000);
    let mut names: Vec<String> = (0..1000)
        .map(|depth| format!("d{}", "/d".repeat(depth)))
        .collect();
    let folders = names.len();
    names.extend((0..20_000).map(|i| format!("d/x{slashes}{i}")));
    names.push("elsewhere".into());
    let entries = names.iter().enumerate();
    let entries: Vec<(&str, EntryKind, &[u8])> = entries
        .map(|(i, name)| (&**name, if i < folders { DIR } else { FILE }, &b""[..]))
        .collect();
    let archive = in_memory(&entries);
    let started = Instant::now();
    let chosen = archive.with_children(&(0..folders).collect());
    assert!(started.elapsed() < PATIENCE, "{:?}", started.elapsed());
    assert_eq!(chosen, (0..names.len() - 1).collect::<Selection>());
}
