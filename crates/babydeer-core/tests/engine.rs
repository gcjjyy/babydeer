//! End-to-end tests of the engine using the trivial `testbox` format.

use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
};

#[cfg(unix)]
use babydeer_core::extract::SymlinkPolicy;
use babydeer_core::{
    Ctx, Engine, EntryKind, ErrorCode, Limits, Patterns,
    engine::Archive,
    extract::{
        Conflict, ConflictPolicy, ConflictResolver, ExtractOptions, ExtractReport, FolderMode,
        Resolution,
    },
    format::{Input, OpenOptions},
    testing::{Conformance, TestBox, mutate},
};

const FILE: EntryKind = EntryKind::File;
const DIR: EntryKind = EntryKind::Directory;

fn symlink(target: &str) -> EntryKind {
    EntryKind::Symlink {
        target: target.into(),
    }
}

#[cfg(unix)]
fn hardlink(target: &str) -> EntryKind {
    EntryKind::Hardlink {
        target: target.into(),
    }
}

fn open(entries: &[(&str, EntryKind, &[u8])]) -> Archive {
    let source = Arc::new(TestBox::build(entries));
    TestBox::engine()
        .open_input(
            Input::from_source(source, "sample.tbox"),
            &OpenOptions::default(),
            &Ctx::default(),
        )
        .unwrap()
}

fn extract(archive: &mut Archive, options: &ExtractOptions) -> ExtractReport {
    archive.extract(options, &Ctx::default()).unwrap()
}

/// Options that extract straight into `dest`.
fn plain(dest: &Path) -> ExtractOptions {
    ExtractOptions {
        folder: FolderMode::Never,
        ..ExtractOptions::new(dest)
    }
}

fn listing(dir: &Path) -> Vec<String> {
    let mut names = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(folder) = stack.pop() {
        for item in fs::read_dir(folder).unwrap() {
            let item = item.unwrap();
            let relative = item.path().strip_prefix(dir).unwrap().to_owned();
            names.push(relative.to_string_lossy().replace('\\', "/"));
            if item.file_type().unwrap().is_dir() {
                stack.push(item.path());
            }
        }
    }
    names.sort();
    names
}

#[test]
fn conformance_of_the_test_format() {
    Conformance::new(Arc::new(TestBox), "testbox").all(300);
}

#[test]
fn smart_mode_creates_a_folder_only_when_needed() {
    let dir = tempfile::tempdir().unwrap();
    let smart = ExtractOptions::new(dir.path());

    let mut several = open(&[("a.txt", FILE, b"a"), ("b.txt", FILE, b"b")]);
    let report = extract(&mut several, &smart);
    assert_eq!(report.dest, dir.path().join("sample"));
    assert_eq!(
        listing(dir.path()),
        ["sample", "sample/a.txt", "sample/b.txt"]
    );
    // Doing it again must not mix the results.
    let report = extract(&mut several, &smart);
    assert_eq!(report.dest, dir.path().join("sample (2)"));

    let dir = tempfile::tempdir().unwrap();
    let smart = ExtractOptions::new(dir.path());
    let mut single = open(&[("top", DIR, b""), ("top/a.txt", FILE, b"a")]);
    let report = extract(&mut single, &smart);
    assert_eq!(report.dest, dir.path());
    assert_eq!(report.roots, [dir.path().join("top")]);
    // "top" exists now, so the second round goes into its own folder.
    extract(&mut single, &smart);
    assert!(dir.path().join("sample/top/a.txt").exists());
}

#[test]
fn keeping_both_gives_a_lone_item_a_number() {
    // The folder has the name of the archive, as usual.
    let dir = tempfile::tempdir().unwrap();
    let smart = ExtractOptions::new(dir.path());
    let mut folder = open(&[("sample", DIR, b""), ("sample/a.txt", FILE, b"a")]);
    extract(&mut folder, &smart);
    let report = extract(&mut folder, &smart);
    assert_eq!(report.dest, dir.path().join("sample (2)"));
    assert_eq!(
        listing(dir.path()),
        ["sample", "sample (2)", "sample (2)/a.txt", "sample/a.txt"]
    );

    let dir = tempfile::tempdir().unwrap();
    let smart = ExtractOptions::new(dir.path());
    let mut file = open(&[("a.txt", FILE, b"a")]);
    extract(&mut file, &smart);
    extract(&mut file, &smart);
    assert_eq!(listing(dir.path()), ["a (2).txt", "a.txt"]);
}

