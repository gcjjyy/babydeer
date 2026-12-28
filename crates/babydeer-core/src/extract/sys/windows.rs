//! Folders on Windows: a path that cannot come to mean something else, because
//! Windows does not let anybody rename or delete a folder that is in use.

use std::{
    ffi::OsStr,
    fs::{self, File, OpenOptions, Permissions},
    io,
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt, symlink_dir, symlink_file},
    },
    path::{Path, PathBuf},
};

use tempfile::TempPath;

use super::{Access, FileId, Found, Kind, plain};
use crate::{
    fsutil::{insistently, patiently},
    origin::OriginMark,
};

/// Longest path in UTF-16 units, leaving some room for the system itself.
pub const MAX_PATH_LEN: usize = 32_000;

pub fn path_len(path: &Path) -> usize {
    path.as_os_str().encode_wide().count()
}

const ERROR_INVALID_FUNCTION: i32 = 1;
const ERROR_ACCESS_DENIED: i32 = 5;
const ERROR_SHARING_VIOLATION: i32 = 32;
const ERROR_NOT_SUPPORTED: i32 = 50;
const ERROR_PRIVILEGE_NOT_HELD: i32 = 1314;

const FILE_READ_ATTRIBUTES: u32 = 0x80;
const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
const FILE_SHARE_READ: u32 = 1;
const FILE_SHARE_WRITE: u32 = 2;
/// Needed to open folders.
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
/// Open a link itself, not what it leads to.
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

const READ_ONLY: u32 = 0x01;
const HIDDEN: u32 = 0x02;
const SYSTEM: u32 = 0x04;
const ARCHIVE: u32 = 0x20;

#[derive(Debug)]
pub struct Folder {
    path: PathBuf,
    id: FileId,
    /// Holds the folder in place.
    _open: File,
}

/// Options that open a file, folder or link itself.
fn itself() -> OpenOptions {
    let mut options = File::options();
    options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
    options
}

impl Folder {
    /// Whether there are marks for folders, and not only for files.
    pub const CAN_BE_MARKED: bool = false;

