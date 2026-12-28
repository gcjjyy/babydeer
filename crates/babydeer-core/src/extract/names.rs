//! From the names in an archive to places on the disk: what remains of a name,
//! and whether the content gets a folder of its own.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

use super::{ConflictPolicy, ExtractOptions, FolderMode, is_junk};
use crate::{
    engine::Archive,
    entry::{Entry, EntryKind},
    error::Result,
    sanitize::{Platform, SafePath, folded, numbered, sanitize},
};

/// How names are turned into places below the folder that is extracted to.
#[derive(Debug, Clone, Default)]
pub(super) struct Names {
    base: String,
    strip: usize,
    flatten: bool,
}

impl Names {
    pub fn new(options: &ExtractOptions) -> Names {
        let base = options.base.as_deref().unwrap_or("");
        Names {
            base: base.trim_end_matches('/').to_owned(),
            strip: options.strip_components,
            flatten: options.flatten,
        }
    }

    /// Where an entry goes. `None` if nothing remains of its name.
    pub fn place_of(&self, entry: &Entry) -> Result<Option<SafePath>> {
        if self.flatten && entry.is_dir() {
            return Ok(None);
        }
        self.place(&entry.path)
    }

    pub fn place(&self, path: &str) -> Result<Option<SafePath>> {
        let mut name = path;
        if !self.base.is_empty()
            && let Some(rest) = name.strip_prefix(&self.base)
            && (rest.is_empty() || rest.starts_with('/'))
        {
            name = rest.trim_start_matches('/');
        }
        let path = sanitize(name, Platform::current())?;
        let path = match self.strip {
            0 => Some(path),
            count => path.strip(count),
        };
        Ok(path
            .map(|p| if self.flatten { p.flatten() } else { p })
            .filter(|p| !p.is_root()))
    }

    /// Entries that may get in each other's way have the same key, see [`folded`].
    pub fn key(&self, entry: &Entry) -> Option<String> {
        let place = self.place_of(entry).ok()??;
        Some(folded(&place.components().join("/")))
    }

    /// These names, with the content of the only root folder one level higher.
    /// `None` if that is not possible because the folder is not what comes first
    /// in the archive.
    fn inside(&self, root: &str, entries: &[&Entry]) -> Option<Names> {
        let base = match self.base.as_str() {
            "" => root.to_owned(),
            base => format!("{base}/{root}"),
        };
        let is_below = |e: &&Entry| {
            let rest = e.path.strip_prefix(&base);
            rest.is_some_and(|r| r.starts_with('/') || r.is_empty() && e.is_dir())
        };
        let possible = self.strip == 0 && !self.flatten && entries.iter().all(is_below);
        possible.then(|| Names {
            base,
            ..self.clone()
        })
    }
}

/// Where the content of an archive goes.
#[derive(Debug)]
pub(super) struct Layout {
    pub names: Names,
    /// Name of the folder made for the content, unless it goes directly to the
    /// destination.
    pub folder: Option<String>,
    /// The only item at the top is itself the content of this folder.
    pub is_root: bool,
}

