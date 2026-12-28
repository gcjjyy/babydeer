//! The jobs from the outside, with real files and the test format.

mod common;

use std::{
    fs,
    path::{Path, PathBuf},
};

use common::{FILE, Meanwhile, Place, User, conflict, options, typed};

use babydeer_app::{
    Filter, Problem,
    jobs::{
        Access, Algorithm, Answer, Ask, Change, ConflictAction, Control, ConvertRequest,
        CreateRequest, EditRequest, ExtractRequest, HashRequest, NewPassword, Question,
        RepairRequest, Report, SearchFilesRequest, Target, TestRequest, parse_sums,
    },
    options::{ConflictPolicy, CreateOptions, FolderMode},
};
use babydeer_core::{EntryKind, ErrorCode, Password, collect::CollectOptions, testing::TestBox};

fn extract(archives: &[&Path], to: PathBuf) -> ExtractRequest {
    ExtractRequest {
        archives: archives.iter().map(|p| p.to_path_buf()).collect(),
        destination: Some(to),
        conflicts: ConflictPolicy::Rename,
        ..ExtractRequest::default()
    }
}

fn code<T: babydeer_app::jobs::Work>(report: &Report<T>) -> Option<ErrorCode> {
    report.error().map(|e| e.code())
}

fn warnings<T: babydeer_app::jobs::Work>(report: &Report<T>) -> Vec<&str> {
    report.warnings().map(|w: &Problem| w.code).collect()
}

#[test]
fn several_archives_with_one_that_is_broken() {
    let place = Place::new();
    let a = place.archive("a.tbox", &[("1.txt", "one"), ("2.txt", "two")]);
    let broken = place.write("broken.tbox", "nonsense");
    let b = place.archive("b.tbox", &[("only.txt", "three")]);
    let user = User::with([]);
    let request = ExtractRequest {
        trash_archive: true,
        ..extract(&[&a, &broken, &b], place.path("out"))
    };
    let report = place.app.extract(&request, &Control::new(user.clone()));
    assert_eq!(code(&report), Some(ErrorCode::PartialFailure));
    assert_eq!(report.problems().len(), 1);
    assert_eq!((report.files(), report.bytes()), (3, 11));
    assert_eq!(place.files("out"), ["a/1.txt", "a/2.txt", "only.txt"]);
    assert_eq!(
        report.outputs(),
        [place.path("out/a"), place.path("out/only.txt")]
    );
    assert!(!a.exists() && !b.exists() && broken.exists());

    let progress = user.progress.lock().unwrap();
    assert!(progress.is_sorted_by(|a, b| a.fraction <= b.fraction));
    let last = progress.last().unwrap();
    assert!((last.fraction - 1.0).abs() < 1e-6, "{last:?}");
    assert_eq!(last.done_bytes, 11);

    // Without any success the reason counts, not that it is only a part.
    let report = place
        .app
        .extract(&extract(&[&broken], place.path("x")), &Control::silent());
    assert_eq!(code(&report), Some(ErrorCode::UnknownFormat));
    assert!(!place.path("x").exists());
}

#[test]
fn an_archive_stays_unless_everything_was_extracted() {
    let place = Place::new();
    let files = [("a.txt", "new"), ("b.txt", "new")];
    let kept = |request: ExtractRequest| {
        let archive = place.archive("a.tbox", &files);
        let request = ExtractRequest {
            archives: vec![archive.clone()],
            trash_archive: true,
            ..request
        };
        let report = place.app.extract(&request, &Control::silent());
        assert_eq!(code(&report), None);
        assert_eq!(
            warnings(&report).contains(&"archive_kept"),
            archive.exists()
        );
        archive.exists()
    };
    assert!(kept(ExtractRequest {
        filter: Filter::entries(["a.txt"]),
        ..extract(&[], place.path("part"))
    }));
    place.write("there/a.txt", "mine");
    assert!(kept(ExtractRequest {
        folder: FolderMode::Never,
        conflicts: ConflictPolicy::Skip,
        ..extract(&[], place.path("there"))
    }));
    assert_eq!(place.read("there/a.txt"), "mine");
    assert!(!kept(extract(&[], place.path("all"))));
}

