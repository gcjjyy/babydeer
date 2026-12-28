//! Entries in the right-click menus of file managers.
//!
//! There is no common way. Each file manager reads files of its own from the home
//! folder; what they look like is described in the modules. In all of them, one
//! program is started for the whole selection:
//!
//! ```text
//! babydeer-gui --shell-verb extract-here /home/mina/a.zip /home/mina/b.zip
//! ```

mod dolphin;
mod nautilus;
mod nemo;
mod scripts;
mod thunar;

use std::path::Path;

use babydeer_core::{Error, Result};

use super::{desktop, places::Places};
use crate::{
    Menu, MenuCommand, Texts,
    command::RegisteredMenu,
    table::{FileType, System, TYPES},
    types::NO_MENU,
    unix::files,
};

/// What the menu shall contain.
#[derive(Debug)]
pub struct Contents<'a> {
    program: &'a str,
    icon: &'a str,
    texts: &'a Texts,
    /// Commands for archives come first. Each has a name for keys and files, which
    /// begins with its number: many file managers sort by it.
    commands: Vec<(String, MenuCommand)>,
}

impl<'a> Contents<'a> {
    pub fn new(
        program: &'a Path,
        icon: &'a str,
        texts: &'a Texts,
        commands: Vec<MenuCommand>,
    ) -> Result<Self> {
        let commands = commands.into_iter().enumerate();
        Ok(Contents {
            program: desktop::program_name(program)?,
            icon,
            texts,
            commands: commands
                .map(|(i, c)| (format!("{:02}-{}", i + 1, c.id()), c))
                .collect(),
        })
    }

    /// Program and arguments of a command, without the files.
    fn line<'b>(&'b self, command: &'b MenuCommand) -> Vec<&'b str> {
        let mut line = vec![self.program];
        line.extend(command.arguments());
        line
    }
}

struct FileManager {
    /// One of these programs has to be installed.
    programs: &'static [&'static str],
    install: fn(&Places, &Contents<'_>) -> Result<()>,
    remove: fn(&Places) -> Result<()>,
    find: fn(&Places) -> Option<RegisteredMenu>,
}

const FILE_MANAGERS: [FileManager; 6] = [
    dolphin::DOLPHIN,
    nemo::NEMO,
    thunar::THUNAR,
    nautilus::NAUTILUS,
    scripts::NAUTILUS,
    scripts::CAJA,
];

/// The menu that starts the given program.
pub fn state(places: &Places, gui: &Path) -> Menu {
    let mut found = FILE_MANAGERS
        .iter()
        .filter_map(|manager| (manager.find)(places));
    Menu::of(found.find(|menu| files::same(&menu.program, gui)))
}

/// The menu of any installation of Baby Deer.
pub fn registered(places: &Places) -> Option<RegisteredMenu> {
    FILE_MANAGERS
        .iter()
        .find_map(|manager| (manager.find)(places))
}

impl FileManager {
    fn is_here(&self, places: &Places) -> bool {
        let mut programs = self.programs.iter();
        programs.any(|program| places.user.program(program).is_some())
    }
}

/// Whether there is a file manager whose menu can have more entries.
pub fn are_possible(places: &Places) -> bool {
    FILE_MANAGERS.iter().any(|manager| manager.is_here(places))
}

/// Adds the menu to all file managers of this computer, in place of an earlier one.
pub fn install(places: &Places, contents: &Contents<'_>) -> Result<()> {
    crate::attempt_all(FILE_MANAGERS.iter().map(|manager| {
        if manager.is_here(places) {
            (manager.install)(places, contents)
        } else {
            (manager.remove)(places)
        }
    }))?;
    if !are_possible(places) {
        return Err(Error::unsupported_operation(NO_MENU));
    }
    Ok(())
}

pub fn remove(places: &Places) -> Result<()> {
    crate::attempt_all(FILE_MANAGERS.iter().map(|manager| (manager.remove)(places)))
}

/// Types whose files get the entries for archives.
fn archives() -> impl Iterator<Item = &'static FileType> {
    TYPES.iter().filter(|t| t.is_in_menu(System::Linux))
}

/// Endings of the names of archives, with the dot.
fn endings() -> Vec<String> {
    archives()
        .flat_map(FileType::extensions)
        .map(|e| format!(".{e}"))
        .collect()
}

/// A label for a menu in which an underscore marks the key of the entry.
fn without_shortcut(label: &str) -> String {
    label.replace('_', "__")
}

/// One word of a command for a shell.
fn shell_word(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./:+,@".contains(c);
    if !text.is_empty() && text.chars().all(plain) {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}
