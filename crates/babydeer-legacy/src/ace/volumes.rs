//! The names of volumes: `NAME.ACE` or `NAME.EXE`, `NAME.C00`, `NAME.C01` and so on.

use std::path::{Path, PathBuf};

use babydeer_core::source::FileSource;

use super::header::{self, Content};
use crate::peek::Peeker;

/// The first volume of the set that `path` belongs to, if it is a later one.
pub(super) fn first(path: &Path) -> Option<PathBuf> {
    let extension = path.extension()?.to_str()?;
    let digits = extension.strip_prefix(['c', 'C'])?;
    if !(2..=3).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let source = FileSource::shared(path).ok()?;
    match header::read(&mut Peeker::new(source), 0).ok()?.content {
        Content::Main(main) if main.has_volumes() => {}
        _ => return None,
    }
    let mut names = ["ace", "ACE", "exe", "EXE"]
        .map(|e| path.with_extension(e))
        .into_iter();
    names.find(|name| name.is_file())
}

/// The volume with this number, which is 0 for the first one. `Err` has the name it
/// should have if there is none.
pub(super) fn find(first: &Path, number: u32) -> Result<PathBuf, PathBuf> {
    let extension = format!("c{:02}", number.saturating_sub(1));
    let mut names = [
        first.with_extension(&extension),
        first.with_extension(extension.to_uppercase()),
    ];
    let own_extension = first.extension().unwrap_or_default().to_string_lossy();
    if own_extension.contains(char::is_uppercase) {
        names.reverse();
    }
    let found = names.iter().find(|name| name.is_file()).cloned();
    let [expected, _] = names;
    found.ok_or(expected)
}
