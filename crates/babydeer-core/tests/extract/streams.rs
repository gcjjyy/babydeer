//! Archives without a table of contents are extracted before it is known what
//! is in them. Nobody should be able to tell.

use std::{fs, sync::atomic::Ordering};

use babydeer_core::{Error, ErrorCode, extract::*};

use crate::{
    files, names, overwriting, plain, recording,
    script::{Script, dir, file, hardlink},
    text, threads,
};

#[test]
fn one_pass_is_enough_if_nothing_is_in_the_way() {
    let place = tempfile::tempdir().unwrap();
    let script = Script::new([file("a", "a"), file("b", "b")]).streaming();
    for (round, conflicts) in [
        ConflictPolicy::Overwrite,
        ConflictPolicy::Rename,
        ConflictPolicy::Rename,
    ]
    .into_iter()
    .enumerate()
    {
        let before = script.log.passes.load(Ordering::Relaxed);
        let options = ExtractOptions {
            conflicts,
            ..ExtractOptions::new(place.path())
        };
        let report = script.open().extract(&options, &threads(1)).unwrap();
        assert_eq!(report.files, 2);
        assert_eq!(report.roots.len(), 2);
        assert!(report.roots.iter().all(|r| r.is_file()));
        assert_eq!(script.log.passes.load(Ordering::Relaxed), before + 1);
        let expected = ["sample", "sample (2)", "sample (3)"][round];
        assert_eq!(report.dest, place.path().join(expected));
    }
}

#[test]
fn conflicts_are_settled_by_the_usual_rules() {
    let place = tempfile::tempdir().unwrap();
    fs::create_dir(place.path().join("sample")).unwrap();
    fs::write(place.path().join("sample/a"), "mine").unwrap();
    let items = [
        file("a", "new").mode(0o644),
        file("b\u{1}", "b"),
        file("dup", "1"),
        file("dup", "2"),
    ];
    let script = Script::new(items).streaming();
    let (recorder, ctx) = recording(1);
    let options = ExtractOptions {
        conflicts: ConflictPolicy::Skip,
        ..ExtractOptions::new(place.path())
    };
    let report = script.open().extract(&options, &ctx).unwrap();
    assert_eq!(script.log.passes.load(Ordering::Relaxed), 2);
    assert_eq!(report.dest, place.path().join("sample"));
    assert_eq!((report.files, report.skipped), (2, 2));
    assert_eq!(text(place.path().join("sample/a")), "mine");
    assert_eq!(names(&report.dest), ["a", "b_", "dup"]);
    assert_eq!(names(place.path()).len(), 4, "something was left behind");
    // Although everything was extracted twice.
    let codes = recorder.warning_codes();
    assert_eq!(codes, ["duplicate_entry", "renamed_unsafe_name"]);
    assert_eq!(recorder.finished().len(), 4);
    assert_eq!(ctx.warnings().len(), 2);
}

#[test]
fn hard_links_in_a_stream_find_their_data() {
    let items = [
        file("d/a", "version 1"),
        hardlink("d/b", "d/a"),
        file("d/a", "version 2"),
        hardlink("d/c", "d/a"),
        // cpio stores the data with the last link.
        hardlink("d/early", "d/late"),
        file("d/late", "late"),
        hardlink("d/lost", "d/missing"),
    ];
    for folder in [FolderMode::Smart, FolderMode::Always, FolderMode::Never] {
        let place = tempfile::tempdir().unwrap();
        let options = ExtractOptions {
            folder,
            ..ExtractOptions::new(place.path())
        };
        let script = Script::new(items.clone()).streaming();
        let report = script.open().extract(&options, &threads(1)).unwrap();
        let expected = [
            ("d/a", "version 2"),
            ("d/b", "version 1"),
            ("d/c", "version 2"),
            ("d/early", "late"),
            ("d/late", "late"),
        ];
        assert_eq!(
            files(&report.dest),
            expected.map(|(n, c)| (n.to_owned(), c.to_owned())),
            "{folder:?}"
        );
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.failures[0].code, ErrorCode::NotFound);
    }
}

