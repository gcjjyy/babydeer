//! The folders of an archive: they are made on the way to the files in them, and
//! finished when nothing more is put into them.

use std::{
    io,
    path::{Path, PathBuf},
};

use super::{
    ConflictPolicy,
    home::{Place, in_the_way},
    job::{Done, MadeFolder},
    place::{ATTEMPTS, Worker},
    sys::{Access, FileId, Folder, Found, Kind},
};
use crate::{
    entry::Entry,
    error::{Result, ResultExt},
};

impl Worker<'_> {
    pub fn make_folder_of(&mut self, entry: &Entry) -> Result<Done> {
        let Some(path) = self.clean(entry)? else {
            return Ok(Done::Nothing);
        };
        let access = self.access(entry);
        let place = self.folder(entry, path.components(), access)?;
        // Folders that were there before stay as they are.
        if let Some(folder) = self.job.lock().folders.get_mut(&place.path) {
            folder.entries += 1;
            folder.access = access;
            folder.times = self.times(&entry.meta);
        }
        Ok(Done::Folder)
    }

    /// Go to a folder. What is missing of it is made, the last part with the
    /// given permissions.
    pub fn folder(&mut self, entry: &Entry, names: &[String], access: Access) -> Result<Place> {
        let (mut at, mut rest) = (self.job.home.top.clone(), names);
        if let Some((known, place)) = &self.here
            && let Some(more) = names.strip_prefix(known.as_slice())
        {
            (at, rest) = (place.clone(), more);
        }
        while let Some((name, more)) = rest.split_first() {
            let access = if more.is_empty() {
                access
            } else {
                Access::Usual
            };
            at = self.enter(entry, &at, name, access)?;
            rest = more;
        }
        self.here = Some((names.to_vec(), at.clone()));
        Ok(at)
    }

    /// Go into a folder of this name, which is made if necessary.
    fn enter(&self, entry: &Entry, at: &Place, wanted: &str, access: Access) -> Result<Place> {
        for _ in 0..ATTEMPTS {
            let name = self.job.name_of_folder(&at.folder, wanted.to_owned());
            let shown = self.job.home.show(at, &name);
            if let Some(place) = at.enter(name.as_ref()).at_path(&shown)? {
                return Ok(place);
            }
            let found = at.folder.look(name.as_ref()).at_path(&shown)?;
            match found.map(|found| (found.kind, found.id)) {
                None => {
                    if let Some(place) = self.make_folder(at, &name, access).at_path(&shown)? {
                        return Ok(place);
                    }
                }
                Some((Kind::Link, _)) => return self.job.home.follow(at, &name),
                // Somebody else has just made it.
                Some((Kind::Folder, _)) => {}
                Some((Kind::File | Kind::Other, id)) => {
                    let mut state = self.job.lock();
                    let ours = state.ours.contains_key(&id);
                    if !ours && !matches!(self.job.options.conflicts, ConflictPolicy::Rename) {
                        return Err(in_the_way(&shown));
                    }
                    let key = (at.folder.id(), wanted.to_owned());
                    // Unless another thread has just done it.
                    if state.renamed_folders.get(&key).is_none_or(|n| *n == name) {
                        let other = state.free_name(at, wanted, true)?;
                        state.renamed_folders.insert(key, other);
                        drop(state);
                        if ours {
                            self.warn_collision(entry, "renamed_duplicate");
                        }
                    }
                }
            }
        }
        Err(in_the_way(&self.job.home.show(at, wanted)))
    }

    /// `None` if there is something of this name.
    fn make_folder(&self, at: &Place, name: &str, access: Access) -> Result<Option<Place>> {
        let mut state = self.job.lock();
        // An archive can name a lot more folders than it has entries.
        let count = state.folders.len() as u64 + 1;
        self.ctx.limits().check_entries(count)?;
        match at.folder.make_folder(name.as_ref(), access) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(None),
            result => result?,
        }
        let Some(place) = at.enter(name.as_ref())? else {
            return Ok(None);
        };
        let id = place.folder.id();
        state.ours.insert(id, self.job.hash(name));
        if at.path.as_os_str().is_empty() {
            state.roots.insert(name.into());
        }
        let folder = MadeFolder {
            id,
            entries: 0,
            access: Access::Usual,
            times: None,
        };
        state.folders.insert(place.path.clone(), folder);
        drop(state);
        // A folder can be a program on macOS.
        if self.job.origin.is_some() && Folder::CAN_BE_MARKED {
            self.mark(at, name, &at.folder.handle(name.as_ref())?);
        }
        Ok(Some(place))
    }

    /// Remove folders that are there only because something should have been put
    /// into them, or all that are empty.
    pub fn remove_empty_folders(&mut self, all: bool) {
        let paths: Vec<PathBuf> = {
            let state = self.job.lock();
            let folders = state.folders.iter().rev();
            let unused = folders.filter(|(_, folder)| all || folder.entries == 0);
            unused.map(|(path, _)| path.clone()).collect()
        };
        for path in paths {
            self.remove_empty_folder(&path);
        }
    }

    /// Returns whether it was empty.
    pub fn remove_empty_folder(&mut self, path: &Path) -> bool {
        // On Windows a folder that is open cannot be removed.
        self.here = None;
        let (Some(name), Some(above)) = (path.file_name(), path.parent()) else {
            return false;
        };
        let Ok(Some(place)) = self.job.home.find(above) else {
            return false;
        };
        let mut state = self.job.lock();
        let Some(folder) = state.folders.get(path) else {
            return false;
        };
        let (id, entries) = (folder.id, folder.entries);
        let is_same = |found: Option<Found>| found.is_some_and(|found| found.id == id);
        if !place.folder.look(name).is_ok_and(is_same) || place.folder.remove_folder(name).is_err()
        {
            return false;
        }
        state.folders.remove(path);
        state.ours.remove(&id);
        state.roots.remove(path);
        let report = &mut state.report;
        report.directories = report.directories.saturating_sub(entries);
        report.skipped += entries;
        true
    }

    /// Give folders their final times and permissions, those deep inside first.
    /// Before that, everything done in them would have changed the times, and
    /// could have been forbidden by the permissions.
    pub fn finish_folders(&mut self) {
        let folders = std::mem::take(&mut self.job.lock().folders);
        for (path, folder) in folders.into_iter().rev() {
            if folder.entries > 0
                && let Err(e) = self.finish_folder(&path, &folder)
            {
                let path = path.to_string_lossy();
                self.ctx
                    .warn("metadata_not_restored", e.to_string(), Some(&path));
            }
        }
    }

    fn finish_folder(&self, path: &Path, folder: &MadeFolder) -> io::Result<()> {
        let (Some(name), Some(above)) = (path.file_name(), path.parent()) else {
            return Ok(());
        };
        let Some(place) = self.job.home.find(above)? else {
            return Ok(());
        };
        let handle = place.folder.handle(name)?;
        // Leave alone what somebody else has put there.
        if FileId::of(&handle)? != folder.id {
            return Ok(());
        }
        folder.access.finish(&handle, true)?;
        match folder.times {
            Some(times) => handle.set_times(times),
            None => Ok(()),
        }
    }
}
