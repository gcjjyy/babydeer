//! Permissions, times and attributes of what is extracted.

use std::fs;

#[cfg(unix)]
use babydeer_core::extract::*;

use crate::{
    overwriting, plain, run,
    script::{dir, file},
};

#[cfg(unix)]
fn mode(path: impl AsRef<std::path::Path>) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    let meta = fs::symlink_metadata(path).unwrap();
    meta.permissions().mode() & 0o7777
}

/// The bits a new file may have, i.e. without those of the umask.
#[cfg(unix)]
fn allowed() -> u32 {
    use std::os::unix::fs::DirBuilderExt;
    let place = tempfile::tempdir().unwrap();
    let probe = place.path().join("probe");
    fs::DirBuilder::new().mode(0o777).create(&probe).unwrap();
    mode(probe)
}

#[cfg(unix)]
#[test]
fn others_get_no_more_than_the_umask_allows() {
    use std::os::unix::fs::PermissionsExt;
    let items = [
        dir("d").mode(0o777),
        file("d/script.sh", "#!/bin/sh").mode(0o777),
        file("d/tool", "x").mode(0o6755),
        file("d/private", "x").mode(0o600),
        file("d/read-only", "x").mode(0o444),
        // The files come first, the folder last.
        file("late/a", "x").mode(0o666),
        dir("late").mode(0o1770),
        dir("locked").mode(0o500),
        file("locked/a", "x").mode(0),
    ];
    let place = tempfile::tempdir().unwrap();
    let at = |name: &str| mode(place.path().join(name));
    run(items.clone(), &plain(place.path()));
    let allowed = allowed();
    assert_eq!(at("d"), allowed);
    assert_eq!(at("d/script.sh"), allowed);
    assert_eq!(at("d/tool"), 0o755 & allowed);
    assert_eq!(at("d/private"), 0o600);
    assert_eq!(at("d/read-only"), 0o444 & allowed);
    assert_eq!(at("late"), 0o770 & allowed);
    assert_eq!(at("late/a"), 0o666 & allowed);
    // The owner can always look at a file and get rid of a folder.
    assert_eq!(at("locked"), 0o700);
    assert_eq!(at("locked/a"), 0o400);

    let place = tempfile::tempdir().unwrap();
    let at = |name: &str| mode(place.path().join(name));
    let options = ExtractOptions {
        exact_permissions: true,
        ..plain(place.path())
    };
    run(items, &options);
    assert_eq!(at("d"), 0o777);
    assert_eq!(at("d/script.sh"), 0o777);
    assert_eq!(at("d/tool"), 0o6755);
    assert_eq!(at("late"), 0o1770);
    assert_eq!(at("late/a"), 0o666);
    assert_eq!(at("locked"), 0o500);
    // Otherwise the temporary folder could not be deleted.
    let locked = place.path().join("locked");
    fs::set_permissions(locked, fs::Permissions::from_mode(0o700)).unwrap();
}

#[cfg(unix)]
#[test]
fn private_files_are_private_from_the_first_byte() {
    use std::sync::{Arc, Mutex};
    let place = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let look = {
        let (seen, folder) = (Arc::clone(&seen), place.path().join("keys"));
        move |_| {
            for item in fs::read_dir(&folder).unwrap() {
                seen.lock().unwrap().push(mode(item.unwrap().path()));
            }
            seen.lock().unwrap().push(mode(&folder));
        }
    };
    run(
        [
            dir("keys").mode(0o700),
            file("keys/id_rsa", vec![b'k'; 300_000])
                .mode(0o600)
                .while_reading(look),
        ],
        &plain(place.path()),
    );
    let seen = seen.lock().unwrap();
    assert!(seen.len() >= 6);
    assert!(seen.iter().all(|mode| mode & 0o077 == 0), "{seen:?}");
}

#[cfg(unix)]
#[test]
fn a_replaced_file_keeps_its_permissions_if_the_archive_has_none() {
    use std::os::unix::fs::PermissionsExt;
    let place = tempfile::tempdir().unwrap();
    let secrets = place.path().join("secrets.env");
    fs::write(&secrets, "old").unwrap();
    fs::set_permissions(&secrets, fs::Permissions::from_mode(0o600)).unwrap();
    run([file("secrets.env", "new")], &overwriting(place.path()));
    assert_eq!(fs::read(&secrets).unwrap(), b"new");
    assert_eq!(mode(&secrets), 0o600);

    // Otherwise the archive decides.
    let item = file("secrets.env", "newer").mode(0o644);
    run([item], &overwriting(place.path()));
    assert_eq!(mode(&secrets), 0o644 & allowed());
}

