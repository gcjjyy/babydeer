//! File operations that work the same way on every file system.
//!
//! Calls that look simple can fail after hours of work: shared folders know
//! neither exclusive renames nor hard links, virus scanners hold a new file for a
//! moment, Windows refuses to replace read-only files, a used-up quota is only
//! reported when a file is closed, and many memory sticks cannot store files of
//! 4 GiB. This module deals with that in one place. Everything goes through the
//! standard library, so that long paths work on Windows as well.

use std::{
    ffi::OsStr,
    fs::{self, File},
    hash::{BuildHasher, RandomState},
    io,
    path::Path,
    thread,
    time::Duration,
};

use tempfile::{NamedTempFile, TempPath};

use crate::error::{Error, ErrorCode, Result};

const TEMP_PREFIX: &str = ".babydeer-";
const TEMP_SUFFIX: &str = ".tmp";

/// Create a file for writing that must not exist yet.
pub fn create_new(path: &Path) -> io::Result<File> {
    File::options().write(true).create_new(true).open(path)
}

/// Create a file with an unused name. It is deleted as soon as the returned path
/// is dropped, unless it has been renamed by then.
///
/// It gets the attributes of any other new file, because it is meant to become
/// one; what the `tempfile` crate creates is private and marked as temporary.
pub fn create_temp(folder: &Path) -> io::Result<(File, TempPath)> {
    tempfile::Builder::new()
        .prefix(TEMP_PREFIX)
        .suffix(TEMP_SUFFIX)
        .make_in(folder, create_new)
        .map(NamedTempFile::into_parts)
}

/// A name for something that gets its real one when it is complete. Nobody can
/// predict it.
pub fn temp_name() -> String {
    let random = RandomState::new().hash_one(0);
    format!("{TEMP_PREFIX}{random:016x}{TEMP_SUFFIX}")
}

/// Whether something with this name was left behind by us, for example because
/// the computer was switched off.
pub fn is_temp_name(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    name.starts_with(TEMP_PREFIX) && name.ends_with(TEMP_SUFFIX)
}

/// Rename a file, but never replace another one.
///
/// The new name is reserved with an empty file first. That is exclusive on every
/// file system, in contrast to renaming with special flags or hard links.
pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    drop(create_new(to)?);
    replace(from, to).inspect_err(|_| {
        // Network drives may report an error although the file has moved.
        if fs::metadata(to).is_ok_and(|m| m.len() == 0) {
            let _ = remove(to);
        }
    })
}

/// Rename a file, replacing one that has the new name. On Windows this works also while
/// another program reads the old one, as long as it allows that, which Baby Deer does.
pub fn replace(from: &Path, to: &Path) -> io::Result<()> {
    insistently(to, || fs::rename(from, to))
}

/// Windows can merge the original DACL and alternate data streams during
/// replacement. Always provide a backup name, including on an unsuccessful move.
pub fn replace_archive(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    if let (Some(old), Some(new)) = (to.to_str(), from.to_str())
        && fs::symlink_metadata(to).is_ok_and(|meta| meta.is_file())
    {
        let backup = to.with_file_name(temp_name());
        let result = insistently(to, || {
            winsafe::ReplaceFile(old, new, backup.to_str(), Default::default()).map_err(|e| {
                if e == winsafe::co::ERROR::ACCESS_DENIED {
                    io::Error::from(io::ErrorKind::PermissionDenied)
                } else {
                    io::Error::other(e.to_string())
                }
            })
        });
        if result.is_ok() {
            let _ = remove(&backup);
        } else if backup.exists() && !to.exists() {
            let _ = rename_new(&backup, to);
        }
        return result;
    }
    replace(from, to)
}

/// Delete a file.
pub fn remove(path: &Path) -> io::Result<()> {
    insistently(path, || fs::remove_file(path))
}

/// Do something that makes `path` go away. Windows refuses that if the file is
/// marked as read-only, or while another program has it open.
pub fn insistently(path: &Path, action: impl Fn() -> io::Result<()>) -> io::Result<()> {
    patiently(|| even_if_read_only(path, &action))
}

