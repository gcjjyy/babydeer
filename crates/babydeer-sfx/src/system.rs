//! What every system has its own way for.

#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub use self::windows::*;

#[cfg(not(windows))]
mod other {
    use std::{env, path::PathBuf};

    use babydeer_sfx::KnownFolder;

    use crate::texts::Texts;

    pub fn prepare() {}

    pub fn known_folder(folder: KnownFolder) -> Option<PathBuf> {
        (folder == KnownFolder::Temp).then(env::temp_dir)
    }

    pub fn language() -> String {
        env::var("LANG").unwrap_or_default()
    }

    pub fn print_error(text: &str) {
        eprintln!("{text}");
    }

    pub fn show(_: &Texts, title: &str, text: &str) {
        eprintln!("{title}\n\n{text}");
    }
}

#[cfg(not(windows))]
pub use other::*;
