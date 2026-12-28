//! Creating archives from files that do not always behave.

use std::{
    fs::{self, File},
    io::Write,
    path::Path,
    sync::Arc,
};

use babydeer_core::{
    Ctx, ErrorCode, Result,
    ops::{CreateReport, CreateRequest},
    writer::CreateOptions,
};

use crate::{
    content_of, engine,
    fake::{Data, Fake},
    files, once_counted, tree, warning_codes,
};

fn request(output: &Path, inputs: Vec<std::path::PathBuf>) -> CreateRequest {
    CreateRequest {
        output: output.to_path_buf(),
        inputs,
        overwrite: true,
        ..CreateRequest::default()
    }
}

fn create(fake: &Fake, dir: &Path, inputs: &[&str], ctx: &Ctx) -> Result<CreateReport> {
    let inputs = inputs.iter().map(|name| dir.join(name)).collect();
    let request = request(&dir.join("out.fake"), inputs);
    fake.engine().create_from_files(&request, ctx)
}

#[test]
fn all_files_that_are_missing_are_reported_with_their_paths() {
    let dir = tempfile::tempdir().unwrap();
    let inputs = files(
        dir.path(),
        &[
            ("good.txt", "good"),
            ("vanishes.txt", "going"),
            ("folder/bad.txt", "unreadable"),
        ],
    );
    // One is gone when its turn comes, the other one has a bad sector.
    let vanishing = inputs[1].clone();
    let ctx = once_counted(move || fs::remove_file(vanishing).unwrap());
    let fake = Fake::new(&[]);
    let names = ["good.txt", "vanishes.txt", "folder"];
    let report = create(&fake, dir.path(), &names, &ctx).unwrap();
    let unreadable = report.unreadable.iter();
    let unreadable: Vec<_> = unreadable.map(|u| (u.path.clone(), u.code)).collect();
    assert_eq!(
        unreadable,
        [
            (inputs[1].clone(), ErrorCode::NotFound),
            (inputs[2].clone(), ErrorCode::Io),
        ]
    );
    let written = fake.written().into_iter().map(|w| w.path);
    assert_eq!(written.collect::<Vec<_>>(), ["good.txt", "folder"]);
    assert_eq!((report.summary.entries, report.folders), (2, 1));
    assert_eq!(report.packed_files, 1);

    let progress = ctx.snapshot();
    assert_eq!(progress.total_entries, Some(4));
    assert_eq!(progress.done_entries, 4);
    assert_eq!(progress.total_bytes, Some(progress.done_bytes));
}

#[test]
fn an_archive_without_any_of_the_files_is_not_created() {
    let dir = tempfile::tempdir().unwrap();
    let inputs = files(dir.path(), &[("a.txt", "a"), ("b.txt", "b")]);
    let output = dir.path().join("out.tbox");
    let ctx = once_counted({
        let inputs = inputs.clone();
        move || {
            inputs
                .iter()
                .for_each(|path| fs::remove_file(path).unwrap())
        }
    });
    let request = request(&output, inputs.clone());
    let e = engine().create_from_files(&request, &ctx).unwrap_err();
    assert_eq!(e.code(), ErrorCode::NotFound);
    assert_eq!(e.path(), Some(&*inputs[0]));
    assert!(!output.exists());
}

/// What the writer got if `change` happens to the file "a" when it is about to
/// be read, and the warnings.
fn read_changing_file(
    fake: &Fake,
    change: impl Fn(&Path) + Send + Sync + 'static,
) -> (Vec<(String, String)>, CreateReport, Vec<&'static str>) {
    let dir = tempfile::tempdir().unwrap();
    files(dir.path(), &[("a", "0123456789"), ("b", "b")]);
    let mut fake = fake.clone();
    fake.log = Arc::default();
    let changing = dir.path().join("a");
    fake.before_reading = Arc::new(move |name| {
        if name == "a" {
            change(&changing);
        }
    });
    let ctx = Ctx::default();
    let report = create(&fake, dir.path(), &["a", "b"], &ctx).unwrap();
    (fake.written_text(), report, warning_codes(&ctx))
}

#[test]
fn a_file_that_changes_while_it_is_read_is_mentioned() {
    let grow = |path: &Path| {
        let mut file = File::options().append(true).open(path).unwrap();
        file.write_all(b"more").unwrap();
    };
    let shrink = |path: &Path| {
        let file = File::options().write(true).open(path).unwrap();
        file.set_len(4).unwrap();
    };
    let written = |a: &str| [("a", a), ("b", "b")].map(|(n, c)| (n.to_owned(), c.to_owned()));
    let mentioned = ["changed_while_reading"];

    let mut fake = Fake::new(&[]);
    let (content, report, warnings) = read_changing_file(&fake, grow);
    assert_eq!(content, written("0123456789more"));
    assert!(report.unreadable.is_empty());
    assert_eq!(warnings, mentioned);
    let (content, report, warnings) = read_changing_file(&fake, shrink);
    assert_eq!(content, written("0123"));
    assert!(report.unreadable.is_empty());
    assert_eq!(warnings, mentioned);

    // Some formats put the size in front of the data and have to stick to it.
    fake.reads_exactly = true;
    let (content, report, warnings) = read_changing_file(&fake, grow);
    assert_eq!(content, written("0123456789"));
    assert!(report.unreadable.is_empty());
    assert_eq!(warnings, mentioned);
    let (content, report, warnings) = read_changing_file(&fake, shrink);
    assert_eq!(content, written("")[1..]);
    assert_eq!(report.unreadable.len(), 1);
    assert_eq!(report.unreadable[0].code, ErrorCode::Io);
    assert!(warnings.is_empty(), "reported twice: {warnings:?}");
}