fn even_if_read_only(path: &Path, action: impl Fn() -> io::Result<()>) -> io::Result<()> {
    let result = action();
    if cfg!(windows)
        && matches!(&result, Err(e) if e.kind() == io::ErrorKind::PermissionDenied)
        && let Ok(meta) = fs::symlink_metadata(path)
        && meta.permissions().readonly()
    {
        let mut writable = meta.permissions();
        #[allow(clippy::permissions_set_readonly_false, reason = "only on Windows")]
        writable.set_readonly(false);
        fs::set_permissions(path, writable)?;
        return action().inspect_err(|_| {
            let _ = fs::set_permissions(path, meta.permissions());
        });
    }
    result
}

/// Repeat an operation for about a second while it fails because another program
/// has the file open. Virus scanners and search indexers look at every new file.
pub fn patiently<T>(action: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let transient = |e: &io::Error| cfg!(windows) && is_held_by_others(e.raw_os_error());
    retry(action, transient, thread::sleep)
}

/// Windows error codes for a file that somebody else is using.
fn is_held_by_others(code: Option<i32>) -> bool {
    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;
    const LOCK_VIOLATION: i32 = 33;
    const USER_MAPPED_FILE: i32 = 1224;
    matches!(
        code,
        Some(ACCESS_DENIED | SHARING_VIOLATION | LOCK_VIOLATION | USER_MAPPED_FILE)
    )
}

fn retry<T>(
    mut action: impl FnMut() -> io::Result<T>,
    transient: impl Fn(&io::Error) -> bool,
    mut pause: impl FnMut(Duration),
) -> io::Result<T> {
    for milliseconds in [10, 20, 40, 80, 150, 300, 400] {
        match action() {
            Err(e) if transient(&e) => pause(Duration::from_millis(milliseconds)),
            result => return result,
        }
    }
    action()
}

/// Wait until everything written to a file has arrived on the disk. Network
/// drives and quotas may accept all data and report an error only here.
pub fn sync(file: &File) -> io::Result<()> {
    match file.sync_all() {
        #[cfg(target_vendor = "apple")]
        Err(e) if matches!(e.raw_os_error(), Some(22 | 25 | 45 | 102)) => {
            // Only local disks know the thorough method used by Rust.
            Ok(rustix::fs::fsync(file)?)
        }
        // There is nothing to wait for if the file system does not know this.
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput
            ) =>
        {
            Ok(())
        }
        result => result,
    }
}

/// Whether the file system may accept data and tell only when the file is closed
/// that it could not store them, as network drives do. The standard library ignores
/// that, so ask with [`settle`] while there is still something to be saved.
pub fn reports_late(folder: &Path) -> bool {
    imp::reports_late(folder)
}

/// Let a file system that [reports late](reports_late) say now whether it has got
/// all data. In contrast to [`sync`] it need not have reached the disk.
pub fn settle(file: &File) -> io::Result<()> {
    imp::settle(file)
}

/// Make sure that renamed files keep their new names after a power failure, as
/// far as the system offers a way to do that.
pub fn sync_folder(folder: &Path) {
    if cfg!(unix)
        && let Ok(folder) = File::open(folder)
    {
        let _ = folder.sync_all();
    }
}

/// Let nobody else read a file while it is being written if it is to replace one that is
/// not for everybody. In the end [`inherit_access`] takes over the exact permissions.
pub fn keep_private(old: &fs::Metadata, new: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if old.permissions().mode() & 0o004 == 0 {
            fs::set_permissions(new, fs::Permissions::from_mode(0o600))?;
        }
    }
    #[cfg(not(unix))]
    let _ = (old, new);
    Ok(())
}

