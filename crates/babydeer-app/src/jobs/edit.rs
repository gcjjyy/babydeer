//! Changing an archive that exists.

use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use babydeer_core::{
    Archive, Ctx, Error, ErrorCode, Password, Result,
    collect::{CollectOptions, Item},
    entry::Entry,
    format::CipherInfo,
    ops,
    reader::Selection,
};

use super::{
    Access, Control, Report, Run, Stop, Work,
    access::{How, Opened},
    output::missing_files,
};
use crate::{
    App,
    options::CreateOptions,
    problem::Problem,
    select::{Filter, clean_path, indices_of},
};

/// What to change in which archive. All changes refer to the archive as it is
/// before.
#[derive(Debug, Clone, Default)]
pub struct EditRequest {
    pub archive: PathBuf,
    pub access: Access,
    pub changes: Vec<Change>,
    /// How to compress new files.
    pub options: CreateOptions,
    /// For new files. Without one, files added to an encrypted archive get the
    /// password the others have.
    pub password: Option<Password>,
    /// Move the previous version to the trash.
    pub backup: bool,
    /// Only find out what would happen.
    pub dry_run: bool,
}

#[derive(Debug, Clone)]
pub enum Change {
    /// Entries of the same name are replaced.
    Add {
        files: Vec<PathBuf>,
        /// Folder in the archive to put them in; "" is the root.
        folder: String,
        collect: CollectOptions,
        /// Leave entries alone that are not older than the file.
        update: bool,
    },
    /// Paths, folders or patterns.
    Delete(Vec<String>),
    /// Give a file or folder a new full path.
    Rename {
        entry: String,
        to: String,
    },
    CreateFolder(String),
    /// `None` removes the comment.
    Comment(Option<String>),
    /// Take the content of an entry from a file.
    Replace {
        entry: String,
        file: PathBuf,
    },
}

/// What was changed, or would be.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Edited {
    /// Id of the format.
    pub format: String,
    pub archive: PathBuf,
    pub added: Vec<String>,
    pub replaced: Vec<String>,
    pub deleted: Vec<String>,
    /// Old and new path.
    pub renamed: Vec<(String, String)>,
    pub comment_changed: bool,
    /// Size of the files that were added.
    pub bytes: u64,
    /// Size of the archive before and after.
    pub size_before: u64,
    pub size: u64,
    /// Files that could not be read.
    pub failures: Vec<Problem>,
    /// The previous version is in the trash now.
    pub backed_up: bool,
}

impl Edited {
    pub fn is_unchanged(&self) -> bool {
        let lists = [&self.added, &self.replaced, &self.deleted];
        lists.iter().all(|l| l.is_empty()) && self.renamed.is_empty() && !self.comment_changed
    }
}

impl Work for Edited {
    fn files(&self) -> u64 {
        let changed =
            self.added.len() + self.replaced.len() + self.deleted.len() + self.renamed.len();
        changed as u64
    }

    fn bytes(&self) -> u64 {
        self.bytes
    }

    fn failures(&self) -> &[Problem] {
        &self.failures
    }

    fn outputs(&self) -> &[PathBuf] {
        std::slice::from_ref(&self.archive)
    }

    fn output_size(&self) -> Option<u64> {
        Some(self.size)
    }
}

impl App {
    /// Change an archive. The original is replaced after the new version is
    /// complete.
    pub fn edit(&self, request: &EditRequest, control: &Control) -> Report<Edited> {
        let run = Run::new(self, control);
        let archive = std::slice::from_ref(&request.archive);
        run.each(archive, |path| run.edit(request, path))
    }
}

/// The changes in the terms of the engine, and what they come down to.
#[derive(Default)]
struct Plan {
    engine: ops::EditRequest,
    /// An empty one removes the comment.
    comment: Option<String>,
    result: Edited,
}

