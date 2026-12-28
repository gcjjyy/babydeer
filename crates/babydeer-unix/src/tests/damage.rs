//! What can be saved from damaged archives.

use std::{
    io,
    sync::atomic::{AtomicU64, Ordering},
};

use babydeer_core::source::Source;

use super::*;

fn lenient(data: Vec<u8>, name: &str) -> Archive {
    let options = OpenOptions {
        lenient: true,
        ..OpenOptions::default()
    };
    open_with(data, name, &options).unwrap()
}

/// Ten files of 300 KB, packed at the lowest level.
fn ten_files(id: &str) -> (Vec<u8>, Vec<Vec<u8>>) {
    use babydeer_core::{
        Metadata,
        writer::{CreateOptions, EntryData, NewEntry},
    };
    let mut rng = Rng(11);
    let contents: Vec<_> = (0..10).map(|_| rng.text(300_000)).collect();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("made");
    let ctx = Ctx::default();
    let mut options = CreateOptions {
        level: 1,
        ..CreateOptions::default()
    };
    if id == "tar.xz" {
        // Blocks of a megabyte.
        options.extra.insert("dictionary".into(), "64K".into());
    }
    let mut writer = engine()
        .create(&path, Some(id), &options, false, &ctx)
        .unwrap();
    for (i, content) in contents.iter().enumerate() {
        let entry = NewEntry {
            path: format!("file{i}"),
            meta: Metadata::default(),
            data: EntryData::Bytes(content.clone()),
        };
        writer.add(entry, &ctx).unwrap();
    }
    writer.finish(&ctx).unwrap();
    (std::fs::read(path).unwrap(), contents)
}

/// Open, compare what comes out, and return the numbers of the intact files. The others
/// have to be recognised.
fn salvage(data: Vec<u8>, name: &str, contents: &[Vec<u8>]) -> Vec<usize> {
    let mut archive = lenient(data, name);
    assert!(archive.info().damaged);
    let mut intact = Vec::new();
    for (path, data) in read_all(&mut archive) {
        let i: usize = path.strip_prefix("file").unwrap().parse().unwrap();
        if let Ok(data) = data {
            assert!(data == contents[i], "{path} is wrong");
            intact.push(i);
        }
    }
    intact
}

#[test]
fn a_damaged_header_costs_one_file() {
    let (mut data, contents) = ten_files("tar");
    // Each file takes up 586 blocks and the header.
    let start = 3 * 587 * 512;
    assert!(data[start..].starts_with(b"file3"));
    data[start + 100] ^= 0xff;
    let error = open(data.clone(), "x").unwrap_err();
    assert_eq!(error.code(), ErrorCode::Corrupt);
    assert_eq!(salvage(data, "x", &contents), [0, 1, 2, 4, 5, 6, 7, 8, 9]);
}

#[test]
fn a_missing_piece_costs_one_file() {
    let (mut data, contents) = ten_files("tar");
    // Everything behind it is at an odd place.
    data.drain(4 * 587 * 512 + 1000..4 * 587 * 512 + 1777);
    let error = open(data.clone(), "x").unwrap_err();
    assert_eq!(error.code(), ErrorCode::Corrupt);
    // tar has no checksums for the content of files. That something is wrong shows only
    // where the next file should begin.
    let mut archive = lenient(data, "x");
    assert!(archive.info().damaged);
    let mut names = String::new();
    for (path, data) in read_all(&mut archive) {
        let i: usize = path.strip_prefix("file").unwrap().parse().unwrap();
        assert_eq!(data.unwrap() == contents[i], i != 4, "{path}");
        names += &path[4..];
    }
    assert_eq!(names, "012346789");
}

#[test]
fn damaged_blocks_cost_the_files_in_them() {
    // The size of a block, and how many files may be affected by damage in one.
    for (id, max_lost) in [("tar.bz2", 3), ("tar.xz", 6)] {
        let (mut data, contents) = ten_files(id);
        let middle = data.len() / 2;
        data[middle] ^= 0x55;
        let mut strict = open(data.clone(), "x");
        let error = match &mut strict {
            Ok(_) => panic!("the damage went unnoticed"),
            Err(e) => e,
        };
        assert!(
            matches!(
                error.code(),
                ErrorCode::Corrupt | ErrorCode::ChecksumMismatch
            ),
            "{error:?}"
        );
        let intact = salvage(data, "x", &contents);
        assert!(intact.len() >= 10 - max_lost, "{id}: {intact:?}");
        assert!(intact.contains(&0) && intact.contains(&9));
    }
}

#[test]
fn a_damaged_member_costs_the_files_in_it() {
    let (data, contents) = ten_files("tar");
    // As made by programs that begin a new member now and then.
    let mut packed = Vec::new();
    for part in data.chunks(500_000) {
        packed.extend(pack("gz", "x", part, 1, 1));
    }
    let middle = packed.len() / 2;
    packed[middle] ^= 0x55;
    let intact = salvage(packed, "x", &contents);
    assert!(intact.len() >= 7, "{intact:?}");
    assert!(intact.contains(&0) && intact.contains(&9));
}

