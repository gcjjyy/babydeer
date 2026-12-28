//! The `babydeer` command: a link in `~/.local/bin`, where the base directory
//! specification wants the programs of a user. A command that a package has put
//! into a folder of the search path needs none.

use std::{
    ffi::OsStr,
    fs, io,
    os::unix::fs::{FileExt as _, symlink},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use babydeer_core::{Error, Result, ResultExt as _};

use super::{User, files};
use crate::{CommandLine, Programs};

const NAME: &str = "babydeer";
/// For the login shell, whose configuration can do anything.
const PATIENCE: Duration = Duration::from_secs(3);

fn link(user: &User) -> PathBuf {
    user.home.join(".local/bin").join(NAME)
}

pub fn state(user: &User, cli: Option<&Path>) -> CommandLine {
    let Some(cli) = cli else {
        return CommandLine::default();
    };
    let is_ours = |path: &PathBuf| files::same(path, cli);
    let link = Some(link(user)).filter(is_ours);
    let found = user.program(NAME).filter(is_ours).or_else(|| {
        // The search path of this process can be older than the folder: many systems
        // add `~/.local/bin` at the login, but only if it exists. Programs started by
        // Finder have never seen the search path of a terminal.
        let can_differ = link.is_some() || cfg!(target_os = "macos");
        can_differ.then(|| in_new_terminals(user))?.filter(is_ours)
    });
    CommandLine {
        installed: found.is_some(),
        path: found.or(link),
    }
}

/// The command as a new terminal finds it.
fn in_new_terminals(user: &User) -> Option<PathBuf> {
    let paths = search_path_of(user.shell.as_deref()?)?;
    let mut programs = std::env::split_paths(OsStr::new(&paths)).map(|path| path.join(NAME));
    programs.find(|program| program.is_file())
}

fn search_path_of(shell: &Path) -> Option<String> {
    // Whatever the configuration starts in the background keeps the output open, so
    // the end of a pipe might never come.
    let output = tempfile::tempfile().ok()?;
    let mut child = Command::new(shell)
        // Some configurations also print a greeting, or say goodbye.
        .args(["-lc", "printf '\\nbabydeer:%s\\n' \"$PATH\""])
        .stdin(Stdio::null())
        .stdout(output.try_clone().ok()?)
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let started = Instant::now();
    while child.try_wait().ok()?.is_none() {
        if started.elapsed() > PATIENCE {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let len = usize::try_from(output.metadata().ok()?.len()).ok()?;
    let mut text = vec![0; len];
    output.read_exact_at(&mut text, 0).ok()?;
    let text = String::from_utf8_lossy(&text);
    let mut paths = text
        .lines()
        .filter_map(|line| line.strip_prefix("babydeer:"));
    paths.next_back().map(str::to_owned)
}

/// The program our link leads to, whether it is still there or not.
pub fn registered(user: &User) -> Option<PathBuf> {
    let link = link(user);
    let target = link.parent()?.join(fs::read_link(&link).ok()?);
    // Nothing is known about a program that is gone. Whatever the link was for, it is
    // useless now.
    (!target.exists() || is_babydeer(&target)).then_some(target)
}

/// Other programs can have the same name, but not the desktop app at their side.
fn is_babydeer(program: &Path) -> bool {
    let name = program.file_name().unwrap_or_default().to_string_lossy();
    let name = name.to_lowercase();
    let is_image = name.contains(NAME) && name.ends_with(".appimage");
    let has_app = |real: PathBuf| Programs::next_to(&real).gui.is_some();
    is_image || program.canonicalize().is_ok_and(has_app)
}

pub fn install(user: &User, cli: &Path) -> Result<()> {
    let link = link(user);
    if files::same(&link, cli) || state(user, Some(cli)).installed {
        return Ok(());
    }
    if link.symlink_metadata().is_ok() && registered(user).is_none() {
        let message = "there is another program with this name already";
        return Err(Error::unsupported_operation(message).with_path(&link));
    }
    replace_link(cli, &link).at_path(&link)
}

fn replace_link(target: &Path, link: &Path) -> io::Result<()> {
    if let Some(folder) = link.parent() {
        fs::create_dir_all(folder)?;
    }
    let new = link.with_extension(format!("{}.new", std::process::id()));
    symlink(target, &new)?;
    fs::rename(&new, link).inspect_err(|_| {
        let _ = fs::remove_file(&new);
    })
}

/// The folder stays: it is meant for all programs, and other sessions may already
/// search it.
pub fn remove(user: &User, cli: Option<&Path>) -> Result<()> {
    let link = link(user);
    let is_link = link.is_symlink();
    let ours = registered(user).is_some() || cli.is_some_and(|cli| files::same(&link, cli));
    if is_link && ours {
        files::remove(&link)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_comes_and_goes() {
        let folder = tempfile::tempdir().unwrap();
        let mut user = User::for_tests(folder.path());
        let cli = folder.path().join("My Archiver.AppImage");
        fs::write(&cli, "").unwrap();
        assert_eq!(state(&user, Some(&cli)), CommandLine::default());

        install(&user, &cli).unwrap();
        install(&user, &cli).unwrap();
        let link = user.home.join(".local/bin/babydeer");
        assert_eq!(fs::read_link(&link).unwrap(), cli);
        let found = state(&user, Some(&cli));
        assert_eq!((found.installed, found.path), (false, Some(link.clone())));
        user.path.push(user.home.join(".local/bin"));
        assert!(state(&user, Some(&cli)).installed);

        // The program was moved: the link has to follow.
        let moved = folder.path().join("moved");
        fs::rename(&cli, &moved).unwrap();
        assert_eq!(state(&user, Some(&moved)), CommandLine::default());
        assert_eq!(registered(&user), Some(cli));
        install(&user, &moved).unwrap();
        assert!(state(&user, Some(&moved)).installed);
        remove(&user, Some(&moved)).unwrap();
        assert!(link.symlink_metadata().is_err());
    }

    #[test]
    fn other_programs_are_left_alone() {
        let folder = tempfile::tempdir().unwrap();
        let user = User::for_tests(folder.path());
        let cli = folder.path().join("babydeer");
        fs::write(&cli, "").unwrap();
        let bin = user.home.join(".local/bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("babydeer"), "someone else").unwrap();
        assert!(install(&user, &cli).is_err());
        remove(&user, Some(&cli)).unwrap();
        assert_eq!(
            fs::read_to_string(bin.join("babydeer")).unwrap(),
            "someone else"
        );
    }

    #[test]
    fn a_link_of_another_program_is_left_alone() {
        let folder = tempfile::tempdir().unwrap();
        let user = User::for_tests(folder.path());
        let write = |name: &str| {
            let path = folder.path().join(name);
            files::write(&path, "", true).unwrap();
            path
        };
        let cli = write("Apps/Archives.AppImage");
        let other = write("home/venvs/babydeer/bin/babydeer");
        let link = user.home.join(".local/bin/babydeer");
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink("../../venvs/babydeer/bin/babydeer", &link).unwrap();
        assert_eq!(registered(&user), None);
        assert!(install(&user, &cli).is_err());
        remove(&user, Some(&cli)).unwrap();
        assert!(files::same(&link, &other));

        // These are other installations of Baby Deer.
        write("home/venvs/babydeer/bin/babydeer-gui");
        assert!(files::same(&registered(&user).unwrap(), &other));
        install(&user, &write("Apps/BabyDeer-2.AppImage")).unwrap();
        assert!(registered(&user).is_some());
        install(&user, &cli).unwrap();
        assert!(files::same(&link, &cli));
        remove(&user, Some(&cli)).unwrap();
        assert!(!link.is_symlink());
    }

    #[test]
    fn a_package_needs_no_link() {
        let folder = tempfile::tempdir().unwrap();
        let user = User::for_tests(folder.path());
        let cli = folder.path().join("usr/bin/babydeer");
        fs::create_dir_all(cli.parent().unwrap()).unwrap();
        fs::write(&cli, "").unwrap();
        assert!(state(&user, Some(&cli)).installed);
        install(&user, &cli).unwrap();
        assert!(!user.home.join(".local/bin").exists());
    }

    #[test]
    fn asks_the_login_shell_but_not_forever() {
        let folder = tempfile::tempdir().unwrap();
        let shell = folder.path().join("shell");
        let friendly = "#!/bin/sh\necho Welcome\nPATH=/a:/b\neval \"$2\"\necho Bye\n";
        files::write(&shell, friendly, true).unwrap();
        assert_eq!(search_path_of(&shell).as_deref(), Some("/a:/b"));
        files::write(&shell, "#!/bin/sh\nexec sleep 100\n", true).unwrap();
        assert_eq!(search_path_of(&shell), None);
        // The configuration of the shell can start something that keeps running.
        let background = "#!/bin/sh\nsleep 9 &\nPATH=/c\neval \"$2\"\n";
        files::write(&shell, background, true).unwrap();
        let started = Instant::now();
        assert_eq!(search_path_of(&shell).as_deref(), Some("/c"));
        assert!(started.elapsed() < Duration::from_secs(6));
    }
}
