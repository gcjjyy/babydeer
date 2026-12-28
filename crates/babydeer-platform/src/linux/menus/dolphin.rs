//! Dolphin and other programs of KDE Plasma 5 and 6: "service menus", which are
//! desktop entries in `kio/servicemenus`.
//! <https://develop.kde.org/docs/apps/dolphin/service-menus/>
//!
//! Files in the home folder only count if they are executable. All files with the
//! same `X-KDE-Submenu` share this submenu. Entries are sorted by their keys, up to
//! the next `_SEPARATOR_`. A type stands for all types derived from it as well,
//! `application/octet-stream` for any file. The folder is read at each right click.

use std::{collections::BTreeSet, fmt::Write as _, fs, path::PathBuf};

use babydeer_core::Result;

use super::{Contents, FileManager, archives};
use crate::{
    MenuCommand,
    command::{RegisteredMenu, actions_in},
    linux::{entry, mark, mime::Database, places::Places},
    table::APP_ID,
    unix::files,
};

pub const DOLPHIN: FileManager = FileManager {
    programs: &["dolphin", "konqueror", "krusader"],
    install,
    remove,
    find,
};

/// Documents are ZIP files as well, and derived from that type.
const DOCUMENTS: &str = "application/epub+zip;\
    application/vnd.oasis.opendocument.presentation;\
    application/vnd.oasis.opendocument.spreadsheet;\
    application/vnd.oasis.opendocument.text;\
    application/vnd.openxmlformats-officedocument.presentationml.presentation;\
    application/vnd.openxmlformats-officedocument.spreadsheetml.sheet;\
    application/vnd.openxmlformats-officedocument.wordprocessingml.document;";

/// Two files, because the types are a property of the file.
fn paths(places: &Places) -> [PathBuf; 2] {
    let folder = places.data.join("kio/servicemenus");
    ["archives", "files"].map(|name| folder.join(format!("{APP_ID}.{name}.desktop")))
}

fn install(places: &Places, contents: &Contents<'_>) -> Result<()> {
    let database = Database::read(places, true);
    let types: BTreeSet<String> = archives().flat_map(|t| database.names(t)).collect();
    let types: String = types.iter().map(|name| format!("{name};")).collect();
    let types = format!("{types}\nExcludeServiceTypes={DOCUMENTS}");
    let any = "application/octet-stream;inode/directory;".to_owned();
    let [archives, others] = paths(places);
    for (path, types, for_archives) in [(archives, types, true), (others, any, false)] {
        let commands = contents.commands.iter();
        let commands: Vec<&(String, MenuCommand)> = commands
            .filter(|(_, c)| c.is_for_archives() == for_archives)
            .collect();
        if commands.is_empty() {
            files::remove(&path)?;
            continue;
        }
        let mut names: String = commands
            .iter()
            .map(|(name, _)| format!("{name};"))
            .collect();
        if for_archives {
            // Not visible if nothing follows.
            names.push_str("_SEPARATOR_;");
        }
        let mut text = format!(
            "{}[Desktop Entry]\nType=Service\nMimeType={types}\nActions={names}\n\
             X-KDE-Submenu={}\nX-KDE-Protocols=file\nIcon={}\n",
            mark::header(contents.program),
            entry::value(contents.texts.program()),
            contents.icon,
        );
        for (name, command) in commands {
            let line: Vec<String> = contents
                .line(command)
                .into_iter()
                .map(entry::exec)
                .collect();
            let _ = write!(
                text,
                "\n[Desktop Action {name}]\nName={}\nIcon={}\nExec={} %F\n",
                entry::value(&contents.texts.label(command)),
                contents.icon,
                line.join(" "),
            );
        }
        files::write(&path, &text, true)?;
    }
    Ok(())
}

fn remove(places: &Places) -> Result<()> {
    let mut removed = false;
    for path in paths(places) {
        removed |= files::remove(&path)?;
    }
    if removed {
        places.remove_empty(&places.data.join("kio/servicemenus"));
    }
    Ok(())
}

fn find(places: &Places) -> Option<RegisteredMenu> {
    let texts: Vec<String> = paths(places)
        .iter()
        .filter_map(|path| fs::read_to_string(path).ok())
        .collect();
    Some(RegisteredMenu {
        program: mark::program_of(texts.first()?)?,
        actions: actions_in(&texts.concat()),
    })
}
