//! Noticing that a file has been changed or replaced.

use std::{
    fs::{self, File, Metadata},
    path::Path,
    time::SystemTime,
};

/// What a file looked like at some point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stamp {
    pub len: u64,
    modified: Option<SystemTime>,
    /// Tells a file from another one that has taken its place.
    created: Option<SystemTime>,
}

impl Stamp {
    pub fn of(path: &Path) -> Option<Stamp> {
        fs::metadata(path).ok().map(Stamp::from)
    }

    pub fn of_file(file: &File) -> Option<Stamp> {
        file.metadata().ok().map(Stamp::from)
    }
}

impl From<Metadata> for Stamp {
    fn from(meta: Metadata) -> Self {
        Stamp {
            len: meta.len(),
            modified: meta.modified().ok(),
            created: meta.created().ok(),
        }
    }
}