    /// Open the folder a path leads to. The path must be absolute, with all
    /// links resolved.
    pub fn open(path: &Path) -> io::Result<Folder> {
        Self::open_real(path.to_path_buf())?
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotADirectory))
    }

    fn open_real(path: PathBuf) -> io::Result<Option<Folder>> {
        let holding = itself()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&path);
        let open = match holding {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            // Somebody is about to rename it, or we may work in it but not list
            // it. Then the checks have to do without its protection.
            Err(e)
                if matches!(
                    e.raw_os_error(),
                    Some(ERROR_SHARING_VIOLATION | ERROR_ACCESS_DENIED)
                ) =>
            {
                itself().access_mode(FILE_READ_ATTRIBUTES).open(&path)?
            }
            result => result?,
        };
        // Links to folders do not count as folders here.
        if !open.metadata()?.is_dir() {
            return Ok(None);
        }
        Ok(Some(Folder {
            id: FileId::of(&open)?,
            path,
            _open: open,
        }))
    }

    pub fn id(&self) -> FileId {
        self.id
    }

    /// Where something in this folder is, for functions that want a path.
    fn path_of(&self, name: &OsStr) -> io::Result<PathBuf> {
        Ok(self.path.join(plain(name)?))
    }

    /// Open a folder in this one. `None` if the name does not exist or is
    /// something else, for example a link to a folder.
    pub fn enter(&self, name: &OsStr) -> io::Result<Option<Folder>> {
        Self::open_real(self.path_of(name)?)
    }

    pub fn look(&self, name: &OsStr) -> io::Result<Option<Found>> {
        let open = match itself().access_mode(0).open(self.path_of(name)?) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            result => result?,
        };
        let meta = open.metadata()?;
        let kind = meta.file_type();
        Ok(Some(Found {
            kind: if kind.is_symlink() {
                Kind::Link
            } else if kind.is_dir() {
                Kind::Folder
            } else if kind.is_file() {
                Kind::File
            } else {
                Kind::Other
            },
            id: FileId::of(&open)?,
            size: meta.len(),
            modified: meta.modified().ok().and_then(crate::time::from_system_time),
            attributes: meta.file_attributes(),
        }))
    }

    pub fn make_folder(&self, name: &OsStr, _access: Access) -> io::Result<()> {
        fs::create_dir(self.path_of(name)?)
    }

    /// Only files inherit the deny ACE. Applying X to directories too would
    /// deny traversal. Never pass archive names to a shell.
    /// https://learn.microsoft.com/windows-server/administration/windows-commands/icacls
    /// https://learn.microsoft.com/windows/win32/secauthz/ace-inheritance-rules
    pub fn deny_execution(&self) -> io::Result<()> {
        // Hold it without delete sharing, even when open_real had to fall
        // back to a metadata-only handle. Never follow a substituted link.
        let held = itself()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&self.path)?;
        let metadata = held.metadata()?;
        if FileId::of(&held)? != self.id
            || !metadata.is_dir()
            || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || fs::read_dir(&self.path)?.next().is_some()
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Self::deny(&self.path, "*S-1-1-0:(OI)(IO)(X)")
    }

    fn deny(path: &Path, rule: &str) -> io::Result<()> {
        use std::{
            os::windows::process::CommandExt,
            process::{Command, Stdio},
        };
        let root = std::env::var_os("SystemRoot").ok_or(io::ErrorKind::NotFound)?;
        let system = Path::new(&root).join("System32");
        let status = Command::new(system.join("icacls.exe"))
            .current_dir(&system)
            .creation_flags(0x08000000)
            .arg(path)
            .args(["/deny", rule, "/L", "/Q"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(io::ErrorKind::PermissionDenied.into())
        }
    }

    /// An ACL operation can appear to succeed on a filesystem that ignores
    /// it. Check each empty draft with this user's token before writing data.
    pub fn restrict_draft(&self, name: &OsStr, id: FileId) -> io::Result<()> {
        const FILE_EXECUTE: u32 = 0x20;
        let path = self.path_of(name)?;
        // Test an ordinary file open, without backup privileges.
        let denied = || match File::options()
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .access_mode(FILE_EXECUTE)
            .open(&path)
        {
            Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED) => Ok(true),
            Err(e) => Err(e),
            Ok(_) => Ok(false),
        };
        if denied()? {
            return Ok(());
        }
        // If the denial did not take effect through inheritance, apply it
        // directly. Pin the empty draft and refuse links or substitutions.
        let held = File::options()
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&path)?;
        let meta = held.metadata()?;
        if FileId::of(&held)? != id
            || !meta.is_file()
            || meta.len() != 0
            || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || winapi_util::file::information(&held)?.number_of_links() != 1
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Self::deny(&path, "*S-1-1-0:(X)")?;
        if !denied()? {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }

    /// Create a file for writing.
    pub fn make_file(&self, name: &OsStr, access: Access) -> io::Result<File> {
        File::options()
            .write(true)
            .create_new(true)
            .attributes(access.bits() & !READ_ONLY)
            .open(self.path_of(name)?)
    }

    pub fn open_file(&self, name: &OsStr) -> io::Result<File> {
        let file = File::options()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.path_of(name)?)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        Ok(file)
    }

    /// Open a folder in this one to change its times and attributes.
    pub fn handle(&self, name: &OsStr) -> io::Result<File> {
        let open = itself()
            .access_mode(FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES)
            .open(self.path_of(name)?)?;
        if !open.metadata()?.is_dir() {
            return Err(io::Error::from(io::ErrorKind::NotADirectory));
        }
        Ok(open)
    }

    pub fn make_link(&self, name: &OsStr, target: &str, to_folder: bool) -> io::Result<()> {
        let (target, link) = (target.replace('/', "\\"), self.path_of(name)?);
        if to_folder {
            symlink_dir(target, &link)?;
        } else {
            symlink_file(target, &link)?;
        }
        // Wine says that it has made a link, but there is none.
        match fs::symlink_metadata(&link) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                Err(io::Error::from_raw_os_error(ERROR_NOT_SUPPORTED))
            }
            _ => Ok(()),
        }
    }

    pub fn read_link(&self, name: &OsStr) -> io::Result<PathBuf> {
        fs::read_link(self.path_of(name)?)
    }

    /// Give a file another name.
    pub fn make_hard_link(&self, name: &OsStr, source: &Folder, old: &OsStr) -> io::Result<()> {
        fs::hard_link(source.path_of(old)?, self.path_of(name)?)
    }

    /// Move something here unless the name is in use.
    pub fn take(&self, name: &OsStr, from: &Folder, old: &OsStr) -> io::Result<()> {
        let (from, to) = (from.path_of(old)?, self.path_of(name)?);
        let meta = fs::symlink_metadata(&from)?;
        patiently(|| {
            // The standard library can only rename with replacement.
            let mut file = TempPath::try_from_path(&from)?;
            file.disable_cleanup(true);
            file.persist_noclobber(&to).map_err(|e| e.error)
        })?;
        // That has cleared the attributes.
        if meta.file_attributes() & (READ_ONLY | HIDDEN | SYSTEM) != 0 {
            fs::set_permissions(&to, meta.permissions())?;
        }
        Ok(())
    }

    /// Move something here in place of the file that has the name now.
    pub fn replace(&self, name: &OsStr, from: &Folder, old: &OsStr) -> io::Result<()> {
        let (from, to) = (from.path_of(old)?, self.path_of(name)?);
        insistently(&to, || fs::rename(&from, &to))
    }

    /// Mark something in this folder, which is open as `file`, as downloaded.
    pub fn mark(&self, name: &OsStr, _file: &File, origin: &OriginMark) -> io::Result<()> {
        origin.apply(&self.path_of(name)?)
    }

    pub fn remove_file(&self, name: &OsStr) -> io::Result<()> {
        let path = self.path_of(name)?;
        insistently(&path, || match fs::remove_file(&path) {
            // Links to folders are removed like folders.
            Err(e) if fs::symlink_metadata(&path).is_ok_and(|m| m.is_symlink()) => {
                fs::remove_dir(&path).map_err(|_| e)
            }
            result => result,
        })
    }

    /// Remove an empty folder.
    pub fn remove_folder(&self, name: &OsStr) -> io::Result<()> {
        let path = self.path_of(name)?;
        patiently(|| fs::remove_dir(&path))
    }
}

