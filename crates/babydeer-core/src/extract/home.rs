//! The folder everything goes to, and ways to get around in it.

use std::{
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

use super::{
    names::numbered_names,
    sys::{Access, Folder, Kind, MAX_PATH_LEN, path_len},
};
use crate::{
    error::{Error, ErrorCode, Result, ResultExt},
    fsutil::patiently,
    origin::OriginMark,
};

/// The destination, or a folder somewhere below it. It is held open, see
/// [`Folder`].
#[derive(Debug, Clone)]
pub struct Place {
    /// Path below the destination. There is no link in it.
    pub path: PathBuf,
    pub folder: Arc<Folder>,
}

impl Place {
    /// Go into a folder, but not through a link.
    pub fn enter(&self, name: &OsStr) -> io::Result<Option<Place>> {
        let folder = self.folder.enter(name)?;
        Ok(folder.map(|folder| Place {
            path: self.path.join(name),
            folder: Arc::new(folder),
        }))
    }
}

/// The destination. Nothing outside of it is ever touched.
#[derive(Debug, Clone)]
pub struct Home {
    /// As the user calls it.
    pub shown: PathBuf,
    /// The same with all links resolved.
    pub real: PathBuf,
    pub top: Place,
}

impl Home {
    pub fn open(shown: &Path) -> Result<Home> {
        let real = fs::canonicalize(or_current(shown)).at_path(shown)?;
        let folder = Folder::open(&real).at_path(shown)?;
        Ok(Home::new(shown.to_path_buf(), real, Arc::new(folder)))
    }

    fn new(shown: PathBuf, real: PathBuf, folder: Arc<Folder>) -> Home {
        let path = PathBuf::new();
        Home {
            shown,
            real,
            top: Place { path, folder },
        }
    }

    /// A folder in this one, to be used as a destination itself.
    pub fn child(&self, name: &str) -> Result<Home> {
        let shown = self.shown.join(name);
        let folder = &self.top.folder;
        let place = match self.top.enter(name.as_ref()).at_path(&shown)? {
            Some(place) => place,
            None => match folder.look(name.as_ref()).at_path(&shown)? {
                Some(found) if found.kind == Kind::Link => self.follow(&self.top, name)?,
                _ => return Err(in_the_way(&shown)),
            },
        };
        let real = self.real.join(&place.path);
        Ok(Home::new(shown, real, place.folder))
    }

    /// Move something into this folder and give it the first of these names that
    /// is not in use.
    pub fn take_first_free(
        &self,
        names: impl Iterator<Item = String>,
        from: &Place,
        item: &str,
    ) -> Result<Option<String>> {
        let folder = &self.top.folder;
        for name in names {
            let taken = folder.take(name.as_ref(), &from.folder, item.as_ref());
            match taken {
                Ok(()) => return Ok(Some(name)),
                Err(_) if matches!(folder.look(name.as_ref()), Ok(Some(_))) => {}
                Err(e) => return Err(Error::from(e).with_path(self.shown.join(name))),
            }
        }
        Ok(None)
    }

    /// The path of something in a folder below, for the user.
    pub fn show(&self, place: &Place, name: impl AsRef<Path>) -> PathBuf {
        self.shown.join(&place.path).join(name)
    }

    /// A folder below this one that is reached without passing any link.
    pub fn find(&self, path: &Path) -> io::Result<Option<Place>> {
        let mut at = self.top.clone();
        for name in path {
            match at.enter(name)? {
                Some(next) => at = next,
                None => return Ok(None),
            }
        }
        Ok(Some(at))
    }

    /// The folder a link leads to. The user may have made the link, or an
    /// archive that was extracted before.
    pub fn follow(&self, place: &Place, name: &str) -> Result<Place> {
        let shown = self.show(place, name);
        let link = self.real.join(&place.path).join(name);
        let target = fs::canonicalize(link).at_path(&shown)?;
        let Ok(inside) = target.strip_prefix(&self.real) else {
            return Err(Error::new(
                ErrorCode::UnsafePath,
                "a link in the destination leads outside of it",
            )
            .with_path(shown));
        };
        // Go there on foot. Whatever has happened to the link in the meantime,
        // this can only end in a folder below the destination.
        let found = self.find(inside).at_path(&shown)?;
        found.ok_or_else(|| in_the_way(&shown))
    }

    /// Refuse paths that other programs could not open or delete.
    pub fn check_length(&self, names: &[String]) -> Result<()> {
        let lengths = names.iter().map(|n| path_len(n.as_ref()) + 1);
        if path_len(&self.real) + lengths.sum::<usize>() > MAX_PATH_LEN {
            return Err(Error::new(
                ErrorCode::NameTooLong,
                "the path would be too long for this system",
            ));
        }
        Ok(())
    }
}

fn or_current(path: &Path) -> &Path {
    if path.as_os_str().is_empty() {
        Path::new(".")
    } else {
        path
    }
}

pub fn in_the_way(path: &Path) -> Error {
    Error::new(
        ErrorCode::AlreadyExists,
        "a file is in the way of a folder with the same name",
    )
    .with_path(path)
}

pub fn no_free_name(folder: &Path) -> Error {
    Error::new(ErrorCode::AlreadyExists, "no free name found").with_path(folder)
}

/// Folders made to have a place to extract to. Unless they are
/// [kept](NewFolders::keep), those that are empty disappear again.
#[derive(Debug, Default)]
pub struct NewFolders {
    made: Vec<PathBuf>,
    origin: Option<OriginMark>,
}

impl NewFolders {
    pub fn new(origin: Option<OriginMark>) -> Self {
        NewFolders {
            made: Vec::new(),
            origin,
        }
    }

    /// Open a folder, making it and those above it if necessary.
    pub fn open(&mut self, path: &Path) -> Result<Home> {
        self.make_all(or_current(path)).at_path(path)?;
        Home::open(path)
    }

    fn make_all(&mut self, path: &Path) -> io::Result<()> {
        match fs::create_dir(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let above = path.parent().filter(|p| !p.as_os_str().is_empty());
                self.make_all(above.ok_or(e)?)?;
                fs::create_dir(path)?;
            }
            Err(_) if path.is_dir() => return Ok(()),
            result => result?,
        }
        self.add(path.to_path_buf());
        Ok(())
    }

    pub fn add(&mut self, path: PathBuf) {
        self.mark(&path);
        self.made.push(path);
    }

    /// Mark a folder while it is still empty. What is put into it decides whether
    /// it is a program on macOS.
    pub fn mark(&self, folder: &Path) {
        if let Some(origin) = &self.origin
            && Folder::CAN_BE_MARKED
        {
            let _ = origin.apply(folder);
        }
    }

    /// The folder of this name in the destination. If it has to be `new`, it
    /// gets a number when there is one already.
    pub fn open_in(&mut self, dest: &Home, name: &str, new: bool) -> Result<Home> {
        for name in numbered_names(name, true) {
            match dest.top.folder.make_folder(name.as_ref(), Access::Usual) {
                Ok(()) => self.add(dest.real.join(&name)),
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => {
                    return Err(Error::from(e).with_path(dest.shown.join(name)));
                }
                Err(_) if new => continue,
                Err(_) => {}
            }
            return dest.child(&name);
        }
        Err(no_free_name(&dest.shown))
    }

    /// Apply an inheritable denial only to an empty, randomly named folder
    /// we just created. Publish it without replacing anything and confirm the
    /// destination is still that same folder before allowing extraction.
    #[cfg(windows)]
    pub fn restricted(&mut self, dest: &Home, name: &str) -> Result<Home> {
        let temporary = crate::fsutil::temp_name();
        let parent = &dest.top.folder;
        parent
            .make_folder(temporary.as_ref(), Access::Usual)
            .at_path(&dest.shown)?;
        let path = dest.real.join(&temporary);
        self.add(path.clone());
        let id = {
            let folder = Folder::open(&path).at_path(&dest.shown)?;
            folder.deny_execution().at_path(&dest.shown)?;
            folder.id()
        };
        let chosen = dest
            .take_first_free(numbered_names(name, true), &dest.top, &temporary)?
            .ok_or_else(|| no_free_name(&dest.shown))?;
        self.made.pop();
        let home = dest.child(&chosen)?;
        if home.top.folder.id() != id {
            return Err(in_the_way(&home.shown));
        }
        self.add(home.real.clone());
        Ok(home)
    }

    /// There is something in them now, or they are what the user wanted.
    pub fn keep(&mut self) {
        self.made.clear();
    }
}

impl Drop for NewFolders {
    fn drop(&mut self) {
        for path in self.made.iter().rev() {
            // Fails if there is anything in it.
            let _ = patiently(|| fs::remove_dir(path));
        }
    }
}
