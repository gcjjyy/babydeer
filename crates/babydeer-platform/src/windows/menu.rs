//! Both Explorer menus read the same ordered verbs. The installer registers
//! the DLL, and we attach its classic handler only while the menu is enabled.
//! Unbundled copies without the DLL can still use static cascading verbs.
//!
//! ```text
//! Software\Classes\SystemFileAssociations\.zip\shell\BabyDeer    a submenu
//!     ExtendedSubCommandsKey                   = BabyDeer.Menu.Archive
//! Software\Classes\BabyDeer.Menu.Archive\shell\01.extract-here   its entries
//!     MUIVerb                                  = Extract here
//!     command\DelegateExecute                  = {05C5A6C4-...}
//! Software\Classes\CLSID\{05C5A6C4-...}\LocalServer32
//!                                              = "C:\...\babydeer-gui.exe" --shell-verb extract-here
//! ```
//! <https://learn.microsoft.com/windows/win32/shell/context-menu-handlers>
//!
//! A plain command would be started once for each selected file, and not at all for
//! many of them. So each entry names a COM class instead, whose server is the
//! desktop app: Windows starts it once and hands over the whole selection, see
//! `verb.rs`. Only the menu is built in Explorer. The desktop app does the work.

use std::{collections::BTreeMap, path::Path};

use babydeer_core::{Error, Result};

use super::{
    associations::CLASSES,
    registry::{Registry, Value},
    same_path,
};
use crate::{
    Menu, MenuAction, MenuCommand, Texts,
    command::{FLAG, RegisteredMenu, actions_in},
    table::{FileType, System, TYPES},
};

/// All submenus, which are classes, too.
pub const CLASS_PREFIX: &str = "BabyDeer.Menu.";
const ARCHIVES: &str = "BabyDeer.Menu.Archive";
const OTHERS: &str = "BabyDeer.Menu.File";
/// Installed alongside the preview handler, also on Windows 10.
const CLASSIC: &str = "{e132b35e-166c-4e42-bdac-e5abc35c428e}";
const HANDLERS: [&str; 2] = [
    r"Software\Classes\*\shellex\ContextMenuHandlers\BabyDeer",
    r"Software\Classes\Directory\shellex\ContextMenuHandlers\BabyDeer",
];

fn has_handler(registry: &dyn Registry, key: &str) -> bool {
    registry
        .text(key, "")
        .is_some_and(|id| id.eq_ignore_ascii_case(CLASSIC))
}

fn handlers(registry: &dyn Registry) -> impl Iterator<Item = &'static str> {
    HANDLERS
        .into_iter()
        .filter(|key| has_handler(registry, key))
}

fn installed(registry: &dyn Registry, gui: &Path) -> bool {
    let server = format!(r"{SERVERS}\{CLASSIC}\InprocServer32");
    registry
        .text(&server, "")
        .is_some_and(|dll| same_path(Path::new(&dll), &gui.with_file_name("BabyDeerExplorer.dll")))
}

/// Name of our entry in the menus of others.
const VERB: &str = "BabyDeer";
/// Value of this entry with the class that has the entries of the submenu.
const SUBMENU: &str = "ExtendedSubCommandsKey";
const SERVERS: &str = r"Software\Classes\CLSID";
const EXTENSIONS: &str = r"Software\Classes\SystemFileAssociations";
/// A line above the entry.
const SEPARATOR_BEFORE: u32 = 0x20;

/// The COM class of a command. These numbers were made for Baby Deer and must never
/// be used for something else.
pub fn class_id(command: &MenuCommand) -> u128 {
    const FIRST: u128 = 0x05c5a6c4_6ba2_4467_96a1_507bc8286510;
    let number = match command {
        MenuCommand::Action(action) => match action {
            MenuAction::ExtractHere => 0x01,
            MenuAction::ExtractFolder => 0x02,
            MenuAction::ExtractTo => 0x03,
            MenuAction::Open => 0x04,
            MenuAction::Test => 0x05,
            MenuAction::Compress => 0x06,
            MenuAction::CompressZip => 0x07,
            MenuAction::Compress7z => 0x08,
            MenuAction::CompressEach => 0x09,
            MenuAction::Convert => 0x0a,
            MenuAction::Checksums => 0x0b,
            MenuAction::ExtractSmart => 0x0c,
        },
        MenuCommand::Preset(name) => return class_id_of_preset("BabyDeer preset ", name),
        MenuCommand::ExtractPreset(name) => return class_id_of_preset("BabyDeer extract ", name),
    };
    FIRST | number
}

