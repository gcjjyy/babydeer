//! Folders on Unix: a file descriptor and the `*at` family of system calls.

use std::{
    ffi::{OsStr, OsString},
    fs::{File, Permissions},
    io,
    os::{
        fd::OwnedFd,
        unix::{
            ffi::OsStringExt,
            fs::{MetadataExt, PermissionsExt},
        },
    },
    path::{Path, PathBuf},
};

use rustix::{
    fs::{self as at, AtFlags, FileType, Mode, OFlags, RawMode, Stat},
    io::Errno,
};

use super::{Access, FileId, Found, Kind, plain};
use crate::origin::OriginMark;

/// Longest path that programs can pass to the system.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub const MAX_PATH_LEN: usize = 4095;
#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub const MAX_PATH_LEN: usize = 1023;

pub fn path_len(path: &Path) -> usize {
    path.as_os_str().len()
}

/// Folders without the right to list them are of use nevertheless.
#[cfg(any(target_os = "linux", target_os = "android", target_os = "freebsd"))]
const TO_WORK_IN: OFlags = OFlags::PATH;
#[cfg(not(any(target_os = "linux", target_os = "android", target_os = "freebsd")))]
const TO_WORK_IN: OFlags = OFlags::RDONLY;

const FOLDER: OFlags = OFlags::DIRECTORY.union(OFlags::CLOEXEC);
const NO_LINK: OFlags = OFlags::NOFOLLOW.union(OFlags::CLOEXEC);

#[derive(Debug)]
pub struct Folder {
    handle: OwnedFd,
    id: FileId,
}

impl Folder {
    /// Whether there are marks for folders, and not only for files.
    pub const CAN_BE_MARKED: bool = true;

    /// Open the folder a path leads to, following links.
    pub fn open(path: &Path) -> io::Result<Folder> {
        Self::new(at::open(path, TO_WORK_IN | FOLDER, Mode::empty())?)
    }

    fn new(handle: OwnedFd) -> io::Result<Folder> {
        let id = found(&at::fstat(&handle)?).id;
        Ok(Folder { handle, id })
    }

    pub fn id(&self) -> FileId {
        self.id
    }

