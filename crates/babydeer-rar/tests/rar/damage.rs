//! Damaged and hostile archives.

use std::{
    io,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use babydeer_core::{
    ErrorCode::{ChecksumMismatch, Corrupt, Io, Truncated, UnsupportedMethod},
    password::PasswordRequest,
    source::Source,
    testing::{self, Rng},
};

use super::{
    blocks::{Block, blocks, change},
    reading::ARCHIVES,
    *,
};

/// Archives of files that do not depend on each other.
const SIMPLE: [&str; 3] = ["rar2.rar", "rar4.rar", "rar5.rar"];

/// The headers of all entries.
fn files(archive: &[u8]) -> Vec<Block> {
    blocks(archive).into_iter().filter(Block::is_file).collect()
}

fn paths(name: &str) -> Vec<String> {
    let archive = open(&fixture(name));
    archive.entries().iter().map(|e| e.path.clone()).collect()
}

fn salvage(data: Vec<u8>) -> Vec<(String, Content)> {
    let mut archive = open_bytes(data, &lenient()).unwrap();
    assert!(archive.info().damaged);
    read_all(&mut archive)
}

fn strict_error(data: Vec<u8>) -> ErrorCode {
    let result = open_bytes(data, &with_password(PASSWORD));
    result.unwrap_err().code()
}

#[test]
fn no_damage_leads_to_a_crash() {
    let engine = engine();
    for name in ARCHIVES {
        // Deriving a key takes long on purpose.
        let is_encrypted = name.contains("password") || name.contains("hidden");
        let iterations = if is_encrypted { 20 } else { 150 };
        testing::mutate(&engine, &load(name), "x.rar", iterations);
    }
}

/// The checksums of the headers keep most damage away from what lies behind
/// them, so they are made right again here.
#[test]
fn hostile_headers() {
    let engine = engine();
    let mut rng = Rng(7);
    for name in ARCHIVES.iter().filter(|name| !name.contains("hidden")) {
        let intact = load(name);
        let blocks = blocks(&intact);
        for i in 0..80 {
            let mut data = intact.clone();
            for _ in 0..=rng.below(2) {
                let block = &blocks[rng.below(blocks.len())];
                change(&mut data, block, |header| {
                    let at = 2 + rng.below(header.len() - 2);
                    header[at] = match rng.below(3) {
                        0 => header[at] ^ 1 << rng.below(8),
                        1 => 0xff,
                        _ => rng.below(256) as u8,
                    };
                });
            }
            testing::exercise(&engine, data, "x.rar", i % 2 == 0);
        }
    }
}

#[test]
fn incomplete_archives() {
    for name in SIMPLE {
        let data = load(name);
        let blocks = blocks(&data);
        let starts: Vec<usize> = blocks.iter().map(|b| b.header.start).collect();
        let mut lengths: Vec<usize> = (starts[1]..data.len()).step_by(83).collect();
        for block in &blocks[1..] {
            lengths.extend([block.header.start, block.header.start + 1]);
            lengths.extend([block.header.end, block.data.end - 1]);
        }
        lengths.retain(|&len| len < data.len());
        let paths = paths(name);
        for len in lengths {
            let part = data[..len].to_vec();
            // Old archives need not have a mark at their end.
            if name == "rar5.rar" || !starts.contains(&len) {
                assert_eq!(strict_error(part.clone()), Truncated, "{name}, {len}");
            }
            let is_complete = |b: &&Block| b.is_file() && b.data.end <= len;
            let complete = blocks.iter().filter(is_complete).count();
            let mut archive = open_bytes(part, &lenient()).unwrap();
            let found = read_all(&mut archive);
            let intact = intact(&found);
            assert!(intact.len() >= complete, "{name}, {len}");
            assert!(intact.iter().zip(&paths).all(|(a, b)| a == b));
        }
    }
}

#[test]
fn a_damaged_header_costs_one_file() {
    for name in SIMPLE {
        let intact_data = load(name);
        let paths = paths(name);
        for (number, block) in files(&intact_data).iter().enumerate() {
            // Only the checksum is wrong, so the header can still be used.
            let mut data = intact_data.clone();
            data[block.header.start] ^= 1;
            assert_eq!(strict_error(data.clone()), Corrupt);
            assert_eq!(intact(&salvage(data)), paths, "{name}");

            // The place of the next header is not known any more.
            let mut data = intact_data.clone();
            data[block.header.start + if name == "rar5.rar" { 4 } else { 5 }] ^= 1;
            assert_eq!(strict_error(data.clone()), Corrupt);
            let mut others = paths.clone();
            others.remove(number);
            assert_eq!(intact(&salvage(data)), others, "{name}");
        }
    }
}

/// The flags of the last header promise a number that is not there.
#[test]
fn an_end_without_its_fields() {
    let mut data = load("rar4.rar");
    let end = blocks(&data).pop().unwrap();
    change(&mut data, &end, |header| header[3] = 8);
    assert_eq!(strict_error(data.clone()), Corrupt);
    assert_eq!(intact(&salvage(data)), paths("rar4.rar"));
}

#[test]
fn damaged_beginnings_and_foreign_data() {
    let mut rng = Rng(3);
    for name in SIMPLE {
        let paths = paths(name);
        let intact_data = load(name);
        let all = blocks(&intact_data);
        // Whatever is wrong with the main header, also with its size. A comment
        // that follows in it has a checksum of its own.
        for at in all[0].header.clone().take(13) {
            for change in [1, 0xff] {
                let mut data = intact_data.clone();
                data[at] ^= change;
                assert!(matches!(strict_error(data.clone()), Corrupt | Truncated));
                assert_eq!(intact(&salvage(data)), paths, "{name}, {at}");
            }
        }

        let mut data = intact_data.clone();
        let at = files(&data)[2].header.start;
        data.splice(at..at, rng.bytes(100_000));
        assert_eq!(strict_error(data.clone()), Corrupt);
        assert_eq!(intact(&salvage(data)), paths, "{name}");
    }
}

/// Stored text is full of bytes that could be the type of a header.
#[test]
fn searching_in_ordinary_data_takes_no_time() {
    let text = b"that the letter put it to the test ".repeat(1 << 17);
    let start = Instant::now();
    for name in ["rar4.rar", "rar5.rar"] {
        let intact = load(name);
        let first = files(&intact)[0].header.start;
        let mut data = intact[..first].to_vec();
        // Neither the main header nor any other tells where to go on.
        data[first - 5] ^= 1;
        data.extend(&text);
        data.extend(&intact[first..]);
        assert_eq!(super::intact(&salvage(data)), paths(name));
    }
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn damaged_data_costs_one_file() {
    for name in ["rar4-filters.rar", "rar4-password.rar", "rar5-password.rar"]
        .iter()
        .chain(&SIMPLE)
    {
        let intact_data = load(name);
        for (number, block) in files(&intact_data).into_iter().enumerate() {
            if block.data.is_empty() {
                continue;
            }
            let mut data = intact_data.clone();
            data[block.data.start + block.data.len() / 2] ^= 0x40;
            let mut archive = open_bytes(data, &with_password(PASSWORD)).unwrap();
            let path = archive.entries()[number].path.clone();
            // There is nothing to verify the target of a link or the few bytes
            // for an empty file with.
            if matches!(&*path, "link" | "empty.txt") {
                continue;
            }
            let found = read_all(&mut archive);
            let (failed, code) = failure(&found);
            assert_eq!(failed, path, "{name}");
            assert!(matches!(code, Corrupt | ChecksumMismatch | Truncated));
            assert_eq!(intact(&found).len(), found.len() - 1);
        }
    }
}

#[test]
fn damaged_data_in_solid_archives() {
    for name in ["rar2-audio.rar", "rar4-text.rar", "rar5-solid.rar"] {
        let intact_data = load(name);
        for (number, block) in files(&intact_data).into_iter().enumerate() {
            if block.data.is_empty() {
                continue;
            }
            let mut data = intact_data.clone();
            data[block.data.start + block.data.len() / 2] ^= 0x40;
            let mut archive = open_bytes(data, &OpenOptions::default()).unwrap();
            let found = read_all(&mut archive);
            assert!(found[..number].iter().all(|(_, data)| data.is_ok()));
            // Later files either do not depend on the damaged one or fail.
            intact(&found);
            let codes = found.iter().filter_map(|(_, data)| data.as_ref().err());
            for code in codes {
                assert!(matches!(code, Corrupt | ChecksumMismatch | Truncated));
            }
        }
    }
}

/// A disk with a place that cannot be read any more.
struct WornOut {
    data: Vec<u8>,
    bad: AtomicUsize,
}

impl WornOut {
    fn new(data: Vec<u8>, bad: usize) -> Arc<Self> {
        let bad = AtomicUsize::new(bad);
        Arc::new(WornOut { data, bad })
    }
}

impl Source for WornOut {
    fn size(&self) -> u64 {
        self.data.len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let behind = self.bad.load(Ordering::Relaxed) as u64 + 1;
        let before = behind - offset.min(behind);
        if before == 1 && !buf.is_empty() {
            // `EIO` or `ERROR_CRC`. Without a number of the system it would be
            // taken for an error of a decoder.
            let code = if cfg!(windows) { 23 } else { 5 };
            return Err(io::Error::from_raw_os_error(code));
        }
        let len = match before {
            0 => buf.len(),
            _ => buf.len().min(before as usize - 1),
        };
        self.data.read_at(offset, &mut buf[..len])
    }
}

/// The codes of all entries of an archive on a disk that is worn out at `bad`.
fn read_worn_out(data: &[u8], bad: usize, options: &OpenOptions) -> Result<Vec<Content>, Error> {
    let data = data.to_vec();
    let engine = engine();
    let intact_input = Input::from_source(Arc::new(data.clone()), "x.rar");
    let rar = &engine.identify(&intact_input)?[0];
    let input = Input::from_source(WornOut::new(data, bad), "x.rar");
    let mut archive = engine.open_as(rar, input, options, &Ctx::default())?;
    let found = read_all(&mut archive);
    intact(&found);
    Ok(found.into_iter().map(|(_, data)| data).collect())
}

/// `sound.bin` from `rar4-password.rar`. Nothing else in the archive tells whether
/// the password is right.
fn encrypted_sound() -> Vec<u8> {
    let mut data = load("rar4-password.rar");
    let files = files(&data);
    data.drain(files[0].header.start..files[2].header.start);
    data
}

/// It is neither damage nor a wrong password, and concerns no other file unless
/// that depends on this one.
#[test]
fn data_that_cannot_be_read() {
    let mut archives = vec![("sound.bin alone", encrypted_sound(), false)];
    for (name, is_solid) in [
        ("rar2.rar", false),
        ("rar2-audio.rar", true),
        ("rar4.rar", false),
        ("rar4-text.rar", true),
        ("rar4-password.rar", false),
        ("rar5.rar", false),
        ("rar5-solid.rar", true),
        ("rar5-password.rar", false),
    ] {
        archives.push((name, load(name), is_solid));
    }
    for (name, data, is_solid) in archives {
        for (number, block) in files(&data).iter().enumerate() {
            // A decoder can be done before it notices that the last bytes are
            // missing.
            let middle = block.data.start + block.data.len() / 2;
            let last = [17, 9, 5, 4, 1].map(|n| block.data.end - n);
            let places = [&[middle][..], &last].concat();
            for bad in places.into_iter().filter(|bad| block.data.contains(bad)) {
                let found = read_worn_out(&data, bad, &with_password(PASSWORD)).unwrap();
                for (i, result) in found.iter().enumerate() {
                    let may_fail = i == number || is_solid && i > number;
                    let is_right = result.as_ref().err().is_none_or(|e| *e == Io && may_fail);
                    assert!(
                        is_right,
                        "{name}, {number} at {bad}, {i}: {:?}",
                        result.as_ref().err()
                    );
                }
                let is_needed = bad == middle && found[number] != Ok(Vec::new());
                assert!(!is_needed || found[number].is_err(), "{name}, {number}");
            }
        }
    }
}

/// Like a network drive that was gone for a moment.
#[test]
fn a_disk_that_works_again() {
    const NEVER: usize = usize::MAX - 1;
    for name in ["rar2-audio.rar", "rar4-text.rar", "rar5-solid.rar"] {
        let data = load(name);
        let first = files(&data)[0].data.clone();
        let disk = WornOut::new(data, NEVER);
        let input = Input::from_source(disk.clone(), "x.rar");
        let mut archive = engine()
            .open_input(input, &OpenOptions::default(), &Ctx::default())
            .unwrap();
        // Nobody notices it, because the beginning of the file is enough.
        disk.bad
            .store(first.start + first.len() / 2, Ordering::Relaxed);
        let mut sink = |_: &Entry, data: &mut dyn Read| {
            data.read_exact(&mut [0; 10])?;
            Ok(Flow::Continue)
        };
        archive
            .read_entries(&Selection::from_iter([0]), &Ctx::default(), &mut sink)
            .unwrap();
        disk.bad.store(NEVER, Ordering::Relaxed);
        let last = Selection::from_iter([archive.entries().len() - 1]);
        let found = read_selected(&mut archive, &last);
        assert_eq!(found[0].1.as_ref().err(), None, "{name}");
        intact(&found);
    }
}

/// As long as the file cannot be read, nobody knows that the password is wrong.
#[test]
fn a_wrong_password_for_a_disk_that_works_again() {
    let data = encrypted_sound();
    let middle = data.len() / 2;
    let disk = WornOut::new(data, usize::MAX - 1);
    let input = Input::from_source(disk.clone(), "x.rar");
    let answers = Mutex::new(vec![PASSWORD, "wrong"]);
    let provider = move |_: &PasswordRequest<'_>| answers.lock().unwrap().pop().map(Password::new);
    let options = OpenOptions {
        passwords: Arc::new(Passwords::none().with_provider(Arc::new(provider))),
        ..OpenOptions::default()
    };
    let mut archive = engine()
        .open_input(input, &options, &Ctx::default())
        .unwrap();
    disk.bad.store(middle, Ordering::Relaxed);
    assert_eq!(read_all(&mut archive)[0].1, Err(Io));
    disk.bad.store(usize::MAX - 1, Ordering::Relaxed);
    let found = read_all(&mut archive);
    assert_eq!(found[0].1.as_ref().err(), None);
    assert_eq!(intact(&found), ["sound.bin"]);
}

/// The search for the next header leaves out the page with the bad place.
#[test]
fn headers_that_cannot_be_read() {
    for name in SIMPLE {
        let data = load(name);
        let files = files(&data);
        for block in &files {
            let bad = block.header.start + 9;
            let error = read_worn_out(&data, bad, &OpenOptions::default()).unwrap_err();
            assert_eq!(error.code(), Io);
            let found = read_worn_out(&data, bad, &lenient()).unwrap();
            assert!(found.iter().all(Result::is_ok));
            let is_safe = |b: &&Block| {
                b.header.end <= block.header.start || b.header.start / 4096 > bad / 4096
            };
            assert!(
                found.len() >= files.iter().filter(is_safe).count(),
                "{name}"
            );
            assert!(found.len() < files.len());
        }
    }
}

/// The first file is shorter than it claims to be, and the second one cannot even
/// be begun. The last one happens to need nothing of what is in front of it.
#[test]
fn several_broken_files_in_a_solid_archive() {
    let mut data = load("rar4-text.rar");
    let files = files(&data);
    change(&mut data, &files[0], |header| {
        header[11..15].copy_from_slice(&10_000_000u32.to_le_bytes());
    });
    change(&mut data, &files[1], |header| header[24] = 99);
    let mut archive = open_bytes(data, &OpenOptions::default()).unwrap();
    let found = read_all(&mut archive);
    let codes: Vec<Option<ErrorCode>> = found
        .iter()
        .map(|(_, d)| d.as_ref().err().copied())
        .collect();
    assert_eq!(
        codes,
        [
            Some(Truncated),
            Some(UnsupportedMethod),
            Some(Truncated),
            None
        ]
    );
    assert_eq!(intact(&found), ["code.bin"]);
}