#[test]
fn everything_in_front_of_the_damage_is_saved() {
    for id in ["tar", "tar.gz", "tar.bz2", "tar.xz", "tar.zst"] {
        let (data, contents) = ten_files(id);
        let half = data[..data.len() / 2].to_vec();
        let error = open(half.clone(), "x").unwrap_err();
        assert_eq!(error.code(), ErrorCode::Truncated, "{id}: {error:?}");
        let intact = salvage(half, "x", &contents);
        // Compressed blocks may be large.
        let expected = match id {
            "tar.xz" => 3,
            "tar.bz2" => 2,
            _ => 4,
        };
        let all: Vec<usize> = (0..intact.len()).collect();
        assert_eq!(intact, all, "{id}");
        assert!(intact.len() >= expected, "{id}: {intact:?}");
    }
}

#[test]
fn streams_are_read_as_far_as_possible_without_a_list() {
    for id in ["tar.gz", "tar.bz2", "tar.xz", "tar.zst"] {
        let (mut data, contents) = ten_files(id);
        let at = data.len() * 2 / 3;
        data[at] ^= 0x55;
        let options = OpenOptions {
            lenient: true,
            defer_listing: true,
            ..OpenOptions::default()
        };
        let mut archive = open_with(data, "x", &options).unwrap();
        let found = read_all(&mut archive);
        assert!(archive.info().damaged, "{id}");
        assert_eq!(archive.entries().len(), found.len());
        let intact = found.iter().filter(|(_, data)| data.is_ok()).count();
        assert!((3..10).contains(&intact), "{id}: {intact}");
        // The others have a single checksum at the end, so that wrong data in front of the
        // error looks right.
        if id == "tar.bz2" {
            for (path, data) in found {
                let i: usize = path.strip_prefix("file").unwrap().parse().unwrap();
                assert!(data.is_err() || data.unwrap() == contents[i], "{path}");
            }
        }
    }
}

/// Read a single file and go on after errors, if there is a way. Returns the content, the
/// number of errors and the codes of the warnings.
fn read_on(
    packed: &[u8],
    name: &str,
    threads: usize,
    lenient: bool,
) -> (Vec<u8>, usize, Vec<&'static str>) {
    let ctx = Ctx::builder().threads(threads).build();
    let input = Input::from_source(Arc::new(packed.to_vec()), name);
    let options = OpenOptions {
        lenient,
        ..OpenOptions::default()
    };
    let mut archive = engine().open_input(input, &options, &ctx).unwrap();
    let (mut content, mut errors) = (Vec::new(), 0);
    let mut sink = |_: &Entry, data: &mut dyn Read| {
        while errors < 9 && data.read_to_end(&mut content).is_err() {
            errors += 1;
        }
        Ok(Flow::Continue)
    };
    let selection = Selection::All;
    archive.read_entries(&selection, &ctx, &mut sink).unwrap();
    let warnings = ctx.warnings();
    (content, errors, warnings.iter().map(|w| w.code).collect())
}

#[test]
fn what_is_behind_the_packed_data_is_mentioned() {
    // Tapes and disks are filled up with a few zeros. Very many of them stand for a part
    // that has never been downloaded.
    let zeros = vec![0; 3 << 20];
    let rests: [(&[u8], &[&str]); 5] = [
        (b"", &[]),
        (b"\0", &[]),
        (&zeros[..10_000], &[]),
        (&zeros, &["trailing_data"]),
        (b"a signature", &["trailing_data"]),
    ];
    for id in ["gz", "bz2", "lz4", "lz", "lzma"] {
        let name = format!("x.{id}");
        let packed = pack(id, "x", b"content", 5, 1);
        for (rest, expected) in rests {
            let data = [&packed[..], rest].concat();
            for (threads, lenient) in [(1, false), (3, false), (1, true), (3, true)] {
                let found = read_on(&data, &name, threads, lenient);
                let expected = (b"content".to_vec(), 0, expected.to_vec());
                assert_eq!(found, expected, "{id} and {} bytes", rest.len());
            }
        }
    }
    // Without a checksum, this may just as well be a sign of damage.
    let packed = [&pack("br", "x", b"content", 5, 1)[..], b"\0"].concat();
    for threads in [1, 3] {
        let error = content_with(threads, &packed, "x.br").unwrap_err();
        assert_eq!(error.code(), ErrorCode::Corrupt, "{threads} threads");
    }
}