/// Give a file that is about to replace another one the owner and the permissions
/// of its predecessor, as far as the user may do so.
pub fn inherit_access(_path: &Path, old: &fs::Metadata, new: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt, chown};
        // Never grant set-user-ID or set-group-ID to changed bytes.
        let mut mode = old.mode() & 0o777;
        let current = fs::metadata(new)?;
        if current.uid() != old.uid() {
            let _ = chown(new, Some(old.uid()), None);
        }
        if current.gid() != old.gid() && chown(new, None, Some(old.gid())).is_err() {
            // The rights of one group are no business of another.
            mode &= !0o070;
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Ok(meta) = fs::metadata(new) {
            copy_attributes(
                _path,
                new,
                meta.uid() == old.uid() && meta.gid() == old.gid(),
            );
        }
        fs::set_permissions(new, fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    fs::set_permissions(new, old.permissions())
}

/// Preserve annotations on the archive itself, not privileged attributes or
/// arbitrary metadata from its entries. Attribute support varies across volumes.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn copy_attributes(old: &Path, new: &Path, same_owner: bool) {
    use rustix::fs::{XattrFlags, lgetxattr, llistxattr, lsetxattr};
    use std::os::unix::ffi::OsStrExt;

    let mut names = vec![0_u8; 64 * 1024];
    let Ok(count) = llistxattr(old, names.as_mut_slice()) else {
        return;
    };
    let mut value = vec![0_u8; 64 * 1024];
    for name in names.get(..count).unwrap_or_default().split(|&c| c == 0) {
        let allowed = name.starts_with(b"user.")
            || (same_owner && name == b"system.posix_acl_access")
            || (cfg!(target_os = "macos")
                && (name.starts_with(b"com.apple.metadata:") || name == b"com.apple.FinderInfo"));
        if !allowed {
            continue;
        }
        let key = OsStr::from_bytes(name);
        if let Ok(n) = lgetxattr(old, key, value.as_mut_slice())
            && let Some(bytes) = value.get(..n)
        {
            let _ = lsetxattr(new, key, bytes, XattrFlags::empty());
        }
    }
}

/// Make a file executable for everybody who may read it.
pub fn make_executable(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(path)?.permissions().mode();
        fs::set_permissions(path, fs::Permissions::from_mode(mode | (mode & 0o444) >> 2))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// What a file system can take. Everything unknown is `None`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Capacity {
    /// Bytes this user may still write. Counts as unknown where the number means
    /// little, namely on file systems that compress, and on macOS, which deletes
    /// caches and old snapshots when space runs out.
    pub free: Option<u64>,
    /// Size limit of a single file: almost 4 GiB on FAT32.
    pub largest_file: Option<u64>,
}

impl Capacity {
    /// Ask the file system that `folder` is on.
    pub fn of(folder: &Path) -> Capacity {
        imp::capacity(folder).unwrap_or_default()
    }

    /// Fail if `total` bytes do not fit, the largest file having `largest` bytes.
    pub fn check(&self, total: u64, largest: u64) -> Result<()> {
        if let Some(limit) = self.largest_file
            && largest > limit
        {
            return Err(Self::file_too_large(limit));
        }
        match self.free {
            Some(free) if total > free => Err(Error::new(
                ErrorCode::DiskFull,
                format!("{total} bytes are needed, but only {free} are free"),
            )),
            _ => Ok(()),
        }
    }

    pub(crate) fn file_too_large(limit: u64) -> Error {
        Error::new(
            ErrorCode::FileTooLarge,
            format!("the file system cannot store files of more than {limit} bytes"),
        )
    }
}

/// How much space there is by the numbers, whatever they mean.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Fill {
    /// Of the whole file system.
    pub size: u64,
    /// For this user.
    pub free: u64,
}

impl Fill {
    pub fn of(folder: &Path) -> Option<Fill> {
        // Some network file systems do not know their size and say 0.
        imp::fill(folder).filter(|fill| fill.size > 0)
    }
}

#[cfg(unix)]
fn fill(folder: &Path) -> Option<Fill> {
    let space = rustix::fs::statvfs(folder).ok()?;
    Some(Fill {
        size: space.f_blocks.saturating_mul(space.f_frsize),
        free: space.f_bavail.saturating_mul(space.f_frsize),
    })
}

/// Largest file on FAT32, and as Linux sees it also on FAT16.
const FAT_LIMIT: u64 = u32::MAX as u64;

#[cfg(any(target_os = "linux", target_os = "android"))]
mod imp {
    use nix::errno::Errno;

    pub(super) use super::fill;
    use super::{Capacity, FAT_LIMIT, File, Fill, Path, io, sync};

    /// Magic numbers from `linux/magic.h` and the sources of the file systems.
    const MSDOS: u64 = 0x4d44;
    const COMPRESSING: [u64; 4] = [
        0x9123_683e, // btrfs
        0x2fc1_2fc1, // ZFS
        0xca45_1a4e, // bcachefs
        0x7371_7368, // squashfs
    ];

    pub fn capacity(folder: &Path) -> Option<Capacity> {
        let kind = rustix::fs::statfs(folder).ok()?.f_type as u64 & 0xffff_ffff;
        let is_exact = !COMPRESSING.contains(&kind);
        Some(Capacity {
            free: Fill::of(folder).filter(|_| is_exact).map(|fill| fill.free),
            largest_file: (kind == MSDOS).then_some(FAT_LIMIT),
        })
    }

