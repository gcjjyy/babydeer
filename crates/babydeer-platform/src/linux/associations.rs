//! Which program opens an archive, by the rules all desktops follow:
//! <https://specifications.freedesktop.org/mime-apps-spec/latest/>

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use babydeer_core::Result;

use super::{
    desktop::{self, Identity},
    mime::Database,
    mimeapps::{ADDED, AppsList, CACHE, DEFAULT, REMOVED},
    places::Places,
};
use crate::{
    Texts,
    table::{Choice, FileType, System, choices},
    types::Association,
    unix::files,
};

/// Everything that decides about the program for a file.
struct Rules {
    database: Database,
    /// The most important one first.
    lists: Vec<List>,
}

/// A list with the rights its place gives it.
struct List {
    content: AppsList,
    /// Lists for a single desktop, and those with the old name, only choose among the
    /// programs others have added.
    can_add: bool,
    /// Folders whose entries take the place of those with the same name next to the
    /// list.
    above: Vec<PathBuf>,
}

impl Rules {
    fn read(places: &Places) -> Self {
        let mut names: Vec<(String, bool)> = Vec::new();
        let desktops = places.desktops.iter();
        names.extend(desktops.map(|desktop| (format!("{desktop}-mimeapps.list"), false)));
        names.push(("mimeapps.list".to_owned(), true));
        let mut lists = Vec::new();
        let mut read = |folder: &Path, names: &[(String, bool)], above: &[PathBuf]| {
            for (name, can_add) in names {
                if let Some(text) = files::read_any(&folder.join(name)).ok().flatten() {
                    lists.push(List {
                        content: AppsList::parse(&text),
                        can_add: *can_add,
                        above: above.to_vec(),
                    });
                }
            }
        };
        for folder in std::iter::once(&places.config).chain(&places.config_dirs) {
            read(folder, &names, &[]);
        }
        // An old name of the list, and the programs that know a type by themselves.
        names.push(("defaults.list".to_owned(), false));
        names.push(("mimeinfo.cache".to_owned(), true));
        let mut above = Vec::new();
        for folder in places.all_data() {
            let folder = folder.join("applications");
            read(&folder, &names, &above);
            above.push(folder);
        }
        Rules {
            database: Database::read(places, true),
            lists,
        }
    }

    /// The first entry for a type that `accept` takes, in the order in which
    /// desktops look for a program.
    fn opener<T>(&self, mime: &str, accept: impl Fn(&str) -> Option<T>) -> Option<T> {
        let mut removed: Vec<&str> = Vec::new();
        let mut types = self.database.with_parents(mime).into_iter();
        types.find_map(|mime| {
            let chosen = self.lists.iter();
            let chosen = chosen.flat_map(|list| list.content.get(DEFAULT, mime));
            let mut candidates: Vec<&str> = chosen.collect();
            for list in self.lists.iter().filter(|list| list.can_add) {
                let is_valid = |id: &&str| {
                    let mut above = list.above.iter();
                    !above.any(|folder| desktop::entry_path(folder, id).is_some())
                };
                for group in [ADDED, CACHE] {
                    let known = list.content.get(group, mime).into_iter();
                    let known = known.filter(|id| !removed.contains(id) && is_valid(id));
                    candidates.extend(known);
                }
                let others = list.content.get(REMOVED, mime).into_iter();
                removed.extend(others.filter(|id| !candidates.contains(id) && is_valid(id)));
            }
            candidates.into_iter().find_map(&accept)
        })
    }

    /// What this system calls the extensions of a type. The first name in the table
    /// is that of a system which has our own list of types.
    fn names<'a>(&'a self, t: &FileType) -> BTreeSet<&'a str> {
        let usual = t.mime().next();
        let names = t
            .extensions()
            .filter_map(|e| self.database.type_of(e).or(usual));
        names.collect()
    }
}

/// The present program for each type.
pub fn state(places: &Places, gui: &Path) -> Vec<Association> {
    let rules = Rules::read(places);
    let describe = |types: Choice| {
        let mut ours = true;
        let mut current = None;
        for name in types.iter().flat_map(|t| rules.names(t)) {
            let opener = rules.opener(name, |id| desktop::installed(places, id));
            if opener
                .as_ref()
                .is_none_or(|o| !files::same(&o.program, gui))
            {
                ours = false;
                current = current.or(opener.map(|o| o.name));
            }
        }
        Association::of(types, ours, current)
    };
    choices(System::Linux).filter_map(describe).collect()
}

/// What this user has chosen for any installation of Baby Deer, also for one that is
/// not there any more.
#[derive(Debug)]
pub struct Registered {
    /// The program that opens the files. It is empty if nobody knows it any more.
    pub program: PathBuf,
    /// Types with all their names.
    choices: Vec<Choice>,
}

pub fn registered(places: &Places) -> Option<Registered> {
    let text = files::read_any(&list(places)).ok().flatten();
    let list = AppsList::parse(&text.unwrap_or_default());
    let mut ids = list.programs().filter(|id| desktop::is_ours(id)).peekable();
    let own = desktop::registered(places);
    if own.is_none() && ids.peek().is_none() {
        return None;
    }
    let packaged = ids.find_map(|id| desktop::installed(places, id));
    let program = own.or(packaged.map(|packaged| packaged.program));

    let rules = Rules::read(places);
    let accept = |id: &str| {
        let ours = desktop::is_ours(id);
        (ours || desktop::installed(places, id).is_some()).then_some(ours)
    };
    let chosen = |types: &Choice| {
        let mut names = types.iter().flat_map(|t| rules.names(t));
        // Types that a package assigns to Baby Deer are not the choice of this user.
        names.all(|name| {
            let listed = list.get(DEFAULT, name);
            listed.into_iter().any(desktop::is_ours) && rules.opener(name, accept) == Some(true)
        })
    };
    Some(Registered {
        program: program.unwrap_or_default(),
        choices: choices(System::Linux).filter(chosen).collect(),
    })
}

