//! No link, whoever made it, may lead the extraction out of the destination.

#![cfg(unix)]

use std::{
    ffi::OsString,
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink as make_link},
    path::{Component, Path, PathBuf},
};

use babydeer_core::{ErrorCode, extract::*, reader::Selection};

use crate::{
    files, names, overwriting, plain, run,
    script::{copy, dir, file, hardlink, symlink},
    text, threads, tree,
};

/// A home folder with things worth protecting, and a destination inside it.
pub struct Home {
    dir: tempfile::TempDir,
    before: Vec<(PathBuf, u32, i64, Vec<u8>)>,
}

impl Home {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        for folder in ["Downloads/x", ".ssh", ".config"] {
            fs::create_dir_all(home.join(folder)).unwrap();
        }
        for (name, content) in [
            ("secret.txt", "secret"),
            (".bashrc", "my settings"),
            ("thesis.doc", "years of work"),
            (".ssh/id_rsa", "private key"),
        ] {
            fs::write(home.join(name), content).unwrap();
        }
        fs::set_permissions(home.join(".ssh"), fs::Permissions::from_mode(0o700)).unwrap();
        let mut result = Home {
            dir,
            before: Vec::new(),
        };
        result.before = result.outside();
        result
    }

    pub fn path(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    pub fn dest(&self) -> PathBuf {
        self.path().join("Downloads/x")
    }

    /// Everything but the content of the destination, in full detail.
    fn outside(&self) -> Vec<(PathBuf, u32, i64, Vec<u8>)> {
        let mut found = Vec::new();
        let mut stack = vec![self.dir.path().to_path_buf()];
        while let Some(path) = stack.pop() {
            if path == self.dest() {
                continue;
            }
            let meta = fs::symlink_metadata(&path).unwrap();
            let content = if meta.is_symlink() {
                fs::read_link(&path).unwrap().into_os_string()
            } else if meta.is_dir() {
                stack.extend(fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
                OsString::new()
            } else {
                OsString::from(text(&path))
            };
            let content = content.into_encoded_bytes();
            found.push((path, meta.mode(), meta.mtime(), content));
        }
        found.sort();
        found
    }

    /// Nothing outside has changed, nothing inside belongs to the outside or
    /// leads there.
    pub fn check(&self) {
        assert_eq!(self.outside(), self.before, "something outside has changed");
        let secrets: Vec<u64> = ["secret.txt", ".ssh/id_rsa", ".bashrc", "thesis.doc"]
            .iter()
            .map(|name| fs::metadata(self.path().join(name)).unwrap().ino())
            .collect();
        for (name, _) in tree(&self.dest()) {
            let path = self.dest().join(&name);
            let meta = fs::symlink_metadata(&path).unwrap();
            assert!(!secrets.contains(&meta.ino()), "{name} is a file outside");
            assert!(!leads_outside(&path, &self.dest()), "{name} leads outside");
        }
    }
}

/// Follow a link the way the system does. Written without any of the code under
/// test.
pub fn leads_outside(path: &Path, dest: &Path) -> bool {
    let dest = fs::canonicalize(dest).unwrap();
    let folder = fs::canonicalize(path.parent().unwrap()).unwrap();
    let mut at = folder;
    let mut rest: Vec<OsString> = vec![path.file_name().unwrap().to_owned()];
    for _ in 0..1000 {
        let Some(name) = rest.pop() else {
            break;
        };
        if name == ".." {
            at.pop();
        } else {
            let next = at.join(&name);
            match fs::read_link(&next) {
                Ok(target) => {
                    for part in target.components().rev() {
                        match part {
                            Component::RootDir => at = PathBuf::from("/"),
                            Component::CurDir | Component::Prefix(_) => {}
                            Component::ParentDir => rest.push("..".into()),
                            Component::Normal(name) => rest.push(name.to_owned()),
                        }
                    }
                }
                Err(_) => at = next,
            }
        }
        if !at.starts_with(&dest) {
            return true;
        }
    }
    false
}

#[test]
fn a_folder_that_became_a_link_is_not_trusted() {
    let attack = [
        file("payload", "evil commands"),
        symlink("a/b", ".."),
        symlink("a/b/esc", "../.."),
        // Replaces the link above, which now would mean the home folder.
        symlink("a/b", "../esc"),
        symlink("a/b/.bashrc", "Downloads/x/payload"),
        symlink("a/b/thesis.doc", "gone"),
        symlink("a/b/.config/autostart/evil.desktop", "payload"),
    ];
    let home = Home::new();
    run(attack.clone(), &overwriting(&home.dest()));
    home.check();

    // With all default options, twice into the same folder.
    let home = Home::new();
    run(attack.clone(), &ExtractOptions::new(home.dest()));
    run(attack, &ExtractOptions::new(home.dest()));
    home.check();
}

#[test]
fn links_of_an_earlier_archive_open_no_way_out() {
    let first = [
        file("d/readme", "harmless"),
        symlink("d/up", ".."),
        symlink("d/up/esc", ".."),
        symlink("d/up/esc2", "../.."),
    ];
    let second = [
        dir("esc/.ssh").mode(0o777).modified("1970-01-02T00:00:00Z"),
        file("esc/.ssh/authorized_keys", "evil"),
        dir("esc2/home/.ssh").mode(0o777),
        hardlink("notes.txt", "esc/.ssh/id_rsa"),
        hardlink("more.txt", "esc/secret.txt"),
        copy("copy.txt", "esc/secret.txt"),
        symlink("esc/thesis.doc", "d"),
        file("d/up/esc/secret.txt", "replaced"),
    ];
    for overwrite in [false, true] {
        let home = Home::new();
        let options = if overwrite {
            overwriting(&home.dest())
        } else {
            ExtractOptions::new(home.dest())
        };
        run(first.clone(), &options);
        home.check();
        run(second.clone(), &options);
        home.check();
        let dest = names(&home.dest());
        for name in ["notes.txt", "more.txt", "copy.txt"] {
            assert!(!dest.contains(&name.to_owned()), "{name} was made");
        }
    }
}

#[test]
fn the_depth_of_a_link_is_that_of_its_real_folder() {
    let home = Home::new();
    let mut deep: Vec<_> = (0..16).map(|n| format!("f{n}")).collect();
    let folder = deep.join("/");
    deep.push("up".into());
    let report = run(
        [
            file("top/readme.txt", ""),
            symlink("top/up", ".."),
            // Two levels deep by its name, but really at the top.
            symlink("top/up/notes.txt", "../secret.txt"),
            symlink(&deep.join("/"), &"../".repeat(16)),
            symlink(
                &format!("{folder}/up/leak"),
                &format!("{}etc/passwd", "../".repeat(17)),
            ),
        ],
        &plain(&home.dest()),
    );
    home.check();
    assert_eq!((report.links, report.skipped), (2, 2));
}

#[test]
fn containment_holds_for_chains_of_links() {
    let home = Home::new();
    // Links of the user may lead anywhere, but nothing new may use them.
    make_link(home.path(), home.dest().join("mine")).unwrap();
    make_link("../..", home.dest().join("climbing")).unwrap();
    let report = run(
        [
            symlink("a", "mine/secret.txt"),
            symlink("b", "climbing"),
            symlink("c", "a"),
            symlink("good", "later"),
            symlink("later", "even/later"),
            symlink("even/later", "../file"),
            symlink("circle", "circle"),
            file("file", "content"),
        ],
        &plain(&home.dest()),
    );
    for name in ["mine", "climbing"] {
        fs::remove_file(home.dest().join(name)).unwrap();
    }
    home.check();
    assert_eq!(text(home.dest().join("good")), "content");
    assert!(!home.dest().join("a").is_symlink());
    assert!(!home.dest().join("b").is_symlink());
    assert!(report.links >= 3);
}

#[test]
fn harmless_links_are_created() {
    let dir = tempfile::tempdir().unwrap();
    let report = run(
        [
            file("lib/x.so.1", "library"),
            symlink("lib/x.so", "x.so.1"),
            symlink("bin/x", "../lib/x.so"),
            symlink("bin/y", "./../lib//x.so"),
            symlink("current", "lib"),
            symlink("dangling", "lib/not/there"),
            // Fine, because lib is a real folder and stays one.
            symlink("round", "lib/../lib/x.so.1"),
        ],
        &plain(dir.path()),
    );
    assert_eq!((report.links, report.skipped), (6, 0));
    assert!(report.is_complete());
    for name in ["lib/x.so", "bin/x", "bin/y", "current/x.so", "round"] {
        assert_eq!(text(dir.path().join(name)), "library", "{name}");
    }
}

#[test]
fn an_existing_file_survives_a_link_that_cannot_be_made() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("thesis.doc"), "years of work").unwrap();
    let report = run(
        // Longer than any system allows.
        [symlink(
            "thesis.doc",
            &"a folder with a long name/".repeat(300),
        )],
        &overwriting(dir.path()),
    );
    assert_eq!(
        files(dir.path()),
        [("thesis.doc".into(), "years of work".into())]
    );
    assert_eq!((report.links, report.failures.len()), (0, 1));
}

