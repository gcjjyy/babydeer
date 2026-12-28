//! The error type shared by the whole engine.
//!
//! Every failure carries a stable, machine-readable [`ErrorCode`]. User
//! interfaces translate the code; the `message` is a technical English
//! description that is useful in logs and for tools driving the CLI.

use std::{
    borrow::Cow,
    error::Error as StdError,
    fmt, io,
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::{Serialize, ser::SerializeStruct};

pub type Result<T, E = Error> = std::result::Result<T, E>;

macro_rules! error_codes {
    ($($(#[$doc:meta])* $variant:ident => $name:literal,)+) => {
        /// Stable identifiers for everything that can go wrong.
        ///
        /// The string form ([`ErrorCode::as_str`]) is part of the public CLI
        /// contract and must never change for an existing variant.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        pub enum ErrorCode {
            $($(#[$doc])* $variant,)+
        }

        impl ErrorCode {
            pub const ALL: &'static [ErrorCode] = &[$(ErrorCode::$variant,)+];

            pub const fn as_str(self) -> &'static str {
                match self {
                    $(ErrorCode::$variant => $name,)+
                }
            }
        }
    };
}

error_codes! {
    /// A file, directory or archive entry does not exist.
    NotFound => "not_found",
    /// The destination already exists and may not be replaced.
    AlreadyExists => "already_exists",
    PermissionDenied => "permission_denied",
    DiskFull => "disk_full",
    /// The file system cannot hold a file of this size (4 GiB on FAT32).
    FileTooLarge => "file_too_large",
    /// Any other operating system error.
    Io => "io_error",
    /// The file is not an archive we recognise.
    UnknownFormat => "unknown_format",
    /// The file is a web page, such as the message of a site instead of a download.
    WebPage => "web_page",
    /// There is nothing in the file.
    EmptyFile => "empty_file",
    /// The format is recognised, but this feature of it is not supported.
    UnsupportedFormat => "unsupported_format",
    /// The compression or encryption method of an entry is not supported.
    UnsupportedMethod => "unsupported_method",
    /// The operation makes no sense for this format (e.g. editing a RAR).
    UnsupportedOperation => "unsupported_operation",
    /// The archive structure is damaged.
    Corrupt => "corrupt_archive",
    /// Data was decoded but its checksum does not match.
    ChecksumMismatch => "checksum_mismatch",
    /// The archive ends too early.
    Truncated => "truncated_archive",
    PasswordRequired => "password_required",
    WrongPassword => "wrong_password",
    /// A part of a multi-volume archive is missing.
    MissingVolume => "missing_volume",
    /// An entry tried to escape the destination directory.
    UnsafePath => "unsafe_path",
    /// The system cannot store a name of this length, or so many folders within
    /// each other.
    NameTooLong => "name_too_long",
    /// A safety limit (size, ratio, entry count...) was exceeded.
    LimitExceeded => "limit_exceeded",
    InvalidArgument => "invalid_argument",
    Cancelled => "cancelled",
    /// Some entries failed while others succeeded.
    PartialFailure => "partial_failure",
    /// A bug in the program.
    Internal => "internal_error",
}

impl Serialize for ErrorCode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An error with context. One pointer wide, so `Result<T>` stays small. Can be
/// cloned, because one broken solid block makes many entries fail.
#[derive(Clone)]
pub struct Error(Box<Repr>);

#[derive(Clone)]
struct Repr {
    code: ErrorCode,
    message: Cow<'static, str>,
    path: Option<PathBuf>,
    entry: Option<String>,
    source: Option<Arc<dyn StdError + Send + Sync>>,
}

impl Error {
    pub fn new(code: ErrorCode, message: impl Into<Cow<'static, str>>) -> Self {
        Error(Box::new(Repr {
            code,
            message: message.into(),
            path: None,
            entry: None,
            source: None,
        }))
    }

    pub fn corrupt(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorCode::Corrupt, message)
    }

    pub fn truncated(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorCode::Truncated, message)
    }

    pub fn checksum(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorCode::ChecksumMismatch, message)
    }

    pub fn unsupported_method(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorCode::UnsupportedMethod, message)
    }

    pub fn unsupported_format(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorCode::UnsupportedFormat, message)
    }

    pub fn unsupported_operation(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorCode::UnsupportedOperation, message)
    }

    pub fn invalid_argument(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorCode::InvalidArgument, message)
    }

    pub fn limit(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorCode::LimitExceeded, message)
    }

    pub fn internal(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorCode::Internal, message)
    }

    pub fn cancelled() -> Self {
        Self::new(ErrorCode::Cancelled, "the operation was cancelled")
    }

    /// Attach the file the error is about, unless one is already known.
    #[must_use]
    pub fn with_path(mut self, path: impl AsRef<Path>) -> Self {
        if self.0.path.is_none() {
            self.0.path = Some(path.as_ref().to_path_buf());
        }
        self
    }

    /// Attach the archive entry the error is about, unless one is already known.
    #[must_use]
    pub fn with_entry(mut self, entry: impl Into<String>) -> Self {
        if self.0.entry.is_none() {
            self.0.entry = Some(entry.into());
        }
        self
    }

    #[must_use]
    pub fn with_source(mut self, source: impl Into<Box<dyn StdError + Send + Sync>>) -> Self {
        self.0.source = Some(Arc::from(source.into()));
        self
    }

    /// The same error, for whoever knows better what it means.
    #[must_use]
    pub(crate) fn with_code(mut self, code: ErrorCode) -> Self {
        self.0.code = code;
        self
    }

    pub fn code(&self) -> ErrorCode {
        self.0.code
    }

    /// The technical description without path or entry context.
    pub fn message(&self) -> &str {
        &self.0.message
    }

    pub fn path(&self) -> Option<&Path> {
        self.0.path.as_deref()
    }

    pub fn entry(&self) -> Option<&str> {
        self.0.entry.as_deref()
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.code == ErrorCode::Cancelled
    }

    /// Errors after which continuing with further entries is pointless.
    pub fn is_fatal(&self) -> bool {
        matches!(
            self.0.code,
            ErrorCode::Cancelled | ErrorCode::DiskFull | ErrorCode::LimitExceeded
        )
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.message)?;
        if let Some(entry) = &self.0.entry {
            write!(f, " (entry: {entry:?})")?;
        }
        if let Some(path) = &self.0.path {
            write!(f, " (file: {:?})", path.display().to_string())?;
        }
        Ok(())
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Error[{}]: {self}", self.0.code)?;
        let mut source = self.source();
        while let Some(cause) = source {
            write!(f, "; caused by: {cause}")?;
            source = cause.source();
        }
        Ok(())
    }
}

