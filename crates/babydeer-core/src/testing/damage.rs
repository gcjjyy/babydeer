//! Reading damaged archives.

use std::{
    io::Read,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use super::Rng;
use crate::{
    ctx::{CancelToken, Ctx, Limits, OutputMeter},
    engine::{Archive, Engine},
    entry::Entry,
    error::Error,
    format::{Input, OpenOptions},
    password::{Password, Passwords},
    reader::{Flow, MeteredReader, Selection},
    source::SharedSource,
};

/// Open `data` and do everything with it that does not write files, tolerating
/// every error.
///
/// Panics if a reader takes wrong data for good, see [`check_claims`].
pub fn exercise(engine: &Engine, data: Vec<u8>, name: &str, lenient: bool) {
    let ctx = Ctx::builder()
        .limits(Limits {
            max_total_bytes: Some(32 << 20),
            max_entries: Some(100_000),
            ..Limits::default()
        })
        .threads(1)
        .build();
    let source: SharedSource = Arc::new(data);
    let options = OpenOptions {
        passwords: Arc::new(Passwords::new([Password::new("pw")])),
        lenient,
        // Streams can be listed in two ways, and both should get their share.
        defer_listing: source.size() % 2 == 1,
        ..OpenOptions::default()
    };
    let input = Input::from_source(source, name);
    let Ok(mut archive) = engine.open_input(input, &options, &ctx) else {
        return;
    };
    check_claims(&mut archive, &ctx);
    if archive.list(&ctx).is_ok() {
        if lenient {
            let _ = archive.salvage(&ctx);
        }
        let everything = Selection::All;
        let _ = archive
            .reader()
            .read_raw(&everything, &ctx, &mut |_, _| Ok(()));
    }
}

/// Read all entries. Those that can be read to the end without an error must
/// have the size and the checksum that the reader itself states for them.
fn check_claims(archive: &mut Archive, ctx: &Ctx) {
    let meter = OutputMeter::new(archive.packed_size());
    let mut buffer = vec![0; 64 << 10];
    let mut check = |entry: &Entry, data: &mut dyn Read| {
        let mut data = MeteredReader::new(data, &meter, ctx);
        let mut size = 0;
        let mut crc = crc32fast::Hasher::new();
        loop {
            match data.read(&mut buffer).map_err(Error::from) {
                Ok(0) => break,
                Ok(n) => {
                    size += n as u64;
                    crc.update(&buffer[..n]);
                }
                Err(e) if e.is_fatal() => return Err(e),
                Err(_) => return Ok(Flow::Continue),
            }
        }
        if entry.is_file() {
            let name = &entry.path;
            let stated = entry.size.unwrap_or(size);
            assert_eq!(size, stated, "{name:?} should have another size");
            let crc = crc.finalize();
            let stated = entry.crc32.unwrap_or(crc);
            assert_eq!(crc, stated, "{name:?} should have another CRC-32");
        }
        Ok(Flow::Continue)
    };
    let _ = archive.read_entries(&Selection::All, ctx, &mut check);
}

/// Run a reader on `iterations` damaged versions of `sample`.
///
/// Deterministic, so a failure can be reproduced; the seed is printed when a
/// case panics or takes too long.
pub fn mutate(engine: &Engine, sample: &[u8], name: &str, iterations: u32) {
    const TIMEOUT: Duration = Duration::from_secs(60);
    let current = Arc::new(AtomicU64::new(0));
    let done = CancelToken::new();
    let watchdog = {
        let (current, done, name) = (Arc::clone(&current), done.clone(), name.to_owned());
        std::thread::spawn(move || {
            let (mut last, mut since) = (0, Instant::now());
            while !done.is_cancelled() {
                std::thread::sleep(Duration::from_millis(50));
                let now = current.load(Ordering::Relaxed);
                if now != last {
                    (last, since) = (now, Instant::now());
                } else if since.elapsed() > TIMEOUT {
                    eprintln!("{name}: mutation {now} hangs");
                    std::process::abort();
                }
            }
        })
    };
    for i in 0..iterations {
        current.store(u64::from(i) + 1, Ordering::Relaxed);
        let data = damaged(sample, u64::from(i));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            exercise(engine, data, name, i % 2 == 0);
        }));
        if result.is_err() {
            done.cancel();
            panic!("{name}: mutation {i} panics; reproduce with testing::damaged(sample, {i})");
        }
    }
    done.cancel();
    let _ = watchdog.join();
}

/// The damaged version of `sample` for a seed.
pub fn damaged(sample: &[u8], seed: u64) -> Vec<u8> {
    const INTERESTING: &[u8] = &[0, 1, 0x7f, 0x80, 0xfe, 0xff];
    let mut rng = Rng(seed ^ 0x5eed);
    let mut data = sample.to_vec();
    for _ in 0..=rng.below(4) {
        if data.is_empty() {
            break;
        }
        // Headers sit at both ends; prefer them over compressed data.
        let at = match rng.below(4) {
            0 => rng.below(data.len().min(128)),
            1 => data.len() - 1 - rng.below(data.len().min(128)),
            _ => rng.below(data.len()),
        };
        let run = 1 + rng.below(8);
        let end = (at + run).min(data.len());
        match rng.below(8) {
            0 => data[at] ^= 1 << rng.below(8),
            1 => data[at] = rng.next_u64() as u8,
            2 => data[at] = INTERESTING[rng.below(INTERESTING.len())],
            3 => data[at..end].fill(INTERESTING[rng.below(INTERESTING.len())]),
            4 => data.truncate(at),
            5 => drop(data.drain(at..end)),
            6 => {
                let extra = rng.bytes(run);
                data.splice(at..at, extra);
            }
            _ => {
                let from = rng.below(data.len());
                let chunk = data[from..(from + run * 4).min(data.len())].to_vec();
                let end = (at + chunk.len()).min(data.len());
                let len = end - at;
                data[at..end].copy_from_slice(&chunk[..len]);
            }
        }
    }
    data
}