#[cfg(unix)]
#[test]
fn folders_of_the_user_are_left_alone() {
    use std::os::unix::fs::PermissionsExt;
    let place = tempfile::tempdir().unwrap();
    let folder = place.path().join("private");
    fs::create_dir(&folder).unwrap();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    let items = [
        dir("private").mode(0o755).modified("2020-01-01T00:00:00Z"),
        file("private/a", "a"),
    ];
    let report = run(items, &overwriting(place.path()));
    assert_eq!((report.directories, report.files), (1, 1));
    assert_eq!(mode(&folder), 0o700);
}

#[test]
fn folder_times_survive_what_is_put_into_them() {
    let place = tempfile::tempdir().unwrap();
    let time = "2020-01-02T03:04:05Z";
    run(
        [
            dir("a").modified(time),
            dir("a/b").modified(time),
            file("a/b/c", "c").modified(time),
            file("a/late", "late").modified(time),
        ],
        &plain(place.path()),
    );
    let expected: babydeer_core::time::Timestamp = time.parse().unwrap();
    for name in ["a", "a/b", "a/b/c", "a/late"] {
        let modified = fs::metadata(place.path().join(name)).unwrap().modified();
        let modified = babydeer_core::time::from_system_time(modified.unwrap());
        assert_eq!(modified, Some(expected), "{name}");
    }
}

#[cfg(windows)]
#[test]
fn windows_attributes_are_restored() {
    use std::os::windows::fs::MetadataExt;
    const READ_ONLY: u32 = 1;
    const HIDDEN: u32 = 2;
    const SYSTEM: u32 = 4;
    let place = tempfile::tempdir().unwrap();
    let items = [
        file("hidden", "x").attributes(HIDDEN | SYSTEM),
        file("read-only", "x").attributes(READ_ONLY),
        file("strange", "x").attributes(0x4000_1002),
        dir("folder").attributes(0x10 | HIDDEN),
        file("folder/x", "x"),
    ];
    for _ in 0..2 {
        run(items.clone(), &overwriting(place.path()));
        let at = |name: &str| {
            let meta = fs::metadata(place.path().join(name)).unwrap();
            meta.file_attributes() & (READ_ONLY | HIDDEN | SYSTEM)
        };
        assert_eq!(at("hidden"), HIDDEN | SYSTEM);
        assert_eq!(at("read-only"), READ_ONLY);
        assert_eq!(at("strange"), HIDDEN);
        assert_eq!(at("folder"), HIDDEN);
        assert_eq!(at("folder/x"), 0);
    }
}

#[cfg(windows)]
#[test]
fn deny_execution_only_in_new_folders_including_nested_files() {
    use babydeer_core::extract::{ExtractOptions, FolderMode, SymlinkPolicy};
    use std::os::windows::fs::OpenOptionsExt;

    let place = tempfile::tempdir().unwrap();
    let options = ExtractOptions {
        deny_execute: true,
        folder: FolderMode::Always,
        symlinks: SymlinkPolicy::Skip,
        ..plain(place.path())
    };
    let files = || [file("setup.exe", "first"), file("sub/tool.exe", "second")];
    let ordinary = run(
        files(),
        &ExtractOptions {
            deny_execute: false,
            ..options.clone()
        },
    );
    let restricted = run(files(), &options);
    assert!(restricted.is_complete(), "{restricted:?}");
    assert_ne!(ordinary.dest, restricted.dest);
    for name in ["setup.exe", "sub/tool.exe"] {
        let executable = |path| fs::File::options().access_mode(0x20).open(path);
        assert!(executable(ordinary.dest.join(name)).is_ok());
        let path = restricted.dest.join(name);
        assert_eq!(
            fs::read(&path).unwrap(),
            fs::read(ordinary.dest.join(name)).unwrap()
        );
        assert_eq!(
            executable(path).unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }
}
