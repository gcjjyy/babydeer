//! Choosing entries of an archive by what somebody has typed or clicked.

use std::borrow::Cow;

use babydeer_core::{
    Archive, Error, ErrorCode, Patterns, Result, extract::is_junk, reader::Selection,
};
use unicode_normalization::{UnicodeNormalization, is_nfc};

/// The form in which paths are compared and shown: without `./` in front or a
/// slash at the end, and in composed Unicode. macOS stores decomposed names, in
/// which a Korean syllable is up to three characters that nobody can type.
pub fn clean_path(path: &str) -> Cow<'_, str> {
    let untidy = path.starts_with('/')
        || path.ends_with('/')
        || path.contains("//")
        || path.split('/').any(|part| part == ".");
    if !untidy && is_nfc(path) {
        return Cow::Borrowed(path);
    }
    let parts = path.split('/').filter(|p| !p.is_empty() && *p != ".");
    let joined = parts.collect::<Vec<_>>().join("/");
    Cow::Owned(joined.nfc().collect())
}

/// `path` is `folder` or somewhere below it.
fn is_within(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Which entries to work on.
///
/// `exclude` and `skip_junk` are for what somebody gets without having asked for it
/// in so many words: they do not apply to a path in `entries`, only to what is in a
/// folder that is named there.
#[derive(Debug, Clone, Default)]
pub struct Filter {
    /// Exact paths, folders or patterns; everything if empty. It is an error if
    /// one of them matches nothing.
    pub entries: Vec<String>,
    /// If not empty, only files matching one of these patterns.
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    /// Leave out `__MACOSX`, `.DS_Store` and the like.
    pub skip_junk: bool,
}

/// Why an entry is selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Chosen {
    No,
    /// With everything, or with the folder it is in.
    Along,
    /// A pattern fits it.
    ByPattern,
    ByName,
}

impl Filter {
    pub fn entries(entries: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Filter {
            entries: entries.into_iter().map(Into::into).collect(),
            ..Filter::default()
        }
    }

    /// Everything is wanted, so that the content need not be known in advance.
    pub(crate) fn is_all(&self) -> bool {
        self.entries.is_empty() && self.include.is_empty() && self.exclude.is_empty()
    }

    /// The selected entries.
    pub fn select(&self, archive: &Archive) -> Result<Selection> {
        if self.is_all() && !self.skip_junk {
            return Ok(Selection::All);
        }
        let paths: Vec<Cow<'_, str>> = archive
            .entries()
            .iter()
            .map(|e| clean_path(&e.path))
            .collect();
        let exclude = Patterns::new(self.exclude.iter().map(|p| clean_path(p)))?;
        let include = (!self.include.is_empty())
            .then(|| Patterns::new(self.include.iter().map(|p| clean_path(p))))
            .transpose()?;
        let is_unwanted = |path: &str, chosen: Chosen| {
            (self.skip_junk && chosen < Chosen::ByPattern && is_junk(path))
                || (chosen < Chosen::ByName && exclude.matches(path))
        };
        let nothing_named = if self.entries.is_empty() {
            Chosen::Along
        } else {
            Chosen::No
        };
        let mut chosen = vec![nothing_named; paths.len()];
        for wanted in &self.entries {
            // Whoever names a folder with such files wants them.
            let is_unwanted = |folder: &str| is_unwanted(folder, Chosen::Along);
            mark(wanted, &paths, &mut chosen, &is_unwanted)?;
        }
        Ok(archive
            .entries()
            .iter()
            .filter(|e| {
                let (path, chosen) = (&paths[e.index], chosen[e.index]);
                chosen != Chosen::No
                    && !is_unwanted(path, chosen)
                    // A folder without the files it contains is of no use.
                    && include.as_ref().is_none_or(|i| !e.is_dir() && i.matches(path))
            })
            .map(|e| e.index)
            .collect())
    }
}

