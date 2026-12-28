//! The number of threads must change nothing but the speed.

use std::sync::atomic::Ordering;

use babydeer_core::{Ctx, Error, ErrorCode, Limits, extract::*};

use crate::{
    contents, files, names, overwriting, plain,
    script::{Script, archive, file},
    text, threads,
};

const MB: usize = 1 << 20;

#[test]
fn a_failing_entry_removes_only_its_own_file() {
    // Both become "x.bin"; the first one is broken and takes longer.
    let items = [
        file("./x.bin", vec![b'-'; 4 * MB]).fails(Error::checksum("wrong")),
        file("x.bin", vec![b'+'; MB]),
        file("y.bin", vec![b'y'; MB]),
    ];
    for _ in 0..5 {
        let place = tempfile::tempdir().unwrap();
        let report = archive(items.clone())
            .extract(&plain(place.path()), &threads(3))
            .unwrap();
        assert_eq!((report.files, report.failures.len()), (2, 1));
        assert_eq!(names(place.path()), ["x.bin", "y.bin"]);
        assert!(text(place.path().join("x.bin")).starts_with('+'));
        assert_eq!(report.roots.len(), 2);
    }
}

#[test]
fn the_result_does_not_depend_on_the_number_of_threads() {
    let mut items = Vec::new();
    for round in 0..4 {
        for name in ["./same", "/same", "same", "Same", "d/same", "other"] {
            let mut data = vec![b'.'; 300_000];
            data.extend(format!("{round} {name}").as_bytes());
            items.push(file(name, data));
        }
    }
    let mut results = Vec::new();
    for count in [1, 2, 3, 8] {
        for flatten in [false, true] {
            let place = tempfile::tempdir().unwrap();
            let options = ExtractOptions {
                flatten,
                ..plain(place.path())
            };
            let report = archive(items.clone())
                .extract(&options, &threads(count))
                .unwrap();
            let mut found = files(place.path());
            for (_, content) in &mut found {
                *content = content.trim_start_matches('.').to_owned();
            }
            results.push((flatten, found, report.files, report.skipped));
        }
    }
    for result in &results {
        let first = results.iter().find(|r| r.0 == result.0).unwrap();
        assert_eq!(result, first);
    }
}

#[test]
fn forged_sizes_do_not_overflow() {
    let huge = Some(u64::MAX - 5);
    let items = (0..6).map(|n| file(&format!("f{n}"), format!("{n}")).claims(huge));
    let place = tempfile::tempdir().unwrap();
    let mut archive = archive(items);
    // So much does not fit, unless files make room for others. Not every disk
    // says how much space it has.
    if let Err(e) = archive.extract(&plain(place.path()), &threads(3)) {
        assert_eq!(e.code(), ErrorCode::DiskFull);
        assert!(names(place.path()).is_empty());
    }
    let report = archive
        .extract(&overwriting(place.path()), &threads(3))
        .unwrap();
    assert_eq!(report.files, 6);
    assert_eq!(contents(place.path()).len(), 6);
}

#[test]
fn decoders_share_the_memory() {
    const MIB: u64 = 1 << 20;
    let limits = Limits {
        max_decoder_memory: Some(100 * MIB),
        ..Limits::default()
    };
    let items = (0..32).map(|n| {
        // Most need less than their share, some more, and two nearly everything.
        let memory = match n {
            5 | 20 => 90,
            _ if n % 5 == 1 => 40,
            _ => 10,
        };
        let name = if n % 4 == 0 {
            "same".into()
        } else {
            format!("f{n}")
        };
        let content = [vec![b'.'; 300_000], format!("{n}").into()].concat();
        file(&format!("./{n}/../{name}").replace("/../", "/"), content).needs(memory * MIB)
    });
    let script = Script::new(items);
    let mut results = Vec::new();
    for script in [script.clone(), script.gives_up_without_memory()] {
        for count in [1, 2, 8] {
            let place = tempfile::tempdir().unwrap();
            let options = ExtractOptions {
                flatten: true,
                ..plain(place.path())
            };
            let ctx = Ctx::builder().limits(limits).threads(count).build();
            let report = script.open().extract(&options, &ctx).unwrap();
            assert!(report.is_complete(), "{report:?}");
            assert_eq!(report.files, 32);
            assert_eq!(ctx.snapshot().done_entries, 32);
            results.push(files(place.path()));
        }
        let most = script.log.most_memory.load(Ordering::Relaxed);
        assert!((90 * MIB..=100 * MIB).contains(&most), "{most}");
    }
    assert!(results.iter().all(|result| *result == results[0]));

    let too_much = Script::new([file("a", "a"), file("b", "b").needs(101 * MIB)]);
    let place = tempfile::tempdir().unwrap();
    let ctx = Ctx::builder().limits(limits).threads(2).build();
    let report = too_much.open().extract(&plain(place.path()), &ctx).unwrap();
    assert_eq!(report.stopped_by.unwrap().code(), ErrorCode::LimitExceeded);
}

#[test]
fn blocks_are_decoded_once_and_threads_are_shared_out() {
    let items = (0..64).map(|n| {
        let data = vec![n as u8; 200_000];
        file(&format!("f{n}"), data).in_block(n / 8)
    });
    let script = Script::new(items);
    for (count, each) in [(1, 1), (4, 1), (8, 1), (32, 4)] {
        script.log.blocks.lock().unwrap().clear();
        script.log.threads.lock().unwrap().clear();
        let place = tempfile::tempdir().unwrap();
        let report = script
            .open()
            .extract(&plain(place.path()), &threads(count))
            .unwrap();
        assert_eq!(report.files, 64);
        let mut blocks = script.log.blocks.lock().unwrap().clone();
        blocks.sort_unstable();
        assert_eq!(blocks, (0..8).collect::<Vec<_>>(), "{count} threads");
        let used = script.log.threads.lock().unwrap().clone();
        assert!(used.iter().all(|&n| n == each), "{count}: {used:?}");
        assert!(used.iter().sum::<usize>() <= count);
    }
}

#[test]
fn a_reader_that_runs_out_of_copies_loses_nothing() {
    for forks in 0..3 {
        let items = (0..20).map(|n| file(&format!("f{n}"), vec![1; 400_000]));
        let script = Script::new(items).forks(forks);
        let place = tempfile::tempdir().unwrap();
        let report = script
            .open()
            .extract(&plain(place.path()), &threads(8))
            .unwrap();
        assert_eq!(report.files, 20);
        assert!(script.log.passes.load(Ordering::Relaxed) >= 1);
    }
}
