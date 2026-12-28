//! Writing archive contents to disk, safely.
//!
//! All formats funnel through [`Archive::extract`]. An archive is an untrusted
//! program for creating files, so these rules hold whatever is in it:
//!
//! * Nothing outside the destination is read, changed or created. Names are
//!   cleaned by [`sanitize`](crate::sanitize::sanitize), and attempts to climb
//!   out are refused. Folders are held open and entered one by one, so that no
//!   link can redirect anything, whenever it appears.
//! * Nothing inside the destination is replaced without the consent of the user,
//!   see [`ConflictPolicy`]. Different entries that get the same name on this
//!   system do not replace each other either. Only of entries with exactly the
//!   same name the last one counts, as in a tar file that was appended to.
//! * A file has its final name only when it is complete. If something goes
//!   wrong, the old file is still there and nothing is left of the new one.
//! * Symbolic links are made last and only if they do not lead outside, see
//!   [`SymlinkPolicy`]. Hard links and copies refer to files that this extraction
//!   has written, never to others.
//! * Nobody gets more rights than new files usually give them, set-uid and the
//!   like are dropped, and device nodes are not extracted.
//!
//! The order is: folders, files and hard links on several threads, removal of
//! folders that stayed empty, symbolic links, times and permissions of folders.
//!
//! Archives without a table of contents become known only by unpacking them.
//! They are extracted in one go nevertheless, if necessary into a temporary
//! folder until it is clear whether they need a folder of their own.

mod home;
mod job;
mod links;
mod names;
mod place;
mod space;
mod staging;
mod sys;
mod tree;

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fmt,
    fs::File,
    io,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::Serialize;

use crate::{
    ctx::{Ctx, OutputMeter},
    engine::Archive,
    entry::{Entry, EntryKind},
    error::{Error, ErrorCode, Result, ResultExt},
    folders::Folders,
    fsutil::Capacity,
    origin::OriginMark,
    reader::{ArchiveReader, Flow, Selection, classify},
    time::Timestamp,
};
use home::{Home, NewFolders, no_free_name};
use job::{Job, Links};
use names::{Layout, Names, Obstacles, numbered_names};
use place::no_data;
use staging::Staging;
use sys::FileId;

/// Whether to put the content into a folder named after the archive.
///
/// If that folder exists already, [`ConflictPolicy::Rename`] makes a new one
/// with a number. All other policies are about single files, so the content is
/// merged into the existing folder.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FolderMode {
    /// Only if the archive has several top-level items, so that they do not
    /// litter the destination, or to keep its only folder apart from an existing
    /// one.
    #[default]
    Smart,
    Always,
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    Overwrite,
    Skip,
    /// Keep both by choosing a free name for the new file.
    Rename,
    /// Stop the whole operation.
    Cancel,
}

/// A file is in the way.
#[derive(Debug)]
pub struct Conflict<'a> {
    pub existing: &'a Path,
    pub existing_size: Option<u64>,
    pub existing_modified: Option<Timestamp>,
    pub entry: &'a Entry,
}

