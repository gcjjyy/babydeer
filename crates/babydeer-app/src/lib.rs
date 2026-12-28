//! Everything the command line and the desktop app have in common.
//!
//! Start with [`App`]: it has the settings, the saved passwords and the recent
//! archives, opens archives for looking at them and runs the [`jobs`].

mod app;
pub mod contents;
pub mod desktop;
mod dirs;
pub mod i18n;
pub mod jobs;
mod kinds;
mod names;
mod nested;
pub mod options;
pub mod passwords;
pub mod paths;
mod problem;
mod recent;
mod select;
pub mod settings;
pub mod setup;
mod size;
mod store;
pub mod text;
mod trash;

pub use app::{App, OpenArchive};
pub use dirs::{CONFIG_DIR_VARIABLE, Dirs};
pub use kinds::Kind;
pub use problem::Problem;
pub use recent::{MAX_RECENT, Recent};
pub use select::Filter;
pub use size::parse_size;
pub use trash::{FolderTrash, SystemTrash, Trash};
