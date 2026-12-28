//! The operations behind both front ends.
//!
//! A job is a method of [`App`], such as [`App::extract`]. It takes a request
//! and a [`Control`], blocks until everything is done and returns a [`Report`]
//! with one [`Item`] for every archive or file it was given. On the way it tells
//! a [`Listener`] how far it is and asks it questions.
//!
//! The windows of the desktop app use them through
//! [`Desktop::start`](crate::desktop::Desktop::start), on threads of their own.

mod access;
mod convert;
mod create;
mod edit;
mod extract;
mod hash;
mod output;
mod progress;
mod repair;
mod search;
mod test;

use std::{
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Instant,
};

use babydeer_core::{Archive, CancelToken, Ctx, Error, ErrorCode, Limits, Password, Result};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::{App, problem::Problem};

pub use access::{Access, Ask};
pub use convert::{ConvertRequest, Converted, NewPassword, Recompress, Target};
pub use create::{CreateRequest, Created, PlannedEntry};
pub use edit::{Change, EditRequest, Edited};
pub use extract::{ExtractRequest, Extracted, PlannedFile};
pub use hash::{
    Algorithm, Checked, HashRequest, Hashed, Sum, SumLine, parse_sums, read_sums, sum_line,
};
pub use progress::JobProgress;
pub use repair::{RepairRequest, Repaired};
pub use search::{Hit, SearchFilesRequest, SearchResult, Skipped};
pub use test::{TestRequest, Tested};

use progress::{Kind, Tracker};

/// Talks to whoever has started a job. Called from several threads.
pub trait Listener: Send + Sync {
    /// Comes often, but not more than about 20 times per second.
    fn progress(&self, _progress: &JobProgress) {}

    /// Something noteworthy that does not stop the job. It is also part of the
    /// report.
    fn warning(&self, _warning: &Problem) {}

    /// Whether there is somebody who answers questions. Without, jobs fail where
    /// they would have asked.
    fn can_ask(&self) -> bool {
        false
    }

    /// Wait for the answer to a question. There is only one question at a time.
    fn ask(&self, _question: &Question) -> Answer {
        Answer::Cancel
    }
}

/// Nobody is listening.
impl Listener for () {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Question {
    Password {
        /// Name of the archive.
        archive: String,
        entry: Option<String>,
        /// The previous password was wrong.
        retry: bool,
    },
    /// Review suspicious names once per archive, before creating any output.
    Review {
        archive: String,
        entries: Vec<String>,
        count: usize,
        other: bool,
        restrict: bool,
    },
    /// Something is in the way.
    Conflict {
        existing: FileFacts,
        incoming: FileFacts,
    },
}

/// What helps to decide which of two files to keep.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct FileFacts {
    pub path: String,
    pub size: Option<u64>,
    pub modified: Option<Timestamp>,
}

