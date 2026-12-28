//! Extraction under difficult conditions: hostile archives, names that collide,
//! failures and cancellation in the middle, several threads.

mod hostile;
mod links;
mod metadata;
mod names;
mod outcome;
mod script;
mod streams;
mod threads;

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use babydeer_core::{
    Ctx, Error, Observer, Warning,
    extract::{ConflictPolicy, ExtractOptions, ExtractReport, FolderMode},
};
use script::{Item, archive};

/// Options that extract straight into `dest`.
fn plain(dest: &Path) -> ExtractOptions {
    ExtractOptions {
        folder: FolderMode::Never,
        ..ExtractOptions::new(dest)
    }
}

fn overwriting(dest: &Path) -> ExtractOptions {
    ExtractOptions {
        conflicts: ConflictPolicy::Overwrite,
        ..plain(dest)
    }
}

fn threads(count: usize) -> Ctx {
    Ctx::builder().threads(count).build()
}

fn run(items: impl IntoIterator<Item = Item>, options: &ExtractOptions) -> ExtractReport {
    archive(items).extract(options, &threads(1)).unwrap()
}

/// Everything below a folder, by its path. Links are not followed.
fn tree(folder: &Path) -> BTreeMap<String, Node> {
    fn walk(folder: &Path, prefix: &str, found: &mut BTreeMap<String, Node>) {
        for item in fs::read_dir(folder).unwrap() {
            let path = item.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap();
            let name = format!("{prefix}{name}");
            let meta = fs::symlink_metadata(&path).unwrap();
            let node = if meta.is_symlink() {
                Node::Link(fs::read_link(&path).unwrap())
            } else if meta.is_dir() {
                walk(&path, &format!("{name}/"), found);
                Node::Folder
            } else {
                Node::File(fs::read(&path).unwrap())
            };
            found.insert(name, node);
        }
    }
    let mut found = BTreeMap::new();
    walk(folder, "", &mut found);
    found
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Node {
    File(Vec<u8>),
    Folder,
    Link(PathBuf),
}

/// The files and links below a folder with their content, for comparisons.
fn files(folder: &Path) -> Vec<(String, String)> {
    let nodes = tree(folder).into_iter();
    nodes
        .filter_map(|(name, node)| match node {
            Node::File(data) => Some((name, String::from_utf8_lossy(&data).into_owned())),
            Node::Link(target) => Some((name, format!("-> {}", target.display()))),
            Node::Folder => None,
        })
        .collect()
}

fn names(folder: &Path) -> Vec<String> {
    tree(folder).into_keys().collect()
}

/// The contents of all files, whatever they are called by now.
fn contents(folder: &Path) -> Vec<String> {
    let mut contents: Vec<_> = files(folder).into_iter().map(|(_, c)| c).collect();
    contents.sort();
    contents
}

fn text(path: impl AsRef<Path>) -> String {
    fs::read_to_string(path).unwrap()
}

/// Remembers everything it is told.
#[derive(Default)]
struct Recorder {
    finished: Mutex<Vec<(String, bool)>>,
    warnings: Mutex<Vec<Warning>>,
}

impl Observer for Recorder {
    fn entry_finished(&self, path: &str, result: Result<(), &Error>) {
        let mut finished = self.finished.lock().unwrap();
        finished.push((path.to_owned(), result.is_ok()));
    }

    fn warning(&self, warning: &Warning) {
        self.warnings.lock().unwrap().push(warning.clone());
    }
}

impl Recorder {
    fn finished(&self) -> Vec<(String, bool)> {
        let mut finished = self.finished.lock().unwrap().clone();
        finished.sort();
        finished
    }

    fn warning_codes(&self) -> Vec<&'static str> {
        let warnings = self.warnings.lock().unwrap();
        let mut codes: Vec<_> = warnings.iter().map(|w| w.code).collect();
        codes.sort_unstable();
        codes
    }
}

fn recording(threads: usize) -> (Arc<Recorder>, Ctx) {
    let recorder = Arc::new(Recorder::default());
    let ctx = Ctx::builder()
        .threads(threads)
        .observer(recorder.clone())
        .build();
    (recorder, ctx)
}
