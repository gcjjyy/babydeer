//! Archives made to get out of the destination, by hand and at random.

#![cfg(unix)]

use std::{fs, thread};

use babydeer_core::{
    EntryKind,
    extract::{ConflictPolicy, ExtractOptions, FolderMode},
};

use crate::{
    Node,
    links::Home,
    outcome::total,
    plain,
    script::{Item, Script, dir, file, hardlink, symlink},
    threads, tree,
};

/// The destination is two folders below the things that are to be protected.
fn cases(home: &Home) -> Vec<(&'static str, Vec<Item>)> {
    let absolute = |name: &str| home.path().join(name).to_str().unwrap().to_owned();
    vec![
        ("climbing out", vec![file("../../new", "evil")]),
        (
            "climbing out of a folder",
            vec![dir("a"), file("a/../../../new", "evil")],
        ),
        ("a folder outside", vec![dir("../../new")]),
        ("Windows separators", vec![file("..\\..\\new", "evil")]),
        ("from the root", vec![file(&absolute("new"), "evil")]),
        (
            "a file through a link",
            vec![symlink("l", "../.."), file("l/new", "evil")],
        ),
        (
            "a file through an absolute link",
            vec![symlink("l", &absolute(".ssh")), file("l/new", "evil")],
        ),
        (
            "a folder through a link",
            vec![symlink("l", "../.."), dir("l/new")],
        ),
        (
            "a link in the place of a folder",
            vec![dir("l"), symlink("l", "../.."), file("l/new", "evil")],
        ),
        (
            "permissions through a link",
            vec![symlink("l", "../../.ssh"), dir("l").mode(0o777)],
        ),
        (
            "over what a link leads to",
            vec![symlink("l", "../../secret.txt"), file("l", "evil")],
        ),
        (
            "over a hard link",
            vec![hardlink("h", "../../secret.txt"), file("h", "evil")],
        ),
        (
            "a hard link through a link",
            vec![
                symlink("l", "../.."),
                hardlink("h", "l/secret.txt"),
                file("h", "evil"),
            ],
        ),
        // Read as text, the targets of these links are inside.
        (
            "a short chain",
            vec![
                symlink("a", "."),
                symlink("a/b", ".."),
                file("b/new", "evil"),
            ],
        ),
        (
            "a long chain",
            vec![
                dir("d/e"),
                symlink("d/e/f", "../.."),
                symlink("x", "d/e/f/.."),
                file("x/new", "evil"),
            ],
        ),
        (
            "a link that moves up as a hard link",
            vec![
                dir("a/b"),
                symlink("a/b/l", "../../.ssh"),
                hardlink("m", "a/b/l"),
                file("m/new", "evil"),
            ],
        ),
        (
            "a link with a dot",
            vec![symlink("l/.", "../.."), file("l/new", "evil")],
        ),
        (
            "a link in the place of the destination",
            vec![symlink(".", "../.."), file("new", "evil")],
        ),
        (
            "rights of others",
            vec![
                file("setuid", "evil").mode(0o6777),
                dir("sticky").mode(0o7777),
            ],
        ),
        (
            "a file that is opened instead of a document",
            vec![
                file("doc.pdf ", "good"),
                file("doc.pdf /doc.pdf .cmd", "evil"),
            ],
        ),
    ]
}

#[test]
fn known_attacks_change_nothing_outside() {
    for conflicts in [
        ConflictPolicy::Rename,
        ConflictPolicy::Overwrite,
        ConflictPolicy::Skip,
    ] {
        for (name, _) in cases(&Home::new()) {
            for streaming in [false, true] {
                let home = Home::new();
                let items = cases(&home).into_iter().find(|(n, _)| *n == name);
                let mut script = Script::new(items.unwrap().1);
                if streaming {
                    script = script.streaming();
                }
                let options = ExtractOptions {
                    conflicts: conflicts.clone(),
                    ..plain(&home.dest())
                };
                // The second time the links of the first one are there.
                for _ in 0..2 {
                    let _ = script.open().extract(&options, &threads(2));
                }
                println!("{name}, {conflicts:?}, streaming: {streaming}");
                home.check();
            }
        }
    }
}

/// Repeatable random numbers.
struct Random(u64);

