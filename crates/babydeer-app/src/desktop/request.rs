//! What a window asks for.

use std::path::PathBuf;

use babydeer_core::Password;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{
    jobs::Algorithm,
    options::{ConflictPolicy, CreateOptions, FolderMode, SelfExtractor},
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpenRequest {
    #[serde(with = "crate::paths")]
    pub path: PathBuf,
    /// A wrong one is refused, even if the names can be read without it.
    #[serde(with = "secret")]
    pub password: Option<Password>,
    /// Encoding of the names instead of the detected one.
    pub encoding: Option<String>,
}

/// What to do in the background. The rest comes from the settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum JobRequest {
    Extract {
        #[serde(with = "crate::paths")]
        archives: Vec<PathBuf>,
        entries: Option<Vec<String>>,
        base: Option<String>,
        #[serde(with = "crate::paths")]
        destination: Option<PathBuf>,
        folder: FolderMode,
        conflicts: ConflictPolicy,
        #[serde(with = "secret")]
        password: Option<Password>,
        encoding: Option<String>,
        open_folder: bool,
        trash_archive: bool,
    },
    Create {
        #[serde(with = "crate::paths")]
        inputs: Vec<PathBuf>,
        #[serde(with = "crate::paths")]
        output: Option<PathBuf>,
        each: bool,
        options: CreateOptions,
        #[serde(with = "secret")]
        password: Option<Password>,
        /// Only a keyring entry name crosses the window boundary.
        saved_password: Option<String>,
        comment: Option<String>,
        exclude: Vec<String>,
        self_extracting: Option<SelfExtractor>,
        conflicts: ConflictPolicy,
    },
    Edit {
        /// Number of an open archive.
        archive: u64,
        change: ArchiveChange,
    },
    Test {
        #[serde(with = "crate::paths")]
        archives: Vec<PathBuf>,
        #[serde(with = "secret")]
        password: Option<Password>,
    },
    Convert {
        #[serde(with = "crate::paths")]
        archives: Vec<PathBuf>,
        #[serde(with = "crate::paths")]
        destination: Option<PathBuf>,
        options: CreateOptions,
        #[serde(with = "secret")]
        password: Option<Password>,
        new_password: PasswordChoice,
        conflicts: ConflictPolicy,
    },
    Repair {
        #[serde(with = "crate::paths")]
        archive: PathBuf,
    },
    Hash {
        #[serde(with = "crate::paths")]
        files: Vec<PathBuf>,
        algorithms: Vec<Algorithm>,
    },
    HashEntries {
        archive: u64,
        entries: Option<Vec<String>>,
        algorithms: Vec<Algorithm>,
    },
    /// Compare files with the lists of checksums that name them.
    Verify {
        #[serde(with = "crate::paths")]
        lists: Vec<PathBuf>,
    },
    /// Put entries on the clipboard as files.
    Copy { archive: u64, entries: Vec<String> },
}

/// The password of an archive that is made from another one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum PasswordChoice {
    Keep,
    None,
    Saved {
        id: String,
    },
    Set {
        #[serde(with = "secret")]
        password: Option<Password>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ArchiveChange {
    Add {
        #[serde(with = "crate::paths")]
        files: Vec<PathBuf>,
        folder: String,
        options: CreateOptions,
    },
    Delete {
        entries: Vec<String>,
    },
    /// `name` replaces the last part of the path.
    Rename {
        entry: String,
        name: String,
    },
    CreateFolder {
        path: String,
    },
    Comment {
        text: Option<String>,
    },
    /// Encrypt everything again, or decrypt it for good.
    Password {
        #[serde(with = "secret")]
        password: Option<Password>,
        /// `None` means the usual one.
        cipher: Option<String>,
        encrypt_names: bool,
    },
    /// Take over what became of entries that were opened with other programs.
    Update {
        entries: Vec<String>,
    },
}

/// Passwords come from the window and never go there.
mod secret {
    use super::*;

    /// The empty field of a form means that there is no password.
    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Password>, D::Error> {
        let text = Option::<String>::deserialize(from)?;
        Ok(text.filter(|t| !t.is_empty()).map(Password::new))
    }

    pub fn serialize<S: Serializer>(_: &Option<Password>, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_none()
    }
}
