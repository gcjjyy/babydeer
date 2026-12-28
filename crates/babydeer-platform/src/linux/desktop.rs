//! How the desktop knows Baby Deer: by an entry, an icon and a list of file types.
//!
//! The deb and rpm packages bring all three for everybody. A program that only one
//! user has, such as an AppImage, gets them in the folders of this user.

use std::{
    collections::BTreeSet,
    fs::{self, File},
    path::{Path, PathBuf},
    time::SystemTime,
};

use babydeer_core::{Error, Result, ResultExt as _};

use super::{
    entry::{self, Entry, Installed},
    mark,
    mime::{self, Database},
    places::Places,
};
use crate::{Texts, table::APP_ID, unix::files};

/// Marks XML files. The mark of other files has two hyphens, which are not allowed
/// in a comment.
const XML_MARK: &str = "Added by BabyDeer for this user.";
/// Names of the entry in packages.
const PACKAGED: [&str; 2] = ["babydeer", "BabyDeer"];
const ICON: &str = include_str!("../../../../assets/brand/icon.svg");

/// Where the desktop finds the program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// Name of the entry without `.desktop`.
    pub entry: String,
    pub icon: String,
    /// The entry belongs to a package.
    pub packaged: bool,
}

impl Identity {
    pub fn of(places: &Places, gui: &Path) -> Self {
        let packaged = PACKAGED.into_iter().find_map(|name| {
            let installed = installed(places, &format!("{name}.desktop"))?;
            files::same(&installed.program, gui).then(|| Identity {
                entry: name.to_owned(),
                icon: installed.icon,
                packaged: true,
            })
        });
        packaged.unwrap_or_else(|| Identity {
            entry: APP_ID.to_owned(),
            icon: APP_ID.to_owned(),
            packaged: false,
        })
    }

    /// The name of the entry as it is used in lists.
    pub fn id(&self) -> String {
        format!("{}.desktop", self.entry)
    }
}

/// Whether an entry is one of Baby Deer, no matter of which installation.
pub fn is_ours(id: &str) -> bool {
    let name = id.strip_suffix(".desktop").unwrap_or(id);
    name == APP_ID || PACKAGED.contains(&name)
}

/// The entry with this name that the desktop uses, if its program is there.
pub fn installed(places: &Places, id: &str) -> Option<Installed> {
    places.all_data().find_map(|folder| {
        let text = fs::read(entry_path(&folder.join("applications"), id)?).ok()?;
        Installed::read(&String::from_utf8_lossy(&text), places)
    })
}

/// `kde-foo.desktop` can also be the file `kde/foo.desktop`.
pub fn entry_path(folder: &Path, id: &str) -> Option<PathBuf> {
    let direct = folder.join(id);
    if direct.is_file() {
        return Some(direct);
    }
    let (first, rest) = id.split_once('-')?;
    entry_path(&folder.join(first), rest)
}

fn own_entry(places: &Places) -> PathBuf {
    places
        .data
        .join("applications")
        .join(format!("{APP_ID}.desktop"))
}

fn own_icon(places: &Places) -> PathBuf {
    let folder = places.data.join("icons/hicolor/scalable/apps");
    folder.join(format!("{APP_ID}.svg"))
}

fn own_types(places: &Places) -> PathBuf {
    places
        .data
        .join("mime/packages")
        .join(format!("{APP_ID}.xml"))
}

/// Pictures of types that no theme has, below a folder for data.
pub fn pictures() -> impl Iterator<Item = String> {
    mime::new_types().flat_map(|mime| {
        let name = mime::picture(mime);
        ["scalable", "24x24", "22x22", "16x16"]
            .map(|size| format!("icons/hicolor/{size}/mimetypes/{name}.svg"))
    })
}

fn is_our_picture(path: &Path) -> bool {
    fs::read_to_string(path).is_ok_and(|svg| svg.contains(XML_MARK))
}

/// Copies the pictures from a bundle that has them. Returns whether any is new.
fn install_pictures(places: &Places, bundle: &Path) -> Result<bool> {
    let mut changed = false;
    for name in pictures() {
        let original = bundle.join(&name);
        let svg = fs::read_to_string(&original).at_path(&original)?;
        let path = places.data.join(&name);
        // Another program may have a picture for the same type.
        if is_our_picture(&path) || !path.exists() {
            let svg = format!("{}\n<!-- {XML_MARK} -->\n", svg.trim_end());
            changed |= files::write(&path, &svg, false)?;
        }
    }
    Ok(changed)
}