/// Makes Baby Deer the program for the wanted types, and for no others of the settings.
/// What the user has chosen elsewhere for other types stays.
pub fn apply(places: &Places, gui: &Path, wanted: &[String], texts: &Texts) -> Result<()> {
    let is_wanted = |types: &Choice| types.iter().any(|t| wanted.iter().any(|id| id == t.id));
    let (ours, others): (Vec<Choice>, Vec<Choice>) = choices(System::Linux).partition(is_wanted);
    // Another version may have had more types in its settings.
    let former = desktop::registered_types(places);
    let id = introduce(places, gui, &ours, &BTreeSet::new(), texts)?;
    let database = Database::read(places, true);
    let mut known = names(&database, choices(System::Linux));
    known.extend(former);
    edit(places, |list| {
        list.rename(desktop::is_ours, &id);
        list.retain(|mime, program| program != id || !known.contains(mime));
        choose(list, &names(&database, ours), &id);
    })?;

    // Without another program for a type, desktops use us even if we do not ask for
    // it, because the entry of the package lists all types.
    let rules = Rules::read(places);
    let mut stubborn: BTreeSet<&str> = BTreeSet::new();
    for name in others
        .iter()
        .flat_map(|types| types.iter())
        .flat_map(|t| rules.names(t))
    {
        let opener = rules.opener(name, |id| desktop::installed(places, id));
        if opener.is_some_and(|opener| files::same(&opener.program, gui)) {
            stubborn.insert(name);
        }
    }
    if !stubborn.is_empty() {
        edit(places, |list| {
            for name in stubborn {
                list.put_first(REMOVED, name, &id);
            }
        })?;
    }
    Ok(())
}

/// Registers this program in place of the one that was registered. Everything else in
/// the user's list stays as it is.
pub fn renew(places: &Places, gui: &Path, old: &Registered, texts: &Texts) -> Result<()> {
    let former = desktop::registered_types(places);
    let id = introduce(places, gui, &old.choices, &former, texts)?;
    // This version may know more names of a type.
    let names = names(&Database::read(places, true), old.choices.iter().copied());
    edit(places, |list| {
        list.rename(desktop::is_ours, &id);
        choose(list, &names, &id);
    })
}

/// All names of types on this computer.
fn names(database: &Database, choices: impl IntoIterator<Item = Choice>) -> BTreeSet<String> {
    let types = choices.into_iter().flatten();
    types.flat_map(|t| database.names(t)).collect()
}

/// Makes the program known to the desktop, able to open these types and others.
/// Returns the name of its entry in lists.
fn introduce(
    places: &Places,
    gui: &Path,
    ours: &[Choice],
    others: &BTreeSet<String>,
    texts: &Texts,
) -> Result<String> {
    let identity = Identity::of(places, gui);
    if identity.packaged {
        // An AppImage may have been here before.
        desktop::remove(places)?;
    } else {
        let mut types = names(&Database::read(places, true), ours.iter().copied());
        types.extend(others.iter().cloned());
        desktop::install(places, gui, &types, texts)?;
    }
    Ok(identity.id())
}

/// Puts the program in front of the others, except where it is already in the list.
fn choose(list: &mut AppsList, names: &BTreeSet<String>, id: &str) {
    for name in names {
        if list.get(DEFAULT, name).contains(&id) {
            continue;
        }
        list.put_first(DEFAULT, name, id);
        // KDE does not distinguish between both groups.
        if !list.get(ADDED, name).is_empty() {
            list.put_first(ADDED, name, id);
        }
    }
}

/// Takes Baby Deer out of the user's choices, and with it everything that belongs to
/// an installation for this user alone.
pub fn remove(places: &Places) -> Result<()> {
    crate::attempt_all([
        edit(places, |list| {
            list.retain(|_, program| !desktop::is_ours(program))
        }),
        desktop::remove(places),
    ])
}

/// The file with the user's choices.
fn list(places: &Places) -> PathBuf {
    places.config.join("mimeapps.list")
}

fn edit(places: &Places, change: impl FnOnce(&mut AppsList)) -> Result<()> {
    let path = list(places);
    let before = files::read_any(&path)?;
    let mut list = AppsList::parse(before.as_deref().unwrap_or_default());
    change(&mut list);
    let after = list.render();
    let changed = match before {
        Some(before) if before == after => false,
        None if after.is_empty() => false,
        // A link to an empty file may be wanted, an empty file is not.
        Some(_) if list.is_empty() && !path.is_symlink() => files::remove(&path)?,
        _ => files::write_back(&path, &after)?,
    };
    if changed {
        // KDE has a cache of its own.
        let tools = ["kbuildsycoca6", "kbuildsycoca5"].into_iter();
        if let Some(tool) = tools
            .into_iter()
            .find(|tool| places.user.program(tool).is_some())
        {
            places.run(tool, &[]);
        }
    }
    Ok(())
}