#[test]
fn keep_the_archive_if_automatic_filtering_left_anything_out() {
    let place = Place::new();
    let archive = place.archive(
        "photos.tbox",
        &[("one", "photo"), ("__MACOSX/info", "metadata")],
    );
    let request = ExtractRequest {
        trash_archive: true,
        filter: Filter {
            skip_junk: true,
            ..Filter::default()
        },
        ..extract(&[&archive], place.path("out"))
    };
    let report = place.app.extract(&request, &Control::silent());
    assert_eq!(code(&report), None);
    assert_eq!(place.files("out"), ["one"]);
    assert!(archive.exists());
    assert!(warnings(&report).contains(&"archive_kept"));
}

#[test]
fn a_conflict_is_found_before_anything_is_written() {
    let place = Place::new();
    let archive = place.archive("a.tbox", &[("1", "new"), ("2", "new"), ("3", "new")]);
    place.write("out/2", "mine");
    place.write("out/3", "mine");
    let request = ExtractRequest {
        conflicts: ConflictPolicy::Ask,
        folder: FolderMode::Never,
        ..extract(&[&archive], place.path("out"))
    };
    let report = place.app.extract(&request, &Control::silent());
    let e = report.error().unwrap();
    let in_the_way = place.path("out/2");
    assert_eq!(
        (e.code(), e.path()),
        (ErrorCode::AlreadyExists, Some(&*in_the_way))
    );
    assert!(e.message().contains("another file"), "{e}");
    assert_eq!(place.files("out"), ["2", "3"]);

    let user = User::with([
        conflict(ConflictAction::Overwrite, false),
        conflict(ConflictAction::Rename, false),
    ]);
    let report = place.app.extract(&request, &Control::new(user.clone()));
    assert_eq!(code(&report), None);
    assert_eq!(place.files("out"), ["1", "2", "3", "3 (2)"]);
    assert_eq!(place.read("out/2"), "new");
    let Question::Conflict { existing, incoming } = &user.questions()[0] else {
        panic!("wrong question");
    };
    assert_eq!(existing.path, place.path("out/2").display().to_string());
    assert_eq!((existing.size, incoming.size), (Some(4), Some(3)));
    assert_eq!(incoming.path, "2");

    let user = User::with([conflict(ConflictAction::Skip, true)]);
    let report = place.app.extract(&request, &Control::new(user.clone()));
    assert_eq!((code(&report), user.questions().len()), (None, 1));

    let user = User::with([Answer::Cancel]);
    let report = place.app.extract(&request, &Control::new(user));
    assert_eq!(code(&report), Some(ErrorCode::Cancelled));
}

#[test]
fn a_dry_run_tells_what_is_in_the_way() {
    let place = Place::new();
    let archive = place.archive("a.tbox", &[("d/1", "123"), ("d/2", "4")]);
    place.write("out/d/2", "mine");
    let request = ExtractRequest {
        dry_run: true,
        conflicts: ConflictPolicy::Fail,
        ..extract(&[&archive], place.path("out"))
    };
    let report = place.app.extract(&request, &Control::silent());
    assert_eq!(code(&report), None);
    let done = report.items[0].result.as_ref().unwrap();
    let plan: Vec<_> = done
        .plan
        .iter()
        .map(|p| (p.entry.as_str(), p.occupied))
        .collect();
    assert_eq!(plan, [("d/1", false), ("d/2", true)]);
    assert_eq!((done.files, done.bytes), (2, 4));
    assert_eq!(place.files("out"), ["d/2"]);
}