/// The program our entry was made for, whether it is still there or not.
pub fn registered(places: &Places) -> Option<PathBuf> {
    entry::program(&fs::read_to_string(own_entry(places)).ok()?)
}

/// The types in our entry.
pub fn registered_types(places: &Places) -> BTreeSet<String> {
    let text = fs::read_to_string(own_entry(places)).unwrap_or_default();
    entry::types(&text)
}

/// Adds the program to the desktop, able to open the given types.
///
/// Only the chosen types are in the entry. A desktop without a choice of the user
/// would prefer a new program to an older one for all the others.
pub fn install(places: &Places, gui: &Path, types: &BTreeSet<String>, texts: &Texts) -> Result<()> {
    let program = program_name(gui)?;
    let types: Vec<&str> = types.iter().map(String::as_str).collect();
    let entry = Entry {
        id: APP_ID,
        program,
        icon: APP_ID,
        mime: &types,
        texts: &[("", texts)],
    };
    let text = format!("{}\n{}", mark::MARK, entry.render());
    let mut changed = files::write(&own_entry(places), &text, false)?;
    let mut new_icons = files::write(&own_icon(places), ICON, false)?;
    if !Database::read(places, false).is_complete() {
        let has_all = |bundle: &&PathBuf| pictures().all(|name| bundle.join(name).is_file());
        let bundle = places.own_data.as_ref().filter(has_all);
        if let Some(bundle) = bundle {
            new_icons |= install_pictures(places, bundle)?;
        }
        let package = mime::package(XML_MARK, &[("", texts)], bundle.is_some());
        if files::write(&own_types(places), &package, false)? {
            update_types(places);
            changed = true;
        }
    }
    if new_icons {
        // Desktops notice them by the time of this folder.
        let folder = File::open(places.data.join("icons/hicolor"));
        let _ = folder.and_then(|folder| folder.set_modified(SystemTime::now()));
    }
    if changed {
        update_entries(places);
    }
    Ok(())
}

/// A program in an `Exec` line, as text.
pub fn program_name(program: &Path) -> Result<&str> {
    // Desktop entries cannot start a program with an equals sign in its path, and
    // most programs that read them do not understand an escaped percent sign.
    let usable = |path: &&str| !path.contains(|c: char| matches!(c, '%' | '=') || c.is_control());
    program.to_str().filter(usable).ok_or_else(|| {
        let message = "desktops cannot start a program from a folder with this name";
        Error::unsupported_operation(message).with_path(program)
    })
}

/// Removes entry, icon and types of this user.
pub fn remove(places: &Places) -> Result<()> {
    let entry = files::remove(&own_entry(places))?;
    files::remove(&own_icon(places))?;
    let pictures = pictures().map(|name| places.data.join(name));
    for picture in pictures.filter(|path| is_our_picture(path)) {
        files::remove(&picture)?;
        places.remove_empty(picture.parent().unwrap_or(&picture));
    }
    let types = files::remove(&own_types(places))?;
    if types {
        update_types(places);
    }
    if entry || types {
        update_entries(places);
    }
    clean(places);
    Ok(())
}

/// The database of types that every desktop reads.
fn update_types(places: &Places) {
    places.run(
        "update-mime-database",
        &[places.data.join("mime").as_os_str()],
    );
}

/// The list of programs by type, `mimeinfo.cache`.
fn update_entries(places: &Places) {
    let folder = places.data.join("applications");
    places.run(
        "update-desktop-database",
        &["-q".as_ref(), folder.as_os_str()],
    );
}

/// Removes what the tools leave behind if nothing else is there.
fn clean(places: &Places) {
    let mime = places.data.join("mime");
    let mut packages = fs::read_dir(mime.join("packages")).into_iter().flatten();
    if packages.next().is_none() {
        for cache in [
            "XMLnamespaces",
            "aliases",
            "generic-icons",
            "globs",
            "globs2",
            "icons",
            "magic",
            "mime.cache",
            "subclasses",
            "treemagic",
            "types",
            "version",
        ] {
            let _ = files::remove(&mime.join(cache));
        }
    }
    // Folders for the types that were removed. Only empty ones can go.
    for folder in files::entries(&mime) {
        let _ = fs::remove_dir(folder);
    }
    let applications = places.data.join("applications");
    let cache = applications.join("mimeinfo.cache");
    if fs::read_to_string(&cache).is_ok_and(|text| text.trim() == "[MIME Cache]") {
        let _ = files::remove(&cache);
    }
    for folder in [
        mime,
        applications,
        places.data.join("icons/hicolor/scalable/apps"),
    ] {
        places.remove_empty(&folder);
    }
}