impl FileFacts {
    fn of(path: &Path) -> Self {
        let meta = std::fs::symlink_metadata(path).ok();
        FileFacts {
            path: path.display().to_string(),
            size: meta.as_ref().filter(|m| m.is_file()).map(|m| m.len()),
            modified: meta
                .and_then(|m| m.modified().ok())
                .and_then(babydeer_core::time::from_system_time),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Answer {
    Password {
        #[serde(deserialize_with = "password")]
        password: Password,
        /// Keep it in the password store if it is the right one.
        save: bool,
    },
    Conflict {
        action: ConflictAction,
        /// Do the same about all other files.
        all: bool,
    },
    Review {
        action: ReviewAction,
    },
    /// Leave this archive or file out and go on with the next one.
    Skip,
    /// Stop the whole job.
    Cancel,
}

fn password<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Password, D::Error> {
    String::deserialize(deserializer).map(Password::new)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConflictAction {
    /// Keep both; the new file gets a number.
    Rename,
    Overwrite,
    Skip,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReviewAction {
    Extract,
    Omit,
    Restrict,
}

/// How to run a job, and how to influence it while it runs.
#[derive(Clone)]
pub struct Control {
    pub listener: Arc<dyn Listener>,
    /// Stops the job or makes it pause.
    pub cancel: CancelToken,
    /// `None` means one per processor.
    pub threads: Option<NonZeroUsize>,
    pub limits: Limits,
}

impl Control {
    pub fn new(listener: Arc<dyn Listener>) -> Self {
        Control {
            listener,
            cancel: CancelToken::new(),
            threads: None,
            limits: Limits::default(),
        }
    }

    /// Without questions and progress.
    pub fn silent() -> Self {
        Self::new(Arc::new(()))
    }
}

impl std::fmt::Debug for Control {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Control")
            .field("threads", &self.threads)
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

/// What a job has done.
#[derive(Debug)]
pub struct Report<T> {
    /// In the order of the request. Ends early if the job did.
    pub items: Vec<Item<T>>,
    /// Working time without pauses.
    pub seconds: f64,
}

/// What happened to one of the archives or files of a job.
#[derive(Debug)]
pub struct Item<T> {
    /// As given in the request.
    pub path: PathBuf,
    pub result: Result<T>,
    pub warnings: Vec<Problem>,
    /// The user decided to go on without it, so the error in `result` is none.
    pub left_out: bool,
}

/// What reports have in common, whatever the job.
pub trait Work {
    /// Files that were processed successfully.
    fn files(&self) -> u64;
    fn bytes(&self) -> u64;
    /// Files that could not be processed.
    fn failures(&self) -> &[Problem] {
        &[]
    }
    /// Files and folders that were created.
    fn outputs(&self) -> &[PathBuf] {
        &[]
    }
    /// Size of the archives that were created.
    fn output_size(&self) -> Option<u64> {
        None
    }
    /// Why the work ended before everything had its turn. What was done until
    /// then counts.
    fn stopped_by(&self) -> Option<&Error> {
        None
    }
}

impl<T: Work> Report<T> {
    /// The report itself if everything went well, otherwise why it did not.
    ///
    /// If some work was done the code is `partial_failure`, and if nothing was,
    /// it is the reason: a wrong password makes every single file fail, but the
    /// password is what is wrong. Whatever ended the job early is also more
    /// important than single files.
    pub fn error(&self) -> Option<Error> {
        if let Some(e) = self.ended_by() {
            return Some(e);
        }
        let mut first: Option<Error> = None;
        let (mut failed, mut succeeded, mut unmatched) = (0, 0, 0);
        for item in &self.items {
            match &item.result {
                Err(e) if e.is_cancelled() => return Some(e.clone()),
                Err(e) if item.left_out => {
                    unmatched += u64::from(e.code() == ErrorCode::NotFound);
                }
                Err(e) => {
                    failed += 1;
                    first.get_or_insert_with(|| e.clone().with_path(&item.path));
                }
                Ok(done) => {
                    failed += done.failures().len() as u64;
                    if let Some(problem) = done.failures().first() {
                        first.get_or_insert_with(|| as_error(problem).with_path(&item.path));
                    }
                    if let Some(e) = done.stopped_by() {
                        failed += 1;
                        first.get_or_insert_with(|| e.clone().with_path(&item.path));
                    }
                    if done.files() > 0 || done.failures().is_empty() {
                        succeeded += done.files().max(1);
                    }
                }
            }
        }
        if unmatched > 0 && failed + succeeded == 0 {
            let reasons = self.items.iter().filter_map(|i| i.result.as_ref().err());
            return reasons.last().cloned();
        }
        let first = first?;
        if succeeded == 0 {
            return Some(first);
        }
        let path = first.path().map(Path::to_path_buf).unwrap_or_default();
        let what = if failed == 1 {
            "file or archive"
        } else {
            "files or archives"
        };
        let message = format!("{failed} {what} could not be processed");
        Some(Error::new(ErrorCode::PartialFailure, message).with_path(path))
    }

    /// What kept the job from reaching its end: the user, a full disk, or that
    /// its only archive breaks off somewhere.
    pub(crate) fn ended_by(&self) -> Option<Error> {
        let stopped = self.items.iter().filter_map(|item| {
            let e = item.result.as_ref().ok()?.stopped_by()?;
            let ends = e.is_fatal() || self.items.len() == 1;
            ends.then(|| match e.is_cancelled() {
                true => e.clone(),
                false => e.clone().with_path(&item.path),
            })
        });
        stopped.last()
    }

    pub fn warnings(&self) -> impl Iterator<Item = &Problem> {
        self.items.iter().flat_map(|i| &i.warnings)
    }

    /// All single files that failed, archives that failed completely if they are
    /// not the only one, and archives of which the rest cannot be read.
    pub fn problems(&self) -> Vec<Problem> {
        let mut problems = Vec::new();
        for item in &self.items {
            match &item.result {
                Ok(done) => {
                    problems.extend_from_slice(done.failures());
                    let broken = done.stopped_by().filter(|e| !e.is_fatal());
                    problems.extend(broken.map(|e| Problem::from(e.clone().with_path(&item.path))));
                }
                Err(e) if self.items.len() > 1 && !item.left_out && !e.is_cancelled() => {
                    problems.push(Problem::from(e.clone().with_path(&item.path)));
                }
                Err(_) => {}
            }
        }
        problems
    }

    fn done(&self) -> impl Iterator<Item = &T> {
        self.items.iter().filter_map(|i| i.result.as_ref().ok())
    }

    pub fn files(&self) -> u64 {
        self.done().map(T::files).sum()
    }

    pub fn bytes(&self) -> u64 {
        self.done().map(T::bytes).sum()
    }

    pub fn outputs(&self) -> Vec<PathBuf> {
        self.done().flat_map(T::outputs).cloned().collect()
    }

    pub fn output_size(&self) -> Option<u64> {
        self.done()
            .filter_map(T::output_size)
            .reduce(|a, b| a.saturating_add(b))
    }
}

/// An archive somebody wants to look at.
pub(crate) struct Open {
    pub archive: Archive,
    /// Names of the archives it is in.
    pub inside: Vec<String>,
    pub password: Option<Password>,
    pub warnings: Vec<Problem>,
}

/// Open an archive just for looking at it.
pub(crate) fn open(app: &App, path: &Path, access: &Access, control: &Control) -> Result<Open> {
    let run = Run::new(app, control);
    run.tracker.begin_item(None, 1.0);
    let open = || {
        let mut opened = run.open(access, path, access::How::default(), &run.step(1.0))?;
        if access.check_passwords && !access.passwords.is_empty() {
            run.check_password(&mut opened)?;
        }
        run.remember_password(&opened);
        app.memory.set_encoding(path, access.encoding.clone());
        Ok(opened)
    };
    match open() {
        Ok(opened) => Ok(Open {
            password: opened.passwords.verified(),
            archive: opened.archive,
            inside: opened.inside,
            warnings: run.tracker.take_warnings(),
        }),
        Err(_) if control.cancel.is_cancelled() => Err(Error::cancelled()),
        Err(Stop::Failed(e) | Stop::LeftOut(e)) => Err(e),
    }
}

/// Rebuild the error a problem was made from.
pub(crate) fn as_error(problem: &Problem) -> Error {
    let code = ErrorCode::ALL.iter().find(|c| c.as_str() == problem.code);
    let error = Error::new(
        code.copied().unwrap_or(ErrorCode::Internal),
        problem.message.clone(),
    );
    match &problem.path {
        Some(path) => error.with_entry(path),
        None => error,
    }
}

/// A job while it is running.
struct Run<'a> {
    app: &'a App,
    control: Control,
    tracker: Arc<Tracker>,
    /// Passwords that worked for an earlier archive of this job.
    learnt: Mutex<Vec<Password>>,
    /// The answer to a conflict that applies to all others.
    for_all: Arc<Mutex<Option<ConflictAction>>>,
    /// Held while a question is open.
    asking: Arc<Mutex<()>>,
    started: Instant,
    paused_before: std::time::Duration,
}

impl<'a> Run<'a> {
    fn new(app: &'a App, control: &Control) -> Self {
        Run {
            app,
            control: control.clone(),
            tracker: Arc::new(Tracker::new(Arc::clone(&control.listener))),
            learnt: Mutex::default(),
            for_all: Arc::default(),
            asking: Arc::default(),
            started: Instant::now(),
            paused_before: control.cancel.paused_time(),
        }
    }

    /// Do something with each file and collect the results. Goes on after
    /// failures, but not after cancelling and not if the disk is full.
    fn each<T: Work>(
        &self,
        paths: &[PathBuf],
        mut work: impl FnMut(&Path) -> Result<T, Stop>,
    ) -> Report<T> {
        // A single one is the whole job, whatever its size.
        let weights: Vec<u64> = match paths {
            [_] => vec![1],
            _ => paths.iter().map(|p| self.weight(p)).collect(),
        };
        let total: u64 = weights.iter().sum();
        let mut items = Vec::new();
        for (path, weight) in paths.iter().zip(weights) {
            let name = (paths.len() > 1).then(|| crate::names::file_name(path));
            self.tracker.begin_item(name, weight as f64 / total as f64);
            let result = if self.control.cancel.may_proceed() {
                work(path)
            } else {
                Err(Error::cancelled().into())
            };
            let (result, left_out) = match result {
                Ok(done) => (Ok(done), false),
                // Any error may be the consequence of cancelling.
                Err(_) if self.control.cancel.is_cancelled() => (Err(Error::cancelled()), false),
                Err(Stop::LeftOut(e)) => (Err(e), true),
                Err(Stop::Failed(e)) => (Err(e), false),
            };
            let ends = |e: &Error| e.is_cancelled() || e.code() == ErrorCode::DiskFull;
            let end = match &result {
                Ok(done) => done.stopped_by().is_some_and(ends),
                Err(e) => ends(e),
            };
            items.push(Item {
                path: path.clone(),
                result,
                warnings: self.tracker.take_warnings(),
                left_out,
            });
            if end {
                break;
            }
        }
        Report {
            items,
            seconds: self.seconds(),
        }
    }

    /// Roughly how much work a file or folder means.
    fn weight(&self, path: &Path) -> u64 {
        // Small files take time as well.
        const EXTRA: u64 = 64 * 1024;
        let walk = walkdir::WalkDir::new(path).follow_root_links(true);
        let files = walk
            .into_iter()
            .take_while(|_| !self.control.cancel.is_cancelled());
        let sizes = files.filter_map(|f| f.ok()?.metadata().ok());
        sizes
            .map(|m| if m.is_file() { m.len() } else { 0 } + EXTRA)
            .sum::<u64>()
            + EXTRA
    }

    fn seconds(&self) -> f64 {
        let paused = self.control.cancel.paused_time();
        let paused = paused.saturating_sub(self.paused_before);
        self.started.elapsed().saturating_sub(paused).as_secs_f64()
    }

    /// The context for opening the current item.
    fn opening(&self) -> Ctx {
        self.context(self.tracker.begin_opening())
    }

    /// The context for a step that makes up this part of the remaining work on
    /// the current item.
    fn step(&self, part: f64) -> Ctx {
        self.context(self.tracker.begin_step(Kind::Work, part))
    }

    /// The last step, going again through files that were already counted.
    fn second_pass(&self) -> Ctx {
        self.context(self.tracker.begin_step(Kind::Again, 1.0))
    }

    fn context(&self, observer: Arc<dyn babydeer_core::Observer>) -> Ctx {
        let builder = Ctx::builder()
            .cancel(self.control.cancel.clone())
            .limits(self.control.limits)
            .observer(observer);
        match self.control.threads {
            Some(threads) => builder.threads(threads.get()).build(),
            None => builder.build(),
        }
    }

    fn warn(&self, code: &'static str, message: impl Into<String>, path: Option<&Path>) {
        self.tracker.warn(Problem {
            code,
            message: message.into(),
            path: path.map(|p| p.display().to_string()),
        });
    }

    /// Move files to the trash. Failing to do so is only worth a warning, since
    /// the actual work is done.
    fn trash(&self, paths: &[PathBuf], warning: &'static str) -> bool {
        let mut all = true;
        for path in paths {
            // It may have been in a folder that has just been moved.
            if std::fs::symlink_metadata(path).is_err() {
                continue;
            }
            if let Err(e) = self.app.trash.trash(path) {
                all = false;
                self.warn(warning, e.message().to_owned(), Some(path));
            }
        }
        all
    }
}

/// Why there is no result for an item.
enum Stop {
    Failed(Error),
    /// Nobody expects one.
    LeftOut(Error),
}

impl From<Error> for Stop {
    fn from(error: Error) -> Self {
        Stop::Failed(error)
    }
}
