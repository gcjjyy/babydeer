//! Making a new archive out of another one: nothing hostile gets passed on,
//! nothing gets lost without a word.

use std::{collections::BTreeSet, fs, path::Path, time::Instant};

use babydeer_core::{
    Ctx, EntryKind, ErrorCode, Limits, Password,
    engine::Archive,
    format::{Input, OpenOptions},
    ops::{CreateReport, CreateRequest, RepackRequest},
    reader::Selection,
    testing::TestBox,
    writer::CreateOptions,
};

use crate::{
    DIR, FILE, PATIENCE, content, content_of, copy_of, encrypt_with, engine,
    fake::{Data, Fake, SECRET},
    files, hardlink, in_memory, open, store, symlink, tree, warning_codes, with_password,
};

fn repack(archive: &mut Archive, request: &RepackRequest) -> babydeer_core::Result<CreateReport> {
    engine().repack(archive, request, &Ctx::default())
}

/// Repack a fake archive into another one.
fn repack_fake(fake: &Fake, dir: &Path, request: RepackRequest, ctx: &Ctx) -> CreateReport {
    let request = RepackRequest {
        output: dir.join("out.fake"),
        overwrite: true,
        ..request
    };
    let result = fake.engine().repack(&mut fake.open(), &request, ctx);
    result.unwrap()
}

#[test]
fn hostile_names_and_links_are_not_passed_on() {
    let entries = [
        ("fine.txt", FILE, &b"fine"[..]),
        ("/etc/passwd", FILE, b"root"),
        (r"C:\Windows\x.dll", FILE, b"dll"),
        ("../up", FILE, b"up"),
        (r"..\..\evil.exe", FILE, b"evil"),
        ("way", symlink("/etc"), b""),
        ("way/shadow", FILE, b"through"),
        ("Later", symlink("/etc/hosts"), b""),
        ("later", FILE, b"overwritten"),
        ("shadow", hardlink("../../../etc/shadow"), b""),
        // Common in system images, and harmless as long as it is only a link.
        ("mtab", symlink("/proc/self/mounts"), b""),
    ];
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("b.tbox");
    let request = RepackRequest {
        output: output.clone(),
        ..RepackRequest::default()
    };
    let ctx = Ctx::default();
    engine()
        .repack(&mut in_memory(&entries), &request, &ctx)
        .unwrap();
    assert_eq!(
        content_of(&output),
        tree(&[
            ("fine.txt", "fine"),
            ("etc/passwd", "root"),
            ("Windows/x.dll", "dll"),
            ("way/shadow", "through"),
            ("later", "overwritten"),
            ("mtab", "-> /proc/self/mounts"),
        ])
    );
    let warnings = ctx.warnings();
    let mut warnings: Vec<_> = warnings
        .iter()
        .map(|w| (w.code, w.entry.as_deref().unwrap()))
        .collect();
    warnings.sort_unstable();
    assert_eq!(
        warnings,
        [
            ("renamed_unsafe_name", "/etc/passwd"),
            ("renamed_unsafe_name", r"C:\Windows\x.dll"),
            ("skipped_link", "Later"),
            ("skipped_link", "shadow"),
            ("skipped_link", "way"),
            ("skipped_unsafe_path", "../up"),
            ("skipped_unsafe_path", r"..\..\evil.exe"),
        ]
    );
}

#[test]
fn a_link_that_replaced_a_file_stays() {
    let mut source = in_memory(&[("a", FILE, b"old"), ("a", symlink("b"), b"")]);
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("b.tbox");
    let request = RepackRequest {
        output: output.clone(),
        raw: true,
        ..RepackRequest::default()
    };
    repack(&mut source, &request).unwrap();
    assert_eq!(content_of(&output), tree(&[("a", "-> b")]));
}

