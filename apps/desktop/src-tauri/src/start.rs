//! What the program was started for, and how a second start tells the first one.
//!
//! A second process leaves its request in a private folder and wakes the first one.
//! This preserves non-Unicode paths and Windows menu arguments supplied via COM.
//! macOS starts a program only once and tells it about files itself.

#![cfg_attr(target_os = "macos", allow(dead_code))]

use std::{
    env,
    ffi::OsString,
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use babydeer_app::{CONFIG_DIR_VARIABLE, paths};
use babydeer_platform::menu_call;
use serde::{Deserialize, Serialize};

/// Nobody wants to see today what could not be opened yesterday.
const FORGOTTEN: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Start {
    /// Without the name of the program.
    pub arguments: Vec<OsString>,
    /// Where relative paths begin.
    pub folder: PathBuf,
}

/// The same as text that leads back to the names.
#[derive(Serialize, Deserialize)]
struct Written {
    arguments: Vec<String>,
    folder: String,
}

impl Start {
    /// To be called before anything else, because the menu of Windows passes on the
    /// selected files with COM, which must not be in use yet.
    pub fn of_this_process() -> Self {
        let arguments: Vec<OsString> = env::args_os().skip(1).collect();
        let folder = env::current_dir().ok();
        #[cfg(target_os = "linux")]
        let folder = crate::image::original_folder().or(folder);
        Start {
            arguments: match menu_call(arguments.iter().cloned()) {
                Some(Ok(call)) => {
                    let command = call.command.arguments().into_iter().map(OsString::from);
                    let paths = call.paths.into_iter().map(PathBuf::into_os_string);
                    command.chain(paths).collect()
                }
                _ => arguments,
            },
            folder: folder.unwrap_or_default(),
        }
    }

    /// Whether an entry of the menu in the file manager was clicked.
    pub fn is_from_menu(&self) -> bool {
        menu_call(self.arguments.iter().cloned()).is_some()
    }

    /// Leave it for the first process. It removes the file to claim the request.
    pub fn leave_in(&self, folder: &Path) -> std::io::Result<PathBuf> {
        let text = |argument: &OsString| paths::to_text(Path::new(argument));
        let written = Written {
            arguments: self.arguments.iter().map(text).collect(),
            folder: paths::to_text(&self.folder),
        };
        create_private(folder)?;
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let time = now.unwrap_or_default().as_nanos();
        let file = folder.join(format!("{time:020}-{}.json", std::process::id()));
        let unfinished = file.with_extension("tmp");
        fs::write(&unfinished, serde_json::to_vec(&written)?)?;
        fs::rename(&unfinished, &file)?;
        Ok(file)
    }

    /// Everything other processes have left, in the order of their starts.
    pub fn take_from(folder: &Path) -> Vec<Start> {
        let files = fs::read_dir(folder).into_iter().flatten().flatten();
        let mut files: Vec<PathBuf> = files.map(|file| file.path()).collect();
        files.sort();
        files.iter().filter_map(|file| take(file)).collect()
    }
}

fn take(file: &Path) -> Option<Start> {
    let age = fs::metadata(file).and_then(|data| data.modified()).ok()?;
    let is_old = age.elapsed().is_ok_and(|age| age > FORGOTTEN);
    if file.extension().is_none_or(|e| e != "json") {
        if is_old {
            let _ = fs::remove_file(file);
        }
        return None;
    }
    let text = fs::read(file).ok()?;
    // Only one can delete it, and that one does what it says.
    fs::remove_file(file).ok()?;
    let written: Written = serde_json::from_slice(&text).ok().filter(|_| !is_old)?;
    let argument = |text: &String| paths::from_text(text).into_os_string();
    Some(Start {
        arguments: written.arguments.iter().map(argument).collect(),
        folder: paths::from_text(&written.folder),
    })
}

/// What is added to the name by which the first process is found. Settings in a folder of their
/// own belong to a program of its own: another one would open the files with other settings,
/// and does not even look into this folder.
pub fn own_name() -> Option<String> {
    let folder = env::var_os(CONFIG_DIR_VARIABLE).filter(|folder| !folder.is_empty())?;
    let folder = std::path::absolute(&folder).unwrap_or_else(|_| folder.into());
    let mut hasher = DefaultHasher::new();
    folder.hash(&mut hasher);
    // D-Bus wants a letter at the beginning of every part.
    Some(format!(".c{:016x}", hasher.finish()))
}

fn create_private(folder: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.recursive(true).create(folder)
}

/// Starts another program instead of this one if that is what was wanted, or this one
/// again with a better environment. Changing the environment of a running process is not
/// safe, replacing the process is.
#[cfg(target_os = "linux")]
pub fn replace_if_needed() {
    use std::{os::unix::process::CommandExt, process::Command};

    use crate::image;

    // The AppImage is also the command if it is started under that name.
    let name = env::var_os("ARGV0").unwrap_or_default();
    if let Some(content) = image::content()
        && Path::new(&name).file_name() == Some("babydeer".as_ref())
    {
        let mut command = Command::new(content.join("usr/bin/babydeer"));
        command.args(env::args_os().skip(1));
        image::clean_environment(&mut command);
        if let Some(folder) = image::original_folder() {
            command.current_dir(folder);
        }
        let error = command.exec();
        eprintln!("cannot start the command: {error}");
        std::process::exit(1);
    }

    // With the driver of NVIDIA, windows of WebKitGTK stay empty otherwise.
    const RENDERER: &str = "WEBKIT_DISABLE_DMABUF_RENDERER";
    if env::var_os(RENDERER).is_none()
        && Path::new("/proc/driver/nvidia/version").exists()
        && let Ok(program) = env::current_exe()
    {
        let mut command = Command::new(program);
        let error = command
            .args(env::args_os().skip(1))
            .env(RENDERER, "1")
            .exec();
        eprintln!("cannot start again: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(arguments: &[&str]) -> Start {
        Start {
            arguments: arguments.iter().map(OsString::from).collect(),
            folder: "/home/mina".into(),
        }
    }

    #[test]
    fn the_first_process_gets_every_start_once() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path().join("starts");
        let starts = [
            start(&["a b.zip", "한글.egg"]),
            start(&["--shell-verb", "open"]),
        ];
        for start in &starts {
            start.leave_in(&folder).unwrap();
        }
        assert_eq!(Start::take_from(&folder), starts);
        assert_eq!(Start::take_from(&folder), []);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn names_that_are_not_unicode_arrive() {
        use std::os::unix::ffi::OsStringExt;
        let folder = tempfile::tempdir().unwrap();
        let start = Start {
            arguments: vec![OsString::from_vec(b"\xb0\xa1.zip".to_vec())],
            folder: "/".into(),
        };
        start.leave_in(folder.path()).unwrap();
        assert_eq!(Start::take_from(folder.path()), [start]);
    }

    #[test]
    fn old_starts_are_forgotten() {
        let folder = tempfile::tempdir().unwrap();
        let file = start(&["a.zip"]).leave_in(folder.path()).unwrap();
        let yesterday = SystemTime::now() - Duration::from_secs(24 * 60 * 60);
        let opened = fs::File::options().write(true).open(&file).unwrap();
        opened.set_modified(yesterday).unwrap();
        drop(opened);
        assert_eq!(Start::take_from(folder.path()), []);
        assert!(!file.exists());
    }
}
