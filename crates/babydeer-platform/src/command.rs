//! How an entry of the right-click menu starts the desktop app:
//!
//! ```text
//! babydeer-gui --shell-verb extract-here /home/mina/a.zip /home/mina/b.zip
//! babydeer-gui --shell-verb compress-preset "For mail" /home/mina/letters
//! ```
//!
//! One process gets the whole selection. On Windows, Explorer cannot pass more than
//! one file in this way. There it starts the program with `-Embedding` instead of
//! paths and hands them over afterwards.

use std::{ffi::OsString, path::PathBuf};

use babydeer_core::{Error, Result};

use crate::types::{Menu, MenuAction};

pub(crate) const FLAG: &str = "--shell-verb";
const PRESET: &str = "compress-preset";
const EXTRACT_PRESET: &str = "extract-preset";
/// Added by Windows when it starts a program that is a COM server.
const EMBEDDING: &str = "-Embedding";

/// What an entry of the menu does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuCommand {
    Action(MenuAction),
    /// Compress with the user's preset of this name.
    Preset(String),
    /// Extract to a folder saved under this name.
    ExtractPreset(String),
}

impl MenuCommand {
    /// The entries a menu shall have, those for archives first.
    pub(crate) fn enabled(menu: &Menu, options: &crate::Options) -> Vec<Self> {
        if !menu.installed {
            return Vec::new();
        }
        let actions = menu.items.iter().filter(|item| item.enabled);
        let actions = actions.map(|item| MenuCommand::Action(item.id));
        let presets = options.presets.iter().cloned().map(Self::Preset);
        let extraction = options
            .extract_presets
            .iter()
            .cloned()
            .map(Self::ExtractPreset);
        let mut commands: Vec<Self> = actions.chain(extraction).chain(presets).collect();
        commands.sort_by_key(|command| !command.is_for_archives());
        commands
    }

    pub fn is_for_archives(&self) -> bool {
        match self {
            Self::Action(action) => action.is_for_archives(),
            Self::Preset(_) => false,
            Self::ExtractPreset(_) => true,
        }
    }

    /// The arguments in front of the paths, for [`menu_call`].
    pub fn arguments(&self) -> Vec<&str> {
        match self {
            MenuCommand::Action(action) => vec![FLAG, action.id()],
            MenuCommand::Preset(name) => vec![FLAG, PRESET, name],
            MenuCommand::ExtractPreset(name) => vec![FLAG, EXTRACT_PRESET, name],
        }
    }

    /// A short name without special characters, for files and keys. Presets have to
    /// be numbered.
    pub(crate) fn id(&self) -> &'static str {
        match self {
            MenuCommand::Action(action) => action.id(),
            MenuCommand::Preset(_) => PRESET,
            MenuCommand::ExtractPreset(_) => EXTRACT_PRESET,
        }
    }
}

/// A menu that is registered with the system.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RegisteredMenu {
    /// The program it starts, whether it is still there or not.
    pub program: PathBuf,
    pub actions: Vec<MenuAction>,
}

/// A click on an entry of the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuCall {
    pub command: MenuCommand,
    /// Everything that was selected. Among the files for `extract-here` there may
    /// be some that are no archives: Windows shows the entries that fit the file
    /// under the pointer, but passes all of them.
    pub paths: Vec<PathBuf>,
}

/// Whether a menu has started this program, and what for. `arguments` are those of
/// the process, without the name of the program.
///
/// On Windows this waits for the selected files. It has to be called before a
/// window is created, on a thread that has not initialised COM.
pub fn menu_call(arguments: impl IntoIterator<Item = OsString>) -> Option<Result<MenuCall>> {
    let mut arguments = arguments.into_iter();
    if arguments.next()? != FLAG {
        return None;
    }
    Some(read(arguments))
}

