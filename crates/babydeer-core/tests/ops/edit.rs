//! Changing an archive never loses anything without saying so.

use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    sync::{Arc, Mutex},
    time::Instant,
};

use babydeer_core::{
    Ctx, EntryKind, ErrorCode, Limits, Password,
    engine::Archive,
    format::{Input, OpenOptions},
    ops::{CreateReport, CreateRequest, EditRequest, SetAside},
    password::{PasswordRequest, Passwords},
    reader::Selection,
    testing::TestBox,
    writer::CreateOptions,
};

use crate::{
    DIR, FILE, PATIENCE, content, content_of, encrypt_with, engine,
    fake::{Fake, MAGIC, SECRET, UNREADABLE},
    files, hardlink, once_counted, open, store, tree, warning_codes, with_password,
};

fn edit(path: &Path, request: &EditRequest) -> babydeer_core::Result<CreateReport> {
    edit_with(path, request, &OpenOptions::default(), &Ctx::default())
}

fn edit_with(
    path: &Path,
    request: &EditRequest,
    options: &OpenOptions,
    ctx: &Ctx,
) -> babydeer_core::Result<CreateReport> {
    engine().edit(open(path, options), request, ctx)
}

fn index_of(path: &Path, name: &str) -> usize {
    let archive = open(path, &OpenOptions::default());
    let mut entries = archive.entries().iter();
    entries.find(|e| e.path == name).unwrap().index
}

#[test]
fn a_replacement_that_cannot_be_read_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = store(
        dir.path().join("a.tbox"),
        &[("doc.txt", FILE, b"old"), ("other", FILE, b"x")],
    );
    let before = fs::read(&path).unwrap();
    let add = files(&dir.path().join("in"), &[("doc.txt", "new")]);
    let request = EditRequest {
        add: add.clone(),
        ..EditRequest::default()
    };
    let ctx = once_counted(move || fs::remove_file(&add[0]).unwrap());
    let e = edit_with(&path, &request, &OpenOptions::default(), &ctx).unwrap_err();
    assert_eq!(e.code(), ErrorCode::NotFound);
    assert!(e.path().unwrap().ends_with("in/doc.txt"), "{e:?}");
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2, "leftovers");
}

#[test]
fn a_new_file_that_cannot_be_read_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let path = store(dir.path().join("a.tbox"), &[("old", FILE, b"old")]);
    let add = files(&dir.path().join("in"), &[("1.txt", "1"), ("2.txt", "2")]);
    let request = EditRequest {
        add: add.clone(),
        ..EditRequest::default()
    };
    let gone = add[0].clone();
    let ctx = once_counted(move || fs::remove_file(gone).unwrap());
    let report = edit_with(&path, &request, &OpenOptions::default(), &ctx).unwrap();
    assert_eq!(report.unreadable.len(), 1);
    assert_eq!(report.unreadable[0].path, add[0]);
    assert_eq!(content_of(&path), tree(&[("old", "old"), ("2.txt", "2")]));
}

#[test]
fn problems_while_writing_count_as_well() {
    // The writer finds out only later that it cannot read its input.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.fake");
    fs::write(&path, MAGIC).unwrap();
    let broken = std::str::from_utf8(UNREADABLE).unwrap();
    let add = files(&dir.path().join("in"), &[("doc.txt", broken), ("b", "b")]);
    let run = |old: &str| {
        let fake = Fake::new(&[(old, FILE, b"old")]);
        let engine = fake.engine();
        let archive = engine
            .open(&path, &OpenOptions::default(), &Ctx::default())
            .unwrap();
        let request = EditRequest {
            add: add.clone(),
            ..EditRequest::default()
        };
        engine.edit(archive, &request, &Ctx::default())
    };
    let e = run("doc.txt").unwrap_err();
    assert_eq!(e.code(), ErrorCode::Io);
    assert_eq!(fs::read(&path).unwrap(), MAGIC, "the only version is gone");

    let report = run("something else").unwrap();
    assert_eq!(report.unreadable.len(), 1);
    assert_eq!(report.unreadable[0].path, add[0]);
    assert_eq!(report.unreadable[0].code, ErrorCode::Io);
    assert_ne!(fs::read(&path).unwrap(), MAGIC);
}

