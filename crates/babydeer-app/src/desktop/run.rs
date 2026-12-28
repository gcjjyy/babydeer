//! Requests of the interface as jobs of the program.

use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use babydeer_core::{CancelToken, Error, ErrorCode, Password, Result, collect::CollectOptions};

use super::{
    ArchiveChange, Checksum, Desktop, JobRequest, JobResult, Outcome, PasswordChoice,
    archives::{Lent, Loaded},
    background::{Background, threads},
    folder_of,
};
use crate::{
    App,
    jobs::{
        Access, Algorithm, Change, Checked, Control, ConvertRequest, CreateRequest, EditRequest,
        ExtractRequest, Extracted, HashRequest, Hashed, Listener, NewPassword, Recompress,
        RepairRequest, Report, SumLine, Target, TestRequest, read_sums,
    },
    names,
    options::{ConflictPolicy, CreateOptions, DEFAULT_LEVEL, FolderMode},
    paths,
    problem::Problem,
    select::Filter,
    settings::Settings,
};

impl Desktop {
    /// Do what a request says, on the thread of the job.
    pub(super) fn run(
        &self,
        request: JobRequest,
        listener: Arc<dyn Listener>,
        cancel: &CancelToken,
    ) -> JobResult {
        let settings = self.settings();
        let _background = Background::new(&settings);
        let control = Control {
            cancel: cancel.clone(),
            limits: settings.extract.limits(),
            threads: threads(&settings),
            ..Control::new(listener)
        };
        let runner = Runner {
            desktop: self,
            app: &self.shared.app,
            settings,
            control,
        };
        runner.run(request).unwrap_or_else(JobResult::failed)
    }
}

struct Runner<'a> {
    desktop: &'a Desktop,
    app: &'a App,
    settings: Settings,
    control: Control,
}