#[test]
fn other_policies_use_the_folder_that_is_there() {
    let entries = [("a.txt", FILE, &b"new"[..]), ("b.txt", FILE, b"b")];
    for (policy, expected) in [
        (ConflictPolicy::Overwrite, "new"),
        (ConflictPolicy::Skip, "old"),
        (ConflictPolicy::Fail, "old"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("sample")).unwrap();
        fs::write(dir.path().join("sample/a.txt"), "old").unwrap();
        let options = ExtractOptions {
            conflicts: policy.clone(),
            ..ExtractOptions::new(dir.path())
        };
        let report = extract(&mut open(&entries), &options);
        assert_eq!(report.dest, dir.path().join("sample"), "{policy:?}");
        let content = fs::read_to_string(dir.path().join("sample/a.txt")).unwrap();
        assert_eq!(content, expected, "{policy:?}");
        assert_eq!(
            listing(dir.path()),
            ["sample", "sample/a.txt", "sample/b.txt"]
        );
    }

    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("sample"), "a file").unwrap();
    let options = ExtractOptions {
        conflicts: ConflictPolicy::Overwrite,
        ..ExtractOptions::new(dir.path())
    };
    let e = open(&entries)
        .extract(&options, &Ctx::default())
        .unwrap_err();
    assert_eq!(e.code(), ErrorCode::AlreadyExists);
}

/// Names and content of everything in a folder.
fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let content = |name: &String| fs::read(dir.join(name)).unwrap_or_default();
    let names = listing(dir).into_iter();
    names.map(|n| (n.clone(), content(&n))).collect()
}

