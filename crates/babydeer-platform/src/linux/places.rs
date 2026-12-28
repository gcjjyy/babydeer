//! Where desktops look for things.
//! <https://specifications.freedesktop.org/basedir-spec/latest/>

use std::{
    env,
    ffi::{OsStr, OsString},
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use babydeer_core::{Error, Result};

use crate::unix::User;

/// Folders of the user and of the system, and what else the environment tells.
#[derive(Debug, Clone)]
pub struct Places {
    pub user: User,
    /// `$XDG_DATA_HOME`, usually `~/.local/share`.
    pub data: PathBuf,
    /// `$XDG_CONFIG_HOME`, usually `~/.config`.
    pub config: PathBuf,
    /// The same folders of the system, the most important one first.
    pub data_dirs: Vec<PathBuf>,
    pub config_dirs: Vec<PathBuf>,
    /// The folder `share` an AppImage brings along.
    pub own_data: Option<PathBuf>,
    /// Names of the desktop in lower case, e.g. `["ubuntu", "gnome"]`.
    pub desktops: Vec<String>,
}

impl Places {
    pub fn of_this_process() -> Result<Self> {
        // These hide the folders desktops look into.
        if Path::new("/.flatpak-info").exists() || env::var_os("SNAP").is_some() {
            let message = "a program in a sandbox cannot be integrated into the desktop";
            return Err(Error::unsupported_operation(message));
        }
        Ok(Self::new(User::of_this_process()?, |name| {
            env::var_os(name)
        }))
    }

    fn new(user: User, variable: impl Fn(&str) -> Option<OsString>) -> Self {
        // The standard says that relative paths in these variables are to be ignored.
        let list = |name: &str, default: &str| -> Vec<PathBuf> {
            let value = variable(name).filter(|value| !value.is_empty());
            let value = value.unwrap_or_else(|| default.into());
            env::split_paths(&value)
                .filter(|p| p.is_absolute())
                .collect()
        };
        let folder = |name: &str, default: &str| {
            let path = variable(name)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute());
            path.unwrap_or_else(|| user.home.join(default))
        };
        let own_data = |exe: PathBuf| Some(exe.parent()?.with_file_name("share"));
        let desktops = variable("XDG_CURRENT_DESKTOP").unwrap_or_default();
        let desktops = desktops.to_string_lossy().to_lowercase();
        Places {
            data: folder("XDG_DATA_HOME", ".local/share"),
            config: folder("XDG_CONFIG_HOME", ".config"),
            data_dirs: list("XDG_DATA_DIRS", "/usr/local/share:/usr/share"),
            config_dirs: list("XDG_CONFIG_DIRS", "/etc/xdg"),
            own_data: env::current_exe().ok().and_then(own_data),
            desktops: desktops
                .split(':')
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .collect(),
            user,
        }
    }

    /// Nothing outside of the folder, no programs, no desktop.
    #[cfg(test)]
    pub fn for_tests(folder: &Path) -> Self {
        let user = User::for_tests(folder);
        Places {
            data: user.home.join(".local/share"),
            config: user.home.join(".config"),
            data_dirs: vec![folder.join("usr/share")],
            config_dirs: vec![folder.join("etc/xdg")],
            own_data: Some(folder.join("mounted/usr/share")),
            desktops: Vec::new(),
            user,
        }
    }

    /// Runs a helper of the desktop. A missing one is no error: then there is also
    /// nothing that would read its results.
    pub fn run(&self, program: &str, arguments: &[&OsStr]) {
        if let Some(program) = self.user.program(program) {
            let _ = Command::new(program)
                .args(arguments)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }

    /// All folders with data, the user's first.
    pub fn all_data(&self) -> impl Iterator<Item = &Path> {
        let system = self.data_dirs.iter().map(PathBuf::as_path);
        std::iter::once(self.data.as_path()).chain(system)
    }

    /// Removes a folder and those above it while they are empty, but none of the
    /// folders everybody shares.
    pub fn remove_empty(&self, folder: &Path) {
        for folder in folder.ancestors() {
            let inside = |shared: &Path| folder != shared && folder.starts_with(shared);
            if !(inside(&self.data) || inside(&self.config)) || fs::remove_dir(folder).is_err() {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_folders_are_ignored() {
        let user = User {
            home: "/home/a".into(),
            ..User::for_tests(Path::new("/"))
        };
        let places = Places::new(user, |name| match name {
            "XDG_DATA_HOME" => Some("data".into()),
            "XDG_CONFIG_HOME" => Some("/c".into()),
            "XDG_DATA_DIRS" => Some("x:/y".into()),
            "XDG_CONFIG_DIRS" => Some("".into()),
            "XDG_CURRENT_DESKTOP" => Some("ubuntu:GNOME".into()),
            _ => None,
        });
        assert_eq!(places.data, Path::new("/home/a/.local/share"));
        assert_eq!(places.config, Path::new("/c"));
        assert_eq!(places.data_dirs, [Path::new("/y")]);
        assert_eq!(places.config_dirs, [Path::new("/etc/xdg")]);
        assert_eq!(places.desktops, ["ubuntu", "gnome"]);
    }
}