/// Asks the user what to do about an existing file.
pub trait ConflictResolver: Send + Sync {
    fn resolve(&self, conflict: &Conflict<'_>) -> Resolution;
}

#[derive(Clone, Default)]
pub enum ConflictPolicy {
    Overwrite,
    /// Overwrite only files older than the archived ones.
    OverwriteOlder,
    Skip,
    #[default]
    Rename,
    /// Treat an existing file as an error.
    Fail,
    Ask(Arc<dyn ConflictResolver>),
}

impl ConflictPolicy {
    fn may_replace(&self) -> bool {
        !matches!(
            self,
            ConflictPolicy::Skip | ConflictPolicy::Rename | ConflictPolicy::Fail
        )
    }
}

impl fmt::Debug for ConflictPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ConflictPolicy::Overwrite => "Overwrite",
            ConflictPolicy::OverwriteOlder => "OverwriteOlder",
            ConflictPolicy::Skip => "Skip",
            ConflictPolicy::Rename => "Rename",
            ConflictPolicy::Fail => "Fail",
            ConflictPolicy::Ask(_) => "Ask",
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SymlinkPolicy {
    /// Create links that stay inside the destination, skip others.
    #[default]
    Contained,
    /// Create all links as stored. Only for trusted archives.
    All,
    Skip,
}

#[derive(Debug, Clone)]
pub struct ExtractOptions {
    pub dest: PathBuf,
    /// Include up to this many regular files in the report for the window's
    /// history. Paths longer than 4096 bytes are omitted to bound its size.
    pub written_limit: usize,
    pub selection: Selection,
    pub folder: FolderMode,
    pub conflicts: ConflictPolicy,
    /// Path prefix inside the archive that is not recreated on disk, e.g. the
    /// folder a user is currently looking at.
    pub base: Option<String>,
    pub strip_components: usize,
    /// Put all files directly into the destination.
    pub flatten: bool,
    pub symlinks: SymlinkPolicy,
    pub restore_times: bool,
    /// Restore Unix permissions, or the attributes of Windows. Nobody gets more
    /// rights than they have on other new files (the umask), and the owner can
    /// always read files and use folders.
    pub restore_permissions: bool,
    /// Restore exactly the permissions in the archive, even dangerous ones like
    /// set-uid. Only for trusted archives. Owners are never restored.
    pub exact_permissions: bool,
    /// Keep files whose checksum was wrong or whose data ended early. They count
    /// as failures all the same.
    pub keep_broken: bool,
    /// Leave out `__MACOSX`, `.DS_Store` and the like.
    pub skip_junk: bool,
    /// Mark extracted files as downloaded if the archive was.
    pub propagate_origin: bool,
    /// Flush each file to disk before giving it its final name. Use this when
    /// the caller intends to discard the original archive after extraction.
    pub sync_files: bool,
    /// Require a fresh directory that denies FILE_EXECUTE on the files below
    /// it. This does not stop an interpreter from reading a script.
    #[cfg(windows)]
    pub deny_execute: bool,
}

impl ExtractOptions {
    pub fn new(dest: impl Into<PathBuf>) -> Self {
        ExtractOptions {
            dest: dest.into(),
            written_limit: 0,
            selection: Selection::All,
            folder: FolderMode::default(),
            conflicts: ConflictPolicy::default(),
            base: None,
            strip_components: 0,
            flatten: false,
            symlinks: SymlinkPolicy::default(),
            restore_times: true,
            restore_permissions: true,
            exact_permissions: false,
            keep_broken: false,
            skip_junk: false,
            propagate_origin: true,
            sync_files: false,
            #[cfg(windows)]
            deny_execute: false,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct EntryFailure {
    pub index: usize,
    pub path: String,
    pub code: ErrorCode,
    pub message: String,
}

impl EntryFailure {
    pub(crate) fn new(entry: &Entry, error: &Error) -> Self {
        EntryFailure {
            index: entry.index,
            path: entry.path.clone(),
            code: error.code(),
            message: error.message().to_owned(),
        }
    }
}

/// What has become of the selected entries. Every one of them is counted exactly
/// once, except for folders that coincide with the destination and for which
/// nothing had to be done.
#[derive(Debug, Default, Serialize)]
pub struct ExtractReport {
    /// Folder the content ended up in, including one created for the archive.
    pub dest: PathBuf,
    /// Top-level files and folders that now exist because of the extraction.
    pub roots: Vec<PathBuf>,
    /// Final paths, in archive order, when requested by the caller.
    #[serde(skip)]
    pub written: Vec<PathBuf>,
    /// Files written, including copies of others.
    pub files: u64,
    pub directories: u64,
    /// Symbolic links, and hard links to files that were written.
    pub links: u64,
    /// Entries left out on purpose (conflicts, unsupported kinds, links that
    /// lead outside, earlier versions of a file).
    pub skipped: u64,
    /// Entries left out because of [`ExtractOptions::skip_junk`].
    pub junk: u64,
    /// Data in the files written.
    pub bytes: u64,
    pub failures: Vec<EntryFailure>,
    /// Why the extraction ended early, for example because the user cancelled it
    /// or the disk is full.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stopped_by: Option<Error>,
    /// Entries that nothing was done about because the extraction ended early.
    /// `None` if it ended before it was known how many there are.
    pub unreached: Option<u64>,
}

impl ExtractReport {
    /// Whether nothing went wrong. That does not mean that everything is on the
    /// disk now, see `skipped`.
    pub fn is_complete(&self) -> bool {
        self.failures.is_empty() && self.stopped_by.is_none()
    }
}

/// What an extraction would do.
#[derive(Debug, Default, Serialize)]
pub struct ExtractPlan {
    /// Folder the content would end up in.
    pub dest: PathBuf,
    pub items: Vec<PlannedItem>,
    /// Entries that would be refused because of their names.
    pub refused: Vec<EntryFailure>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannedItem {
    pub index: usize,
    pub target: PathBuf,
    /// Something is there already. Folders that exist are no obstacle for
    /// folders.
    pub occupied: bool,
}

impl ExtractPlan {
    pub fn conflicts(&self) -> impl Iterator<Item = &PlannedItem> {
        self.items.iter().filter(|item| item.occupied)
    }
}

/// Metadata files written by operating systems, useless anywhere else.
pub fn is_junk(path: &str) -> bool {
    path.split('/').any(|c| c == "__MACOSX")
        || matches!(
            path.rsplit('/').next(),
            Some(".DS_Store" | "Thumbs.db" | "desktop.ini" | "Desktop.ini")
        )
}

impl Archive {
    /// Deliver a single promised file at the path chosen by the receiving application.
    /// Use the regular extractor so checksums, quarantine and permissions apply. The
    /// private draft lives on the receiving volume and moves into place without copying.
    pub fn deliver_file(&mut self, index: usize, target: &Path, ctx: &Ctx) -> Result<()> {
        let parent = target
            .parent()
            .filter(|p| p.is_absolute())
            .ok_or_else(|| Error::invalid_argument("a drop needs an absolute path"))?;
        if !self.entries().get(index).is_some_and(Entry::is_file) {
            return Err(Error::invalid_argument("a regular file is required"));
        }
        let staging = tempfile::Builder::new()
            .prefix(".babydeer-drop-")
            .tempdir_in(parent)?;
        let options = ExtractOptions {
            flatten: true,
            folder: FolderMode::Never,
            selection: Selection::from_iter([index]),
            ..ExtractOptions::new(staging.path())
        };
        let report = self.extract(&options, ctx)?;
        if let [path] = report.roots.as_slice()
            && report.is_complete()
            && report.files == 1
            && path.parent() == Some(staging.path())
            && std::fs::symlink_metadata(path)?.is_file()
        {
            crate::fsutil::rename_new(path, target).at_path(target)?;
            crate::fsutil::sync_folder(parent);
            return Ok(());
        }
        Err(report
            .stopped_by
            .unwrap_or_else(|| Error::new(ErrorCode::Io, "could not deliver file")))
    }
}

impl Archive {
    /// Unpack the selected entries to disk.
    ///
    /// Problems with single entries are collected in the report. If the whole
    /// operation has to end early, the report tells what has been done until
    /// then, and why it ended. An `Err` means that nothing has been done.
    pub fn extract(&mut self, options: &ExtractOptions, ctx: &Ctx) -> Result<ExtractReport> {
        #[cfg(windows)]
        if options.deny_execute
            && (options.folder != FolderMode::Always
                || !makes_new_folder(options)
                || options.symlinks != SymlinkPolicy::Skip)
        {
            return Err(Error::invalid_argument(
                "execution restrictions require a fresh folder and no symbolic links",
            ));
        }
        self.passwords.begin_operation();
        let ctx = &ctx.stoppable();
        let mut is_known = self.reader.is_listed();
        if !is_known && options.selection != Selection::All {
            self.list(ctx)?;
            is_known = true;
        }
        let result = if is_known {
            self.extract_listed(options, ctx)
        } else {
            self.extract_stream(options, ctx)
        };
        ctx.emit();
        result
    }

    /// Extract an archive with a complete list of entries.
    fn extract_listed(&mut self, options: &ExtractOptions, ctx: &Ctx) -> Result<ExtractReport> {
        let superseded = self.superseded(options);
        let is_current = |entry: &&Entry| !superseded.contains(&entry.index);
        let to_read = ToRead::new(self, self.wanted(options).filter(is_current));
        ctx.set_totals(to_read.bytes, Some(self.wanted(options).count() as u64));
        let meter = self.meter().expecting(to_read.bytes);
        meter.check_announced(ctx.limits())?;

        let mut new_folders = NewFolders::new(self.origin_for(options));
        let dest = new_folders.open(&options.dest)?;
        // Under other rules what is there already stays or makes room.
        if matches!(options.conflicts, ConflictPolicy::Rename)
            && let Some(bytes) = to_read.bytes
        {
            Capacity::of(&dest.real)
                .check(bytes, 0)
                .at_path(&dest.shown)?;
        }
        let layout = self.layout(options, &dest.shown);
        let home = open_layout(&mut new_folders, dest, &layout, options)?;
        let job = self.job(options, layout.names, home, meter);
        let mut worker = job.worker(ctx);
        for entry in self.wanted(options) {
            let result = match &entry.meta.kind {
                _ if superseded.contains(&entry.index) => worker.supersede(entry),
                EntryKind::File | EntryKind::Symlink { .. } => continue,
                // They get their data together with the file.
                _ if to_read.is_link_with_data(entry) => continue,
                _ => worker.entry(entry, &mut io::empty(), None),
            };
            if let Err(e) = result {
                job.stop(e, ctx);
                break;
            }
        }
        drop(worker);
        self.read(&job, &to_read, ctx);
        self.finish(job, new_folders, &superseded, ctx)
    }

    /// Extract an archive whose content becomes known in the process.
    fn extract_stream(&mut self, options: &ExtractOptions, ctx: &Ctx) -> Result<ExtractReport> {
        let mut new_folders = NewFolders::new(self.origin_for(options));
        let dest = new_folders.open(&options.dest)?;
        if options.folder != FolderMode::Smart {
            let layout = self.layout(options, &dest.shown);
            return self.extract_blindly(options, layout, dest, new_folders, ctx);
        }

        // Only at the end it is clear what is at the top of the archive.
        let (staging, home) = Staging::new(&dest, &new_folders)?;
        let mut job = self.job(options, Names::new(options), home, self.meter());
        ctx.hold_back();
        self.read_unlisted(&job, ctx);
        let layout = self.layout(options, &dest.shown);
        let moved = staging.move_content(&mut job, &dest, &layout, &mut new_folders);
        if let Ok(true) = moved {
            ctx.release();
            drop(staging);
            // On Windows a folder that is open cannot be removed.
            drop(dest);
            return self.finish_stream(job, new_folders, ctx);
        }
        // Something is there already. Once more, and this time the rules for
        // conflicts apply to each file. Nobody has heard of the first time yet.
        ctx.discard();
        moved?;
        let stopped_by = job.into_state().report.stopped_by;
        drop(staging);
        match stopped_by {
            Some(e) if e.is_fatal() => Err(e),
            // As far as the archive is intact.
            Some(_) => self.extract_blindly(options, layout, dest, new_folders, ctx),
            None => self.extract_listed(options, ctx),
        }
    }

    /// Extract an archive to its final place without knowing what is in it.
    fn extract_blindly(
        &mut self,
        options: &ExtractOptions,
        layout: Layout,
        dest: Home,
        mut new_folders: NewFolders,
        ctx: &Ctx,
    ) -> Result<ExtractReport> {
        let home = open_layout(&mut new_folders, dest, &layout, options)?;
        let job = self.job(options, layout.names, home, self.meter());
        self.read_unlisted(&job, ctx);
        self.finish_stream(job, new_folders, ctx)
    }

    fn origin_for(&self, options: &ExtractOptions) -> Option<OriginMark> {
        self.origin().filter(|_| options.propagate_origin).cloned()
    }

    fn job<'a>(
        &self,
        options: &'a ExtractOptions,
        names: Names,
        home: Home,
        meter: OutputMeter,
    ) -> Job<'a> {
        let origin = self.origin_for(options);
        Job::new(options, names, home, origin, self.own_files(options), meter)
    }

    /// What must not be replaced as long as something is read from it.
    fn own_files(&self, options: &ExtractOptions) -> Vec<FileId> {
        if !options.conflicts.may_replace() {
            return Vec::new();
        }
        let volumes = self.info().volumes;
        let files = volumes.iter().map(PathBuf::as_path).chain(self.path());
        let id_of = |path: &Path| FileId::of(&File::open(path).ok()?).ok();
        files.filter_map(id_of).collect()
    }

    fn meter(&self) -> OutputMeter {
        OutputMeter::new(self.packed_size())
    }

    /// Entries that are followed by another one with exactly the same name.
    /// Folders are not replaced by others but merged with them.
    fn superseded(&self, options: &ExtractOptions) -> HashSet<usize> {
        let mut names = HashSet::new();
        let mut superseded = HashSet::new();
        let entries: Vec<&Entry> = self.wanted(options).collect();
        for entry in entries.into_iter().rev() {
            if !matches!(entry.meta.kind, EntryKind::Directory | EntryKind::Special)
                && !names.insert(entry.path.as_str())
            {
                superseded.insert(entry.index);
            }
        }
        superseded
    }

    /// Read files on as many threads as it is worthwhile.
    fn read(&mut self, job: &Job<'_>, to_read: &ToRead, ctx: &Ctx) {
        // Entries that could get the same name have to be extracted one after
        // the other, so that the result is always the same. That includes files
        // with something below them, for which there has to be a folder.
        let own_keys = |entry: &Entry| -> Vec<String> {
            let links = to_read.links.get(&entry.index);
            let links = links.iter().flat_map(|links| &links.entries);
            let names = std::iter::once(entry).chain(links);
            names.filter_map(|e| job.names.key(e)).collect()
        };
        let entries = self.entries().iter();
        let files = entries.filter(|e| ctx.threads() > 1 && to_read.selection.contains(e.index));
        let files = Folders::new(files.flat_map(own_keys).map(|key| (key.clone(), key)));
        let keys = |entry: &Entry| -> Vec<String> {
            let mut keys = own_keys(entry);
            let around = keys.iter().filter_map(|key| files.around(key));
            let around: Vec<String> = around.map(|(file, _)| file.clone()).collect();
            keys.extend(around);
            keys
        };
        let result = self.divide(&to_read.selection, ctx, keys, |reader, part, ctx| {
            let mut worker = job.worker(ctx);
            read_with(reader, part, ctx, &mut |entry, data| {
                let result = worker.entry(entry, data, to_read.links.get(&entry.index));
                // Now, so that the other threads stop at once.
                result.inspect_err(|e| job.stop(e.clone(), ctx))
            })
        });
        if let Err(e) = result {
            job.stop(e, ctx);
        }
    }

    /// Read a whole archive that is not listed. Links have to wait.
    fn read_unlisted(&mut self, job: &Job<'_>, ctx: &Ctx) {
        ctx.begin(None, None, Some(self.packed_size()));
        let mut worker = job.worker(ctx);
        let all = Selection::All;
        let result = read_with(&mut *self.reader, &all, ctx, &mut |entry, data| {
            let result = match &entry.meta.kind {
                _ if job.options.skip_junk && is_junk(&entry.path) => Ok(()),
                EntryKind::File | EntryKind::Directory | EntryKind::Special => {
                    worker.entry(entry, data, None)
                }
                _ => Ok(()),
            };
            result.inspect_err(|e| job.stop(e.clone(), ctx))
        });
        if let Err(e) = result {
            job.stop(e, ctx);
        }
    }

    /// Make the hard links of an archive that was not listed when its files were
    /// extracted.
    fn finish_stream(
        &mut self,
        job: Job<'_>,
        new_folders: NewFolders,
        ctx: &Ctx,
    ) -> Result<ExtractReport> {
        let superseded = self.superseded(job.options);
        let targets = self.link_targets();
        let mut worker = job.worker(ctx);
        let mut without_file = Vec::new();
        for entry in self.wanted(job.options) {
            let is_symlink = matches!(entry.meta.kind, EntryKind::Symlink { .. });
            let is_link = entry.meta.kind.data_source().is_some();
            let result = if !is_symlink && !is_link {
                continue;
            } else if superseded.contains(&entry.index) {
                worker.supersede(entry)
            } else if is_symlink {
                continue;
            } else {
                let data = targets.get(&entry.index).map(|&i| &self.entries()[i]);
                match data.and_then(|data| worker.find_made(data)) {
                    Some(file) => {
                        let result = ctx.check_cancelled();
                        let result = result.and_then(|()| worker.attach(entry, &file));
                        worker.settle(entry, result)
                    }
                    // The file was not wanted, or has been replaced by a later
                    // one of the same name.
                    None if data.is_some() && self.reader.is_listed() => {
                        without_file.push(entry);
                        continue;
                    }
                    None => worker.settle(entry, Err(no_data())),
                }
            };
            if let Err(e) = result {
                job.stop(e, ctx);
                break;
            }
        }
        drop(worker);
        let to_read = ToRead::new(self, without_file.into_iter());
        self.read(&job, &to_read, ctx);
        self.finish(job, new_folders, &superseded, ctx)
    }

    /// Do what has to wait until all files are there.
    fn finish(
        &self,
        job: Job<'_>,
        mut new_folders: NewFolders,
        superseded: &HashSet<usize>,
        ctx: &Ctx,
    ) -> Result<ExtractReport> {
        let mut worker = job.worker(ctx);
        worker.remove_empty_folders(false);
        for entry in self.wanted(job.options) {
            if matches!(entry.meta.kind, EntryKind::Symlink { .. })
                && !superseded.contains(&entry.index)
                && let Err(e) = worker.entry(entry, &mut io::empty(), None)
            {
                job.stop(e, ctx);
                break;
            }
        }

        // Rather nothing at all than a skeleton of folders, for example because
        // of a wrong password.
        let (is_empty, is_untouched) = {
            let report = &job.lock().report;
            let is_empty = report.files + report.links == 0 && !report.is_complete();
            (is_empty, report.failures.is_empty() && report.skipped == 0)
        };
        if is_empty {
            worker.remove_empty_folders(true);
        } else {
            worker.finish_folders();
            new_folders.keep();
        }
        drop(worker);

        let dest = if is_empty {
            job.options.dest.clone()
        } else {
            job.home.shown.clone()
        };
        let selected = self.entries().iter();
        let selected = selected.filter(|e| job.options.selection.contains(e.index));
        let selected = selected.count() as u64;
        let wanted = self.wanted(job.options).count() as u64;
        let is_listed = self.reader.is_listed();
        let state = job.into_state();
        let mut report = state.report;
        report.junk = selected - wanted;
        report.unreached = is_listed.then(|| wanted.saturating_sub(state.settled));
        report.roots = state.roots.iter().map(|name| dest.join(name)).collect();
        report.written = state
            .written
            .into_values()
            .map(|path| dest.join(path))
            .filter(|path| path.as_os_str().len() <= 4096)
            .collect();
        report.dest = dest;
        report.failures.sort_by_key(|failure| failure.index);
        match report.stopped_by.take_if(|_| is_empty && is_untouched) {
            Some(e) => Err(e),
            None => Ok(report),
        }
    }

    /// Find out what [`extract`](Archive::extract) would do without changing
    /// anything.
    pub fn plan_extraction(&self, options: &ExtractOptions) -> Result<ExtractPlan> {
        let layout = self.layout(options, &options.dest);
        let mut plan = ExtractPlan {
            dest: options.dest.clone(),
            ..ExtractPlan::default()
        };
        if let Some(name) = &layout.folder {
            let mut names = numbered_names(name, true).map(|name| options.dest.join(name));
            let is_free = |path: &PathBuf| path.symlink_metadata().is_err();
            let first = options.dest.join(name);
            plan.dest = if makes_new_folder(options) {
                let free = names.find(is_free);
                free.ok_or_else(|| no_free_name(&options.dest))?
            } else {
                if !is_free(&first) {
                    // Refuse the same ones as an extraction.
                    Home::open(&options.dest)?.child(name)?;
                }
                first
            };
        }
        let superseded = self.superseded(options);
        let mut obstacles = Obstacles::default();
        for entry in self.wanted(options) {
            if entry.meta.kind == EntryKind::Special || superseded.contains(&entry.index) {
                continue;
            }
            let path = match layout.names.place_of(entry) {
                Ok(Some(path)) => path,
                Ok(None) => continue,
                Err(e) => {
                    plan.refused.push(EntryFailure::new(entry, &e));
                    continue;
                }
            };
            let target = path.under(&plan.dest);
            plan.items.push(PlannedItem {
                index: entry.index,
                occupied: obstacles.exist_for(&target, entry.is_dir(), &plan.dest),
                target,
            });
        }
        Ok(plan)
    }
}

/// Entries that have to be read, and who gets their data.
struct ToRead {
    selection: Selection,
    /// Hard links and copies by the index of the entry with their data.
    links: HashMap<usize, Links>,
    with_data: HashSet<usize>,
    /// Size of the data, if known.
    bytes: Option<u64>,
}

impl ToRead {
    /// What to read for these entries.
    fn new<'a>(archive: &'a Archive, wanted: impl Iterator<Item = &'a Entry>) -> Self {
        let wanted: Vec<&Entry> = wanted.collect();
        let files = wanted.iter().filter(|entry| entry.is_file());
        let mut indices: BTreeSet<usize> = files.map(|entry| entry.index).collect();
        let mut links: HashMap<usize, Links> = HashMap::new();
        let mut with_data = HashSet::new();
        let mut copied = Some(0u64);
        let targets = archive.link_targets();
        for link in wanted {
            let Some(&index) = targets.get(&link.index) else {
                continue;
            };
            with_data.insert(link.index);
            let data = &archive.entries()[index];
            let to_file = links.entry(index).or_insert_with(|| Links {
                entries: Vec::new(),
                and_itself: !indices.insert(index),
            });
            if matches!(link.meta.kind, EntryKind::Copy { .. }) {
                copied = copied.zip(data.size).map(|(a, b)| a.saturating_add(b));
            }
            // Whoever is asked about a conflict wants to know the size.
            to_file.entries.push(Entry {
                size: data.size,
                ..link.clone()
            });
        }
        let selection = Selection::Indices(indices);
        let bytes = archive.unpacked_size(&selection);
        ToRead {
            selection,
            links,
            with_data,
            bytes: bytes.zip(copied).map(|(a, b)| a.saturating_add(b)),
        }
    }

    fn is_link_with_data(&self, entry: &Entry) -> bool {
        self.with_data.contains(&entry.index)
    }
}

/// Read entries with a reader that may be of the worst quality.
fn read_with(
    reader: &mut dyn ArchiveReader,
    selection: &Selection,
    ctx: &Ctx,
    sink: &mut dyn FnMut(&Entry, &mut dyn io::Read) -> Result<()>,
) -> Result<()> {
    let mut sink = |entry: &Entry, data: &mut dyn io::Read| {
        sink(entry, data)?;
        Ok(Flow::Continue)
    };
    let read = AssertUnwindSafe(|| reader.read_entries(selection, ctx, &mut sink));
    let result = catch_unwind(read);
    let result = result.unwrap_or_else(|_| Err(Error::internal("the reader broke down")));
    result.map_err(classify)
}

/// Whether a folder of our own must not have been there before.
fn makes_new_folder(options: &ExtractOptions) -> bool {
    matches!(options.conflicts, ConflictPolicy::Rename)
}

fn open_layout(
    new_folders: &mut NewFolders,
    dest: Home,
    layout: &Layout,
    options: &ExtractOptions,
) -> Result<Home> {
    match &layout.folder {
        #[cfg(windows)]
        Some(name) if options.deny_execute => new_folders.restricted(&dest, name),
        Some(name) => new_folders.open_in(&dest, name, makes_new_folder(options)),
        None => Ok(dest),
    }
}
