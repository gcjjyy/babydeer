//! Different entries that want the same place, and names that are hard to store.

use std::{
    fs,
    process::Command,
    sync::{Arc, Mutex},
};

use babydeer_core::{Ctx, ErrorCode, Limits, extract::*};
use unicode_normalization::UnicodeNormalization;

use crate::{
    Node, contents, files, names, plain, recording, run,
    script::{archive, dir, file},
    text, threads, tree,
};

fn policies() -> [ConflictPolicy; 5] {
    [
        ConflictPolicy::Rename,
        ConflictPolicy::Overwrite,
        ConflictPolicy::OverwriteOlder,
        ConflictPolicy::Skip,
        ConflictPolicy::Fail,
    ]
}

#[test]
fn different_entries_never_replace_each_other() {
    let reports = ["jan", "feb", "mar"].map(|month| {
        // The later one is newer, so that every policy would accept it.
        let time = match month {
            "jan" => "2020-01-01T00:00:00Z",
            "feb" => "2020-02-01T00:00:00Z",
            _ => "2020-03-01T00:00:00Z",
        };
        file(&format!("{month}/report.txt"), month).modified(time)
    });
    for conflicts in policies() {
        for flatten in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let options = ExtractOptions {
                conflicts: conflicts.clone(),
                flatten,
                strip_components: usize::from(!flatten),
                ..plain(dir.path())
            };
            let (recorder, ctx) = recording(1);
            let report = archive(reports.clone()).extract(&options, &ctx).unwrap();
            assert_eq!(
                contents(dir.path()),
                ["feb", "jan", "mar"],
                "{conflicts:?} {flatten}"
            );
            assert_eq!(text(dir.path().join("report.txt")), "jan");
            assert_eq!(report.files, 3);
            // The user should know why the names are not those in the archive.
            assert_eq!(recorder.warning_codes(), ["renamed_duplicate"; 2]);
        }
    }
}

#[test]
fn names_made_equal_by_cleaning_stay_apart() {
    let composed = "한글.txt";
    let decomposed: String = composed.nfd().collect();
    let items = [
        file(composed, "composed"),
        file(&decomposed, "decomposed"),
        file("log\u{1}", "one"),
        file("log\u{2}", "two"),
        file("/etc/x", "absolute"),
        file("etc/x", "relative"),
        file("./plain", "with a dot"),
        file("plain", "without"),
    ];
    for conflicts in policies() {
        let dir = tempfile::tempdir().unwrap();
        let options = ExtractOptions {
            conflicts,
            ..plain(dir.path())
        };
        let report = run(items.clone(), &options);
        assert_eq!(report.files, 8);
        assert_eq!(files(dir.path()).len(), 8, "{:?}", files(dir.path()));
    }
}

#[test]
fn a_repeated_name_means_the_last_one() {
    let time = "2020-01-01T00:00:00Z";
    let items = [
        file("a.txt", "first").modified(time),
        file("A.txt", "other").modified(time),
        file("a.txt", "second").modified(time),
        file("a.txt", "third").modified(time),
    ];
    for conflicts in policies() {
        let dir = tempfile::tempdir().unwrap();
        let options = ExtractOptions {
            conflicts: conflicts.clone(),
            ..plain(dir.path())
        };
        let (recorder, ctx) = recording(1);
        let report = archive(items.clone()).extract(&options, &ctx).unwrap();
        // Where upper and lower case are the same, "A.txt" has the name already.
        let is_same = dir.path().join("a.TXT").exists();
        let name = if is_same { "a (2).txt" } else { "a.txt" };
        assert_eq!(text(dir.path().join(name)), "third", "{conflicts:?}");
        assert_eq!(contents(dir.path()), ["other", "third"]);
        assert!(report.is_complete());
        // Two of the four were given up for the last one.
        assert_eq!((report.files, report.skipped), (2, 2));
        let codes = recorder.warning_codes();
        assert!(codes.contains(&"duplicate_entry"), "{codes:?}");
    }
}

struct Always(Resolution, Mutex<Vec<String>>);

impl ConflictResolver for Always {
    fn resolve(&self, conflict: &Conflict<'_>) -> Resolution {
        self.1.lock().unwrap().push(conflict.entry.path.clone());
        self.0
    }
}

