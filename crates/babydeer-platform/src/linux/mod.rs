//! Integration with Linux desktops and others that follow the standards of
//! <https://www.freedesktop.org/>, in the folders of the user only.
//!
//! | Purpose | Files |
//! |---|---|
//! | programs for types | `mimeapps.list` in `~/.config` |
//! | the program itself | `applications`, `icons` and `mime` in `~/.local/share` |
//! | menus | depends on the file manager, see [`menus`] |
//! | command | `~/.local/bin/babydeer` |

mod associations;
mod desktop;
pub mod entry;
mod mark;
mod menus;
pub mod mime;
mod mimeapps;
mod places;
#[cfg(test)]
mod tests;

use std::{
    path::Path,
    process::{Command, Stdio},
};

use babydeer_core::{Error, Result};

use self::{menus::Contents, places::Places};
use crate::{
    Menu, MenuCommand, Options, Part, Programs, SystemChange, SystemState,
    unix::{files, terminal},
};

pub fn state(programs: &Programs) -> Result<SystemState> {
    Ok(state_in(&Places::of_this_process()?, programs))
}

pub fn apply(
    programs: &Programs,
    change: &SystemChange,
    options: &Options,
) -> Result<Vec<(Part, Result<()>)>> {
    Ok(apply_in(
        &Places::of_this_process()?,
        programs,
        change,
        options,
    ))
}

pub fn refresh(programs: &Programs, options: &Options) -> Result<bool> {
    refresh_in(&Places::of_this_process()?, programs, options)
}

pub fn undo(programs: &Programs) -> Result<()> {
    undo_in(&Places::of_this_process()?, programs)
}

/// The name of the desktop entry, which depends on how the program was installed.
pub fn window_class(programs: &Programs) -> String {
    let places = Places::of_this_process();
    match (places, &programs.gui) {
        (Ok(places), Some(gui)) => desktop::Identity::of(&places, gui).entry,
        _ => crate::table::APP_ID.to_owned(),
    }
}

fn state_in(places: &Places, programs: &Programs) -> SystemState {
    let gui = programs.gui.as_deref();
    SystemState {
        associations: gui
            .map(|gui| associations::state(places, gui))
            .unwrap_or_default(),
        menu: gui.map(|gui| menus::state(places, gui)).unwrap_or_default(),
        command_line: terminal::state(&places.user, programs.cli.as_deref()),
        needs_confirmation: false,
        no_menu: !menus::are_possible(places),
    }
}

fn apply_in(
    places: &Places,
    programs: &Programs,
    change: &SystemChange,
    options: &Options,
) -> Vec<(Part, Result<()>)> {
    let mut results = Vec::new();
    if let Some(gui) = &programs.gui {
        let packaged = desktop::Identity::of(places, gui).packaged;
        // The entries of the menu need the icon, and names for the types.
        let is_used = change.menu.installed || !change.associations.is_empty();
        let result = if packaged || is_used {
            associations::apply(places, gui, &change.associations, &options.texts)
        } else {
            associations::remove(places)
        };
        results.push((Part::Associations, result));

        results.push((Part::Menu, set_menu(places, gui, &change.menu, options)));
    }
    let result = match &programs.cli {
        Some(cli) if change.command_line => terminal::install(&places.user, cli),
        None if change.command_line => Err(Error::unsupported_operation(
            "the command babydeer is not installed",
        )),
        cli => terminal::remove(&places.user, cli.as_deref()),
    };
    results.push((Part::CommandLine, result));
    results
}

fn set_menu(places: &Places, gui: &Path, menu: &Menu, options: &Options) -> Result<()> {
    let commands = MenuCommand::enabled(menu, &options.presets);
    if commands.is_empty() {
        return menus::remove(places);
    }
    let icon = desktop::Identity::of(places, gui).icon;
    let contents = Contents::new(gui, &icon, &options.texts, commands)?;
    menus::install(places, &contents)
}

fn refresh_in(places: &Places, programs: &Programs, options: &Options) -> Result<bool> {
    // Another installation that is still there keeps what it has.
    let is_free =
        |registered: &Path, ours: &Path| files::same(registered, ours) || !registered.is_file();
    let mut results = Vec::new();
    if let Some(gui) = &programs.gui {
        if let Some(old) = associations::registered(places).filter(|r| is_free(&r.program, gui)) {
            results.push(associations::renew(places, gui, &old, &options.texts));
        }
        if let Some(menu) = menus::registered(places).filter(|m| is_free(&m.program, gui)) {
            results.push(set_menu(places, gui, &Menu::of(Some(menu)), options));
        }
    }
    if let Some(cli) = &programs.cli
        && terminal::registered(&places.user).is_some_and(|target| is_free(&target, cli))
    {
        results.push(terminal::install(&places.user, cli));
    }
    let any = !results.is_empty();
    crate::attempt_all(results)?;
    Ok(any)
}

fn undo_in(places: &Places, programs: &Programs) -> Result<()> {
    crate::attempt_all([
        associations::remove(places),
        menus::remove(places),
        terminal::remove(&places.user, programs.cli.as_deref()),
    ])
}

/// Every desktop has another program for this, and most start it only if they are
/// the present one.
pub fn open_system_settings() -> Result<()> {
    let places = Places::of_this_process()?;
    let is = |name: &str| places.desktops.iter().any(|desktop| desktop.contains(name));
    let commands: &[(&str, &[&str])] = if is("kde") {
        &[
            ("systemsettings", &["kcm_filetypes"]),
            ("systemsettings5", &["kcm_filetypes"]),
        ]
    } else if is("xfce") {
        &[("xfce4-mime-settings", &[])]
    } else if is("cinnamon") {
        &[("cinnamon-settings", &["default"])]
    } else if is("mate") {
        &[("mate-default-applications-properties", &[])]
    } else if is("lxqt") {
        &[("lxqt-config-file-associations", &[])]
    } else if is("gnome") {
        &[("gnome-control-center", &["default-apps"])]
    } else {
        &[]
    };
    for (program, arguments) in commands {
        let started = places.user.program(program).map(|program| {
            Command::new(program)
                .args(*arguments)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
        });
        if let Some(Ok(_)) = started {
            return Ok(());
        }
    }
    let message = "this desktop has no settings for default programs that could be opened";
    Err(Error::unsupported_operation(message))
}