impl Archive {
    /// The entries that an extraction is about.
    pub(super) fn wanted<'a>(
        &'a self,
        options: &'a ExtractOptions,
    ) -> impl Iterator<Item = &'a Entry> {
        self.entries().iter().filter(|e| {
            options.selection.contains(e.index) && !(options.skip_junk && is_junk(&e.path))
        })
    }

    /// Decide about a folder for the content, given the list of entries as far
    /// as it is known.
    pub(super) fn layout(&self, options: &ExtractOptions, dest: &Path) -> Layout {
        let names = Names::new(options);
        let own_folder = |names, is_root| Layout {
            names,
            folder: Some(self.folder_name()),
            is_root,
        };
        let directly = |names| Layout {
            names,
            folder: None,
            is_root: false,
        };
        match options.folder {
            FolderMode::Never => return directly(names),
            FolderMode::Always => return own_folder(names, false),
            FolderMode::Smart => {}
        }
        let entries: Vec<&Entry> = self
            .wanted(options)
            .filter(|e| e.meta.kind != EntryKind::Special)
            .collect();
        let roots = roots(&names, &entries);
        let [(root, is_folder)] = roots.as_slice() else {
            return if roots.is_empty() {
                directly(names)
            } else {
                own_folder(names, false)
            };
        };
        // A single file gets a number if there is another one of its name. That
        // is no solution for folders, whose content refers to each other.
        let at = dest.join(root);
        let taken = matches!(options.conflicts, ConflictPolicy::Rename)
            && fs::symlink_metadata(&at).is_ok()
            && (*is_folder || at.is_dir());
        if !taken {
            return directly(names);
        }
        // "photos (2)" rather than "photos (2)/photos".
        if *is_folder
            && *root == self.folder_name()
            && let Some(names) = names.inside(root, &entries)
        {
            return own_folder(names, true);
        }
        own_folder(names, false)
    }

    /// Name of the folder created for this archive.
    fn folder_name(&self) -> String {
        sanitize(self.stem(), Platform::current())
            .ok()
            .filter(|p| !p.is_root())
            .map_or_else(|| "archive".to_owned(), |p| p.components().join("_"))
    }
}

/// The names at the top and whether they are folders, at most two of them.
fn roots(names: &Names, entries: &[&Entry]) -> Vec<(String, bool)> {
    let mut roots: Vec<(String, bool)> = Vec::new();
    for entry in entries {
        let Ok(Some(place)) = names.place_of(entry) else {
            continue;
        };
        let [first, below @ ..] = place.components() else {
            continue;
        };
        let is_folder = !below.is_empty() || entry.is_dir();
        match roots.iter_mut().find(|(name, _)| name == first) {
            Some(root) => root.1 |= is_folder,
            None => roots.push((first.clone(), is_folder)),
        }
        if roots.len() > 1 {
            break;
        }
    }
    roots
}

/// `name`, `name (2)`, `name (3)` and so on.
pub(super) fn numbered_names(name: &str, is_folder: bool) -> impl Iterator<Item = String> {
    let more = (2..10_000).map(move |n| numbered(name, n, is_folder, Platform::current()));
    std::iter::once(name.to_owned()).chain(more)
}

/// What is known to be in the way of files without changing anything.
#[derive(Default)]
pub(super) struct Obstacles(HashMap<PathBuf, FolderState>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FolderState {
    Absent,
    Exists,
    /// A file is in the way.
    Blocked,
}

impl Obstacles {
    /// Whether something at `target`, in or below the folder `top`, would meet
    /// something that exists. Folders are no obstacle for folders.
    pub fn exist_for(&mut self, target: &Path, is_folder: bool, top: &Path) -> bool {
        if is_folder {
            return self.folder(target, top) == FolderState::Blocked;
        }
        match target.parent().map(|p| self.folder(p, top)) {
            Some(FolderState::Absent) => false,
            Some(FolderState::Exists) => fs::symlink_metadata(target).is_ok(),
            Some(FolderState::Blocked) | None => true,
        }
    }

    /// The results are remembered, because every file asks for its folder.
    fn folder(&mut self, folder: &Path, top: &Path) -> FolderState {
        if let Some(state) = self.0.get(folder) {
            return *state;
        }
        let above = match folder.parent() {
            Some(parent) if folder != top => self.folder(parent, top),
            _ => FolderState::Exists,
        };
        let state = match above {
            FolderState::Exists => match fs::symlink_metadata(folder) {
                Err(_) => FolderState::Absent,
                Ok(_) if folder.is_dir() => FolderState::Exists,
                Ok(_) => FolderState::Blocked,
            },
            other => other,
        };
        self.0.insert(folder.to_path_buf(), state);
        state
    }
}
