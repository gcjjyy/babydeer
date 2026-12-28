use std::{io, path::PathBuf};

use babydeer_app::{
    Filter,
    jobs::{ExtractRequest, Extracted},
    options::FolderMode,
    text,
};
use babydeer_core::extract::SymlinkPolicy;
use clap::{Args, ValueEnum};
use schemars::JsonSchema;
use serde::Serialize;

use super::{Command, failures, finish, input_paths, paths, stopped_by};
use crate::{
    env::{Env, Input, absolute},
    options::{EntryList, OnConflict, OpenOptions, OutputLimits, patterns_from},
    outcome::{Failures, Notice, Outcome, first},
    text::{short_path, visible},
    ui::Ui,
};

#[derive(Debug, Clone, Args)]
pub struct Extract {
    /// The archive, or - for standard input
    #[arg(value_name = "ARCHIVE")]
    pub archive: PathBuf,
    /// Paths, folders or patterns to extract; everything if not given. With --each more archives
    #[arg(value_name = "ENTRY")]
    pub entries: Vec<String>,
    /// Destination folder [default: the current folder]
    #[arg(short, long, value_name = "DIR")]
    pub output: Option<PathBuf>,
    /// Whether to make a folder named after the archive
    // Who wants to have no folders does not want this one either.
    #[arg(
        long,
        value_name = "WHEN",
        default_value = "smart",
        default_value_if("flat", "true", "never")
    )]
    pub folder: Folder,
    /// What to do about existing files
    #[arg(long, value_name = "WHAT")]
    pub on_conflict: Option<OnConflict>,
    /// Only extract files matching this pattern. Can be repeated
    #[arg(long, value_name = "PATTERN")]
    pub include: Vec<String>,
    /// Leave out what matches this pattern. Can be repeated
    #[arg(short = 'x', long, value_name = "PATTERN")]
    pub exclude: Vec<String>,
    /// Read patterns to leave out from this file, one per line
    #[arg(long, value_name = "FILE")]
    pub exclude_from: Vec<PathBuf>,
    /// Drop the first N folders of each path
    #[arg(long, value_name = "N", default_value_t = 0)]
    pub strip_components: usize,
    /// Extract all files into the same folder
    #[arg(long)]
    pub flat: bool,
    /// Which symbolic links to create
    #[arg(long, value_name = "WHICH", default_value = "contained")]
    pub symlinks: Symlinks,
    /// Keep damaged files instead of deleting them
    #[arg(long)]
    pub keep_broken: bool,
    /// Also extract __MACOSX, .DS_Store and Thumbs.db
    #[arg(long)]
    pub junk: bool,
    /// Move the archive to the trash if everything was extracted
    #[arg(long)]
    pub delete_archive: bool,
    #[command(flatten)]
    pub limits: OutputLimits,
    /// Show what would be extracted, write nothing
    #[arg(long)]
    pub dry_run: bool,
    /// Take several archives; each is extracted with the same options
    #[arg(long)]
    pub each: bool,
    #[command(flatten)]
    pub list: EntryList,
    #[command(flatten)]
    pub open: OpenOptions,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum Folder {
    /// Only if the archive has several items at its top level
    #[default]
    Smart,
    Always,
    Never,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum Symlinks {
    /// Those that stay inside the destination
    #[default]
    Contained,
    All,
    Skip,
}

/// What was extracted.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ExtractResult {
    /// Sums over all archives.
    pub files: u64,
    pub bytes: u64,
    pub archives: Vec<ExtractedArchive>,
}

#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct ExtractedArchive {
    pub archive: String,
    /// `false` if the archive could not be extracted at all or was left out.
    pub extracted: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub format: String,
    /// Folder the content is in, including one made for this archive.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub destination: String,
    /// Without links, which `list` counts as files as well.
    pub files: u64,
    pub folders: u64,
    pub links: u64,
    /// Files left out on purpose, such as existing ones with --on-conflict skip.
    pub skipped: u64,
    pub bytes: u64,
    /// The archive is in the trash now.
    pub trashed: bool,
    /// Entries that had no turn because the extraction ended early.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unreached: Option<u64>,
    /// Why the archive could not be extracted, or not to its end.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Notice>,
    /// Entries that could not be extracted.
    #[serde(flatten)]
    pub failed: Failures,
    /// Number of files and folders that were created at the top of the destination.
    pub output_count: usize,
    /// The first 100 of them.
    #[serde(serialize_with = "first")]
    #[schemars(with = "Vec<String>")]
    pub outputs: Vec<String>,
    /// With --dry-run, everything that would be written.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<Vec<Planned>>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Planned {
    pub entry: String,
    pub target: String,
    pub folder: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Something is there already.
    pub exists: bool,
}