#[test]
fn the_last_of_several_versions_stays_the_last() {
    // Taking over compressed data first would change the order.
    let dir = tempfile::tempdir().unwrap();
    let entries = [("a", FILE, &b"1"[..]), ("b", FILE, b"b"), ("a", FILE, b"2")];
    let mut source = in_memory(&entries);
    let output = dir.path().join("b.tbox");
    for raw in [false, true] {
        let request = RepackRequest {
            output: output.clone(),
            raw,
            overwrite: true,
            ..RepackRequest::default()
        };
        repack(&mut source, &request).unwrap();
        assert_eq!(content_of(&output), tree(&[("a", "2"), ("b", "b")]));
    }
}

#[test]
fn formats_without_links_get_the_content_again() {
    let dir = tempfile::tempdir().unwrap();
    let entries = [
        ("early", hardlink("data"), &b""[..]),
        ("data", FILE, b"content"),
        ("late", hardlink("early"), b""),
        ("link", symlink("data"), b""),
    ];
    let fake = Fake::new(&entries);
    let ctx = Ctx::default();
    let report = repack_fake(&fake, dir.path(), RepackRequest::default(), &ctx);
    assert_eq!(
        fake.written_text().into_iter().collect::<BTreeSet<_>>(),
        ["data", "early", "late"]
            .map(|name| (name.to_owned(), "content".to_owned()))
            .into()
    );
    assert!(fake.written().iter().all(|w| w.meta.kind == FILE));
    assert_eq!(report.summary.entries, 3);
    assert_eq!(warning_codes(&ctx), ["skipped_link"]);

    let progress = ctx.snapshot();
    assert_eq!(progress.total_bytes, Some(21));
    assert_eq!(progress.done_bytes, 21);
    assert_eq!(progress.done_entries, 3);
}

#[test]
fn links_follow_the_data_they_need() {
    let dir = tempfile::tempdir().unwrap();
    let entries = [
        // Their data comes later in the archive, as in cpio.
        ("first", hardlink("data"), &b""[..]),
        ("second", hardlink("data"), b""),
        ("data", FILE, b"content"),
        ("copy", copy_of("data"), b""),
    ];
    let mut fake = Fake::new(&entries);
    fake.caps.hardlinks = true;
    fake.entries[3].meta.unix_mode = Some(0o600);
    let run = |selection: Selection| {
        fake.log.written.lock().unwrap().clear();
        let request = RepackRequest {
            selection,
            ..RepackRequest::default()
        };
        repack_fake(&fake, dir.path(), request, &Ctx::default());
        let written = fake.written().into_iter();
        let written = written.map(|w| (w.path, w.meta.kind, w.meta.unix_mode));
        written.collect::<Vec<_>>()
    };
    let entry = |name: &str, kind: &EntryKind| (name.to_owned(), kind.clone(), None);
    let copy = ("copy".to_owned(), FILE, Some(0o600));
    assert_eq!(
        run(Selection::All),
        [
            entry("data", &FILE),
            entry("first", &hardlink("data")),
            entry("second", &hardlink("data")),
            copy.clone(),
        ]
    );
    // Without the entry holding the data, the first link takes its place.
    assert_eq!(
        run([0, 1, 3].into_iter().collect()),
        [
            entry("first", &FILE),
            entry("second", &hardlink("first")),
            copy.clone(),
        ]
    );
    // A copy has its own permissions.
    assert_eq!(run([3].into_iter().collect()), [copy]);
}

