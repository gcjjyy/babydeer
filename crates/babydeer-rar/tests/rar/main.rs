//! Tests of the RAR format through the engine.

mod blocks;
mod build;
mod damage;
mod early;
mod files;
mod hostile;
mod limits;
mod passwords;
mod reading;
mod recovery;
mod volumes;

use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};

use babydeer_core::{
    Archive, Ctx, Engine, Entry, Error, ErrorCode, Password,
    format::{Input, OpenOptions},
    password::Passwords,
    reader::{Flow, Selection},
};

use files::content;

/// Of nearly all encrypted fixtures.
const PASSWORD: &str = "pw";

fn engine() -> Engine {
    Engine::new(babydeer_rar::handlers())
}

fn fixture(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    folder.join(name)
}

fn load(name: &str) -> Vec<u8> {
    fs::read(fixture(name)).unwrap()
}

fn with_password(password: &str) -> OpenOptions {
    OpenOptions {
        passwords: Arc::new(Passwords::new([Password::new(password)])),
        ..OpenOptions::default()
    }
}

fn lenient() -> OpenOptions {
    OpenOptions {
        lenient: true,
        ..with_password(PASSWORD)
    }
}

fn open(path: &Path) -> Archive {
    try_open(path, &with_password(PASSWORD)).unwrap()
}

fn try_open(path: &Path, options: &OpenOptions) -> Result<Archive, Error> {
    engine().open(path, options, &Ctx::default())
}

/// Open an archive that exists only in memory.
fn open_bytes(data: Vec<u8>, options: &OpenOptions) -> Result<Archive, Error> {
    let input = Input::from_source(Arc::new(data), "x.rar");
    engine().open_input(input, options, &Ctx::default())
}

fn entry<'a>(archive: &'a Archive, path: &str) -> &'a Entry {
    let found = archive.entries().iter().find(|e| e.path == path);
    found.unwrap_or_else(|| panic!("no {path} in {:?}", archive.entries()))
}

type Content = Result<Vec<u8>, ErrorCode>;

/// Everything in an archive, in its order.
fn read_all(archive: &mut Archive) -> Vec<(String, Content)> {
    read_selected(archive, &Selection::All)
}

fn read_selected(archive: &mut Archive, selection: &Selection) -> Vec<(String, Content)> {
    let mut found = Vec::new();
    let mut sink = |entry: &Entry, data: &mut dyn Read| {
        let mut content = Vec::new();
        let result = data.read_to_end(&mut content);
        if !entry.meta.kind.is_file() {
            // Links and copies have no data of their own.
            assert!(content.is_empty());
            content = files::content(&entry.path);
        }
        let result = result.map(|_| content);
        found.push((
            entry.path.clone(),
            result.map_err(|e| Error::from(e).code()),
        ));
        Ok(Flow::Continue)
    };
    archive
        .read_entries(selection, &Ctx::default(), &mut sink)
        .unwrap();
    found
}

/// The paths of the entries that can be read. Their contents have to be right.
#[track_caller]
fn intact(found: &[(String, Content)]) -> Vec<&str> {
    let mut paths = Vec::new();
    for (path, data) in found {
        if let Ok(data) = data {
            assert!(*data == content(path), "{path} has a wrong content");
            paths.push(&**path);
        }
    }
    paths
}

/// The error of the only entry that cannot be read.
#[track_caller]
fn failure(found: &[(String, Content)]) -> (&str, ErrorCode) {
    let mut failures = found
        .iter()
        .filter_map(|(path, content)| Some((&**path, *content.as_ref().err()?)));
    let failure = failures.next().expect("everything is intact");
    assert_eq!(failures.next(), None);
    failure
}
