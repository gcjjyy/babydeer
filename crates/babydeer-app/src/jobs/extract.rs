//! Extracting archives.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use babydeer_core::{
    Error, ErrorCode, Result,
    extract::{self, Conflict, ConflictResolver, ExtractOptions, Resolution, SymlinkPolicy},
    reader::Selection,
};
use serde::Serialize;

use super::{
    Access, Answer, ConflictAction, Control, FileFacts, Question, Report, ReviewAction, Run, Stop,
    Work,
    access::How,
    output::{Decider, already_exists},
};
use crate::{
    App,
    nested::{Stamp, folder_of},
    options::{ConflictPolicy, FolderMode},
    problem::Problem,
    select::Filter,
};

/// Which archives to extract, where to and how.
#[derive(Debug, Clone, Default)]
pub struct ExtractRequest {
    pub archives: Vec<PathBuf>,
    pub access: Access,
    pub filter: Filter,
    /// Folder of the archive that is not recreated in the destination.
    pub base: Option<String>,
    /// `None` means next to each archive.
    pub destination: Option<PathBuf>,
    pub folder: FolderMode,
    pub conflicts: ConflictPolicy,
    /// Drop this many folders from the beginning of each path.
    pub strip_components: usize,
    /// Put all files into the same folder.
    pub flatten: bool,
    pub symlinks: SymlinkPolicy,
    /// Keep files that turned out to be damaged.
    pub keep_broken: bool,
    /// Move archives to the trash that were extracted completely.
    pub trash_archive: bool,
    /// Ask before writing programs or suspicious names from desktop extraction jobs.
    pub review: bool,
    /// Only find out what would happen.
    pub dry_run: bool,
}

/// An archive that was extracted, maybe not completely.
#[derive(Debug, Clone, Default)]
pub struct Extracted {
    /// Id of the format.
    pub format: String,
    /// Folder the content is in, including one made for this archive.
    pub destination: PathBuf,
    /// The same without the one made for this archive.
    pub requested: PathBuf,
    /// Files and folders at the top that were created.
    pub outputs: Vec<PathBuf>,
    pub files: u64,
    pub folders: u64,
    pub links: u64,
    /// Left out on purpose: existing files, devices, unsafe links.
    pub skipped: u64,
    pub bytes: u64,
    pub failures: Vec<Problem>,
    /// Why the extraction ended early. What is there already stays.
    pub stopped_by: Option<Error>,
    /// Entries that had no turn because of that. `None` if nobody knows how many.
    pub unreached: Option<u64>,
    /// The archive is in the trash now.
    pub trashed: bool,
    /// All requested files were extracted without skipping a conflict or review.
    pub fully_extracted: bool,
    /// What would be written, if that is all the request wanted to know.
    pub plan: Vec<PlannedFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannedFile {
    pub entry: String,
    pub target: PathBuf,
    pub folder: bool,
    pub size: Option<u64>,
    /// Something is there already.
    pub occupied: bool,
}

impl Work for Extracted {
    fn files(&self) -> u64 {
        // A folder or a link is also something to have extracted.
        self.files.max((self.folders + self.links).min(1))
    }

    fn bytes(&self) -> u64 {
        self.bytes
    }

    fn failures(&self) -> &[Problem] {
        &self.failures
    }

    fn outputs(&self) -> &[PathBuf] {
        &self.outputs
    }

    fn stopped_by(&self) -> Option<&Error> {
        self.stopped_by.as_ref()
    }
}

impl App {
    /// Extract archives one after the other.
    pub fn extract(&self, request: &ExtractRequest, control: &Control) -> Report<Extracted> {
        self.extract_with_paths(request, control, 0).0
    }

