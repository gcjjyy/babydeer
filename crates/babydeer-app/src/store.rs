//! Small JSON files that several running programs share.

use std::{
    fs::{self, File},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

use babydeer_core::{Error, ErrorCode, Result, ResultExt, fsutil};
use serde_json::Value;

/// Nothing of ours is ever larger; a file that is got there by mistake.
pub(crate) const MAX_LEN: u64 = 16 << 20;

#[derive(Debug)]
pub(crate) struct JsonFile {
    path: PathBuf,
    /// Whether changes have to survive a power failure.
    durable: bool,
}

/// What was found in a file.
pub(crate) enum Content {
    Missing,
    Value(Value),
    /// Not JSON. The file was renamed to this path, if that was possible.
    Damaged(Option<PathBuf>),
}

impl JsonFile {
    pub fn new(path: PathBuf) -> Self {
        JsonFile {
            path,
            durable: true,
        }
    }

    /// For what nobody would miss. Waiting for a busy disk can take seconds.
    pub fn for_convenience(path: PathBuf) -> Self {
        JsonFile {
            path,
            durable: false,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn read(&self) -> Result<Content> {
        let mut text = Vec::new();
        match File::open(&self.path) {
            Ok(file) => file
                .take(MAX_LEN + 1)
                .read_to_end(&mut text)
                .at_path(&self.path)?,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Content::Missing),
            Err(e) => return Err(Error::from(e).with_path(&self.path)),
        };
        // Some Windows editors put this mark in front of UTF-8 text.
        let text = text.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&text);
        if text.trim_ascii().is_empty() {
            return Ok(Content::Missing);
        }
        match serde_json::from_slice(text) {
            Ok(value) => Ok(Content::Value(value)),
            Err(_) => Ok(Content::Damaged(self.set_aside())),
        }
    }

    /// Change the content while no other process does. Nothing is written if
    /// `change` leaves the value as it is.
    pub fn update(&self, change: impl FnOnce(&mut Value) -> Result<()>) -> Result<()> {
        let folder = self
            .path
            .parent()
            .ok_or_else(|| Error::internal("the file has no folder"))?;
        fs::create_dir_all(folder).at_path(folder)?;
        let _lock = self.lock()?;
        let before = match self.read()? {
            Content::Value(value) => value,
            Content::Missing | Content::Damaged(_) => Value::Null,
        };
        let mut value = before.clone();
        change(&mut value)?;
        if value == before {
            return Ok(());
        }
        self.write(&value)
    }

    /// Held until the returned file is closed. File systems without locks are
    /// rare and simultaneous changes even more so, hence no error then.
    fn lock(&self) -> Result<File> {
        let path = self.path.with_extension("lock");
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .at_path(&path)?;
        let _ = file.lock();
        Ok(file)
    }

    pub fn write(&self, value: &Value) -> Result<()> {
        // A link to a file somewhere else, as people have it who keep their
        // settings under version control, has to stay a link.
        let target = fs::canonicalize(&self.path).unwrap_or_else(|_| self.path.clone());
        let folder = target
            .parent()
            .ok_or_else(|| Error::internal("the file has no folder"))?;
        let mut text =
            serde_json::to_string_pretty(value).map_err(|e| Error::internal(e.to_string()))?;
        text.push('\n');
        let (mut file, new) = fsutil::create_temp(folder).at_path(folder)?;
        let access = match fs::metadata(&target) {
            Ok(old) => Some(old.permissions()),
            Err(_) => private(),
        };
        if let Some(access) = access {
            let _ = file.set_permissions(access);
        }
        file.write_all(text.as_bytes()).at_path(&target)?;
        if self.durable {
            fsutil::sync(&file).at_path(&target)?;
        }
        drop(file);
        fsutil::replace(&new, &target).at_path(&target)
    }

    /// Rename a file that cannot be used, so that its owner may repair it.
    fn set_aside(&self) -> Option<PathBuf> {
        (1..100)
            .map(|n| {
                self.path.with_extension(if n == 1 {
                    "damaged.json".to_owned()
                } else {
                    format!("damaged-{n}.json")
                })
            })
            .find(|p| !p.exists())
            .filter(|p| fs::rename(&self.path, p).is_ok())
    }
}

/// What somebody has opened lately is not the business of others.
fn private() -> Option<fs::Permissions> {
    #[cfg(unix)]
    return Some(std::os::unix::fs::PermissionsExt::from_mode(0o600));
    #[cfg(not(unix))]
    None
}

/// The error for programs running without a home folder.
pub(crate) fn no_home() -> Error {
    Error::new(
        ErrorCode::NotFound,
        "there is no home folder to keep settings in",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(dir: &Path) -> JsonFile {
        JsonFile::new(dir.join("sub/data.json"))
    }

    #[test]
    fn simultaneous_changes_are_all_kept() {
        let dir = tempfile::tempdir().unwrap();
        std::thread::scope(|scope| {
            for n in 0..8 {
                let path = dir.path().join("sub/data.json");
                let file = JsonFile::for_convenience(path);
                scope.spawn(move || {
                    for i in 0..10 {
                        file.update(|value| {
                            if value.is_null() {
                                *value = serde_json::json!([]);
                            }
                            value.as_array_mut().unwrap().push((n * 100 + i).into());
                            Ok(())
                        })
                        .unwrap();
                    }
                });
            }
        });
        let Content::Value(value) = file(dir.path()).read().unwrap() else {
            panic!("no value");
        };
        assert_eq!(value.as_array().unwrap().len(), 80);
        let names = fs::read_dir(dir.path().join("sub")).unwrap().count();
        assert_eq!(names, 2, "leftover files");
    }

    #[test]
    fn others_may_read_a_file_while_it_changes() {
        let dir = tempfile::tempdir().unwrap();
        let (file, path) = (file(dir.path()), dir.path().join("sub/data.json"));
        let mut readers = Vec::new();
        for n in 1..4 {
            file.update(|value| {
                *value = n.into();
                Ok(())
            })
            .unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), format!("{n}\n"));
            readers.push(File::open(&path).unwrap());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn a_damaged_file_is_kept_under_another_name() {
        let dir = tempfile::tempdir().unwrap();
        for expected in ["data.damaged.json", "data.damaged-2.json"] {
            fs::create_dir_all(dir.path().join("sub")).unwrap();
            fs::write(dir.path().join("sub/data.json"), "{ \"a\": ").unwrap();
            let Content::Damaged(Some(path)) = file(dir.path()).read().unwrap() else {
                panic!("not noticed");
            };
            assert_eq!(path, dir.path().join("sub").join(expected));
            assert_eq!(fs::read_to_string(path).unwrap(), "{ \"a\": ");
        }
        assert!(matches!(file(dir.path()).read(), Ok(Content::Missing)));
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_file_stays_a_link() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("real.json"), "{}").unwrap();
        std::os::unix::fs::symlink("../real.json", dir.path().join("sub/data.json")).unwrap();
        file(dir.path())
            .update(|value| {
                *value = serde_json::json!({"a": 1});
                Ok(())
            })
            .unwrap();
        assert!(fs::read_link(dir.path().join("sub/data.json")).is_ok());
        let text = fs::read_to_string(dir.path().join("real.json")).unwrap();
        assert_eq!(text, "{\n  \"a\": 1\n}\n");
    }
}