#[test]
fn extracting_in_one_pass_gives_the_same_result() {
    let archives: [&[(&str, EntryKind, &[u8])]; 6] = [
        &[("a.txt", FILE, b"new"), ("b.txt", FILE, b"b")],
        &[("sample", DIR, b""), ("sample/a.txt", FILE, b"new")],
        &[("other/a.txt", FILE, b"new"), ("other/b/c", FILE, b"c")],
        &[("a.txt", FILE, b"new")],
        &[
            ("photos/a.txt", FILE, b"new"),
            ("__MACOSX/photos/._a.txt", FILE, b"junk"),
            ("photos/.DS_Store", FILE, b"junk"),
        ],
        &[],
    ];
    let policies = [
        ConflictPolicy::Rename,
        ConflictPolicy::Overwrite,
        ConflictPolicy::OverwriteOlder,
        ConflictPolicy::Skip,
        ConflictPolicy::Fail,
    ];
    for (number, entries) in archives.iter().enumerate() {
        for conflicts in &policies {
            for folder in [FolderMode::Smart, FolderMode::Always, FolderMode::Never] {
                let results = [false, true].map(|defer_listing| {
                    let dir = tempfile::tempdir().unwrap();
                    let options = ExtractOptions {
                        folder,
                        conflicts: conflicts.clone(),
                        skip_junk: true,
                        ..ExtractOptions::new(dir.path())
                    };
                    // The second and third time there is something in the way.
                    let rounds = [(); 3].map(|()| {
                        let open = OpenOptions {
                            defer_listing,
                            ..OpenOptions::default()
                        };
                        let source = Arc::new(TestBox::build(entries));
                        let input = Input::from_source(source, "sample.tbox");
                        let mut archive = TestBox::engine()
                            .open_input(input, &open, &Ctx::default())
                            .unwrap();
                        let mut report = extract(&mut archive, &options);
                        report.roots.sort();
                        let inside = |p: &Path| p.strip_prefix(dir.path()).unwrap().to_owned();
                        let roots: Vec<_> = report.roots.iter().map(|r| inside(r)).collect();
                        for file in ["a.txt", "sample/a.txt", "other/a.txt"] {
                            let file = dir.path().join(file);
                            if file.exists() {
                                fs::write(file, "mine").unwrap();
                            }
                        }
                        let failures = report.failures.len();
                        (inside(&report.dest), roots, report.files, failures)
                    });
                    (rounds, snapshot(dir.path()))
                });
                let [listed, one_pass] = results;
                assert_eq!(one_pass, listed, "{number} {conflicts:?} {folder:?}");
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn a_failure_leaves_no_empty_folders() {
    let mut damaged = TestBox::build(&[("a.txt", FILE, b"first"), ("b.txt", FILE, b"second")]);
    for text in [&b"first"[..], b"second"] {
        let at = damaged.windows(text.len()).position(|w| w == text).unwrap();
        damaged[at] ^= 1;
    }
    let damaged = Arc::new(damaged);
    for defer_listing in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let try_in = |folder: &Path| {
            let open = OpenOptions {
                defer_listing,
                ..OpenOptions::default()
            };
            let input = Input::from_source(damaged.clone(), "sample.tbox");
            let archive = TestBox::engine().open_input(input, &open, &Ctx::default());
            let report = extract(&mut archive.unwrap(), &ExtractOptions::new(folder));
            assert_eq!((report.files, report.failures.len()), (0, 2));
        };
        try_in(&dir.path().join("new/deep"));
        assert!(
            snapshot(dir.path()).is_empty(),
            "{:?}",
            snapshot(dir.path())
        );
        // One that was there before is none of our business.
        let existing = dir.path().join("existing");
        fs::create_dir(&existing).unwrap();
        try_in(&existing);
        assert!(existing.is_dir() && snapshot(&existing).is_empty());
    }
}

#[cfg(unix)]
#[test]
fn an_existing_folder_must_not_lead_elsewhere() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("sample")).unwrap();
    let options = ExtractOptions {
        conflicts: ConflictPolicy::Overwrite,
        ..ExtractOptions::new(dir.path())
    };
    let mut archive = open(&[("a.txt", FILE, b"a"), ("b.txt", FILE, b"b")]);
    let e = archive.extract(&options, &Ctx::default()).unwrap_err();
    assert_eq!(e.code(), ErrorCode::UnsafePath);
    assert!(listing(outside.path()).is_empty());
}

#[test]
fn a_plan_tells_what_is_in_the_way_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let archive = open(&[
        ("d", DIR, b""),
        ("d/new.txt", FILE, b"1"),
        ("d/old.txt", FILE, b"2"),
        ("blocked/x.txt", FILE, b"3"),
        ("fresh/y.txt", FILE, b"4"),
        ("../evil", FILE, b"5"),
        (".DS_Store", FILE, b"6"),
    ]);
    fs::create_dir(dir.path().join("d")).unwrap();
    fs::write(dir.path().join("d/old.txt"), "").unwrap();
    fs::write(dir.path().join("blocked"), "").unwrap();
    let before = listing(dir.path());
    let options = ExtractOptions {
        skip_junk: true,
        ..plain(dir.path())
    };
    let plan = archive.plan_extraction(&options).unwrap();
    let conflicts: Vec<_> = plan.conflicts().map(|i| i.index).collect();
    assert_eq!(conflicts, [2, 3]);
    assert_eq!(plan.items.len(), 5);
    assert_eq!(plan.refused.len(), 1);
    assert_eq!(plan.refused[0].code, ErrorCode::UnsafePath);

    // Nothing is known to be in the way of a folder that will be new.
    let plan = archive
        .plan_extraction(&ExtractOptions::new(dir.path().join("not/there")))
        .unwrap();
    assert_eq!(plan.dest, dir.path().join("not/there/sample"));
    assert_eq!(plan.conflicts().count(), 0);
    assert_eq!(listing(dir.path()), before);
}