#[test]
fn encryption_is_never_lost_by_accident() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(&[("a", FILE, b"a"), ("b", FILE, b"b")]).encrypted();
    let engine = fake.engine();
    let input = babydeer_core::format::Input::from_source(
        std::sync::Arc::new(crate::fake::MAGIC.to_vec()),
        "x.fake",
    );
    let mut source = engine
        .open_input(input, &with_password(SECRET), &Ctx::default())
        .unwrap();
    let mut run = |request: RepackRequest| {
        fake.log.created.lock().unwrap().clear();
        fake.log.written.lock().unwrap().clear();
        let request = RepackRequest {
            output: dir.path().join("out.fake"),
            overwrite: true,
            ..request
        };
        let password = |options: CreateOptions| options.password.map(|p| p.as_str().to_owned());
        let result = engine.repack(&mut source, &request, &Ctx::default());
        result.map(|_| password(fake.options()))
    };

    let e = run(RepackRequest::default()).unwrap_err();
    assert_eq!(e.code(), ErrorCode::InvalidArgument);
    let contradiction = RepackRequest {
        remove_encryption: true,
        options: encrypt_with("new"),
        ..RepackRequest::default()
    };
    let e = run(contradiction).unwrap_err();
    assert_eq!(e.code(), ErrorCode::InvalidArgument);

    let removed = RepackRequest {
        remove_encryption: true,
        ..RepackRequest::default()
    };
    assert_eq!(run(removed).unwrap(), None);
    let changed = RepackRequest {
        options: encrypt_with("new"),
        ..RepackRequest::default()
    };
    assert_eq!(run(changed).unwrap().as_deref(), Some("new"));
    // The format cannot take over compressed data, so it is encrypted anew.
    let kept = RepackRequest {
        raw: true,
        ..RepackRequest::default()
    };
    assert_eq!(run(kept).unwrap().as_deref(), Some(SECRET));
}

#[test]
fn compressed_data_is_only_taken_over_if_it_is_encrypted_as_desired() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = Fake::new(&[("secret", FILE, b"1"), ("plain", FILE, b"2")]).encrypted();
    fake.raw = true;
    fake.entries[1].encrypted = false;
    let run = |source: &Fake, request: RepackRequest, known: Option<&str>| {
        source.log.written.lock().unwrap().clear();
        let request = RepackRequest {
            output: dir.path().join("out.fake"),
            overwrite: true,
            raw: true,
            ..request
        };
        let input = babydeer_core::format::Input::from_source(
            std::sync::Arc::new(crate::fake::MAGIC.to_vec()),
            "x.fake",
        );
        let open = known.map(with_password).unwrap_or_default();
        let engine = source.engine();
        let mut archive = engine.open_input(input, &open, &Ctx::default()).unwrap();
        engine
            .repack(&mut archive, &request, &Ctx::default())
            .unwrap();
        let mut raw: Vec<bool> = Vec::new();
        for written in source.written() {
            raw.push(matches!(written.data, Data::Raw(_)));
        }
        let names = source.written().into_iter().map(|w| w.path);
        names.zip(raw).collect::<std::collections::BTreeMap<_, _>>()
    };
    let expect = |secret: bool, plain: bool| {
        [("secret".to_owned(), secret), ("plain".to_owned(), plain)].into()
    };
    let password = |password: &str| RepackRequest {
        options: encrypt_with(password),
        ..RepackRequest::default()
    };
    let remove = RepackRequest {
        remove_encryption: true,
        ..RepackRequest::default()
    };
    // Everything stays as it is, for which nobody needs the password.
    assert_eq!(
        run(&fake, RepackRequest::default(), None),
        expect(true, true)
    );
    let known = Some(SECRET);
    assert_eq!(run(&fake, password(SECRET), known), expect(true, false));
    assert_eq!(run(&fake, password("new"), known), expect(false, false));
    assert_eq!(run(&fake, remove, known), expect(false, true));

    // What is readable must not stay so if there is a password now.
    let mut readable = Fake::new(&[("secret", FILE, b"1"), ("plain", FILE, b"2")]);
    readable.raw = true;
    let default = RepackRequest::default();
    assert_eq!(run(&readable, default, None), expect(true, true));
    assert_eq!(run(&readable, password("new"), None), expect(false, false));
}

