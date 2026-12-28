//! Creating archives.

use std::{
    fs,
    path::{Path, PathBuf},
};

use babydeer_core::{
    Ctx, Error, Password, ResultExt,
    collect::{CollectOptions, collect},
    format::FormatInfo,
    ops,
};
use jiff::Timestamp;
use serde::Serialize;

use super::{Control, Report, Run, Stop, Work, output::missing_files};
use crate::{
    App, names,
    options::{ConflictPolicy, CreateOptions, SelfExtractor},
    problem::Problem,
};

/// What to put into which archive.
#[derive(Debug, Clone, Default)]
pub struct CreateRequest {
    pub inputs: Vec<PathBuf>,
    /// The archive to write, or with `each` the folder for all archives. `None`
    /// means next to the inputs, under a fitting name.
    pub output: Option<PathBuf>,
    /// Make one archive for each input.
    pub each: bool,
    pub options: CreateOptions,
    pub password: Option<Password>,
    pub comment: Option<String>,
    pub collect: CollectOptions,
    pub conflicts: ConflictPolicy,
    /// Make a program instead of a plain archive.
    pub self_extracting: Option<SelfExtractor>,
    /// Only find out what would happen.
    pub dry_run: bool,
}

/// An archive that was written.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Created {
    /// Id of the format.
    pub format: String,
    /// The archive; several files if it is split.
    pub outputs: Vec<PathBuf>,
    pub files: u64,
    pub folders: u64,
    /// Size of the files in it.
    pub bytes: u64,
    /// Size of the archive.
    pub packed: u64,
    /// Files that could not be read and are therefore missing.
    pub failures: Vec<Problem>,
    pub tested: bool,
    /// The originals are in the trash now.
    pub trashed: bool,
    /// What the archive would contain, if that is all the request wanted to
    /// know.
    pub plan: Vec<PlannedEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannedEntry {
    pub entry: String,
    pub source: PathBuf,
    pub folder: bool,
    pub size: u64,
}

impl Work for Created {
    fn files(&self) -> u64 {
        self.files.max(self.folders.min(1))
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

    fn output_size(&self) -> Option<u64> {
        Some(self.packed)
    }
}

impl App {
    /// Create one archive, or one for each input. In the second case the items of
    /// the report are the inputs, otherwise the only one is the archive.
    pub fn create(&self, request: &CreateRequest, control: &Control) -> Report<Created> {
        self.create_dated(request, control, crate::settings::DateSuffix::None)
    }

    pub(crate) fn create_dated(
        &self,
        request: &CreateRequest,
        control: &Control,
        date: crate::settings::DateSuffix,
    ) -> Report<Created> {
        let run = Run::new(self, control);
        let format = self.format(&request.options.format).ok();
        let output = request.output.clone();
        let Some(format) = format.filter(|_| request.each) else {
            let suggested =
                |f: &FormatInfo| names::suggested_output(&self.engine, &request.inputs, f);
            let suggested = |f| fitting_name(request, suggested(f));
            let output = output.or_else(|| format.map(suggested)).unwrap_or_default();
            return run.each(&[output], |output| {
                run.create(request, &request.inputs, output)
            });
        };
        let outputs =
            names::outputs_for_each(&self.engine, &request.inputs, format, output.as_deref());
        let suffix = date.suffix();
        let mut outputs = outputs.iter();
        run.each(&request.inputs, |input| {
            let output = outputs.next().ok_or_else(|| Error::internal("no name"))?;
            let output = fitting_name(request, names::dated(output, format, &suffix));
            run.create(request, &[input.to_path_buf()], &output)
        })
    }
}

/// Windows only starts what is called a program.
fn fitting_name(request: &CreateRequest, output: PathBuf) -> PathBuf {
    match request.self_extracting {
        Some(_) => output.with_extension("exe"),
        None => output,
    }
}

impl Run<'_> {
    fn create(
        &self,
        request: &CreateRequest,
        inputs: &[PathBuf],
        output: &Path,
    ) -> Result<Created, Stop> {
        let format = self.app.format(&request.options.format)?;
        // Before asking questions and creating folders.
        for input in inputs {
            fs::symlink_metadata(input).at_path(input)?;
        }
        let mut options = request.options.to_engine();
        options.password.clone_from(&request.password);
        options.comment.clone_from(&request.comment);
        if let Some(program) = &request.self_extracting {
            options.stub = Some(program.stub(format)?);
        }
        self.check_options(format, &options)?;
        let split = options.volume_size.is_some();
        let run = request.self_extracting.as_ref();
        if let Some(name) = run.and_then(SelfExtractor::entry_to_run) {
            self.check_entry_to_run(request, inputs, output, &name)?;
        }
        if request.dry_run {
            return self.plan_creation(request, inputs, output, format);
        }

        let (output, overwrite) = self.settle_output(output, format, split, request.conflicts)?;
        let folder = names::parent(&output);
        fs::create_dir_all(&folder).at_path(&folder)?;
        let engine_request = ops::CreateRequest {
            output,
            format: Some(format.id.to_owned()),
            inputs: inputs.to_vec(),
            collect: request.collect.clone(),
            options,
            overwrite,
        };
        let trash = request.options.trash_source;
        let test = request.options.test || trash;
        let ctx = self.step(if test { 0.6 } else { 1.0 });
        let before = trash.then(|| snapshot(inputs, &request.collect, &ctx));
        let report = self.app.engine.create_from_files(&engine_request, &ctx)?;
        if test {
            self.verify(&report.summary.files, request.password.clone())?;
        }
        Ok(Created {
            format: format.id.to_owned(),
            files: report.packed_files,
            folders: report.folders,
            bytes: report.summary.input_bytes,
            packed: report.summary.output_bytes,
            failures: missing_files(&report),
            tested: test,
            trashed: before
                .is_some_and(|before| self.trash_originals(&engine_request, &report, before, &ctx)),
            outputs: report.summary.files,
            plan: Vec::new(),
        })
    }