/// For reports: the code for programs, everything else for people.
impl Serialize for Error {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut out = serializer.serialize_struct("Error", 4)?;
        out.serialize_field("code", &self.0.code)?;
        out.serialize_field("message", &self.0.message)?;
        match self.path() {
            Some(path) => out.serialize_field("path", &path.to_string_lossy())?,
            None => out.skip_field("path")?,
        }
        match self.entry() {
            Some(entry) => out.serialize_field("entry", entry)?,
            None => out.skip_field("entry")?,
        }
        out.end()
    }
}

impl StdError for Error {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        self.0
            .source
            .as_deref()
            .map(|e| e as &(dyn StdError + 'static))
    }
}

/// An error and everything that led to it.
pub(crate) fn causes<'a>(
    error: &'a (dyn StdError + 'static),
) -> impl Iterator<Item = &'a (dyn StdError + 'static)> {
    std::iter::successors(Some(error), |&current| {
        match current.downcast_ref::<io::Error>() {
            // Its `source` passes over the error it was made from.
            Some(outer) => outer.get_ref().map(|e| e as _),
            None => current.source(),
        }
    })
}

/// Unwraps our own errors that travelled through [`io::Read`], and classifies
/// genuine operating system errors.
impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        if let Some(ours) = causes(&err).find_map(|e| e.downcast_ref::<Error>()) {
            return ours.clone();
        }
        let code = match err.kind() {
            io::ErrorKind::NotFound => ErrorCode::NotFound,
            io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
                ErrorCode::PermissionDenied
            }
            io::ErrorKind::AlreadyExists => ErrorCode::AlreadyExists,
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => ErrorCode::DiskFull,
            io::ErrorKind::FileTooLarge => ErrorCode::FileTooLarge,
            io::ErrorKind::InvalidFilename => ErrorCode::NameTooLong,
            io::ErrorKind::UnexpectedEof => ErrorCode::Truncated,
            io::ErrorKind::InvalidData => ErrorCode::Corrupt,
            _ => ErrorCode::Io,
        };
        Error::new(code, err.to_string()).with_source(err)
    }
}