    /// Bound the history across the whole request, including a batch of archives.
    pub(crate) fn extract_with_paths(
        &self,
        request: &ExtractRequest,
        control: &Control,
        limit: usize,
    ) -> (Report<Extracted>, Vec<PathBuf>) {
        let run = Run::new(self, control);
        let mut written = Vec::new();
        let report = run.each(&request.archives, |path| {
            let remaining = limit.saturating_sub(written.len());
            run.extract(request, path, remaining, &mut written)
        });
        (report, written)
    }
}

impl Run<'_> {
    fn extract(
        &self,
        request: &ExtractRequest,
        path: &Path,
        written_limit: usize,
        written: &mut Vec<PathBuf>,
    ) -> Result<Extracted, Stop> {
        let requested = request.destination.clone();
        let requested = requested.unwrap_or_else(|| folder_of(path));
        let policy = self.conflict_policy(request.conflicts);
        let filter = &request.filter;
        // Streams can be extracted while finding out what is in them, but not if
        // something depends on it.
        let review = request.review && !request.dry_run;
        let defer_listing = !review
            && filter.is_all()
            && self.control.limits.max_entries == babydeer_core::Limits::default().max_entries
            && !request.dry_run
            && (policy.is_some() || is_empty_or_missing(&requested));
        let how = How {
            defer_listing,
            ..How::default()
        };
        let before = Stamp::of(path);
        let mut opened = self.open(&request.access, path, how, &self.opening())?;
        let listed = opened.archive.reader().is_listed();
        let mut complete = filter.is_all();
        let mut action = ReviewAction::Extract;
        if review && !listed {
            return Err(
                Error::unsupported_operation("could not review entries before extraction").into(),
            );
        }
        let selection = if listed {
            let mut wanted = filter.select(&opened.archive)?;
            if wanted.is_empty() && !filter.is_all() {
                let e = Error::new(ErrorCode::NotFound, "nothing in the archive matches");
                return Err(Stop::LeftOut(e.with_path(path)));
            }
            if review {
                action = self.review(path, opened.archive.entries(), &mut wanted)?;
            }
            let selection = self.unlock(&mut opened, &request.access, wanted.clone())?;
            complete &= selection == wanted;
            // Even with no explicit filter, system files may have been left out.
            if let Selection::Indices(indices) = &selection {
                complete &= indices.len() == opened.archive.entries().len();
            }
            selection
        } else {
            Selection::All
        };

        let mut options = ExtractOptions {
            written_limit,
            selection,
            folder: request.folder.into(),
            conflicts: policy.clone().unwrap_or(extract::ConflictPolicy::Fail),
            base: request.base.clone(),
            strip_components: request.strip_components,
            flatten: request.flatten,
            symlinks: request.symlinks,
            keep_broken: request.keep_broken,
            skip_junk: filter.skip_junk && !listed,
            sync_files: request.trash_archive && complete,
            ..ExtractOptions::new(&requested)
        };
        #[cfg(windows)]
        if action == ReviewAction::Restrict {
            options.folder = extract::FolderMode::Always;
            options.conflicts = extract::ConflictPolicy::Rename;
            options.symlinks = SymlinkPolicy::Skip;
            options.deny_execute = true;
        }
        let format = opened.archive.format().id.to_owned();
        if request.dry_run {
            // With this policy the plan would show the names of new folders.
            if policy.is_none() {
                options.conflicts = extract::ConflictPolicy::Fail;
            }
            let plan = opened.archive.plan_extraction(&options)?;
            return Ok(planned(&opened.archive, format, plan));
        }
        if policy.is_none() && listed {
            let plan = opened.archive.plan_extraction(&options)?;
            let mut conflicts = plan.conflicts();
            if let Some(first) = conflicts.next() {
                return Err(already_exists(&first.target, conflicts.count()).into());
            }
        }

        let report = opened.archive.extract(&options, &self.step(1.0))?;
        self.remember_password(&opened);
        let volumes = opened.archive.info().volumes;
        let is_inside = !opened.inside.is_empty();
        // Windows cannot move files that are open.
        drop(opened);

        let fully_extracted = action == ReviewAction::Extract
            && report.is_complete()
            && report.skipped == 0
            && self.tracker.took_everything();
        // A stream can only tell us about omitted system files after extraction.
        complete &= fully_extracted && report.junk == 0;
        let trashed = request.trash_archive && action == ReviewAction::Extract && {
            if is_inside {
                complete = false;
                self.warn("archive_kept", "it is part of another archive", Some(path));
            } else if !complete {
                self.warn(
                    "archive_kept",
                    "not everything was extracted, so the archive stays",
                    Some(path),
                );
            } else if before != Stamp::of(path) {
                // By another program.
                complete = false;
                self.warn("archive_kept", "it has been replaced", Some(path));
            }
            let files = if volumes.is_empty() {
                vec![path.to_path_buf()]
            } else {
                volumes
            };
            complete && self.trash(&files, "archive_kept")
        };
        written.extend(report.written);
        Ok(Extracted {
            format,
            outputs: if report.dest == requested || report.roots.is_empty() {
                report.roots
            } else {
                vec![report.dest.clone()]
            },
            destination: report.dest,
            requested,
            files: report.files,
            folders: report.directories,
            links: report.links,
            skipped: report.skipped,
            bytes: report.bytes,
            failures: report.failures.iter().map(Problem::from).collect(),
            stopped_by: report.stopped_by,
            unreached: report.unreached,
            trashed,
            fully_extracted,
            plan: Vec::new(),
        })
    }