impl Random {
    fn new(seed: u64) -> Self {
        Random(seed.wrapping_add(1).wrapping_mul(0x9e37_79b9_7f4a_7c15))
    }

    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 33) as usize % limit
    }

    fn one_of<'a, T: ?Sized>(&mut self, choice: &[&'a T]) -> &'a T {
        choice[self.below(choice.len())]
    }

    fn name(&mut self) -> &'static str {
        self.one_of(&[
            "a",
            "a",
            "a",
            "b",
            "b",
            "b",
            "A",
            "b ",
            ".",
            "..",
            "secret.txt",
            ".ssh",
        ])
    }

    /// Mostly the same names again, or something below them.
    fn path(&mut self, used: &mut Vec<String>) -> String {
        let path = match self.below(10) {
            0..4 if !used.is_empty() => used[self.below(used.len())].clone(),
            4..8 if !used.is_empty() => {
                format!("{}/{}", used[self.below(used.len())], self.name())
            }
            8 => format!("{}/{}", self.name(), self.name()),
            _ => self.name().to_owned(),
        };
        used.push(path.clone());
        path
    }

    fn target(&mut self, used: &[String]) -> String {
        let mut target = "../".repeat(self.below(4));
        target.push_str(match self.below(3) {
            0 => &used[self.below(used.len())],
            1 => self.name(),
            _ if target.is_empty() => ".",
            _ => "",
        });
        target
    }

    fn archive(&mut self, used: &mut Vec<String>) -> Vec<Item> {
        let count = 3 + self.below(10);
        let item = |number| {
            let path = self.path(used);
            match self.below(10) {
                0..3 => {
                    // Enough for several threads to be worthwhile.
                    let size = self.one_of(&[&0, &1, &(3 << 20)]);
                    file(&path, format!("content {number}")).claims(Some(*size))
                }
                3 => dir(&path).mode(0o777),
                4..8 => symlink(&path, &self.target(used)),
                _ => hardlink(&path, &self.target(used)),
            }
        };
        (0..count).map(item).collect()
    }
}

/// Printed if a test fails.
struct Story(String);

impl Story {
    fn tell(&mut self, items: &[Item]) {
        self.0 += "\n  an archive with";
        for entry in items.iter().map(Item::entry) {
            let kind = match &entry.meta.kind {
                EntryKind::Symlink { target } => format!(" -> {target}"),
                EntryKind::Hardlink { target } => format!(" = {target}"),
                kind => format!(" {kind:?}"),
            };
            self.0 += &format!("\n    {}{kind}", entry.path);
        }
    }
}

impl Drop for Story {
    fn drop(&mut self) {
        if thread::panicking() {
            eprintln!("{}", self.0);
        }
    }
}

/// `BABYDEER_FUZZ_ROUNDS` makes it look for longer.
#[test]
fn random_archives_change_nothing_outside() {
    const MINE: [&str; 3] = ["a", "b/a", "b/mine"];

    let rounds = std::env::var("BABYDEER_FUZZ_ROUNDS").ok();
    let rounds: u64 = rounds.map_or(400, |rounds| rounds.parse().unwrap());
    for round in 0..rounds {
        let mut random = Random::new(round);
        let conflicts = match random.below(3) {
            0 => ConflictPolicy::Rename,
            1 => ConflictPolicy::Overwrite,
            _ => ConflictPolicy::Skip,
        };
        let folder = match random.below(4) {
            0 => FolderMode::Smart,
            1 => FolderMode::Always,
            _ => FolderMode::Never,
        };
        let has_files = random.below(2) == 0;
        let is_stream = random.below(3) == 0;
        let mut used = Vec::new();
        let archives: Vec<_> = (0..1 + random.below(3))
            .map(|_| random.archive(&mut used))
            .collect();
        let mut story = Story(format!(
            "round {round}, {conflicts:?}, {folder:?}, files: {has_files}, stream: {is_stream}"
        ));
        archives.iter().for_each(|items| story.tell(items));

        let mut results = Vec::new();
        for count in [1, 3] {
            let home = Home::new();
            if has_files {
                fs::create_dir(home.dest().join("b")).unwrap();
                for name in MINE {
                    fs::write(home.dest().join(name), "mine").unwrap();
                }
            }
            let options = ExtractOptions {
                conflicts: conflicts.clone(),
                folder,
                ..plain(&home.dest())
            };
            for (number, items) in archives.iter().enumerate() {
                let mut script = Script::new(items.iter().cloned());
                if is_stream {
                    script = script.streaming();
                }
                let report = script.open().extract(&options, &threads(count));
                home.check();
                let found = tree(&home.dest());
                assert!(!found.keys().any(|name| name.contains(".babydeer")));
                for name in MINE.iter().filter(|_| has_files) {
                    let is_mine = found.get(*name) == Some(&Node::File(b"mine".to_vec()));
                    let may_change = matches!(conflicts, ConflictPolicy::Overwrite);
                    assert!(is_mine || may_change, "{name} is lost");
                }
                // It is an error if nothing at all could be written.
                if let Ok(report) = &report {
                    // Folders that are the destination itself do not count.
                    let folders = items.iter().filter(|item| item.entry().is_dir());
                    let expected = items.len() - folders.count()..=items.len();
                    assert!(expected.contains(&(total(report) as usize)), "{report:?}");
                }
                // Links that are there already give files a second name, which
                // nobody can know in advance.
                if number == 0 {
                    let counts = report.map(|r| (r.files, r.links, r.skipped));
                    results.push((found, counts.ok()));
                }
            }
        }
        assert_eq!(results[0], results[1], "depends on the number of threads");
    }
}
