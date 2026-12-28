//! Nemo, the file manager of Cinnamon: one file per entry in `nemo/actions`.
//! <https://github.com/linuxmint/nemo/blob/master/files/usr/share/nemo/actions/sample.nemo_action>
//!
//! The entries are in the order of the file names, directly in the menu. The user
//! can sort them into submenus. Nemo passes each file as an argument of its own,
//! and notices changes of the folder at once.

use std::{fs, path::PathBuf};

use babydeer_core::Result;

use super::{Contents, FileManager, endings, without_shortcut};
use crate::{
    command::{RegisteredMenu, actions_in},
    linux::{entry, mark, places::Places},
    table::APP_ID,
    unix::files,
};

pub const NEMO: FileManager = FileManager {
    programs: &["nemo"],
    install,
    remove,
    find,
};

fn folder(places: &Places) -> PathBuf {
    places.data.join("nemo/actions")
}

fn ours(places: &Places) -> Vec<PathBuf> {
    let mut paths = files::entries(&folder(places));
    paths.retain(|path| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        name.starts_with(APP_ID) && name.ends_with(".nemo_action")
    });
    paths
}

fn install(places: &Places, contents: &Contents<'_>) -> Result<()> {
    let mut wanted = Vec::new();
    let archives: String = endings()
        .iter()
        .map(|ending| format!("{ending};"))
        .collect();
    for (name, command) in &contents.commands {
        let endings = if command.is_for_archives() {
            archives.as_str()
        } else {
            "any;"
        };
        // A percent sign begins a placeholder also in names.
        let label = contents
            .texts
            .label_among_others(command)
            .replace('%', "%%");
        let line: Vec<String> = contents
            .line(command)
            .into_iter()
            .map(entry::exec)
            .collect();
        let text = format!(
            "{}[Nemo Action]\nName={}\nIcon-Name={}\nExec={} %F\nSelection=notnone\n\
             Extensions={endings}\nUriScheme=file\n",
            mark::header(contents.program),
            entry::value(&without_shortcut(&label)),
            contents.icon,
            line.join(" "),
        );
        let path = folder(places).join(format!("{APP_ID}.{name}.nemo_action"));
        files::write(&path, &text, false)?;
        wanted.push(path);
    }
    // At the end, or entries would be lost if this is interrupted.
    remove_others(places, &wanted)
}

/// The folder stays: Nemo creates it anyway.
fn remove(places: &Places) -> Result<()> {
    remove_others(places, &[])
}

fn remove_others(places: &Places, wanted: &[PathBuf]) -> Result<()> {
    let others = ours(places).into_iter().filter(|p| !wanted.contains(p));
    crate::attempt_all(others.map(|path| files::remove(&path).map(drop)))
}

fn find(places: &Places) -> Option<RegisteredMenu> {
    let texts: Vec<String> = ours(places)
        .iter()
        .filter_map(|path| fs::read_to_string(path).ok())
        .collect();
    Some(RegisteredMenu {
        program: mark::program_of(texts.first()?)?,
        actions: actions_in(&texts.concat()),
    })
}