#[test]
fn what_happens_to_a_file_later_does_not_matter() {
    let dir = tempfile::tempdir().unwrap();
    files(dir.path(), &[("a", "0123456789"), ("b", "b"), ("c", "c")]);
    let mut fake = Fake::new(&[]);
    let done = dir.path().join("a");
    fake.before_reading = Arc::new(move |name| {
        if name == "b" {
            fs::write(&done, "something else").unwrap();
        }
    });
    let ctx = Ctx::default();
    create(&fake, dir.path(), &["a", "b", "c"], &ctx).unwrap();
    assert!(ctx.warnings().is_empty());
    // A change before its turn is no problem either: the file is read as it is
    // now.
    let next = dir.path().join("c");
    fake.log.written.lock().unwrap().clear();
    fake.before_reading = Arc::new(move |name| {
        if name == "b" {
            fs::write(&next, "new and longer").unwrap();
        }
    });
    create(&fake, dir.path(), &["b", "c"], &ctx).unwrap();
    assert!(ctx.warnings().is_empty());
    let written = fake.written().pop().unwrap();
    assert_eq!(
        written.data,
        Data::Plain(b"new and longer".into(), Some(14))
    );
}

#[cfg(unix)]
#[test]
fn a_format_without_links_gets_what_they_point_to() {
    let dir = tempfile::tempdir().unwrap();
    files(dir.path(), &[("in/a", "a"), ("elsewhere/b", "b")]);
    for (target, link) in [
        ("a", "to file"),
        ("../elsewhere", "to folder"),
        ("x", "broken"),
    ] {
        std::os::unix::fs::symlink(target, dir.path().join("in").join(link)).unwrap();
    }
    let mut fake = Fake::new(&[]);
    let ctx = Ctx::default();
    let report = create(&fake, dir.path(), &["in"], &ctx).unwrap();
    let names = |fake: &Fake| -> Vec<(String, bool)> {
        let written = fake.written();
        let names = written.iter().map(|w| {
            let is_link = matches!(w.meta.kind, babydeer_core::EntryKind::Symlink { .. });
            (w.path.clone(), is_link)
        });
        names.collect()
    };
    let expected = ["in", "in/a", "in/to file", "in/to folder", "in/to folder/b"];
    assert_eq!(names(&fake), expected.map(|name| (name.to_owned(), false)));
    let missing = report.unreadable.iter().map(|u| (&*u.path, u.code));
    let broken = dir.path().join("in/broken");
    assert!(missing.eq([(&*broken, ErrorCode::NotFound)]));
    assert!(ctx.warnings().is_empty());

    fake.caps.symlinks = true;
    fake.log.written.lock().unwrap().clear();
    create(&fake, dir.path(), &["in"], &ctx).unwrap();
    let links = names(&fake).into_iter().filter(|(_, is_link)| *is_link);
    assert!(
        links
            .map(|(name, _)| name)
            .eq(["in/broken", "in/to file", "in/to folder"])
    );
    assert!(ctx.warnings().is_empty());
}

#[test]
fn a_format_for_a_single_file_takes_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    files(dir.path(), &[("a", "a"), ("b", "b"), ("folder/c", "c")]);
    let mut fake = Fake::new(&[]);
    fake.caps.multiple_entries = false;
    let run = |inputs: &[&str]| {
        let result = create(&fake, dir.path(), inputs, &Ctx::default());
        result.map(|report| report.summary.entries)
    };
    assert_eq!(run(&["a"]).unwrap(), 1);
    for refused in [&["a", "b"][..], &["folder"]] {
        let e = run(refused).unwrap_err();
        assert_eq!(e.code(), ErrorCode::UnsupportedOperation, "{refused:?}");
    }
}

#[test]
fn a_failed_creation_leaves_an_old_archive_alone() {
    let dir = tempfile::tempdir().unwrap();
    let inputs = files(dir.path(), &[("a.txt", "a")]);
    let output = dir.path().join("out.tbox");
    let create = |request: &CreateRequest, ctx: &Ctx| engine().create_from_files(request, ctx);
    create(&request(&output, inputs.clone()), &Ctx::default()).unwrap();

    let gone = inputs[0].clone();
    let ctx = once_counted(move || fs::remove_file(gone).unwrap());
    let request = CreateRequest {
        options: CreateOptions {
            comment: Some("new".into()),
            ..CreateOptions::default()
        },
        ..request(&output, inputs)
    };
    create(&request, &ctx).unwrap_err();
    assert_eq!(content_of(&output), tree(&[("a.txt", "a")]));
}
