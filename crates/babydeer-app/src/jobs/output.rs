//! Where results go: decisions about files in the way, and the steps after a new
//! archive has been written.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use babydeer_core::{
    CancelToken, Ctx, Error, ErrorCode, Password, Result,
    format::{FormatInfo, OpenOptions},
    ops::CreateReport,
    password::Passwords,
    reader::Selection,
    writer,
};

use super::{Answer, ConflictAction, FileFacts, Listener, Question, Run, Stop};
use crate::{
    names::{extension, file_name, free_path, is_taken},
    options::ConflictPolicy,
    problem::Problem,
};

/// Asks what to do about files in the way, until the user has decided about all
/// of them.
pub(super) struct Decider {
    listener: Arc<dyn Listener>,
    cancel: CancelToken,
    asking: Arc<Mutex<()>>,
    for_all: Arc<Mutex<Option<ConflictAction>>>,
}

impl Decider {
    /// `None` means that the job is cancelled.
    pub fn decide(&self, question: &Question) -> Option<ConflictAction> {
        let _one_at_a_time = self.asking.lock().unwrap_or_else(PoisonError::into_inner);
        let mut for_all = self.for_all.lock().unwrap_or_else(PoisonError::into_inner);
        if self.cancel.is_cancelled() {
            return None;
        }
        if let Some(action) = *for_all {
            return Some(action);
        }
        match self.listener.ask(question) {
            Answer::Conflict { action, all } => {
                if all {
                    *for_all = Some(action);
                }
                Some(action)
            }
            Answer::Skip => Some(ConflictAction::Skip),
            Answer::Password { .. } | Answer::Review { .. } | Answer::Cancel => {
                self.cancel.cancel();
                None
            }
        }
    }
}

/// `others` is the number of further files in the way.
pub(super) fn already_exists(path: &Path, others: usize) -> Error {
    let message = match others {
        0 => "already exists".to_owned(),
        1 => "already exists, and so does another file".to_owned(),
        n => format!("already exists, and so do {n} other files"),
    };
    Error::new(ErrorCode::AlreadyExists, message).with_path(path)
}

/// Files that could not be read and are therefore missing in a new archive.
pub(super) fn missing_files(report: &CreateReport) -> Vec<Problem> {
    let unreadable = report.unreadable.iter().map(Problem::from);
    let failures = report.summary.failures.iter().map(Problem::from);
    unreadable.chain(failures).collect()
}

impl Run<'_> {
    pub(super) fn decider(&self) -> Decider {
        Decider {
            listener: Arc::clone(&self.control.listener),
            cancel: self.control.cancel.clone(),
            asking: Arc::clone(&self.asking),
            for_all: Arc::clone(&self.for_all),
        }
    }

    /// Let the format say whether it can do all of this at once: a solid EGG archive with
    /// a password, for example, does not exist. The engine asks as well, but only after
    /// it has gone through all files.
    pub(super) fn check_options(
        &self,
        format: &FormatInfo,
        options: &writer::CreateOptions,
    ) -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = folder
            .path()
            .join("archive")
            .with_extension(extension(format));
        let ctx = Ctx::default();
        let engine = &self.app.engine;
        match engine.create(&path, Some(format.id), options, false, &ctx) {
            Ok(_) => Ok(()),
            // The path would be of no use to anybody.
            Err(e) => Err(Error::new(e.code(), e.message().to_owned())),
        }
    }

    /// Settle under which name an archive is written, and whether that replaces
    /// something.
    pub(super) fn settle_output(
        &self,
        path: &Path,
        format: &FormatInfo,
        split: bool,
        policy: ConflictPolicy,
    ) -> Result<(PathBuf, bool), Stop> {
        let taken = |p: &Path| is_taken(&self.app.engine, p, format, split);
        if !taken(path) {
            return Ok((path.to_path_buf(), false));
        }
        let action = match policy {
            ConflictPolicy::Rename => ConflictAction::Rename,
            // A new archive is always newer than what is there.
            ConflictPolicy::Overwrite | ConflictPolicy::Newer => ConflictAction::Overwrite,
            ConflictPolicy::Skip | ConflictPolicy::Older => ConflictAction::Skip,
            ConflictPolicy::Ask if self.control.listener.can_ask() => {
                let question = Question::Conflict {
                    existing: FileFacts::of(path),
                    incoming: FileFacts {
                        path: file_name(path),
                        ..FileFacts::default()
                    },
                };
                self.decider()
                    .decide(&question)
                    .ok_or_else(Error::cancelled)?
            }
            ConflictPolicy::Ask | ConflictPolicy::Fail => {
                return Err(already_exists(path, 0).into());
            }
        };
        match action {
            ConflictAction::Rename => Ok((free_path(&self.app.engine, path, taken), false)),
            ConflictAction::Overwrite if path.is_dir() => {
                let e = Error::new(ErrorCode::AlreadyExists, "there is a folder of this name");
                Err(e.with_path(path).into())
            }
            ConflictAction::Overwrite => Ok((path.to_path_buf(), true)),
            ConflictAction::Skip => Err(Stop::LeftOut(already_exists(path, 0))),
        }
    }

    /// Read a new archive back. It stays where it is if that fails, since it may
    /// be all there is.
    pub(super) fn verify(&self, volumes: &[PathBuf], password: Option<Password>) -> Result<()> {
        let ctx = self.second_pass();
        let Some(first) = volumes.first() else {
            return Err(Error::internal("the archive was not written"));
        };
        let options = OpenOptions {
            passwords: Arc::new(Passwords::new(password)),
            ..OpenOptions::default()
        };
        let mut archive = self.app.engine.open(first, &options, &ctx)?;
        let report = archive.test(&Selection::All, &ctx)?;
        match report.failures.first() {
            None => Ok(()),
            Some(failure) => {
                let message = format!("the new archive is damaged: {}", failure.message);
                let e = Error::new(failure.code, message).with_path(first);
                Err(e.with_entry(&failure.path))
            }
        }
    }
}
