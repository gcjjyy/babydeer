//! A temporary folder for archives whose content is not known in advance.

use std::{fs, path::PathBuf};

use super::{
    ConflictPolicy,
    home::{Home, NewFolders},
    job::Job,
    names::{Layout, numbered_names},
    sys::Access,
};
use crate::{
    error::{Result, ResultExt},
    fsutil::temp_name,
};

/// A folder in the destination. It disappears together with everything that is
/// still in it.
#[derive(Debug)]
pub struct Staging {
    name: String,
    path: PathBuf,
}

impl Staging {
    pub fn new(dest: &Home, new_folders: &NewFolders) -> Result<(Staging, Home)> {
        let name = temp_name();
        let folder = &dest.top.folder;
        folder
            .make_folder(name.as_ref(), Access::Usual)
            .at_path(&dest.shown)?;
        let path = dest.real.join(&name);
        new_folders.mark(&path);
        let staging = Staging { name, path };
        let mut home = dest.child(&staging.name)?;
        // The user does not know this folder.
        home.shown.clone_from(&dest.shown);
        Ok((staging, home))
    }

    /// Move everything to its final place, where the job goes on. `false` if
    /// something is there already.
    pub fn move_content(
        &self,
        job: &mut Job<'_>,
        dest: &Home,
        layout: &Layout,
        new_folders: &mut NewFolders,
    ) -> Result<bool> {
        // Windows does not move folders that are open.
        job.home = dest.clone();
        let may_number = matches!(job.options.conflicts, ConflictPolicy::Rename);
        let (root, is_folder) = {
            let state = job.lock();
            let mut roots = state.roots.iter();
            let root = roots.next().cloned();
            // A file and a folder of the same name.
            if layout.folder.is_none() && roots.next().is_some() {
                return Ok(false);
            }
            let is_folder = root.as_ref().is_some_and(|r| state.folders.contains_key(r));
            (root, is_folder)
        };
        let from = match (&layout.folder, &root) {
            // The folder itself becomes the one for the content.
            (Some(_), _) if !layout.is_root => dest.top.clone(),
            (_, None) => return Ok(true),
            _ => match dest.top.enter(self.name.as_ref())? {
                Some(place) => place,
                None => return Ok(false),
            },
        };
        let Some(name) = &layout.folder else {
            // The only file or folder at the top goes directly to the
            // destination.
            let Some(root) = root.as_ref().and_then(|root| root.to_str()) else {
                return Ok(true);
            };
            let count = if may_number && !is_folder {
                usize::MAX
            } else {
                1
            };
            let names = numbered_names(root, is_folder).take(count);
            let Some(name) = dest.take_first_free(names, &from, root)? else {
                return Ok(false);
            };
            job.rename_root(root, &name);
            return Ok(true);
        };
        let item = match &root {
            Some(root) if layout.is_root => root.to_string_lossy().into_owned(),
            _ => self.name.clone(),
        };
        let count = if may_number { usize::MAX } else { 1 };
        let names = numbered_names(name, true).take(count);
        let Some(name) = dest.take_first_free(names, &from, &item)? else {
            return Ok(false);
        };
        new_folders.add(dest.real.join(&name));
        job.home = dest.child(&name)?;
        if layout.is_root {
            job.names = layout.names.clone();
            job.enter_root(&item);
        }
        Ok(true)
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

impl Job<'_> {
    /// The only file at the top got another name.
    fn rename_root(&self, old: &str, new: &str) {
        if old == new {
            return;
        }
        let mut state = self.lock();
        state.roots = [new.into()].into();
        for path in state.written.values_mut() {
            *path = new.into();
        }
        for made in state.made.values_mut() {
            made.name = Some(new.to_owned());
        }
    }

    /// The only folder at the top has become the destination.
    fn enter_root(&self, root: &str) {
        let mut state = self.lock();
        for path in state.written.values_mut() {
            if let Ok(inside) = path.strip_prefix(root) {
                *path = inside.to_owned();
            }
        }
        let folders = std::mem::take(&mut state.folders);
        for (path, folder) in folders {
            match path.strip_prefix(root) {
                Ok(inside) if inside.as_os_str().is_empty() => {
                    // Nothing remains of its name.
                    state.report.directories -= folder.entries;
                }
                Ok(inside) => {
                    state.folders.insert(inside.to_path_buf(), folder);
                }
                Err(_) => {}
            }
        }
        // It is new, so everything in it was extracted.
        let content = fs::read_dir(&self.home.real).into_iter().flatten();
        let names = content.filter_map(|item| Some(item.ok()?.file_name().into()));
        state.roots = names.collect();
    }
}