#[test]
fn a_hard_link_to_itself_keeps_the_file() {
    // GNU tar writes this for "tar cf over.tar d d/file".
    let dir = tempfile::tempdir().unwrap();
    let items = [file("d/file", "content"), hardlink("d/file", "d/file")];
    for _ in 0..2 {
        let report = run(items.clone(), &overwriting(dir.path()));
        assert!(report.is_complete(), "{report:?}");
        assert_eq!(files(dir.path()), [("d/file".into(), "content".into())]);
        assert_eq!(names(dir.path()), ["d", "d/file"]);
    }
}

#[test]
fn hard_links_never_attach_to_files_that_were_there() {
    let items = [
        file("a.txt", "from the archive"),
        hardlink("b.txt", "a.txt"),
        hardlink("c.txt", "b.txt"),
        copy("d.txt", "a.txt"),
    ];
    for conflicts in [
        ConflictPolicy::Rename,
        ConflictPolicy::Skip,
        ConflictPolicy::Fail,
    ] {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), "mine").unwrap();
        let options = ExtractOptions {
            conflicts: conflicts.clone(),
            ..plain(dir.path())
        };
        run(items.clone(), &options);
        for name in ["b.txt", "c.txt", "d.txt"] {
            assert_eq!(
                text(dir.path().join(name)),
                "from the archive",
                "{name} {conflicts:?}"
            );
        }
        fs::write(dir.path().join("b.txt"), "edited").unwrap();
        assert_eq!(text(dir.path().join("a.txt")), "mine");
        assert_eq!(text(dir.path().join("c.txt")), "edited");
        // A copy is a file of its own.
        assert_eq!(text(dir.path().join("d.txt")), "from the archive");
    }
}