    /// Open a folder in this one. `None` if the name does not exist or is
    /// something else, for example a link to a folder.
    pub fn enter(&self, name: &OsStr) -> io::Result<Option<Folder>> {
        let flags = TO_WORK_IN | FOLDER | NO_LINK;
        match at::openat(&self.handle, plain(name)?, flags, Mode::empty()) {
            Ok(handle) => Self::new(handle).map(Some),
            // The systems do not agree on what to say about a link.
            Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP | Errno::MLINK) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn look(&self, name: &OsStr) -> io::Result<Option<Found>> {
        match at::statat(&self.handle, plain(name)?, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => Ok(Some(found(&stat))),
            Err(Errno::NOENT) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn make_folder(&self, name: &OsStr, access: Access) -> io::Result<()> {
        let mode = access.while_in_use(0o777, 0o700);
        Ok(at::mkdirat(&self.handle, plain(name)?, mode)?)
    }

    /// Create a file for writing.
    pub fn make_file(&self, name: &OsStr, access: Access) -> io::Result<File> {
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | NO_LINK;
        let mode = access.while_in_use(0o666, 0o600);
        Ok(at::openat(&self.handle, plain(name)?, flags, mode)?.into())
    }

    pub fn open_file(&self, name: &OsStr) -> io::Result<File> {
        // Do not wait for somebody to write to a pipe.
        let flags = OFlags::RDONLY | OFlags::NONBLOCK | NO_LINK;
        Ok(at::openat(&self.handle, plain(name)?, flags, Mode::empty())?.into())
    }

    /// Open a folder in this one to change its times and permissions.
    pub fn handle(&self, name: &OsStr) -> io::Result<File> {
        let flags = OFlags::RDONLY | FOLDER | NO_LINK;
        Ok(at::openat(&self.handle, plain(name)?, flags, Mode::empty())?.into())
    }

    pub fn make_link(&self, name: &OsStr, target: &str, _to_folder: bool) -> io::Result<()> {
        Ok(at::symlinkat(target, &self.handle, plain(name)?)?)
    }

    pub fn read_link(&self, name: &OsStr) -> io::Result<PathBuf> {
        let target = at::readlinkat(&self.handle, plain(name)?, Vec::new())?;
        Ok(OsString::from_vec(target.into_bytes()).into())
    }

    /// Give a file another name.
    pub fn make_hard_link(&self, name: &OsStr, source: &Folder, old: &OsStr) -> io::Result<()> {
        let (name, old) = (plain(name)?, plain(old)?);
        let flags = AtFlags::empty();
        Ok(at::linkat(&source.handle, old, &self.handle, name, flags)?)
    }

    /// Move something here unless the name is in use.
    pub fn take(&self, name: &OsStr, from: &Folder, old: &OsStr) -> io::Result<()> {
        let (name, old) = (plain(name)?, plain(old)?);
        #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
        {
            let flags = at::RenameFlags::NOREPLACE;
            match at::renameat_with(&from.handle, old, &self.handle, name, flags) {
                // Not every file system can do that, network drives least of all.
                Err(Errno::INVAL | Errno::NOSYS | Errno::NOTSUP) => {}
                result => return Ok(result?),
            }
        }
        self.take_in_two_steps(name, from, old)
    }

    /// Reserve the name first. That is exclusive on every file system.
    fn take_in_two_steps(&self, name: &OsStr, from: &Folder, old: &OsStr) -> io::Result<()> {
        if matches!(from.look(old)?, Some(found) if found.kind == Kind::Folder) {
            self.make_folder(name, Access::Usual)?;
            return self.replace(name, from, old).inspect_err(|_| {
                let _ = self.remove_folder(name);
            });
        }
        let reserved = FileId::of(&self.make_file(name, Access::Usual)?)?;
        self.replace(name, from, old).inspect_err(|_| {
            // Network drives may report an error although the file has moved.
            if matches!(self.look(name), Ok(Some(found)) if found.id == reserved) {
                let _ = self.remove_file(name);
            }
        })
    }

    /// Move something here in place of what has the name now. A folder can only
    /// take the place of an empty one.
    pub fn replace(&self, name: &OsStr, from: &Folder, old: &OsStr) -> io::Result<()> {
        let (name, old) = (plain(name)?, plain(old)?);
        Ok(at::renameat(&from.handle, old, &self.handle, name)?)
    }

    /// Mark something in this folder, which is open as `file`, as downloaded.
    pub fn mark(&self, _name: &OsStr, file: &File, origin: &OriginMark) -> io::Result<()> {
        origin.apply_to(file)
    }

    pub fn remove_file(&self, name: &OsStr) -> io::Result<()> {
        Ok(at::unlinkat(&self.handle, plain(name)?, AtFlags::empty())?)
    }

    /// Remove an empty folder.
    pub fn remove_folder(&self, name: &OsStr) -> io::Result<()> {
        let flags = AtFlags::REMOVEDIR;
        Ok(at::unlinkat(&self.handle, plain(name)?, flags)?)
    }
}

impl FileId {
    pub fn of(file: &File) -> io::Result<FileId> {
        let meta = file.metadata()?;
        Ok(FileId(meta.dev(), meta.ino()))
    }
}

#[allow(
    clippy::unnecessary_cast,
    reason = "the types differ from system to system"
)]
fn found(stat: &Stat) -> Found {
    Found {
        kind: match FileType::from_raw_mode(stat.st_mode) {
            FileType::RegularFile => Kind::File,
            FileType::Directory => Kind::Folder,
            FileType::Symlink => Kind::Link,
            _ => Kind::Other,
        },
        id: FileId(stat.st_dev as u64, stat.st_ino as u64),
        size: u64::try_from(stat.st_size).unwrap_or(0),
        modified: crate::time::from_unix_nanos(stat.st_mtime as i64, stat.st_mtime_nsec as u32),
        attributes: stat.st_mode as u32 & 0o7777,
    }
}

impl Access {
    /// The mode to create something with. The system removes what the umask
    /// forbids. The `owner` can do everything until all is finished.
    fn while_in_use(self, usual: u32, owner: u32) -> Mode {
        let mode = match self {
            Access::Usual => usual,
            Access::Stored(mode) | Access::Exact(mode) => mode & 0o777 | owner,
            Access::Inherited(_) => owner,
        };
        Mode::from_raw_mode(mode as RawMode)
    }

