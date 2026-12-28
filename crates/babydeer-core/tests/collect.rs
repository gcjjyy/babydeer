//! Collecting files from disk: whatever is there gets into the archive exactly
//! once and under a name of its own, or is reported.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
};

use babydeer_core::{
    collect::{CollectOptions, Collected, collect},
    ctx::{Ctx, Limits},
    error::ErrorCode,
};

/// Files whose content is their own path, so that it tells where they come from.
fn tree(files: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for name in files {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, name).unwrap();
    }
    dir
}

fn paths(dir: &tempfile::TempDir, names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(|n| dir.path().join(n)).collect()
}

fn names(collected: &Collected) -> Vec<&str> {
    collected.items.iter().map(|i| i.path.as_str()).collect()
}

/// Content of each file by its name in the archive.
fn contents(collected: &Collected) -> BTreeMap<&str, String> {
    let files = collected.items.iter().filter(|i| i.meta.kind.is_file());
    files
        .map(|i| (i.path.as_str(), fs::read_to_string(&i.source).unwrap()))
        .collect()
}

fn warnings(ctx: &Ctx, code: &str) -> usize {
    ctx.warnings().iter().filter(|w| w.code == code).count()
}

#[test]
fn different_files_never_share_a_name() {
    // The second name consists of single letters that look like the first one.
    let twins = ["r/한.txt", "r/\u{1112}\u{1161}\u{11ab}.txt"];
    let dir = tree(&[
        "r/a.txt",
        "r/sub/b.txt",
        "s/a.txt",
        "s/sub/b.txt",
        "s/t/A.TXT",
        "s/r",
        twins[0],
        twins[1],
    ]);
    let mut inputs = paths(&dir, &["r", "s/a.txt", "s/sub", "s/t/A.TXT"]);
    for base in [Some(dir.path().join("r")), None] {
        if base.is_none() {
            inputs.push(dir.path().join("s/r"));
        }
        let options = CollectOptions {
            base: base.clone(),
            ..Default::default()
        };
        let ctx = Ctx::default();
        let collected = collect(&inputs, &options, &[], &ctx).unwrap();
        let unique: BTreeSet<&str> = names(&collected).into_iter().collect();
        assert_eq!(unique.len(), collected.items.len(), "{unique:?}");
        // Systems that see through different spellings have one file less.
        let on_disk = fs::read_dir(dir.path().join("r")).unwrap().count() - 1;
        let files = contents(&collected);
        assert_eq!(files.len(), on_disk + 4 + usize::from(base.is_none()));
        let sources: BTreeSet<&String> = files.values().collect();
        assert_eq!(sources.len(), files.len(), "{files:?}");
        if base.is_some() {
            assert_eq!(files["a.txt"], "r/a.txt");
            assert_eq!(files["a (2).txt"], "s/a.txt");
            assert_eq!(files["sub (2)/b.txt"], "s/sub/b.txt");
            assert!(warnings(&ctx, "renamed_duplicate") >= on_disk);
        } else {
            assert_eq!(files["r (2)"], "s/r");
        }
    }
}

#[test]
fn a_file_chosen_twice_is_stored_once() {
    let dir = tree(&["proj/a.txt", "proj/sub/b.txt", "proj/sub/deep/c.txt"]);
    let everything = [
        "proj",
        "proj/a.txt",
        "proj/sub",
        "proj/sub/b.txt",
        "proj/sub/deep",
        "proj/sub/deep/c.txt",
    ];
    let options = CollectOptions {
        base: Some(dir.path().to_path_buf()),
        ..Default::default()
    };
    for inputs in [
        ["proj", "proj/a.txt", "proj/sub"],
        ["proj/sub/deep", "proj/sub/b.txt", "proj"],
        ["proj", "proj/", "proj/sub/../../proj"],
    ] {
        let ctx = Ctx::default();
        let collected = collect(&paths(&dir, &inputs), &options, &[], &ctx).unwrap();
        let mut names = names(&collected);
        names.sort_unstable();
        assert_eq!(names, everything, "{inputs:?}");
        assert!(ctx.warnings().is_empty());
    }
}

