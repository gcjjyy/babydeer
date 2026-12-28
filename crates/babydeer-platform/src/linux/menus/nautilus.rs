//! GNOME Files (Nautilus) with nautilus-python, the package that lets it load
//! extensions written in Python: a submenu with only the entries that fit.
//! <https://gnome.pages.gitlab.gnome.org/nautilus-python/>
//!
//! Extensions are loaded at the start of the program, which often keeps running
//! when its windows are closed.

use std::{
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

use babydeer_core::{Error, Result};

use super::{Contents, FileManager, endings, without_shortcut};
use crate::{
    command::{RegisteredMenu, actions_in},
    linux::{mark, places::Places},
    unix::files,
};

const EXTENSION: &str = include_str!("nautilus.py");

pub const NAUTILUS: FileManager = FileManager {
    programs: &["nautilus"],
    install: |places, contents| {
        if has_python() {
            install(places, contents)
        } else {
            remove(places)
        }
    },
    remove,
    find,
};

/// Whether GNOME Files can load extensions in Python.
pub fn has_python() -> bool {
    let library = "nautilus/extensions-4/libnautilus-python.so";
    // Debian and Ubuntu have a folder for each processor, `/usr/lib/x86_64-linux-gnu`.
    let folders = files::entries(Path::new("/usr/lib"));
    let usual = ["/usr/lib", "/usr/lib64", "/usr/local/lib"].map(PathBuf::from);
    folders
        .into_iter()
        .chain(usual)
        .any(|folder| folder.join(library).is_file())
}

fn path(places: &Places) -> PathBuf {
    places.data.join("nautilus-python/extensions/babydeer.py")
}

fn install(places: &Places, contents: &Contents<'_>) -> Result<()> {
    let path = path(places);
    if path.exists() && find(places).is_none() {
        let message = "there is another extension with this name already";
        return Err(Error::unsupported_operation(message).with_path(&path));
    }
    files::write(&path, render(contents), false).map(drop)
}

fn render(contents: &Contents<'_>) -> String {
    let mut entries = String::from("[\n");
    for (name, command) in &contents.commands {
        let only_archives = if command.is_for_archives() {
            "True"
        } else {
            "False"
        };
        let label = without_shortcut(&contents.texts.label(command));
        let arguments: Vec<String> = command.arguments().into_iter().map(python).collect();
        let _ = writeln!(
            entries,
            "    ({}, {}, {only_archives}, [{}]),",
            python(name),
            python(&label),
            arguments.join(", "),
        );
    }
    entries.push(']');
    let endings: Vec<String> = endings().iter().map(|ending| python(ending)).collect();
    let extension = EXTENSION
        .replace("@TITLE@", &python(contents.texts.program()))
        .replace("@PROGRAM@", &python(contents.program))
        .replace("@ENDINGS@", &format!("({})", endings.join(", ")))
        .replace("@ENTRIES@", &entries);
    format!("{}{extension}", mark::header(contents.program))
}

/// A string literal.
fn python(text: &str) -> String {
    let mut literal = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => literal.extend(['\\', c]),
            c if c.is_control() => {
                let _ = write!(literal, "\\u{:04x}", u32::from(c));
            }
            _ => literal.push(c),
        }
    }
    literal.push('"');
    literal
}

fn remove(places: &Places) -> Result<()> {
    if find(places).is_some() && files::remove(&path(places))? {
        let folder = places.data.join("nautilus-python/extensions");
        let compiled = folder.join("__pycache__");
        for file in files::entries(&compiled) {
            if file
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("babydeer."))
            {
                files::remove(&file)?;
            }
        }
        let _ = fs::remove_dir(compiled);
        places.remove_empty(&folder);
    }
    Ok(())
}

fn find(places: &Places) -> Option<RegisteredMenu> {
    let text = fs::read_to_string(path(places)).ok()?;
    Some(RegisteredMenu {
        program: mark::program_of(&text)?,
        actions: actions_in(&text),
    })
}

