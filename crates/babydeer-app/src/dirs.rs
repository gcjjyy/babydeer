//! Where Baby Deer keeps its own files.

use std::{
    env,
    path::{Path, PathBuf},
};

/// Puts everything into one folder, for portable installations and tests.
pub const CONFIG_DIR_VARIABLE: &str = "BABYDEER_CONFIG_DIR";

/// Folders for files of the program itself. They are created when something is
/// written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dirs {
    /// `config.json`, meant to be read and copied by people.
    pub config: PathBuf,
    /// What the program remembers by itself.
    pub state: PathBuf,
    /// Files that are only needed while the program runs.
    pub cache: PathBuf,
}

impl Dirs {
    /// The usual places of this system, or the folder named by
    /// [`CONFIG_DIR_VARIABLE`]. `None` if there is no home folder.
    pub fn system() -> Option<Dirs> {
        if let Some(dir) = env::var_os(CONFIG_DIR_VARIABLE).filter(|d| !d.is_empty()) {
            return Some(Dirs::in_folder(dir));
        }
        #[cfg(windows)]
        {
            let config = absolute("APPDATA")?.join("BabyDeer");
            let state =
                absolute("LOCALAPPDATA").map_or_else(|| config.clone(), |d| d.join("BabyDeer"));
            let cache = state.join("Cache");
            Some(Dirs {
                config,
                state,
                cache,
            })
        }
        #[cfg(target_os = "macos")]
        {
            let library = home()?.join("Library");
            Some(Dirs {
                cache: library.join("Caches/BabyDeer"),
                ..Dirs::in_folder(library.join("Application Support/BabyDeer"))
            })
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let below_home = |path: &str| home().map(|home| home.join(path));
            let config = absolute("XDG_CONFIG_HOME").or_else(|| below_home(".config"))?;
            let state = absolute("XDG_STATE_HOME").or_else(|| below_home(".local/state"))?;
            let cache = absolute("XDG_CACHE_HOME").or_else(|| below_home(".cache"))?;
            Some(Dirs {
                config: config.join("babydeer"),
                state: state.join("babydeer"),
                cache: cache.join("babydeer"),
            })
        }
    }

    pub fn in_folder(folder: impl AsRef<Path>) -> Dirs {
        Dirs {
            config: folder.as_ref().to_path_buf(),
            state: folder.as_ref().to_path_buf(),
            cache: folder.as_ref().join("cache"),
        }
    }
}

/// The user's home folder.
pub(crate) fn home() -> Option<PathBuf> {
    env::home_dir().filter(|p| p.is_absolute())
}

/// Relative paths in such variables are to be ignored, says the XDG standard.
#[cfg(not(target_os = "macos"))]
fn absolute(variable: &str) -> Option<PathBuf> {
    env::var_os(variable)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}