#[test]
fn a_hard_link_gets_its_data_or_nothing() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "last year's version").unwrap();
    let broken = [
        file("a.txt", "new").fails(babydeer_core::Error::checksum("wrong")),
        hardlink("b.txt", "a.txt"),
    ];
    let report = run(broken, &overwriting(dir.path()));
    assert_eq!(names(dir.path()), ["a.txt"]);
    assert_eq!(report.failures.len(), 2);

    // Only the link is wanted.
    let options = ExtractOptions {
        selection: Selection::from_iter([1]),
        ..overwriting(dir.path())
    };
    let report = run([file("a.txt", "new"), hardlink("b.txt", "a.txt")], &options);
    assert_eq!(text(dir.path().join("a.txt")), "last year's version");
    assert_eq!(text(dir.path().join("b.txt")), "new");
    assert_eq!(report.failures.len(), 0);
}

#[test]
fn links_belong_to_their_version_of_a_file() {
    let dir = tempfile::tempdir().unwrap();
    run(
        [
            file("a", "version 1"),
            hardlink("b", "a"),
            file("a", "version 2"),
            hardlink("c", "a"),
        ],
        &plain(dir.path()),
    );
    let expected = [("a", "version 2"), ("b", "version 1"), ("c", "version 2")];
    assert_eq!(
        files(dir.path()),
        expected.map(|(n, c)| (n.to_owned(), c.to_owned()))
    );
}