#[test]
fn damage_between_members_costs_no_others() {
    for id in ["gz", "bz2", "lz"] {
        let name = format!("x.{id}");
        let parts = [&b"first"[..], b"second", b"third"].map(|part| pack(id, "x", part, 5, 1));
        let border = parts[0].len();
        let mut header = parts.concat();
        header[border] ^= 1;
        // The end of the first member as well.
        let mut both = parts.concat();
        both[border - 4..border + 12].fill(0);
        for threads in [1, 3] {
            let (content, errors, _) = read_on(&header, &name, threads, true);
            let expected = match id {
                // Every block can be found on its own.
                "bz2" => &b"firstsecondthird"[..],
                _ => b"firstthird",
            };
            assert_eq!((&content[..], errors), (expected, 1), "{id}");
            let (content, errors, _) = read_on(&both, &name, threads, true);
            assert_eq!(content, b"firstthird", "{id}");
            assert!(errors > 0);
        }
    }
}

#[test]
fn missing_files_are_not_kept_secret() {
    let (data, contents) = ten_files("tar");
    // Every file is a member of its own, so that the end of one looks like the end of all.
    let mut packed = Vec::new();
    for (i, part) in data.chunks(587 * 512).enumerate() {
        let start = packed.len();
        packed.extend(pack("gz", "x", part, 1, 1));
        if i == 4 {
            packed[start] = b'?';
        }
    }
    let ctx = Ctx::default();
    let input = Input::from_source(Arc::new(packed.clone()), "x");
    let archive = engine()
        .open_input(input, &OpenOptions::default(), &ctx)
        .unwrap();
    assert_eq!(archive.entries().len(), 4);
    let codes: Vec<_> = ctx.warnings().iter().map(|w| w.code).collect();
    assert_eq!(codes, ["missing_end", "trailing_data"]);
    assert_eq!(salvage(packed, "x", &contents), [0, 1, 2, 3, 5, 6, 7, 8, 9]);
}

/// Fails when more than `max` bytes are read from it.
struct Counted {
    data: Vec<u8>,
    read: AtomicU64,
    max: u64,
}

impl Counted {
    fn input(data: &[u8], max: u64, name: &str) -> Input {
        let source = Counted {
            data: data.to_vec(),
            read: AtomicU64::new(0),
            max,
        };
        Input::from_source(Arc::new(source), name)
    }
}

impl Source for Counted {
    fn size(&self) -> u64 {
        self.data.len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.data.read_at(offset, buf)?;
        // At the end nothing is read, but that shall not happen for ever either.
        let read = self.read.fetch_add(n as u64 + 1, Ordering::Relaxed);
        if read > self.max {
            return Err(Error::new(ErrorCode::Io, "read again and again").into());
        }
        Ok(n)
    }
}

/// A file, and behind it many long names that do not end before `rest` begins.
fn broken_names(count: usize) -> Vec<u8> {
    use super::tar::{file, member};
    let first = file("first", &Rng(12).bytes(200_000));
    let broken = member(b'L', "././@LongLink", 4 << 20, b"").repeat(count);
    [first, broken].concat()
}

#[test]
fn a_gap_is_not_part_of_a_name() {
    // The checksum of the first member is wrong, so nobody knows what is missing there.
    let mut packed = pack("gz", "x", &broken_names(3), 1, 1);
    let end = packed.len();
    packed[end - 8..].fill(0);
    let rest = [vec![0; 5 << 20], super::tar::file("behind", b"content")].concat();
    packed.extend(pack("gz", "x", &rest, 1, 1));
    let mut archive = lenient(packed, "x.tar.gz");
    let found = read_all(&mut archive);
    let names: Vec<_> = found.iter().map(|(path, _)| &path[..]).collect();
    assert_eq!(names, ["first", "behind"]);
}

#[test]
fn a_damaged_file_is_not_read_again_and_again() {
    let to_the_end = pack("gz", "x", &broken_names(3000), 1, 1);
    let mut to_a_gap = to_the_end.clone();
    let end = to_a_gap.len();
    to_a_gap[end - 8..].fill(0);
    to_a_gap.extend(pack("gz", "x", &vec![0; 5 << 20], 1, 1));
    let options = OpenOptions {
        lenient: true,
        ..OpenOptions::default()
    };
    for data in [to_the_end, to_a_gap] {
        let input = Counted::input(&data, 20 * data.len() as u64, "x.tar.gz");
        let archive = engine().open_input(input, &options, &Ctx::default());
        assert_eq!(archive.unwrap().entries().len(), 1);
    }
}

#[test]
fn a_cut_right_at_the_beginning_is_the_end() {
    let options = OpenOptions {
        lenient: true,
        ..OpenOptions::default()
    };
    for id in SINGLE {
        let packed = pack(id, "x", &super::tar::file("a", b"content"), 5, 1);
        for len in 1..packed.len().min(60) {
            for threads in [1, 2] {
                let ctx = Ctx::builder().threads(threads).build();
                let name = format!("x.tar.{id}");
                let input = Counted::input(&packed[..len], 100_000, &name);
                let result = engine().open_input(input, &options, &ctx);
                match result.map(|mut archive| read_all(&mut archive)) {
                    Ok(found) => assert!(found.len() < 2, "{name} {len}: {found:?}"),
                    Err(e) => assert_ne!(e.code(), ErrorCode::Io, "{name} {len}: {e:?}"),
                }
            }
        }
    }
}
