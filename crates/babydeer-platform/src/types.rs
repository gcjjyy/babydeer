//! Types shared with the front ends. Their JSON form is part of the public
//! interface (`babydeer setup --json`, and `types.ts` of the desktop app).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{
    command::RegisteredMenu,
    table::{Choice, FileType},
};

/// Why there can be no menu, see [`SystemState::no_menu`].
pub const NO_MENU: &str = "none of the file managers here can have more entries in its menu";

/// Where the installed programs are.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Programs {
    /// The desktop app, which opens files and carries out menu commands.
    pub gui: Option<PathBuf>,
    /// The `babydeer` command.
    pub cli: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemState {
    pub associations: Vec<Association>,
    pub menu: Menu,
    pub command_line: CommandLine,
    /// The system wants the user to confirm changes in its own settings.
    pub needs_confirmation: bool,
    /// None of the file managers here can have more entries in its menu.
    #[serde(default)]
    pub no_menu: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Association {
    /// Stable id, e.g. `"zip"` or `"gz"`.
    pub id: String,
    /// Without the first dot, e.g. `["gz", "tgz", "tar.gz"]`. All of them are
    /// associated together: systems that only look at the last extension cannot
    /// tell `tar.gz` from `gz`.
    pub extensions: Vec<String>,
    /// Short name that is the same in every language, e.g. `"ZIP"`.
    pub name: String,
    pub group: Group,
    /// Baby Deer opens this type. On macOS it also opens every type no other program
    /// knows; such a type counts as soon as the user has chosen it.
    pub ours: bool,
    /// Name of the program that opens it otherwise, if known.
    pub current: Option<String>,
}

impl Association {
    pub(crate) fn of(types: Choice, ours: bool, current: Option<String>) -> Option<Self> {
        let first = types.first()?;
        let extensions = types.iter().flat_map(FileType::extensions);
        Some(Association {
            id: first.id.to_owned(),
            extensions: extensions.map(str::to_owned).collect(),
            name: first.name.to_owned(),
            group: first.group,
            ours,
            current,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Group {
    /// Types most people meet. Recommended.
    Essential,
    More,
    /// Disc images, which most systems can open on their own.
    Disc,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Menu {
    pub installed: bool,
    /// In the order of the menu. Without a menu, what is suggested for it.
    pub items: Vec<MenuItem>,
}

impl Menu {
    /// The menu as it is registered.
    pub(crate) fn of(registered: Option<RegisteredMenu>) -> Self {
        match registered {
            Some(menu) => Menu::with(&menu.actions),
            None => Menu {
                installed: false,
                ..Menu::recommended()
            },
        }
    }

    /// An installed menu with these entries. The others are at their usual places.
    fn with(enabled: &[MenuAction]) -> Self {
        let mut items: Vec<MenuItem> = Vec::new();
        items.extend(enabled.iter().map(|&id| MenuItem { id, enabled: true }));
        for (i, id) in MenuAction::ALL.into_iter().enumerate() {
            if enabled.contains(&id) {
                continue;
            }
            let before = MenuAction::ALL.get(..i).unwrap_or_default();
            let place = items.iter().rposition(|item| before.contains(&item.id));
            items.insert(place.map_or(0, |i| i + 1), MenuItem { id, enabled: false });
        }
        Menu {
            installed: true,
            items,
        }
    }

    /// A few entries for the beginning, which fit into a menu shared with others.
    pub fn recommended() -> Self {
        use MenuAction::*;
        let [first, second] = if cfg!(windows) {
            [CompressZip, Compress]
        } else {
            [Compress, CompressZip]
        };
        Menu::with(&[ExtractHere, ExtractSmart, ExtractTo, Open, first, second])
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuItem {
    pub id: MenuAction,
    pub enabled: bool,
}

/// Entries of the right-click menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MenuAction {
    /// Extract next to the archive without adding a folder.
    ExtractHere,
    /// Add a folder only for archives with several top-level items.
    ExtractSmart,
    /// Extract into a folder named after the archive.
    ExtractFolder,
    /// Ask where to extract to.
    ExtractTo,
    Open,
    Test,
    /// Choose another format for the archives.
    Convert,
    /// Show the options for a new archive.
    Compress,
    CompressZip,
    #[serde(rename = "compress-7z")]
    Compress7z,
    /// One archive per selected file or folder.
    CompressEach,
    /// Show the checksums of the files.
    Checksums,
}

impl MenuAction {
    pub const ALL: [MenuAction; 12] = [
        MenuAction::ExtractHere,
        MenuAction::ExtractSmart,
        MenuAction::ExtractFolder,
        MenuAction::ExtractTo,
        MenuAction::Open,
        MenuAction::Test,
        MenuAction::Convert,
        MenuAction::Compress,
        MenuAction::CompressZip,
        MenuAction::Compress7z,
        MenuAction::CompressEach,
        MenuAction::Checksums,
    ];

    /// The name it has in JSON and in the arguments of the desktop app.
    pub fn id(self) -> &'static str {
        match self {
            MenuAction::ExtractHere => "extract-here",
            MenuAction::ExtractSmart => "extract-smart",
            MenuAction::ExtractFolder => "extract-folder",
            MenuAction::ExtractTo => "extract-to",
            MenuAction::Open => "open",
            MenuAction::Test => "test",
            MenuAction::Convert => "convert",
            MenuAction::Compress => "compress",
            MenuAction::CompressZip => "compress-zip",
            MenuAction::Compress7z => "compress-7z",
            MenuAction::CompressEach => "compress-each",
            MenuAction::Checksums => "checksums",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|action| action.id() == id)
    }

    /// Whether the action is offered for archives (or else for other files).
    pub fn is_for_archives(self) -> bool {
        matches!(
            self,
            MenuAction::ExtractHere
                | MenuAction::ExtractSmart
                | MenuAction::ExtractFolder
                | MenuAction::ExtractTo
                | MenuAction::Open
                | MenuAction::Test
                | MenuAction::Convert
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandLine {
    /// `babydeer` can be used in a new terminal.
    pub installed: bool,
    /// Where the command is. If there is one although it is not `installed`, its
    /// folder is missing in the search path of the terminals.
    pub path: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemChange {
    /// Ids of all associations Baby Deer should have; others are given up.
    pub associations: Vec<String>,
    pub menu: Menu,
    pub command_line: bool,
}

impl SystemChange {
    /// What Baby Deer suggests on this system, which is in the given state: the
    /// types most people meet, a few menu entries and the command. Nothing that is
    /// set up already is taken away.
    pub fn recommended(state: &SystemState) -> Self {
        // Every type that belongs to another program costs a question on macOS.
        // Only ZIP is worth it for everybody.
        let is_quiet =
            |a: &Association| !cfg!(target_os = "macos") || a.current.is_none() || a.id == "zip";
        let is_wanted = |a: &&Association| a.ours || (a.group == Group::Essential && is_quiet(a));
        let associations = state.associations.iter().filter(is_wanted);
        SystemChange {
            associations: associations.map(|a| a.id.clone()).collect(),
            menu: match () {
                () if state.menu.installed => state.menu.clone(),
                () => Menu {
                    installed: !state.no_menu,
                    ..Menu::recommended()
                },
            },
            command_line: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smart_extraction_is_recommended_but_can_be_turned_off() {
        let enabled = |menu: Menu, action| {
            menu.items
                .iter()
                .any(|item| item.id == action && item.enabled)
        };
        assert!(enabled(Menu::recommended(), MenuAction::ExtractHere));
        assert!(enabled(Menu::recommended(), MenuAction::ExtractSmart));
        assert!(enabled(Menu::recommended(), MenuAction::ExtractTo));
        let previous = Menu::with(&[MenuAction::ExtractHere]);
        assert!(!enabled(previous, MenuAction::ExtractSmart));
    }

    #[test]
    fn unused_actions_are_offered_at_their_usual_place() {
        use MenuAction::*;
        let order = |enabled: &[MenuAction]| -> Vec<MenuAction> {
            Menu::with(enabled)
                .items
                .into_iter()
                .map(|item| item.id)
                .collect()
        };
        assert_eq!(order(&[]), MenuAction::ALL);
        assert_eq!(order(&MenuAction::ALL), MenuAction::ALL);
        let order = order(&[Open, ExtractHere, Compress]);
        assert_eq!(
            order[..5],
            [Open, ExtractHere, ExtractSmart, ExtractFolder, ExtractTo]
        );
        assert_eq!(order.len(), MenuAction::ALL.len());
    }

    #[test]
    fn a_recommendation_takes_nothing_away() {
        let association = |id: &str, group, ours| Association {
            id: id.to_owned(),
            extensions: Vec::new(),
            name: String::new(),
            group,
            ours,
            current: None,
        };
        let mut state = SystemState {
            associations: vec![
                association("zip", Group::Essential, false),
                association("nrg", Group::Disc, true),
                association("iso", Group::Disc, false),
            ],
            ..SystemState::default()
        };
        let change = SystemChange::recommended(&state);
        assert_eq!(change.associations, ["zip", "nrg"]);
        assert_eq!(change.menu, Menu::recommended());
        state.no_menu = true;
        assert!(!SystemChange::recommended(&state).menu.installed);
        state.menu = Menu::with(&[MenuAction::Test]);
        assert_eq!(SystemChange::recommended(&state).menu, state.menu);
    }

    #[test]
    fn actions_have_the_same_names_everywhere() {
        for action in MenuAction::ALL {
            let json = serde_json::to_value(action).unwrap();
            assert_eq!(json, action.id());
            assert_eq!(MenuAction::from_id(action.id()), Some(action));
        }
    }
}