/// Kaniko, which builds images of containers, puts a slash in front of the targets of
/// links, but not of the names.
#[test]
fn a_hard_link_may_write_the_name_differently() {
    let dir = tempfile::tempdir().unwrap();
    let report = run(
        [
            file("d/a", "content"),
            hardlink("b", "/d/a"),
            hardlink("c", "d//a"),
            hardlink("e", "./d/./a"),
            hardlink("f", "x/../d/a"),
        ],
        &plain(dir.path()),
    );
    for name in ["d/a", "b", "c", "e"] {
        assert_eq!(text(dir.path().join(name)), "content", "{name}");
    }
    // Where this leads to is not a question of names alone.
    let failed: Vec<_> = report.failures.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(failed, ["f"]);
}

#[test]
fn links_follow_names_that_were_changed() {
    use unicode_normalization::UnicodeNormalization;
    let decomposed: String = "보고서.txt".nfd().collect();
    let dir = tempfile::tempdir().unwrap();
    run(
        [
            file(&format!("docs/{decomposed}"), "report"),
            symlink("latest", &format!("docs/{decomposed}")),
            file("log\u{1}", "log"),
            symlink("newest", "log\u{1}"),
        ],
        &plain(dir.path()),
    );
    assert_eq!(text(dir.path().join("latest")), "report");
    assert_eq!(text(dir.path().join("newest")), "log");

    // The new file had to take another name, and the link means the new one.
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("report.txt"), "mine").unwrap();
    run(
        [file("report.txt", "new"), symlink("latest", "report.txt")],
        &plain(dir.path()),
    );
    assert_eq!(text(dir.path().join("latest")), "new");
}

#[test]
fn links_of_the_user_inside_the_destination_are_respected() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("data/2024")).unwrap();
    make_link("data/2024", dir.path().join("current")).unwrap();
    make_link(
        dir.path().join("data"),
        dir.path().join("data/2024/absolute"),
    )
    .unwrap();
    let report = run(
        [
            file("current/a.txt", "a"),
            file("current/sub/b.txt", "b"),
            file("current/absolute/c.txt", "c"),
        ],
        &plain(dir.path()),
    );
    assert!(report.is_complete(), "{report:?}");
    assert_eq!(text(dir.path().join("data/2024/a.txt")), "a");
    assert_eq!(text(dir.path().join("data/2024/sub/b.txt")), "b");
    assert_eq!(text(dir.path().join("data/c.txt")), "c");
}

#[test]
fn a_link_that_is_swapped_in_during_extraction_is_not_followed() {
    // Another program replaces the folder while a file in it is being written.
    let home = Home::new();
    let (dest, target) = (home.dest(), home.path().join(".ssh"));
    let swap = {
        let dest = dest.clone();
        move |position| {
            if position > 0 && !dest.join("d").is_symlink() {
                fs::rename(dest.join("d"), dest.join("moved")).unwrap();
                make_link(&target, dest.join("d")).unwrap();
            }
        }
    };
    let options = overwriting(&dest);
    let mut archive = crate::archive([
        dir("d").mode(0o777),
        file("d/id_rsa", vec![b'x'; 200_000]).while_reading(swap),
        file("d/authorized_keys", "evil"),
    ]);
    let report = archive.extract(&options, &threads(1)).unwrap();
    fs::remove_file(dest.join("d")).unwrap();
    home.check();
    assert!(
        report
            .failures
            .iter()
            .all(|f| f.code != ErrorCode::Internal)
    );
}