/// Before that, they are in a temporary folder, which nobody knows.
#[cfg(unix)]
#[test]
fn errors_in_a_stream_name_the_place_that_was_asked_for() {
    use std::{
        os::unix::fs::PermissionsExt,
        sync::{Arc, Mutex},
    };

    use babydeer_core::{Ctx, Observer};

    #[derive(Default)]
    struct Errors(Mutex<Vec<Error>>);
    impl Observer for Errors {
        fn entry_finished(&self, _: &str, result: Result<(), &Error>) {
            self.0.lock().unwrap().extend(result.err().cloned());
        }
    }

    let place = tempfile::tempdir().unwrap();
    let folder = place.path().to_owned();
    let set_mode = move |mode| {
        for item in fs::read_dir(&folder).unwrap().map(Result::unwrap) {
            let _ = fs::set_permissions(item.path().join("d"), fs::Permissions::from_mode(mode));
        }
    };
    let unset_mode = set_mode.clone();
    let items = [
        dir("d"),
        file("lock", "a").while_reading(move |_| set_mode(0o500)),
        file("d/b", "b"),
        file("unlock", "c").while_reading(move |_| unset_mode(0o755)),
    ];
    let options = ExtractOptions::new(place.path());
    let archive = Script::new(items).streaming();
    let errors = Arc::new(Errors::default());
    let ctx = Ctx::builder().threads(1).observer(errors.clone()).build();
    archive.open().extract(&options, &ctx).unwrap();
    let errors = errors.0.lock().unwrap();
    let paths: Vec<_> = errors.iter().map(Error::path).collect();
    assert_eq!(paths, [Some(&*place.path().join("d/b"))]);
}

#[test]
fn a_damaged_stream_ends_up_where_a_good_one_would() {
    let items = [dir("top"), file("top/a", "a"), file("top/b", "b")];
    let script = Script::new(items)
        .streaming()
        .breaks(2, Error::truncated("unexpected end of the archive"));
    let place = tempfile::tempdir().unwrap();
    let report = script
        .open()
        .extract(&ExtractOptions::new(place.path()), &threads(1))
        .unwrap();
    assert_eq!(report.roots, [place.path().join("top")]);
    assert_eq!(names(place.path()), ["top", "top/a"]);
    assert_eq!(report.stopped_by.unwrap().code(), ErrorCode::Truncated);

    // The user's own files are in the way now.
    fs::write(place.path().join("top/a"), "mine").unwrap();
    let options = ExtractOptions {
        conflicts: ConflictPolicy::Skip,
        ..ExtractOptions::new(place.path())
    };
    let report = script.open().extract(&options, &threads(1)).unwrap();
    assert_eq!(report.skipped, 1);
    assert_eq!(report.stopped_by.unwrap().code(), ErrorCode::Truncated);
    assert_eq!(files(place.path()), [("top/a".into(), "mine".into())]);
}

#[cfg(unix)]
#[test]
fn links_of_a_stream_are_judged_at_their_final_place() {
    use crate::{links::Home, script::symlink};
    let home = Home::new();
    let trap = home.dest().join("trap");
    std::os::unix::fs::symlink(home.path(), &trap).unwrap();
    let script = Script::new([
        dir("top"),
        file("top/a", "a"),
        symlink("top/good", "a"),
        // Leads to nowhere in the folder used in the meantime.
        symlink("top/evil", "../trap/secret.txt"),
    ])
    .streaming();
    let report = script
        .open()
        .extract(&ExtractOptions::new(home.dest()), &threads(1))
        .unwrap();
    assert_eq!((report.links, report.skipped), (1, 1));
    assert_eq!(text(home.dest().join("top/good")), "a");
    fs::remove_file(trap).unwrap();
    home.check();
}

#[test]
fn a_stream_follows_the_options() {
    let items = [
        file("x/keep/a", "a"),
        file("x/__MACOSX/._a", "junk"),
        file("x/keep/.DS_Store", "junk"),
    ];
    let script = Script::new(items).streaming();
    let place = tempfile::tempdir().unwrap();
    let options = ExtractOptions {
        strip_components: 1,
        skip_junk: true,
        ..overwriting(place.path())
    };
    let report = script.open().extract(&options, &threads(1)).unwrap();
    assert_eq!(names(place.path()), ["keep", "keep/a"]);
    assert_eq!((report.files, report.skipped, report.junk), (1, 0, 2));

    let place = tempfile::tempdir().unwrap();
    let options = ExtractOptions {
        flatten: true,
        ..plain(place.path())
    };
    script.open().extract(&options, &threads(1)).unwrap();
    assert_eq!(names(place.path()), [".DS_Store", "._a", "a"]);
}

#[test]
fn recorded_paths_follow_the_moves_out_of_staging() {
    let place = tempfile::tempdir().unwrap();
    let dest = place.path();
    fs::create_dir(dest.join("sample")).unwrap();
    fs::write(dest.join("a"), "mine").unwrap();
    let options = ExtractOptions {
        written_limit: 10,
        ..ExtractOptions::new(dest)
    };
    for (name, expected) in [("sample/book/b", "sample (2)/book/b"), ("a", "a (2)")] {
        let script = Script::new([file(name, "new")]).streaming();
        let report = script.open().extract(&options, &threads(1)).unwrap();
        assert_eq!(report.written, [dest.join(expected)]);
        assert_eq!(text(&report.written[0]), "new");
    }
}
