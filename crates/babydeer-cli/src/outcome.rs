//! What a command returns, and the document `--json` makes of it.

use std::path::Path;

use babydeer_app::{Problem, i18n::Texts};
use babydeer_core::{Error, ErrorCode};
use schemars::JsonSchema;
use serde::{Serialize, Serializer};

/// Version of the JSON document. Changes only if existing fields change their
/// meaning or disappear.
pub const SCHEMA: u32 = 1;

/// Something that went wrong, or that is worth knowing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Notice {
    /// Stable, e.g. `wrong_password`.
    pub code: &'static str,
    /// Explanation in English. The text may change.
    pub message: String,
    /// File on disk.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Path inside the archive.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    /// What to do about it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// Key of a hint that fits better than the usual one for this code.
    #[serde(skip)]
    pub advice: Option<&'static str>,
    /// `message` was made from what the system said, which says less than the usual text
    /// for this code.
    #[serde(skip)]
    pub by_system: bool,
    /// `message` and `hint` are in the language of the user already.
    #[serde(skip)]
    pub translated: bool,
}

impl Notice {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::with_code(code.as_str(), message.into())
    }

    pub fn with_code(code: &'static str, message: String) -> Self {
        // "No such file or directory (os error 2)" is not how people speak, and Windows
        // says it in the language of the user, even to programs.
        let by_system = message.contains("(os error ") && code != ErrorCode::Io.as_str();
        Notice {
            code,
            message: if by_system {
                Texts::english().error(code)
            } else {
                message
            },
            by_system,
            path: None,
            entry: None,
            hint: None,
            advice: None,
            translated: false,
        }
    }

    pub fn usage(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidArgument, message)
    }

    pub fn at(mut self, path: &Path) -> Self {
        self.path.get_or_insert_with(|| path.display().to_string());
        self
    }

    /// Give this advice instead of the usual one.
    pub fn advise(mut self, key: &'static str) -> Self {
        self.advice = Some(key);
        self
    }

    /// The usual advice for this code would be misleading.
    pub fn without_advice(self) -> Self {
        self.advise("")
    }

    /// The problem of a file inside an archive.
    pub fn of_entry(problem: &Problem) -> Self {
        Notice {
            entry: problem.path.clone(),
            ..Notice::with_code(problem.code, problem.message.clone())
        }
    }

    /// The problem of a file on disk.
    pub fn of_file(problem: &Problem) -> Self {
        Notice {
            path: problem.path.clone(),
            entry: None,
            ..Self::of_entry(problem)
        }
    }

    pub fn error_code(&self) -> ErrorCode {
        let known = ErrorCode::ALL.iter().copied();
        let mut found = known.filter(|c| c.as_str() == self.code);
        found.next().unwrap_or(ErrorCode::Internal)
    }

    /// Advice that makes sense on a command line.
    pub fn hint_in(&self, texts: &Texts) -> Option<String> {
        if self.hint.is_some() {
            return self.hint.clone();
        }
        if self.advice == Some("") {
            return None;
        }
        let usual = [
            format!("cli.hint_{}", self.code),
            format!("errors.{}_hint", self.code),
        ];
        let mut keys = self.advice.map(str::to_owned).into_iter().chain(usual);
        let key = keys.find(|key| texts.has(key))?;
        Some(texts.text(&key, &[])).filter(|hint| !hint.is_empty())
    }
}

impl From<&Error> for Notice {
    fn from(error: &Error) -> Self {
        // Without the dot that stands for the current folder, unless there is nothing else.
        let short = |p: &'_ Path| match p.strip_prefix(".") {
            Ok(rest) if !rest.as_os_str().is_empty() => rest.to_owned(),
            _ if p.as_os_str().is_empty() => ".".into(),
            _ => p.to_owned(),
        };
        let path = error.path().map(short);
        Notice {
            path: path.map(|p| p.display().to_string()),
            entry: error.entry().map(str::to_owned),
            ..Notice::new(error.code(), error.message())
        }
    }
}

impl From<Error> for Notice {
    fn from(error: Error) -> Self {
        Notice::from(&error)
    }
}

/// The result of a command. Data and an error at the same time mean that part of
/// the work was done.
#[derive(Debug)]
pub struct Outcome<T> {
    pub data: Option<T>,
    pub error: Option<Notice>,
    pub warnings: Vec<Notice>,
}

impl<T> Outcome<T> {
    pub fn done(data: T) -> Self {
        Outcome {
            data: Some(data),
            error: None,
            warnings: Vec::new(),
        }
    }