#[test]
fn files_written_over_existing_ones_are_remembered() {
    // A repetition is not a second conflict with the user's file.
    let items = [
        file("a.txt", "first").modified("2020-01-01T00:00:00Z"),
        file("a.txt", "second").modified("2020-01-01T00:00:00Z"),
    ];
    let answers = Arc::new(Always(Resolution::Overwrite, Mutex::default()));
    for conflicts in [
        ConflictPolicy::OverwriteOlder,
        ConflictPolicy::Ask(answers.clone()),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("a.txt");
        fs::write(&old, "old").unwrap();
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        let old = fs::File::options().write(true).open(old).unwrap();
        old.set_modified(time).unwrap();
        drop(old);
        let options = ExtractOptions {
            conflicts: conflicts.clone(),
            ..plain(dir.path())
        };
        run(items.clone(), &options);
        assert_eq!(files(dir.path()), [("a.txt".into(), "second".into())]);
    }
    assert_eq!(*answers.1.lock().unwrap(), ["a.txt"], "asked twice");
}

/// A link stands in for a file system that ignores case, unless there is one: `D` and `d`
/// are the same folder.
#[cfg(unix)]
#[test]
fn files_that_meet_on_a_case_insensitive_system_are_both_kept() {
    let items = [
        file("d/Makefile", "upper"),
        file("D/Makefile", "lower"),
        file("d/new", "new 1"),
        file("D/new", "new 2"),
    ];
    for conflicts in policies() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("d")).unwrap();
        if !dir.path().join("D").exists() {
            std::os::unix::fs::symlink("d", dir.path().join("D")).unwrap();
        }
        fs::write(dir.path().join("d/Makefile"), "old").unwrap();
        let options = ExtractOptions {
            conflicts: conflicts.clone(),
            ..plain(dir.path())
        };
        let report = run(items.clone(), &options);
        let mut found = contents(dir.path());
        found.retain(|c| c != "-> d");
        let expected: &[&str] = match conflicts {
            ConflictPolicy::Rename => &["lower", "new 1", "new 2", "old", "upper"],
            ConflictPolicy::Overwrite | ConflictPolicy::OverwriteOlder => {
                &["lower", "new 1", "new 2", "upper"]
            }
            _ => &["new 1", "new 2", "old"],
        };
        if let ConflictPolicy::OverwriteOlder = conflicts {
            // Without a time in the archive nothing is known to be newer.
            assert_eq!(found, ["new 1", "new 2", "old"]);
        } else {
            assert_eq!(found, expected, "{conflicts:?} {report:?}");
        }
    }
}

#[test]
fn a_file_and_a_folder_of_the_same_name() {
    // Whatever comes first, nothing is lost.
    for items in [
        [file("x", "file"), file("x/y", "inside")],
        [file("x/y", "inside"), file("x", "file")],
    ] {
        let dir = tempfile::tempdir().unwrap();
        let report = run(items, &plain(dir.path()));
        assert_eq!(contents(dir.path()), ["file", "inside"], "{report:?}");
        assert!(report.is_complete());
    }
    // Something of the user is in the way.
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("data"), "mine").unwrap();
    fs::create_dir(dir.path().join("notes")).unwrap();
    let items = [
        file("data/1", "one"),
        file("data/2", "two"),
        file("notes", "text"),
    ];
    let report = run(items.clone(), &plain(dir.path()));
    assert!(report.is_complete(), "{report:?}");
    assert_eq!(
        names(dir.path()),
        [
            "data",
            "data (2)",
            "data (2)/1",
            "data (2)/2",
            "notes",
            "notes (2)"
        ]
    );
    // Overwriting a folder with a file was never agreed on.
    let options = ExtractOptions {
        conflicts: ConflictPolicy::Overwrite,
        ..plain(dir.path())
    };
    let report = run(items, &options);
    assert!(
        report
            .failures
            .iter()
            .all(|f| f.code == ErrorCode::AlreadyExists)
    );
    assert_eq!(report.failures.len(), 3);
    assert_eq!(text(dir.path().join("data")), "mine");
}