#[test]
fn names_relative_to_a_base_folder() {
    let dir = tree(&["base/sub/a.txt", "base/b.txt", "up.txt"]);
    let base = dir.path().join("base");
    for (input, name) in [
        ("base/b.txt", "b.txt"),
        ("base/sub/a.txt", "sub/a.txt"),
        ("base//sub/./a.txt", "sub/a.txt"),
        ("base/sub/../b.txt", "b.txt"),
        ("base/../up.txt", "up.txt"),
        ("up.txt", "up.txt"),
    ] {
        for base in [
            base.clone(),
            base.join("sub/.."),
            dir.path().join("./base/"),
        ] {
            let options = CollectOptions {
                base: Some(base.clone()),
                ..Default::default()
            };
            let collected = collect(&paths(&dir, &[input]), &options, &[], &Ctx::default());
            assert_eq!(names(&collected.unwrap()), [name], "{input} in {base:?}");
        }
    }
}

#[cfg(windows)]
#[test]
fn both_separators_are_understood() {
    let dir = tree(&["base/sub/a.txt"]);
    let root = dir.path().to_str().unwrap().replace('/', "\\");
    for base in [format!("{root}\\base"), format!("{root}/base/")] {
        for input in ["\\base\\sub/a.txt", "/base/sub\\a.txt", "\\base\\.\\sub"] {
            let options = CollectOptions {
                base: Some(base.clone().into()),
                prefix: Some("x\\y/z".into()),
                ..Default::default()
            };
            let input = PathBuf::from(format!("{root}{input}"));
            let collected = collect(&[input], &options, &[], &Ctx::default()).unwrap();
            assert_eq!(names(&collected).last(), Some(&"x/y/z/sub/a.txt"));
        }
    }
}

#[test]
fn a_folder_of_junk_can_be_archived_by_choosing_it() {
    let dir = tree(&["__MACOSX/._a.txt", "__MACOSX/.DS_Store", "x/__MACOSX/b"]);
    let inputs = paths(&dir, &["__MACOSX", "x"]);
    let collected = collect(&inputs, &CollectOptions::default(), &[], &Ctx::default()).unwrap();
    assert_eq!(names(&collected), ["__MACOSX", "__MACOSX/._a.txt", "x"]);
}

#[test]
fn collecting_has_a_limit() {
    let dir = tree(&["a", "b", "c", "d"]);
    let limits = Limits {
        max_entries: Some(4),
        ..Default::default()
    };
    let ctx = Ctx::builder().limits(limits).build();
    let e = collect(
        &[dir.path().to_path_buf()],
        &CollectOptions::default(),
        &[],
        &ctx,
    );
    assert_eq!(e.unwrap_err().code(), ErrorCode::LimitExceeded);
}