#[test]
fn climbing_out_is_refused_but_the_rest_is_extracted() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("dest");
    let mut archive = open(&[
        ("../evil.txt", FILE, b"evil"),
        ("ok/../../evil.txt", FILE, b"evil"),
        ("/abs/file.txt", FILE, b"fine"),
        ("good.txt", FILE, b"good"),
    ]);
    let report = extract(&mut archive, &plain(&dest));
    assert_eq!(report.failures.len(), 2);
    assert!(
        report
            .failures
            .iter()
            .all(|f| f.code == ErrorCode::UnsafePath)
    );
    assert_eq!(listing(&dest), ["abs", "abs/file.txt", "good.txt"]);
    assert_eq!(listing(dir.path()).len(), 4);
}

#[cfg(unix)]
#[test]
fn links_cannot_be_used_to_write_outside() {
    let dir = tempfile::tempdir().unwrap();
    let outside = dir.path().join("outside");
    let dest = dir.path().join("dest");
    fs::create_dir_all(&outside).unwrap();
    let absolute = outside.to_str().unwrap();
    let mut archive = open(&[
        // The classic: a link first, then a file "inside" of it.
        ("link", symlink("../outside"), b""),
        ("link/pwned.txt", FILE, b"evil"),
        ("abs", symlink(absolute), b""),
        ("abs/pwned.txt", FILE, b"evil"),
        // A chain in which every single step looks harmless.
        ("d1/d2/up", symlink(".."), b""),
        ("d1/d2/chain", symlink("up/../.."), b""),
        // A file link that is overwritten later.
        ("file", symlink("../outside/file.txt"), b""),
        ("file", FILE, b"evil"),
        // Hard link to a file outside.
        ("hard", hardlink("../outside/secret"), b""),
        ("fine", symlink("good.txt"), b""),
        ("good.txt", FILE, b"good"),
    ]);
    fs::write(outside.join("secret"), b"secret").unwrap();
    let options = ExtractOptions {
        conflicts: ConflictPolicy::Overwrite,
        ..plain(&dest)
    };
    let report = extract(&mut archive, &options);
    assert_eq!(listing(&outside), ["secret"]);
    assert!(!dest.join("hard").exists());
    assert_eq!(fs::read(dest.join("fine")).unwrap(), b"good");
    // The folders replaced the links of the same name.
    assert!(dest.join("link/pwned.txt").is_file());
    assert!(fs::symlink_metadata(dest.join("d1/d2/chain")).is_err());
    assert_eq!(
        fs::read_link(dest.join("d1/d2/up")).unwrap(),
        Path::new("..")
    );
    assert!(report.failures.iter().any(|f| f.path == "hard"));
}

#[cfg(unix)]
#[test]
fn a_second_archive_cannot_exploit_links_of_the_first() {
    let dir = tempfile::tempdir().unwrap();
    let outside = dir.path().join("outside");
    let dest = dir.path().join("dest");
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(&dest).unwrap();
    std::os::unix::fs::symlink(&outside, dest.join("trap")).unwrap();
    std::os::unix::fs::symlink(outside.join("new"), dest.join("file")).unwrap();
    let mut archive = open(&[
        ("trap/pwned.txt", FILE, b"evil"),
        ("file", FILE, b"content"),
    ]);
    let options = ExtractOptions {
        conflicts: ConflictPolicy::Overwrite,
        ..plain(&dest)
    };
    let report = extract(&mut archive, &options);
    assert!(listing(&outside).is_empty());
    assert_eq!(report.failures.len(), 1);
    assert_eq!(report.failures[0].code, ErrorCode::UnsafePath);
    // The dangling link itself was replaced, not followed.
    assert!(fs::symlink_metadata(dest.join("file")).unwrap().is_file());
}

#[cfg(unix)]
#[test]
fn symlink_policies() {
    let entries = [
        ("abs", symlink("/etc/hosts"), &b""[..]),
        ("rel", symlink("target"), b""),
        ("target", FILE, b"x"),
    ];
    for (policy, expected) in [
        (SymlinkPolicy::Contained, vec!["rel", "target"]),
        (SymlinkPolicy::All, vec!["abs", "rel", "target"]),
        (SymlinkPolicy::Skip, vec!["target"]),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let options = ExtractOptions {
            symlinks: policy,
            ..plain(dir.path())
        };
        extract(&mut open(&entries), &options);
        assert_eq!(listing(dir.path()), expected, "{policy:?}");
    }
}

