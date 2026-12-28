use globset::{GlobBuilder, GlobSet, GlobSetBuilder};

use crate::{
    error::{Error, Result},
    sanitize::composed,
};

/// File name patterns with the semantics people expect from archivers:
///
/// * `*.txt` without a slash matches the file name at any depth,
/// * `docs/*.txt` is matched against the whole path,
/// * naming a folder includes everything below it,
/// * on Windows, folders may be separated by backslashes.
///
/// Matching ignores case, and whether accents and Korean syllables are stored as
/// one character or as several, which nobody can see.
#[derive(Debug, Clone)]
pub struct Patterns {
    paths: GlobSet,
    names: GlobSet,
    literal: Vec<String>,
}

impl Patterns {
    pub fn new<S: AsRef<str>>(patterns: impl IntoIterator<Item = S>) -> Result<Self> {
        Self::with_separator(patterns, std::path::MAIN_SEPARATOR)
    }

    fn with_separator<S: AsRef<str>>(
        patterns: impl IntoIterator<Item = S>,
        separator: char,
    ) -> Result<Self> {
        let mut paths = GlobSetBuilder::new();
        let mut names = GlobSetBuilder::new();
        let mut literal = Vec::new();
        for pattern in patterns {
            let pattern: String = composed(pattern.as_ref()).replace(separator, "/");
            let pattern = pattern.trim_end_matches('/');
            if pattern.is_empty() {
                return Err(Error::invalid_argument("empty file name pattern"));
            }
            literal.push(pattern.to_lowercase());
            let build = |glob: &str| {
                GlobBuilder::new(glob)
                    .case_insensitive(true)
                    .literal_separator(true)
                    .build()
            };
            match build(pattern) {
                Ok(glob) if pattern.contains('/') => {
                    paths.add(glob);
                    if let Ok(below) = build(&format!("{pattern}/**")) {
                        paths.add(below);
                    }
                }
                Ok(glob) => {
                    names.add(glob);
                }
                // Names such as "a[b.txt" are no valid globs but fine literally.
                Err(_) if !pattern.contains('*') => {}
                Err(e) => {
                    return Err(Error::invalid_argument(format!(
                        "invalid pattern {pattern:?}: {e}"
                    )));
                }
            }
        }
        let finish = |set: GlobSetBuilder| {
            set.build()
                .map_err(|e| Error::invalid_argument(format!("invalid pattern: {e}")))
        };
        Ok(Patterns {
            paths: finish(paths)?,
            names: finish(names)?,
            literal,
        })
    }

    pub fn matches(&self, path: &str) -> bool {
        let path = &*composed(path);
        let lower = path.to_lowercase();
        self.literal.iter().any(|l| {
            lower
                .strip_prefix(l.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        }) || self.paths.is_match(path)
            // Any component, so that "node_modules" or "*.app" cover their content.
            || (!self.names.is_empty() && path.split('/').any(|c| self.names.is_match(c)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use unicode_normalization::UnicodeNormalization;

    #[test]
    fn patterns_follow_archiver_conventions() {
        let m = |p: &str, path: &str| Patterns::new([p]).unwrap().matches(path);
        assert!(m("*.txt", "a/b/c.TXT"));
        assert!(!m("*.txt", "a/b/c.txt.bak"));
        assert!(m("docs/*.txt", "docs/a.txt"));
        assert!(!m("docs/*.txt", "docs/sub/a.txt"));
        assert!(m("docs/**/*.txt", "docs/sub/a.txt"));
        assert!(m("docs", "docs/sub/a.txt"));
        assert!(m("docs/", "docs"));
        assert!(!m("docs", "mydocs/a.txt"));
        assert!(m("node_modules", "x/node_modules/y/z.js"));
        assert!(m("a[b.txt", "a[b.txt"));
        assert!(m("보고서*", "2024/보고서 최종.hwp"));
        assert!(Patterns::new([""]).is_err());
        assert!(!Patterns::new(Vec::<String>::new()).unwrap().matches("a"));
    }

    #[test]
    fn patterns_do_not_depend_on_the_system() {
        let decomposed: String = "폴더/보고서.txt".nfd().collect();
        let m = |p: &str, path: &str| Patterns::new([p]).unwrap().matches(path);
        for pattern in ["보고서.txt", "보고서*", "폴더", "폴더/*.txt"] {
            assert!(m(pattern, &decomposed), "{pattern}");
            let pattern: String = pattern.nfd().collect();
            assert!(m(&pattern, "폴더/보고서.txt"), "{pattern}");
        }

        let windows = |p: &str, path: &str| {
            let patterns = Patterns::with_separator([p], '\\');
            patterns.unwrap().matches(path)
        };
        assert!(windows("docs\\*.tmp", "docs/a.tmp"));
        assert!(!windows("docs\\*.tmp", "other/a.tmp"));
        assert!(windows("node_modules\\", "x/node_modules/y.js"));
        assert!(windows("docs/*.tmp", "docs/a.tmp"));
    }
}