#[test]
fn numbers_fit_into_long_names() {
    // 84 syllables are 253 bytes with the extension.
    let long = format!("{}.txt", "가".repeat(83));
    assert_eq!(long.len(), 253);
    let dir = tempfile::tempdir().unwrap();
    for round in 0..3 {
        let report = run([file(&long, "text")], &plain(dir.path()));
        assert!(report.is_complete(), "round {round}: {report:?}");
    }
    let found = names(dir.path());
    assert_eq!(found.len(), 3);
    assert!(found.iter().all(|n| n.ends_with(".txt")));

    // The same for the folder of the archive.
    let dir = tempfile::tempdir().unwrap();
    let folder = "나".repeat(85);
    for _ in 0..3 {
        let items = [dir_entry(&folder), file(&format!("{folder}/a"), "text")];
        let report = run(items, &ExtractOptions::new(dir.path()));
        assert!(report.is_complete(), "{report:?}");
    }
    assert_eq!(contents(dir.path()).len(), 3);
}

fn dir_entry(name: &str) -> crate::Item {
    dir(name)
}

#[test]
fn absurdly_deep_names_are_refused() {
    let deep = |levels: usize| format!("{}x", "d/".repeat(levels));
    let dir = tempfile::tempdir().unwrap();
    let report = run(
        [
            file(&deep(100), "deep"),
            file(&deep(1800), "too deep"),
            file("good", "good"),
        ],
        &plain(dir.path()),
    );
    assert_eq!(report.files, 2);
    assert_eq!(report.failures.len(), 1);
    assert_eq!(report.failures[0].code, ErrorCode::NameTooLong);
    // Nothing was created for the refused one.
    assert_eq!(names(dir.path()).len(), 100 + 2);
}

#[test]
fn folders_made_for_long_names_count_as_entries() {
    let items = (0..20).map(|n| {
        let folders: Vec<_> = (0..50).map(|level| format!("{n}-{level}")).collect();
        file(&format!("{}/x", folders.join("/")), "")
    });
    let dir = tempfile::tempdir().unwrap();
    let ctx = Ctx::builder()
        .limits(Limits {
            max_entries: Some(300),
            ..Limits::default()
        })
        .threads(1)
        .build();
    let result = archive(items).extract(&plain(dir.path()), &ctx);
    let stopped = result.map_or_else(|e| e, |report| report.stopped_by.unwrap());
    assert_eq!(stopped.code(), ErrorCode::LimitExceeded);
    let made = tree(dir.path());
    let folders = made.values().filter(|node| **node == Node::Folder);
    assert_eq!(folders.count(), 300);
}

/// Changing the current folder would disturb the other tests, so this one starts
/// itself again in another folder.
#[test]
fn an_empty_destination_is_the_current_folder() {
    const IN_CHILD: &str = "BABYDEER_TEST_EMPTY_DESTINATION";
    if std::env::var_os(IN_CHILD).is_some() {
        let mut archive = archive([file("a", "a"), file("b", "b")]);
        let options = ExtractOptions::new("");
        archive.plan_extraction(&options).unwrap();
        archive.extract(&options, &threads(1)).unwrap();
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "names::an_empty_destination_is_the_current_folder",
        ])
        .env(IN_CHILD, "1")
        .current_dir(dir.path())
        .output()
        .unwrap()
        .status;
    assert!(status.success());
    assert_eq!(names(dir.path()), ["sample", "sample/a", "sample/b"]);
}

#[test]
fn written_file_history_tracks_only_final_names_and_respects_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path();
    fs::write(dest.join("photos"), "mine").unwrap();
    fs::write(dest.join("x.txt"), "mine").unwrap();
    let items = [
        file("photos/trip.jpg", "image"),
        file("../outside", "unsafe"),
        file("x.txt", "new"),
        file("y.txt", "other"),
    ];
    let options = ExtractOptions {
        written_limit: 2,
        ..plain(dest)
    };
    let report = archive(items).extract(&options, &threads(4)).unwrap();
    assert_eq!(report.files, 3);
    assert_eq!(
        report.written,
        [dest.join("photos (2)/trip.jpg"), dest.join("x (2).txt")]
    );
    assert!(report.written.iter().all(|file| file.is_file()));
    let options = ExtractOptions {
        conflicts: ConflictPolicy::Skip,
        written_limit: 2,
        ..plain(dest)
    };
    let items = [file("x.txt", "omitted"), file("new.txt", "kept")];
    assert_eq!(run(items, &options).written, [dest.join("new.txt")]);
    assert!(run([file("z.txt", "z")], &plain(dest)).written.is_empty());
}