#[cfg(unix)]
#[test]
fn dangerous_permission_bits_are_dropped() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let mut data = TestBox::build(&[("tool", FILE, b"x")]);
    // The mode follows the magic and the kind byte.
    data[9..13].copy_from_slice(&0o6755u32.to_le_bytes());
    let mut archive = TestBox::engine()
        .open_input(
            Input::from_source(Arc::new(data), "x.tbox"),
            &OpenOptions::default(),
            &Ctx::default(),
        )
        .unwrap();
    extract(&mut archive, &plain(dir.path()));
    let mode = fs::metadata(dir.path().join("tool"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o7777, 0o755);
}

#[test]
fn conflict_policies() {
    let run = |policy: ConflictPolicy| {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), "old").unwrap();
        let mut archive = open(&[("a.txt", FILE, b"new")]);
        let options = ExtractOptions {
            conflicts: policy,
            ..plain(dir.path())
        };
        let report = extract(&mut archive, &options);
        let content = fs::read_to_string(dir.path().join("a.txt")).unwrap();
        (content, listing(dir.path()), report)
    };
    let (content, files, _) = run(ConflictPolicy::Overwrite);
    assert_eq!((content.as_str(), files.len()), ("new", 1));
    let (content, _, report) = run(ConflictPolicy::Skip);
    assert_eq!((content.as_str(), report.skipped), ("old", 1));
    let (content, files, _) = run(ConflictPolicy::Rename);
    assert_eq!(content, "old");
    assert_eq!(files, ["a (2).txt", "a.txt"]);
    let (content, _, report) = run(ConflictPolicy::Fail);
    assert_eq!(content, "old");
    assert_eq!(report.failures[0].code, ErrorCode::AlreadyExists);
    // The archived file is from 2020, the existing one from right now.
    let (content, _, _) = run(ConflictPolicy::OverwriteOlder);
    assert_eq!(content, "old");

    struct Answer(Mutex<Vec<String>>);
    impl ConflictResolver for Answer {
        fn resolve(&self, conflict: &Conflict<'_>) -> Resolution {
            self.0.lock().unwrap().push(conflict.entry.path.clone());
            assert_eq!(conflict.existing_size, Some(3));
            Resolution::Overwrite
        }
    }
    let answer = Arc::new(Answer(Mutex::default()));
    let (content, _, _) = run(ConflictPolicy::Ask(answer.clone()));
    assert_eq!(content, "new");
    assert_eq!(*answer.0.lock().unwrap(), ["a.txt"]);
}

#[test]
fn a_failed_overwrite_keeps_the_old_file() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "old").unwrap();
    let mut data = TestBox::build(&[("a.txt", FILE, b"new content")]);
    *data.last_mut().unwrap() ^= 1;
    let open = || {
        TestBox::engine()
            .open_input(
                Input::from_source(Arc::new(data.clone()), "x.tbox"),
                &OpenOptions::default(),
                &Ctx::default(),
            )
            .unwrap()
    };
    let options = ExtractOptions {
        conflicts: ConflictPolicy::Overwrite,
        ..plain(dir.path())
    };
    let report = extract(&mut open(), &options);
    assert_eq!(report.failures[0].code, ErrorCode::ChecksumMismatch);
    assert_eq!(fs::read(dir.path().join("a.txt")).unwrap(), b"old");
    assert_eq!(listing(dir.path()), ["a.txt"]);

    // Unless the user wants to rescue what is left.
    let options = ExtractOptions {
        keep_broken: true,
        ..options
    };
    let report = extract(&mut open(), &options);
    assert_eq!(report.failures.len(), 1);
    assert_ne!(fs::read(dir.path().join("a.txt")).unwrap(), b"old");
}

#[test]
fn duplicate_names_the_last_one_wins() {
    let dir = tempfile::tempdir().unwrap();
    let mut archive = open(&[("a.txt", FILE, b"first"), ("a.txt", FILE, b"second")]);
    let report = extract(&mut archive, &plain(dir.path()));
    assert!(report.is_complete());
    assert_eq!(fs::read(dir.path().join("a.txt")).unwrap(), b"second");
    assert_eq!(listing(dir.path()), ["a.txt"]);
}