#[test]
fn links_keep_their_content_when_their_target_goes() {
    let entries = [
        ("a", FILE, &b"original"[..]),
        ("b", hardlink("a"), b""),
        ("c", hardlink("b"), b""),
    ];
    let dir = tempfile::tempdir().unwrap();
    let add = files(&dir.path().join("in"), &[("a", "new")]);
    let delete = EditRequest {
        delete: [0].into(),
        ..EditRequest::default()
    };
    let replace = EditRequest {
        add,
        ..EditRequest::default()
    };
    let rename = EditRequest {
        rename: [(0, "z".to_owned())].into(),
        ..EditRequest::default()
    };
    for (request, expected) in [
        (delete, vec![("b", "original"), ("c", "original")]),
        (
            replace,
            vec![("a", "new"), ("b", "original"), ("c", "original")],
        ),
        (
            rename,
            vec![("z", "original"), ("b", "original"), ("c", "original")],
        ),
    ] {
        let path = store(dir.path().join("a.tbox"), &entries);
        edit(&path, &request).unwrap();
        assert_eq!(content_of(&path), tree(&expected));
    }
}

#[test]
fn names_that_are_taken_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let entries = [
        ("a.txt", FILE, &b"a"[..]),
        ("b.txt", FILE, b"b"),
        ("docs", DIR, b""),
        ("docs/x.txt", FILE, b"x"),
        // A folder without an entry of its own.
        ("sub/y.txt", FILE, b"y"),
    ];
    let input = dir.path().join("in");
    let named = |name: &str| files(&input, &[(name, "new")]);
    let folder_named = |name: &str| {
        files(&input.join("folder"), &[(&format!("{name}/inside"), "new")]);
        vec![input.join("folder").join(name)]
    };
    let rename = |pairs: &[(usize, &str)]| EditRequest {
        rename: pairs.iter().map(|(i, new)| (*i, (*new).into())).collect(),
        ..EditRequest::default()
    };
    let add = |add| EditRequest {
        add,
        ..EditRequest::default()
    };
    let new_folder = |name: &str| EditRequest {
        new_folders: vec![name.into()],
        ..EditRequest::default()
    };
    let refused = [
        ("rename to an existing name", rename(&[(0, "b.txt")])),
        ("one name for two", rename(&[(0, "c.txt"), (1, "c.txt")])),
        (
            "rename to the name of a new file",
            EditRequest {
                add: named("n.txt"),
                ..rename(&[(0, "n.txt")])
            },
        ),
        ("a file next to a folder", add(named("docs"))),
        ("a file next to a folder without entry", add(named("sub"))),
        ("a folder next to a file", add(folder_named("a.txt"))),
        ("move into a file", rename(&[(1, "a.txt/b.txt")])),
        (
            "move into itself",
            rename(&[(0, "a.txt/a.txt/x"), (1, "a.txt/a.txt")]),
        ),
        ("a folder named like a file", new_folder("a.txt")),
        ("a folder in a file", new_folder("a.txt/inner")),
        ("folder over file", rename(&[(2, "a.txt")])),
    ];
    for (what, request) in refused {
        let path = store(dir.path().join("a.tbox"), &entries);
        let before = fs::read(&path).unwrap();
        match edit(&path, &request) {
            Err(e) => assert_eq!(e.code(), ErrorCode::AlreadyExists, "{what}: {e:?}"),
            Ok(_) => panic!("{what}: became {:?}", content_of(&path)),
        }
        assert_eq!(fs::read(&path).unwrap(), before, "{what}");
    }

    let swapped = rename(&[(0, "b.txt"), (1, "a.txt")]);
    let moved_aside = EditRequest {
        add: named("a.txt"),
        ..rename(&[(0, "old.txt")])
    };
    let exists = new_folder("docs");
    for (request, name, expected) in [
        (swapped, "a.txt", "b"),
        (moved_aside, "a.txt", "new"),
        (exists, "docs", "<folder>"),
    ] {
        let path = store(dir.path().join("a.tbox"), &entries);
        edit(&path, &request).unwrap();
        assert_eq!(content_of(&path)[name], expected);
    }
}

