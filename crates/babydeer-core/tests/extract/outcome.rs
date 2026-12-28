//! What the report says must be what happened, however the extraction ends.

use std::{
    fs,
    path::Path,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use babydeer_core::{CancelToken, Ctx, Error, ErrorCode, Observer, extract::*, reader::Selection};

use crate::{
    files, names, overwriting, plain, recording, run,
    script::{Script, archive, dir, file, hardlink, symlink},
    text, threads,
};

/// Every selected entry must be accounted for exactly once.
pub fn total(report: &ExtractReport) -> u64 {
    report.files
        + report.directories
        + report.links
        + report.skipped
        + report.junk
        + report.failures.len() as u64
        + report.unreached.unwrap_or_default()
}

#[test]
fn a_broken_archive_still_yields_a_report() {
    let items = (0..10).map(|n| file(&format!("f{n}"), format!("content {n}")));
    let error = Error::truncated("unexpected end of the archive");
    for streaming in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut script = Script::new(items.clone()).breaks(6, error.clone());
        if streaming {
            script = script.streaming();
        }
        let options = ExtractOptions::new(dir.path());
        let report = script.open().extract(&options, &threads(1)).unwrap();
        assert_eq!(report.files, 6);
        assert_eq!(report.dest, dir.path().join("sample"));
        let stopped = report.stopped_by.as_ref().unwrap();
        assert_eq!(stopped.code(), ErrorCode::Truncated);
        assert!(!report.is_complete());
        assert_eq!(files(&report.dest).len(), 6);
        if !streaming {
            assert_eq!(total(&report), 10);
        }
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["stopped_by"]["code"], "truncated_archive");
        assert_eq!(
            json["stopped_by"]["message"],
            "unexpected end of the archive"
        );
    }
}

#[test]
fn nothing_written_means_an_error_and_no_leftovers() {
    let error = Error::corrupt("nothing can be read");
    for items in [
        vec![file("a", "a"), file("b", "b")],
        vec![dir("d"), file("d/a", "a"), file("b", "b")],
    ] {
        for streaming in [false, true] {
            let parent = tempfile::tempdir().unwrap();
            let dest = parent.path().join("new/dest");
            let mut script = Script::new(items.clone()).breaks(0, error.clone());
            if streaming {
                script = script.streaming();
            }
            let options = ExtractOptions::new(&dest);
            let e = script.open().extract(&options, &threads(1)).unwrap_err();
            assert_eq!(e.code(), ErrorCode::Corrupt);
            assert!(
                names(parent.path()).is_empty(),
                "{:?}",
                names(parent.path())
            );
        }
    }
}

#[test]
fn a_wrong_password_leaves_no_empty_folders() {
    let wrong = Error::new(ErrorCode::WrongPassword, "the password is wrong");
    let items = [
        dir("docs"),
        file("docs/a", "").fails(wrong.clone()),
        file("other/b", "").fails(wrong.clone()),
    ];
    let dir = tempfile::tempdir().unwrap();
    for _ in 0..3 {
        let report = run(items.clone(), &ExtractOptions::new(dir.path()));
        assert_eq!(report.failures.len(), 2);
        assert_eq!((report.files, report.directories), (0, 0));
        assert!(report.roots.is_empty());
        assert_eq!(total(&report), 3);
        assert!(names(dir.path()).is_empty(), "{:?}", names(dir.path()));
    }

    // Folders of the archive stay if there is anything worth keeping, others
    // only if there is something in them.
    let more = items.into_iter().chain([file("good", "good")]);
    let report = run(more, &plain(dir.path()));
    assert_eq!(names(dir.path()), ["docs", "good"]);
    assert_eq!((report.files, report.directories), (1, 1));
    assert_eq!(report.roots.len(), 2);
}

#[test]
fn folders_that_were_there_are_not_removed() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("sample/docs")).unwrap();
    let failing = [
        file("docs/a", "").fails(Error::corrupt("broken")),
        file("b", "").fails(Error::corrupt("broken")),
    ];
    let options = ExtractOptions {
        conflicts: ConflictPolicy::Overwrite,
        ..ExtractOptions::new(dir.path())
    };
    run(failing, &options);
    assert_eq!(names(dir.path()), ["sample", "sample/docs"]);
}