impl Runner<'_> {
    fn run(&self, request: JobRequest) -> Result<JobResult> {
        match request {
            JobRequest::Extract {
                archives,
                entries,
                base,
                destination,
                folder,
                conflicts,
                password,
                encoding,
                open_folder,
                trash_archive,
            } => {
                let settings = &self.settings.extract;
                let request = ExtractRequest {
                    access: self.access(password, encoding),
                    filter: Filter {
                        entries: entries.unwrap_or_default(),
                        exclude: settings.exclude.clone(),
                        skip_junk: settings.skip_junk,
                        ..Filter::default()
                    },
                    base: base.filter(|b| !b.is_empty()),
                    destination,
                    folder,
                    conflicts,
                    trash_archive,
                    review: true,
                    archives,
                    ..ExtractRequest::default()
                };
                let result = self.extract(&request);
                if open_folder {
                    self.show(&result);
                }
                Ok(result)
            }
            JobRequest::Create {
                inputs,
                output,
                each,
                options,
                password,
                saved_password,
                comment,
                exclude,
                self_extracting,
                conflicts,
            } => {
                let password = match (password, saved_password) {
                    (typed, None) => typed,
                    (None, Some(id)) => Some(self.saved_password(&id)?),
                    (Some(_), Some(_)) => {
                        return Err(Error::invalid_argument("choose a single password"));
                    }
                };
                let output = match output {
                    None if !each => Some(self.app.suggest_output(
                        &inputs,
                        &options.format,
                        &self.settings,
                    )?),
                    output => output,
                };
                let request = CreateRequest {
                    inputs,
                    output,
                    each,
                    options: fitting(options, password.is_some()),
                    password,
                    comment: comment.filter(|c| !c.is_empty()),
                    collect: self.collecting(exclude),
                    conflicts,
                    self_extracting,
                    dry_run: false,
                };
                let report = self.app.create_named(
                    &request,
                    &self.control,
                    &names::name_pattern(&self.settings.create),
                );
                for created in report.items.iter().filter_map(|i| i.result.as_ref().ok()) {
                    if let Some(archive) = created.outputs.first() {
                        let _ = self.app.add_recent(archive, &created.format);
                    }
                }
                Ok(JobResult::from(&report))
            }
            JobRequest::Edit { archive, change } => {
                let archive = self.desktop.archive(archive)?;
                // Nobody can replace a file on Windows while it is open.
                let _closed = self.desktop.shared.archives.lend(archive.path());
                match change {
                    ArchiveChange::Password {
                        password,
                        cipher,
                        encrypt_names,
                    } => self.change_password(&archive, password, cipher, encrypt_names),
                    ArchiveChange::Update { entries } => self.update(&archive, entries),
                    change => self.edit(&archive, change),
                }
            }
            JobRequest::Test { archives, password } => {
                let request = TestRequest {
                    archives,
                    access: self.access(password, None),
                    filter: Filter::default(),
                };
                Ok(JobResult::from(&self.app.test(&request, &self.control)))
            }
            JobRequest::Convert {
                archives,
                destination,
                options,
                password,
                new_password,
                conflicts,
            } => {
                let is_same = options.level == DEFAULT_LEVEL
                    && options.method.is_none()
                    && options.solid.is_none();
                let _closed = options.trash_source.then(|| self.lend(&archives));
                let request = ConvertRequest {
                    archives,
                    access: self.access(password, None),
                    target: destination.map_or(Target::Beside, Target::Folder),
                    options,
                    password: match new_password {
                        PasswordChoice::Keep => NewPassword::Keep,
                        PasswordChoice::Saved { id } => NewPassword::Set(self.saved_password(&id)?),
                        PasswordChoice::None | PasswordChoice::Set { password: None } => {
                            NewPassword::Remove
                        }
                        PasswordChoice::Set {
                            password: Some(password),
                        } => NewPassword::Set(password),
                    },
                    recompress: if is_same {
                        Recompress::IfPointless
                    } else {
                        Recompress::Always
                    },
                    conflicts,
                    self_extracting: None,
                    allow_unencrypted: true,
                    ..ConvertRequest::default()
                };
                Ok(JobResult::from(&self.app.convert(&request, &self.control)))
            }
            JobRequest::Repair { archive } => {
                let request = RepairRequest {
                    archive,
                    access: self.access(None, None),
                    output: None,
                    conflicts: ConflictPolicy::Rename,
                };
                Ok(JobResult::from(&self.app.repair(&request, &self.control)))
            }
            JobRequest::Hash { files, algorithms } => {
                let request = HashRequest {
                    files,
                    algorithms,
                    ..HashRequest::default()
                };
                Ok(self.hash(&request))
            }
            JobRequest::HashEntries {
                archive,
                entries,
                algorithms,
            } => {
                let archive = self.desktop.archive(archive)?;
                let request = HashRequest {
                    files: vec![archive.path().to_path_buf()],
                    algorithms,
                    entries: Some(Filter::entries(entries.unwrap_or_default())),
                    access: archive.access(&self.settings),
                    list: None,
                };
                Ok(self.hash(&request))
            }
            JobRequest::Verify { lists } => self.verify(&lists),
            JobRequest::Copy { archive, entries } => {
                let archive = self.desktop.archive(archive)?;
                let folder = self.desktop.shared.outside.new_folder()?;
                let result = self
                    .desktop
                    .unpack_into(&folder, &archive, &entries, &self.control);
                if matches!(result.outcome, Outcome::Done | Outcome::Incomplete) {
                    self.desktop.window.host.copy_files(&result.outputs)?;
                    self.desktop.shared.outside.set_copied(folder);
                }
                Ok(result)
            }
        }
    }

    /// The saved entry might have been deleted since the user selected it.
    /// In that case stop before making any output.
    fn saved_password(&self, id: &str) -> Result<Password> {
        let name = crate::passwords::check_name(id)?;
        self.app
            .vault
            .get(name)?
            .filter(|pw| !pw.is_empty())
            .ok_or_else(|| {
                Error::new(
                    ErrorCode::PasswordRequired,
                    "the saved password is no longer available",
                )
            })
    }

    fn access(&self, password: Option<Password>, encoding: Option<String>) -> Access {
        Access {
            passwords: password.into_iter().collect(),
            use_saved: self.settings.use_saved_passwords,
            encoding: encoding.or_else(|| self.settings.extract.encoding.clone()),
            ..Access::default()
        }
    }

    fn collecting(&self, exclude: Vec<String>) -> CollectOptions {
        CollectOptions {
            exclude,
            skip_junk: self.settings.create.skip_junk,
            follow_symlinks: self.settings.create.follow_links,
            ..CollectOptions::default()
        }
    }

    /// Close archives in all windows, because they are about to be moved.
    fn lend(&self, archives: &[PathBuf]) -> Vec<Lent> {
        let shared = &self.desktop.shared;
        archives
            .iter()
            .map(|path| shared.archives.lend(path))
            .collect()
    }

    fn extract(&self, request: &ExtractRequest) -> JobResult {
        let _closed = request.trash_archive.then(|| self.lend(&request.archives));
        let limit = if self.settings.remember { 4096 } else { 0 };
        let (report, written) = self.app.extract_with_paths(request, &self.control, limit);
        for item in &report.items {
            if let Ok(done) = &item.result
                && !done.trashed
            {
                let _ = self.app.add_recent(&item.path, &done.format);
            }
        }
        JobResult {
            destination: destination_of(&report),
            written,
            fully_extracted: report.files() > 0
                && report.warnings().next().is_none()
                && report
                    .items
                    .iter()
                    .all(|item| item.result.as_ref().is_ok_and(|done| done.fully_extracted)),
            ..JobResult::from(&report)
        }
    }

    /// Show what was extracted in the file manager.
    fn show(&self, result: &JobResult) {
        let host = &self.desktop.window.host;
        // The files are there, whether somebody gets to see them now or not.
        let _ = match (&result.destination, result.outputs.as_slice()) {
            (_, []) => Ok(()),
            // Among many other files it would be hard to find.
            (Some(folder), [only]) if only != folder => host.reveal(only),
            (Some(folder), _) => host.open_file(folder),
            (None, [first, ..]) => host.reveal(first),
        };
    }

    fn edit(&self, archive: &Loaded, change: ArchiveChange) -> Result<JobResult> {
        let mut options = CreateOptions::default();
        let mut renamed = None;
        let change = match change {
            ArchiveChange::Add {
                files,
                folder,
                options: chosen,
            } => {
                options = fitting(chosen, false);
                Change::Add {
                    files,
                    folder,
                    collect: self.collecting(self.settings.create.exclude.clone()),
                    update: false,
                }
            }
            ArchiveChange::Delete { entries } => Change::Delete(entries),
            ArchiveChange::Rename { entry, name } => {
                let to = match folder_of(&entry) {
                    "" => name,
                    folder => format!("{folder}/{name}"),
                };
                renamed = Some((entry.clone(), to.clone()));
                Change::Rename { entry, to }
            }
            ArchiveChange::CreateFolder { path } => Change::CreateFolder(path),
            ArchiveChange::Comment { text } => Change::Comment(text),
            ArchiveChange::Password { .. } | ArchiveChange::Update { .. } => {
                return Err(Error::internal("this is not a simple change"));
            }
        };
        let result = self.change(archive, vec![change], options);
        if let Some((entry, to)) = renamed.filter(|_| result.outcome == Outcome::Done) {
            let outside = &self.desktop.shared.outside;
            outside.rename(archive.path(), &entry, &to);
        }
        Ok(result)
    }

    fn change(&self, archive: &Loaded, changes: Vec<Change>, options: CreateOptions) -> JobResult {
        let request = EditRequest {
            archive: archive.path().to_path_buf(),
            access: archive.access(&self.settings),
            changes,
            options,
            ..EditRequest::default()
        };
        JobResult {
            // It was there before.
            outputs: Vec::new(),
            output_size: None,
            ..JobResult::from(&self.app.edit(&request, &self.control))
        }
    }

    /// Take back what other programs have made of entries.
    fn update(&self, archive: &Loaded, entries: Vec<String>) -> Result<JobResult> {
        let outside = &self.desktop.shared.outside;
        let changes = entries.iter().map(|entry| {
            let file = outside.file(archive.path(), entry).ok_or_else(|| {
                let message = "the file is not open in another program any more";
                Error::new(ErrorCode::NotFound, message).with_entry(entry)
            })?;
            Ok(Change::Replace {
                entry: entry.clone(),
                file,
            })
        });
        let changes = changes.collect::<Result<Vec<_>>>()?;
        // A change that comes while the archive is being written is a new one.
        let before = outside.versions(archive.path(), &entries);
        let result = self.change(archive, changes, CreateOptions::default());
        if result.outcome == Outcome::Done {
            outside.set_saved(archive.path(), before);
        }
        Ok(result)
    }

    /// Encrypt an archive anew, or decrypt it.
    fn change_password(
        &self,
        archive: &Loaded,
        password: Option<Password>,
        cipher: Option<String>,
        encrypt_names: bool,
    ) -> Result<JobResult> {
        let path = archive.path().to_path_buf();
        if !archive.view.details.can_edit {
            let message = "this archive cannot be modified";
            return Err(Error::unsupported_operation(message).with_path(path));
        }
        let request = ConvertRequest {
            archives: vec![path.clone()],
            access: archive.access(&self.settings),
            target: Target::File(path),
            options: CreateOptions {
                format: archive.view.details.format.clone(),
                encrypt_names: encrypt_names && password.is_some(),
                cipher: cipher.filter(|_| password.is_some()),
                test: true,
                ..CreateOptions::default()
            },
            password: password.map_or(NewPassword::Remove, NewPassword::Set),
            recompress: Recompress::Never,
            conflicts: ConflictPolicy::Overwrite,
            allow_unencrypted: true,
            ..ConvertRequest::default()
        };
        Ok(JobResult {
            outputs: Vec::new(),
            output_size: None,
            ..JobResult::from(&self.app.convert(&request, &self.control))
        })
    }

    fn hash(&self, request: &HashRequest) -> JobResult {
        let report = self.app.hash(request, &self.control);
        JobResult {
            hashes: checksums(&report, &request.algorithms),
            ..JobResult::from(&report)
        }
    }

    fn verify(&self, lists: &[PathBuf]) -> Result<JobResult> {
        let mut lines: Vec<SumLine> = Vec::new();
        for list in lists {
            let folder = names::parent(list);
            lines.extend(read_sums(list, None)?.into_iter().map(|line| SumLine {
                path: paths::to_text(&folder.join(paths::from_text(&line.path))),
                ..line
            }));
        }
        let report = self.app.check_sums(&lines, Path::new(""), &self.control);
        Ok(JobResult {
            hashes: compared(&report, &lines),
            ..JobResult::from(&report)
        })
    }
}