    /// Decide once for this archive, using the same entry indices as the extractor.
    /// Bound the examples sent to the window even for archives with millions of entries.
    fn review(
        &self,
        path: &Path,
        entries: &[babydeer_core::Entry],
        wanted: &mut Selection,
    ) -> Result<ReviewAction> {
        use crate::kinds::risk;

        let mut examples = Vec::new();
        let mut other = false;
        let mut count = 0;
        for entry in entries {
            if !self.control.cancel.may_proceed() {
                return Err(Error::cancelled());
            }
            if !wanted.contains(entry.index) || entry.is_dir() {
                continue;
            }
            if let Some(reason) = risk(entry) {
                count += 1;
                // Keep disguised names visible even when a bundle starts with
                // a long list of otherwise ordinary programs.
                let position = examples.partition_point(|(r, _)| *r <= reason);
                if position < 3 {
                    examples.insert(position, (reason, entry.path.as_str()));
                    examples.truncate(3);
                }
            } else {
                other = true;
            }
        }
        if count == 0 {
            return Ok(ReviewAction::Extract);
        }
        let question = Question::Review {
            archive: crate::names::file_name(path),
            entries: examples
                .into_iter()
                .map(|(_, name)| {
                    // A hostile name may be much longer than any filesystem allows.
                    let start = name.ceil_char_boundary(name.len().saturating_sub(512));
                    let tail = name.get(start..).unwrap_or_default();
                    if start == 0 {
                        tail.to_owned()
                    } else {
                        format!("…{tail}")
                    }
                })
                .collect(),
            count,
            other,
            restrict: cfg!(windows),
        };
        let Answer::Review { action } = self.control.listener.ask(&question) else {
            return Err(Error::cancelled());
        };
        match action {
            ReviewAction::Extract => {}
            ReviewAction::Restrict if cfg!(windows) => {}
            ReviewAction::Omit if other => {
                *wanted = entries
                    .iter()
                    .filter(|e| wanted.contains(e.index) && (e.is_dir() || risk(e).is_none()))
                    .map(|e| e.index)
                    .collect();
            }
            _ => return Err(Error::cancelled()),
        }
        Ok(action)
    }

    /// In the engine's terms. `None` means to fail before anything is written.
    fn conflict_policy(&self, policy: ConflictPolicy) -> Option<extract::ConflictPolicy> {
        Some(match policy {
            ConflictPolicy::Rename => extract::ConflictPolicy::Rename,
            ConflictPolicy::Overwrite => extract::ConflictPolicy::Overwrite,
            ConflictPolicy::Newer => extract::ConflictPolicy::OverwriteOlder,
            ConflictPolicy::Older => extract::ConflictPolicy::Ask(Arc::new(OnlyOlder)),
            ConflictPolicy::Skip => extract::ConflictPolicy::Skip,
            ConflictPolicy::Ask if self.control.listener.can_ask() => {
                extract::ConflictPolicy::Ask(Arc::new(self.decider()))
            }
            ConflictPolicy::Ask | ConflictPolicy::Fail => return None,
        })
    }
}

fn planned(
    archive: &babydeer_core::Archive,
    format: String,
    plan: extract::ExtractPlan,
) -> Extracted {
    let entries = archive.entries();
    let files: Vec<PlannedFile> = plan
        .items
        .into_iter()
        .filter_map(|item| {
            let entry = entries.get(item.index)?;
            Some(PlannedFile {
                entry: entry.path.clone(),
                target: item.target,
                folder: entry.is_dir(),
                size: entry.size.filter(|_| entry.is_file()),
                occupied: item.occupied,
            })
        })
        .collect();
    Extracted {
        format,
        destination: plan.dest,
        files: files.iter().filter(|f| !f.folder).count() as u64,
        folders: files.iter().filter(|f| f.folder).count() as u64,
        bytes: files.iter().filter_map(|f| f.size).sum(),
        failures: plan.refused.iter().map(Problem::from).collect(),
        plan: files,
        ..Extracted::default()
    }
}

fn is_empty_or_missing(folder: &Path) -> bool {
    match fs::read_dir(folder) {
        Ok(mut content) => content.next().is_none(),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Replaces files that are newer than the ones in the archive.
struct OnlyOlder;

impl ConflictResolver for OnlyOlder {
    fn resolve(&self, conflict: &Conflict<'_>) -> Resolution {
        match (conflict.entry.meta.modified, conflict.existing_modified) {
            (Some(new), Some(old)) if new < old => Resolution::Overwrite,
            _ => Resolution::Skip,
        }
    }
}

impl ConflictResolver for Decider {
    fn resolve(&self, conflict: &Conflict<'_>) -> Resolution {
        let question = Question::Conflict {
            existing: FileFacts {
                path: conflict.existing.display().to_string(),
                size: conflict.existing_size,
                modified: conflict.existing_modified,
            },
            incoming: FileFacts {
                path: conflict.entry.path.clone(),
                size: conflict.entry.size,
                modified: conflict.entry.meta.modified,
            },
        };
        match self.decide(&question) {
            Some(ConflictAction::Rename) => Resolution::Rename,
            Some(ConflictAction::Overwrite) => Resolution::Overwrite,
            Some(ConflictAction::Skip) => Resolution::Skip,
            None => Resolution::Cancel,
        }
    }
}