/// Each preset needs a class of its own, which can only be made from its name. This
/// is the hash function FNV-1a with the bits that mark an id made in a way of its
/// own (RFC 9562, version 8).
fn class_id_of_preset(prefix: &str, name: &str) -> u128 {
    const START: u128 = 0x6c62272e07bb014262b821756295c58d;
    const PRIME: u128 = 0x0000000001000000000000000000013b;
    let bytes = prefix.bytes().chain(name.bytes());
    let hash = bytes.fold(START, |hash, byte| {
        (hash ^ u128::from(byte)).wrapping_mul(PRIME)
    });
    let version = 0xf000 << 64;
    let variant = 0xc000_0000_0000_0000;
    hash & !version & !variant | 0x8000 << 64 | 0x8000_0000_0000_0000
}

fn braced(id: u128) -> String {
    let hex = format!("{id:032X}");
    let part = |from, to| hex.get(from..to).unwrap_or_default();
    let parts = [
        part(0, 8),
        part(8, 12),
        part(12, 16),
        part(16, 20),
        part(20, 32),
    ];
    format!("{{{}}}", parts.join("-"))
}

/// Key, name and value.
type Entry = (String, &'static str, Value);

pub fn install(
    registry: &dyn Registry,
    gui: &Path,
    texts: &Texts,
    commands: &[MenuCommand],
) -> Result<()> {
    let dynamic = installed(registry, gui);
    if dynamic {
        for key in HANDLERS {
            if has_handler(registry, key) {
                continue;
            }
            if !registry.keys(key).is_empty()
                || !registry.values(key).is_empty()
                || registry.value(key, "")?.is_some()
            {
                return Err(Error::unsupported_operation(format!(
                    "another menu handler owns {key}"
                )));
            }
        }
    }
    let new = entries(gui, texts, commands, dynamic);
    let mut places = new.iter().filter(|(_, name, _)| *name == SUBMENU);
    if let Some((key, _, _)) = places.find(|(key, _, _)| !is_ours(registry, key)) {
        let message = format!("there is another entry with this name already, {key}");
        return Err(Error::unsupported_operation(message));
    }
    let mut old = values(registry);
    for (key, name, value) in new {
        let found = old.remove(&(key.to_lowercase(), name.to_lowercase()));
        // Explorer builds all its windows anew after a change.
        if found.flatten().as_ref() != Some(&value) {
            registry.set_value(&key, name, value)?;
        }
    }
    // At the end, or entries would be lost if this is interrupted.
    for (key, name) in old.keys() {
        registry.remove_value(key, name)?;
        clean_up(registry, key)?;
    }
    Ok(())
}

fn entries(gui: &Path, texts: &Texts, commands: &[MenuCommand], dynamic: bool) -> Vec<Entry> {
    let mut entries = Vec::new();
    for command in commands {
        let key = format!(r"{SERVERS}\{}", braced(class_id(command)));
        let line = super::command_line(gui, &command.arguments());
        let server = format!(r"{key}\LocalServer32");
        // The command line comes first, because it is how servers of Baby Deer are found.
        entries.push((server, "", Value::Text(line)));
        entries.push((key, "", Value::Text(format!("BabyDeer {}", command.id()))));
    }
    // An entry for an extension hides one with the same name for all files, so the
    // menu of archives also contains what is there for every file.
    let is_for_archives = |command: &&MenuCommand| command.is_for_archives();
    let (archives, others): (Vec<_>, Vec<_>) = commands.iter().partition(is_for_archives);
    let all: Vec<&MenuCommand> = archives.iter().chain(&others).copied().collect();
    entries.extend(submenu(ARCHIVES, texts, &all));
    entries.extend(submenu(OTHERS, texts, &others));
    let types = TYPES.iter().filter(|t| t.is_in_menu(System::Windows));
    let types = types.flat_map(FileType::last_extensions);
    if dynamic {
        let key = format!(r"{CLASSES}\{ARCHIVES}");
        for (name, value) in [
            ("Extensions", types.collect::<Vec<_>>().join(" ")),
            ("MUIVerb", label(texts.program())),
            ("Icon", super::program_icon(gui)),
            ("CompressTo", label(texts.get("compress-to"))),
        ] {
            entries.push((key.clone(), name, Value::Text(value)));
        }
        for handler in HANDLERS {
            entries.push((handler.to_owned(), "", Value::Text(CLASSIC.to_owned())));
        }
        return entries;
    }
    let mut places: Vec<(String, &str)> = types
        .map(|extension| (format!(r"{EXTENSIONS}\.{extension}"), ARCHIVES))
        .collect();
    if !others.is_empty() {
        places.push((format!(r"{CLASSES}\*"), OTHERS));
        places.push((format!(r"{CLASSES}\Directory"), OTHERS));
    }
    for (place, menu) in places {
        let key = format!(r"{place}\shell\{VERB}");
        for (name, text) in [
            ("MUIVerb", label(texts.program())),
            ("Icon", super::program_icon(gui)),
            // For several files, it is read here instead of at the commands.
            ("MultiSelectModel", "Player".to_owned()),
            (SUBMENU, menu.to_owned()),
        ] {
            entries.push((key.clone(), name, Value::Text(text)));
        }
    }
    entries
}

fn submenu(class: &str, texts: &Texts, commands: &[&MenuCommand]) -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut previous = None;
    for (i, command) in commands.iter().enumerate() {
        // Explorer sorts by the names of the keys.
        let key = format!(r"{CLASSES}\{class}\shell\{:02}.{}", i + 1, command.id());
        let id = Value::Text(braced(class_id(command)));
        entries.push((format!(r"{key}\command"), "DelegateExecute", id));
        let kind = command.is_for_archives();
        if previous.is_some_and(|previous| previous != kind) {
            entries.push((key.clone(), "CommandFlags", Value::Number(SEPARATOR_BEFORE)));
        }
        previous = Some(kind);
        // Without this, there is no entry for more than 15 files.
        entries.push((
            key.clone(),
            "MultiSelectModel",
            Value::Text("Player".to_owned()),
        ));
        let title = match command {
            MenuCommand::Action(MenuAction::Compress) => texts.get("compress-with").to_owned(),
            _ => texts.label(command),
        };
        entries.push((key, "MUIVerb", Value::Text(label(&title))));
    }
    entries
}

