//! Where the files go.

use std::path::{Path, PathBuf};

use babydeer_core::{
    Result,
    entry::Entry,
    sanitize::{Platform, sanitize},
};
use babydeer_sfx::{Config, KnownFolder, split_folder};

/// The folder to suggest.
///
/// If nobody has named one, several files or folders get one of their own, so that they
/// do not end up among everything else that is on the desktop. So does a program that is
/// going to be started: among downloads it would load whatever has the name of a library.
/// `entries` is `None` if they are not known before there is a password.
pub fn suggested(
    config: &Config,
    program: &Path,
    entries: Option<&[Entry]>,
    known: impl Fn(KnownFolder) -> Option<PathBuf>,
) -> Result<PathBuf> {
    let beside = || program.parent().unwrap_or(Path::new("")).to_owned();
    let (start, subfolder) = split_folder(&config.folder)?;
    let start = start.and_then(known).unwrap_or_else(beside);
    if !subfolder.is_empty() {
        let parts = subfolder.split(['\\', '/']).filter(|part| !part.is_empty());
        return Ok(parts.fold(start, |path, part| path.join(part)));
    }
    let own = config.run.is_some() || entries.is_none_or(has_several_roots);
    let name = program.file_stem().filter(|_| own);
    Ok(name.map_or_else(|| start.clone(), |name| start.join(name)))
}

fn has_several_roots(entries: &[Entry]) -> bool {
    let root = |entry: &Entry| {
        let path = entry.path.trim_start_matches(['/', '.']);
        path.split('/').next().unwrap_or_default().to_owned()
    };
    let mut roots = entries.iter().map(root).filter(|root| !root.is_empty());
    let first = roots.next();
    roots.any(|root| Some(root) != first)
}

/// Where an entry gets if nothing is in its way. `None` if it has to have another name
/// here, so that something else might be there.
pub fn target(folder: &Path, entry: &str) -> Option<PathBuf> {
    let path = sanitize(entry, Platform::current()).ok()?;
    let same = path.components().join("/") == entry;
    same.then(|| path.under(folder))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(names: &[&str]) -> Vec<Entry> {
        let entry = |name: &&str| Entry {
            path: (*name).into(),
            ..Entry::default()
        };
        names.iter().map(entry).collect()
    }

    fn suggest(folder: &str, names: &[&str]) -> PathBuf {
        let config = Config {
            folder: folder.into(),
            ..Config::default()
        };
        let known = |folder| (folder == KnownFolder::Desktop).then(|| "/desk".into());
        let program = Path::new("/down/photos.exe");
        suggested(&config, program, Some(&entries(names)), known).unwrap()
    }

    #[test]
    fn several_files_get_a_folder() {
        let several = ["a.txt", "b/c.txt"];
        assert_eq!(suggest("", &several), Path::new("/down/photos"));
        assert_eq!(suggest("", &["b", "b/a", "./b/c"]), Path::new("/down"));
        assert_eq!(suggest("%Desktop%", &several), Path::new("/desk/photos"));
        assert_eq!(suggest("%Desktop%\\a\\b", &several), Path::new("/desk/a/b"));
        assert_eq!(suggest("a", &several), Path::new("/down/a"));
        let config = Config {
            run: Some("setup.exe".into()),
            ..Config::default()
        };
        let one = entries(&["setup.exe"]);
        let folder = suggested(&config, Path::new("/down/setup.exe"), Some(&one), |_| None);
        assert_eq!(folder.unwrap(), Path::new("/down/setup"));
        // The system does not say where it is.
        assert_eq!(suggest("%Documents%\\a", &several), Path::new("/down/a"));
    }

    #[test]
    fn a_place_is_only_certain_for_harmless_names() {
        let target = |entry| target(Path::new("/x"), entry);
        assert_eq!(target("a/setup.exe"), Some("/x/a/setup.exe".into()));
        for name in [
            "../setup.exe",
            "/setup.exe",
            "a//setup.exe",
            "a/./setup.exe",
        ] {
            assert_eq!(target(name), None, "{name}");
        }
    }
}