    /// There are too many kinds to know them all, and asking takes no time where
    /// nothing is held back.
    pub fn reports_late(_folder: &Path) -> bool {
        true
    }

    /// The question is asked whenever a descriptor is closed, even if the file stays
    /// open through another one.
    pub fn settle(file: &File) -> io::Result<()> {
        match nix::unistd::close(file.try_clone()?) {
            Err(Errno::EINTR) => sync(file),
            result => Ok(result?),
        }
    }
}

#[cfg(target_vendor = "apple")]
mod imp {
    pub(super) use super::fill;
    pub use super::sync as settle;
    use super::{Capacity, FAT_LIMIT, Path};

    /// `MNT_LOCAL` in `sys/mount.h`.
    const LOCAL: u32 = 0x1000;

    pub fn reports_late(folder: &Path) -> bool {
        rustix::fs::statfs(folder).map_or(true, |info| info.f_flags & LOCAL == 0)
    }

    pub fn capacity(folder: &Path) -> Option<Capacity> {
        let info = rustix::fs::statfs(folder).ok()?;
        let name = info.f_fstypename.iter().take_while(|&&c| c != 0);
        let is_fat = name.map(|&c| c as u8).eq(*b"msdos");
        Some(Capacity {
            free: None,
            largest_file: is_fat.then_some(FAT_LIMIT),
        })
    }
}

#[cfg(windows)]
mod imp {
    pub use super::sync as settle;
    use super::{Capacity, FAT_LIMIT, Fill, Path};

    pub fn reports_late(folder: &Path) -> bool {
        volume(folder)
            .is_none_or(|volume| winsafe::GetDriveType(Some(&volume)) == winsafe::co::DRIVE::REMOTE)
    }

    fn volume(folder: &Path) -> Option<String> {
        let folder = std::path::absolute(folder).ok()?;
        winsafe::GetVolumePathName(folder.to_str()?).ok()
    }

    pub fn fill(folder: &Path) -> Option<Fill> {
        let (mut free, mut size) = (0, 0);
        let volume = volume(folder)?;
        winsafe::GetDiskFreeSpaceEx(Some(&volume), Some(&mut free), Some(&mut size), None).ok()?;
        Some(Fill { size, free })
    }

    pub fn capacity(folder: &Path) -> Option<Capacity> {
        let volume = volume(folder)?;
        let mut kind = String::new();
        let _ =
            winsafe::GetVolumeInformation(Some(&volume), None, None, None, None, Some(&mut kind));
        Some(Capacity {
            free: Fill::of(folder).map(|fill| fill.free),
            largest_file: match kind.as_str() {
                "FAT32" => Some(FAT_LIMIT),
                "FAT" => Some(FAT_LIMIT / 2),
                _ => None,
            },
        })
    }
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple",
    windows
)))]
mod imp {
    #[cfg(unix)]
    pub(super) use super::fill;
    pub use super::sync as settle;
    use super::{Capacity, Path};

    pub fn reports_late(_folder: &Path) -> bool {
        true
    }

    #[cfg(not(unix))]
    pub fn fill(_folder: &Path) -> Option<super::Fill> {
        None
    }

    pub fn capacity(_folder: &Path) -> Option<Capacity> {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    #[test]
    fn a_file_stays_open_when_it_is_settled() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a");
        let mut file = create_new(&path).unwrap();
        for part in ["one ", "two"] {
            file.write_all(part.as_bytes()).unwrap();
            settle(&file).unwrap();
        }
        assert_eq!(fs::read_to_string(path).unwrap(), "one two");
    }