#[test]
fn duplicates_that_were_there_before_are_no_obstacle() {
    let dir = tempfile::tempdir().unwrap();
    let path = store(
        dir.path().join("a.tbox"),
        &[
            ("a", FILE, b"first"),
            ("a", FILE, b"second"),
            ("b", FILE, b"b"),
        ],
    );
    let request = EditRequest {
        delete: [2].into(),
        ..EditRequest::default()
    };
    edit(&path, &request).unwrap();
    let archive = open(&path, &OpenOptions::default());
    assert_eq!(archive.entries().len(), 2);
    assert_eq!(content_of(&path), tree(&[("a", "second")]));
}

#[test]
fn a_file_given_twice_does_not_replace_something_else() {
    let dir = tempfile::tempdir().unwrap();
    let entries = [("a.txt", FILE, &b"old"[..]), ("a (2).txt", FILE, b"mine")];
    let path = store(dir.path().join("a.tbox"), &entries);
    let request = EditRequest {
        add: files(dir.path(), &[("x/a.txt", "one"), ("y/a.txt", "two")]),
        ..EditRequest::default()
    };
    edit(&path, &request).unwrap();
    assert_eq!(
        content_of(&path),
        tree(&[
            ("a.txt", "one"),
            ("a (2).txt", "mine"),
            ("a (3).txt", "two")
        ])
    );
}

/// Some programs look for certain files at the beginning of an archive.
#[test]
fn a_new_version_of_a_file_takes_the_place_of_the_old_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.fake");
    let input = dir.path().join("in");
    let mut add = files(&input, &[("b", "2"), ("a new one", "4")]);
    // The file it is a link to comes later now.
    add.push(input.join("d"));
    fs::hard_link(&add[1], &add[2]).unwrap();
    for raw in [false, true] {
        fs::write(&path, MAGIC).unwrap();
        let mut fake = Fake::new(&[
            ("a", FILE, b"a"),
            ("b", FILE, b"b"),
            ("c", FILE, b"raw 2"),
            ("d", FILE, b"d"),
        ]);
        fake.raw = raw;
        fake.caps.hardlinks = true;
        fake.entries[1].meta.comment = Some("note".into());
        let engine = fake.engine();
        let options = OpenOptions::default();
        let archive = engine.open(&path, &options, &Ctx::default()).unwrap();
        let request = EditRequest {
            delete: [0].into(),
            add: add.clone(),
            new_folders: vec!["folder".into()],
            ..EditRequest::default()
        };
        engine.edit(archive, &request, &Ctx::default()).unwrap();
        let written = fake.written_text();
        let expected = [
            ("b", "2"),
            ("c", "raw 2"),
            ("d", "4"),
            ("folder", ""),
            ("a new one", "4"),
        ];
        let expected = expected.map(|(name, text)| (name.to_owned(), text.to_owned()));
        assert_eq!(written, expected, "raw: {raw}");
        assert_eq!(fake.written()[0].meta.comment.as_deref(), Some("note"));
    }
}

#[test]
fn folders_take_their_content_along() {
    let dir = tempfile::tempdir().unwrap();
    let entries = [
        ("a", DIR, &b""[..]),
        ("a/b", DIR, b""),
        ("a/b/1", FILE, b"1"),
        ("a/2", FILE, b"2"),
        ("a/3", FILE, b"3"),
        ("ab", FILE, b"ab"),
    ];
    let run = |request: &EditRequest| {
        let path = store(dir.path().join("a.tbox"), &entries);
        edit(&path, request).unwrap();
        content_of(&path)
    };
    // The innermost folder decides.
    let nested = run(&EditRequest {
        rename: [
            (0, "x".to_owned()),
            (1, "y/b".to_owned()),
            (4, "three".to_owned()),
        ]
        .into(),
        ..EditRequest::default()
    });
    let folder = "<folder>";
    assert_eq!(
        nested,
        tree(&[
            ("x", folder),
            ("x/2", "2"),
            ("y/b", folder),
            ("y/b/1", "1"),
            ("three", "3"),
            ("ab", "ab"),
        ])
    );
    // What was moved out of a folder does not go down with it.
    let rescued = run(&EditRequest {
        delete: [0].into(),
        rename: [(1, "b".to_owned()), (3, "2".to_owned())].into(),
        ..EditRequest::default()
    });
    assert_eq!(
        rescued,
        tree(&[("b", folder), ("b/1", "1"), ("2", "2"), ("ab", "ab")])
    );
}