#[test]
fn passwords_are_asked_for_once_and_remembered() {
    let place = Place::new();
    let a = place.locked("a.tbox", "secret", &[("1.txt", "one"), ("2.txt", "two")]);
    let b = place.locked("b.tbox", "secret", &[("3.txt", "three")]);
    let request = extract(&[&a, &b], place.path("out"));

    let report = place.app.extract(&request, &Control::silent());
    assert_eq!(code(&report), Some(ErrorCode::PasswordRequired));
    assert!(!place.path("out").exists());

    let user = User::with([typed("wrong", true), typed("secret", true)]);
    let report = place.app.extract(&request, &Control::new(user.clone()));
    assert_eq!(code(&report), None, "{:?}", report.problems());
    assert_eq!(report.files(), 3);
    let asked: Vec<_> = user.questions();
    let retries: Vec<_> = asked
        .iter()
        .map(|q| match q {
            Question::Password { archive, retry, .. } => (archive.as_str(), *retry),
            Question::Conflict { .. } | Question::Review { .. } => panic!("wrong question"),
        })
        .collect();
    assert_eq!(retries, [("a.tbox", false), ("a.tbox", true)]);

    // Only the right one was saved, and it is found without a question.
    let saved = place.app.vault().names().unwrap();
    assert_eq!(saved, ["a.tbox"]);
    let again = ExtractRequest {
        access: Access {
            use_saved: true,
            ask: Ask::Never,
            ..Access::default()
        },
        ..request.clone()
    };
    let report = place.app.extract(&again, &Control::silent());
    assert_eq!(code(&report), None);

    let wrong = ExtractRequest {
        access: Access {
            passwords: vec![Password::new("nonsense")],
            ask: Ask::IfNoneGiven,
            ..Access::default()
        },
        ..request
    };
    let report = place.app.extract(&wrong, &Control::new(User::with([])));
    assert_eq!(code(&report), Some(ErrorCode::WrongPassword));
}

#[test]
fn encrypted_archives_can_be_left_out() {
    let place = Place::new();
    let locked = place.locked("locked.tbox", "secret", &[("1.txt", "one")]);
    let open = place.archive("open.tbox", &[("2.txt", "two")]);
    let request = ExtractRequest {
        access: Access {
            ask: Ask::Never,
            leave_out_encrypted: true,
            ..Access::default()
        },
        ..extract(&[&locked, &open], place.path("out"))
    };
    let report = place.app.extract(&request, &Control::silent());
    assert_eq!(code(&report), None);
    assert!(report.items[0].left_out);
    assert_eq!(place.files("out"), ["2.txt"]);

    // Pressing "skip" in the question has the same effect.
    let request = extract(&[&locked, &open], place.path("again"));
    let report = place
        .app
        .extract(&request, &Control::new(User::with([Answer::Skip])));
    assert_eq!(code(&report), None);
    assert_eq!(place.files("again"), ["2.txt"]);
}

#[test]
fn a_filter_may_match_in_some_archives_only() {
    let place = Place::new();
    let a = place.archive("a.tbox", &[("1.txt", "one"), ("2.jpg", "two")]);
    let b = place.archive("b.tbox", &[("3.txt", "three")]);
    let request = ExtractRequest {
        filter: Filter {
            include: vec!["*.jpg".into()],
            ..Filter::default()
        },
        ..extract(&[&a, &b], place.path("out"))
    };
    let report = place.app.extract(&request, &Control::silent());
    assert_eq!(code(&report), None);
    assert_eq!(place.files("out"), ["2.jpg"]);
    let only_b = ExtractRequest {
        archives: vec![b],
        ..request
    };
    let report = place.app.extract(&only_b, &Control::silent());
    assert_eq!(code(&report), Some(ErrorCode::NotFound));
}

#[test]
fn creating_finds_names_and_tests_the_result() {
    let place = Place::new();
    place.write("trip/a.txt", "aaa");
    place.write("trip/deep/b.txt", "bb");
    let inputs = vec![place.path("trip")];
    let request = CreateRequest {
        inputs: inputs.clone(),
        options: CreateOptions {
            test: true,
            ..options()
        },
        conflicts: ConflictPolicy::Rename,
        ..CreateRequest::default()
    };
    for expected in ["trip.tbox", "trip (2).tbox"] {
        let user = User::with([]);
        let report = place.app.create(&request, &Control::new(user.clone()));
        assert_eq!(code(&report), None);
        let done = report.items[0].result.as_ref().unwrap();
        assert_eq!(done.outputs, [place.path(expected)]);
        assert_eq!((done.files, done.folders, done.bytes), (2, 2, 5));
        assert!(done.tested);
        let progress = user.progress.lock().unwrap();
        let last = progress.last().unwrap();
        assert!((last.fraction - 1.0).abs() < 1e-6, "{last:?}");
        assert_eq!(last.done_files, 4, "testing does not count them again");
    }
    let taken = CreateRequest {
        output: Some(place.path("trip.tbox")),
        conflicts: ConflictPolicy::Ask,
        ..request
    };
    let report = place.app.create(&taken, &Control::silent());
    assert_eq!(code(&report), Some(ErrorCode::AlreadyExists));
}