#[test]
fn hidden_names_stay_hidden_or_somebody_is_told() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.tbox");
    let request = CreateRequest {
        output: path.clone(),
        inputs: files(dir.path(), &[("in/a.txt", "a")]),
        options: CreateOptions {
            encrypt_names: true,
            ..encrypt_with("pw")
        },
        ..CreateRequest::default()
    };
    engine()
        .create_from_files(&request, &Ctx::default())
        .unwrap();
    for raw in [false, true] {
        let request = RepackRequest {
            output: dir.path().join("b.tbox"),
            options: match raw {
                true => CreateOptions::default(),
                false => encrypt_with("new"),
            },
            raw,
            overwrite: true,
            ..RepackRequest::default()
        };
        repack(&mut open(&path, &with_password("pw")), &request).unwrap();
        let password = if raw { "pw" } else { "new" };
        let mut copy = open(&request.output, &with_password(password));
        assert!(copy.info().names_encrypted);
        assert_eq!(content(&mut copy), tree(&[("a.txt", "a")]));
    }

    let fake = Fake::new(&[]);
    let both = babydeer_core::Engine::new(vec![std::sync::Arc::new(TestBox), fake.handler()]);
    let request = RepackRequest {
        output: dir.path().join("c.fake"),
        options: encrypt_with("pw"),
        ..RepackRequest::default()
    };
    let ctx = Ctx::default();
    let mut source = both
        .open(&path, &with_password("pw"), &Ctx::default())
        .unwrap();
    both.repack(&mut source, &request, &ctx).unwrap();
    assert_eq!(warning_codes(&ctx), ["names_not_encrypted"]);
}

#[test]
fn an_archive_is_not_converted_into_itself() {
    let dir = tempfile::tempdir().unwrap();
    let path = store(dir.path().join("a.tbox"), &[("a", FILE, b"a")]);
    let before = fs::read(&path).unwrap();
    let other_way = dir.path().join("sub/../a.tbox");
    fs::create_dir(dir.path().join("sub")).unwrap();
    for output in [path.clone(), other_way] {
        let request = RepackRequest {
            output,
            overwrite: true,
            ..RepackRequest::default()
        };
        let mut source = open(&path, &OpenOptions::default());
        let e = repack(&mut source, &request).unwrap_err();
        assert_eq!(e.code(), ErrorCode::InvalidArgument);
        assert_eq!(fs::read(&path).unwrap(), before);
    }
}

#[test]
fn the_volumes_of_the_source_are_not_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let split = |size| CreateOptions {
        volume_size: Some(size),
        ..CreateOptions::default()
    };
    let request = CreateRequest {
        output: dir.path().join("a.tbox"),
        inputs: files(dir.path(), &[("in", &"x".repeat(200_000))]),
        options: split(100_000),
        ..CreateRequest::default()
    };
    let report = engine()
        .create_from_files(&request, &Ctx::default())
        .unwrap();
    assert_eq!(report.summary.files.len(), 3);
    let request = RepackRequest {
        output: request.output,
        options: split(70_000),
        overwrite: true,
        ..RepackRequest::default()
    };
    let mut source = open(&report.summary.files[0], &OpenOptions::default());
    let e = repack(&mut source, &request).unwrap_err();
    assert_eq!(e.code(), ErrorCode::InvalidArgument);
    // Joining them is fine.
    let request = RepackRequest {
        options: CreateOptions::default(),
        ..request
    };
    repack(&mut source, &request).unwrap();
    assert_eq!(content_of(&request.output)["in"].len(), 200_000);
}

