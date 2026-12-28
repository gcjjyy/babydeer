//! Operations on whole archives: create, edit, repack, test.
//!
//! Nothing gets lost silently here. Whatever cannot be carried over into a new
//! archive is an error before an old one is replaced, or a warning.

use std::{
    collections::{HashMap, HashSet},
    fs::File,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use serde::Serialize;

use crate::{
    collect::{CollectOptions, Collected, Item, Unreadable, collect},
    ctx::{Ctx, Observer},
    engine::Engine,
    entry::{Entry, EntryKind},
    error::{Error, Result, ResultExt},
    format::{FormatInfo, WriteCaps},
    origin::OriginMark,
    output::{Output, check_program_size, check_room, files_to_replace},
    stamp::Stamp,
    writer::{ArchiveWriter, CreateOptions, EntryData, InputFailure, WriteSummary},
};

mod check;
mod copy;
mod edit;
mod plan;
mod repack;

pub use check::{Salvage, TestReport};
pub use edit::{EditRequest, SetAside};
pub use repack::RepackRequest;

/// What came of writing an archive.
#[derive(Debug, Default, Serialize)]
pub struct CreateReport {
    #[serde(flatten)]
    pub summary: WriteSummary,
    /// Folders that were packed. Some formats only have entries for empty ones.
    pub folders: u64,
    /// Everything else that was packed and could be read completely.
    pub packed_files: u64,
    /// Input files that are missing from the archive or incomplete in it.
    pub unreadable: Vec<Unreadable>,
}

/// What [`Engine::create_from_files`] should do.
#[derive(Debug, Clone, Default)]
pub struct CreateRequest {
    /// The archive to write. Its extension decides about the format unless
    /// `format` is given.
    pub output: PathBuf,
    /// Format id, e.g. `"7z"`.
    pub format: Option<String>,
    /// Files and folders to compress.
    pub inputs: Vec<PathBuf>,
    pub collect: CollectOptions,
    pub options: CreateOptions,
    /// Replace an existing file.
    pub overwrite: bool,
}

impl Engine {
    /// Create an archive from files on disk.
    pub fn create_from_files(&self, request: &CreateRequest, ctx: &Ctx) -> Result<CreateReport> {
        let CreateRequest {
            output,
            format,
            inputs,
            collect: collect_options,
            options,
            overwrite,
        } = request;
        let format_id = format.as_deref();
        if inputs.is_empty() {
            return Err(Error::invalid_argument("nothing to compress"));
        }
        let (handler, format) = self.writable_format(output, format_id)?;
        let naming = Output::naming_for(handler, options);
        let mut skip = files_to_replace(output, options.volume_size, naming);
        skip.push(output.clone());
        let collect_options = collecting_for(format, collect_options);
        let collected = collect(inputs, &collect_options, &skip, ctx)?;
        let mut inputs = Inputs::new(collected, format, ctx);
        if inputs.items.is_empty() {
            return Err(inputs.first_problem().unwrap_or_else(|| {
                Error::invalid_argument("no files left after applying the filters")
            }));
        }
        let only_a_file = matches!(&*inputs.items, [only] if only.meta.kind.is_file());
        if !capabilities(format).multiple_entries && !only_a_file {
            return Err(Error::unsupported_operation(format!(
                "{} can only hold a single file; use a format like tar.{} for more",
                format.name, format.id
            )));
        }
        if options.level == 0 {
            // Nothing gets smaller, so the size is known.
            check_room(output, inputs.bytes, options.volume_size)?;
        }
        check_program_size(options, if options.level == 0 { inputs.bytes } else { 0 })?;
        ctx.set_totals(Some(inputs.bytes), Some(inputs.items.len() as u64));
        let ctx = &inputs.watch(ctx);
        let mut writer = self.create(output, format_id, options, *overwrite, ctx)?;
        inputs.add_to(&mut *writer, ctx)?;
        if inputs.opened == 0
            && let Some(problem) = inputs.first_problem()
        {
            return Err(problem);
        }
        let summary = writer.finish(ctx).at_path(output)?;
        let report = inputs.report(summary)?;
        ctx.emit();
        Ok(report)
    }
}

/// What a format can write; nothing if it is read-only.
fn capabilities(format: &FormatInfo) -> WriteCaps {
    format.write.unwrap_or(WriteCaps::NONE)
}

/// If a format has no symbolic links, it gets what they point to. Otherwise one
/// link would be enough to make an archive of a folder incomplete. Without hard links
/// it gets files several times.
fn collecting_for(format: &FormatInfo, options: &CollectOptions) -> CollectOptions {
    let mut options = options.clone();
    options.follow_symlinks |= !capabilities(format).symlinks;
    options.hard_links &= capabilities(format).hardlinks;
    options
}

/// The comment of an archive that takes the place of another one. The old one
/// is kept unless there is a new one; an empty one removes it.
fn settle_comment(
    options: &mut CreateOptions,
    old: Option<String>,
    format: &FormatInfo,
    ctx: &Ctx,
) {
    options.comment = match options.comment.take() {
        Some(new) => Some(new).filter(|new| !new.is_empty()),
        None if old.is_some() && !capabilities(format).comment => {
            let message = format!("{} archives have no comment", format.name);
            ctx.warn("comment_dropped", message, None);
            None
        }
        None => old,
    };
}

/// Files on their way into an archive.
struct Inputs {
    items: Vec<Item>,
    /// How many of them have been dealt with.
    done: usize,
    bytes: u64,
    /// Files that could be opened so far.
    opened: usize,
    unreadable: Vec<Unreadable>,
    /// Names of the files among them.
    missing: HashSet<String>,
    /// Entries of an existing archive that the files replace, by the names of the
    /// files. They are only given up for something that can be read.
    replaces: HashMap<String, Entry>,
    watcher: Option<Arc<Watcher>>,
}

impl Inputs {
    /// Leaves out links that somebody has collected for a format without them, and makes
    /// files of further names.
    fn new(collected: Collected, format: &FormatInfo, ctx: &Ctx) -> Self {
        let mut items = collected.items;
        if !capabilities(format).hardlinks {
            items.iter_mut().for_each(Item::separate);
        }
        if !capabilities(format).symlinks {
            items.retain(|item| {
                let is_link = matches!(item.meta.kind, EntryKind::Symlink { .. });
                if is_link {
                    warn_no_links(format, &item.path, ctx);
                }
                !is_link
            });
        }
        let sizes = items.iter().map(|item| item.size);
        Inputs {
            bytes: sizes.fold(0, u64::saturating_add),
            items,
            done: 0,
            opened: 0,
            unreadable: collected.unreadable,
            missing: HashSet::new(),
            replaces: HashMap::new(),
            watcher: None,
        }
    }

    /// Let files take the places of entries that they replace. All others follow
    /// behind them.
    fn replace(&mut self, entries: HashMap<String, Entry>) {
        let place = |path: &str| entries.get(path).map_or(usize::MAX, |entry| entry.index);
        for item in &mut self.items {
            // Links have to come after the file with the content.
            if let EntryKind::Hardlink { target } = &item.meta.kind
                && place(&item.path) < place(target)
            {
                item.separate();
            }
        }
        self.items.sort_by_key(|item| place(&item.path));
        self.replaces = entries;
    }

    /// The context for the writer. It notices files that change.
    fn watch(&mut self, ctx: &Ctx) -> Ctx {
        let watcher = Arc::new(Watcher {
            ctx: ctx.clone(),
            files: Mutex::default(),
        });
        self.watcher = Some(Arc::clone(&watcher));
        ctx.watched_by(watcher)
    }

    /// Add all files that are left.
    fn add_to(&mut self, writer: &mut dyn ArchiveWriter, ctx: &Ctx) -> Result<()> {
        self.add_until(None, writer, ctx)
    }

    /// Add the files that replace an entry in front of the one with the index `end`.
    fn add_until(
        &mut self,
        end: Option<usize>,
        writer: &mut dyn ArchiveWriter,
        ctx: &Ctx,
    ) -> Result<()> {
        while let Some(item) = self.items.get_mut(self.done) {
            let old = self.replaces.get(&item.path);
            if end.is_some_and(|end| old.is_none_or(|old| old.index >= end)) {
                break;
            }
            self.done += 1;
            ctx.check_cancelled()?;
            ctx.start_entry(&item.path);
            // The other name may be in a folder that can be read.
            if let EntryKind::Hardlink { target } = &item.meta.kind
                && self.missing.contains(target)
            {
                item.separate();
            }
            match item.open() {
                Ok(mut entry) => {
                    if let (Some(watcher), EntryData::File { file, .. }) =
                        (&self.watcher, &entry.data)
                    {
                        watcher.watch(&item.path, file);
                    }
                    let result = match old {
                        Some(old) => {
                            // What the disk knows nothing about.
                            entry.meta.comment.clone_from(&old.meta.comment);
                            entry.meta.unix_mode = entry.meta.unix_mode.or(old.meta.unix_mode);
                            writer.replace(old, entry, ctx)
                        }
                        None => writer.add(entry, ctx),
                    };
                    result.at_entry(&*item.path)?;
                    self.opened += 1;
                }
                Err(e) if old.is_some() => {
                    return Err(e.with_entry(&*item.path));
                }
                Err(e) => {
                    ctx.advance(item.size);
                    ctx.finish_entry(&item.path, Err(&e));
                    self.unreadable.push(Unreadable::new(&item.source, &e));
                    self.missing.insert(item.path.clone());
                }
            }
        }
        Ok(())
    }

    /// Put together what became of the files. Fails if the writer could not read
    /// something that must not get lost.
    fn report(self, mut summary: WriteSummary) -> Result<CreateReport> {
        let mut unreadable = self.unreadable;
        let mut incomplete = self.missing;
        let failures = std::mem::take(&mut summary.failures);
        if !failures.is_empty() {
            let items = self.items.iter().map(|item| (&*item.path, &item.source));
            let sources: HashMap<&str, &PathBuf> = items.collect();
            for failure in failures {
                match sources.get(&*failure.path) {
                    Some(source) if self.replaces.contains_key(&failure.path) => {
                        return Err(lost(failure).with_path(source));
                    }
                    Some(source) => {
                        unreadable.push(Unreadable {
                            path: source.to_path_buf(),
                            code: failure.code,
                            message: failure.message,
                        });
                        incomplete.insert(failure.path);
                    }
                    None => return Err(lost(failure)),
                }
            }
        }
        let is_folder = |item: &&Item| item.meta.kind.is_dir();
        let folders = self.items.iter().filter(is_folder).count();
        let packed = self
            .items
            .iter()
            .filter(|item| !incomplete.contains(&item.path));
        Ok(CreateReport {
            folders: folders as u64,
            packed_files: packed.filter(|item| !is_folder(item)).count() as u64,
            summary,
            unreadable,
        })
    }

    fn first_problem(&self) -> Option<Error> {
        let first = self.unreadable.first()?;
        Some(Error::new(first.code, first.message.clone()).with_path(&first.path))
    }
}

/// The error if something that another archive contains did not get into the new
/// one.
fn lost(failure: InputFailure) -> Error {
    Error::new(failure.code, failure.message).with_entry(failure.path)
}

fn warn_incomplete(ctx: &Ctx) {
    let message = "the archive is damaged; the new one contains only what could be found in it";
    ctx.warn("incomplete_source", message, None);
}

/// Windows and macOS warn before starting programs from downloaded archives. A
/// new version of an archive is no less dangerous.
fn mark_origin(mark: &OriginMark, new: &Path, ctx: &Ctx) {
    if let Err(e) = mark.apply(new) {
        ctx.warn("origin_not_marked", e.to_string(), None);
    }
}

fn warn_no_links(format: &FormatInfo, link: &str, ctx: &Ctx) {
    let message = format!("{} archives have no symbolic links", format.name);
    ctx.warn("skipped_link", message, Some(link));
}

/// Finds out which files were changed by somebody else while they were read.
struct Watcher {
    ctx: Ctx,
    /// Another handle on each file that is being read, by the name of the entry.
    files: Mutex<HashMap<String, (File, Stamp)>>,
}

impl Watcher {
    fn watch(&self, entry: &str, file: &File) {
        if let (Ok(file), Some(stamp)) = (file.try_clone(), Stamp::of_file(file)) {
            self.files().insert(entry.to_owned(), (file, stamp));
        }
    }

    fn files(&self) -> MutexGuard<'_, HashMap<String, (File, Stamp)>> {
        self.files.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Observer for Watcher {
    fn entry_finished(&self, path: &str, result: std::result::Result<(), &Error>) {
        let Some((file, before)) = self.files().remove(path) else {
            return;
        };
        if result.is_ok() && Stamp::of_file(&file) != Some(before) {
            self.ctx.warn(
                "changed_while_reading",
                "the file was changed while it was being read, so the copy may be inconsistent",
                Some(path),
            );
        }
    }
}
