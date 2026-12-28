//! Integration with the operating system, for the current user only: which program
//! opens an archive, the entries in the right-click menu, and the `babydeer`
//! command in terminals.
//!
//! Nothing here needs administrator rights, and [`undo`] removes every trace. All
//! functions tell the truth about the system: [`state`] reads back what is
//! registered instead of remembering what was requested.
//!
//! ```no_run
//! use babydeer_platform::{Programs, SystemChange, apply, state};
//!
//! let programs = Programs::find();
//! let before = state(&programs)?;
//! let after = apply(&programs, &SystemChange::recommended(&before))?;
//! println!("{} types", after.associations.iter().filter(|a| a.ours).count());
//! # Ok::<(), babydeer_core::Error>(())
//! ```
//!
//! What installers have to know about file types is in `resources/`, generated from
//! the same table.

mod command;
mod programs;
#[cfg(all(test, target_os = "linux"))]
mod resources;
#[allow(dead_code, reason = "each system needs other columns of the table")]
mod table;
mod texts;
pub mod types;
#[cfg(unix)]
mod unix;

// The logic for Windows and macOS is also compiled for the tests on other systems.
#[cfg(all(unix, not(target_os = "macos")))]
mod linux;
#[cfg(any(target_os = "macos", all(test, unix)))]
mod macos;
#[cfg(any(windows, test))]
mod windows;
#[cfg(unix)]
mod xml;
#[cfg(not(any(windows, target_os = "macos")))]
use crate::linux as system;
#[cfg(target_os = "macos")]
use crate::macos as system;
#[cfg(windows)]
use crate::windows as system;

use babydeer_core::{Error, Result};

pub use command::{MenuCall, MenuCommand, menu_call};
pub use texts::Texts;
pub use types::*;

/// What becomes part of the system besides the choices of [`SystemChange`].
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Descriptions of files and entries of the menu, in the user's language.
    pub texts: Texts,
    /// Names of presets which have an entry of their own in the menu.
    pub presets: Vec<String>,
    /// Names only. A shell command never needs the destination path.
    pub extract_presets: Vec<String>,
}

/// The result of [`apply_with`].
#[derive(Debug)]
pub struct Outcome {
    pub state: SystemState,
    /// Why some parts are not as they were requested.
    pub problems: Vec<Problem>,
}

#[derive(Debug)]
pub struct Problem {
    pub part: Part,
    pub error: Error,
}

/// The parts of a [`SystemChange`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Associations,
    Menu,
    CommandLine,
}

/// How the system is set up at the moment. Fails where nothing can be changed.
pub fn state(programs: &Programs) -> Result<SystemState> {
    system::state(programs)
}

/// Make the system look as requested. Returns the state read back afterwards.
/// Types the system refused, or that need the user's confirmation, are still
/// reported as not ours.
pub fn apply(programs: &Programs, change: &SystemChange) -> Result<SystemState> {
    apply_with(programs, change, &Options::default()).map(|outcome| outcome.state)
}

/// Like [`apply`], with the texts to use and the reasons why something failed.
/// A part that fails does not stop the others.
///
/// macOS asks the user about each type that belongs to another program, and this
/// function waits for the answers. So a program with windows must not call it on
/// its main thread.
pub fn apply_with(
    programs: &Programs,
    change: &SystemChange,
    options: &Options,
) -> Result<Outcome> {
    let mut problems = Vec::new();
    let mut results = system::apply(programs, change, options)?;
    if programs.gui.is_none() {
        // The command alone cannot open files with a double click.
        let missing = || Error::unsupported_operation("the desktop app is not installed");
        if !change.associations.is_empty() {
            results.push((Part::Associations, Err(missing())));
        }
        if change.menu.installed {
            results.push((Part::Menu, Err(missing())));
        }
    }
    for (part, result) in results {
        if let Err(error) = result {
            problems.push(Problem { part, error });
        }
    }
    Ok(Outcome {
        state: state(programs)?,
        problems,
    })
}

/// Write again what is registered, for example after an update, when the program
/// was moved, or when the language or the presets have changed. Nothing is
/// registered that was not before.
///
/// If another installation of Baby Deer is registered and still there, it stays.
/// Returns whether anything is registered for this one.
pub fn refresh(programs: &Programs, options: &Options) -> Result<bool> {
    system::refresh(programs, options)
}

/// Remove everything [`apply`] ever registered, also by older versions, and give
/// files back to the programs that opened them before.
pub fn undo(programs: &Programs) -> Result<()> {
    system::undo(programs)
}

/// The name under which Linux desktops look for the icon and the name of a window.
/// The desktop app has to set it before it opens the first one, with
/// `glib::set_prgname`.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn window_class(programs: &Programs) -> String {
    linux::window_class(programs)
}

/// Open the page of the system settings where the user picks default programs.
pub fn open_system_settings() -> Result<()> {
    system::open_system_settings()
}

/// Does all of it, also after something has failed, and returns the first error.
fn attempt_all(steps: impl IntoIterator<Item = Result<()>>) -> Result<()> {
    steps.into_iter().fold(Ok(()), Result::and)
}

/// Whether the programs around this one, such as PowerShell, take its output for UTF-8.
/// Always true outside of Windows.
pub fn console_is_utf8() -> bool {
    #[cfg(windows)]
    return windows::console_is_utf8();
    #[cfg(not(windows))]
    true
}