#[test]
fn partial_extraction_with_base_strip_and_flatten() {
    let entries = [
        ("top", DIR, &b""[..]),
        ("top/docs", DIR, b""),
        ("top/docs/a.txt", FILE, b"a"),
        ("top/docs/sub/b.txt", FILE, b"b"),
        ("top/other.txt", FILE, b"o"),
    ];
    let mut archive = open(&entries);
    let docs = archive.select(&Patterns::new(["top/docs"]).unwrap());

    let dir = tempfile::tempdir().unwrap();
    let options = ExtractOptions {
        selection: docs.clone(),
        base: Some("top".into()),
        ..plain(dir.path())
    };
    extract(&mut archive, &options);
    assert_eq!(
        listing(dir.path()),
        ["docs", "docs/a.txt", "docs/sub", "docs/sub/b.txt"]
    );

    let dir = tempfile::tempdir().unwrap();
    let options = ExtractOptions {
        strip_components: 2,
        ..plain(dir.path())
    };
    extract(&mut archive, &options);
    assert_eq!(listing(dir.path()), ["a.txt", "sub", "sub/b.txt"]);

    let dir = tempfile::tempdir().unwrap();
    let options = ExtractOptions {
        flatten: true,
        ..plain(dir.path())
    };
    extract(&mut archive, &options);
    assert_eq!(listing(dir.path()), ["a.txt", "b.txt", "other.txt"]);
}

#[test]
fn times_are_restored_on_files_and_folders() {
    let dir = tempfile::tempdir().unwrap();
    let copy = EntryKind::Copy {
        target: "d/a.txt".into(),
    };
    let mut archive = open(&[
        ("d", DIR, b""),
        ("d/a.txt", FILE, b"a"),
        ("d/copy.txt", copy, b""),
    ]);
    extract(&mut archive, &plain(dir.path()));
    let expected: babydeer_core::time::Timestamp = "2020-01-02T03:04:05Z".parse().unwrap();
    for path in ["d", "d/a.txt", "d/copy.txt"] {
        let modified = fs::metadata(dir.path().join(path))
            .unwrap()
            .modified()
            .unwrap();
        let modified = babydeer_core::time::from_system_time(modified).unwrap();
        assert_eq!(modified, expected, "{path}");
    }
}

#[test]
fn output_limits_stop_the_operation() {
    let dir = tempfile::tempdir().unwrap();
    let big = vec![0; 100_000];
    let mut archive = open(&[("a", FILE, &big), ("b", FILE, &big)]);
    let ctx = Ctx::builder()
        .limits(Limits {
            max_total_bytes: Some(150_000),
            ..Limits::default()
        })
        .build();
    let e = archive.extract(&plain(dir.path()), &ctx).unwrap_err();
    assert_eq!(e.code(), ErrorCode::LimitExceeded);
}

#[test]
fn stems_name_the_extraction_folder() {
    let engine: Engine = TestBox::engine();
    assert_eq!(engine.stem("사진 모음.tbox"), "사진 모음");
    assert_eq!(engine.stem("a.tbox.001"), "a");
    assert_eq!(engine.stem("a.part01.tbox"), "a");
    assert_eq!(engine.stem("a.vol2.tbox"), "a");
    assert_eq!(engine.stem("v1.2.tbox"), "v1.2");
    assert_eq!(engine.stem("noext"), "noext");
    assert_eq!(engine.stem(".tbox"), ".tbox");
    // Archives that unpack themselves.
    assert_eq!(engine.stem("Setup 1.2.EXE"), "Setup 1.2");
    assert_eq!(engine.stem("a.part1.exe"), "a");
    assert_eq!(engine.stem(".exe"), ".exe");
}

#[test]
fn hostile_input_never_panics() {
    let sample = TestBox::build(&[
        ("dir", DIR, b""),
        ("dir/a", FILE, b"data"),
        ("l", symlink("dir/a"), b""),
    ]);
    mutate(&TestBox::engine(), &sample, "x.tbox", 2000);
}
