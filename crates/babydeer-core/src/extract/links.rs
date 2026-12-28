//! Symbolic links that cannot be used to get out of the destination.
//!
//! Where a link leads to depends on what is on the disk, not only on its text:
//! `a/b/..` is `a` if `b` is a folder, and could be anywhere if `b` is a link.
//! So a target is followed step by step, beginning in the real folder of the
//! link and going through all other links on the way.
//!
//! The result has to stay true, although the next archive that is extracted can
//! add links and replace them. That is why the targets of new links go back
//! with `..` only at their beginning, where they pass the folders the link is
//! in. From there on they lead deeper and deeper, through names which may not
//! exist yet or belong to other links that do not lead outside either.
//! `a/b/../c` is written as `a/c` if `b` is a real folder, and refused
//! otherwise.

use std::{
    fs, io,
    path::{Component, Path},
};

use super::{
    SymlinkPolicy,
    home::{Home, Place},
    job::Done,
    place::Worker,
    sys::{Folder, Kind},
};
use crate::{
    entry::Entry,
    error::Result,
    sanitize::{Platform, is_drive, sanitize_component},
};

/// Longest way that is followed for a single link. Real ones are far below that.
const MAX_STEPS: usize = 1000;

impl Worker<'_> {
    pub fn symlink(&mut self, entry: &Entry, target: &str) -> Result<Done> {
        if self.job.options.symlinks == SymlinkPolicy::Skip {
            return Ok(self.leave_out(entry, target));
        }
        let Some((place, name)) = self.locate(entry)? else {
            return Ok(Done::Skipped);
        };
        let result = self.symlink_at(entry, &place, &name, target);
        if !matches!(result, Ok(Done::Link)) {
            self.remove_unused(&place.path);
        }
        result
    }

    fn symlink_at(&self, entry: &Entry, place: &Place, name: &str, target: &str) -> Result<Done> {
        let (text, end) = if self.job.options.symlinks == SymlinkPolicy::All {
            (target.to_owned(), self.end_of(place, target)?)
        } else {
            let Some(text) = self.adapt(entry, place, target)? else {
                return Ok(self.leave_out(entry, target));
            };
            let end = self.end_of(place, &text)?;
            if end == End::Outside {
                return Ok(self.leave_out(entry, target));
            }
            (text, end)
        };
        if text.is_empty() || text.contains('\0') {
            return Ok(self.leave_out(entry, target));
        }
        self.make_link(entry, place, name, &text, end == End::Folder)
    }

    fn leave_out(&self, entry: &Entry, target: &str) -> Done {
        self.ctx.warn(
            "skipped_symlink",
            format!("the link to {target:?} was not created"),
            Some(&entry.path),
        );
        Done::Skipped
    }

    /// Remove folders that were made for a link which was then left out. The
    /// next links should not count on them.
    fn remove_unused(&mut self, path: &Path) {
        for path in path.ancestors() {
            let state = self.job.lock();
            let is_unused = |path| state.folders.get(path).is_some_and(|f| f.entries == 0);
            if !is_unused(path) {
                break;
            }
            drop(state);
            if !self.remove_empty_folder(path) {
                break;
            }
        }
    }

    /// Rewrite a target for this place: names are cleaned like those of entries,
    /// files and folders that got another name are called by it, and what is
    /// left again with `..` does not appear. `None` if the target leads outside
    /// or nobody can tell.
    fn adapt(&self, entry: &Entry, place: &Place, target: &str) -> Result<Option<String>> {
        let separators: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };
        let first = target.split(separators).next().unwrap_or("");
        if first.is_empty() || is_drive(first) || target.split(separators).count() > MAX_STEPS {
            return Ok(None);
        }
        let mut trail = Trail::to(&self.job.home, &place.path)?;
        let mut names: Vec<String> = Vec::new();
        let mut text = String::new();
        let mut is_changed = false;
        for part in target.split(separators) {
            match part {
                "" | "." => {}
                ".." => {
                    if !trail.go_back() {
                        return Ok(None);
                    }
                    if names.pop().is_some() {
                        is_changed = true;
                    } else {
                        text.push_str("../");
                    }
                }
                _ => {
                    let Some((clean, _)) = sanitize_component(part, Platform::current()) else {
                        return Ok(None);
                    };
                    let name = if trail.is_lost {
                        clean
                    } else {
                        self.job.name_of_folder(trail.here(), clean)
                    };
                    is_changed |= name != part;
                    trail.enter(name.as_ref())?;
                    names.push(name);
                }
            }
        }
        let meant = in_archive(&entry.path, target, separators);
        if let Some(made) = self.job.lock().made.get(&self.job.hash(&meant))
            && let Some(other) = &made.name
            && let Some(last) = names.last_mut()
        {
            last.clone_from(other);
            is_changed = true;
        }
        if !is_changed {
            return Ok(Some(target.to_owned()));
        }
        text.push_str(&names.join("/"));
        if text.is_empty() {
            text.push('.');
        }
        Ok(Some(text))
    }

    fn end_of(&self, place: &Place, target: &str) -> Result<End> {
        let mut trail = Trail::to(&self.job.home, &place.path)?;
        let target = Path::new(target);
        let is_relative = !matches!(
            target.components().next(),
            Some(Component::RootDir | Component::Prefix(_))
        );
        Ok(if !is_relative || !trail.follow(target)? {
            End::Outside
        } else if trail.is_lost {
            End::Other
        } else {
            End::Folder
        })
    }
}