    /// A typing error would only be noticed by those who get the archive.
    fn check_entry_to_run(
        &self,
        request: &CreateRequest,
        inputs: &[PathBuf],
        output: &Path,
        name: &str,
    ) -> Result<(), Stop> {
        let ctx = self.step(0.0).quiet_child();
        let collected = collect(inputs, &request.collect, &[output.to_owned()], &ctx)?;
        let mut files = collected.items.iter().filter(|i| i.meta.kind.is_file());
        if files.any(|item| item.path == name) {
            return Ok(());
        }
        let e = "the file to start afterwards is not among the files for the archive";
        Err(Error::invalid_argument(e).with_entry(name).into())
    }

    fn plan_creation(
        &self,
        request: &CreateRequest,
        inputs: &[PathBuf],
        output: &Path,
        format: &FormatInfo,
    ) -> Result<Created, Stop> {
        let policy = match request.conflicts {
            // Nobody wants to be asked about something that does not happen.
            ConflictPolicy::Ask if self.control.listener.can_ask() => ConflictPolicy::Overwrite,
            other => other,
        };
        let split = request.options.volume_size.is_some();
        let (output, _) = self.settle_output(output, format, split, policy)?;
        let skip = [output.clone()];
        let collected = collect(inputs, &request.collect, &skip, &self.step(1.0))?;
        let folders = collected.folders();
        Ok(Created {
            format: format.id.to_owned(),
            outputs: vec![output],
            files: collected.items.len() as u64 - folders,
            folders,
            bytes: collected.total_bytes,
            failures: collected.unreadable.iter().map(Problem::from).collect(),
            plan: collected
                .items
                .into_iter()
                .map(|item| PlannedEntry {
                    entry: item.path,
                    source: item.source,
                    folder: item.meta.kind.is_dir(),
                    size: item.size,
                })
                .collect(),
            ..Created::default()
        })
    }

    /// Move the files that were compressed to the trash, but only if the archive
    /// really contains all of them.
    fn trash_originals(
        &self,
        request: &ops::CreateRequest,
        report: &ops::CreateReport,
        before: Option<Vec<Found>>,
        ctx: &Ctx,
    ) -> bool {
        let keep = |why: &str| {
            self.warn("source_kept", why, None);
            false
        };
        if !missing_files(report).is_empty() {
            return keep("not all files could be read, so the originals stay");
        }
        let real = |p: &PathBuf| fs::canonicalize(p).unwrap_or_else(|_| p.clone());
        let inputs: Vec<PathBuf> = request.inputs.iter().map(real).collect();
        let mut volumes = report.summary.files.iter().map(real);
        if volumes.any(|v| inputs.iter().any(|input| v.starts_with(input))) {
            return keep("the archive is in a folder it contains, so the originals stay");
        }
        if !self.tracker.took_everything() {
            return keep("some files are not in the archive, so the originals stay");
        }
        let everything = CollectOptions {
            exclude: Vec::new(),
            include: Vec::new(),
            empty_folders: true,
            ..request.collect.clone()
        };
        // Compared with what was there before the work began, this finds files that were
        // left out and also those that somebody has saved since then.
        if before.is_none() || before != snapshot(&request.inputs, &everything, ctx) {
            return keep("some files are not in the archive, or not as they are now");
        }
        self.trash(&request.inputs, "source_kept")
    }
}

/// A file as it was at some moment: name, size and time.
type Found = (PathBuf, u64, Option<Timestamp>);

/// What is there to be archived. `None` if not all of it can be seen.
fn snapshot(inputs: &[PathBuf], options: &CollectOptions, ctx: &Ctx) -> Option<Vec<Found>> {
    let collected = collect(inputs, options, &[], &ctx.quiet_child()).ok()?;
    let items = collected.items.into_iter();
    // The time of a folder also changes when the archive is written into it.
    let found = items.map(|item| {
        let modified = item.meta.modified.filter(|_| !item.meta.kind.is_dir());
        (item.source, item.size, modified)
    });
    collected.unreadable.is_empty().then(|| found.collect())
}
