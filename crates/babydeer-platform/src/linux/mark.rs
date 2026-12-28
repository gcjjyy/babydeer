//! How files that are entirely ours are recognised, even if a later version writes
//! others.

use std::{
    fs,
    path::{Path, PathBuf},
};

use babydeer_core::Result;

use crate::unix::files;

/// At the beginning of such a file.
pub const MARK: &str = "# Added by Baby Deer. \"babydeer setup --undo\" removes it.";
const PROGRAM: &str = "# Program: ";

/// The first lines: the mark, and the program that is started.
pub fn header(program: &str) -> String {
    format!("{MARK}\n{PROGRAM}{program}\n")
}

/// The program a file of ours was written for.
pub fn program_of(text: &str) -> Option<PathBuf> {
    let mut lines = text.lines().take(3).skip_while(|line| *line != MARK);
    lines.next()?;
    lines.next()?.strip_prefix(PROGRAM).map(PathBuf::from)
}

/// Deletes the files with our mark that are not wanted, and leaves those of others.
/// Returns whether there were any.
pub fn remove_marked(folder: &Path, wanted: &[PathBuf]) -> Result<bool> {
    let mut removed = false;
    for path in files::entries(folder) {
        if wanted.contains(&path) {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap_or_default();
        if text.lines().take(3).any(|line| line == MARK) {
            removed |= files::remove(&path)?;
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn our_files_name_their_program() {
        let text = format!("#!/bin/sh\n{}exec x\n", header("/a b/c"));
        assert_eq!(program_of(&text), Some("/a b/c".into()));
        assert_eq!(program_of("#!/bin/sh\n# Program: /a\n"), None);
    }
}