/// An archive whose end is missing.
fn damaged(path: std::path::PathBuf) -> std::path::PathBuf {
    let mut data = TestBox::build(&[
        ("a", FILE, b"first"),
        ("b", FILE, b"second"),
        ("c", FILE, b"third"),
    ]);
    data.truncate(data.len() - 2);
    fs::write(&path, data).unwrap();
    path
}

#[test]
fn a_damaged_archive_is_not_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let path = damaged(dir.path().join("a.tbox"));
    let before = fs::read(&path).unwrap();
    let lenient = OpenOptions {
        lenient: true,
        ..OpenOptions::default()
    };
    let ctx = Ctx::default();
    let mut request = EditRequest {
        new_folders: vec!["new".into()],
        ..EditRequest::default()
    };
    let e = edit_with(&path, &request, &lenient, &ctx).unwrap_err();
    assert_eq!(e.code(), ErrorCode::UnsupportedOperation);
    // Neither when it is given as the output.
    request.output = Some(path.clone());
    request.overwrite = true;
    let e = edit_with(&path, &request, &lenient, &ctx).unwrap_err();
    assert_eq!(e.code(), ErrorCode::UnsupportedOperation);
    assert_eq!(fs::read(&path).unwrap(), before);

    let output = dir.path().join("b.tbox");
    request.output = Some(output.clone());
    edit_with(&path, &request, &lenient, &ctx).unwrap();
    assert_eq!(warning_codes(&ctx), ["incomplete_source"]);
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(
        content_of(&output),
        tree(&[("a", "first"), ("b", "second"), ("new", "<folder>")])
    );
}

#[test]
fn an_archive_that_someone_else_has_changed_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = store(
        dir.path().join("a.tbox"),
        &[("junk", FILE, b"junk"), ("important", FILE, b"important")],
    );
    let archive = open(&path, &OpenOptions::default());
    // A synchronisation program brings another version.
    fs::remove_file(&path).unwrap();
    store(
        path.clone(),
        &[("important", FILE, b"new version"), ("junk", FILE, b"junk")],
    );
    let request = EditRequest {
        delete: [0].into(),
        ..EditRequest::default()
    };
    let result = engine().edit(archive, &request, &Ctx::default());
    assert_eq!(result.unwrap_err().code(), ErrorCode::AlreadyExists);
    assert_eq!(
        content_of(&path),
        tree(&[("important", "new version"), ("junk", "junk")])
    );
}

#[cfg(unix)]
#[test]
fn a_link_to_an_archive_stays_a_link() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("real")).unwrap();
    let real = store(dir.path().join("real/a.tbox"), &[("a", FILE, b"a")]);
    let link = dir.path().join("link.tbox");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let request = EditRequest {
        rename: [(0, "b".to_owned())].into(),
        ..EditRequest::default()
    };
    let report = edit(&link, &request).unwrap();
    assert_eq!(report.summary.files, std::slice::from_ref(&link));
    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    assert_eq!(content_of(&real), tree(&[("b", "a")]));
}