#[test]
fn originals_go_to_the_trash_only_if_all_of_them_are_archived() {
    let place = Place::new();
    let mut number = 0;
    let mut trashed = |change: &dyn Fn(&mut CreateRequest)| {
        number += 1;
        let folder = format!("work{number}");
        place.write(&format!("{folder}/a.txt"), "aaa");
        place.write(&format!("{folder}/b.log"), "bbb");
        place.write(&format!("{folder}/.DS_Store"), "junk");
        let mut request = CreateRequest {
            inputs: vec![place.path(&folder)],
            options: CreateOptions {
                trash_source: true,
                ..options()
            },
            ..CreateRequest::default()
        };
        change(&mut request);
        let report = place.app.create(&request, &Control::silent());
        assert_eq!(code(&report), None);
        let gone = !place.path(&folder).exists();
        assert_eq!(gone, warnings(&report).is_empty());
        assert_eq!(gone, report.items[0].result.as_ref().unwrap().trashed);
        gone
    };
    assert!(trashed(&|_| {}));
    assert!(!trashed(&|r| r.collect.exclude = vec!["*.log".into()]));
    assert!(!trashed(
        &|r| r.output = Some(r.inputs[0].join("inside.tbox"))
    ));
}

#[test]
fn files_saved_while_an_archive_is_made_stay() {
    let place = Place::new();
    for (name, late) in [("new", "late.txt"), ("changed", "a.txt")] {
        place.write(&format!("{name}/a.txt"), "aaa");
        let file = place.path(&format!("{name}/{late}"));
        let written = file.clone();
        let meanwhile = Meanwhile::new("", move || fs::write(&written, "just now").unwrap());
        let request = CreateRequest {
            inputs: vec![place.path(name)],
            options: CreateOptions {
                trash_source: true,
                ..options()
            },
            ..CreateRequest::default()
        };
        let report = place.app.create(&request, &Control::new(meanwhile));
        assert_eq!(code(&report), None);
        assert_eq!(fs::read(&file).unwrap(), b"just now", "{name}");
        assert_eq!(warnings(&report), ["source_kept"], "{name}");
    }
}

#[test]
fn a_converted_archive_stays_if_something_was_left_out() {
    let place = Place::with_all_formats();
    let link = EntryKind::Symlink { target: "a".into() };
    let entries = [("a", FILE, &b"1"[..]), ("link", link, b"")];
    let archive = place.write("a.tbox", TestBox::build(&entries));
    let request = ConvertRequest {
        options: CreateOptions {
            format: "egg".into(),
            trash_source: true,
            ..CreateOptions::default()
        },
        ..convert(&archive, Target::Beside)
    };
    let report = place.app.convert(&request, &Control::silent());
    assert_eq!(code(&report), None);
    assert!(
        warnings(&report).contains(&"archive_kept"),
        "{:?}",
        warnings(&report)
    );
    assert!(archive.exists());
}

#[test]
fn a_file_with_the_name_of_its_archive_does_not_replace_it() {
    let place = Place::new();
    let archive = place.archive("a.tbox", &[("a.tbox", "the inner one")]);
    let request = ExtractRequest {
        trash_archive: true,
        conflicts: ConflictPolicy::Overwrite,
        ..extract(&[&archive], place.path(""))
    };
    let report = place.app.extract(&request, &Control::silent());
    assert_eq!(code(&report), None);
    assert_eq!(place.read("a (2).tbox"), "the inner one");
    assert_eq!(warnings(&report), ["renamed_duplicate"]);
    // The archive itself, not what was in it, is in the trash.
    assert!(!archive.exists());
}

#[test]
fn one_archive_for_each_input() {
    let place = Place::new();
    let inputs = ["cover.psd", "cover.tif", "folder/x"].map(|n| place.write(n, n));
    let request = CreateRequest {
        inputs: vec![inputs[0].clone(), inputs[1].clone(), place.path("folder")],
        output: Some(place.path("out")),
        each: true,
        options: options(),
        ..CreateRequest::default()
    };
    let report = place.app.create(&request, &Control::silent());
    assert_eq!(code(&report), None);
    let expected = ["cover.psd.tbox", "cover.tif.tbox", "folder.tbox"];
    assert_eq!(place.files("out"), expected);
}