    /// Set the final permissions of something that was created with this.
    ///
    /// Without [`Access::Exact`] its owner can always read a file, and do
    /// everything with a folder; one that is read-only could not even be deleted
    /// together with its content.
    pub fn finish(self, file: &File, is_folder: bool) -> io::Result<()> {
        let mode = match self {
            Access::Usual => return Ok(()),
            // Nothing had to be added.
            Access::Stored(mode) if !is_folder && mode & 0o600 == 0o600 => return Ok(()),
            Access::Stored(mode) => {
                let current = file.metadata()?.mode() & 0o7777;
                // A folder may have special bits from the one it is in.
                let owner = if is_folder { 0o7700 } else { 0o400 };
                let wanted = current & (mode & 0o777 | owner);
                if wanted == current {
                    return Ok(());
                }
                wanted
            }
            Access::Exact(mode) => mode & 0o7777,
            Access::Inherited(mode) => mode & 0o777,
        };
        file.set_permissions(Permissions::from_mode(mode))
    }
}

/// Whether this error means that there can be no symbolic links here, for example
/// on a memory stick.
pub fn links_are_unsupported(error: &io::Error) -> bool {
    matches!(
        Errno::from_io_error(error),
        Some(Errno::PERM | Errno::NOTSUP | Errno::NOSYS)
    )
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn a_name_can_be_taken_on_every_file_system() {
        let dir = tempfile::tempdir().unwrap();
        let folder = Folder::open(dir.path()).unwrap();
        let name = OsStr::new;
        for at in ["draft", "taken"] {
            fs::write(dir.path().join(at), at).unwrap();
        }
        fs::create_dir_all(dir.path().join("folder/x")).unwrap();
        let taken = folder.take_in_two_steps(name("taken"), &folder, name("draft"));
        assert_eq!(taken.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(dir.path().join("taken")).unwrap(), b"taken");
        let taken = folder.take_in_two_steps(name("folder"), &folder, name("draft"));
        assert_eq!(taken.unwrap_err().kind(), io::ErrorKind::AlreadyExists);

        for (from, to) in [("draft", "file"), ("folder", "other")] {
            folder
                .take_in_two_steps(name(to), &folder, name(from))
                .unwrap();
            assert!(folder.look(name(from)).unwrap().is_none());
        }
        assert_eq!(fs::read(dir.path().join("file")).unwrap(), b"draft");
        assert!(dir.path().join("other/x").exists());
        // The name is given back if there is nothing to move.
        let gone = folder.take_in_two_steps(name("new"), &folder, name("draft"));
        assert_eq!(gone.unwrap_err().kind(), io::ErrorKind::NotFound);
        assert!(folder.look(name("new")).unwrap().is_none());
    }

    #[test]
    fn a_folder_that_cannot_be_listed_is_good_enough() {
        if !cfg!(any(target_os = "linux", target_os = "android")) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let drop_box = dir.path().join("drop box");
        fs::create_dir(&drop_box).unwrap();
        fs::set_permissions(&drop_box, Permissions::from_mode(0o300)).unwrap();
        let folder = Folder::open(&drop_box).unwrap();
        let file = OsStr::new("file");
        folder.make_file(file, Access::Usual).unwrap();
        assert!(folder.look(file).unwrap().is_some());
        fs::set_permissions(&drop_box, Permissions::from_mode(0o700)).unwrap();
    }
}