#[test]
fn a_read_only_archive_can_only_be_edited_into_another_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = store(dir.path().join("a.tbox"), &[("a", FILE, b"data")]);
    let before = fs::read(&path).unwrap();
    let original = fs::metadata(&path).unwrap().permissions();
    let mut read_only = original.clone();
    read_only.set_readonly(true);
    let request = EditRequest {
        rename: [(0, "b".to_owned())].into(),
        ..EditRequest::default()
    };
    // It may even become read-only while the new archive is being written.
    let file = path.clone();
    let ctx = once_counted(move || fs::set_permissions(file, read_only).unwrap());
    let error = edit_with(&path, &request, &OpenOptions::default(), &ctx).unwrap_err();
    assert_eq!(error.code(), ErrorCode::PermissionDenied);
    let error = edit(&path, &request).unwrap_err();
    assert_eq!(error.code(), ErrorCode::PermissionDenied);
    let output = dir.path().join("copy.tbox");
    let request = EditRequest {
        output: Some(output.clone()),
        ..request
    };
    edit(&path, &request).unwrap();
    assert_eq!(content_of(&output), tree(&[("b", "data")]));
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(fs::metadata(&path).unwrap().permissions().readonly());
    fs::set_permissions(path, original).unwrap();
}

#[cfg(unix)]
#[test]
fn the_new_version_has_the_permissions_of_the_old_one() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = store(dir.path().join("a.tbox"), &[("a", FILE, b"a")]);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let request = EditRequest {
        rename: [(0, "b".to_owned())].into(),
        ..EditRequest::default()
    };
    edit(&path, &request).unwrap();
    let mode = fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

/// Notes the permissions of the files that are being written.
#[cfg(unix)]
struct Permissions(std::path::PathBuf, Mutex<Vec<u32>>);

