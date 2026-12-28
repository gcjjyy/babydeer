//! The folders in which terminals look for programs: the value `Path` in the key
//! `Environment`. New programs see a change, those that run already do not.
//!
//! The folder of the command becomes a part of it. Therefore it must not contain
//! anything else, and the installer gives it a folder of its own.

use std::path::Path;

use babydeer_core::{Error, Result};

use super::{
    OWN_KEY,
    registry::{Registry, Value},
};
use crate::CommandLine;

pub const KEY: &str = "Environment";
const NAME: &str = "Path";
/// Our folder, to find it again if the program is moved. While that is happening,
/// both folders are here, with a semicolon between them.
const ADDED: &str = "SearchPath";
/// The longest value a variable can have, in units of UTF-16.
const LONGEST: usize = 32_767;

pub fn state(registry: &dyn Registry, cli: Option<&Path>) -> CommandLine {
    let Some((cli, folder)) = cli.and_then(|cli| Some((cli, cli.parent()?))) else {
        return CommandLine::default();
    };
    let own = registry.text(KEY, NAME).unwrap_or_default();
    let common = registry.common_search_path();
    CommandLine {
        installed: contains(registry, &own, folder) || contains(registry, &common, folder),
        path: Some(cli.to_path_buf()),
    }
}

/// The folders that were added for any installation of Baby Deer.
pub fn registered(registry: &dyn Registry) -> Vec<String> {
    let added = registry.text(OWN_KEY, ADDED).unwrap_or_default();
    let folders = added.split(';').filter(|folder| !folder.is_empty());
    folders.map(str::to_owned).collect()
}

pub fn install(registry: &dyn Registry, cli: &Path) -> Result<()> {
    let mut added = registered(registry);
    if state(registry, Some(cli)).installed && added.len() < 2 {
        return Ok(());
    }
    let folder = cli
        .parent()
        .ok_or_else(|| Error::invalid_argument("not a full path"))?;
    check(folder)?;
    let folder = folder.display().to_string();
    let (paths, is_expandable) = read(registry)?.unwrap_or_default();
    let mut paths = without(registry, &paths, &added);
    // Windows itself ends the list of a new account with a semicolon.
    let ends_with_semicolon = paths.ends_with(';');
    if !paths.is_empty() && !ends_with_semicolon {
        paths.push(';');
    }
    paths.push_str(&folder);
    if ends_with_semicolon {
        paths.push(';');
    }
    // First of all, so that both can be found again if this is interrupted.
    added.retain(|other| *other != folder);
    added.insert(0, folder.clone());
    registry.set_text(OWN_KEY, ADDED, &added.join(";"))?;
    write(registry, paths, is_expandable)?;
    registry.set_text(OWN_KEY, ADDED, &folder)
}

/// Whoever can put a file into a folder of the search path can replace commands, so
/// this must not become the folder with the downloads.
fn check(folder: &Path) -> Result<()> {
    let is_foreign = |path: &Path| {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        let (stem, extension) = name.rsplit_once('.').unwrap_or((&name, ""));
        ["exe", "com", "bat", "cmd", "ps1"].contains(&extension) && stem != "babydeer"
    };
    let mut entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    if folder.to_string_lossy().contains(';') || entries.any(|entry| is_foreign(&entry.path())) {
        let message = "the command needs a folder of its own to be found in terminals";
        return Err(Error::unsupported_operation(message).with_path(folder));
    }
    Ok(())
}

pub fn remove(registry: &dyn Registry) -> Result<()> {
    let added = registered(registry);
    if added.is_empty() {
        return Ok(());
    }
    if let Some((paths, is_expandable)) = read(registry)? {
        let kept = without(registry, &paths, &added);
        if kept.is_empty() {
            registry.remove_value(KEY, NAME)?;
        } else if kept != paths {
            write(registry, kept, is_expandable)?;
        }
    }
    registry.remove_value(OWN_KEY, ADDED)
}

/// The value, and whether it is of the type in which variables are replaced. This
/// has to stay as it is, or entries such as `%USERPROFILE%\bin` stop working. If the
/// value cannot be read, nothing must be written, or all entries would be lost.
fn read(registry: &dyn Registry) -> Result<Option<(String, bool)>> {
    match registry.value(KEY, NAME)? {
        None => Ok(None),
        Some(Value::Text(paths)) => Ok(Some((paths, false))),
        Some(Value::Expandable(paths)) => Ok(Some((paths, true))),
        Some(_) => Err(Error::corrupt(
            "the search path of windows has the wrong type",
        )),
    }
}

fn write(registry: &dyn Registry, paths: String, is_expandable: bool) -> Result<()> {
    if paths.encode_utf16().count() > LONGEST {
        return Err(Error::limit("the search path of windows is full"));
    }
    let value = if is_expandable {
        Value::Expandable(paths)
    } else {
        Value::Text(paths)
    };
    registry.set_value(KEY, NAME, value)
}

fn without(registry: &dyn Registry, paths: &str, folders: &[String]) -> String {
    let is_kept = |path: &&str| {
        let mut folders = folders.iter();
        !folders.any(|folder| is_same(registry, path, Path::new(folder)))
    };
    paths
        .split(';')
        .filter(is_kept)
        .collect::<Vec<_>>()
        .join(";")
}

fn contains(registry: &dyn Registry, paths: &str, folder: &Path) -> bool {
    paths.split(';').any(|path| is_same(registry, path, folder))
}

fn is_same(registry: &dyn Registry, entry: &str, folder: &Path) -> bool {
    let clean = |path: &str| {
        let path = path.trim().trim_matches('"').trim_end_matches('\\');
        path.replace('/', "\\").to_lowercase()
    };
    clean(&registry.expand(entry)) == clean(&folder.display().to_string())
}
