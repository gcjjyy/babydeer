//! Which program opens a file. For each type, a class tells how it is opened:
//!
//! ```text
//! Software\Classes\BabyDeer.zip.1               = ZIP archive
//!     DefaultIcon                              = C:\...\icons\zip.ico
//!     shell\open\command                       = "C:\...\babydeer-gui.exe" "%1"
//! Software\Classes\.zip                        = BabyDeer.zip.1
//!     OpenWithProgids\BabyDeer.zip.1            in the menu "Open with"
//! Software\BabyDeer\Integration
//!     Capabilities\FileAssociations\.zip       = BabyDeer.zip.1, for "Default apps"
//!     Previous\.zip                            = the class that was there before
//! ```
//! <https://learn.microsoft.com/windows/win32/shell/fa-file-types>
//!
//! If the user has ever chosen a program for a type, this choice counts, and only
//! the user can change it: Windows protects it from all programs. Baby Deer then has
//! to ask for a click on the page "Default apps".

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use babydeer_core::{Error, Result};

use super::{OWN_KEY, registry::Registry, same_path};
use crate::{
    Texts,
    table::{self, Choice, FileType, choices},
    types::Association,
};

pub(super) const CLASSES: &str = r"Software\Classes";
/// The installer registers a low-integrity, per-user preview handler. Only our
/// own ProgIDs name it. Never replace another program's ShellEx keys.
const PREVIEW_CLASS: &str = "{c413129f-b980-4785-bcdc-73411f8903b9}";
const PREVIEW_HANDLER: &str = "{8895b1c6-b41f-4c1c-a562-0d564250836f}";
const CAPABILITIES: &str = r"Software\BabyDeer\Integration\Capabilities";
const LISTED: &str = r"Software\BabyDeer\Integration\Capabilities\FileAssociations";
const PREVIOUS: &str = r"Software\BabyDeer\Integration\Previous";
const APPLICATIONS: &str = r"Software\RegisteredApplications";
/// What the user can choose under "Open with" if a program is not registered.
const UNREGISTERED: &str = r"Software\Classes\Applications\babydeer-gui.exe";
/// Our name in `RegisteredApplications`, also a part of the address of the page
/// "Default apps".
pub const APPLICATION: &str = "BabyDeer";

/// Program, component and version, as Microsoft recommends for names of classes. The
/// choices of users refer to them, so they must never change.
fn class(t: &FileType) -> Option<String> {
    t.last_extensions()
        .next()
        .map(|extension| format!("{APPLICATION}.{extension}.1"))
}

/// Also classes of other versions. Those of the menu are not for files.
fn is_ours(class: &str) -> bool {
    class.starts_with("BabyDeer.") && !class.starts_with(super::menu::CLASS_PREFIX)
}

fn extension_key(extension: &str) -> String {
    format!(r"{CLASSES}\.{extension}")
}

/// The program that opens files of a class, if it is registered for this user.
fn program(registry: &dyn Registry, class: &str) -> Option<PathBuf> {
    let command = registry.text(&format!(r"{CLASSES}\{class}\shell\open\command"), "")?;
    super::program_of(&command)
}

fn opens(registry: &dyn Registry, extension: &str, gui: &Path) -> bool {
    let class = registry.class_of(extension);
    let program = class.and_then(|class| program(registry, &class));
    program.is_some_and(|program| same_path(&program, gui))
}

pub fn state(registry: &dyn Registry, gui: &Path) -> Vec<Association> {
    let describe = |types: Choice| {
        let mut others = types
            .iter()
            .flat_map(FileType::last_extensions)
            .filter(|extension| !opens(registry, extension, gui))
            .peekable();
        let ours = others.peek().is_none();
        let current = others.find_map(|extension| registry.program_of(extension));
        Association::of(types, ours, current)
    };
    choices(table::System::Windows)
        .filter_map(describe)
        .collect()
}

/// Extensions that are registered for any installation of Baby Deer.
fn registered(registry: &dyn Registry) -> BTreeSet<String> {
    let names = registry.values(LISTED).into_iter();
    names
        .filter_map(|name| Some(name.strip_prefix('.')?.to_lowercase()))
        .collect()
}

/// Whether the user has chosen other programs for types that are registered.
pub fn needs_confirmation(registry: &dyn Registry, gui: &Path) -> bool {
    let program = registry.text(OWN_KEY, super::PROGRAM);
    program.is_some_and(|program| same_path(Path::new(&program), gui))
        && registered(registry)
            .iter()
            .any(|extension| !opens(registry, extension, gui))
}

pub fn apply(registry: &dyn Registry, gui: &Path, wanted: &[String], texts: &Texts) -> Result<()> {
    let types = choices(table::System::Windows).flatten();
    let types: Vec<&FileType> = types
        .filter(|t| wanted.iter().any(|id| id == t.id))
        .collect();
    give_up_others(registry, &types)?;
    register(registry, gui, &types, texts, true)
}

/// Writes the classes again. Types that belong to another program by now are left
/// to it.
pub fn renew(registry: &dyn Registry, gui: &Path, texts: &Texts) -> Result<()> {
    let registered = registered(registry);
    let types = table::TYPES.iter();
    let types: Vec<&FileType> = types
        .filter(|t| t.last_extensions().any(|e| registered.contains(e)))
        .collect();
    register(registry, gui, &types, texts, false)
}