#[cfg(unix)]
impl babydeer_core::Observer for Permissions {
    fn entry_finished(&self, _: &str, _: Result<(), &babydeer_core::Error>) {
        use std::os::unix::fs::PermissionsExt;
        for item in fs::read_dir(&self.0).unwrap().map(Result::unwrap) {
            if item.file_name().to_string_lossy().starts_with(".babydeer-") {
                let mode = item.metadata().unwrap().permissions().mode();
                self.1.lock().unwrap().push(mode & 0o777);
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn nobody_else_reads_a_private_archive_while_it_is_written() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = store(dir.path().join("a.tbox"), &[("a", FILE, b"a")]);
    let add = files(&dir.path().join("in"), &[("b", "b")]);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    let modes = || Arc::new(Permissions(dir.path().to_owned(), Mutex::default()));
    let check = |seen: &Permissions| {
        let seen = seen.1.lock().unwrap();
        assert!(!seen.is_empty() && seen.iter().all(|mode| *mode == 0o600));
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
    };

    let request = EditRequest {
        add: add.clone(),
        ..EditRequest::default()
    };
    let seen = modes();
    let ctx = Ctx::builder().observer(seen.clone()).build();
    edit_with(&path, &request, &OpenOptions::default(), &ctx).unwrap();
    check(&seen);

    let request = CreateRequest {
        output: path.clone(),
        inputs: add,
        overwrite: true,
        ..CreateRequest::default()
    };
    let seen = modes();
    let ctx = Ctx::builder().observer(seen.clone()).build();
    engine().create_from_files(&request, &ctx).unwrap();
    check(&seen);
}

#[test]
fn the_new_version_is_kept_if_the_old_one_has_gone_already() {
    let dir = tempfile::tempdir().unwrap();
    let path = store(dir.path().join("a.tbox"), &[("a", FILE, b"a")]);
    let trash = dir.path().join("trash");
    let to = trash.clone();
    let request = EditRequest {
        rename: [(0, "b".to_owned())].into(),
        set_aside: Some(SetAside(Arc::new(move |old| {
            fs::rename(old, &to).unwrap();
            // Another program is faster.
            fs::write(old, "other").unwrap();
            Ok(())
        }))),
        ..EditRequest::default()
    };
    let e = edit(&path, &request).unwrap_err();
    assert_eq!(e.code(), ErrorCode::AlreadyExists);
    assert_eq!(fs::read(&path).unwrap(), b"other");
    assert_eq!(content_of(&trash), tree(&[("a", "a")]));
    let mut left = fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().path());
    let left = left.find(|p| p.extension().is_some_and(|e| e == "tmp"));
    let left = left.expect("the new version is gone");
    // Windows has several ways to write the folder.
    let name = left.file_name().unwrap().to_string_lossy();
    assert!(e.message().contains(&*name), "{e}");
    assert_eq!(content_of(&left), tree(&[("b", "a")]));
}

/// An archive with readable names in which `old.txt` is encrypted.
fn encrypted(dir: &Path, password: &str) -> std::path::PathBuf {
    let path = dir.join("a.tbox");
    let request = CreateRequest {
        output: path.clone(),
        inputs: files(dir, &[("old/old.txt", "old"), ("old/other.txt", "other")]),
        options: encrypt_with(password),
        overwrite: true,
        ..CreateRequest::default()
    };
    engine()
        .create_from_files(&request, &Ctx::default())
        .unwrap();
    path
}

fn passwords(passwords: Passwords) -> OpenOptions {
    OpenOptions {
        passwords: Arc::new(passwords),
        ..OpenOptions::default()
    }
}

#[test]
fn files_added_to_an_encrypted_archive_get_its_password() {
    let dir = tempfile::tempdir().unwrap();
    let saved = || ["other", "right"].map(Password::new).to_vec();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let answer = {
        let asked = Arc::clone(&asked);
        move |request: &PasswordRequest<'_>| {
            asked.lock().unwrap().push(request.attempt);
            Some(Password::new("right"))
        }
    };
    let request = EditRequest {
        add: files(dir.path(), &[("new.txt", "new")]),
        ..EditRequest::default()
    };
    let with_options = |password| EditRequest {
        options: encrypt_with(password),
        ..request.clone()
    };
    let refused = [
        (&request, Passwords::none(), ErrorCode::PasswordRequired),
        (
            &request,
            Passwords::new([Password::new("wrong")]),
            ErrorCode::WrongPassword,
        ),
        // It would need two passwords from now on.
        (
            &with_options("another"),
            Passwords::new([Password::new("right")]),
            ErrorCode::WrongPassword,
        ),
        (
            &with_options("another"),
            Passwords::none(),
            ErrorCode::WrongPassword,
        ),
    ];
    for (request, known, code) in refused {
        let path = encrypted(dir.path(), "right");
        let before = fs::read(&path).unwrap();
        let what = format!("{:?} {known:?}", request.options.password);
        let e = edit_with(&path, request, &passwords(known), &Ctx::default()).unwrap_err();
        assert_eq!(e.code(), code, "{what}: {e:?}");
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    let accepted = [
        (&request, Passwords::new([Password::new("right")])),
        (&request, Passwords::none().with_saved(saved)),
        (&request, Passwords::none().with_provider(Arc::new(answer))),
        // The user may as well type it in with the new files.
        (&with_options("right"), Passwords::none()),
    ];
    for (request, known) in accepted {
        let path = encrypted(dir.path(), "right");
        let what = format!("{known:?}");
        let ctx = Ctx::default();
        edit_with(&path, request, &passwords(known), &ctx).unwrap();
        let mut archive = open(&path, &with_password("right"));
        assert!(archive.entries().iter().all(|e| e.encrypted), "{what}");
        assert_eq!(
            content(&mut archive),
            tree(&[
                ("old.txt", "old"),
                ("other.txt", "other"),
                ("new.txt", "new")
            ])
        );
    }
    assert_eq!(*asked.lock().unwrap(), [0]);
}

#[test]
fn renaming_in_an_encrypted_archive_needs_no_password() {
    let dir = tempfile::tempdir().unwrap();
    let path = encrypted(dir.path(), "right");
    let request = EditRequest {
        rename: [(index_of(&path, "old.txt"), "new.txt".to_owned())].into(),
        delete: [index_of(&path, "other.txt")].into(),
        ..EditRequest::default()
    };
    edit(&path, &request).unwrap();
    let mut archive = open(&path, &with_password("right"));
    assert!(archive.entries().iter().all(|e| e.encrypted));
    assert_eq!(content(&mut archive), tree(&[("new.txt", "old")]));
}

#[test]
fn what_is_packed_anew_is_encrypted_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.fake");
    let fake = Fake::new(&[("a", FILE, b"a"), ("b", FILE, b"b")]).encrypted();
    let engine = fake.engine();
    let request = EditRequest {
        delete: [1].into(),
        ..EditRequest::default()
    };
    let run = |open: &OpenOptions| {
        fs::write(&path, MAGIC).unwrap();
        let archive = engine.open(&path, open, &Ctx::default()).unwrap();
        engine.edit(archive, &request, &Ctx::default())
    };
    let e = run(&OpenOptions::default()).unwrap_err();
    assert_eq!(e.code(), ErrorCode::PasswordRequired);
    assert_eq!(fs::read(&path).unwrap(), MAGIC);

    fake.log.created.lock().unwrap().clear();
    let saved = || ["other", SECRET].map(Password::new).to_vec();
    run(&passwords(Passwords::none().with_saved(saved))).unwrap();
    let password = fake.options().password;
    assert_eq!(password.unwrap().as_str(), SECRET);
}

#[test]
fn hidden_names_stay_hidden() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.tbox");
    let request = CreateRequest {
        output: path.clone(),
        inputs: files(dir.path(), &[("in/old.txt", "old")]),
        options: CreateOptions {
            encrypt_names: true,
            ..encrypt_with("right")
        },
        ..CreateRequest::default()
    };
    engine()
        .create_from_files(&request, &Ctx::default())
        .unwrap();
    let request = EditRequest {
        rename: [(0, "new.txt".to_owned())].into(),
        ..EditRequest::default()
    };
    let options = with_password("right");
    edit_with(&path, &request, &options, &Ctx::default()).unwrap();
    let e = engine()
        .open(&path, &OpenOptions::default(), &Ctx::default())
        .unwrap_err();
    assert_eq!(e.code(), ErrorCode::PasswordRequired);
    let mut archive = open(&path, &with_password("right"));
    assert!(archive.info().names_encrypted);
    assert_eq!(content(&mut archive), tree(&[("new.txt", "old")]));
}