impl Run<'_> {
    fn edit(&self, request: &EditRequest, path: &Path) -> Result<Edited, Stop> {
        let mut opened = self.open(&request.access, path, How::default(), &self.opening())?;
        let format = opened.archive.format();
        if !opened.inside.is_empty() {
            let message = "an archive inside another one cannot be modified";
            return Err(Error::unsupported_operation(message).with_path(path).into());
        }
        if format.write.is_none_or(|w| !w.edit) {
            let e = Error::unsupported_operation(format!(
                "{} archives cannot be modified",
                format.name
            ));
            return Err(e.with_path(path).into());
        }
        let ctx = self.step(1.0);
        let mut plan = Plan::default();
        plan.result.format = format.id.to_owned();
        plan.result.archive = path.to_path_buf();
        plan.result.size_before = opened.archive.packed_size();
        plan.result.size = plan.result.size_before;
        for change in &request.changes {
            plan.include(change, &opened.archive, &ctx)?;
        }
        if request.dry_run || plan.result.is_unchanged() {
            return Ok(plan.result);
        }

        let mut options = CreateOptions {
            volume_size: None,
            ..request.options.clone()
        };
        if !options.format.is_empty() && options.format != format.id {
            // Methods and ciphers have other names there.
            (options.method, options.cipher) = (None, None);
        }
        let mut options = options.to_engine();
        options.password.clone_from(&request.password);
        options.comment = plan.comment;
        plan.engine.options = options;
        if !plan.engine.items.is_empty() && request.password.is_none() {
            // Ask before the work begins.
            self.unlock(&mut opened, &request.access, Selection::All)?;
            let ciphers = format.write.map_or(&[][..], |w| w.encryption);
            let chosen = plan.engine.options.encryption.take();
            let cipher = match &chosen {
                Some(id) => ciphers.iter().find(|c| c.id == *id),
                // One file that is protected better than the others helps nobody.
                None => cipher_of(&opened.archive),
            };
            if let Some(weak) = cipher.filter(|c| c.weak && opened.archive.info().encrypted) {
                let name = weak.name;
                let message = format!("the archive uses {name}, which is easy to break");
                self.warn("weak_encryption", message, Some(path));
            }
            plan.engine.options.encryption = chosen.or(cipher.map(|c| c.id.to_owned()));
        }

        if request.backup {
            let trash = Arc::clone(&self.app.trash);
            plan.engine.set_aside = Some(ops::SetAside(Arc::new(move |old| {
                trash.trash(old).map_err(|e| {
                    let message = format!(
                        "cannot move the previous version to the trash: {}",
                        e.message()
                    );
                    Error::new(e.code(), message).with_path(old)
                })
            })));
        }
        let Opened {
            archive,
            passwords,
            asker,
            ..
        } = opened;
        let report = self.app.engine.edit(archive, &plan.engine, &ctx)?;
        self.keep_password(path, &passwords, asker.as_deref());
        plan.result.backed_up = request.backup;
        plan.result.failures.extend(missing_files(&report));
        plan.result.size = report.summary.output_bytes;
        Ok(plan.result)
    }
}

/// The cipher most of the encrypted files in an archive have.
pub(super) fn cipher_of(archive: &Archive) -> Option<&'static CipherInfo> {
    let ciphers = archive.format().write?.encryption;
    let mut counts = vec![0_usize; ciphers.len()];
    let mut encrypted = archive.entries().iter().filter(|e| e.encrypted).peekable();
    encrypted.peek()?;
    for method in encrypted.filter_map(|e| e.method.as_deref()) {
        if let Some(i) = ciphers.iter().position(|c| method.contains(c.name)) {
            counts[i] += 1;
        }
    }
    let most = counts.iter().max().filter(|n| **n > 0);
    match (most, ciphers) {
        (Some(most), _) => ciphers.get(counts.iter().position(|n| n == most)?),
        // ALZ does not say which one it is, since there is no other.
        (None, [only]) => Some(only),
        (None, _) => None,
    }
}

impl Plan {
    fn include(&mut self, change: &Change, archive: &Archive, ctx: &Ctx) -> Result<()> {
        let entries = archive.entries();
        match change {
            Change::Add {
                files,
                folder,
                collect: options,
                update,
            } => {
                let folder = clean_path(folder);
                let options = CollectOptions {
                    prefix: (!folder.is_empty()).then(|| folder.into_owned()),
                    ..options.clone()
                };
                let collected = archive.collect_additions(files, &options, ctx)?;
                let unreadable = collected.unreadable.iter().map(Problem::from);
                self.result.failures.extend(unreadable);
                self.add(collected.items, entries, *update);
            }
            Change::Replace { entry, file } => {
                let old = single(archive, entry)?;
                let options = CollectOptions {
                    skip_junk: false,
                    follow_symlinks: true,
                    ..CollectOptions::default()
                };
                let file = std::slice::from_ref(file);
                let mut items = archive.collect_additions(file, &options, ctx)?.items;
                for item in &mut items {
                    item.path.clone_from(&old.path);
                }
                self.add(items, entries, false);
            }
            Change::Delete(patterns) => {
                let filter = Filter::entries(patterns.iter().cloned());
                let selection = filter.select(archive)?;
                let selected = entries.iter().filter(|e| selection.contains(e.index));
                let new: BTreeSet<usize> = selected.map(|e| e.index).collect();
                let names = new
                    .difference(&self.engine.delete)
                    .map(|&i| entries[i].path.clone());
                self.result.deleted.extend(names);
                self.engine.delete.extend(new);
            }
            Change::Rename { entry, to } => self.rename(archive, entry, to)?,
            Change::CreateFolder(path) => {
                let path = clean_path(path).into_owned();
                match find(entries, &path) {
                    Some(true) => {}
                    Some(false) => {
                        let message = "there is a file of this name in the archive";
                        let e = Error::new(ErrorCode::AlreadyExists, message);
                        return Err(e.with_entry(path));
                    }
                    None => {
                        self.result.added.push(path.clone());
                        self.engine.new_folders.push(path);
                    }
                }
            }
            Change::Comment(text) => {
                let text = text.clone().filter(|t| !t.is_empty());
                if text != archive.info().comment {
                    self.comment = Some(text.unwrap_or_default());
                    self.result.comment_changed = true;
                }
            }
        }
        Ok(())
    }

