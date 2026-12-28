//! Testing archives, and finding out what is still good in them and which
//! password they have.

use std::{
    collections::HashSet,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    thread,
};

use babydeer_core::{
    CancelToken, Ctx, EntryKind, Error, ErrorCode, Limits, Password, Result,
    engine::Archive,
    extract::ExtractOptions,
    format::{Input, OpenOptions},
    ops::{CreateRequest, EditRequest, RepackRequest},
    password::{PasswordRequest, Passwords},
    reader::{FailingReader, Selection},
    source::Source,
    testing::TestBox,
};

use crate::{
    FILE, PATIENCE, encrypt_with, engine, fake::Fake, files, hardlink, in_memory, open, store,
    with_password,
};

const MIB: u64 = 1 << 20;

fn threads(threads: usize) -> Ctx {
    Ctx::builder().threads(threads).build()
}

fn limited(max_total_bytes: u64) -> Ctx {
    let limits = Limits {
        max_total_bytes: Some(max_total_bytes),
        ..Limits::default()
    };
    Ctx::builder().limits(limits).threads(1).build()
}

fn nothing() -> Box<dyn Read> {
    Box::new(io::empty())
}

/// Data that fails with the errors of a certain library or operating system.
struct Failing<F>(F);

impl<F: Fn() -> io::Error> Read for Failing<F> {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(self.0())
    }
}

/// A place where several threads wait for each other.
struct Meeting {
    expected: usize,
    arrived: Mutex<usize>,
    changed: Condvar,
}

impl Meeting {
    fn of(expected: usize) -> Arc<Self> {
        Arc::new(Meeting {
            expected,
            arrived: Mutex::new(0),
            changed: Condvar::new(),
        })
    }

    /// Fails if the others do not come.
    fn join(&self) -> Result<()> {
        let mut arrived = self.arrived.lock().unwrap();
        *arrived += 1;
        self.changed.notify_all();
        let is_alone = |arrived: &mut usize| *arrived < self.expected;
        let result = self.changed.wait_timeout_while(arrived, PATIENCE, is_alone);
        let waited = result.unwrap().1;
        if waited.timed_out() {
            return Err(Error::internal("nobody else came"));
        }
        Ok(())
    }
}

#[test]
fn large_files_are_tested_at_the_same_time() {
    // None of them can be read before the others are being read as well.
    let meeting = Meeting::of(3);
    let mut fake = Fake::with_sizes(&[2 * MIB; 3]);
    fake.content = Arc::new(move |_| match meeting.join() {
        Ok(()) => nothing(),
        Err(e) => Box::new(FailingReader::new(e)),
    });
    let ctx = threads(3);
    let report = fake.open().test(&Selection::All, &ctx).unwrap();
    assert!(report.is_ok(), "{report:?}");
    assert_eq!(report.files, 3);
    assert_eq!(ctx.snapshot().done_entries, 3);
}

#[test]
fn more_threads_are_only_used_if_it_helps() {
    let uses_only_one = |mut fake: Fake| {
        let threads_seen = Arc::new(Mutex::new(HashSet::new()));
        let seen = Arc::clone(&threads_seen);
        fake.content = Arc::new(move |_| {
            seen.lock().unwrap().insert(thread::current().id());
            nothing()
        });
        let report = fake.open().test(&Selection::All, &threads(8)).unwrap();
        assert_eq!(report.files, fake.entries.len() as u64);
        let seen = threads_seen.lock().unwrap();
        *seen == HashSet::from([thread::current().id()])
    };
    // Whatever their number, small files are read faster than threads start.
    assert!(uses_only_one(Fake::with_sizes(&[10; 200])));
    // Files that were compressed together can only be read one after the other.
    let mut solid = Fake::with_sizes(&[10 * MIB; 10]);
    solid.block_len = 10;
    assert!(uses_only_one(solid));
}

