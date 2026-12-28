//! What desktops of Linux and macOS have in common: files in the home folder.

pub mod files;
pub mod terminal;

use std::{env, path::PathBuf};

use babydeer_core::{Error, Result};

/// The user this process works for.
#[derive(Debug, Clone)]
pub struct User {
    pub home: PathBuf,
    /// `$PATH`
    pub path: Vec<PathBuf>,
    /// The login shell.
    pub shell: Option<PathBuf>,
}

impl User {
    pub fn of_this_process() -> Result<Self> {
        // With `sudo`, files in the home folder would belong to the administrator,
        // or everything would happen in the wrong home folder.
        if rustix::process::geteuid().is_root() && env::var_os("SUDO_UID").is_some() {
            let message = "this is about a single user and does not work with sudo";
            return Err(Error::unsupported_operation(message));
        }
        let home = env::home_dir().filter(|home| home.is_absolute());
        let home = home.ok_or_else(|| Error::unsupported_operation("there is no home folder"))?;
        let path = env::var_os("PATH").unwrap_or_default();
        let shell = env::var_os("SHELL").map(PathBuf::from);
        Ok(User {
            home,
            path: env::split_paths(&path)
                .filter(|p| p.is_absolute())
                .collect(),
            shell: shell.filter(|shell| shell.is_absolute()),
        })
    }

    /// Nothing outside of the folder.
    #[cfg(test)]
    pub fn for_tests(folder: &std::path::Path) -> Self {
        User {
            home: folder.join("home"),
            path: vec![folder.join("usr/bin")],
            shell: None,
        }
    }

    /// A program in the search path.
    pub fn program(&self, name: &str) -> Option<PathBuf> {
        let mut programs = self.path.iter().map(|folder| folder.join(name));
        programs.find(|program| program.is_file())
    }
}