fn edit(place: &Place, archive: &Path, changes: Vec<Change>) -> Report<babydeer_app::jobs::Edited> {
    let request = EditRequest {
        archive: archive.to_path_buf(),
        changes,
        options: options(),
        ..EditRequest::default()
    };
    place.app.edit(&request, &Control::silent())
}

fn contents(place: &Place, archive: &Path) -> Vec<String> {
    let opened = place
        .app
        .open(archive, &Access::default(), &Control::silent())
        .unwrap();
    let mut names: Vec<_> = opened
        .archive
        .entries()
        .iter()
        .map(|e| e.path.clone())
        .collect();
    names.sort();
    names
}

fn rename(entry: &str, to: &str) -> Change {
    Change::Rename {
        entry: entry.into(),
        to: to.into(),
    }
}

#[test]
fn renaming_works_for_folders_without_entries_of_their_own() {
    let place = Place::new();
    let files = [("Docs/a.txt", "a"), ("Docs/sub/b.txt", "b"), ("c.txt", "c")];
    let archive = place.archive("a.tbox", &files);
    let report = edit(
        &place,
        &archive,
        vec![rename("docs/", "papers"), rename("c.txt", "Docs2/")],
    );
    assert_eq!(code(&report), None);
    let done = report.items[0].result.as_ref().unwrap();
    let renamed: Vec<_> = done
        .renamed
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    assert_eq!(renamed, [("Docs", "papers"), ("c.txt", "Docs2/c.txt")]);
    let expected = ["Docs2/c.txt", "papers/a.txt", "papers/sub/b.txt"];
    assert_eq!(contents(&place, &archive), expected);

    for (change, expected) in [
        (
            rename("papers/a.txt", "papers/sub"),
            ErrorCode::AlreadyExists,
        ),
        (
            rename("papers/a.txt", "Docs2/c.txt"),
            ErrorCode::AlreadyExists,
        ),
        (rename("papers", "papers/sub/x"), ErrorCode::InvalidArgument),
        (rename("nothing", "x"), ErrorCode::NotFound),
        (rename("papers", "."), ErrorCode::InvalidArgument),
    ] {
        let report = edit(&place, &archive, vec![change.clone()]);
        assert_eq!(code(&report), Some(expected), "{change:?}");
    }
    // Swapping two names needs no name in between.
    let swap = vec![
        rename("papers/a.txt", "papers/sub/b.txt"),
        rename("papers/sub/b.txt", "papers/a.txt"),
    ];
    assert_eq!(code(&edit(&place, &archive, swap)), None);
    let to = place.path("out");
    place
        .app
        .extract(&extract(&[&archive], to), &Control::silent());
    assert_eq!(place.read("out/a/papers/a.txt"), "b");
}

#[test]
fn adding_replaces_and_updates() {
    let place = Place::new();
    let archive = place.archive("a.tbox", &[("d/old.txt", "old"), ("d/x.txt", "x")]);
    let add = |file: &Path, update: bool| Change::Add {
        files: vec![file.to_path_buf()],
        folder: "d".into(),
        collect: Default::default(),
        update,
    };
    let new = place.write("new.txt", "new");
    let old = place.write("old.txt", "newer");
    let long_ago = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    fs::File::options()
        .write(true)
        .open(&old)
        .unwrap()
        .set_modified(long_ago)
        .unwrap();
    // Entries of the test format are from 2020.
    let report = edit(&place, &archive, vec![add(&new, true), add(&old, true)]);
    let done = report.items[0].result.as_ref().unwrap();
    assert_eq!(
        (done.added.as_slice(), done.replaced.len()),
        (&["d/new.txt".to_owned()][..], 0)
    );
    let report = edit(&place, &archive, vec![add(&old, false)]);
    let done = report.items[0].result.as_ref().unwrap();
    assert_eq!(
        (done.added.len(), done.replaced.as_slice()),
        (0, &["d/old.txt".to_owned()][..])
    );
    assert_eq!(
        contents(&place, &archive),
        ["d/new.txt", "d/old.txt", "d/x.txt"]
    );

    // Nothing to do means that the file is not even touched.
    let before = fs::metadata(&archive).unwrap().modified().unwrap();
    let report = edit(&place, &archive, vec![Change::Comment(None)]);
    assert!(report.items[0].result.as_ref().unwrap().is_unchanged());
    assert_eq!(fs::metadata(&archive).unwrap().modified().unwrap(), before);
}

