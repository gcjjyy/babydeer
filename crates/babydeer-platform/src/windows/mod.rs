//! Integration with Windows 10 and 11. Everything is in the part of the registry
//! that belongs to the user, `HKEY_CURRENT_USER`:
//!
//! | Purpose | Keys |
//! |---|---|
//! | programs for types | see `associations.rs` |
//! | the right-click menu | see `menu.rs` |
//! | command | `Environment`, see `search_path.rs` |
//! | what has to be remembered | `Software\BabyDeer\Integration` |

mod associations;
mod menu;
mod registry;
mod search_path;
#[cfg(test)]
mod tests;

#[cfg(windows)]
#[allow(unsafe_code, reason = "functions of Windows")]
mod shell;
#[cfg(windows)]
#[allow(unsafe_code, reason = "COM")]
mod verb;

use std::path::{Path, PathBuf};

use babydeer_core::{Error, Result};

use self::registry::Registry;
use crate::{Menu, MenuCommand, Options, Part, Programs, SystemChange, SystemState};

/// The installer has values of its own one level above.
const OWN_KEY: &str = r"Software\BabyDeer\Integration";
/// In [`OWN_KEY`]: the desktop app that is registered.
const PROGRAM: &str = "Program";

#[cfg(windows)]
mod public {
    use super::{shell::ThisComputer, *};

    pub fn state(programs: &Programs) -> Result<SystemState> {
        Ok(state_in(&ThisComputer::new(), programs))
    }

    pub fn apply(
        programs: &Programs,
        change: &SystemChange,
        options: &Options,
    ) -> Result<Vec<(Part, Result<()>)>> {
        Ok(apply_in(&ThisComputer::new(), programs, change, options))
    }

    pub fn refresh(programs: &Programs, options: &Options) -> Result<bool> {
        refresh_in(&ThisComputer::new(), programs, options)
    }

    pub fn undo(_programs: &Programs) -> Result<()> {
        undo_in(&ThisComputer::new())
    }

    /// The page "Default apps", for Baby Deer alone where Windows is new enough.
    pub fn open_system_settings() -> Result<()> {
        let app = associations::APPLICATION;
        shell::open(&format!("ms-settings:defaultapps?registeredAppUser={app}"))
    }

    pub fn selected_files(command: &MenuCommand) -> Result<Vec<PathBuf>> {
        verb::receive_selection(menu::class_id(command))
    }
}
#[cfg(windows)]
pub use self::{public::*, shell::console_is_utf8};

fn state_in(registry: &dyn Registry, programs: &Programs) -> SystemState {
    let gui = programs.gui.as_deref();
    SystemState {
        associations: gui
            .map(|gui| associations::state(registry, gui))
            .unwrap_or_default(),
        menu: gui
            .map(|gui| menu::state(registry, gui))
            .unwrap_or_default(),
        command_line: search_path::state(registry, programs.cli.as_deref()),
        needs_confirmation: gui.is_some_and(|gui| associations::needs_confirmation(registry, gui)),
        no_menu: false,
    }
}

fn apply_in(
    registry: &dyn Registry,
    programs: &Programs,
    change: &SystemChange,
    options: &Options,
) -> Vec<(Part, Result<()>)> {
    let mut results = Vec::new();
    if let Some(gui) = &programs.gui {
        let result = associations::apply(registry, gui, &change.associations, &options.texts);
        results.push((Part::Associations, result));
        results.push((Part::Menu, set_menu(registry, gui, &change.menu, options)));
    }
    let result = match &programs.cli {
        Some(cli) if change.command_line => search_path::install(registry, cli),
        None if change.command_line => Err(Error::unsupported_operation(
            "the command babydeer is not installed",
        )),
        _ => search_path::remove(registry),
    };
    results.push((Part::CommandLine, result));
    let _ = remove_own_key_if_empty(registry);
    results
}

fn set_menu(registry: &dyn Registry, gui: &Path, menu: &Menu, options: &Options) -> Result<()> {
    let commands = MenuCommand::enabled(menu, &options.presets);
    if commands.is_empty() {
        menu::remove(registry)
    } else {
        menu::install(registry, gui, &options.texts, &commands)
    }
}

fn refresh_in(registry: &dyn Registry, programs: &Programs, options: &Options) -> Result<bool> {
    // Another installation that is still there keeps what it has.
    let is_free =
        |registered: &Path, ours: &Path| same_path(registered, ours) || !registered.exists();
    let mut results = Vec::new();
    if let Some(gui) = &programs.gui {
        let registered = registry.text(OWN_KEY, PROGRAM).map(PathBuf::from);
        if registered.is_some_and(|program| is_free(&program, gui)) {
            results.push(associations::renew(registry, gui, &options.texts));
        }
        if let Some(menu) = menu::registered(registry).filter(|m| is_free(&m.program, gui)) {
            results.push(set_menu(registry, gui, &Menu::of(Some(menu)), options));
        }
    }
    if let Some(cli) = &programs.cli
        && let Some(name) = cli.file_name()
        && let mut folders = search_path::registered(registry).into_iter()
        && folders.any(|folder| is_free(&Path::new(&folder).join(name), cli))
    {
        results.push(search_path::install(registry, cli));
    }
    let any = !results.is_empty();
    crate::attempt_all(results)?;
    Ok(any)
}

fn undo_in(registry: &dyn Registry) -> Result<()> {
    crate::attempt_all([
        associations::remove(registry),
        menu::remove(registry),
        search_path::remove(registry),
    ])?;
    // Whatever another version has left there. After a failure, the next attempt needs
    // what is remembered.
    registry.remove_key(OWN_KEY)?;
    remove_own_key_if_empty(registry)
}

fn remove_own_key_if_empty(registry: &dyn Registry) -> Result<()> {
    registry.remove_if_empty(OWN_KEY)?;
    registry.remove_if_empty(r"Software\BabyDeer")
}

/// Windows does not distinguish upper and lower case.
fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

/// The picture of the program itself, as a value in the registry.
fn program_icon(gui: &Path) -> String {
    format!("{},0", gui.display())
}

/// The program in a command line.
fn program_of(line: &str) -> Option<PathBuf> {
    let line = line.trim_start();
    let program = match line.strip_prefix('"') {
        Some(rest) => rest.split('"').next(),
        None => line.split(' ').next(),
    };
    program
        .filter(|program| !program.is_empty())
        .map(PathBuf::from)
}

/// Writes a command line so that the program finds the same arguments in it.
/// <https://learn.microsoft.com/cpp/c-language/parsing-c-command-line-arguments>
fn command_line(program: &Path, arguments: &[&str]) -> String {
    let mut line = format!("\"{}\"", program.display());
    for argument in arguments {
        line.push(' ');
        if !argument.is_empty() && !argument.contains([' ', '\t', '"']) {
            line.push_str(argument);
            continue;
        }
        line.push('"');
        let mut backslashes = 0;
        for c in argument.chars() {
            if c == '"' {
                // Backslashes only have a meaning in front of a quote.
                line.extend(std::iter::repeat_n('\\', backslashes + 1));
            }
            backslashes = if c == '\\' { backslashes + 1 } else { 0 };
            line.push(c);
        }
        line.extend(std::iter::repeat_n('\\', backslashes));
        line.push('"');
    }
    line
}
