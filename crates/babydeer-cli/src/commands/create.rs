use std::{fs, io, path::PathBuf};

use babydeer_app::{
    jobs::{CreateRequest, Created},
    options::{CreateOptions, DEFAULT_LEVEL},
    text,
};
use babydeer_core::{ErrorCode, collect::CollectOptions};
use clap::Args;
use schemars::JsonSchema;
use serde::Serialize;

use super::{Command, about_new_archive, finish, paths, weak_encryption};
use crate::{
    env::{Env, absolute, is_dash, private_folder},
    options::{
        CompressionOptions, EncryptionOptions, OnExisting, SfxOptions, Size, names_from,
        patterns_from, read_text,
    },
    outcome::{Failures, Notice, Outcome, first},
    text::{short_path, visible},
    ui::Ui,
};

#[derive(Debug, Clone, Args)]
pub struct Create {
    /// The new archive, then the files and folders to put into it. Only the latter with -o or --each
    #[arg(value_name = "FILE", required_unless_present = "files_from")]
    pub files: Vec<PathBuf>,
    /// The new archive, - for standard output; with --each the folder for all archives
    #[arg(short, long, value_name = "PATH")]
    pub output: Option<PathBuf>,
    /// Format, if the name of the archive does not say it. See `babydeer formats`
    #[arg(short, long, value_name = "ID")]
    pub format: Option<String>,
    /// One archive for each file or folder, next to it or in the folder given with -o
    #[arg(long)]
    pub each: bool,
    /// What to do if the archive already exists
    #[arg(long, value_name = "WHAT")]
    pub on_conflict: Option<OnExisting>,
    #[command(flatten)]
    pub sfx: SfxOptions,
    /// Test the archive afterwards
    #[arg(long)]
    pub test: bool,
    /// Move the files to the trash after the archive was tested
    #[arg(long)]
    pub delete_source: bool,
    /// Show what would be archived, write nothing
    #[arg(long)]
    pub dry_run: bool,
    #[command(flatten)]
    pub collect: CollectArgs,
    /// Put everything into this folder inside the archive
    #[arg(long, value_name = "DIR", help_heading = "Files")]
    pub prefix: Option<String>,
    /// Store the content of folders without the folders themselves
    #[arg(long, help_heading = "Files")]
    pub contents: bool,
    #[command(flatten)]
    pub compression: CompressionOptions,
    #[command(flatten)]
    pub archive: ArchiveOptions,
    #[command(flatten)]
    pub encryption: EncryptionOptions,
}

/// Which files to take.
#[derive(Debug, Clone, Default, Args)]
pub struct CollectArgs {
    /// Leave out what matches this pattern. Can be repeated
    #[arg(short = 'x', long, value_name = "PATTERN", help_heading = "Files")]
    pub exclude: Vec<String>,
    /// Read patterns to leave out from this file, one per line
    #[arg(long, value_name = "FILE", help_heading = "Files")]
    pub exclude_from: Vec<PathBuf>,
    /// Only take files matching this pattern. Can be repeated
    #[arg(long, value_name = "PATTERN", help_heading = "Files")]
    pub include: Vec<String>,
    /// Also take .DS_Store, Thumbs.db and the like
    #[arg(long, help_heading = "Files")]
    pub junk: bool,
    /// Store the files links point to instead of the links
    #[arg(long, help_heading = "Files")]
    pub follow_symlinks: bool,
    /// Take more files from this list, one per line, or - for standard input
    #[arg(long, value_name = "LIST", help_heading = "Files")]
    pub files_from: Option<PathBuf>,
    /// The names in the list end with a NUL character instead of a new line
    #[arg(short = '0', long, requires = "files_from", help_heading = "Files")]
    pub null: bool,
}

impl CollectArgs {
    /// The files named on the command line and in the list.
    pub fn files(&self, given: &[PathBuf], env: &Env) -> Result<Vec<PathBuf>, Notice> {
        let mut files = given.to_vec();
        if let Some(list) = &self.files_from {
            let names = names_from(list, self.null, env)?;
            files.extend(names.into_iter().map(PathBuf::from));
        }
        Ok(files)
    }