#[test]
fn no_later_output_volume_can_replace_the_input() {
    // A small archive clears stale volumes. A large one finds further names as it grows.
    for (part, size) in [("002", 100), ("015", 250_000)] {
        let dir = tempfile::tempdir().unwrap();
        let path = store(
            dir.path().join(format!("a.tbox.{part}")),
            &[("in", FILE, &vec![b'x'; size])],
        );
        let before = fs::read(&path).unwrap();
        // Open just this file, without guessing other parts from its name.
        let input = Input::from_path(&path).unwrap();
        let mut source = engine()
            .open_input(input, &OpenOptions::default(), &Ctx::default())
            .unwrap();
        let request = RepackRequest {
            output: dir.path().join("a.tbox"),
            options: CreateOptions {
                volume_size: Some(70_000),
                ..CreateOptions::default()
            },
            overwrite: true,
            ..RepackRequest::default()
        };
        let error = repack(&mut source, &request).unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

#[test]
fn damaged_data_does_not_get_into_a_new_archive() {
    let dir = tempfile::tempdir().unwrap();
    let mut data = TestBox::build(&[("a", FILE, b"aaaa"), ("b", FILE, b"bbbb")]);
    let at = data.windows(4).position(|w| w == b"bbbb").unwrap();
    data[at] = b'x';
    let path = dir.path().join("a.tbox");
    fs::write(&path, data).unwrap();
    let output = store(dir.path().join("b.tbox"), &[("precious", FILE, b"data")]);
    let request = RepackRequest {
        output: output.clone(),
        overwrite: true,
        ..RepackRequest::default()
    };
    let mut source = open(&path, &OpenOptions::default());
    let e = repack(&mut source, &request).unwrap_err();
    assert_eq!(e.code(), ErrorCode::ChecksumMismatch);
    assert_eq!(e.entry(), Some("b"));
    assert_eq!(content_of(&output), tree(&[("precious", "data")]));

    // Not even if the writer never sees the end of the data.
    let mut fake = Fake::new(&[("short", FILE, b"123"), ("long", FILE, b"12345")]);
    fake.reads_exactly = true;
    for (index, wrong) in [(0, 4), (1, 4)] {
        let mut fake = fake.clone();
        fake.entries[index].size = Some(wrong);
        let request = RepackRequest {
            output: dir.path().join("out.fake"),
            ..RepackRequest::default()
        };
        let result = fake
            .engine()
            .repack(&mut fake.open(), &request, &Ctx::default());
        assert_eq!(result.unwrap_err().code(), ErrorCode::Corrupt);
    }
}

#[test]
fn entries_that_get_lost_on_the_way_are_noticed() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = Fake::new(&[("a", FILE, b"a"), ("b", FILE, b"b")]);
    fake.forgets = Some(1);
    let request = RepackRequest {
        output: dir.path().join("out.fake"),
        ..RepackRequest::default()
    };
    let result = fake
        .engine()
        .repack(&mut fake.open(), &request, &Ctx::default());
    let e = result.unwrap_err();
    assert_eq!((e.code(), e.entry()), (ErrorCode::Internal, Some("b")));
    assert!(!request.output.exists());
}

#[test]
fn what_could_not_be_found_in_a_damaged_archive_is_mentioned() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = Fake::new(&[("a", FILE, b"a")]);
    fake.info.damaged = true;
    let ctx = Ctx::default();
    repack_fake(&fake, dir.path(), RepackRequest::default(), &ctx);
    assert_eq!(warning_codes(&ctx), ["incomplete_source"]);
}

#[test]
fn special_files_survive_only_in_the_same_format() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = Fake::new(&[("dev/null", EntryKind::Special, b""), ("a", FILE, b"a")]);
    let ctx = Ctx::default();
    repack_fake(&fake, dir.path(), RepackRequest::default(), &ctx);
    assert_eq!(warning_codes(&ctx), ["skipped_special_file"]);
    assert_eq!(fake.written().len(), 1);
    assert_eq!(ctx.snapshot().done_entries, 2);

    fake.raw = true;
    fake.log.written.lock().unwrap().clear();
    let request = RepackRequest {
        raw: true,
        ..RepackRequest::default()
    };
    let ctx = Ctx::default();
    repack_fake(&fake, dir.path(), request, &ctx);
    assert_eq!(fake.written().len(), 2);
    assert!(ctx.warnings().is_empty());
}

