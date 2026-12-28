//! Which app opens a file. An app declares the types it knows in its `Info.plist`,
//! see `resources/README.md`. macOS then opens those with it that no other app
//! knows. For all others, the user is asked, since macOS 26.4 once for each type.
//! <https://developer.apple.com/documentation/appkit/nsworkspace>
//!
//! macOS does not remember who opened a type before. So the types that were chosen
//! are kept in a file, with the app that had them:
//!
//! ```text
//! egg
//! zip<tab>/System/Library/CoreServices/Applications/Archive Utility.app
//! ```

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use babydeer_core::Result;

use super::mac::Mac;
use crate::{
    table::{Choice, FileType, System, choices},
    types::Association,
    unix::{User, files},
};

/// The types of the user, and the apps that opened them before.
#[derive(Debug)]
struct Chosen {
    path: PathBuf,
    types: BTreeMap<String, Option<PathBuf>>,
}

impl Chosen {
    fn read(user: &User) -> Result<Self> {
        let path = super::own_folder(user).join("file-types");
        let text = files::read(&path)?.unwrap_or_default();
        let lines = text.lines().filter(|line| !line.is_empty());
        let types = lines.map(|line| match line.split_once('\t') {
            Some((extension, app)) => (extension.to_owned(), Some(app.into())),
            None => (line.to_owned(), None),
        });
        let types = types.collect();
        Ok(Chosen { path, types })
    }

    fn write(&self) -> Result<()> {
        if self.types.is_empty() {
            files::remove(&self.path)?;
            super::remove_if_empty(self.path.parent());
            return Ok(());
        }
        let line = |(extension, app): (&String, &Option<PathBuf>)| match app {
            Some(app) => format!("{extension}\t{}\n", app.display()),
            None => format!("{extension}\n"),
        };
        let text: String = self.types.iter().map(line).collect();
        files::write(&self.path, &text, false).map(drop)
    }
}

fn is_opened_by(mac: &dyn Mac, app: &Path, extension: &str) -> bool {
    let found = mac.app_for(extension);
    found.is_some_and(|found| mac.is_same_app(&found, app))
}

fn others_for(mac: &dyn Mac, app: &Path, extension: &str) -> impl Iterator<Item = PathBuf> {
    let apps = mac.apps_for(extension).into_iter();
    apps.filter(|other| !mac.is_same_app(other, app))
}

/// A type that no other app knows is only ours if it was chosen, although macOS
/// opens it with Baby Deer in any case. Otherwise nobody could give it up.
pub fn state(mac: &dyn Mac, user: &User, app: &Path) -> Vec<Association> {
    let chosen = Chosen::read(user)
        .map(|chosen| chosen.types)
        .unwrap_or_default();
    let describe = |types: Choice| {
        let extensions = || types.iter().flat_map(FileType::last_extensions);
        let is_ours = |extension: &str| {
            is_opened_by(mac, app, extension)
                && (chosen.contains_key(extension)
                    || others_for(mac, app, extension).next().is_some())
        };
        let other = |extension: &str| {
            let found = mac.app_for(extension)?;
            (!mac.is_same_app(&found, app)).then(|| mac.name_of(&found))
        };
        let current = extensions().find_map(other);
        Association::of(types, extensions().all(is_ours), current)
    };
    choices(System::Macos).filter_map(describe).collect()
}

/// Asks for one type after the other, because macOS would show all questions at
/// once, and for no more of them after the first refusal.
pub fn apply(mac: &dyn Mac, user: &User, app: &Path, wanted: &[String]) -> Result<()> {
    let mut chosen = Chosen::read(user)?;
    let types = choices(System::Macos).flatten();
    let (wanted, others): (Vec<&FileType>, Vec<_>) =
        types.partition(|t| wanted.iter().any(|id| id == t.id));
    let mut wanted: Vec<&str> = wanted.iter().flat_map(|t| t.last_extensions()).collect();
    // Those without a question come first, so that a refusal does not concern them.
    wanted.sort_by_key(|extension| !is_opened_by(mac, app, extension));
    for extension in &wanted {
        take(mac, app, extension, &mut chosen)?;
    }
    // An older version may have had more types.
    let mut others: BTreeSet<String> = others
        .iter()
        .flat_map(|t| t.last_extensions())
        .map(str::to_owned)
        .collect();
    others.extend(chosen.types.keys().cloned());
    for extension in others.iter().filter(|e| !wanted.contains(&e.as_str())) {
        give_up(mac, app, extension, &mut chosen)?;
    }
    Ok(())
}

fn take(mac: &dyn Mac, app: &Path, extension: &str, chosen: &mut Chosen) -> Result<()> {
    let is_ours = is_opened_by(mac, app, extension);
    if is_ours && chosen.types.contains_key(extension) {
        return Ok(());
    }
    let before = mac.app_for(extension).filter(|_| !is_ours);
    // First of all, so that it is not lost if this is interrupted.
    chosen.types.insert(extension.to_owned(), before);
    chosen.write()?;
    if is_ours {
        // There is nothing to ask the user about.
        return Ok(());
    }
    mac.set_app_for(extension, app).or_else(|error| {
        chosen.types.remove(extension);
        chosen.write()?;
        Err(error)
    })
}

/// There is no way to have no app for a type. The one that had it before gets it
/// back, or else another one. If there is none, everything stays as it is.
fn give_up(mac: &dyn Mac, app: &Path, extension: &str, chosen: &mut Chosen) -> Result<()> {
    let before = chosen.types.get(extension).cloned().flatten();
    let other = before
        .filter(|app| app.exists())
        .or_else(|| others_for(mac, app, extension).next());
    if let Some(other) = other.filter(|_| is_opened_by(mac, app, extension)) {
        mac.set_app_for(extension, &other)?;
    }
    if chosen.types.remove(extension).is_some() {
        chosen.write()?;
    }
    Ok(())
}

/// Whether the user has chosen any types.
pub fn is_registered(user: &User) -> bool {
    Chosen::read(user).is_ok_and(|chosen| !chosen.types.is_empty())
}

/// Gives the types back to the apps that had them. All others fall to other apps by
/// themselves when Baby Deer is deleted, so there is no need to ask about them.
pub fn remove(mac: &dyn Mac, user: &User) -> Result<()> {
    let mut chosen = Chosen::read(user)?;
    for (extension, before) in chosen.types.clone() {
        let before = before.filter(|before| before.exists());
        let present = mac.app_for(&extension);
        let is_ours = present.is_some_and(|app| mac.is_babydeer(&app));
        if let Some(before) = before.filter(|_| is_ours) {
            mac.set_app_for(&extension, &before)?;
        }
        chosen.types.remove(&extension);
        chosen.write()?;
    }
    Ok(())
}
