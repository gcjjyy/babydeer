//! Limits, and archives that need something this crate cannot do.

use babydeer_core::{
    ErrorCode::{LimitExceeded, Truncated, UnsupportedFormat, UnsupportedMethod},
    Limits,
};

use super::{
    blocks::{Block, blocks, change, flags_and_compression},
    build::{BitWriter, Code, PackedFile, put_lengths, rar4},
    *,
};

/// Change the header of the file with this number.
fn change_file(archive: &str, number: usize, change_header: impl FnOnce(&mut [u8])) -> Vec<u8> {
    let mut data = load(archive);
    let files: Vec<Block> = blocks(&data).into_iter().filter(Block::is_file).collect();
    change(&mut data, &files[number], change_header);
    data
}

/// The error for a file, with everything else in the archive being intact.
fn error_of(data: Vec<u8>, path: &str) -> (Archive, Error) {
    let mut archive = open_bytes(data, &with_password(PASSWORD)).unwrap();
    let all = archive.entries().len();
    let mut found = None;
    let mut good = 0;
    let mut sink = |entry: &Entry, data: &mut dyn Read| {
        let mut content = Vec::new();
        match data.read_to_end(&mut content) {
            Ok(_) => good += 1,
            Err(e) => {
                assert_eq!(entry.path, path);
                found = Some(Error::from(e));
            }
        }
        Ok(Flow::Continue)
    };
    archive
        .read_entries(&Selection::All, &Ctx::default(), &mut sink)
        .unwrap();
    assert_eq!(good, all - 1);
    (archive, found.unwrap())
}

#[test]
fn the_number_of_entries() {
    for name in ["rar2.rar", "rar4.rar", "rar5.rar"] {
        let count = open(&fixture(name)).entries().len() as u64;
        for (max, is_enough) in [(count, true), (count - 1, false)] {
            let limits = Limits {
                max_entries: Some(max),
                ..Limits::default()
            };
            let ctx = Ctx::builder().limits(limits).build();
            let result = engine().open(fixture(name), &OpenOptions::default(), &ctx);
            assert_eq!(
                result.err().map(|e| e.code()),
                (!is_enough).then_some(LimitExceeded)
            );
        }
    }
}

/// The first bytes of a file decide how much memory its decoder needs.
#[test]
fn the_memory_for_decoders() {
    let limits = Limits {
        max_decoder_memory: Some(8 << 20),
        ..Limits::default()
    };
    let ctx = Ctx::builder().limits(limits).build();
    let error = |archive: &mut Archive, ctx: &Ctx| {
        let mut sink = |_: &Entry, data: &mut dyn Read| match data.read_to_end(&mut Vec::new()) {
            Ok(_) => Ok(Flow::Continue),
            Err(e) => Err(e.into()),
        };
        let result = archive.read_entries(&Selection::All, ctx, &mut sink);
        result.err().map(|e| e.code())
    };
    // PPMd with 25 MiB.
    let mut text = open(&fixture("rar4-text.rar"));
    assert_eq!(error(&mut text, &ctx), Some(LimitExceeded));
    assert_eq!(error(&mut text, &Ctx::default()), None);

    // The size of the second file is made unknown, so that nothing speaks against
    // the largest dictionary.
    for (version, method) in [(0, "RAR 5 Normal, 4 GiB"), (1, "RAR 7 Normal, 4 GiB")] {
        let data = change_file("rar5.rar", 1, |header| {
            let (flags, compression) = flags_and_compression(header);
            header[flags] |= 8;
            header[compression..compression + 2].copy_from_slice(&[0x80 | version, 0x7b]);
        });
        let mut archive = open_bytes(data, &OpenOptions::default()).unwrap();
        let notes = entry(&archive, "notes.txt");
        assert_eq!((notes.size, notes.method.as_deref()), (None, Some(method)));
        assert_eq!(error(&mut archive, &Ctx::default()), Some(LimitExceeded));
    }
}