#[test]
fn all_entries_are_accounted_for() {
    let place = tempfile::tempdir().unwrap();
    fs::write(place.path().join("taken"), "mine").unwrap();
    let items = [
        dir("d"),
        file("d/a", "aaa"),
        file("d/b", "bbb").fails(Error::checksum("wrong")),
        file("taken", "new"),
        file("../evil", "evil"),
        file("__MACOSX/._a", "junk"),
        hardlink("hard", "d/a"),
        hardlink("lost", "d/b"),
        symlink("outside", "../x"),
        symlink("inside", "d/a"),
        file("twice", "1"),
        file("twice", "2"),
    ];
    let count = items.len() as u64;
    let options = ExtractOptions {
        conflicts: ConflictPolicy::Skip,
        skip_junk: true,
        ..plain(place.path())
    };
    for count_of_threads in [1, 4] {
        let report = archive(items.clone())
            .extract(&options, &threads(count_of_threads))
            .unwrap();
        assert_eq!(total(&report), count, "{report:?}");
        for name in ["d", "hard", "inside", "twice"] {
            let path = place.path().join(name);
            if path.is_dir() {
                fs::remove_dir_all(path).unwrap();
            } else if fs::symlink_metadata(&path).is_ok() {
                fs::remove_file(path).unwrap();
            }
        }
    }
}

#[test]
fn every_entry_is_reported_once() {
    let items = [
        file("a", "a"),
        file("broken", "x").fails(Error::checksum("wrong")),
        hardlink("hard", "a"),
        hardlink("lost", "broken"),
        hardlink("nowhere", "missing"),
        symlink("soft", "a"),
        dir("d"),
    ];
    let expected: Vec<_> = {
        let mut all = vec![
            ("a", true),
            ("broken", false),
            ("hard", true),
            ("lost", false),
            ("nowhere", false),
            ("soft", true),
            ("d", true),
        ];
        all.sort_unstable();
        all.into_iter().map(|(n, ok)| (n.to_owned(), ok)).collect()
    };
    for streaming in [false, true] {
        let place = tempfile::tempdir().unwrap();
        let (recorder, ctx) = recording(1);
        let mut script = Script::new(items.clone());
        if streaming {
            script = script.streaming();
        }
        let report = script.open().extract(&plain(place.path()), &ctx).unwrap();
        assert_eq!(recorder.finished(), expected);
        assert_eq!(report.failures.len(), 3);
        let progress = ctx.snapshot();
        assert_eq!(progress.done_entries, 7);
        assert!(progress.fraction().is_none_or(|f| f <= 1.0));
    }
}