/// Lets decoders report rich errors from inside [`io::Read`] implementations.
impl From<Error> for io::Error {
    fn from(err: Error) -> Self {
        // Never map to `Interrupted`: `io::copy` would silently retry.
        let kind = match err.code() {
            ErrorCode::NotFound => io::ErrorKind::NotFound,
            ErrorCode::PermissionDenied => io::ErrorKind::PermissionDenied,
            ErrorCode::AlreadyExists => io::ErrorKind::AlreadyExists,
            ErrorCode::Truncated => io::ErrorKind::UnexpectedEof,
            ErrorCode::Corrupt | ErrorCode::ChecksumMismatch => io::ErrorKind::InvalidData,
            _ => io::ErrorKind::Other,
        };
        io::Error::new(kind, err)
    }
}

/// Adds file context to the error half of a result.
pub trait ResultExt<T> {
    fn at_path(self, path: impl AsRef<Path>) -> Result<T>;
    fn at_entry(self, entry: impl Into<String>) -> Result<T>;
}

impl<T, E: Into<Error>> ResultExt<T> for Result<T, E> {
    fn at_path(self, path: impl AsRef<Path>) -> Result<T> {
        self.map_err(|e| e.into().with_path(path))
    }

    fn at_entry(self, entry: impl Into<String>) -> Result<T> {
        self.map_err(|e| e.into().with_entry(entry))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_a_round_trip_through_io_error() {
        let original = Error::new(ErrorCode::WrongPassword, "nope").with_entry("a.txt");
        let back = Error::from(io::Error::from(original));
        assert_eq!(back.code(), ErrorCode::WrongPassword);
        assert_eq!(back.entry(), Some("a.txt"));
    }

    #[test]
    fn cancellation_is_never_mistaken_for_a_retryable_error() {
        let io = io::Error::from(Error::cancelled());
        assert_ne!(io.kind(), io::ErrorKind::Interrupted);
        assert!(Error::from(io).is_cancelled());
    }

    #[test]
    fn our_errors_are_found_however_often_libraries_wrap_them() {
        /// What decoders of other authors do with an error of their source.
        #[derive(Debug)]
        struct Wrapped(io::Error);
        impl fmt::Display for Wrapped {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("cannot read")
            }
        }
        impl StdError for Wrapped {
            fn source(&self) -> Option<&(dyn StdError + 'static)> {
                Some(&self.0)
            }
        }
        let mut io = io::Error::from(Error::cancelled());
        for _ in 0..3 {
            io = io::Error::other(Wrapped(io));
            io = io::Error::other(io);
        }
        assert!(Error::from(io).is_cancelled());
    }

    #[test]
    fn classifies_os_errors() {
        let e = Error::from(io::Error::from(io::ErrorKind::NotFound));
        assert_eq!(e.code(), ErrorCode::NotFound);
        let e = Error::from(io::Error::from(io::ErrorKind::UnexpectedEof));
        assert_eq!(e.code(), ErrorCode::Truncated);
        let e = std::fs::metadata("x".repeat(5000)).unwrap_err();
        if e.kind() != io::ErrorKind::NotFound {
            assert_eq!(Error::from(e).code(), ErrorCode::NameTooLong);
        }
    }

    #[test]
    fn errors_in_reports_have_a_code_and_a_message() {
        let e = Error::corrupt("broken").with_source(io::Error::other("cause"));
        let json = serde_json::to_value(&e).unwrap();
        let expected = serde_json::json!({"code": "corrupt_archive", "message": "broken"});
        assert_eq!(json, expected);
        let e = e.with_path("a.zip").with_entry("b/c.txt");
        let json = serde_json::to_value(&e).unwrap();
        assert_eq!(
            (&json["path"], &json["entry"]),
            (&"a.zip".into(), &"b/c.txt".into())
        );
    }

    #[test]
    fn first_context_wins() {
        let e = Error::corrupt("x").with_entry("inner").with_entry("outer");
        assert_eq!(e.entry(), Some("inner"));
    }

    #[test]
    fn codes_are_unique() {
        let mut names: Vec<_> = ErrorCode::ALL.iter().map(|c| c.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), ErrorCode::ALL.len());
    }
}
