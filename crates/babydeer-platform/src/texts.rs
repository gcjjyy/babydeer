//! What the system shows of Baby Deer: descriptions of files, entries of menus.

use std::collections::BTreeMap;

use crate::{
    MenuCommand,
    table::{FileType, Kind},
};

/// Keys and English texts. `{name}` stands for a file type, preset or output file.
const ENGLISH: &[(&str, &str)] = &[
    ("program", "Baby Deer"),
    ("genericName", "Archive manager"),
    ("summary", "Open and create archives"),
    (
        "powerUsage",
        "After all jobs finish, Baby Deer asks System Events to put your Mac to sleep or shut it down only if you confirm.",
    ),
    ("keywords", "archive;compress;extract;unzip"),
    ("archive", "{name} archive"),
    ("disc", "{name} disc image"),
    ("package", "{name} package"),
    ("encoded", "{name}-encoded file"),
    ("split", "First part of a split file"),
    ("extract-here", "Extract here"),
    ("extract-smart", "Smart extract"),
    ("extract-folder", "Extract to a new folder"),
    ("extract-to", "Extract to…"),
    ("extract-preset", "Extract to {name}"),
    ("open", "Open with Baby Deer"),
    ("test", "Test archive"),
    ("convert", "Convert…"),
    ("compress", "Compress…"),
    ("compress-with", "Compress with Baby Deer…"),
    ("compress-to", "Compress to {name}"),
    ("compress-zip", "Compress to ZIP"),
    ("compress-7z", "Compress to 7z"),
    ("compress-each", "Compress each one on its own"),
    ("compress-preset", "Compress: {name}"),
    ("checksums", "Checksums"),
];

/// Texts that become part of the system's own lists and menus.
///
/// The system does not translate them, so they have to be in the language of the
/// user when they are registered. Explorer can fill in the suggested archive
/// name when it builds a menu for the selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Texts(BTreeMap<&'static str, String>);

impl Default for Texts {
    /// English.
    fn default() -> Self {
        Self::from_lookup(|_| None)
    }
}

impl Texts {
    /// Asks for the text of each of the [`keys`](Self::keys). What is missing stays
    /// English.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let texts = ENGLISH.iter().map(|&(key, english)| {
            let found = lookup(key).filter(|text| !text.trim().is_empty());
            (key, found.unwrap_or_else(|| english.to_owned()))
        });
        Texts(texts.collect())
    }

    /// The translations are in `locales/<language>/system.json`.
    pub fn keys() -> impl Iterator<Item = &'static str> {
        ENGLISH.iter().map(|(key, _)| *key)
    }

    pub fn get(&self, key: &str) -> &str {
        self.0.get(key).map_or("", String::as_str)
    }

    /// Name of the program, e.g. "Baby Deer" or "아기사슴".
    pub(crate) fn program(&self) -> &str {
        self.get("program")
    }

    /// What file managers call files of a type, e.g. "ZIP archive".
    #[cfg_attr(target_os = "macos", allow(dead_code, reason = "in the Info.plist"))]
    pub(crate) fn description(&self, file_type: &FileType) -> String {
        let key = match file_type.kind {
            Kind::Archive => "archive",
            Kind::Disc => "disc",
            Kind::Package => "package",
            Kind::Encoded => "encoded",
            Kind::Split => "split",
        };
        self.get(key).replace("{name}", file_type.name)
    }

    /// An entry in a menu of our own.
    pub(crate) fn label(&self, command: &MenuCommand) -> String {
        let label = match command {
            MenuCommand::Action(action) => self.get(action.id()).to_owned(),
            MenuCommand::ExtractPreset(name) => self.get("extract-preset").replace("{name}", name),
            MenuCommand::Preset(name) => self.get("compress-preset").replace("{name}", name),
        };
        // A line break would be a new line in many of the files entries are kept in.
        label.replace(char::is_control, " ")
    }

    /// An entry in a menu shared with other programs, where it has to say whose it
    /// is. With the name in front, our entries stay together in sorted menus.
    #[cfg_attr(windows, allow(dead_code, reason = "all of its menus are our own"))]
    pub(crate) fn label_among_others(&self, command: &MenuCommand) -> String {
        let label = self.label(command);
        if label.contains(self.program()) {
            label
        } else {
            format!("{}: {label}", self.program())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MenuAction, table::TYPES};

    #[test]
    fn what_is_missing_stays_english() {
        let texts = Texts::from_lookup(|key| match key {
            "archive" => Some("{name} 압축 파일".to_owned()),
            "program" => Some("아기사슴".to_owned()),
            "split" => Some(String::new()),
            _ => None,
        });
        let describe = |extension: &str| {
            let mut types = TYPES.iter();
            let found = types.find(|t| t.extensions().any(|e| e == extension));
            texts.description(found.unwrap())
        };
        assert_eq!(describe("tar.gz"), "TAR.GZ 압축 파일");
        assert_eq!(describe("001"), "First part of a split file");
        let preset = MenuCommand::Preset("for\nmail {name}".to_owned());
        assert_eq!(texts.label(&preset), "Compress: for mail {name}");
        let here = MenuCommand::Action(MenuAction::ExtractHere);
        assert_eq!(texts.label_among_others(&here), "아기사슴: Extract here");
        let open = MenuCommand::Action(MenuAction::Open);
        assert_eq!(
            Texts::default().label_among_others(&open),
            "Open with Baby Deer"
        );
    }

    #[test]
    fn every_action_has_a_text() {
        for action in MenuAction::ALL {
            assert!(Texts::keys().any(|key| key == action.id()), "{action:?}");
        }
    }
}
