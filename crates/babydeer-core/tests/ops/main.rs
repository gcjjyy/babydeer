//! Tests of operations on whole archives: creating, testing, editing and
//! repacking them.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use babydeer_core::{
    Ctx, Engine, EntryKind, Observer, Password, Progress,
    engine::Archive,
    format::{Input, OpenOptions},
    password::Passwords,
    testing::TestBox,
    writer::CreateOptions,
};

mod check;
mod create;
mod edit;
mod fake;
mod open;
mod repack;

const FILE: EntryKind = EntryKind::File;
const DIR: EntryKind = EntryKind::Directory;

/// More than a sensible algorithm needs for the large archives in these tests,
/// even on a busy computer, and nothing compared with one that looks at every
/// pair of entries.
const PATIENCE: Duration = Duration::from_secs(20);

type Entries<'a> = [(&'a str, EntryKind, &'a [u8])];

fn symlink(target: &str) -> EntryKind {
    EntryKind::Symlink {
        target: target.into(),
    }
}

fn hardlink(target: &str) -> EntryKind {
    EntryKind::Hardlink {
        target: target.into(),
    }
}

fn copy_of(target: &str) -> EntryKind {
    EntryKind::Copy {
        target: target.into(),
    }
}

/// Write a test box to the disk.
fn store(path: PathBuf, entries: &Entries<'_>) -> PathBuf {
    fs::write(&path, TestBox::build(entries)).unwrap();
    path
}

/// Open a test box that exists in memory only.
fn in_memory(entries: &Entries<'_>) -> Archive {
    let input = Input::from_source(Arc::new(TestBox::build(entries)), "sample.tbox");
    TestBox::engine()
        .open_input(input, &OpenOptions::default(), &Ctx::default())
        .unwrap()
}

/// Create files with their own names as the last part of the path.
fn files(dir: &Path, files: &[(&str, &str)]) -> Vec<PathBuf> {
    let files = files.iter().map(|(path, content)| {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    });
    files.collect()
}

fn with_password(password: &str) -> OpenOptions {
    OpenOptions {
        passwords: Arc::new(Passwords::new([Password::new(password)])),
        ..OpenOptions::default()
    }
}

fn encrypt_with(password: &str) -> CreateOptions {
    CreateOptions {
        password: Some(Password::new(password)),
        ..CreateOptions::default()
    }
}

/// What is in an archive. Hard links have the content they lead to.
fn content(archive: &mut Archive) -> BTreeMap<String, String> {
    let entries = archive.entries().to_vec();
    let entries = entries.into_iter().map(|entry| {
        let content = match &entry.meta.kind {
            EntryKind::Directory => "<folder>".to_owned(),
            EntryKind::Symlink { target } => format!("-> {target}"),
            _ => {
                let read = archive.read_to_vec(entry.index, 1 << 20, &Ctx::default());
                let (data, _) = read.unwrap_or_else(|e| panic!("{}: {e:?}", entry.path));
                String::from_utf8(data).unwrap()
            }
        };
        (entry.path, content)
    });
    entries.collect()
}

/// The content of a test box on the disk.
fn content_of(path: &Path) -> BTreeMap<String, String> {
    content(&mut open(path, &OpenOptions::default()))
}

fn open(path: &Path, options: &OpenOptions) -> Archive {
    engine().open(path, options, &Ctx::default()).unwrap()
}

fn engine() -> Engine {
    TestBox::engine()
}

fn tree(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
    let entries = entries.iter();
    entries
        .map(|(path, content)| ((*path).to_owned(), (*content).to_owned()))
        .collect()
}

/// Does something at the moment when the amount of work is known: the input
/// files have been looked up by then, but nothing has been read.
struct OnceCounted(Mutex<Option<Box<dyn FnOnce() + Send>>>);

impl Observer for OnceCounted {
    fn progress(&self, progress: &Progress) {
        if progress.total_entries.is_some()
            && let Some(action) = self.0.lock().unwrap().take()
        {
            action();
        }
    }
}

fn once_counted(action: impl FnOnce() + Send + 'static) -> Ctx {
    let observer = OnceCounted(Mutex::new(Some(Box::new(action))));
    Ctx::builder().observer(Arc::new(observer)).build()
}

fn warning_codes(ctx: &Ctx) -> Vec<&'static str> {
    ctx.warnings().iter().map(|w| w.code).collect()
}