/// Mark everything one argument refers to.
fn mark(
    wanted: &str,
    paths: &[Cow<'_, str>],
    chosen: &mut [Chosen],
    is_unwanted: &dyn Fn(&str) -> bool,
) -> Result<()> {
    let target = clean_path(wanted);
    if target.is_empty() {
        if wanted.is_empty() {
            return Err(Error::invalid_argument("empty entry name"));
        }
        for chosen in chosen {
            *chosen = Chosen::Along.max(*chosen);
        }
        return Ok(());
    }
    let mut take = |how: &dyn Fn(&str) -> Chosen| {
        let mut found = false;
        for (path, chosen) in paths.iter().zip(&mut *chosen) {
            let how = how(path);
            found |= how != Chosen::No;
            *chosen = how.max(*chosen);
        }
        found
    };
    let depth = target.split('/').count();
    let named = |path: &str, spelled: &str, target: &str| {
        let folder = || path.split('/').take(depth).collect::<Vec<_>>().join("/");
        if !is_within(spelled, target) {
            Chosen::No
        } else if spelled.len() == target.len() || is_unwanted(&folder()) {
            Chosen::ByName
        } else {
            Chosen::Along
        }
    };
    if take(&|path| named(path, path, &target)) {
        return Ok(());
    }
    if target.contains(['*', '?', '[', '{']) {
        let patterns = Patterns::new([&target])?;
        let fits = |path: &str| match patterns.matches(path) {
            true => Chosen::ByPattern,
            false => Chosen::No,
        };
        if take(&fits) {
            return Ok(());
        }
        return Err(no_match(wanted, None));
    }
    let lower = target.to_lowercase();
    if take(&|path| named(path, &path.to_lowercase(), &lower)) {
        return Ok(());
    }
    Err(no_match(wanted, similar(&lower, paths)))
}

fn no_match(wanted: &str, similar: Option<String>) -> Error {
    let message = match similar {
        Some(similar) => format!("nothing in the archive matches; did you mean {similar:?}?"),
        None => "nothing in the archive matches".to_owned(),
    };
    Error::new(ErrorCode::NotFound, message).with_entry(wanted)
}

/// What the user may have meant: the same name in another folder, or a name
/// with a typing error.
fn similar(wanted: &str, paths: &[Cow<'_, str>]) -> Option<String> {
    /// Comparing is slow, and a suggestion only a courtesy.
    const MAX_COMPARED: usize = 20_000;
    let name = |path: &str| path.rsplit('/').next().unwrap_or(path).to_lowercase();
    let wanted_name = name(wanted);
    if let Some(path) = paths.iter().find(|p| name(p) == wanted_name) {
        return Some(path.to_string());
    }
    // Folders often have no entry of their own.
    for path in paths {
        for (end, _) in path.match_indices('/') {
            if name(&path[..end]) == wanted_name {
                return Some(path[..end].to_owned());
            }
        }
    }
    paths
        .iter()
        .take(MAX_COMPARED)
        .map(|path| {
            let similarity = strsim::normalized_damerau_levenshtein(&name(path), &wanted_name);
            (similarity, path)
        })
        .filter(|(similarity, _)| *similarity >= 0.6)
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, path)| path.to_string())
}