#[cfg(test)]
mod tests {
    use std::{
        ffi::OsStr,
        os::unix::{ffi::OsStrExt as _, fs::PermissionsExt as _},
        process::Command,
        thread,
        time::Duration,
    };

    use super::*;
    use crate::{MenuAction, MenuCommand, Texts};

    /// Stands in for GNOME Files, which only knows names in UTF-8, and clicks on the
    /// first entry.
    const CLICK: &str = r#"
import os, sys
from types import SimpleNamespace
try:
    import gi.repository
    from gi.repository import Gio
except ImportError:
    sys.exit(77)

class Menu(list):
    append_item = list.append

class MenuItem:
    def __init__(self, **names): pass
    def connect(self, signal, run, arguments): self.click = lambda: run(self, arguments)
    def set_submenu(self, menu): self.menu = menu

class MenuProvider: pass

class File:
    def __init__(self, path): self.path = path
    def get_location(self): return Gio.File.new_for_path(self.path)
    def get_name(self): return os.fsencode(os.path.basename(self.path)).decode()
    def is_directory(self): return False

gi.repository.Nautilus = SimpleNamespace(Menu=Menu, MenuItem=MenuItem, MenuProvider=MenuProvider)
exec(open(sys.argv[1]).read())
[top] = BabyDeerMenu().get_file_items([File(path) for path in sys.argv[2:]])
top.menu[0].click()
"#;

    #[test]
    fn every_selected_file_reaches_the_program() {
        let folder = tempfile::tempdir().unwrap();
        let places = Places::for_tests(folder.path());
        let program = folder.path().join("it's \"a\" program");
        let script = "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$0.new\"\nmv \"$0.new\" \"$0.log\"\n";
        fs::write(&program, script).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        let log = program.with_extension("log");
        let texts = Texts::default();
        let commands = [MenuAction::ExtractHere, MenuAction::Compress].map(MenuCommand::Action);
        let contents = Contents::new(&program, "icon", &texts, commands.into()).unwrap();
        install(&places, &contents).unwrap();

        // Archives of old programs have such names.
        let korean: &[u8] = b"/\xc7\xd1\xb1\xdb.ZIP";
        for (files, verb) in [
            ([korean, b"/b.egg"], "extract-here"),
            ([b"/a.txt", korean], "compress"),
        ] {
            let mut python = Command::new("python3");
            python.args(["-I", "-c", CLICK]).arg(path(&places));
            let result = python.args(files.map(OsStr::from_bytes)).output().ok();
            let Some(result) = result.filter(|result| result.status.code() != Some(77)) else {
                println!("without python and gi: the extension is not tested");
                return;
            };
            let errors = String::from_utf8_lossy(&result.stderr);
            assert!(result.status.success(), "{errors}");
            let mut patience = 200;
            while !log.exists() && patience > 0 {
                thread::sleep(Duration::from_millis(50));
                patience -= 1;
            }
            let mut expected = format!("--shell-verb\n{verb}\n").into_bytes();
            for file in files {
                expected.extend([file, b"\n"].concat());
            }
            assert_eq!(fs::read(&log).unwrap(), expected, "{errors}");
            fs::remove_file(&log).unwrap();
        }
    }

    #[test]
    fn an_extension_of_somebody_else_stays() {
        let folder = tempfile::tempdir().unwrap();
        let places = Places::for_tests(folder.path());
        let extension = path(&places);
        let texts = Texts::default();
        let commands = vec![MenuCommand::Action(MenuAction::Open)];
        let contents = Contents::new(Path::new("/a"), "icon", &texts, commands).unwrap();
        install(&places, &contents).unwrap();
        assert!(find(&places).is_some());
        fs::write(&extension, "# mine\n").unwrap();
        install(&places, &contents).unwrap_err();
        remove(&places).unwrap();
        assert_eq!(fs::read_to_string(extension).unwrap(), "# mine\n");
    }
}