/// Key and name of a value, in lower case because Windows ignores case, and the value.
type Values = BTreeMap<(String, String), Option<Value>>;

/// Everything that belongs to the menu.
fn values(registry: &dyn Registry) -> Values {
    fn collect(registry: &dyn Registry, key: &str, found: &mut Values) {
        let (values, keys) = (registry.values(key), registry.keys(key));
        // Keys without content are left behind by an interruption.
        let is_empty = values.is_empty() && keys.is_empty();
        for name in values.into_iter().chain(is_empty.then(String::new)) {
            let value = registry.value(key, &name).unwrap_or_default();
            found.insert((key.to_lowercase(), name.to_lowercase()), value);
        }
        for name in keys {
            collect(registry, &format!(r"{key}\{name}"), found);
        }
    }

    let mut found = Values::new();
    for key in keys(registry) {
        collect(registry, &key, &mut found);
    }
    // Only the default value attaches the handler. Keep any other settings
    // added under the same key when disabling the menu or changing installs.
    for key in handlers(registry) {
        let value = registry.value(key, "").unwrap_or_default();
        found.insert((key.to_lowercase(), String::new()), value);
    }
    found
}

/// `&` marks the key for an entry, `@` at the beginning a text in some library.
fn label(text: &str) -> String {
    let text = text.replace('&', "&&");
    if text.starts_with('@') {
        format!(" {text}")
    } else {
        text
    }
}

/// Servers of Baby Deer, also those of older versions, with their command lines.
fn servers(registry: &dyn Registry) -> Vec<(String, String)> {
    let ids = registry.keys(SERVERS).into_iter();
    let servers = ids.filter_map(|id| {
        let line = registry.text(&format!(r"{SERVERS}\{id}\LocalServer32"), "")?;
        (line.contains(FLAG) && line.to_lowercase().contains("babydeer")).then_some((id, line))
    });
    servers.collect()
}

pub fn registered(registry: &dyn Registry) -> Option<RegisteredMenu> {
    let servers = servers(registry);
    let (_, line) = servers.first()?;
    let commands = registry
        .keys(&format!(r"{CLASSES}\{ARCHIVES}\shell"))
        .into_iter();
    // The names tell the order, and the servers what is really started.
    let lines = commands.filter_map(|name| {
        let key = format!(r"{CLASSES}\{ARCHIVES}\shell\{name}\command");
        let id = registry.text(&key, "DelegateExecute")?;
        let (_, line) = servers
            .iter()
            .find(|(server, _)| server.eq_ignore_ascii_case(&id))?;
        Some(line.clone())
    });
    Some(RegisteredMenu {
        program: super::program_of(line)?,
        actions: actions_in(&lines.collect::<Vec<_>>().join("\n")),
    })
}

