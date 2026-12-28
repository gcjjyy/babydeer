//! Where the programs are, depending on how Baby Deer was installed.

use std::{
    env,
    path::{Path, PathBuf},
};

use crate::Programs;

const GUI: &str = "babydeer-gui";
const CLI: &str = "babydeer";

impl Programs {
    /// Looks for the programs of the installation this process belongs to.
    ///
    /// | System | Desktop app | Command |
    /// |---|---|---|
    /// | Windows | `Baby Deer\babydeer-gui.exe` | `Baby Deer\bin\babydeer.exe` |
    /// | macOS | `Baby Deer.app/Contents/MacOS/babydeer-gui` | `babydeer` next to it |
    /// | Linux | `/usr/bin/babydeer-gui` | `/usr/bin/babydeer` |
    /// | AppImage | the file itself | the same, started as `babydeer` |
    ///
    /// On Windows the command has a folder of its own, because it is this folder
    /// that becomes part of the search path.
    pub fn find() -> Self {
        let Ok(exe) = env::current_exe() else {
            return Programs::default();
        };
        // A link in `~/.local/bin` leads to the installation. Windows would answer
        // with a path in the form `\\?\C:\`, and it has no such link.
        let exe = match exe.canonicalize() {
            Ok(real) if cfg!(unix) => real,
            _ => exe,
        };
        let variable = |name| env::var_os(name).map(PathBuf::from);
        if cfg!(target_os = "linux")
            && let Some(image) = image(&exe, variable("APPIMAGE"), variable("APPDIR"))
        {
            return Programs {
                gui: Some(image.clone()),
                cli: Some(image),
            };
        }
        Self::next_to(&exe)
    }

    /// The installation a program belongs to.
    pub(crate) fn next_to(exe: &Path) -> Self {
        let name = |name: &str| format!("{name}{}", env::consts::EXE_SUFFIX);
        let Some(folder) = exe.parent() else {
            return Programs::default();
        };
        let above = folder.parent().filter(|_| folder.ends_with("bin"));
        let first =
            |places: [Option<PathBuf>; 2]| places.into_iter().flatten().find(|p| p.is_file());
        Programs {
            gui: first([
                Some(folder.join(name(GUI))),
                above
                    .filter(|_| cfg!(windows))
                    .map(|dir| dir.join(name(GUI))),
            ]),
            cli: first([
                Some(folder.join(name(CLI))),
                cfg!(windows).then(|| folder.join("bin").join(name(CLI))),
            ]),
        }
    }
}

/// The AppImage that contains the running program. It is mounted in a new folder at
/// each start, so only its own path is worth remembering.
///
/// Programs started by some other AppImage inherit its variables.
fn image(exe: &Path, image: Option<PathBuf>, mounted: Option<PathBuf>) -> Option<PathBuf> {
    let mounted = mounted?.canonicalize().ok()?;
    image.filter(|image| exe.starts_with(mounted) && image.is_file())
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn finds_the_other_program_of_the_installation() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        fs::write(path("babydeer"), "").unwrap();
        let only_cli = Programs::next_to(&path("babydeer"));
        assert_eq!((only_cli.gui, only_cli.cli), (None, Some(path("babydeer"))));
        fs::write(path("babydeer-gui"), "").unwrap();
        let both = Programs::next_to(&path("babydeer"));
        assert_eq!(both.gui, Some(path("babydeer-gui")));
        assert_eq!(both, Programs::next_to(&path("babydeer-gui")));
    }

    #[test]
    fn an_image_only_counts_for_programs_inside_of_it() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path().canonicalize().unwrap();
        let (file, mounted) = (folder.join("BabyDeer.AppImage"), folder.join("mount"));
        fs::create_dir(&mounted).unwrap();
        fs::write(&file, "").unwrap();
        let find = |exe: &Path| image(exe, Some(file.clone()), Some(mounted.clone()));
        assert_eq!(
            find(&mounted.join("usr/bin/babydeer-gui")),
            Some(file.clone())
        );
        assert_eq!(find(Path::new("/usr/bin/babydeer-gui")), None);
    }
}