#[test]
fn a_comment_that_cannot_be_written_is_dropped_with_a_warning() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.fake");
    fs::write(&path, MAGIC).unwrap();
    let mut fake = Fake::new(&[("a", FILE, b"a"), ("b", FILE, b"b")]);
    fake.info.comment = Some("hello".into());
    let engine = fake.engine();
    let options = OpenOptions::default();
    let archive = engine.open(&path, &options, &Ctx::default()).unwrap();
    let request = EditRequest {
        delete: [0].into(),
        ..EditRequest::default()
    };
    let ctx = Ctx::default();
    engine.edit(archive, &request, &ctx).unwrap();
    assert_eq!(warning_codes(&ctx), ["comment_dropped"]);
    assert_eq!(fake.options().comment, None);
}

#[test]
fn comments_are_kept_replaced_or_removed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.tbox");
    let request = CreateRequest {
        output: path.clone(),
        inputs: files(dir.path(), &[("in/a.txt", "a")]),
        options: CreateOptions {
            comment: Some("old".into()),
            ..CreateOptions::default()
        },
        ..CreateRequest::default()
    };
    engine()
        .create_from_files(&request, &Ctx::default())
        .unwrap();
    for (comment, expected) in [
        (None, Some("old")),
        (Some("new"), Some("new")),
        (Some(""), None),
    ] {
        let request = EditRequest {
            options: CreateOptions {
                comment: comment.map(str::to_owned),
                ..CreateOptions::default()
            },
            ..EditRequest::default()
        };
        edit(&path, &request).unwrap();
        let comment = open(&path, &OpenOptions::default()).info().comment;
        assert_eq!(comment.as_deref(), expected);
    }
}

#[test]
fn limits_apply_to_what_is_packed_anew() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.fake");
    fs::write(&path, MAGIC).unwrap();
    let big = vec![b'x'; 100_000];
    let fake = Fake::new(&[("a", FILE, &big), ("b", FILE, &big), ("c", FILE, b"c")]);
    let engine = fake.engine();
    let options = OpenOptions::default();
    let archive = engine.open(&path, &options, &Ctx::default()).unwrap();
    let limits = Limits {
        max_total_bytes: Some(150_000),
        ..Limits::default()
    };
    let ctx = Ctx::builder().limits(limits).build();
    let request = EditRequest {
        delete: [2].into(),
        ..EditRequest::default()
    };
    let e = engine.edit(archive, &request, &ctx).unwrap_err();
    assert_eq!(e.code(), ErrorCode::LimitExceeded);
    assert_eq!(fs::read(&path).unwrap(), MAGIC);
}