impl Desktop {
    /// Unpack entries into a folder, each directly into it.
    pub(super) fn unpack_into(
        &self,
        folder: &Path,
        archive: &Loaded,
        entries: &[String],
        control: &Control,
    ) -> JobResult {
        let mut groups: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for entry in entries {
            groups
                .entry(folder_of(entry))
                .or_default()
                .push(entry.clone());
        }
        // Files that were found by a search are in many folders. One pass is enough for
        // them, but folders would lose what is in them.
        let flatten = groups.len() > 1 && entries.iter().all(|e| archive.file(e).is_some());
        if flatten {
            groups = BTreeMap::from([("", entries.to_vec())]);
        }
        let request = |base: &str, entries: Vec<String>| ExtractRequest {
            archives: vec![archive.path().to_path_buf()],
            access: archive.access(&self.settings()),
            filter: Filter::entries(entries),
            base: Some(base.to_owned()).filter(|b| !b.is_empty()),
            destination: Some(folder.to_path_buf()),
            folder: FolderMode::Never,
            conflicts: ConflictPolicy::Rename,
            flatten,
            ..ExtractRequest::default()
        };
        let mut result: Option<JobResult> = None;
        for (base, entries) in groups {
            let report = self.shared.app.extract(&request(base, entries), control);
            let next = JobResult::from(&report);
            let ends = matches!(next.outcome, Outcome::Failed | Outcome::Cancelled);
            result = Some(match result {
                Some(before) => before.and(next),
                None => next,
            });
            if ends {
                break;
            }
        }
        let nothing = || JobResult::failed(Error::invalid_argument("nothing was chosen"));
        JobResult {
            destination: Some(folder.to_path_buf()),
            ..result.unwrap_or_else(nothing)
        }
    }
}