/// Some formats can use several of them for a single file.
#[test]
fn a_large_file_gets_more_threads() {
    let fake = Fake::with_sizes(&[100 * MIB, 9 * MIB, 9 * MIB, 9 * MIB, 9 * MIB]);
    let report = fake.open().test(&Selection::All, &threads(8)).unwrap();
    assert_eq!(report.files, 5);
    let threads = fake.log.threads.lock().unwrap().clone();
    assert_eq!(threads.into_values().collect::<Vec<_>>(), [5, 1, 1, 1, 1]);
}

#[test]
fn a_problem_of_one_file_does_not_affect_the_others() {
    /// What the system says when it cannot read a sector.
    const UNREADABLE: i32 = if cfg!(windows) { 23 } else { 5 };
    let mut fake = Fake::with_sizes(&[2 * MIB; 4]);
    fake.content = Arc::new(|index| match index {
        1 => Box::new(Failing(|| io::ErrorKind::InvalidInput.into())),
        2 => Box::new(Failing(|| io::Error::from_raw_os_error(UNREADABLE))),
        _ => nothing(),
    });
    for number in [1, 4] {
        let ctx = threads(number);
        let salvage = fake.open().salvage(&ctx).unwrap();
        assert_eq!(salvage.intact, [0, 3].into());
        assert!(salvage.report.stopped_by.is_none());
        let failures = salvage.report.failures.iter();
        let failures: Vec<_> = failures.map(|f| (f.index, f.code)).collect();
        // The first one is what decoders call damaged data, the second one a
        // problem of the disk.
        assert_eq!(failures, [(1, ErrorCode::Corrupt), (2, ErrorCode::Io)]);
        assert_eq!(ctx.snapshot().done_entries, 4);
    }
}

#[test]
fn the_report_tells_how_far_a_test_came() {
    let entries = [("a", FILE, &[0; 1000][..]), ("b", FILE, &[0; 1000])];
    let mut archive = in_memory(&entries);
    let report = archive.test(&Selection::All, &limited(1999)).unwrap();
    assert!(!report.is_ok());
    assert!(report.failures.is_empty());
    assert_eq!(report.files, 1);
    assert_eq!(report.stopped_by.unwrap().code(), ErrorCode::LimitExceeded);
    // Reaching the limit is no problem.
    let report = archive.test(&Selection::All, &limited(2000)).unwrap();
    assert!(report.is_ok());
    assert_eq!((report.files, report.bytes), (2, 2000));

    let token = CancelToken::new();
    let ctx = Ctx::builder().cancel(token.clone()).build();
    let mut fake = Fake::with_sizes(&[10; 3]);
    fake.content = Arc::new(move |index| {
        if index == 1 {
            token.cancel();
        }
        nothing()
    });
    let report = fake.open().test(&Selection::All, &ctx).unwrap();
    assert_eq!(report.files, 1);
    assert!(report.stopped_by.unwrap().is_cancelled());
}

#[test]
fn a_fatal_problem_stops_all_threads() {
    // One thread hits a limit while the other one is busy with data that would
    // never end.
    let meeting = Meeting::of(2);
    let mut fake = Fake::with_sizes(&[4 * MIB; 2]);
    fake.content = Arc::new(move |index| {
        meeting.join().unwrap();
        match index {
            0 => Box::new(Failing(|| io::ErrorKind::Interrupted.into())),
            _ => Box::new(
                io::repeat(0)
                    .take(MIB)
                    .chain(FailingReader::new(Error::limit("too much"))),
            ),
        }
    });
    let report = fake.open().test(&Selection::All, &threads(2)).unwrap();
    assert_eq!(report.files, 0);
    assert_eq!(report.stopped_by.unwrap().code(), ErrorCode::LimitExceeded);
}