#[test]
fn absurd_sizes_are_only_claims() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.fake");
    fs::write(&path, MAGIC).unwrap();
    let mut fake = Fake::with_sizes(&[u64::MAX - 5, u64::MAX - 5, 1]);
    fake.raw = true;
    let engine = fake.engine();
    let options = OpenOptions::default();
    let archive = engine.open(&path, &options, &Ctx::default()).unwrap();
    let request = EditRequest {
        delete: [2].into(),
        add: files(dir.path(), &[("in/new", "new")]),
        ..EditRequest::default()
    };
    engine.edit(archive, &request, &Ctx::default()).unwrap();
}

#[test]
fn an_edited_copy_leaves_the_original_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = store(dir.path().join("a.tbox"), &[("a", FILE, b"a")]);
    let output = dir.path().join("b.tbox");
    let request = EditRequest {
        rename: [(0, "b".to_owned())].into(),
        output: Some(output.clone()),
        ..EditRequest::default()
    };
    let report = edit(&path, &request).unwrap();
    assert_eq!(report.summary.files, std::slice::from_ref(&output));
    assert_eq!(content_of(&path), tree(&[("a", "a")]));
    assert_eq!(content_of(&output), tree(&[("b", "a")]));
    let e = edit(&path, &request).unwrap_err();
    assert_eq!(e.code(), ErrorCode::AlreadyExists);
}

#[test]
fn many_changes_take_no_longer_than_few() {
    const FOLDERS: usize = 20_000;
    let dir = tempfile::tempdir().unwrap();
    let names: Vec<(String, String)> = (0..FOLDERS)
        .map(|i| (format!("folder {i}"), format!("folder {i}/file")))
        .collect();
    let mut entries: Vec<(&str, EntryKind, &[u8])> = Vec::new();
    for (folder, file) in &names {
        entries.push((folder, DIR, b""));
        entries.push((file, FILE, b"x"));
    }
    let path = store(dir.path().join("a.tbox"), &entries);
    let rename: BTreeMap<usize, String> = (0..FOLDERS)
        .filter(|i| i % 2 == 0)
        .map(|i| (i * 2, format!("renamed {i}")))
        .collect();
    let request = EditRequest {
        rename,
        delete: (0..FOLDERS).filter(|i| i % 4 == 1).map(|i| i * 2).collect(),
        ..EditRequest::default()
    };
    let started = Instant::now();
    edit(&path, &request).unwrap();
    assert!(started.elapsed() < PATIENCE, "{:?}", started.elapsed());
    let archive: Archive = open(&path, &OpenOptions::default());
    assert_eq!(archive.entries().len(), FOLDERS * 2 - FOLDERS / 2);
    let moved = archive.entries().iter();
    let moved = moved.filter(|e| e.path.starts_with("renamed ") && e.path.ends_with("/file"));
    assert_eq!(moved.count(), FOLDERS / 2);
    let all = archive.with_children(&Selection::All);
    assert_eq!(all, Selection::All);
}

#[test]
fn only_whole_files_can_be_edited() {
    // The path may lead to a program or an archive around the one that is open.
    let dir = tempfile::tempdir().unwrap();
    let inner = TestBox::build(&[("a", FILE, b"a")]);
    let path = store(dir.path().join("outer.tbox"), &[("in.tbox", FILE, &inner)]);
    let before = fs::read(&path).unwrap();
    let input = Input {
        path: Some(path.clone()),
        ..Input::from_source(Arc::new(inner), "in.tbox")
    };
    let options = OpenOptions::default();
    let archive = engine()
        .open_input(input, &options, &Ctx::default())
        .unwrap();
    let request = EditRequest {
        rename: [(0, "b".to_owned())].into(),
        ..EditRequest::default()
    };
    let result = engine().edit(archive, &request, &Ctx::default());
    assert_eq!(result.unwrap_err().code(), ErrorCode::UnsupportedOperation);
    assert_eq!(fs::read(&path).unwrap(), before);
}