/// Without a password these would be mistakes, but a form has some value for them
/// anyway.
fn fitting(options: CreateOptions, has_password: bool) -> CreateOptions {
    CreateOptions {
        cipher: options.cipher.filter(|_| has_password),
        encrypt_names: options.encrypt_names && has_password,
        ..options
    }
}

/// The folder of a single archive, or the one that holds the folders of several.
fn destination_of(report: &Report<Extracted>) -> Option<PathBuf> {
    let done: Vec<&Extracted> = report
        .items
        .iter()
        .filter_map(|i| i.result.as_ref().ok())
        .collect();
    if report.items.len() == 1 {
        return Some(done.first()?.destination.clone());
    }
    let places: HashSet<&Path> = done.iter().map(|e| e.requested.as_path()).collect();
    match (places.len(), places.into_iter().next()) {
        (1, Some(place)) => Some(place.to_path_buf()),
        _ => None,
    }
}

/// One line for each file and algorithm, whether it could be read or not.
fn checksums(report: &Report<Hashed>, algorithms: &[Algorithm]) -> Vec<Checksum> {
    let failed = |path: String| {
        algorithms.iter().map(move |&algorithm| Checksum {
            path: path.clone(),
            algorithm,
            value: None,
            expected: None,
        })
    };
    let mut lines = Vec::new();
    for item in &report.items {
        match &item.result {
            Ok(done) => {
                lines.extend(done.sums.iter().map(|sum| Checksum {
                    path: sum.path.clone(),
                    algorithm: sum.algorithm,
                    value: Some(sum.value.clone()),
                    expected: None,
                }));
                let paths = done
                    .failures
                    .iter()
                    .filter_map(|problem| problem.path.clone());
                lines.extend(paths.flat_map(failed));
            }
            Err(e) if e.is_cancelled() => {}
            Err(_) => lines.extend(failed(paths::to_text(&item.path))),
        }
    }
    lines
}