/// Find exactly one entry or folder; a folder need not have an entry of its own.
pub(crate) fn indices_of(archive: &Archive, wanted: &str) -> Result<Vec<usize>> {
    let paths: Vec<_> = archive
        .entries()
        .iter()
        .map(|e| clean_path(&e.path))
        .collect();
    let target = clean_path(wanted);
    let within = |lower: bool| -> Vec<usize> {
        let target = if lower {
            target.to_lowercase()
        } else {
            target.to_string()
        };
        paths
            .iter()
            .enumerate()
            .filter(|(_, path)| {
                if lower {
                    is_within(&path.to_lowercase(), &target)
                } else {
                    is_within(path, &target)
                }
            })
            .map(|(i, _)| i)
            .collect()
    };
    let mut found = within(false);
    if found.is_empty() {
        found = within(true);
    }
    if found.is_empty() || target.is_empty() {
        return Err(no_match(wanted, similar(&target.to_lowercase(), &paths)));
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use babydeer_core::{
        Ctx,
        entry::EntryKind,
        format::{Input, OpenOptions},
        testing::TestBox,
    };

    use super::*;

    fn archive(names: &[&str]) -> Archive {
        let entries: Vec<_> = names
            .iter()
            .map(|n| {
                let folder = n.ends_with('/');
                let kind = if folder {
                    EntryKind::Directory
                } else {
                    EntryKind::File
                };
                (n.trim_end_matches('/'), kind, &b""[..])
            })
            .collect();
        let input = Input::from_source(std::sync::Arc::new(TestBox::build(&entries)), "a.tbox");
        TestBox::engine()
            .open_input(input, &OpenOptions::default(), &Ctx::default())
            .unwrap()
    }

    fn names(archive: &Archive, filter: &Filter) -> Result<Vec<String>> {
        let selection = filter.select(archive)?;
        let entries = archive.entries().iter();
        let chosen = entries.filter(|e| selection.contains(e.index));
        Ok(chosen.map(|e| e.path.clone()).collect())
    }

    #[test]
    fn arguments_are_paths_folders_or_patterns() {
        let archive = archive(&[
            "./docs/a.txt",
            "docs/b[1].txt",
            "docs/deep/c.txt",
            "docs2/d.txt",
            "Readme.md",
        ]);
        for (wanted, expected) in [
            (&["docs/a.txt"][..], &["./docs/a.txt"][..]),
            (&["docs/deep/"], &["docs/deep/c.txt"]),
            (
                &["docs"],
                &["./docs/a.txt", "docs/b[1].txt", "docs/deep/c.txt"],
            ),
            (&["docs/b[1].txt"], &["docs/b[1].txt"]),
            (&["docs/*.txt"], &["./docs/a.txt", "docs/b[1].txt"]),
            (&["README.MD", "docs2"], &["docs2/d.txt", "Readme.md"]),
            (&["*.md"], &["Readme.md"]),
        ] {
            let filter = Filter::entries(wanted.iter().copied());
            assert_eq!(names(&archive, &filter).unwrap(), expected, "{wanted:?}");
        }
        assert_eq!(names(&archive, &Filter::entries(["/"])).unwrap().len(), 5);
        for (wanted, hint) in [
            ("a.txt", "docs/a.txt"),
            ("deep", "docs/deep"),
            ("docs/dep/c.txt", "docs/deep/c.txt"),
            ("raedme.md", "Readme.md"),
            ("*.jpg", "nothing in the archive matches"),
            ("something else", "nothing in the archive matches"),
        ] {
            let e = names(&archive, &Filter::entries([wanted])).unwrap_err();
            assert_eq!((e.code(), e.entry()), (ErrorCode::NotFound, Some(wanted)));
            assert!(e.message().contains(hint), "{wanted}: {}", e.message());
        }
    }

    #[test]
    fn decomposed_names_are_found_as_people_type_them() {
        let decomposed: String = "한글 폴더/읽어 보기.txt".nfd().collect();
        let archive = archive(&[&decomposed]);
        for wanted in ["한글 폴더", "한글 폴더/읽어 보기.txt", "읽어*.txt"] {
            let found = names(&archive, &Filter::entries([wanted])).unwrap();
            assert_eq!(found, [decomposed.as_str()], "{wanted}");
        }
    }

    #[test]
    fn filters_apply_after_choosing() {
        let archive = archive(&[
            "a/",
            "a/x.jpg",
            "a/x.txt",
            "a/.DS_Store",
            "b/x.jpg",
            "__MACOSX/a/x.jpg",
        ]);
        let filter = Filter {
            exclude: vec!["b".into()],
            include: vec!["*.jpg".into()],
            skip_junk: true,
            ..Filter::default()
        };
        assert_eq!(names(&archive, &filter).unwrap(), ["a/x.jpg"]);
        for (wanted, expected) in [
            // A folder that is unwanted itself is wanted when it is named.
            ("a/.DS_Store", &["a/.DS_Store"][..]),
            ("__macosx", &["__MACOSX/a/x.jpg"]),
            ("*.DS_Store", &["a/.DS_Store"]),
            ("a", &["a", "a/x.jpg"]),
            ("a/x.txt", &["a/x.txt"]),
            ("a/x.*", &["a/x.jpg"]),
        ] {
            let filter = Filter {
                exclude: vec!["*.txt".into()],
                skip_junk: true,
                ..Filter::entries([wanted])
            };
            assert_eq!(names(&archive, &filter).unwrap(), expected, "{wanted}");
        }
    }
}
