//! The format-independent heart of Baby Deer.
//!
//! * Format crates implement [`format::FormatHandler`], [`reader::ArchiveReader`]
//!   and [`writer::ArchiveWriter`]. They only transform bytes and never touch
//!   the file system on their own.
//! * Everything that is easy to get wrong - path safety, conflict handling,
//!   atomic replacement, code pages, limits - lives here, once.

/// Whether code pages and time zones are there, see `Cargo.toml`. A constant and no
/// `#[cfg]`, so that everything is compiled at any rate; the compiler drops what a
/// condition rules out.
const FULL: bool = cfg!(feature = "full");

pub mod charset;
pub mod collect;
pub mod ctx;
pub mod display;
mod divide;
pub mod engine;
pub mod entry;
pub mod error;
pub mod extract;
mod folders;
pub mod format;
pub mod fsutil;
mod limits;
pub mod mapped;
pub mod ops;
pub mod origin;
pub mod output;
pub mod parallel;
pub mod password;
pub mod reader;
pub mod sanitize;
pub mod source;
mod stamp;
#[cfg(feature = "testing")]
pub mod testing;
pub mod time;
pub mod writer;

pub use ctx::{CancelToken, Ctx, Limits, Observer, Progress, Warning};
pub use engine::{Archive, Engine, Patterns};
pub use entry::{ArchiveInfo, Entry, EntryKind, Metadata};
pub use error::{Error, ErrorCode, Result, ResultExt};
pub use password::Password;