/// What a list says about files next to what they have.
fn compared(report: &Report<Checked>, lines: &[SumLine]) -> Vec<Checksum> {
    let compare = |(item, line): (&crate::jobs::Item<Checked>, &SumLine)| {
        let found = item.result.as_ref().ok().map(|done| &done.sum);
        Some(Checksum {
            path: line.path.clone(),
            algorithm: match found {
                Some(sum) => sum.algorithm,
                None => *line.algorithms.first()?,
            },
            value: found.map(|sum| sum.value.clone()),
            expected: Some(line.value.clone()),
        })
    };
    report.items.iter().zip(lines).filter_map(compare).collect()
}

impl JobResult {
    /// The result of two steps of the same job.
    fn and(self, next: JobResult) -> JobResult {
        let join = |mut a: Vec<Problem>, b: Vec<Problem>| {
            a.extend(b);
            a
        };
        let mut outputs = self.outputs;
        outputs.extend(next.outputs);
        JobResult {
            outcome: match (self.outcome, next.outcome) {
                (Outcome::Done, Outcome::Done) => Outcome::Done,
                (_, Outcome::Cancelled) => Outcome::Cancelled,
                _ => Outcome::Incomplete,
            },
            error: self.error.or(next.error),
            problems: join(self.problems, next.problems),
            warnings: join(self.warnings, next.warnings),
            files: self.files + next.files,
            bytes: self.bytes.saturating_add(next.bytes),
            destination: next.destination,
            outputs,
            written: Vec::new(),
            fully_extracted: false,
            output_size: None,
            seconds: self.seconds + next.seconds,
            hashes: Vec::new(),
        }
    }
}
