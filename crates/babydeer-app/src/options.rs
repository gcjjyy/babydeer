//! Choices that settings, jobs and the command line have in common.

use std::collections::BTreeMap;

use babydeer_core::{
    Error, Result, extract,
    format::{FormatInfo, WriteCaps},
    source::SharedSource,
};
use serde::{Deserialize, Serialize};

/// Whether to extract into a folder named after the archive.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FolderMode {
    /// Only if there are several items at the top of the archive.
    #[default]
    Smart,
    Always,
    Never,
}

impl From<FolderMode> for extract::FolderMode {
    fn from(mode: FolderMode) -> Self {
        match mode {
            FolderMode::Smart => extract::FolderMode::Smart,
            FolderMode::Always => extract::FolderMode::Always,
            FolderMode::Never => extract::FolderMode::Never,
        }
    }
}

/// What to do about files that exist already.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConflictPolicy {
    #[default]
    Ask,
    /// Keep both; the new file gets a number.
    Rename,
    Overwrite,
    /// Replace only files older than the new ones.
    Newer,
    /// Replace only files newer than the new ones.
    Older,
    Skip,
    /// Give up before anything is written.
    Fail,
}

/// How to write a new archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CreateOptions {
    /// Id of a format, e.g. `"tar.gz"`. When an archive is changed, it tells which format
    /// the method and the cipher were chosen for; empty for that of the archive.
    pub format: String,
    /// 0 stores without compression, 9 makes the smallest archive.
    pub level: u8,
    /// Ids from the format's [`WriteCaps`];
    /// `None` for its default.
    pub method: Option<String>,
    pub cipher: Option<String>,
    pub encrypt_names: bool,
    pub solid: Option<bool>,
    /// Split into parts of this many bytes.
    pub volume_size: Option<u64>,
    /// Values for what only this format has, see [`WriteCaps::extra`]. What is
    /// missing has its default.
    pub extra: BTreeMap<String, String>,
    /// Test the archive when it is finished.
    pub test: bool,
    /// Move the originals to the trash if the archive passed its test.
    pub trash_source: bool,
}

/// A program for Windows that extracts itself, for people without an archiver.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SelfExtractor {
    /// Title of its window; empty for the name of the archive.
    pub title: String,
    /// Shown before extracting.
    pub message: String,
    /// Suggested folder, which may begin with `%Desktop%`, `%Documents%`, `%Temp%` or
    /// `%ProgramFiles%`; empty for the folder the program is in.
    pub folder: String,
    /// Entry to start afterwards.
    pub run: Option<String>,
}

impl SelfExtractor {
    /// Whether archives of this format can extract themselves, in this build of Baby Deer.
    pub fn is_available(format: &FormatInfo) -> bool {
        babydeer_sfx::is_available() && babydeer_sfx::FORMATS.contains(&format.id)
    }

    /// The program to put in front of an archive.
    pub(crate) fn stub(&self, format: &FormatInfo) -> Result<SharedSource> {
        let config = babydeer_sfx::Config {
            title: self.title.trim().to_owned(),
            message: self.message.trim().to_owned(),
            folder: self.folder.trim().to_owned(),
            run: self.entry_to_run(),
            language: None,
        };
        let stub = babydeer_sfx::stub(&config)?;
        if !Self::is_available(format) {
            return Err(Error::unsupported_operation(format!(
                "{} archives cannot be self-extracting; use zip, 7z, egg or alz",
                format.name
            )));
        }
        Ok(stub)
    }

    /// The name as it is in the archive, however it was typed.
    pub(crate) fn entry_to_run(&self) -> Option<String> {
        let name = self.run.as_deref()?.trim().replace('\\', "/");
        let name = name.trim_start_matches("./").trim_start_matches('/');
        (!name.is_empty()).then(|| name.to_owned())
    }
}

/// Fast enough for everyday use, and what other programs call "normal".
pub const DEFAULT_LEVEL: u8 = 5;

impl Default for CreateOptions {
    fn default() -> Self {
        CreateOptions {
            format: "zip".into(),
            level: DEFAULT_LEVEL,
            method: None,
            cipher: None,
            encrypt_names: false,
            solid: None,
            volume_size: None,
            extra: BTreeMap::new(),
            test: false,
            trash_source: false,
        }
    }
}

impl CreateOptions {
    /// The same for another format, as far as it knows them. What it does not is as
    /// usual there.
    #[must_use]
    pub fn fitted_to(&self, format: &FormatInfo) -> Self {
        let caps = format.write.unwrap_or(WriteCaps::NONE);
        let method = |id: &String| caps.methods.iter().any(|m| m.id == id);
        let cipher = |id: &String| caps.encryption.iter().any(|c| c.id == id);
        let extra = self.extra.iter().filter(|(key, value)| {
            !value.is_empty() && caps.extra.iter().any(|known| known.key == *key)
        });
        CreateOptions {
            format: format.id.to_owned(),
            method: self.method.clone().filter(method),
            cipher: self.cipher.clone().filter(cipher),
            encrypt_names: self.encrypt_names && caps.encrypt_names,
            solid: self.solid.filter(|_| caps.solid),
            volume_size: self.volume_size.filter(|_| caps.volumes),
            extra: extra.map(|(k, v)| (k.clone(), v.clone())).collect(),
            ..*self
        }
    }

    /// In the form the engine takes, without a password and a comment.
    pub fn to_engine(&self) -> babydeer_core::writer::CreateOptions {
        babydeer_core::writer::CreateOptions {
            method: self.method.clone(),
            level: self.level,
            encryption: self.cipher.clone(),
            encrypt_names: self.encrypt_names,
            solid: self.solid,
            volume_size: self.volume_size,
            extra: self.extra.clone(),
            ..babydeer_core::writer::CreateOptions::default()
        }
    }
}