#[test]
fn comments_are_kept_as_far_as_possible() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = Fake::new(&[("a", FILE, b"a")]);
    fake.info.comment = Some("hello".into());
    let ctx = Ctx::default();
    repack_fake(&fake, dir.path(), RepackRequest::default(), &ctx);
    assert_eq!(warning_codes(&ctx), ["comment_dropped"]);

    fake.caps.comment = true;
    for (new, expected) in [
        (None, Some("hello")),
        (Some("new"), Some("new")),
        (Some(""), None),
    ] {
        fake.log.created.lock().unwrap().clear();
        let request = RepackRequest {
            options: CreateOptions {
                comment: new.map(str::to_owned),
                ..CreateOptions::default()
            },
            ..RepackRequest::default()
        };
        let ctx = Ctx::default();
        repack_fake(&fake, dir.path(), request, &ctx);
        assert_eq!(fake.options().comment.as_deref(), expected);
        assert!(ctx.warnings().is_empty());
    }
}

#[test]
fn limits_apply_to_every_kind_of_copy() {
    let dir = tempfile::tempdir().unwrap();
    let big = vec![b'x'; 60_000];
    let limits = Limits {
        max_total_bytes: Some(100_000),
        ..Limits::default()
    };
    let plain = Fake::new(&[("a", FILE, &big), ("b", FILE, &big)]);
    // One small file, written many times.
    let mut links = vec![("a", FILE, &big[..])];
    links.extend(["b", "c", "d"].map(|name| (name, hardlink("a"), &b""[..])));
    let links = Fake::new(&links);
    // More than the archive claims to contain.
    let mut endless = Fake::with_sizes(&[10]);
    endless.entries[0].size = None;
    endless.content = std::sync::Arc::new(|_| Box::new(std::io::repeat(1)));
    for (what, fake) in [("plain", plain), ("links", links), ("endless", endless)] {
        let request = RepackRequest {
            output: dir.path().join("out.fake"),
            ..RepackRequest::default()
        };
        let ctx = Ctx::builder().limits(limits).build();
        let result = fake.engine().repack(&mut fake.open(), &request, &ctx);
        assert_eq!(
            result.unwrap_err().code(),
            ErrorCode::LimitExceeded,
            "{what}"
        );
        assert!(!request.output.exists());
    }
}

#[test]
fn compressed_data_is_passed_on_piece_by_piece() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = Fake::with_sizes(&[10; 100]);
    fake.raw = true;
    let request = RepackRequest {
        selection: (0..100).filter(|i| i % 7 != 0).collect(),
        raw: true,
        ..RepackRequest::default()
    };
    let ctx = Ctx::default();
    repack_fake(&fake, dir.path(), request, &ctx);
    assert_eq!(fake.written().len(), 85);
    assert!(
        fake.written()
            .iter()
            .all(|w| matches!(w.data, Data::Raw(_)))
    );
    let most = fake
        .log
        .payloads
        .most
        .load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(most, 1, "payloads in memory at the same time");
    let progress = ctx.snapshot();
    assert_eq!(progress.done_bytes, 850);
    assert_eq!(progress.total_bytes, Some(850));
}

#[test]
fn a_single_file_is_enough_for_formats_that_hold_only_one() {
    let dir = tempfile::tempdir().unwrap();
    let entries = [
        ("folder", DIR, &b""[..]),
        ("folder/a", FILE, b"a"),
        ("folder/b", FILE, b"b"),
        ("folder/link", hardlink("folder/a"), b""),
        ("folder/symlink", symlink("a"), b""),
    ];
    let mut fake = Fake::new(&entries);
    fake.caps.multiple_entries = false;
    let run = |selection: &[usize]| {
        fake.log.written.lock().unwrap().clear();
        let request = RepackRequest {
            output: dir.path().join("out.fake"),
            selection: selection.iter().copied().collect(),
            overwrite: true,
            ..RepackRequest::default()
        };
        let engine = fake.engine();
        let result = engine.repack(&mut fake.open(), &request, &Ctx::default());
        result.map(|_| fake.written_text()).map_err(|e| e.code())
    };
    assert_eq!(run(&[0, 1]), Ok(vec![("folder/a".into(), "a".into())]));
    assert_eq!(run(&[3]), Ok(vec![("folder/link".into(), "a".into())]));
    let refused = Err(ErrorCode::UnsupportedOperation);
    assert_eq!(run(&[1, 2]), refused);
    assert_eq!(run(&[0]), refused);
    assert_eq!(run(&[4]), refused);
}

