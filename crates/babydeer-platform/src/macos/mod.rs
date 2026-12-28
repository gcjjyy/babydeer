//! Integration with macOS 12 and later, in the home folder of the user:
//!
//! | Purpose | Place |
//! |---|---|
//! | programs for types | macOS keeps them itself, see `associations.rs` |
//! | the right-click menu | `~/Library/Services`, see `quick_actions.rs` |
//! | command | `~/.local/bin/babydeer`, and `~/.zprofile`, see `profile.rs` |
//! | what has to be remembered | `~/Library/Application Support/io.github.gcjjyy.babydeer` |

mod associations;
mod mac;
mod profile;
mod quick_actions;
#[cfg(test)]
mod tests;
#[cfg(target_os = "macos")]
#[allow(unsafe_code, reason = "functions of macOS")]
mod this_mac;

use std::{
    fs,
    path::{Path, PathBuf},
};

use babydeer_core::{Error, Result};
use rustix::fs::StatVfsMountFlags;

use self::mac::Mac;
use crate::{
    Menu, MenuCommand, Options, Part, Programs, SystemChange, SystemState,
    table::APP_ID,
    unix::{User, files, terminal},
};

#[cfg(target_os = "macos")]
mod public {
    use super::{this_mac::with_this_mac, *};

    pub fn state(programs: &Programs) -> Result<SystemState> {
        let user = User::of_this_process()?;
        with_this_mac(|mac| Ok(state_in(mac, &user, programs)))
    }

    pub fn apply(
        programs: &Programs,
        change: &SystemChange,
        options: &Options,
    ) -> Result<Vec<(Part, Result<()>)>> {
        let user = User::of_this_process()?;
        with_this_mac(|mac| Ok(apply_in(mac, &user, programs, change, options)))
    }

    pub fn refresh(programs: &Programs, options: &Options) -> Result<bool> {
        let user = User::of_this_process()?;
        with_this_mac(|mac| refresh_in(mac, &user, programs, options))
    }

    pub fn undo(programs: &Programs) -> Result<()> {
        let user = User::of_this_process()?;
        with_this_mac(|mac| undo_in(mac, &user, programs))
    }

    /// The program for a type can only be chosen in the information about a file.
    pub fn open_system_settings() -> Result<()> {
        let message = "macos has no settings for the programs that open files";
        Err(Error::unsupported_operation(message))
    }
}
#[cfg(target_os = "macos")]
pub use public::*;

/// macOS reserves it for the data of the app.
fn own_folder(user: &User) -> PathBuf {
    user.home.join("Library/Application Support").join(APP_ID)
}

fn remove_if_empty(folder: Option<&Path>) {
    let _ = folder.map(fs::remove_dir);
}

/// `Baby Deer.app` for the program `Baby Deer.app/Contents/MacOS/babydeer-gui`. macOS only
/// knows the app.
fn app_of(gui: &Path) -> Option<&Path> {
    let app = gui.ancestors().nth(3)?;
    let is_app = app.extension().is_some_and(|extension| extension == "app");
    (is_app && gui.starts_with(app.join("Contents/MacOS"))).then_some(app)
}

/// An app in its disk image is gone tomorrow. Downloaded apps look the same: macOS
/// starts them in a random folder that cannot be written to until they are moved.
fn check_place(app: &Path) -> Result<()> {
    let volume = rustix::fs::statvfs(app);
    if volume.is_ok_and(|volume| volume.f_flag.contains(StatVfsMountFlags::RDONLY)) {
        let message = "the app has to be moved to the applications folder first";
        return Err(Error::unsupported_operation(message).with_path(app));
    }
    Ok(())
}

fn state_in(mac: &dyn Mac, user: &User, programs: &Programs) -> SystemState {
    let app = programs.gui.as_deref().and_then(app_of);
    let menu = |app| {
        let found = quick_actions::registered(user);
        Menu::of(found.filter(|found| files::same(&found.program, app)))
    };
    SystemState {
        associations: app
            .map(|app| associations::state(mac, user, app))
            .unwrap_or_default(),
        menu: app.map(menu).unwrap_or_default(),
        command_line: terminal::state(user, programs.cli.as_deref()),
        needs_confirmation: false,
        no_menu: false,
    }
}

fn apply_in(
    mac: &dyn Mac,
    user: &User,
    programs: &Programs,
    change: &SystemChange,
    options: &Options,
) -> Vec<(Part, Result<()>)> {
    let mut results = Vec::new();
    let command = match &programs.cli {
        Some(cli) if change.command_line => install_command(user, cli),
        None if change.command_line => Err(Error::unsupported_operation(
            "the command babydeer is not installed",
        )),
        cli => remove_command(user, cli.as_deref()),
    };
    results.push((Part::CommandLine, command));

    let Some(gui) = &programs.gui else {
        return results;
    };
    let app = app_of(gui).ok_or_else(|| {
        Error::unsupported_operation("macos only knows programs that belong to an app")
            .with_path(gui)
    });
    let app = app.and_then(|app| check_place(app).map(|()| app));
    // An app that was just copied may still be unknown.
    let _ = app.as_ref().map(|app| mac.read_again(app));
    let commands = MenuCommand::enabled(&change.menu, &options.presets);
    let menu = match &app {
        _ if commands.is_empty() => quick_actions::remove(mac, user),
        Ok(app) => quick_actions::install(mac, user, app, &options.texts, &commands),
        Err(error) => Err(error.clone()),
    };
    results.push((Part::Menu, menu));
    // At last, because the user may have to answer questions.
    let types = app.and_then(|app| associations::apply(mac, user, app, &change.associations));
    results.push((Part::Associations, types));
    results
}

fn install_command(user: &User, cli: &Path) -> Result<()> {
    let is_installed = || terminal::state(user, Some(cli)).installed;
    if is_installed() {
        return Ok(());
    }
    check_place(cli)?;
    terminal::install(user, cli)?;
    if !is_installed() {
        profile::add(user)?;
    }
    Ok(())
}

fn remove_command(user: &User, cli: Option<&Path>) -> Result<()> {
    crate::attempt_all([terminal::remove(user, cli), profile::remove(user)])
}

fn refresh_in(mac: &dyn Mac, user: &User, programs: &Programs, options: &Options) -> Result<bool> {
    // Another installation that is still there keeps what it has.
    let is_free =
        |registered: &Path, ours: &Path| files::same(registered, ours) || !registered.exists();
    let mut results = Vec::new();
    if let Some(app) = programs.gui.as_deref().and_then(app_of) {
        // The types follow the app by themselves.
        if associations::is_registered(user) {
            results.push(Ok(()));
        }
        let menu = quick_actions::registered(user);
        if let Some(menu) = menu.filter(|menu| is_free(&menu.program, app)) {
            let commands = MenuCommand::enabled(&Menu::of(Some(menu)), &options.presets);
            results.push(
                check_place(app).and_then(|()| {
                    quick_actions::install(mac, user, app, &options.texts, &commands)
                }),
            );
        }
    }
    if let Some(cli) = &programs.cli
        && let Some(target) = terminal::registered(user).filter(|target| is_free(target, cli))
    {
        results.push(if files::same(&target, cli) {
            Ok(())
        } else {
            install_command(user, cli)
        });
    }
    let any = !results.is_empty();
    crate::attempt_all(results)?;
    Ok(any)
}

fn undo_in(mac: &dyn Mac, user: &User, programs: &Programs) -> Result<()> {
    crate::attempt_all([
        quick_actions::remove(mac, user),
        remove_command(user, programs.cli.as_deref()),
        associations::remove(mac, user),
    ])
}
