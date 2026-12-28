//! Errors and warnings in the form people get to see them.

use babydeer_core::{
    Error, Warning, collect::Unreadable, extract::EntryFailure, writer::InputFailure,
};
use serde::Serialize;

use crate::paths;

/// Something that went wrong with one file, or with a whole job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Problem {
    /// An [`ErrorCode`](babydeer_core::ErrorCode) or the code of a
    /// [`Warning`]. Texts are under `errors.<code>`.
    pub code: &'static str,
    /// Technical, English. A detail, never to be shown alone.
    pub message: String,
    /// File or entry concerned.
    pub path: Option<String>,
}

impl From<&Error> for Problem {
    fn from(error: &Error) -> Self {
        let entry = error.entry().map(str::to_owned);
        Problem {
            code: error.code().as_str(),
            message: error.message().to_owned(),
            path: entry.or_else(|| error.path().map(paths::to_text)),
        }
    }
}

impl From<Error> for Problem {
    fn from(error: Error) -> Self {
        Problem::from(&error)
    }
}

impl From<&Warning> for Problem {
    fn from(warning: &Warning) -> Self {
        Problem {
            code: warning.code,
            message: warning.message.clone(),
            path: warning.entry.clone(),
        }
    }
}

impl From<&Unreadable> for Problem {
    fn from(file: &Unreadable) -> Self {
        Problem {
            code: file.code.as_str(),
            message: file.message.clone(),
            path: Some(paths::to_text(&file.path)),
        }
    }
}

impl From<&InputFailure> for Problem {
    fn from(failure: &InputFailure) -> Self {
        Problem {
            code: failure.code.as_str(),
            message: failure.message.clone(),
            path: Some(failure.path.clone()),
        }
    }
}

impl From<&EntryFailure> for Problem {
    fn from(failure: &EntryFailure) -> Self {
        Problem {
            code: failure.code.as_str(),
            message: failure.message.clone(),
            path: Some(failure.path.clone()),
        }
    }
}