/// The menu that starts the given program.
pub fn state(registry: &dyn Registry, gui: &Path) -> Menu {
    let place = format!(r"{EXTENSIONS}\.zip\shell\{VERB}");
    let is_there = registry.text(&place, SUBMENU).is_some()
        || (installed(registry, gui) && HANDLERS.iter().all(|key| has_handler(registry, key)));
    let found = registered(registry).filter(|_| is_there);
    Menu::of(found.filter(|found| same_path(&found.program, gui)))
}

/// Whether an entry with our name is ours, or what an interruption has left of it.
/// Somebody may have made another one by hand.
fn is_ours(registry: &dyn Registry, verb: &str) -> bool {
    if let Some(menu) = registry.text(verb, SUBMENU) {
        return menu.starts_with(CLASS_PREFIX);
    }
    let known = ["Icon", "MUIVerb", "MultiSelectModel"];
    let is_known = |name: &String| known.iter().any(|known| known.eq_ignore_ascii_case(name));
    registry.keys(verb).is_empty() && registry.values(verb).iter().all(is_known)
}

/// Keys that belong entirely to the menu, also of older versions.
fn keys(registry: &dyn Registry) -> Vec<String> {
    let mut places = vec![format!(r"{CLASSES}\*"), format!(r"{CLASSES}\Directory")];
    let extensions = registry.keys(EXTENSIONS).into_iter();
    places.extend(extensions.map(|name| format!(r"{EXTENSIONS}\{name}")));
    let verbs = places.into_iter().filter_map(|place| {
        let verbs = registry.keys(&format!(r"{place}\shell")).into_iter();
        let mut ours = verbs.filter(|verb| verb.eq_ignore_ascii_case(VERB));
        let key = format!(r"{place}\shell\{}", ours.next()?);
        is_ours(registry, &key).then_some(key)
    });
    let classes = registry.keys(CLASSES).into_iter();
    let classes = classes.filter(|name| name.starts_with(CLASS_PREFIX));
    let classes = classes.map(|name| format!(r"{CLASSES}\{name}"));
    let servers = servers(registry).into_iter();
    let servers = servers.map(|(id, _)| format!(r"{SERVERS}\{id}"));
    verbs.chain(classes).chain(servers).collect()
}

pub fn remove(registry: &dyn Registry) -> Result<()> {
    let detach = handlers(registry).map(|key| {
        registry.remove_value(key, "")?;
        clean_up(registry, key)
    });
    let remove = keys(registry).into_iter().map(|key| {
        registry.remove_key(&key)?;
        clean_up(registry, &key)
    });
    crate::attempt_all(detach.chain(remove))
}

/// Removes a key and those above it while they are empty, up to `Software\Classes`,
/// which always exists.
fn clean_up(registry: &dyn Registry, key: &str) -> Result<()> {
    let mut key = key;
    while !key.eq_ignore_ascii_case(CLASSES) {
        registry.remove_if_empty(key)?;
        key = key.rsplit_once('\\').map_or(CLASSES, |(above, _)| above);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn every_command_has_a_class_of_its_own() {
        let actions = MenuAction::ALL.map(MenuCommand::Action).into_iter();
        let presets = ["", "a", "b", "메일"].map(|name| MenuCommand::Preset(name.to_owned()));
        let ids: BTreeSet<u128> = actions.chain(presets).map(|c| class_id(&c)).collect();
        assert_eq!(ids.len(), MenuAction::ALL.len() + 4);
        let here = class_id(&MenuCommand::Action(MenuAction::ExtractHere));
        assert_eq!(braced(here), "{05C5A6C4-6BA2-4467-96A1-507BC8286511}");
        // Entries that are registered must keep working after an update.
        assert_ne!(
            class_id(&MenuCommand::ExtractPreset("For mail".to_owned())),
            class_id(&MenuCommand::Preset("For mail".to_owned()))
        );
        let mail = braced(class_id(&MenuCommand::Preset("For mail".to_owned())));
        assert_eq!((&mail[15..16], mail.len()), ("8", 38));
        assert!("89AB".contains(&mail[20..21]), "{mail}");
    }

    #[test]
    fn labels_are_only_text() {
        assert_eq!(label("Cats & dogs @home"), "Cats && dogs @home");
        assert_eq!(label("@shell32.dll,-1"), " @shell32.dll,-1");
    }
}
