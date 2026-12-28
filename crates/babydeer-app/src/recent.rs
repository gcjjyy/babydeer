//! Recently opened archives.

use std::path::{Path, PathBuf};

use babydeer_core::{Result, display::visible};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::{
    names::file_name,
    store::{Content, JsonFile},
};

/// Older ones are forgotten.
pub const MAX_RECENT: usize = 20;

/// An archive the user has opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Recent {
    #[serde(with = "crate::paths")]
    pub path: PathBuf,
    /// For showing it.
    pub name: String,
    /// Id of the format.
    pub format: String,
    pub opened_at: Timestamp,
    /// `false` if it has been moved or deleted, or its disk is not connected.
    pub exists: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    #[serde(with = "crate::paths")]
    path: PathBuf,
    format: String,
    opened_at: Timestamp,
}

pub(crate) struct RecentFile(JsonFile);

impl RecentFile {
    pub fn new(path: PathBuf) -> Self {
        RecentFile(JsonFile::for_convenience(path))
    }

    /// Most recent first. The list is only a convenience, so if it cannot be
    /// read it is empty.
    pub fn list(&self) -> Vec<Recent> {
        let stored = match self.0.read() {
            Ok(Content::Value(value)) => serde_json::from_value(value).unwrap_or_default(),
            _ => Vec::<Stored>::new(),
        };
        stored
            .into_iter()
            .map(|s| Recent {
                name: visible(&file_name(&s.path)).into_owned(),
                exists: s.path.is_file(),
                path: s.path,
                format: s.format,
                opened_at: s.opened_at,
            })
            .collect()
    }

    pub fn add(&self, path: &Path, format: &str) -> Result<()> {
        let path = std::path::absolute(path)?;
        self.0.update(|value| {
            let mut list: Vec<Stored> = serde_json::from_value(value.take()).unwrap_or_default();
            list.retain(|s| s.path != path);
            let new = Stored {
                path,
                format: format.to_owned(),
                opened_at: Timestamp::now(),
            };
            list.insert(0, new);
            list.truncate(MAX_RECENT);
            *value = serde_json::to_value(list).unwrap_or_default();
            Ok(())
        })
    }

    pub fn clear(&self) -> Result<()> {
        self.0.update(|value| {
            // Nothing to write if there never was a list.
            if !value.is_null() {
                *value = serde_json::json!([]);
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_short_and_without_repetitions() {
        let dir = tempfile::tempdir().unwrap();
        let recent = RecentFile::new(dir.path().join("recent.json"));
        assert!(recent.list().is_empty());
        std::fs::write(dir.path().join("7.zip"), "").unwrap();
        for i in 0..25 {
            let path = dir.path().join(format!("{i}.zip"));
            recent.add(&path, "zip").unwrap();
        }
        recent.add(&dir.path().join("7.zip"), "zip").unwrap();
        let list = recent.list();
        assert_eq!(list.len(), MAX_RECENT);
        assert_eq!((list[0].name.as_str(), list[0].exists), ("7.zip", true));
        assert_eq!((list[1].name.as_str(), list[1].exists), ("24.zip", false));
        assert_eq!(list.iter().filter(|r| r.name == "7.zip").count(), 1);
        recent.clear().unwrap();
        assert!(recent.list().is_empty());
    }
}