    pub fn options(&self) -> Result<CollectOptions, Notice> {
        let mut exclude = self.exclude.clone();
        exclude.extend(patterns_from(&self.exclude_from)?);
        Ok(CollectOptions {
            exclude,
            include: self.include.clone(),
            skip_junk: !self.junk,
            follow_symlinks: self.follow_symlinks,
            ..CollectOptions::default()
        })
    }
}

/// What concerns a new archive as a whole.
#[derive(Debug, Clone, Default, Args)]
pub struct ArchiveOptions {
    /// Hide the file names as well. Needs a password and a format that can do it, such as 7z
    #[arg(long, help_heading = "Password")]
    pub encrypt_names: bool,
    /// Split the archive into parts of this size, e.g. 25M
    #[arg(short, long, value_name = "SIZE")]
    pub volume: Option<Size>,
    /// Comment to store in the archive
    #[arg(long, value_name = "TEXT", conflicts_with = "comment_file")]
    pub comment: Option<String>,
    /// Read the comment from this file
    #[arg(long, value_name = "FILE")]
    pub comment_file: Option<PathBuf>,
}

impl ArchiveOptions {
    pub fn comment(&self) -> Result<Option<String>, Notice> {
        match &self.comment_file {
            Some(path) => read_text(path).map(Some),
            None => Ok(self.comment.clone()),
        }
    }
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct CreateResult {
    /// Sums over all archives.
    pub files: u64,
    pub bytes: u64,
    pub packed_size: u64,
    pub archives: Vec<NewArchive>,
}

#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct NewArchive {
    /// The archive, or the first part of it. With --each and an error, the file
    /// that was to be archived.
    pub archive: String,
    pub created: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub format: String,
    pub files: u64,
    pub folders: u64,
    /// Size of the files in it.
    pub bytes: u64,
    pub packed_size: u64,
    pub tested: bool,
    /// The originals are in the trash now.
    pub trashed: bool,
    /// Why there is no archive.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Notice>,
    /// Files that could not be read and are therefore missing.
    #[serde(flatten)]
    pub failed: Failures,
    /// Number of files the archive consists of: more than one if it is split.
    pub output_count: usize,
    /// The first 100 of them.
    #[serde(serialize_with = "first")]
    #[schemars(with = "Vec<String>")]
    pub outputs: Vec<String>,
    /// With --dry-run, everything that would be archived.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<Vec<Planned>>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Planned {
    pub entry: String,
    pub source: String,
    pub folder: bool,
    pub size: u64,
}

impl Create {
    /// The archive and what to put into it.
    fn names(&self) -> Result<(Option<PathBuf>, Vec<PathBuf>), Notice> {
        if self.each || self.output.is_some() {
            return Ok((self.output.clone(), self.files.clone()));
        }
        let listed = self.collect.files_from.is_some();
        match self.files.split_first() {
            Some((archive, files)) if listed || !files.is_empty() => {
                Ok((Some(archive.clone()), files.to_vec()))
            }
            Some((only, _)) if fs::symlink_metadata(only).is_ok() => {
                let name = only.file_name().unwrap_or(only.as_os_str()).display();
                let given = only.display();
                Err(Notice::usage(format!(
                    "the name of the new archive is missing, as in: \
                     babydeer create {name}.zip {given}"
                )))
            }
            _ => Err(Notice::usage("there are no files to put into the archive")),
        }
    }

