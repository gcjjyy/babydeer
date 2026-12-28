//! Moving files to the trash of the system.

use std::path::Path;

use babydeer_core::{Error, Result, ResultExt};

/// A place from which people can get files back.
pub trait Trash: Send + Sync {
    /// Move a file or folder there. Never deletes anything: if there is no
    /// trash, it fails and the file stays.
    fn trash(&self, path: &Path) -> Result<()>;
}

/// The trash or recycle bin of the system.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemTrash;

#[cfg(any(windows, target_os = "macos"))]
impl Trash for SystemTrash {
    fn trash(&self, path: &Path) -> Result<()> {
        dua_trash::trash(path).map(drop).at_path(path)
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
impl Trash for SystemTrash {
    fn trash(&self, path: &Path) -> Result<()> {
        let data = std::env::var_os("XDG_DATA_HOME")
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| Some(crate::dirs::home()?.join(".local/share")));
        freedesktop::trash(path, data.as_deref())
    }
}

/// A folder instead of the real trash, for tests.
#[derive(Debug, Clone)]
pub struct FolderTrash(pub std::path::PathBuf);

impl Trash for FolderTrash {
    fn trash(&self, path: &Path) -> Result<()> {
        std::fs::create_dir_all(&self.0).at_path(&self.0)?;
        let name = path
            .file_name()
            .ok_or_else(|| Error::invalid_argument("this cannot be moved to the trash"))?;
        std::fs::rename(path, self.0.join(name)).at_path(path)
    }
}

/// <https://specifications.freedesktop.org/trash-spec/latest/>
///
/// A trash folder has two parts: `files` with what was thrown away, and `info`
/// with a small text file for each telling where it came from. Files on the same
/// file system as the home folder go to the trash there. Others stay on their
/// disk, in a folder at its top, because moving them would mean copying.
#[cfg(all(unix, not(target_os = "macos")))]
mod freedesktop {
    use std::{
        ffi::OsString,
        fs::{self, DirBuilder, File, Metadata},
        io::{self, ErrorKind, Write},
        os::unix::{
            ffi::OsStrExt,
            fs::{DirBuilderExt, MetadataExt},
        },
        path::{Path, PathBuf},
    };

    use babydeer_core::{Error, Result, ResultExt};

    const STICKY: u32 = 0o1000;

    pub fn trash(path: &Path, data_home: Option<&Path>) -> Result<()> {
        let name = path
            .file_name()
            .ok_or_else(|| Error::invalid_argument("this cannot be moved to the trash"))?;
        let parent = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        };
        // Only the folder may be resolved. If the file is a link, it is the link
        // that goes to the trash.
        let parent = fs::canonicalize(parent).at_path(path)?;
        let path = parent.join(name);
        let meta = fs::symlink_metadata(&path).at_path(&path)?;

        if let Some(home) = data_home.map(|d| d.join("Trash"))
            && let Ok(home) = prepare(&home)
            && fs::metadata(&home).is_ok_and(|m| m.dev() == meta.dev())
        {
            return move_to(&path, &home, &path);
        }
        let top = top_folder(&parent, meta.dev());
        let trash = disk_trash(top)
            .map_err(|e| Error::from(e).with_path(&path))?
            .ok_or_else(|| {
                Error::unsupported_operation("this disk has no trash").with_path(&path)
            })?;
        let relative = path.strip_prefix(top).unwrap_or(&path);
        move_to(&path, &trash, relative)
    }

    /// The highest folder on the same file system.
    fn top_folder(folder: &Path, device: u64) -> &Path {
        folder
            .ancestors()
            .take_while(|p| fs::metadata(p).is_ok_and(|m| m.dev() == device))
            .last()
            .unwrap_or(folder)
    }

    /// The trash at the top of a disk: a part of the common one an administrator
    /// has set up, or one of our own.
    fn disk_trash(top: &Path) -> io::Result<Option<PathBuf>> {
        let user = rustix::process::getuid().as_raw();
        let common = top.join(".Trash");
        // Anybody could have made a common trash that hands files to them.
        let is_safe = |m: Metadata| m.is_dir() && m.mode() & STICKY != 0;
        if fs::symlink_metadata(&common).is_ok_and(is_safe)
            && let Ok(trash) = prepare(&common.join(user.to_string()))
        {
            return Ok(Some(trash));
        }
        match prepare(&top.join(format!(".Trash-{user}"))) {
            Ok(trash) => Ok(Some(trash)),
            Err(e) if e.kind() == ErrorKind::PermissionDenied => Ok(None),
            Err(e) if e.kind() == ErrorKind::ReadOnlyFilesystem => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Create a trash folder if necessary, readable for its owner only.
    fn prepare(trash: &Path) -> io::Result<PathBuf> {
        for folder in [trash.to_path_buf(), trash.join("files"), trash.join("info")] {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&folder)?;
            let meta = fs::symlink_metadata(&folder)?;
            if !meta.is_dir() || meta.uid() != rustix::process::getuid().as_raw() {
                return Err(ErrorKind::PermissionDenied.into());
            }
        }
        Ok(trash.to_path_buf())
    }

    fn move_to(path: &Path, trash: &Path, origin: &Path) -> Result<()> {
        let info = format!(
            "[Trash Info]\nPath={}\nDeletionDate={}\n",
            percent_encode(origin),
            jiff::ZonedDateTime::now().strftime("%Y-%m-%dT%H:%M:%S")
        );
        let name = path.file_name().unwrap_or_default();
        for attempt in 1..10_000 {
            let mut target_name = OsString::from(name);
            if attempt > 1 {
                target_name.push(format!(".{attempt}"));
            }
            let target = trash.join("files").join(&target_name);
            target_name.push(".trashinfo");
            let note = trash.join("info").join(&target_name);
            // Whoever creates the note owns the name.
            let mut file = match File::create_new(&note) {
                Ok(file) => file,
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(Error::from(e).with_path(note)),
            };
            let moved = if fs::symlink_metadata(&target).is_ok() {
                None
            } else {
                Some(
                    file.write_all(info.as_bytes())
                        .and_then(|()| fs::rename(path, &target)),
                )
            };
            match moved {
                Some(Ok(())) => return Ok(()),
                Some(Err(e)) => {
                    let _ = fs::remove_file(&note);
                    return Err(Error::from(e).with_path(path));
                }
                // Left behind by a program that lost the note.
                None => {
                    let _ = fs::remove_file(&note);
                }
            }
        }
        Err(Error::internal("no free name in the trash").with_path(path))
    }

    fn percent_encode(path: &Path) -> String {
        let mut out = String::new();
        for &byte in path.as_os_str().as_bytes() {
            match byte {
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                    out.push(char::from(byte));
                }
                _ => out.push_str(&format!("%{byte:02X}")),
            }
        }
        out
    }

