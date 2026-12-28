//! Working out what an archive will contain after a change, and under which
//! names, before anything is written.

use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap, hash_map},
};

use super::EditRequest;
use crate::{
    collect::Item,
    engine::{Archive, no_such_entry},
    entry::Entry,
    error::{Error, ErrorCode, Result},
    folders::Folders,
    sanitize::{Platform, composed, sanitize},
};

#[derive(Debug, Default)]
pub(super) struct Plan {
    /// Entries that stay, with their new names.
    pub kept: BTreeMap<usize, String>,
    /// Folders that do not exist yet.
    pub new_folders: Vec<String>,
    /// Entries that give way to a new file, by the name of that file. If there are
    /// several, the first one.
    pub replaced: HashMap<String, Entry>,
}

/// What happens to a folder and therefore to everything in it.
enum Action<'a> {
    Delete,
    Move(&'a str),
}

impl Plan {
    /// Fails if two things would have the same name afterwards, unless this was
    /// the case before.
    pub fn new(archive: &Archive, request: &EditRequest, items: &[Item]) -> Result<Plan> {
        let entries = archive.entries();
        let mut indices = request.delete.iter().chain(request.rename.keys());
        if let Some(index) = indices.find(|index| **index >= entries.len()) {
            return Err(no_such_entry(*index));
        }
        let renamed = request.rename.iter();
        let renamed: HashMap<usize, String> = renamed
            .map(|(index, name)| Ok((*index, typed_name(name)?)))
            .collect::<Result<_>>()?;
        let new_folders = request.new_folders.iter().map(|name| typed_name(name));
        let new_folders: Vec<String> = new_folders.collect::<Result<_>>()?;

        // The last action for a name counts, so what is deleted stays deleted
        // even if it was to be renamed as well.
        let moves = renamed.iter().map(|(i, name)| (i, Action::Move(name)));
        let actions = moves.chain(request.delete.iter().map(|i| (i, Action::Delete)));
        let actions = actions.map(|(index, action)| (&entries[*index], action));
        let actions = actions.filter(|(entry, _)| entry.is_dir());
        let folders = Folders::new(actions.map(|(entry, action)| (&entry.path, action)));

        let added: HashMap<Cow<'_, str>, &Item> = items
            .iter()
            .map(|item| (composed(&item.path), item))
            .collect();
        let mut plan = Plan::default();
        let mut names = Names::default();
        for entry in entries {
            if request.delete.contains(&entry.index) {
                continue;
            }
            let name = match (renamed.get(&entry.index), folders.around(&entry.path)) {
                (Some(new), _) => new.clone(),
                (None, Some((Action::Delete, _))) => continue,
                (None, Some((Action::Move(new), rest))) => format!("{new}/{rest}"),
                (None, None) => entry.path.clone(),
            };
            let changed = name != entry.path;
            let folder = entry.is_dir();
            let replacement = added.get(&composed(&name));
            if let Some(item) = replacement
                && !changed
                && item.meta.kind.is_dir() == folder
            {
                let first = plan.replaced.entry(item.path.clone());
                first.or_insert_with(|| entry.clone());
                continue;
            }
            names.claim(&name, Claim { folder, changed })?;
            plan.kept.insert(entry.index, name);
        }
        for item in items {
            let claim = Claim {
                folder: item.meta.kind.is_dir(),
                changed: true,
            };
            names.claim(&item.path, claim)?;
        }
        for name in new_folders {
            if !names.has_folder(&name) {
                let claim = Claim {
                    folder: true,
                    changed: true,
                };
                names.claim(&name, claim)?;
                plan.new_folders.push(name);
            }
        }
        names.check_parents()?;
        Ok(plan)
    }
}

/// The names in the new version of an archive. Differences that nobody can see
/// do not count, see [`composed`].
#[derive(Default)]
struct Names(HashMap<String, Claim>);

#[derive(Clone, Copy)]
struct Claim {
    folder: bool,
    /// The entry is new or had another name before.
    changed: bool,
}

impl Names {
    fn claim(&mut self, name: &str, claim: Claim) -> Result<()> {
        match self.0.entry(composed(name).into_owned()) {
            hash_map::Entry::Vacant(free) => {
                free.insert(claim);
            }
            // Archives may contain the same name several times.
            hash_map::Entry::Occupied(taken) if !claim.changed && !taken.get().changed => {}
            hash_map::Entry::Occupied(_) => {
                let message = "an entry with this name already exists";
                return Err(Error::new(ErrorCode::AlreadyExists, message).with_entry(name));
            }
        }
        Ok(())
    }

    fn has_folder(&self, name: &str) -> bool {
        self.0.get(name).is_some_and(|claim| claim.folder)
    }

    /// Refuse to put anything below something that is not a folder.
    fn check_parents(&self) -> Result<()> {
        let files = self.0.iter().filter(|(_, claim)| !claim.folder);
        let files = Folders::new(files.map(|(name, claim)| (name, (name, claim))));
        for (name, claim) in &self.0 {
            if let Some(((file, other), _)) = files.around(name)
                && (claim.changed || other.changed)
            {
                let message = format!("{file:?} is not a folder");
                return Err(Error::new(ErrorCode::AlreadyExists, message).with_entry(name));
            }
        }
        Ok(())
    }
}

/// Check a name that somebody has typed.
fn typed_name(name: &str) -> Result<String> {
    let clean = sanitize(name, Platform::current())?;
    if clean.is_root() {
        return Err(Error::invalid_argument("the name must not be empty"));
    }
    if clean.changed() {
        let message = "the name contains characters that are not allowed";
        return Err(Error::invalid_argument(message).with_entry(name));
    }
    let name = clean.components().join("/");
    Ok(composed(&name).into_owned())
}