#[cfg(unix)]
mod unix {
    use std::{
        ffi::OsStr,
        os::unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, PermissionsExt, symlink},
        },
        path::Path,
    };

    use babydeer_core::{charset::CodePage, entry::EntryKind};

    use super::*;

    fn following() -> CollectOptions {
        CollectOptions {
            follow_symlinks: true,
            ..Default::default()
        }
    }

    /// Create a file whose name is not UTF-8. Not every file system allows that.
    fn write_raw(folder: &Path, name: &[u8]) -> bool {
        fs::write(folder.join(OsStr::from_bytes(name)), name).is_ok()
    }

    #[test]
    fn names_from_old_systems_are_converted() {
        let dir = tree(&["old/new.txt"]);
        let korean = |name| CodePage::KOREAN.encode(name).unwrap();
        let folder = dir.path().join("old");
        if !write_raw(&folder, &korean("문서.txt")) {
            return;
        }
        assert!(write_raw(&folder, &korean("사진.txt")));
        // No character begins with 0xFF, so this one cannot be converted.
        assert!(write_raw(&folder, b"\xff.txt"));
        assert!(write_raw(&folder, b"\xff\xff.txt"));
        let photos = folder.join(OsStr::from_bytes(&korean("여행")));
        fs::create_dir(&photos).unwrap();
        fs::write(photos.join("1.jpg"), "").unwrap();
        symlink(OsStr::from_bytes(&korean("여행/사진")), folder.join("link")).unwrap();

        let options = CollectOptions {
            locale: Some("ko-KR".into()),
            exclude: vec!["사진*".into()],
            ..Default::default()
        };
        let ctx = Ctx::default();
        let collected = collect(std::slice::from_ref(&folder), &options, &[], &ctx).unwrap();
        let mut names = names(&collected);
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "old",
                "old/%FF%FF.txt",
                "old/%FF.txt",
                "old/link",
                "old/new.txt",
                "old/문서.txt",
                "old/여행",
                "old/여행/1.jpg"
            ]
        );
        let link = collected.items.iter().find(|i| i.path == "old/link");
        let target = "여행/사진".to_owned();
        assert_eq!(link.unwrap().meta.kind, EntryKind::Symlink { target });
        assert_eq!(warnings(&ctx, "name_converted"), 4);
        assert!(collected.unreadable.is_empty());
    }

    /// Two links on each of 16 levels are 65536 ways to the last one.
    #[test]
    fn links_cannot_multiply_the_content() {
        let dir = tree(&["maze/16/end.txt"]);
        let level = |n: usize| dir.path().join(format!("maze/{n:02}"));
        for n in 0..16 {
            fs::create_dir(level(n)).unwrap();
            for link in ["a", "b"] {
                symlink(format!("../{:02}", n + 1), level(n).join(link)).unwrap();
            }
        }
        let inputs = [dir.path().join("maze")];
        let collected = collect(&inputs, &following(), &[], &Ctx::default()).unwrap();
        let count = collected.items.len();
        assert!(count < 2000, "{count} items");
        // One link is always followed.
        for name in ["maze/16/end.txt", "maze/15/a/end.txt", "maze/15/b/end.txt"] {
            assert!(names(&collected).contains(&name), "{name}");
        }
        assert!(!collected.unreadable.is_empty());
    }

    #[test]
    fn links_that_lead_back_are_reported() {
        let dir = tree(&["a/file.txt", "a/sub/file.txt"]);
        symlink("..", dir.path().join("a/sub/up")).unwrap();
        symlink("self", dir.path().join("a/self")).unwrap();
        symlink("nowhere", dir.path().join("a/dangling")).unwrap();
        let inputs = [dir.path().join("a")];
        let collected = collect(&inputs, &following(), &[], &Ctx::default()).unwrap();
        assert_eq!(
            names(&collected),
            ["a", "a/file.txt", "a/sub", "a/sub/file.txt", "a/sub/up"]
        );
        assert_eq!(collected.unreadable.len(), 3);
        // As links they are all right.
        let collected = collect(&inputs, &CollectOptions::default(), &[], &Ctx::default()).unwrap();
        assert_eq!(collected.items.len(), 7);
        assert!(collected.unreadable.is_empty());
    }

    #[test]
    fn what_cannot_be_stored_is_reported() {
        let dir = tree(&["a/file.txt", "a/locked/file.txt"]);
        let locked = dir.path().join("a/locked");
        let _socket = std::os::unix::net::UnixListener::bind(dir.path().join("a/socket")).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        // The super-user may read everything.
        let is_locked = fs::read_dir(&locked).is_err();
        // Everybody sees this link but only its owner where it leads.
        let foreign = Path::new("/proc/1/cwd");
        let mut inputs = vec![dir.path().join("a")];
        let is_foreign = foreign.is_symlink() && fs::read_link(foreign).is_err();
        if is_foreign {
            inputs.push(foreign.to_path_buf());
        }
        let ctx = Ctx::default();
        let collected = collect(&inputs, &CollectOptions::default(), &[], &ctx);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
        let collected = collected.unwrap();
        assert!(names(&collected).contains(&"a/file.txt"));
        let unreadable: Vec<_> = collected.unreadable.iter().map(|u| &*u.path).collect();
        assert_eq!(unreadable.contains(&&*locked), is_locked);
        assert_eq!(unreadable.contains(&foreign), is_foreign);
        assert_eq!(warnings(&ctx, "skipped_special_file"), 1);
    }

    #[test]
    fn owners_are_recorded() {
        let dir = tree(&["file"]);
        let path = dir.path().join("file");
        let on_disk = fs::metadata(&path).unwrap();
        let collected = collect(&[path], &CollectOptions::default(), &[], &Ctx::default()).unwrap();
        let meta = &collected.items[0].meta;
        assert_eq!(
            (meta.uid, meta.gid),
            (Some(on_disk.uid()), Some(on_disk.gid()))
        );
        for (list, id, name) in [
            ("/etc/passwd", on_disk.uid(), &meta.user),
            ("/etc/group", on_disk.gid(), &meta.group),
        ] {
            let list = fs::read_to_string(list).unwrap_or_default();
            let mut lines = list.lines().map(|l| l.split(':').collect::<Vec<_>>());
            if let Some(line) = lines.find(|l| l.get(2) == Some(&&*id.to_string())) {
                assert_eq!(name.as_deref(), Some(line[0]));
            }
        }
    }
}