    fn request(&self, env: &Env) -> Result<CreateRequest, Notice> {
        let (output, inputs) = self.names()?;
        let inputs = self.collect.files(&inputs, env)?;
        if output.as_deref().is_some_and(is_dash) {
            return Err(Notice::usage(
                "an archive cannot be written into a JSON document",
            ));
        }
        if inputs.iter().any(|i| is_dash(i)) {
            let e = "standard input cannot be archived, because it has no name";
            return Err(Notice::usage(e));
        }
        if let Some(output) = output.as_deref().filter(|_| !self.each) {
            self.sfx.check_name(output)?;
        }
        let format = match (&self.format, &output) {
            (Some(format), _) => env.app.format(format)?,
            (None, Some(_)) if self.sfx.sfx && !self.each => {
                env.app.format(SfxOptions::DEFAULT_FORMAT)?
            }
            (None, Some(output)) if !self.each => {
                let known = env.app.engine().writable_format(output, None);
                let known = known.map(|(_, format)| format);
                known.map_err(|e| {
                    let e = Notice::from(e);
                    let guess = e.error_code() == ErrorCode::InvalidArgument;
                    if guess {
                        e.advise("cli.adviceFormat")
                    } else {
                        e
                    }
                })?
            }
            _ => return Err(Notice::usage("--each needs the format: -f zip")),
        };
        let mut collect = self.collect.options()?;
        collect.prefix.clone_from(&self.prefix);
        if self.contents {
            let folders: Vec<&PathBuf> = inputs.iter().filter(|i| i.is_dir()).collect();
            let [only] = folders.as_slice() else {
                return Err(Notice::usage("--contents works with one folder at a time"));
            };
            collect.base = Some(only.to_path_buf());
        }
        let compression = &self.compression;
        Ok(CreateRequest {
            output,
            each: self.each,
            options: CreateOptions {
                format: format.id.to_owned(),
                level: compression.level.unwrap_or(DEFAULT_LEVEL),
                method: compression.method.clone(),
                cipher: compression.encryption.clone(),
                encrypt_names: self.archive.encrypt_names,
                solid: compression.solid,
                volume_size: self.archive.volume.map(|Size(bytes)| bytes),
                extra: compression.extra()?,
                test: self.test,
                trash_source: self.delete_source,
            },
            password: self.encryption.read(env)?,
            comment: self.archive.comment()?,
            collect,
            conflicts: OnExisting::policy(self.on_conflict),
            self_extracting: self.sfx.read(),
            dry_run: self.dry_run,
            inputs,
        })
    }

    fn describe(&self, done: &Created) -> NewArchive {
        let plan = done.plan.iter().map(|p| Planned {
            entry: p.entry.clone(),
            source: absolute(&p.source),
            folder: p.folder,
            size: p.size,
        });
        let outputs = paths(&done.outputs);
        NewArchive {
            archive: outputs.first().cloned().unwrap_or_default(),
            created: !self.dry_run,
            format: done.format.clone(),
            output_count: outputs.len(),
            outputs,
            files: done.files,
            folders: done.folders,
            bytes: done.bytes,
            packed_size: done.packed,
            failed: failures_on_disk(&done.failures),
            tested: done.tested,
            trashed: done.trashed,
            plan: self.dry_run.then(|| plan.collect()),
            error: None,
        }
    }
}

/// Problems of files that were to be read.
pub(super) fn failures_on_disk(problems: &[babydeer_app::Problem]) -> Failures {
    let notices: Vec<_> = problems.iter().map(Notice::of_file).collect();
    notices.into()
}

/// Nobody knows whether the archive arrives behind standard output.
pub(super) fn deleting_too_early() -> Outcome<()> {
    let e = "--delete-source needs an archive in a file, not on standard output";
    Outcome::failed(Notice::usage(e))
}

/// Write an archive to a temporary folder and from there to standard output.
pub(super) fn to_stdout(
    ui: &Ui,
    name: &str,
    create: impl FnOnce(PathBuf) -> Outcome<()>,
) -> io::Result<Outcome<()>> {
    if ui.out.terminal {
        let e = Notice::usage("an archive is no text for a terminal; send it to a file or program");
        return Ok(Outcome::failed(e));
    }
    let folder = private_folder()?;
    let path = folder.path().join(name);
    let outcome = create(path.clone());
    if outcome.data.is_some() {
        ui.status.clear();
        let mut archive = fs::File::open(&path)?;
        io::copy(&mut archive, &mut io::stdout().lock())?;
    }
    Ok(outcome)
}

