//! Finding out which folder a path is in.

/// Folders with a value attached to each, looked up by the paths inside them.
///
/// Trying all parents of every path takes far too long for hostile names that
/// consist of thousands of slashes. Here a lookup is a binary search.
#[derive(Debug)]
pub(crate) struct Folders<T>(Vec<Folder<T>>);

#[derive(Debug)]
struct Folder<T> {
    /// With a slash at the end. That makes it a prefix of the paths inside and
    /// of nothing else.
    name: String,
    value: T,
    /// Position of the next larger folder around this one.
    outer: Option<usize>,
}

impl<T> Folders<T> {
    /// If a name occurs more than once, the last one counts.
    pub fn new<S: AsRef<str>>(folders: impl IntoIterator<Item = (S, T)>) -> Self {
        let mut folders: Vec<Folder<T>> = folders
            .into_iter()
            .map(|(name, value)| Folder {
                name: format!("{}/", name.as_ref()),
                value,
                outer: None,
            })
            .collect();
        folders.sort_by(|a, b| a.name.cmp(&b.name));
        // In this order a folder is followed by all folders inside it.
        let mut around: Vec<usize> = Vec::new();
        for at in 0..folders.len() {
            while around
                .last()
                .is_some_and(|&last| !folders[at].name.starts_with(&folders[last].name))
            {
                around.pop();
            }
            folders[at].outer = around.last().copied();
            around.push(at);
        }
        Folders(folders)
    }

    /// The innermost folder that `path` is in, and the part of the path after
    /// it. A folder is not in itself.
    pub fn around<'p>(&self, path: &'p str) -> Option<(&T, &'p str)> {
        let next = self.0.partition_point(|f| f.name.as_str() <= path);
        // Every folder around the path contains this neighbour too, or is it.
        let mut folder = self.0.get(next.checked_sub(1)?)?;
        let common = std::iter::zip(folder.name.bytes(), path.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        while folder.name.len() > common {
            folder = self.0.get(folder.outer?)?;
        }
        Some((&folder.value, &path[folder.name.len()..]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_innermost_folder_is_found() {
        let names = ["a", "a/b", "a/b/c/d", "a b", "b", "a/b!", "폴더"];
        let folders = Folders::new(names.map(|n| (n, n)));
        for (path, expected) in [
            ("a", None),
            ("a/", Some(("a", ""))),
            ("a/x", Some(("a", "x"))),
            ("a/b", Some(("a", "b"))),
            ("a/b/c", Some(("a/b", "c"))),
            ("a/b/c/d/e", Some(("a/b/c/d", "e"))),
            ("a/b/c/x/e", Some(("a/b", "c/x/e"))),
            ("a/b!x", Some(("a", "b!x"))),
            ("a/b!/x", Some(("a/b!", "x"))),
            ("a/~", Some(("a", "~"))),
            ("a bc/x", None),
            ("", None),
            ("폴더/파일", Some(("폴더", "파일"))),
            ("폴란드/파일", None),
        ] {
            let found = folders.around(path).map(|(name, rest)| (*name, rest));
            assert_eq!(found, expected, "{path}");
        }
        assert!(Folders::<()>::new([("", ()); 0]).around("a/b").is_none());
    }

    #[test]
    fn the_last_folder_of_a_name_counts() {
        let folders = Folders::new([("a", 1), ("a/b", 2), ("a", 3)]);
        assert_eq!(folders.around("a/x"), Some((&3, "x")));
        assert_eq!(folders.around("a/b/x"), Some((&2, "x")));
    }

    #[test]
    fn it_agrees_with_a_simple_search() {
        let mut rng = crate::testing::Rng(11);
        let mut path = |parts: usize| {
            let parts = 1 + rng.below(parts);
            let part = |_| ["a", "b", "ab", "é", "a!"][rng.below(5)];
            (0..parts).map(part).collect::<Vec<_>>().join("/")
        };
        for _ in 0..300 {
            let names: Vec<String> = (0..6).map(|_| path(4)).collect();
            let folders = Folders::new(names.iter().map(|n| (n, n.clone())));
            for _ in 0..20 {
                let path = path(6);
                let inside = names.iter().filter(|n| path.starts_with(&format!("{n}/")));
                let expected = inside.max_by_key(|n| n.len());
                let found = folders.around(&path).map(|(name, _)| name);
                assert_eq!(found, expected, "{path} in {names:?}");
            }
        }
    }
}