impl FileId {
    pub fn of(file: &File) -> io::Result<FileId> {
        let info = winapi_util::file::information(file)?;
        Ok(FileId(info.volume_serial_number(), info.file_index()))
    }
}

impl Access {
    /// The attributes a user can set. Others, for example that a file is
    /// compressed or in the cloud, describe how the original was stored.
    fn bits(self) -> u32 {
        match self {
            Access::Usual => 0,
            Access::Stored(bits) | Access::Exact(bits) | Access::Inherited(bits) => {
                bits & (READ_ONLY | HIDDEN | SYSTEM | ARCHIVE)
            }
        }
    }

    /// Set those attributes that something could not be created with.
    pub fn finish(self, file: &File, is_folder: bool) -> io::Result<()> {
        let bits = self.bits();
        let special = if is_folder { HIDDEN | SYSTEM } else { 0 };
        if bits & (special | READ_ONLY) == 0 {
            return Ok(());
        }
        let mut permissions = if is_folder {
            permissions_with(bits)?
        } else {
            file.metadata()?.permissions()
        };
        // For a folder this only means that the Explorer shows a special icon.
        permissions.set_readonly(bits & READ_ONLY != 0);
        file.set_permissions(permissions)
    }
}

/// The standard library only sets attributes that it has seen somewhere.
fn permissions_with(bits: u32) -> io::Result<Permissions> {
    let sample = tempfile::Builder::new().make(|path| {
        File::options()
            .write(true)
            .create_new(true)
            .attributes(bits & !READ_ONLY)
            .open(path)
    })?;
    Ok(sample.as_file().metadata()?.permissions())
}

/// Whether this error means that there can be no symbolic links here. Windows
/// allows them only to administrators and in "developer mode".
pub fn links_are_unsupported(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(ERROR_PRIVILEGE_NOT_HELD | ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED)
    )
}