impl Command for Create {
    type Output = CreateResult;

    fn run(&self, env: &Env) -> Outcome<CreateResult> {
        let request = match self.request(env) {
            Ok(request) => request,
            Err(e) => return Outcome::failed(e),
        };
        let report = env.app.create(&request, &env.control);
        let bytes = report.bytes();
        let packed_size = report.output_size().unwrap_or(0);
        let weak = request.password.as_ref().and_then(|_| {
            let options = &request.options;
            let output = report.items.iter().find_map(|i| i.result.as_ref().ok())?;
            let path = output.outputs.first()?.display().to_string();
            weak_encryption(env, &options.format, options.cipher.as_deref(), path)
        });
        let outcome = about_new_archive(finish(
            &report,
            if self.each { &request.inputs } else { &[] },
            |archive, result, _| match result {
                Ok(done) => self.describe(done),
                Err(e) => NewArchive {
                    archive,
                    error: Some(e),
                    ..NewArchive::default()
                },
            },
            |archives| CreateResult {
                files: archives.iter().map(|a| a.files).sum(),
                bytes,
                packed_size,
                archives,
            },
        ));
        outcome.with_warnings(weak)
    }

    fn print(&self, data: &CreateResult, ui: &Ui) -> io::Result<()> {
        for archive in &data.archives {
            if let Some(e) = &archive.error {
                if data.archives.len() > 1 {
                    ui.failure(e);
                }
                continue;
            }
            for planned in archive.plan.iter().flatten() {
                let slash = if planned.folder { "/" } else { "" };
                ui.line(&format!("{}{slash}", visible(&planned.entry)))?;
            }
            ui.failures(&archive.failed.failures);
            let name = visible(&short_path(&archive.archive)).into_owned();
            let files = ui.files(archive.files);
            let line = if self.dry_run {
                let size = ui.texts.size(archive.bytes);
                text!(
                    ui.texts,
                    "cli.wouldCreate",
                    archive = name,
                    files = files,
                    size = size
                )
            } else {
                let size = ui.sizes(archive.bytes, Some(archive.packed_size));
                text!(
                    ui.texts,
                    "cli.created",
                    archive = name,
                    files = files,
                    size = size
                )
            };
            let mut line = line;
            if archive.outputs.len() > 1 {
                let parts = archive.outputs.len() as u64;
                line = format!("{line} {}", text!(ui.texts, "cli.inParts", count = parts));
            }
            ui.done(&line)?;
        }
        Ok(())
    }

    fn converse(&self, env: &Env, ui: &Ui) -> Option<io::Result<Outcome<()>>> {
        let (Some(output), files) = self.names().ok()? else {
            return None;
        };
        if self.each || !is_dash(&output) {
            return None;
        }
        // Formats that hold a single file take its name from the archive.
        let name = match files.as_slice() {
            _ if self.sfx.sfx => "archive.exe".to_owned(),
            [only] => only.file_name().unwrap_or_default().display().to_string(),
            _ => "archive".to_owned(),
        };
        Some(to_stdout(ui, &name, |path| {
            if self.format.is_none() && !self.sfx.sfx {
                let e =
                    "standard output has no name that says the format; add for example -f tar.gz";
                return Outcome::failed(Notice::usage(e));
            }
            if self.delete_source {
                return deleting_too_early();
            }
            if self.archive.volume.is_some() {
                let e = "a split archive cannot be written to standard output";
                return Outcome::failed(Notice::usage(e));
            }
            let create = Create {
                files,
                output: Some(path),
                ..self.clone()
            };
            let outcome = create.run(env);
            for archive in outcome.data.iter().flat_map(|d| &d.archives) {
                ui.failures(&archive.failed.failures);
            }
            outcome.map(drop)
        }))
    }
}
