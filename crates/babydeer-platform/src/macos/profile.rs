//! A line in the file that the login shell reads at its start. macOS does not
//! search `~/.local/bin` by itself, and every other folder needs an administrator.
//!
//! ```text
//! # >>> babydeer >>>
//! export PATH="$HOME/.local/bin:$PATH"
//! # <<< babydeer <<<
//! ```

use std::path::PathBuf;

use babydeer_core::Result;

use crate::unix::{User, files};

const BEGIN: &str = "# >>> babydeer >>>";
const LINE: &str = r#"export PATH="$HOME/.local/bin:$PATH""#;
const END: &str = "# <<< babydeer <<<";

/// All files the line may be in. `bash` only reads the first one that exists.
const BASH: [&str; 3] = [".bash_profile", ".bash_login", ".profile"];
const ZSH: &str = ".zprofile";

/// The file for the shell of the user. There is none for shells that do not
/// understand the line, such as `fish`.
fn path(user: &User) -> Option<PathBuf> {
    let shell = user.shell.as_deref().and_then(|shell| shell.file_name());
    let name = match shell.map(|name| name.to_string_lossy()).as_deref() {
        // It is the shell of new accounts.
        None | Some("zsh") => ZSH,
        Some("bash") => {
            let mut names = BASH.into_iter();
            names
                .find(|name| user.home.join(name).exists())
                .unwrap_or(BASH[0])
        }
        Some("sh" | "dash" | "ksh") => ".profile",
        Some(_) => return None,
    };
    Some(user.home.join(name))
}

/// Adds the line if it is not there yet.
pub fn add(user: &User) -> Result<()> {
    let Some(path) = path(user) else {
        return Ok(());
    };
    let mut text = files::read_any(&path)?.unwrap_or_default();
    if text.lines().any(|line| line == BEGIN) {
        return Ok(());
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&format!("{BEGIN}\n{LINE}\n{END}\n"));
    files::write_back(&path, &text).map(drop)
}

/// Looks into all files, because the user may have another shell by now.
pub fn remove(user: &User) -> Result<()> {
    let paths = BASH.into_iter().chain([ZSH]).map(|n| user.home.join(n));
    crate::attempt_all(paths.map(|path| {
        let Some(text) = files::read_any(&path)? else {
            return Ok(());
        };
        let kept = without_our_lines(&text);
        if kept.is_empty() && !text.is_empty() && !path.is_symlink() {
            files::remove(&path)?;
        } else if kept != text {
            files::write_back(&path, &kept)?;
        }
        Ok(())
    }))
}

/// What somebody has added between our lines stays.
fn without_our_lines(text: &str) -> String {
    let mut inside = false;
    let mut kept = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let content = line.trim_end();
        let is_ours = content == BEGIN || content == END || (inside && content == LINE);
        inside = (inside || content == BEGIN) && content != END;
        if !is_ours {
            kept.push_str(line);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use super::*;

    fn user(folder: &Path, shell: &str) -> User {
        let shell = Some(format!("/bin/{shell}").into());
        let user = User {
            shell,
            ..User::for_tests(folder)
        };
        fs::create_dir_all(&user.home).unwrap();
        user
    }

    #[test]
    fn the_line_comes_and_goes() {
        let folder = tempfile::tempdir().unwrap();
        let user = user(folder.path(), "zsh");
        let path = user.home.join(".zprofile");
        for before in ["", "a\n", "# >>> conda >>>\nb\n\n"] {
            fs::write(&path, before).unwrap();
            add(&user).unwrap();
            let once = fs::read_to_string(&path).unwrap();
            assert!(once.starts_with(before) && once.contains(LINE));
            add(&user).unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), once);
            remove(&user).unwrap();
            assert_eq!(files::read(&path).unwrap().unwrap_or_default(), before);
        }
        assert!(!path.with_file_name(".profile").exists());
    }

    #[test]
    fn lines_of_the_user_stay() {
        let folder = tempfile::tempdir().unwrap();
        let user = user(folder.path(), "zsh");
        let path = user.home.join(".zprofile");
        fs::write(&path, "no line break at the end").unwrap();
        add(&user).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, text.replace(END, &format!("export MINE=1\n{END}"))).unwrap();
        remove(&user).unwrap();
        let left = fs::read_to_string(&path).unwrap();
        assert_eq!(left, "no line break at the end\nexport MINE=1\n");
        // The same line at another place is not ours.
        let own = format!("{LINE}\n");
        assert_eq!(without_our_lines(&own), own);
    }

    #[test]
    fn other_files_are_no_obstacle() {
        let folder = tempfile::tempdir().unwrap();
        let user = user(folder.path(), "zsh");
        // "My settings" in EUC-KR, and a folder nobody can read as a file.
        let before = b"# \xb3\xbb \xbc\xb3\xc1\xa4\n";
        let path = user.home.join(".zprofile");
        fs::write(&path, before).unwrap();
        fs::create_dir(user.home.join(".profile")).unwrap();
        add(&user).unwrap();
        assert!(
            fs::read(&path)
                .unwrap()
                .ends_with(format!("{END}\n").as_bytes())
        );
        assert!(remove(&user).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn each_shell_has_its_file() {
        let folder = tempfile::tempdir().unwrap();
        let find = |shell: &str| {
            let path = path(&user(folder.path(), shell))?;
            Some(path.file_name()?.to_string_lossy().into_owned())
        };
        assert_eq!(find("bash").as_deref(), Some(".bash_profile"));
        fs::write(folder.path().join("home/.profile"), "").unwrap();
        assert_eq!(find("bash").as_deref(), Some(".profile"));
        assert_eq!(find("fish"), None);
    }
}