/// Cancels an operation when a certain entry is finished.
struct CancelAfter(&'static str, CancelToken);

impl Observer for CancelAfter {
    fn entry_finished(&self, path: &str, _: Result<(), &Error>) {
        if path == self.0 {
            self.1.cancel();
        }
    }
}

fn cancelling_after(entry: &'static str, threads: usize) -> Ctx {
    let token = CancelToken::new();
    Ctx::builder()
        .cancel(token.clone())
        .observer(Arc::new(CancelAfter(entry, token)))
        .threads(threads)
        .build()
}

#[test]
fn after_cancelling_nothing_more_happens() {
    let links = (0..50).map(|n| symlink(&format!("link{n}"), "a"));
    let items = [file("a", "a"), file("b", "b"), hardlink("c", "b")];
    let dir = tempfile::tempdir().unwrap();
    let report = archive(items.into_iter().chain(links))
        .extract(&plain(dir.path()), &cancelling_after("b", 1))
        .unwrap();
    assert!(report.stopped_by.as_ref().unwrap().is_cancelled());
    assert_eq!(report.links, 0);
    assert_eq!(names(dir.path()), ["a", "b"]);
    assert_eq!(total(&report), 53);
}

#[test]
fn cancelling_in_the_middle_of_a_file_leaves_no_trace_of_it() {
    let token = CancelToken::new();
    let cancel = token.clone();
    let place = tempfile::tempdir().unwrap();
    fs::write(place.path().join("big"), "old").unwrap();
    let big = file("big", vec![7; 1 << 20]).while_reading(move |position| {
        if position > 500_000 {
            cancel.cancel();
        }
    });
    let ctx = Ctx::builder().cancel(token).threads(1).build();
    let report = archive([file("small", "small"), big])
        .extract(&overwriting(place.path()), &ctx)
        .unwrap();
    assert!(report.stopped_by.unwrap().is_cancelled());
    assert_eq!((report.files, report.unreached), (1, Some(1)));
    assert_eq!(
        files(place.path()),
        [
            ("big".into(), "old".into()),
            ("small".into(), "small".into())
        ]
    );
}

/// Counts the questions; waits a moment in each, so that a second one asked at
/// the same time is noticed.
struct CancelButton {
    asked: Mutex<usize>,
    another: Condvar,
}

impl ConflictResolver for CancelButton {
    fn resolve(&self, _: &Conflict<'_>) -> Resolution {
        let mut asked = self.asked.lock().unwrap();
        *asked += 1;
        self.another.notify_all();
        let long = Duration::from_millis(300);
        let first = |asked: &mut usize| *asked < 2;
        let _unused = self.another.wait_timeout_while(asked, long, first).unwrap();
        Resolution::Cancel
    }
}

fn cancel_button() -> (Arc<CancelButton>, ConflictPolicy) {
    let button = Arc::new(CancelButton {
        asked: Mutex::new(0),
        another: Condvar::new(),
    });
    (button.clone(), ConflictPolicy::Ask(button))
}

fn occupy(folder: &Path, names: &[String]) {
    for name in names {
        fs::write(folder.join(name), "mine").unwrap();
    }
}

#[test]
fn cancel_in_a_question_ends_everything() {
    // At files, by eight threads.
    let taken: Vec<_> = (0..8).map(|n| format!("f{n}")).collect();
    let place = tempfile::tempdir().unwrap();
    occupy(place.path(), &taken);
    let (button, conflicts) = cancel_button();
    let options = ExtractOptions {
        conflicts,
        ..plain(place.path())
    };
    let items = taken.iter().map(|name| file(name, vec![1; 1 << 20]));
    let result = archive(items).extract(&options, &threads(8));
    assert_eq!(*button.asked.lock().unwrap(), 1);
    let stopped = result.map_or_else(|e| e, |r| r.stopped_by.unwrap());
    assert!(stopped.is_cancelled());
    assert!(files(place.path()).iter().all(|(_, c)| c == "mine"));

    // At links.
    let place = tempfile::tempdir().unwrap();
    occupy(place.path(), &["l0", "l1", "l2"].map(String::from));
    let (button, conflicts) = cancel_button();
    let options = ExtractOptions {
        conflicts,
        ..plain(place.path())
    };
    let links = (0..5).map(|n| symlink(&format!("l{n}"), "a"));
    let report = archive([file("a", "a")].into_iter().chain(links))
        .extract(&options, &threads(1))
        .unwrap();
    assert_eq!(*button.asked.lock().unwrap(), 1);
    assert!(report.stopped_by.unwrap().is_cancelled());
    assert!(report.failures.is_empty());
    assert_eq!(names(place.path()), ["a", "l0", "l1", "l2"]);
}

#[test]
fn a_full_disk_stops_all_threads_at_once() {
    // One entry fails with a full disk while another one goes on forever.
    let running = Arc::new((Mutex::new(false), Condvar::new()));
    let pieces = Arc::new(AtomicUsize::new(0));
    let failed = Arc::new(AtomicBool::new(false));
    let endless = {
        let (running, pieces) = (Arc::clone(&running), Arc::clone(&pieces));
        let failed = Arc::clone(&failed);
        file("endless", vec![0; 512 << 20]).while_reading(move |_| {
            *running.0.lock().unwrap() = true;
            running.1.notify_all();
            if failed.load(Ordering::SeqCst) {
                pieces.fetch_add(1, Ordering::SeqCst);
            }
        })
    };
    let full = file("full", vec![0; 1 << 20])
        .fails(Error::new(ErrorCode::DiskFull, "no space left on device"))
        .while_reading(move |position| {
            let wait = Duration::from_secs(60);
            let started = running.0.lock().unwrap();
            let (started, _) = running
                .1
                .wait_timeout_while(started, wait, |started| !*started)
                .unwrap();
            assert!(*started, "the other thread never began");
            if position == 1 << 20 {
                failed.store(true, Ordering::SeqCst);
            }
        });
    let place = tempfile::tempdir().unwrap();
    let result = archive([endless, full]).extract(&plain(place.path()), &threads(2));
    let stopped = result.map_or_else(|e| e, |r| r.stopped_by.unwrap());
    assert_eq!(stopped.code(), ErrorCode::DiskFull);
    // 8192 pieces would be the whole file.
    let extra = pieces.load(Ordering::SeqCst);
    assert!(extra < 2000, "went on for {extra} pieces");
    assert!(names(place.path()).is_empty());
}

#[test]
fn a_panicking_decoder_spoils_only_its_entry() {
    for count_of_threads in [1, 4] {
        let items = (0..12).map(|n| {
            let item = file(&format!("f{n:02}"), vec![n; 600_000]);
            if n == 3 { item.panics() } else { item }
        });
        let place = tempfile::tempdir().unwrap();
        let report = archive(items)
            .extract(&plain(place.path()), &threads(count_of_threads))
            .unwrap();
        assert_eq!(report.files, 11);
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.failures[0].path, "f03");
        assert_eq!(report.failures[0].code, ErrorCode::Internal);
        assert_eq!(names(place.path()).len(), 11);
    }
}