fn read(mut arguments: impl Iterator<Item = OsString>) -> Result<MenuCall> {
    let mut word = |what: &'static str| {
        let word = arguments.next().and_then(|word| word.into_string().ok());
        word.ok_or_else(|| Error::invalid_argument(format!("{FLAG} needs {what}")))
    };
    let id = word("the name of a command")?;
    let command = if id == PRESET {
        MenuCommand::Preset(word("the name of a preset")?)
    } else if id == EXTRACT_PRESET {
        MenuCommand::ExtractPreset(word("the name of an extraction preset")?)
    } else {
        let unknown = || Error::invalid_argument(format!("there is no menu command {id:?}"));
        MenuCommand::Action(MenuAction::from_id(&id).ok_or_else(unknown)?)
    };
    let mut paths: Vec<PathBuf> = arguments.map(PathBuf::from).collect();
    let before = paths.len();
    paths.retain(|path| path.as_os_str() != EMBEDDING);
    if paths.len() != before {
        paths = selected_files(&command)?;
    }
    Ok(MenuCall { command, paths })
}

#[cfg(windows)]
use crate::windows::selected_files;

#[cfg(not(windows))]
fn selected_files(_command: &MenuCommand) -> Result<Vec<PathBuf>> {
    let message = format!("{EMBEDDING} is only for Windows");
    Err(Error::unsupported_operation(message))
}

/// Which built-in commands a file of ours contains, in their order. The commands
/// follow [`FLAG`] in all formats, with different quotes and spaces between them.
pub(crate) fn actions_in(text: &str) -> Vec<MenuAction> {
    let mut found = Vec::new();
    for rest in text.split(FLAG).skip(1) {
        let rest = rest.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
        let end = rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '-');
        let id = rest.get(..end.unwrap_or(rest.len())).unwrap_or_default();
        if let Some(action) = MenuAction::from_id(id).filter(|a| !found.contains(a)) {
            found.push(action);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use babydeer_core::ErrorCode;

    use super::*;

    fn call(arguments: &[&str]) -> Option<Result<MenuCall>> {
        menu_call(arguments.iter().map(OsString::from))
    }

    #[test]
    fn arguments_come_back() {
        for command in [
            MenuCommand::Action(MenuAction::Compress7z),
            MenuCommand::ExtractPreset("Trips – 여름".to_owned()),
            MenuCommand::Preset("a \"b\" 100% 메일".to_owned()),
        ] {
            let mut arguments = command.arguments();
            arguments.extend(["/a b/c.zip", "/d"]);
            let expected = MenuCall {
                command: command.clone(),
                paths: vec!["/a b/c.zip".into(), "/d".into()],
            };
            assert_eq!(call(&arguments).unwrap().unwrap(), expected);
        }
    }

    #[test]
    fn other_arguments_are_left_to_the_program() {
        assert!(call(&[]).is_none());
        assert!(call(&["/a.zip", FLAG]).is_none());
        for wrong in [
            &[FLAG][..],
            &[FLAG, "nonsense"],
            &[FLAG, PRESET],
            &[FLAG, EXTRACT_PRESET],
        ] {
            let error = call(wrong).unwrap().unwrap_err();
            assert_eq!(error.code(), ErrorCode::InvalidArgument, "{wrong:?}");
        }
    }

    #[test]
    fn extraction_presets_are_only_offered_for_archives() {
        let options = crate::Options {
            extract_presets: vec!["Trips".into()],
            presets: vec!["Trips".into()],
            ..crate::Options::default()
        };
        let menu = Menu {
            installed: true,
            items: Vec::new(),
        };
        let commands = MenuCommand::enabled(&menu, &options);
        let extract = MenuCommand::ExtractPreset("Trips".into());
        let compress = MenuCommand::Preset("Trips".into());
        assert!(extract.is_for_archives() && !compress.is_for_archives());
        assert_eq!(commands, [extract, compress]);
        assert!(
            MenuCommand::enabled(
                &Menu {
                    installed: false,
                    ..menu
                },
                &options
            )
            .is_empty()
        );
    }

    #[test]
    fn finds_commands_in_every_format() {
        let text = "Exec=/a --shell-verb extract-here %F\n(\"--shell-verb\", \"compress-7z\")\n\
                    --shell-verb compress-preset 'open'\n--shell-verb  'open' x --shell-verb open";
        assert_eq!(
            actions_in(text),
            [
                MenuAction::ExtractHere,
                MenuAction::Compress7z,
                MenuAction::Open
            ]
        );
    }
}
