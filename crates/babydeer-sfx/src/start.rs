//! Starting the program from the archive, and what is to be done afterwards.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

use babydeer_sfx::Launch;
use tempfile::TempDir;

/// What Windows says if a program needs administrator rights.
#[cfg(windows)]
const ELEVATION_REQUIRED: i32 = 740;

/// A program that is running.
pub enum Started {
    Child(Child),
    #[cfg(windows)]
    Elevated(crate::system::Process),
}

/// Start an extracted file directly, not by a shell, which would look for something to
/// open it with. Its working directory is the folder everything was extracted to.
pub fn start(file: &Path, folder: &Path) -> io::Result<Started> {
    let mut command = match Launch::of(&file.to_string_lossy()) {
        Some(Launch::Program) => Command::new(file),
        Some(Launch::Installer) => {
            let system = env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
            let mut command = Command::new(PathBuf::from(system).join("System32\\msiexec.exe"));
            command.arg("/i").arg(file);
            command
        }
        None => return Err(io::ErrorKind::Unsupported.into()),
    };
    let result = command.current_dir(folder).spawn();
    #[cfg(windows)]
    if let Err(e) = &result
        && e.raw_os_error() == Some(ELEVATION_REQUIRED)
    {
        return crate::system::start_elevated(file, "", folder).map(Started::Elevated);
    }
    result.map(Started::Child)
}

impl Started {
    /// Wait until nobody needs the folder any more, then delete it.
    pub fn wait_and_delete(self, folder: TempDir) {
        // The folder must not go if something goes wrong here.
        let folder = folder.keep();
        match self {
            Started::Child(mut child) => drop(child.wait()),
            #[cfg(windows)]
            Started::Elevated(process) => drop(process.wait()),
        }
        // Installers often start another program and end at once. Windows refuses to
        // rename a folder that has open files in it or that some program works in.
        let mut done = folder.clone().into_os_string();
        done.push(".done");
        let end = Instant::now() + Duration::from_secs(3600);
        while fs::rename(&folder, &done).is_err() {
            if !folder.exists() || Instant::now() > end {
                return;
            }
            thread::sleep(Duration::from_secs(1));
        }
        for _ in 0..10 {
            if fs::remove_dir_all(&done).is_ok() {
                break;
            }
            // A virus scanner may be looking at a file.
            thread::sleep(Duration::from_secs(1));
        }
    }
}