    #[cfg(test)]
    mod tests {
        use std::os::unix::fs::{PermissionsExt, symlink};

        use babydeer_core::ErrorCode;

        use super::*;

        fn read_note(trash: &Path, name: &str) -> String {
            fs::read_to_string(trash.join("info").join(format!("{name}.trashinfo"))).unwrap()
        }

        #[test]
        fn files_of_the_same_name_are_kept_apart() {
            let dir = tempfile::tempdir().unwrap();
            let root = fs::canonicalize(dir.path()).unwrap();
            let data = root.join("data");
            let file = root.join("압축 1%.zip");
            for content in ["one", "two"] {
                fs::write(&file, content).unwrap();
                trash(&file, Some(&data)).unwrap();
                assert!(!file.exists());
            }
            let trashed = data.join("Trash");
            let files = trashed.join("files");
            assert_eq!(fs::read(files.join("압축 1%.zip")).unwrap(), b"one");
            assert_eq!(fs::read(files.join("압축 1%.zip.2")).unwrap(), b"two");
            let note = read_note(&trashed, "압축 1%.zip");
            let lines: Vec<_> = note.lines().collect();
            assert_eq!(lines[0], "[Trash Info]");
            assert_eq!(
                lines[1],
                format!("Path={}/%EC%95%95%EC%B6%95%201%25.zip", root.display())
            );
            assert_eq!(lines[2].len(), "DeletionDate=2026-12-23T01:02:03".len());
            let mode = fs::metadata(&trashed).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }

        #[test]
        fn a_link_goes_to_the_trash_instead_of_its_target() {
            let dir = tempfile::tempdir().unwrap();
            let target = dir.path().join("target");
            fs::create_dir(&target).unwrap();
            symlink(&target, dir.path().join("link")).unwrap();
            let data = dir.path().join("data");
            trash(&dir.path().join("link"), Some(&data)).unwrap();
            assert!(target.exists());
            assert!(fs::read_link(data.join("Trash/files/link")).is_ok());
        }

        #[test]
        fn orphans_in_the_trash_are_not_overwritten() {
            let dir = tempfile::tempdir().unwrap();
            let data = dir.path().join("data");
            fs::create_dir_all(data.join("Trash/files")).unwrap();
            fs::write(data.join("Trash/files/a.txt"), "orphan").unwrap();
            fs::write(dir.path().join("a.txt"), "new").unwrap();
            trash(&dir.path().join("a.txt"), Some(&data)).unwrap();
            let files = data.join("Trash/files");
            assert_eq!(fs::read(files.join("a.txt")).unwrap(), b"orphan");
            assert_eq!(fs::read(files.join("a.txt.2")).unwrap(), b"new");
            assert!(!data.join("Trash/info/a.txt.trashinfo").exists());
        }

        #[test]
        fn each_disk_has_its_own_trash() {
            let dir = tempfile::tempdir().unwrap();
            let top = fs::canonicalize(dir.path()).unwrap();
            let user = rustix::process::getuid().as_raw();
            assert_eq!(
                disk_trash(&top).unwrap(),
                Some(top.join(format!(".Trash-{user}")))
            );
            fs::create_dir(top.join(".Trash")).unwrap();
            assert_eq!(
                disk_trash(&top).unwrap(),
                Some(top.join(format!(".Trash-{user}"))),
                "a common trash without the sticky bit is not safe"
            );
            fs::set_permissions(top.join(".Trash"), fs::Permissions::from_mode(0o1777)).unwrap();
            let common = disk_trash(&top).unwrap().unwrap();
            assert_eq!(common, top.join(format!(".Trash/{user}")));

            fs::create_dir(top.join("sub")).unwrap();
            fs::write(top.join("sub/a b"), "x").unwrap();
            move_to(&top.join("sub/a b"), &common, Path::new("sub/a b")).unwrap();
            assert!(read_note(&common, "a b").contains("\nPath=sub/a%20b\n"));
        }

        #[test]
        fn missing_files_are_reported() {
            let dir = tempfile::tempdir().unwrap();
            let e = trash(&dir.path().join("nothing"), Some(dir.path())).unwrap_err();
            assert_eq!(e.code(), ErrorCode::NotFound);
        }
    }
}