#[test]
fn a_backup_goes_to_the_trash() {
    let place = Place::new();
    let archive = place.archive("a.tbox", &[("a", "1"), ("b", "2")]);
    let original = fs::read(&archive).unwrap();
    let request = EditRequest {
        archive: archive.clone(),
        changes: vec![Change::Delete(vec!["a".into()])],
        options: options(),
        backup: true,
        ..EditRequest::default()
    };
    let report = place.app.edit(&request, &Control::silent());
    assert!(report.items[0].result.as_ref().unwrap().backed_up);
    assert_eq!(contents(&place, &archive), ["b"]);
    let trash = place.path("state/trash");
    let kept = fs::read_dir(trash).unwrap().next().unwrap().unwrap().path();
    assert_eq!(fs::read(kept).unwrap(), original);
    let left: Vec<_> = place
        .files("")
        .into_iter()
        .filter(|n| n.contains(".tmp"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn a_backup_never_replaces_what_another_program_wrote() {
    let place = Place::new();
    let archive = place.locked("a.tbox", "pw", &[("1.txt", "one")]);
    let file = archive.clone();
    let meanwhile = Meanwhile::new("pw", move || {
        fs::write(&file, "from somebody else").unwrap()
    });
    let request = EditRequest {
        archive: archive.clone(),
        changes: vec![Change::Add {
            files: vec![place.write("new.txt", "new")],
            folder: String::new(),
            collect: CollectOptions::default(),
            update: false,
        }],
        options: options(),
        backup: true,
        ..EditRequest::default()
    };
    let report = place.app.edit(&request, &Control::new(meanwhile));
    assert_eq!(code(&report), Some(ErrorCode::AlreadyExists));
    assert_eq!(place.read("a.tbox"), "from somebody else");
    assert!(!place.path("state/trash").exists());
}

#[cfg(unix)]
#[test]
fn a_new_version_takes_the_place_of_the_real_file() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let place = Place::new();
    let link = place.path("link.tbox");
    let real = place.archive("folder/real.tbox", &[("a", "1"), ("b", "2"), ("c", "3")]);
    fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&real, &link).unwrap();
    let check = |expected: &[&str]| {
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(contents(&place, &real), expected);
        let mode = fs::metadata(&real).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    };
    for (name, backup, rest) in [("a", false, &["b", "c"][..]), ("b", true, &["c"])] {
        let request = EditRequest {
            archive: link.clone(),
            changes: vec![Change::Delete(vec![name.into()])],
            options: options(),
            backup,
            ..EditRequest::default()
        };
        assert_eq!(code(&place.app.edit(&request, &Control::silent())), None);
        check(rest);
    }
    let request = ConvertRequest {
        conflicts: ConflictPolicy::Overwrite,
        ..convert(&link, Target::File(link.clone()))
    };
    assert_eq!(code(&place.app.convert(&request, &Control::silent())), None);
    check(&["c"]);
}

fn convert(archive: &Path, target: Target) -> ConvertRequest {
    ConvertRequest {
        archives: vec![archive.to_path_buf()],
        target,
        options: options(),
        conflicts: ConflictPolicy::Fail,
        ..ConvertRequest::default()
    }
}

#[test]
fn converting_keeps_changes_and_removes_the_password() {
    let place = Place::new();
    let archive = place.locked("a.tbox", "old", &[("1.txt", "one")]);
    let access = |password: &str| Access {
        passwords: vec![Password::new(password)],
        ask: Ask::Never,
        ..Access::default()
    };
    let try_open = |file: &Path, password: &str| {
        let request = TestRequest {
            archives: vec![file.to_path_buf()],
            access: access(password),
            ..TestRequest::default()
        };
        code(&place.app.test(&request, &Control::silent()))
    };
    for (new, name, opens_with) in [
        (NewPassword::Keep, "kept.tbox", Some("old")),
        (
            NewPassword::Set(Password::new("new")),
            "changed.tbox",
            Some("new"),
        ),
        (NewPassword::Remove, "removed.tbox", None),
    ] {
        let output = place.path(name);
        let request = ConvertRequest {
            access: access("old"),
            password: new,
            ..convert(&archive, Target::File(output.clone()))
        };
        let report = place.app.convert(&request, &Control::silent());
        assert_eq!(code(&report), None, "{name}");
        let done = report.items[0].result.as_ref().unwrap();
        assert_eq!((done.files, done.encrypted), (1, opens_with.is_some()));
        match opens_with {
            Some(password) => {
                assert_eq!(try_open(&output, password), None, "{name}");
                assert_eq!(try_open(&output, "x"), Some(ErrorCode::WrongPassword));
            }
            None => assert_eq!(try_open(&output, "whatever"), None),
        }
    }
    // In its own place: that is how a password is changed.
    let request = ConvertRequest {
        access: access("old"),
        password: NewPassword::Set(Password::new("new")),
        conflicts: ConflictPolicy::Overwrite,
        ..convert(&archive, Target::File(archive.clone()))
    };
    assert_eq!(code(&place.app.convert(&request, &Control::silent())), None);
    assert_eq!(try_open(&archive, "new"), None);
}

#[test]
fn splitting_and_joining() {
    let place = Place::new();
    let content = babydeer_core::testing::Rng(1).bytes(200_000);
    place.write("data.bin", &content);
    let whole = place.path("whole.tbox");
    let request = CreateRequest {
        inputs: vec![place.path("data.bin")],
        output: Some(whole.clone()),
        options: options(),
        ..CreateRequest::default()
    };
    place.app.create(&request, &Control::silent());
    let mut split = convert(&whole, Target::Folder(place.path("parts")));
    split.options.format = String::new();
    split.options.volume_size = Some(65_536);
    let report = place.app.convert(&split, &Control::silent());
    assert_eq!(code(&report), None);
    let parts = report.outputs();
    assert_eq!(parts.len(), 4);
    let mut join = convert(&parts[0], Target::Beside);
    join.options.trash_source = true;
    let report = place.app.convert(&join, &Control::silent());
    assert_eq!(code(&report), None);
    assert_eq!(
        place.files("parts"),
        ["whole.tbox"],
        "the parts are in the trash"
    );
    assert_eq!(
        fs::read(place.path("parts/whole.tbox")).unwrap(),
        fs::read(whole).unwrap()
    );
}

#[test]
fn repairing_rescues_what_is_intact() {
    let place = Place::new();
    let files = [
        ("1.txt", "first content"),
        ("2.txt", "second content"),
        ("3.txt", "third"),
    ];
    let archive = place.archive("a.tbox", &files);
    let repair = |archive: &Path| {
        let request = RepairRequest {
            archive: archive.to_path_buf(),
            conflicts: ConflictPolicy::Rename,
            ..RepairRequest::default()
        };
        place.app.repair(&request, &Control::silent())
    };
    let report = repair(&archive);
    let done = report.items[0].result.as_ref().unwrap();
    assert!(done.sound && done.outputs.is_empty());

    let mut bytes = fs::read(&archive).unwrap();
    let at = bytes
        .windows(14)
        .position(|w| w == b"second content")
        .unwrap();
    bytes[at] ^= 1;
    bytes.truncate(bytes.len() - 2);
    let damaged = place.write("damaged.tbox", bytes);
    let report = repair(&damaged);
    assert_eq!(code(&report), Some(ErrorCode::PartialFailure));
    let done = report.items[0].result.as_ref().unwrap();
    assert_eq!(done.outputs, [place.path("damaged.repair.tbox")]);
    assert_eq!(done.files, 1);
    assert_eq!(contents(&place, &done.outputs[0]), ["1.txt"]);

    let hopeless = place.write("hopeless.tbox", &fs::read(&archive).unwrap()[..20]);
    let report = repair(&hopeless);
    assert!(report.error().is_some());
    assert!(!place.path("hopeless.repair.tbox").exists());
}

#[test]
fn checksums_of_files_folders_and_entries() {
    let place = Place::new();
    place.write("d/a.txt", "abc");
    place.write("d/e/b.txt", "abc");
    let request = HashRequest {
        files: vec![place.path("d")],
        algorithms: vec![Algorithm::Crc32],
        ..HashRequest::default()
    };
    let report = place.app.hash(&request, &Control::silent());
    let sums = &report.items[0].result.as_ref().unwrap().sums;
    assert_eq!(sums.len(), 2);
    assert!(sums.iter().all(|s| s.value == "352441c2"));

    let archive = place.archive("a.tbox", &[("x/y", "abc"), ("z", "")]);
    let request = HashRequest {
        files: vec![archive],
        entries: Some(Filter::entries(["x"])),
        ..request
    };
    let report = place.app.hash(&request, &Control::silent());
    let sums = &report.items[0].result.as_ref().unwrap().sums;
    assert_eq!(
        (sums[0].path.as_str(), sums[0].value.as_str()),
        ("x/y", "352441c2")
    );

    let list = "352441c2  a.txt\n00000000  e/b.txt\n352441c2  missing\n";
    let lines = parse_sums(list, None).unwrap();
    let report = place
        .app
        .check_sums(&lines, &place.path("d"), &Control::silent());
    let checked = |i: usize| report.items[i].result.as_ref();
    let good = checked(0).unwrap();
    assert_eq!(
        (good.sum.value.as_str(), good.failures.len()),
        ("352441c2", 0)
    );
    // Whoever compares by eye wants to see what the file has.
    let bad = checked(1).unwrap();
    assert_eq!(bad.sum.value, "352441c2");
    assert_eq!(bad.failures[0].code, "checksum_mismatch");
    let missing = checked(2).unwrap_err();
    assert_eq!(missing.code(), ErrorCode::NotFound);
    assert_eq!(code(&report), Some(ErrorCode::PartialFailure));
}

#[test]
fn searching_in_files_and_names() {
    let place = Place::new();
    let korean = "첫 줄\n아기사슴은 압축 프로그램입니다\n";
    let legacy = b"\xc3\xb9 \xc1\xd9\n\xbe\xc6\xb1\xe2\xbb\xe7\xbd\xbf\n";
    let entries: [(&str, EntryKind, &[u8]); 4] = [
        ("utf8.txt", FILE, korean.as_bytes()),
        ("cp949.txt", FILE, legacy),
        ("binary.bin", FILE, b"\0\x01\x02\x03\xff\xfe\0\0"),
        ("아기사슴.txt", FILE, b"nothing"),
    ];
    let archive = place.write("a.tbox", TestBox::build(&entries));
    let request = SearchFilesRequest {
        archive,
        text: "아기사슴".into(),
        ..SearchFilesRequest::default()
    };
    let report = place.app.search(&request, &Control::silent());
    let found = report.items[0].result.as_ref().unwrap();
    let hits: Vec<_> = found
        .hits
        .iter()
        .map(|h| (h.entry.as_str(), h.line))
        .collect();
    assert_eq!(hits, [("utf8.txt", Some(2)), ("cp949.txt", Some(2))]);
    assert_eq!((found.files, found.skipped, found.truncated), (3, 1, false));

    let names = SearchFilesRequest {
        names: true,
        ..request.clone()
    };
    let report = place.app.search(&names, &Control::silent());
    assert_eq!(
        report.items[0].result.as_ref().unwrap().hits[0].entry,
        "아기사슴.txt"
    );
    let limited = SearchFilesRequest {
        limit: 1,
        ..request.clone()
    };
    let report = place.app.search(&limited, &Control::silent());
    let found = report.items[0].result.as_ref().unwrap();
    assert_eq!((found.hits.len(), found.truncated), (1, true));
    let bad = SearchFilesRequest {
        text: "(".into(),
        regex: true,
        ..request
    };
    let report = place.app.search(&bad, &Control::silent());
    assert_eq!(code(&report), Some(ErrorCode::InvalidArgument));
}

#[test]
fn cancelling_leaves_nothing_behind() {
    let place = Place::new();
    let archive = place.archive("a.tbox", &[("1", "one"), ("2", "two")]);
    let control = Control::silent();
    control.cancel.cancel();
    let report = place
        .app
        .extract(&extract(&[&archive], place.path("out")), &control);
    assert_eq!(code(&report), Some(ErrorCode::Cancelled));
    assert!(place.files("out").is_empty());
}