#[test]
fn entries_waiting_for_memory_are_tested_in_spite_of_an_error() {
    let asked = AtomicUsize::new(0);
    let mut fake = Fake::with_sizes(&[4 * MIB; 2]);
    fake.fails_after = Some(0);
    fake.content = Arc::new(move |index| {
        if index == 1 && asked.fetch_add(1, Ordering::Relaxed) == 0 {
            return Box::new(FailingReader::new(Error::limit("not enough memory")));
        }
        nothing()
    });
    let report = fake.open().test(&Selection::All, &threads(2)).unwrap();
    assert_eq!(report.files, 2);
    assert_eq!(report.stopped_by.unwrap().code(), ErrorCode::Corrupt);
}

/// Counts what is read from an archive.
struct Counting {
    data: Vec<u8>,
    read: Arc<AtomicU64>,
}

impl Source for Counting {
    fn size(&self) -> u64 {
        self.data.size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.data.read_at(offset, buf)?;
        self.read.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

/// An archive that is not listed before its data is read.
fn stream(data: Vec<u8>, read: &Arc<AtomicU64>) -> Archive {
    let source = Counting {
        data,
        read: Arc::clone(read),
    };
    let input = Input::from_source(Arc::new(source), "x.tbox");
    let options = OpenOptions {
        defer_listing: true,
        ..OpenOptions::default()
    };
    let mut archive = engine()
        .open_input(input, &options, &Ctx::default())
        .unwrap();
    assert!(!archive.reader().is_listed());
    // Recognising the format does not count.
    read.store(0, Ordering::Relaxed);
    archive
}

#[test]
fn streams_are_tested_in_one_pass() {
    let content = vec![1; 100_000];
    let data = TestBox::build(&[("a", FILE, &content), ("b", FILE, &content)]);
    let size = data.len() as u64;
    let read = Arc::new(AtomicU64::new(0));
    let ctx = threads(4);
    let mut archive = stream(data.clone(), &read);
    let report = archive.test(&Selection::All, &ctx).unwrap();
    assert!(report.is_ok());
    assert_eq!((report.files, report.bytes), (2, 200_000));
    assert_eq!(read.load(Ordering::Relaxed), size - 8, "bytes read");
    assert_eq!(ctx.snapshot().done_input, size);
    assert_eq!(archive.entries().len(), 2);

    // A choice can only be made from a list.
    let mut archive = stream(data.clone(), &read);
    let second = Selection::from_iter([1]);
    let report = archive.test(&second, &Ctx::default()).unwrap();
    assert_eq!(report.files, 1);

    // What came before the end of an incomplete download is known to be good.
    let mut archive = stream(data[..data.len() - 1].to_vec(), &read);
    let report = archive.test(&Selection::All, &Ctx::default()).unwrap();
    assert_eq!(report.files, 1);
    assert_eq!(report.stopped_by.unwrap().code(), ErrorCode::Truncated);
}

#[test]
fn links_are_worth_as_much_as_the_file_behind_them() {
    let mut data = TestBox::build(&[
        ("good", FILE, b"good"),
        ("to good", hardlink("good"), b""),
        ("bad", FILE, b"spoilt"),
        ("to bad", hardlink("bad"), b""),
        ("chain", hardlink("to bad"), b""),
        ("nowhere", hardlink("missing"), b""),
        ("circle", hardlink("circle"), b""),
    ]);
    let at = data.windows(6).position(|w| w == b"spoilt").unwrap();
    data[at] = b'?';
    let input = Input::from_source(Arc::new(data), "x.tbox");
    let archive = engine().open_input(input, &OpenOptions::default(), &Ctx::default());
    let salvage = archive.unwrap().salvage(&Ctx::default()).unwrap();
    assert_eq!(salvage.intact, [0, 1].into());
    let failures = salvage.report.failures.iter();
    let failures: Vec<_> = failures.map(|f| (&*f.path, f.code)).collect();
    assert_eq!(
        failures,
        [
            ("bad", ErrorCode::ChecksumMismatch),
            ("to bad", ErrorCode::Corrupt),
            ("chain", ErrorCode::Corrupt),
            ("nowhere", ErrorCode::Corrupt),
            ("circle", ErrorCode::Corrupt),
        ]
    );
}

#[test]
fn a_broken_download_is_still_good_up_to_its_end() {
    let mut data = TestBox::build(&[
        ("a", FILE, b"first"),
        ("b", FILE, b"second"),
        ("c", FILE, b"third"),
        ("d", FILE, b"fourth"),
    ]);
    let second = data.windows(6).position(|w| w == b"second").unwrap();
    data[second] ^= 1;
    data.truncate(data.len() - 2);
    let open = |lenient| {
        let options = OpenOptions {
            lenient,
            ..OpenOptions::default()
        };
        let input = Input::from_source(Arc::new(data.clone()), "x.tbox");
        engine().open_input(input, &options, &Ctx::default())
    };
    assert_eq!(open(false).unwrap_err().code(), ErrorCode::Truncated);
    let mut archive = open(true).unwrap();
    assert!(archive.info().damaged);
    let salvage = archive.salvage(&Ctx::default()).unwrap();
    assert_eq!(salvage.intact, [0, 2].into());
    assert_eq!(salvage.report.failures[0].path, "b");
}

#[test]
fn salvaging_ends_when_nothing_can_be_trusted_any_more() {
    let entries = [("a", FILE, &[0; 1000][..]), ("b", FILE, &[0; 1000])];
    let result = in_memory(&entries).salvage(&limited(1500));
    assert_eq!(result.unwrap_err().code(), ErrorCode::LimitExceeded);
}

/// The last file is the smallest, so passwords are tried out with it.
fn encrypted(dir: &Path, password: &str) -> PathBuf {
    let request = CreateRequest {
        output: dir.join("a.tbox"),
        inputs: files(dir, &[("in/a.txt", "content a"), ("in/b.txt", "small b")]),
        options: encrypt_with(password),
        overwrite: true,
        ..CreateRequest::default()
    };
    let ctx = Ctx::default();
    engine().create_from_files(&request, &ctx).unwrap();
    request.output
}

#[test]
fn a_dismissed_prompt_returns_with_the_next_operation() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path(), "pw");
    let ctx = Ctx::default();
    let all = Selection::All;
    let output = dir.path().join("b.tbox");
    type Operation<'a> = &'a dyn Fn(Archive) -> Result<bool>;
    let operations: [(&str, Operation<'_>); 7] = [
        ("test", &|mut a: Archive| {
            a.test(&all, &ctx).map(|report| report.is_ok())
        }),
        ("salvage", &|mut a: Archive| {
            a.salvage(&ctx).map(|salvage| salvage.intact.len() == 2)
        }),
        ("find password", &|mut a: Archive| {
            a.find_password(&ctx).map(|password| password.is_some())
        }),
        ("view", &|mut a: Archive| {
            a.read_to_vec(0, 100, &ctx)
                .map(|(data, _)| !data.is_empty())
        }),
        ("extract", &|mut a: Archive| {
            let options = ExtractOptions::new(dir.path());
            let report = a.extract(&options, &ctx)?;
            Ok(report.failures.is_empty())
        }),
        ("edit", &|a: Archive| {
            let request = EditRequest {
                add: vec![dir.path().join("in/a.txt")],
                ..EditRequest::default()
            };
            engine().edit(a, &request, &ctx).map(|_| true)
        }),
        ("repack", &|mut a: Archive| {
            let request = RepackRequest {
                output: output.clone(),
                remove_encryption: true,
                ..RepackRequest::default()
            };
            engine().repack(&mut a, &request, &ctx).map(|_| true)
        }),
    ];
    for (name, operation) in operations {
        // Whoever dismisses the question once does not want to hear it for every
        // file. The next operation is another matter.
        let answers = Mutex::new(vec![Some("pw"), None]);
        let ask = move |_: &PasswordRequest<'_>| {
            let answer = answers.lock().unwrap().pop();
            answer.expect("asked too often").map(Password::new)
        };
        let options = OpenOptions {
            passwords: Arc::new(Passwords::none().with_provider(Arc::new(ask))),
            ..OpenOptions::default()
        };
        let mut archive = open(&path, &options);
        let report = archive.test(&all, &ctx).unwrap();
        assert_eq!(report.failures.len(), 2);
        let code = report.failures[0].code;
        assert_eq!(code, ErrorCode::PasswordRequired);
        let result = operation(archive);
        assert!(result.unwrap_or_else(|e| panic!("{name}: {e:?}")), "{name}");
    }
}