impl Extract {
    fn request(&self, env: &Env) -> Result<(ExtractRequest, Vec<PathBuf>, Vec<Input>), Notice> {
        let mut given = vec![self.archive.clone()];
        let mut entries = self.entries.clone();
        if self.each {
            given.extend(entries.drain(..).map(PathBuf::from));
        }
        entries.extend(self.list.read(env)?);
        if self.delete_archive && !entries.is_empty() {
            return Err(Notice::usage(
                "--delete-archive needs everything to be extracted, not only some entries",
            ));
        }
        let inputs = env.inputs(&given)?;
        let mut exclude = self.exclude.clone();
        exclude.extend(patterns_from(&self.exclude_from)?);
        let request = ExtractRequest {
            archives: input_paths(&inputs),
            access: self.open.access(env)?,
            filter: Filter {
                entries,
                include: self.include.clone(),
                exclude,
                skip_junk: !self.junk,
            },
            base: None,
            destination: Some(self.output.clone().unwrap_or_else(|| PathBuf::from("."))),
            folder: match self.folder {
                Folder::Smart => FolderMode::Smart,
                Folder::Always => FolderMode::Always,
                Folder::Never => FolderMode::Never,
            },
            conflicts: OnConflict::policy(self.on_conflict),
            strip_components: self.strip_components,
            flatten: self.flat,
            symlinks: match self.symlinks {
                Symlinks::Contained => SymlinkPolicy::Contained,
                Symlinks::All => SymlinkPolicy::All,
                Symlinks::Skip => SymlinkPolicy::Skip,
            },
            keep_broken: self.keep_broken,
            trash_archive: self.delete_archive,
            review: false,
            dry_run: self.dry_run,
        };
        Ok((request, given, inputs))
    }

    fn describe(&self, done: &Extracted) -> ExtractedArchive {
        let plan = done.plan.iter().map(|p| Planned {
            entry: p.entry.clone(),
            target: absolute(&p.target),
            folder: p.folder,
            size: p.size,
            exists: p.occupied,
        });
        ExtractedArchive {
            archive: String::new(),
            extracted: !self.dry_run,
            format: done.format.clone(),
            destination: absolute(&done.destination),
            output_count: done.outputs.len(),
            outputs: paths(&done.outputs),
            files: done.files,
            folders: done.folders,
            links: done.links,
            skipped: done.skipped,
            bytes: done.bytes,
            failed: failures(&done.failures),
            trashed: done.trashed,
            plan: self.dry_run.then(|| plan.collect()),
            unreached: done.unreached,
            error: None,
        }
    }
}

impl Command for Extract {
    type Output = ExtractResult;

    fn run(&self, env: &Env) -> Outcome<ExtractResult> {
        let (request, given, _inputs) = match self.request(env) {
            Ok(request) => request,
            Err(e) => return Outcome::failed(e),
        };
        let mut control = env.control.clone();
        self.limits.apply(&mut control.limits);
        let report = env.app.extract(&request, &control);
        let bytes = report.bytes();
        finish(
            &report,
            &given,
            |archive, result, _| match result {
                Ok(done) => ExtractedArchive {
                    error: stopped_by(done, &archive),
                    archive,
                    ..self.describe(done)
                },
                Err(e) => ExtractedArchive {
                    archive,
                    error: Some(e),
                    ..ExtractedArchive::default()
                },
            },
            |archives| ExtractResult {
                files: archives.iter().map(|a| a.files).sum(),
                bytes,
                archives,
            },
        )
    }

    fn print(&self, data: &ExtractResult, ui: &Ui) -> io::Result<()> {
        let texts = &ui.texts;
        let several = data.archives.len() > 1;
        for archive in &data.archives {
            if let Some(e) = &archive.error {
                if several {
                    ui.failure(e);
                }
                if archive.outputs.is_empty() {
                    continue;
                }
            }
            for planned in archive.plan.iter().flatten().filter(|p| !p.folder) {
                let mut line = visible(&short_path(&planned.target)).into_owned();
                if planned.exists {
                    line = format!("{line}  ({})", text!(texts, "cli.exists"));
                }
                ui.line(&line)?;
            }
            ui.failures(&archive.failed.failures);
            // One thing is best called by its name.
            let place = match archive.outputs.as_slice() {
                [only] => only,
                _ => &archive.destination,
            };
            let key = if self.dry_run {
                "cli.wouldExtract"
            } else {
                "cli.extracted"
            };
            let mut line = text!(
                texts,
                key,
                files = ui.files(archive.files + archive.links),
                size = texts.size(archive.bytes),
                place = &*visible(&short_path(place)),
            );
            if several {
                line = format!("{}: {line}", visible(&archive.archive));
            }
            if archive.skipped > 0 {
                line.push_str(". ");
                line.push_str(&text!(texts, "cli.skipped", count = archive.skipped));
            }
            ui.done(&line)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use babydeer_core::Limits;
    use clap::Parser;

    use super::Extract;

    #[derive(Parser)]
    struct Line {
        #[command(flatten)]
        extract: Extract,
    }

    #[test]
    fn whoever_names_a_size_gets_it() {
        let mut limits = Limits::default();
        let line = Line::try_parse_from(["x", "zeros.bz2", "--max-size", "10g"]).unwrap();
        line.extract.limits.apply(&mut limits);
        assert!(limits.check_output(9 << 30, 1000).is_ok());
        assert!(limits.check_output(11 << 30, 1000).is_err());
    }
}
