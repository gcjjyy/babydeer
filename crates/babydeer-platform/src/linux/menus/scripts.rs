//! Scripts for GNOME Files (Nautilus) and for Caja, the file manager of MATE.
//! <https://help.ubuntu.com/community/NautilusScriptsHowto>
//!
//! Every executable file in the folder is an entry of the submenu "Scripts", and a
//! folder is a submenu in it. The entries are sorted by name and shown for every
//! file. The selected paths are in a variable, one in each line.

use std::{
    fs,
    path::{Path, PathBuf},
};

use babydeer_core::Result;

use super::{Contents, FileManager, nautilus, shell_word};
use crate::{
    command::{RegisteredMenu, actions_in},
    linux::mark,
    unix::files,
};

/// Only without support for extensions, which are much nicer.
pub const NAUTILUS: FileManager = FileManager {
    programs: &["nautilus"],
    install: |places, contents| {
        let folder = places.data.join("nautilus/scripts");
        if nautilus::has_python() {
            remove(&folder)
        } else {
            install(&folder, "NAUTILUS_SCRIPT_SELECTED_FILE_PATHS", contents)
        }
    },
    remove: |places| remove(&places.data.join("nautilus/scripts")),
    find: |places| find(&places.data.join("nautilus/scripts")),
};

pub const CAJA: FileManager = FileManager {
    programs: &["caja"],
    install: |places, contents| {
        let folder = places.config.join("caja/scripts");
        install(&folder, "CAJA_SCRIPT_SELECTED_FILE_PATHS", contents)
    },
    remove: |places| remove(&places.config.join("caja/scripts")),
    find: |places| find(&places.config.join("caja/scripts")),
};

fn install(folder: &Path, variable: &str, contents: &Contents<'_>) -> Result<()> {
    let submenu = folder.join(file_name(contents.texts.program()));
    let mut wanted = Vec::new();
    for (_, command) in &contents.commands {
        let line: Vec<String> = contents.line(command).into_iter().map(shell_word).collect();
        // Splitting at line feeds only, and without patterns, keeps every name.
        let text = format!(
            "#!/bin/sh\n{}set -f\nIFS='\n'\nexec {} ${variable}\n",
            mark::header(contents.program),
            line.join(" "),
        );
        let path = submenu.join(file_name(&contents.texts.label(command)));
        files::write(&path, &text, true)?;
        wanted.push(path);
    }
    // At the end, or entries would be lost if this is interrupted.
    remove_others(folder, &wanted)
}

/// A label as the name of a file.
fn file_name(label: &str) -> String {
    // A character that looks the same, but does not separate folders.
    let name = label.replace('/', "\u{2215}");
    if name.starts_with('.') {
        format!("\u{2009}{name}")
    } else {
        name
    }
}

/// The name of our submenu depends on the language, so look into all of them.
fn submenus(folder: &Path) -> Vec<PathBuf> {
    let mut folders = files::entries(folder);
    folders.retain(|path| path.is_dir() && !path.is_symlink());
    folders
}

fn remove(folder: &Path) -> Result<()> {
    remove_others(folder, &[])
}

fn remove_others(folder: &Path, wanted: &[PathBuf]) -> Result<()> {
    crate::attempt_all(submenus(folder).into_iter().map(|submenu| {
        if mark::remove_marked(&submenu, wanted)? {
            // Fails if anything else is there.
            let _ = fs::remove_dir(submenu);
        }
        Ok(())
    }))
}

fn find(folder: &Path) -> Option<RegisteredMenu> {
    let paths = submenus(folder)
        .into_iter()
        .flat_map(|submenu| files::entries(&submenu));
    let texts = paths.filter_map(|path| fs::read_to_string(path).ok());
    let ours: Vec<String> = texts
        .filter(|text| mark::program_of(text).is_some())
        .collect();
    let mut actions = actions_in(&ours.concat());
    // The files are sorted by their translated names.
    actions.sort();
    Some(RegisteredMenu {
        program: mark::program_of(ours.first()?)?,
        actions,
    })
}
