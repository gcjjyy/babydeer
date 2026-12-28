//! What is different if the program comes as an AppImage: a file that puts itself into a
//! folder when it is started, and starts the program there with libraries of its own.

use std::{
    env,
    ffi::{OsStr, OsString},
    fs,
    os::unix::process::parent_id,
    path::{Path, PathBuf},
    process::Command,
};

/// Where the content of the AppImage is.
pub fn content() -> Option<PathBuf> {
    env::var_os("APPDIR").map(PathBuf::from)
}

/// The folder the user was in, which has changed since.
pub fn original_folder() -> Option<PathBuf> {
    content()?;
    let known = env::var_os("OWD").map(PathBuf::from);
    // Without FUSE, the file waits for the program to end, and has never left that folder.
    known.or_else(|| fs::read_link(format!("/proc/{}/cwd", parent_id())).ok())
}

/// Other programs must not get the libraries of the AppImage, with which most of them do
/// not even start.
pub fn clean_environment(command: &mut Command) {
    /// Only for the program itself, although there is no path in them.
    const OWN: [&str; 4] = [
        "ARGV0",
        "GDK_BACKEND",
        "GTK_THEME",
        "PYTHONDONTWRITEBYTECODE",
    ];
    let Some(content) = content() else { return };
    for name in OWN {
        command.env_remove(name);
    }
    for (name, value) in env::vars_os() {
        // These say where the AppImage is, and do no harm.
        if name == "APPDIR" || name == "APPIMAGE" || name == "OWD" {
            continue;
        }
        match without(&value, &content) {
            Cleaned::Same => {}
            Cleaned::Changed(rest) => drop(command.env(&name, rest)),
            Cleaned::Empty => drop(command.env_remove(&name)),
        }
    }
}

#[derive(Debug, PartialEq)]
enum Cleaned {
    Same,
    Changed(OsString),
    Empty,
}

/// A value without the paths that lead into `folder`.
fn without(value: &OsStr, folder: &Path) -> Cleaned {
    let mut paths: Vec<PathBuf> = env::split_paths(value).collect();
    if !paths.iter().any(|path| path.starts_with(folder)) {
        return Cleaned::Same;
    }
    paths.retain(|path| !path.as_os_str().is_empty() && !path.starts_with(folder));
    match env::join_paths(paths) {
        Ok(rest) if !rest.is_empty() => Cleaned::Changed(rest),
        _ => Cleaned::Empty,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_into_the_image_are_left_out() {
        let clean = |value: &str| without(OsStr::new(value), Path::new("/tmp/.mount_abc"));
        assert_eq!(
            clean("/tmp/.mount_abc/usr/lib:/usr/lib::/tmp/.mount_abcd"),
            Cleaned::Changed("/usr/lib:/tmp/.mount_abcd".into())
        );
        assert_eq!(clean("/tmp/.mount_abc//usr/lib:"), Cleaned::Empty);
        assert_eq!(clean("ko_KR.UTF-8"), Cleaned::Same);
        assert_eq!(clean("/usr/bin::/bin"), Cleaned::Same);
    }
}