    /// As with `mv`, a slash at the end means to move something into a folder.
    fn rename(&mut self, archive: &Archive, entry: &str, to: &str) -> Result<()> {
        let entries = archive.entries();
        let found = indices_of(archive, entry)?;
        let depth = clean_path(entry).split('/').count();
        // As it is written in the archive, not as it was typed.
        let old = found
            .first()
            .map(|&i| clean_path(&entries[i].path))
            .unwrap_or_default();
        let old = old.split('/').take(depth).collect::<Vec<_>>().join("/");
        let name = old.rsplit('/').next().unwrap_or_default();
        let new = match to.strip_suffix('/') {
            Some(folder) => clean_path(&format!("{folder}/{name}")).into_owned(),
            None => clean_path(to).into_owned(),
        };
        if new.is_empty() {
            return Err(Error::invalid_argument("the new name must not be empty"));
        }
        if new == old {
            return Ok(());
        }
        if is_inside(&new, &old) {
            let message = "a folder cannot be moved into itself";
            return Err(Error::invalid_argument(message).with_entry(entry));
        }
        if find(entries, &new) == Some(true) {
            let message = "there is a folder of this name; end it with a slash to move into it";
            return Err(Error::new(ErrorCode::AlreadyExists, message).with_entry(new));
        }
        // Folders often have no entry of their own, so every single file in one
        // gets its new path.
        for index in found {
            let path = clean_path(&entries[index].path);
            let rest: Vec<&str> = path.split('/').skip(depth).collect();
            let parts = [&[new.as_str()], rest.as_slice()].concat();
            self.engine.rename.insert(index, parts.join("/"));
        }
        self.result.renamed.push((old, new));
        Ok(())
    }

    fn add(&mut self, items: Vec<Item>, entries: &[Entry], update: bool) {
        /// ZIP counts in steps of two seconds.
        const TOLERANCE: Duration = Duration::from_secs(2);
        let old: HashMap<&str, &Entry> = entries.iter().map(|e| (e.path.as_str(), e)).collect();
        for item in items {
            let existing = old.get(item.path.as_str());
            if let Some(existing) = existing {
                let is_folder = item.meta.kind.is_dir();
                if is_folder && existing.is_dir() {
                    continue;
                }
                let newer = match (item.meta.modified, existing.meta.modified) {
                    (Some(new), Some(old)) => new > old.saturating_add(TOLERANCE).unwrap_or(old),
                    _ => true,
                };
                if update && !newer {
                    continue;
                }
                self.result.replaced.push(item.path.clone());
            } else {
                self.result.added.push(item.path.clone());
            }
            self.result.bytes += item.size;
            self.engine.items.push(item);
        }
    }
}

/// `path` is somewhere below `folder`.
fn is_inside(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// Whether there is something of this name, and whether it is a folder.
fn find(entries: &[Entry], path: &str) -> Option<bool> {
    let mut found = None;
    for entry in entries {
        let other = clean_path(&entry.path);
        if is_inside(&other, path) || (other == path && entry.is_dir()) {
            return Some(true);
        }
        if other == path {
            found = Some(false);
        }
    }
    found
}

/// The one file an argument refers to.
fn single<'a>(archive: &'a Archive, wanted: &str) -> Result<&'a Entry> {
    let mut found = indices_of(archive, wanted)?.into_iter();
    match (found.next(), found.next()) {
        (Some(index), None) => Ok(&archive.entries()[index]),
        _ => {
            Err(Error::invalid_argument("a folder cannot be replaced by a file").with_entry(wanted))
        }
    }
}