/// The name in the archive that a link refers to, going by the text alone.
fn in_archive(link: &str, target: &str, separators: &[char]) -> String {
    let mut parts: Vec<&str> = link.split('/').collect();
    parts.pop();
    for part in target.split(separators) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            name => parts.push(name),
        }
    }
    parts.join("/")
}

/// Where a link leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    Folder,
    /// A file, or something that does not exist.
    Other,
    /// Outside, or it could be one day.
    Outside,
}

/// The way from the destination to where we are.
struct Trail<'a> {
    home: &'a Home,
    /// All of them are real folders.
    folders: Vec<Folder>,
    /// We have gone on to something that is not a folder. All we know is that it
    /// is below the last one.
    is_lost: bool,
    steps: usize,
}

impl<'a> Trail<'a> {
    fn to(home: &'a Home, path: &Path) -> io::Result<Self> {
        let mut trail = Trail {
            home,
            folders: Vec::new(),
            is_lost: false,
            steps: 0,
        };
        trail.start_at(path)?;
        Ok(trail)
    }

    fn start_at(&mut self, path: &Path) -> io::Result<()> {
        self.folders.clear();
        self.is_lost = false;
        for name in path {
            self.enter(name)?;
        }
        Ok(())
    }

    fn here(&self) -> &Folder {
        self.folders.last().unwrap_or(&self.home.top.folder)
    }

    fn enter(&mut self, name: &std::ffi::OsStr) -> io::Result<()> {
        if !self.is_lost {
            match self.here().enter(name)? {
                Some(folder) => self.folders.push(folder),
                None => self.is_lost = true,
            }
        }
        Ok(())
    }

    /// `false` if that leads outside, or if we do not know what we leave: it
    /// may be a link, or become one.
    fn go_back(&mut self) -> bool {
        !self.is_lost && self.folders.pop().is_some()
    }

    /// Go where a link leads to, as the system would do it. Returns whether that
    /// is, and will be, below the destination.
    fn follow(&mut self, target: &Path) -> io::Result<bool> {
        // Whether everything passed so far is a real folder.
        let mut is_certain = true;
        for part in target.components() {
            self.steps += 1;
            if self.steps > MAX_STEPS {
                // Links that lead to each other, or somebody wants to keep us
                // busy.
                return Ok(false);
            }
            let name = match part {
                Component::Normal(name) => name,
                Component::CurDir => continue,
                Component::ParentDir if is_certain && self.go_back() => continue,
                Component::ParentDir => return Ok(false),
                Component::Prefix(_) | Component::RootDir => return self.follow_absolute(target),
            };
            if self.is_lost {
                continue;
            }
            let link = match self.here().look(name)? {
                Some(found) if found.kind == Kind::Link => self.here().read_link(name)?,
                _ => {
                    self.enter(name)?;
                    continue;
                }
            };
            is_certain = false;
            if !self.follow(&link)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Links made by the user can be absolute.
    fn follow_absolute(&mut self, target: &Path) -> io::Result<bool> {
        let Ok(target) = fs::canonicalize(target) else {
            return Ok(false);
        };
        let Ok(inside) = target.strip_prefix(&self.home.real) else {
            return Ok(false);
        };
        self.start_at(inside)?;
        Ok(true)
    }
}