    #[test]
    fn renaming_never_replaces_unless_asked_to() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        let e = rename_new(&a, &b).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&b).unwrap(), b"b");
        replace(&a, &b).unwrap();
        assert_eq!(fs::read(&b).unwrap(), b"a");

        rename_new(&b, &a).unwrap();
        assert_eq!(fs::read(&a).unwrap(), b"a");
        // The reserved name is given up again if there is nothing to rename.
        rename_new(&dir.path().join("missing"), &b).unwrap_err();
        assert!(!b.exists());
    }

    #[test]
    fn temporary_files_disappear_unless_renamed() {
        let dir = tempfile::tempdir().unwrap();
        let (_, dropped) = create_temp(dir.path()).unwrap();
        let name = dropped.file_name().unwrap().to_owned();
        assert!(is_temp_name(&name));
        assert!(is_temp_name(OsStr::new(&temp_name())));
        assert_ne!(temp_name(), temp_name());
        assert!(!is_temp_name(OsStr::new(".babydeer-notes.txt")));
        drop(dropped);
        let (_, renamed) = create_temp(dir.path()).unwrap();
        rename_new(&renamed, &dir.path().join("final")).unwrap();
        drop(renamed);
        let left: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["final"]);
    }

    #[test]
    fn read_only_files_can_be_replaced_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let (new, old) = (dir.path().join("new"), dir.path().join("old"));
        for path in [&new, &old] {
            fs::write(path, path.as_os_str().as_encoded_bytes()).unwrap();
            let mut permissions = fs::metadata(path).unwrap().permissions();
            permissions.set_readonly(true);
            fs::set_permissions(path, permissions).unwrap();
        }
        replace(&new, &old).unwrap();
        remove(&old).unwrap();
        assert!(!new.exists() && !old.exists());
    }

    #[test]
    fn waits_for_other_programs_but_not_forever() {
        // Somebody else has the file open for the first `busy` attempts.
        let attempt = |busy: usize, code: i32| {
            let (mut attempts, mut waited) = (0, Duration::ZERO);
            let result = retry(
                || {
                    attempts += 1;
                    if attempts > busy {
                        Ok(())
                    } else {
                        Err(io::Error::from_raw_os_error(code))
                    }
                },
                |e| is_held_by_others(e.raw_os_error()),
                |pause| waited += pause,
            );
            (result.is_ok(), attempts, waited.as_millis())
        };
        assert_eq!(attempt(0, 32), (true, 1, 0));
        assert_eq!(attempt(3, 32), (true, 4, 70));
        assert_eq!(attempt(100, 5), (false, 8, 1000));
        // A missing file does not come back by waiting.
        assert_eq!(attempt(100, 2), (false, 1, 0));
    }

    #[test]
    fn capacity_tells_what_cannot_fit() {
        let code = |c: Capacity, total, largest| c.check(total, largest).err().map(|e| e.code());
        let unknown = Capacity::default();
        assert_eq!(code(unknown, u64::MAX, u64::MAX), None);
        let stick = Capacity {
            free: Some(10 << 30),
            largest_file: Some(FAT_LIMIT),
        };
        assert_eq!(code(stick, 9 << 30, 1 << 30), None);
        assert_eq!(code(stick, 11 << 30, 1 << 30), Some(ErrorCode::DiskFull));
        assert_eq!(code(stick, 5 << 30, 5 << 30), Some(ErrorCode::FileTooLarge));
        // Asking a real file system must at least not refuse what is certain to fit.
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(code(Capacity::of(dir.path()), 1, 1), None);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn archive_annotations_survive_a_replacement() {
        use rustix::fs::{XattrFlags, getxattr, setxattr};
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("before");
        let new = dir.path().join("after");
        fs::write(&old, "before").unwrap();
        fs::write(&new, "after").unwrap();
        let key = "user.babydeer-comment";
        if let Err(err) = setxattr(&old, key, b"kept", XattrFlags::empty()) {
            if err == rustix::io::Errno::NOTSUP {
                return;
            }
            panic!("{err}");
        }
        inherit_access(&old, &fs::metadata(&old).unwrap(), &new).unwrap();
        replace_archive(&new, &old).unwrap();
        let mut bytes = [0; 4];
        getxattr(&old, key, &mut bytes[..]).unwrap();
        assert_eq!(&bytes, b"kept");
    }

    #[cfg(unix)]
    #[test]
    fn a_replacement_has_the_permissions_of_its_predecessor() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (old, new) = (dir.path().join("old"), dir.path().join("new"));
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        fs::write(&old, "").unwrap();
        fs::write(&new, "").unwrap();
        fs::set_permissions(&old, fs::Permissions::from_mode(0o640)).unwrap();
        inherit_access(&old, &fs::metadata(&old).unwrap(), &new).unwrap();
        assert_eq!(mode(&new), 0o640);
        make_executable(&new).unwrap();
        assert_eq!(mode(&new), 0o750);
    }
}
