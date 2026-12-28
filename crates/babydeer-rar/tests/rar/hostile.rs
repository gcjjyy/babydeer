//! Archives that are correct in their form but do what no program for creating
//! archives does.

use std::{
    io,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use babydeer_core::{
    CancelToken,
    ErrorCode::{Cancelled, Corrupt, LimitExceeded},
    Limits,
    source::Source,
    testing::{self, Rng},
};

use super::{
    build::{BitWriter, Code, NewFile, PackedFile, put_block, put_lengths, rar4, rar5},
    *,
};

/// The compression method of a RAR 5 file with a dictionary of 128 KiB times two
/// to the power of `exponent`.
fn method(exponent: u64) -> u64 {
    3 << 7 | exponent << 10
}

/// Why the first file of an archive cannot be read.
fn error_of(data: Vec<u8>) -> Error {
    let mut archive = open_bytes(data, &OpenOptions::default()).unwrap();
    let mut error = None;
    let mut sink = |_: &Entry, data: &mut dyn Read| {
        error = data.read_to_end(&mut Vec::new()).err();
        Ok(Flow::Stop)
    };
    archive
        .read_entries(&Selection::All, &Ctx::default(), &mut sink)
        .unwrap();
    error.expect("the file can be read").into()
}

/// PPMd breaks off in the middle of a change to its model when the data ends.
/// The next file of a solid archive must not go on with such a model.
#[test]
fn broken_files_in_front_of_others_with_the_same_model() {
    let engine = engine();
    let mut rng = Rng(1);
    for _ in 0..60 {
        // A new model of the order 6 with 1 MiB.
        let start = [&[0xa5, 0][..], &rng.bytes(2000)].concat();
        let files: Vec<PackedFile> = std::iter::once(start)
            .chain((0..40).map(|_| {
                let len = 3 + rng.below(30);
                rng.bytes(len)
            }))
            .enumerate()
            .map(|(i, data)| PackedFile {
                size: 100_000,
                solid: i > 0,
                data,
            })
            .collect();
        testing::exercise(&engine, rar4(&files), "x.rar", false);
    }
}

/// The code of a program without constants from its instructions.
fn program(instructions: impl FnOnce(&mut BitWriter)) -> Vec<u8> {
    let mut code = BitWriter::default();
    // The check byte, no constants.
    code.bits(0, 9);
    instructions(&mut code);
    code.bytes[0] = code.bytes.iter().fold(0, |sum, byte| sum ^ byte);
    code.bytes
}

/// A file of RAR 4 with a zero for each of the programs, which is to be changed
/// by it. A program is new if there is code for it.
fn file_with_programs(programs: &[(u64, Option<&[u8]>)], solid: bool) -> PackedFile {
    let main = Code::of(299, &[(0, 1), (256, 2), (257, 2)]);
    let unused = [60, 17, 28].map(|size| Code::of(size, &[(0, 1)]));
    let [distances, low_distances, lengths] = &unused;
    let mut out = BitWriter::default();
    out.bits(0, 2);
    put_lengths(&mut out, &[&main, distances, low_distances, lengths]);
    for (number, code) in programs {
        let mut record = BitWriter::default();
        // Beginning at the present position, one byte long.
        record.bits(2, 2).bits(*number, 16);
        record.bits(0, 6).bits(1, 6);
        if let Some(code) = code {
            record.bits(2, 2).bits(code.len() as u64, 16);
            record.put_bytes(code);
        }
        main.put(&mut out, 257);
        out.bits(0x80 | 0x20 | 7, 8);
        out.bits(record.bytes.len() as u64, 16);
        out.put_bytes(&record.bytes);
        main.put(&mut out, 0);
    }
    main.put(&mut out, 256);
    out.bits(1, 2);
    PackedFile {
        size: programs.len() as u32,
        solid,
        data: out.bytes,
    }
}

/// A program takes up fifty times as much memory as its code.
#[test]
fn programs_do_not_exhaust_the_memory() {
    const RET: u64 = 0b10_1110;
    // Only the first one is ever executed.
    let code = program(|code| (0..80_000).for_each(|_| _ = code.bits(RET, 6)));
    let many_programs = |count| {
        let programs: Vec<_> = (1..=count).map(|number| (number, Some(&*code))).collect();
        rar4(&[file_with_programs(&programs, false)])
    };
    // The builder leaves out the checksum, so that is what is wrong with it.
    assert_eq!(
        error_of(many_programs(10)).code(),
        ErrorCode::ChecksumMismatch
    );
    let error = error_of(many_programs(30));
    assert_eq!(error.code(), Corrupt);
    assert_eq!(
        error.message(),
        "the programs in the packed data are too large"
    );
}

/// Each of the files may take a moment, but there can be many of them.
#[test]
fn programs_that_never_end_in_many_small_files() {
    // A jump to itself.
    let code = program(|code| _ = code.bits(0b10_0000, 6).bits(0, 8));
    let files: Vec<_> = (0..300)
        .map(|_| file_with_programs(&[(1, Some(&code))], false))
        .collect();
    let archive = rar4(&files);
    assert!(archive.len() < 40_000);
    let start = Instant::now();
    let found = read_all(&mut open_bytes(archive, &OpenOptions::default()).unwrap());
    assert!(found.iter().all(|(_, data)| *data == Err(Corrupt)));
    assert!(start.elapsed() < Duration::from_secs(10));
}

/// Programs count how often they have been run, so they have to be run even if
/// nobody wants the file.
#[test]
fn programs_in_files_that_are_skipped() {
    // Move a byte, namely the lowest of register 5, the number of runs, to
    // address 0.
    let code = program(|code| {
        code.bits(0, 4).bits(1, 1);
        code.bits(0b0111, 4).bits(0, 6);
        code.bits(0b1101, 4);
    });
    let archive = rar4(&[
        file_with_programs(&[(1, Some(&code)), (1, None)], false),
        file_with_programs(&[(1, None)], true),
        file_with_programs(&[(1, None), (1, None)], true),
    ]);
    for selection in [vec![0, 1, 2], vec![1, 2], vec![0, 2], vec![2]] {
        let mut archive = open_bytes(archive.clone(), &OpenOptions::default()).unwrap();
        let mut last = Vec::new();
        let mut sink = |_: &Entry, data: &mut dyn Read| {
            last.clear();
            // The builder leaves out the checksums.
            data.read_to_end(&mut last).unwrap_err();
            Ok(Flow::Continue)
        };
        let some = selection.iter().copied().collect();
        archive
            .read_entries(&some, &Ctx::default(), &mut sink)
            .unwrap();
        assert_eq!(last, [3, 4], "{selection:?}");
    }
}

/// The tables of a RAR 5 block with a byte, filters and long repetitions.
fn tables(out: &mut BitWriter) -> [Code; 4] {
    let codes = [
        Code::of(306, &[(0, 2), (256, 2), (257, 2), (305, 2)]),
        Code::of(64, &[(0, 1)]),
        Code::of(16, &[(0, 1)]),
        Code::of(44, &[(0, 1)]),
    ];
    put_lengths(out, &codes.each_ref());
    codes
}

/// Four mebibytes of zeros with `count` filters for all of them.
fn zeros(count: usize) -> NewFile {
    let mut out = BitWriter::default();
    let [main, distances, ..] = tables(&mut out);
    for _ in 0..count {
        main.put(&mut out, 256);
        // At the present position, for 0x400000 bytes, differences of 32 channels.
        out.bits(0, 10);
        out.bits(2, 2).put_bytes(&[0, 0, 0x40]);
        out.bits(0, 3).bits(31, 5);
    }
    main.put(&mut out, 0);
    // Repeat it 4097 times, again and again.
    main.put(&mut out, 305);
    out.bits(511, 9);
    distances.put(&mut out, 0);
    for _ in 0..1023 {
        main.put(&mut out, 257);
    }
    let mut data = Vec::new();
    put_block(&mut data, &out, true, true);
    NewFile {
        size: 4 << 20,
        method: method(5),
        solid: false,
        data,
    }
}

/// A few bytes are enough to ask for a filter, so a small file could keep us busy
/// for hours.
#[test]
fn many_filters_for_the_same_data() {
    let mut archive = open_bytes(rar5(&[zeros(3)]), &OpenOptions::default()).unwrap();
    let found = read_all(&mut archive);
    assert_eq!(found[0].1, Ok(vec![0; 4 << 20]));
    let error = error_of(rar5(&[zeros(8000)]));
    assert_eq!(error.code(), Corrupt);
    assert_eq!(error.message(), "the packed data contains too many filters");
}

/// An archive whose user loses patience after the first mebibyte.
struct Impatient {
    data: Vec<u8>,
    token: CancelToken,
    /// Bytes read so far.
    read: AtomicU64,
}

impl Source for Impatient {
    fn size(&self) -> u64 {
        self.data.len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.data.read_at(offset, buf)?;
        if self.read.fetch_add(n as u64, Ordering::Relaxed) > 1 << 20 {
            self.token.cancel();
        }
        Ok(n)
    }
}

/// Blocks without any content are allowed, however many there are.
#[test]
fn cancelling_while_nothing_comes_out() {
    let mut new = Vec::new();
    let mut out = BitWriter::default();
    tables(&mut out);
    put_block(&mut new, &out, true, false);

    let mut old = BitWriter::default();
    let codes = [299, 60, 17, 28].map(|size| Code::of(size, &[(size - 43.min(size - 1), 1)]));
    old.bits(0, 2);
    put_lengths(&mut old, &codes.each_ref());
    codes[0].put(&mut old, 256);
    old.bits(1, 1);

    let archive_of = |block: &[u8]| block.repeat(4_000_000 / block.len());
    let new = rar5(&[NewFile {
        size: 1000,
        method: method(0),
        solid: false,
        data: archive_of(&new),
    }]);
    let old = rar4(&[PackedFile {
        size: 1000,
        solid: false,
        data: archive_of(&old.bytes),
    }]);
    for data in [new, old] {
        let token = CancelToken::new();
        let source = Arc::new(Impatient {
            data,
            token: token.clone(),
            read: AtomicU64::new(0),
        });
        let ctx = Ctx::builder().cancel(token).build();
        let input = Input::from_source(source.clone(), "x.rar");
        let mut archive = engine()
            .open_input(input, &OpenOptions::default(), &ctx)
            .unwrap();
        let mut sink = |_: &Entry, data: &mut dyn Read| {
            data.read_to_end(&mut Vec::new())?;
            Ok(Flow::Continue)
        };
        let result = archive.read_entries(&Selection::All, &ctx, &mut sink);
        assert_eq!(result.unwrap_err().code(), Cancelled);
        let read = source.read.load(Ordering::Relaxed);
        assert!(read < 3 << 19, "{read} bytes were read");
    }
}

/// Who lifts the limits can still not get more memory than there is.
#[test]
fn a_dictionary_that_is_too_large_for_the_memory() {
    let huge = |solid| NewFile {
        size: 1 << 46,
        // RAR 7 with 64 TiB.
        method: 1 | method(29),
        solid,
        data: vec![1, 2, 3],
    };
    let archive = rar5(&[zeros(0), huge(false), huge(true), zeros(0)]);
    let ctx = Ctx::builder().limits(Limits::unlimited()).build();
    let input = Input::from_source(Arc::new(archive), "x.rar");
    let mut archive = engine()
        .open_input(input, &OpenOptions::default(), &ctx)
        .unwrap();
    let mut results = Vec::new();
    let mut sink = |entry: &Entry, data: &mut dyn Read| {
        // The first file is left before its end.
        let len = if entry.index == 0 { 10 } else { u64::MAX };
        let result = data.take(len).read_to_end(&mut Vec::new());
        results.push(result.map_err(|e| Error::from(e).code()));
        Ok(Flow::Continue)
    };
    archive
        .read_entries(&Selection::All, &ctx, &mut sink)
        .unwrap();
    // macOS may promise more memory than there is. As soon as something is unpacked into
    // it, the data turns out to be damaged.
    let is_refused = |result| matches!(result, Err(LimitExceeded | Corrupt));
    let [first, huge, huge_and_solid, last] = results[..] else {
        panic!("{results:?}");
    };
    assert_eq!((first, last), (Ok(10), Ok(4 << 20)));
    assert!(
        is_refused(huge) && is_refused(huge_and_solid),
        "{results:?}"
    );
}

/// What is missing of a broken file counts as zeros for the solid files behind
/// it, and here that is nearly a gibibyte each time.
#[test]
fn much_missing_data_in_a_solid_archive() {
    let files: Vec<NewFile> = (0..500)
        .map(|i| NewFile {
            size: 1000 << 20,
            method: method(13),
            solid: i > 0,
            data: vec![1, 2, 3],
        })
        .collect();
    let start = Instant::now();
    let mut archive = open_bytes(rar5(&files), &OpenOptions::default()).unwrap();
    let found = read_all(&mut archive);
    assert!(found.iter().all(|(_, data)| *data == Err(Corrupt)));
    assert!(start.elapsed() < Duration::from_secs(20));
}