/// A large dictionary is no reason to refuse a small file.
/// RAR 3 can change the method in the middle of a file, and says only there how
/// much memory that takes. All threads together may not have more than one.
#[test]
fn memory_that_is_needed_in_the_middle_of_a_file() {
    let main = Code::of(299, &[(0, 1), (256, 1)]);
    let unused = [60, 17, 28].map(|size| Code::of(size, &[(0, 1)]));
    let [distances, low_distances, lengths] = &unused;
    let mut out = BitWriter::default();
    out.bits(0, 2);
    put_lengths(&mut out, &[&main, distances, low_distances, lengths]);
    for _ in 0..5000 {
        main.put(&mut out, 0);
    }
    // Another block follows, which is PPMd with a new model of 100 MiB.
    main.put(&mut out, 256);
    out.bits(1, 1);
    let mut data = out.bytes;
    data.extend([0x80 | 0x20 | 7, 99]);
    data.extend([0; 50]);

    let archive = rar4(&[(); 4].map(|()| PackedFile {
        size: 2 << 20,
        solid: false,
        data: data.clone(),
    }));
    let limits = Limits {
        max_decoder_memory: Some(256 << 20),
        ..Limits::default()
    };
    let ctx = Ctx::builder().threads(4).limits(limits).build();
    let input = Input::from_source(Arc::new(archive), "x.rar");
    let options = OpenOptions::default();
    let mut archive = engine().open_input(input, &options, &ctx).unwrap();
    let report = archive.test(&Selection::All, &ctx).unwrap();
    assert!(report.stopped_by.is_none(), "{:?}", report.stopped_by);
    // The rest of the files is missing.
    assert_eq!(report.failures.len(), 4);
    assert!(report.failures.iter().all(|f| f.code == Truncated));
}

#[test]
fn dictionaries_are_no_larger_than_the_files() {
    let data = change_file("rar5.rar", 1, |header| {
        let (_, compression) = flags_and_compression(header);
        header[compression + 1] = 0x7b;
    });
    let limits = Limits {
        max_decoder_memory: Some(1 << 20),
        ..Limits::default()
    };
    let ctx = Ctx::builder().limits(limits).build();
    let mut archive = open_bytes(data, &OpenOptions::default()).unwrap();
    let report = archive.test(&Selection::All, &ctx).unwrap();
    assert!(report.is_ok(), "{report:?}");
}

/// Type, version, flags and number of rounds in an encryption record.
const ENCRYPTION: [u8; 4] = [1, 0, 3, 15];

#[test]
fn rounds_of_the_key_derivation() {
    for rounds in [25, 255] {
        let data = change_file("rar5-password.rar", 0, |header| {
            let at = header.windows(4).position(|w| w == ENCRYPTION).unwrap();
            header[at + 3] = rounds;
        });
        let (_, error) = error_of(data, "notes.txt");
        assert_eq!(error.code(), UnsupportedMethod);
        let message = format!("the key needs 2^{rounds} rounds of hashing");
        assert_eq!(error.message(), message);
    }
}

#[test]
fn future_versions_of_rar_5() {
    let data = change_file("rar5-password.rar", 0, |header| {
        let at = header.windows(4).position(|w| w == ENCRYPTION).unwrap();
        header[at + 1] = 1;
    });
    let (_, error) = error_of(data, "notes.txt");
    assert_eq!(error.code(), UnsupportedMethod);
    let message = "the encryption of a future version of RAR is not supported";
    assert_eq!(error.message(), message);

    let data = change_file("rar5.rar", 1, |header| {
        let (_, compression) = flags_and_compression(header);
        header[compression] |= 2;
    });
    let (archive, error) = error_of(data, "notes.txt");
    assert_eq!(error.code(), UnsupportedMethod);
    assert_eq!(
        error.message(),
        "the compression method of version 2 is not supported"
    );
    let method = entry(&archive, "notes.txt").method.as_deref();
    assert_eq!(method, Some("RAR method 2"));
}

/// The version of RAR that is needed for a file.
#[test]
fn old_and_unknown_methods_are_named() {
    for (version, method, name) in [
        (14, "RAR method 14", "version 14"),
        (99, "RAR method 99", "version 99"),
    ] {
        let data = change_file("rar4.rar", 1, |header| header[24] = version);
        let (archive, error) = error_of(data, "notes.txt");
        assert_eq!(error.code(), UnsupportedMethod);
        let message = format!("the compression method of {name} is not supported");
        assert_eq!(error.message(), message);
        assert_eq!(entry(&archive, "notes.txt").method.as_deref(), Some(method));
    }
    let encrypted = change_file("rar2-password.rar", 0, |header| header[24] = 14);
    let mut archive = open_bytes(encrypted, &with_password(PASSWORD)).unwrap();
    assert_eq!(
        failure(&read_all(&mut archive)),
        ("notes.txt", UnsupportedMethod)
    );
}

#[test]
fn old_and_future_archives() {
    for (head, expected, message) in [
        (
            b"RE~^\x07\x00\x01",
            ErrorCode::Corrupt,
            "invalid early RAR file header",
        ),
        (
            b"Rar!\x1a\x07\x02",
            UnsupportedFormat,
            "the archive was made by a future version of RAR",
        ),
    ] {
        let mut data = head.to_vec();
        data.resize(100, 0);
        let error = open_bytes(data, &OpenOptions::default()).unwrap_err();
        assert_eq!(error.code(), expected);
        assert_eq!(error.message(), message);
    }
}