#[test]
fn a_repaired_archive_contains_what_is_intact() {
    let dir = tempfile::tempdir().unwrap();
    let mut data = TestBox::build(&[
        ("good", FILE, b"good"),
        ("bad", FILE, b"spoilt"),
        ("lost", hardlink("bad"), b""),
        ("saved", hardlink("good"), b""),
    ]);
    let at = data.windows(6).position(|w| w == b"spoilt").unwrap();
    data[at] = b'?';
    let path = dir.path().join("a.tbox");
    fs::write(&path, data).unwrap();
    let mut source = open(&path, &OpenOptions::default());
    let salvage = source.salvage(&Ctx::default()).unwrap();
    assert_eq!(salvage.intact, [0, 3].into());
    let request = RepackRequest {
        output: dir.path().join("b.tbox"),
        selection: Selection::Indices(salvage.intact),
        raw: true,
        ..RepackRequest::default()
    };
    repack(&mut source, &request).unwrap();
    assert_eq!(
        content_of(&request.output),
        tree(&[("good", "good"), ("saved", "good")])
    );
}

#[test]
fn many_links_take_no_longer_than_few() {
    const FILES: usize = 20_000;
    let names: Vec<(String, String)> = (0..FILES)
        .map(|i| (format!("files/{i}"), format!("links/{i}")))
        .collect();
    let mut entries: Vec<(&str, EntryKind, &[u8])> = Vec::new();
    for (file, link) in &names {
        entries.push((file, FILE, b"x"));
        entries.push((link, hardlink(file), b""));
    }
    let mut source = in_memory(&entries);
    let dir = tempfile::tempdir().unwrap();
    let request = RepackRequest {
        output: dir.path().join("b.tbox"),
        ..RepackRequest::default()
    };
    let started = Instant::now();
    let report = repack(&mut source, &request).unwrap();
    assert!(started.elapsed() < PATIENCE, "{:?}", started.elapsed());
    assert_eq!(report.summary.entries, 2 * FILES as u64);
    let copy = open(&request.output, &OpenOptions::default());
    assert_eq!(copy.link_targets().len(), FILES);
}

#[test]
fn a_new_password_may_differ_from_the_old_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.tbox");
    let request = CreateRequest {
        output: path.clone(),
        inputs: files(dir.path(), &[("a.txt", "a")]),
        options: encrypt_with("old"),
        ..CreateRequest::default()
    };
    engine()
        .create_from_files(&request, &Ctx::default())
        .unwrap();
    let request = RepackRequest {
        output: dir.path().join("b.tbox"),
        options: encrypt_with("new"),
        raw: true,
        ..RepackRequest::default()
    };
    repack(&mut open(&path, &with_password("old")), &request).unwrap();
    let mut copy = open(&request.output, &with_password("new"));
    assert_eq!(content(&mut copy), tree(&[("a.txt", "a")]));

    // Without the old one there is nothing to be done.
    let request = RepackRequest {
        overwrite: true,
        ..request
    };
    let mut source = open(&path, &OpenOptions::default());
    let e = repack(&mut source, &request).unwrap_err();
    assert_eq!(e.code(), ErrorCode::PasswordRequired);
    let password = Password::new("new");
    assert_eq!(request.options.password, Some(password));
}