fn register(
    registry: &dyn Registry,
    gui: &Path,
    types: &[&FileType],
    texts: &Texts,
    take: bool,
) -> Result<()> {
    if types.is_empty() {
        return Ok(());
    }
    // It would be taken for a parameter such as "%1", without a way to prevent this.
    if gui.to_string_lossy().contains('%') {
        let message = "windows cannot open files with a program whose path contains %";
        return Err(Error::unsupported_operation(message).with_path(gui));
    }
    let server = format!(r"{CLASSES}\CLSID\{PREVIEW_CLASS}\InprocServer32");
    let preview = registry
        .text(&server, "")
        .is_some_and(|dll| same_path(Path::new(&dll), &gui.with_file_name("BabyDeerExplorer.dll")));
    let program = texts.program();
    registry.set_text(CAPABILITIES, "ApplicationName", program)?;
    registry.set_text(CAPABILITIES, "ApplicationDescription", texts.get("summary"))?;
    registry.set_text(CAPABILITIES, "ApplicationIcon", &super::program_icon(gui))?;
    registry.set_text(OWN_KEY, super::PROGRAM, &gui.display().to_string())?;
    for t in types {
        let Some(class) = class(t) else { continue };
        let key = format!(r"{CLASSES}\{class}");
        let description = texts.description(t);
        registry.set_text(&key, "", &description)?;
        registry.set_text(&key, "FriendlyTypeName", &description)?;
        registry.set_text(&format!(r"{key}\DefaultIcon"), "", &icon(gui, t))?;
        registry.set_text(&format!(r"{key}\shell\open"), "FriendlyAppName", program)?;
        let command = format!("\"{}\" \"%1\"", gui.display());
        registry.set_text(&format!(r"{key}\shell\open\command"), "", &command)?;

        let handler = format!(r"{key}\ShellEx\{PREVIEW_HANDLER}");
        if preview {
            registry.set_text(&handler, "", PREVIEW_CLASS)?;
        } else if registry.text(&handler, "").as_deref() == Some(PREVIEW_CLASS) {
            registry.remove_key(&handler)?;
            registry.remove_if_empty(&format!(r"{key}\ShellEx"))?;
        }
        for extension in t.last_extensions() {
            let key = extension_key(extension);
            let name = format!(".{extension}");
            registry.set_text(&format!(r"{key}\OpenWithProgids"), &class, "")?;
            registry.set_text(LISTED, &name, &class)?;
            let before = registry.text(&key, "");
            if take && before.as_deref() != Some(&class) {
                // First of all, so that it is not lost if this is interrupted.
                if !before.as_deref().is_some_and(is_ours) {
                    registry.set_text(PREVIOUS, &name, &before.unwrap_or_default())?;
                }
                registry.set_text(&key, "", &class)?;
            }
        }
    }
    registry.set_text(APPLICATIONS, APPLICATION, CAPABILITIES)
}

/// The picture of files of a type. The installer may bring one for each type, or
/// one for all of them.
fn icon(gui: &Path, t: &FileType) -> String {
    let folder = gui.with_file_name("icons");
    let names = t.icon().into_iter().chain(["archive"]);
    let mut files = names.map(|name| folder.join(format!("{name}.ico")));
    let file = files.find(|file| file.is_file());
    file.map_or_else(
        || super::program_icon(gui),
        |file| file.display().to_string(),
    )
}

/// Gives all types but these back to the programs that had them before. Looks at
/// everything that is registered, because older versions may have had more types.
fn give_up_others(registry: &dyn Registry, kept: &[&FileType]) -> Result<()> {
    let extensions: BTreeSet<&str> = kept.iter().flat_map(|t| t.last_extensions()).collect();
    let classes: BTreeSet<String> = kept.iter().filter_map(|t| class(t)).collect();
    let registered = registry.keys(CLASSES);
    let is_other = |name: &&String| {
        let extension = name.strip_prefix('.').map(str::to_lowercase);
        extension.is_some_and(|extension| !extensions.contains(extension.as_str()))
    };
    let others = registered.iter().filter(is_other);
    // The previous programs are remembered until all types have been given back.
    crate::attempt_all(others.map(|name| give_up(registry, name)))?;
    for name in registry.values(LISTED) {
        if !extensions.contains(name.trim_start_matches('.').to_lowercase().as_str()) {
            registry.remove_value(LISTED, &name)?;
        }
    }
    for class in registered
        .iter()
        .filter(|name| is_ours(name) && !classes.contains(*name))
    {
        registry.remove_key(&format!(r"{CLASSES}\{class}"))?;
    }
    if kept.is_empty() {
        registry.remove_value(APPLICATIONS, APPLICATION)?;
        registry.remove_if_empty(APPLICATIONS)?;
        registry.remove_key(CAPABILITIES)?;
        registry.remove_key(PREVIOUS)?;
        registry.remove_key(UNREGISTERED)?;
        registry.remove_if_empty(r"Software\Classes\Applications")?;
        registry.remove_value(OWN_KEY, super::PROGRAM)?;
    }
    Ok(())
}

/// `name` is an extension with its dot.
fn give_up(registry: &dyn Registry, name: &str) -> Result<()> {
    let key = format!(r"{CLASSES}\{name}");
    let list = format!(r"{key}\OpenWithProgids");
    // After an interruption, it may be that only empty keys are left.
    let mut found = registry.text(LISTED, name).is_some();
    for class in registry.values(&list).iter().filter(|class| is_ours(class)) {
        registry.remove_value(&list, class)?;
        found = true;
    }
    if registry.text(&key, "").is_some_and(|class| is_ours(&class)) {
        // The previous program may be gone as well.
        let previous = registry
            .text(PREVIOUS, name)
            .filter(|class| registry.class_exists(class));
        match previous {
            Some(class) => registry.set_text(&key, "", &class)?,
            None => registry.remove_value(&key, "")?,
        }
        found = true;
    }
    if found {
        registry.remove_if_empty(&list)?;
        registry.remove_if_empty(&key)?;
    }
    registry.remove_value(PREVIOUS, name)
}

pub fn remove(registry: &dyn Registry) -> Result<()> {
    give_up_others(registry, &[])
}
