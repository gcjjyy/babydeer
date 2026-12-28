//! Free space in the destination.

use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use crate::{
    error::{Error, ErrorCode, Result, ResultExt},
    fsutil::{self, Capacity, Fill},
};

/// Sees to it that an archive which does not tell how much is in it, or lies about
/// it, does not fill the disk to the last byte. That is what a decompression bomb
/// is about, and other programs need some space to go on.
#[derive(Debug)]
pub struct Space {
    folder: PathBuf,
    /// Bytes that have to stay free, `None` if the system does not tell.
    reserve: Option<u64>,
    /// How much may be written before it is worth looking again.
    checked_up_to: AtomicU64,
    largest_file: Option<u64>,
    reports_late: bool,
}

impl Space {
    pub fn of(folder: &Path) -> Space {
        let fill = Fill::of(folder);
        Space {
            folder: folder.to_path_buf(),
            // Little was free already: then most of it may be used nevertheless.
            reserve: fill.map(|f| (f.size / 100).min(1 << 30).min(f.free / 4)),
            checked_up_to: AtomicU64::new(0),
            largest_file: Capacity::of(folder).largest_file,
            reports_late: fsutil::reports_late(folder),
        }
    }

    /// Fail if a file of this size cannot exist here.
    pub fn check_file(&self, size: Option<u64>) -> Result<()> {
        match self.largest_file {
            Some(limit) if size.is_some_and(|size| size > limit) => {
                Err(Capacity::file_too_large(limit))
            }
            _ => Ok(()),
        }
    }

    /// Fail if the data of a file have been refused although writing seemed to work.
    /// Call before the file takes the place of another one.
    pub fn check_written(&self, file: &File) -> io::Result<()> {
        match self.reports_late {
            true => fsutil::settle(file),
            false => Ok(()),
        }
    }

    /// Call before writing something that nobody has announced; `produced` is the
    /// size of everything so far.
    pub fn check(&self, produced: u64) -> Result<()> {
        let Some(reserve) = self.reserve else {
            return Ok(());
        };
        if produced < self.checked_up_to.load(Ordering::Relaxed) {
            return Ok(());
        }
        let step = (reserve / 4).clamp(1 << 20, 64 << 20);
        self.checked_up_to
            .store(produced.saturating_add(step), Ordering::Relaxed);
        match Fill::of(&self.folder) {
            Some(fill) if fill.free < reserve => {
                let message = format!("only {} MiB are left on the disk", fill.free >> 20);
                Err(Error::new(ErrorCode::DiskFull, message)).at_path(&self.folder)
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_bytes_of_a_disk_are_not_for_surprises() {
        let dir = tempfile::tempdir().unwrap();
        let mut space = Space::of(dir.path());
        space.check(1 << 50).unwrap();

        space.reserve = Some(u64::MAX);
        space.checked_up_to = AtomicU64::new(100);
        space.check(99).unwrap();
        if Fill::of(dir.path()).is_some() {
            let e = space.check(100).unwrap_err();
            assert_eq!(e.code(), ErrorCode::DiskFull);
            assert_eq!(e.path(), Some(dir.path()));
        }
        // It takes a while until somebody looks again.
        space.check(101).unwrap();
    }

    #[test]
    fn a_file_may_be_too_large_for_the_file_system() {
        let space = Space {
            folder: PathBuf::new(),
            reserve: None,
            checked_up_to: AtomicU64::new(0),
            largest_file: Some(100),
            reports_late: false,
        };
        space.check_file(None).unwrap();
        space.check_file(Some(100)).unwrap();
        let e = space.check_file(Some(101)).unwrap_err();
        assert_eq!(e.code(), ErrorCode::FileTooLarge);
    }
}