#[test]
fn the_password_is_found_out_by_using_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path(), "right");
    let find = |options: &OpenOptions| open(&path, options).find_password(&Ctx::default());
    let found = find(&with_password("right")).unwrap();
    assert_eq!(found, Some(Password::new("right")));
    let e = find(&with_password("wrong")).unwrap_err();
    assert_eq!(e.code(), ErrorCode::WrongPassword);
    let e = find(&OpenOptions::default()).unwrap_err();
    assert_eq!(e.code(), ErrorCode::PasswordRequired);

    // A password that is not needed says nothing.
    let plain = store(dir.path().join("plain.tbox"), &[("a", FILE, b"a")]);
    let mut plain = open(&plain, &with_password("any"));
    assert_eq!(plain.find_password(&Ctx::default()).unwrap(), None);
}

#[test]
fn a_guess_that_passes_a_weak_check_is_noticed() {
    let dir = tempfile::tempdir().unwrap();
    let other = fs::read(encrypted(dir.path(), "lookalike")).unwrap();
    let path = encrypted(dir.path(), "right");
    let mut data = fs::read(&path).unwrap();
    // Make the check value in front of the data fit another password.
    let end = data.len() - "small b".len();
    data[end - 4..end].copy_from_slice(&other[end - 4..end]);
    fs::write(&path, data).unwrap();

    let saved = Passwords::none().with_saved(|| vec![Password::new("lookalike")]);
    let passwords = Arc::new(saved);
    let options = OpenOptions {
        passwords: Arc::clone(&passwords),
        ..OpenOptions::default()
    };
    let mut archive = open(&path, &options);
    let e = archive.find_password(&Ctx::default()).unwrap_err();
    assert_eq!(e.code(), ErrorCode::PasswordRequired);
    assert!(passwords.current().is_none());
}