#[test]
fn a_panicking_decoder_does_not_end_the_program() {
    for threads in [1, 4].map(threads) {
        let items = [file("a", vec![1; 5 << 20]), file("b", "b").panics()];
        let mut archive = Script::new(items).forks(3).open();
        let report = archive.test(&Selection::All, &threads).unwrap();
        assert_eq!(report.stopped_by.unwrap().code(), ErrorCode::Internal);
        assert_eq!(report.files, 1);
    }
}

#[test]
fn an_oversized_file_does_not_stop_the_others() {
    let too_large = Error::from(std::io::Error::from(std::io::ErrorKind::FileTooLarge));
    let items = [
        file("first", "1"),
        file("film", "x").fails(too_large),
        file("letter", "3"),
    ];
    let place = tempfile::tempdir().unwrap();
    let report = run(items, &plain(place.path()));
    assert_eq!(report.failures[0].code, ErrorCode::FileTooLarge);
    assert_eq!(names(place.path()), ["first", "letter"]);
}

#[test]
fn a_dismissed_password_prompt_is_asked_again_next_time() {
    use babydeer_core::{
        format::{Input, OpenOptions},
        ops::CreateRequest,
        password::{Password, PasswordProvider, PasswordRequest, Passwords},
        testing::TestBox,
        writer::CreateOptions,
    };
    /// Dismisses the first prompt and answers all others.
    struct Forgetful(AtomicU64);
    impl PasswordProvider for Forgetful {
        fn password(&self, _: &PasswordRequest<'_>) -> Option<Password> {
            let first = self.0.fetch_add(1, Ordering::SeqCst) == 0;
            (!first).then(|| Password::new("right"))
        }
    }
    let place = tempfile::tempdir().unwrap();
    fs::write(place.path().join("a.txt"), "text").unwrap();
    let engine = TestBox::engine();
    let request = CreateRequest {
        output: place.path().join("a.tbox"),
        inputs: vec![place.path().join("a.txt")],
        options: CreateOptions {
            password: Some(Password::new("right")),
            ..CreateOptions::default()
        },
        ..CreateRequest::default()
    };
    engine.create_from_files(&request, &Ctx::default()).unwrap();
    let provider = Arc::new(Forgetful(AtomicU64::new(0)));
    let open = OpenOptions {
        passwords: Arc::new(Passwords::none().with_provider(provider.clone())),
        ..OpenOptions::default()
    };
    let input = Input::from_path(&request.output).unwrap();
    let mut archive = engine.open_input(input, &open, &Ctx::default()).unwrap();
    // A look at one file, and the user closes the prompt.
    let e = archive.read_to_vec(0, 100, &Ctx::default()).unwrap_err();
    assert_eq!(e.code(), ErrorCode::PasswordRequired);

    let out = place.path().join("out");
    let report = archive.extract(&plain(&out), &Ctx::default()).unwrap();
    assert_eq!(provider.0.load(Ordering::SeqCst), 2);
    assert!(report.is_complete(), "{report:?}");
    assert_eq!(text(out.join("a.txt")), "text");
}

#[test]
fn leaving_out_the_target_of_a_link_is_no_failure() {
    let place = tempfile::tempdir().unwrap();
    let options = ExtractOptions {
        selection: Selection::from_iter([1]),
        ..plain(place.path())
    };
    let report = run([file("data", "data"), hardlink("link", "data")], &options);
    assert!(report.is_complete());
    assert_eq!(files(place.path()), [("link".into(), "data".into())]);
}