    pub fn failed(error: impl Into<Notice>) -> Self {
        Outcome {
            data: None,
            error: Some(error.into()),
            warnings: Vec::new(),
        }
    }

    pub fn with_warnings(mut self, warnings: impl IntoIterator<Item = Notice>) -> Self {
        self.warnings.extend(warnings);
        self
    }

    pub fn map<U>(self, change: impl FnOnce(T) -> U) -> Outcome<U> {
        Outcome {
            data: self.data.map(change),
            error: self.error,
            warnings: self.warnings,
        }
    }

    pub fn exit_code(&self) -> u8 {
        self.error.as_ref().map_or(0, |e| exit_code(e.error_code()))
    }
}

/// For functions that use `?`.
impl<T, E: Into<Notice>> From<Result<T, E>> for Outcome<T> {
    fn from(result: Result<T, E>) -> Self {
        match result {
            Ok(data) => Outcome::done(data),
            Err(e) => Outcome::failed(e),
        }
    }
}

/// The document printed with `--json`. The data comes last, because many programs cut
/// off the end of a long output.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Document<'a, T> {
    /// Version of this format. New fields do not change it.
    pub schema: u32,
    /// Empty if there is no such command.
    pub command: &'a str,
    /// Whether everything was done. The same as exit code 0.
    pub ok: bool,
    /// Present if `ok` is false.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Notice>,
    pub warning_count: usize,
    /// The first 100 of them. A warning never changes the exit code.
    #[serde(serialize_with = "first")]
    #[schemars(with = "Vec<Notice>")]
    pub warnings: &'a [Notice],
    /// Depends on the command. Also present after an error if part of the work was done.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<&'a T>,
}

/// Longer lists of names and problems are cut in JSON. The number stands before them.
const LONGEST: usize = 100;

/// Writes the beginning of a list, for `serialize_with`.
pub fn first<L, T, S>(list: &L, serializer: S) -> Result<S::Ok, S::Error>
where
    L: AsRef<[T]>,
    T: Serialize,
    S: Serializer,
{
    serializer.collect_seq(list.as_ref().iter().take(LONGEST))
}

/// Problems of single files.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct Failures {
    pub failure_count: usize,
    /// The first 100 of them.
    #[serde(serialize_with = "first")]
    #[schemars(with = "Vec<Notice>")]
    pub failures: Vec<Notice>,
}

impl Failures {
    pub fn push(&mut self, failure: Notice) {
        self.extend([failure]);
    }

    pub fn extend(&mut self, failures: impl IntoIterator<Item = Notice>) {
        self.failures.extend(failures);
        self.failure_count = self.failures.len();
    }
}

impl From<Vec<Notice>> for Failures {
    fn from(failures: Vec<Notice>) -> Self {
        Failures {
            failure_count: failures.len(),
            failures,
        }
    }
}

pub fn exit_code(code: ErrorCode) -> u8 {
    match code {
        ErrorCode::PartialFailure => 1,
        ErrorCode::InvalidArgument => 2,
        ErrorCode::NotFound | ErrorCode::MissingVolume => 3,
        ErrorCode::UnknownFormat
        | ErrorCode::WebPage
        | ErrorCode::EmptyFile
        | ErrorCode::UnsupportedFormat
        | ErrorCode::UnsupportedMethod
        | ErrorCode::UnsupportedOperation => 4,
        ErrorCode::Corrupt | ErrorCode::ChecksumMismatch | ErrorCode::Truncated => 5,
        ErrorCode::PasswordRequired | ErrorCode::WrongPassword => 6,
        ErrorCode::AlreadyExists => 7,
        ErrorCode::PermissionDenied
        | ErrorCode::DiskFull
        | ErrorCode::FileTooLarge
        | ErrorCode::NameTooLong
        | ErrorCode::Io => 8,
        ErrorCode::UnsafePath | ErrorCode::LimitExceeded => 9,
        ErrorCode::Internal => 70,
        ErrorCode::Cancelled => 130,
        // The enumeration may grow. A test makes sure that this is not forgotten.
        _ => 70,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::EXIT_CODES;

    #[test]
    fn every_error_has_an_explained_exit_code() {
        for code in ErrorCode::ALL {
            let explained = EXIT_CODES.iter().any(|(n, _)| *n == exit_code(*code));
            assert!(explained || *code == ErrorCode::Internal, "{code}");
        }
    }
}