#[test]
fn a_damaged_file_does_not_put_the_password_in_doubt() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path(), "right");
    let mut data = fs::read(&path).unwrap();
    let last = data.len() - 1;
    data[last] ^= 1;
    fs::write(&path, data).unwrap();
    let mut archive = open(&path, &with_password("right"));
    let found = archive.find_password(&Ctx::default()).unwrap();
    assert_eq!(found, Some(Password::new("right")));
    let report = archive.test(&Selection::All, &Ctx::default()).unwrap();
    let failures = report.failures.iter();
    let failures: Vec<_> = failures.map(|f| (&*f.path, f.code)).collect();
    assert_eq!(failures, [("b.txt", ErrorCode::ChecksumMismatch)]);
}

#[test]
fn folders_and_links_are_not_counted_as_files() {
    let entries = [
        ("folder", EntryKind::Directory, &b""[..]),
        ("folder/a", FILE, b"a"),
        ("b", hardlink("folder/a"), b""),
    ];
    let ctx = Ctx::default();
    let report = in_memory(&entries).test(&Selection::All, &ctx).unwrap();
    assert_eq!((report.files, report.bytes), (1, 1));
    let progress = ctx.snapshot();
    assert_eq!(progress.done_entries, 3);
    assert_eq!(progress.total_entries, Some(3));
}
