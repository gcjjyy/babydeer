//! Tests with archives made by other programs, and of those written here.

mod ace;
mod aescrypt;
mod arc;
mod arj;
mod bh;
mod ha;
mod helpers;
mod lzh;
mod lzh_writer;
mod pea;
mod text;
mod zoo;
mod zpaq;

use std::{io::Read, path::PathBuf, sync::Arc};

use babydeer_core::{
    ctx::Ctx,
    engine::{Archive, Engine},
    entry::{Entry, EntryKind},
    error::{Error, Result},
    format::{Input, OpenOptions},
    password::{Password, Passwords},
    reader::{Flow, Selection},
};

fn engine() -> Engine {
    Engine::new(babydeer_legacy::handlers())
}

fn fixture_path(name: &str) -> PathBuf {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/");
    PathBuf::from(format!("{folder}{name}"))
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(fixture_path(name)).unwrap()
}

fn fixture_names(folder: &str) -> Vec<String> {
    let files = std::fs::read_dir(fixture_path(folder)).unwrap();
    let mut names: Vec<String> = files
        .map(|file| file.unwrap().file_name().into_string().unwrap())
        .filter(|name| !name.ends_with(".md"))
        .map(|name| format!("{folder}/{name}"))
        .collect();
    names.sort();
    names
}

fn open(data: Vec<u8>, name: &str, lenient: bool) -> Result<Archive> {
    let options = OpenOptions {
        lenient,
        ..OpenOptions::default()
    };
    let input = Input::from_source(Arc::new(data), name);
    engine().open_input(input, &options, &Ctx::default())
}

fn with_password(password: &str) -> OpenOptions {
    OpenOptions {
        passwords: Arc::new(Passwords::new([Password::new(password)])),
        ..OpenOptions::default()
    }
}

/// The content of all entries, or what was wrong with them.
fn read_all(archive: &mut Archive) -> Vec<(Entry, Result<Vec<u8>>)> {
    let mut all = Vec::new();
    let mut sink = |entry: &Entry, data: &mut dyn Read| {
        let mut content = Vec::new();
        let result = data.read_to_end(&mut content);
        all.push((entry.clone(), result.map(|_| content).map_err(Error::from)));
        Ok(Flow::Continue)
    };
    archive
        .read_entries(&Selection::All, &Ctx::default(), &mut sink)
        .unwrap();
    all
}

/// Name and content of all entries of an undamaged archive.
fn unpack(name: &str) -> Vec<(String, Vec<u8>)> {
    let (format, file_name) = name.split_once('/').unwrap();
    let mut archive = open(fixture(name), file_name, false).unwrap();
    assert_eq!(archive.format().id, format);
    let all = read_all(&mut archive).into_iter();
    all.map(|(entry, data)| (entry.path, data.unwrap()))
        .collect()
}

fn kinds(archive: &Archive) -> Vec<(String, EntryKind)> {
    let entries = archive.entries().iter();
    entries
        .map(|entry| (entry.path.clone(), entry.meta.kind.clone()))
        .collect()
}

fn file(path: &str) -> (String, EntryKind) {
    (path.to_owned(), EntryKind::File)
}

fn folder(path: &str) -> (String, EntryKind) {
    (path.to_owned(), EntryKind::Directory)
}

fn symlink(path: &str, target: &str) -> (String, EntryKind) {
    let target = target.to_owned();
    (path.to_owned(), EntryKind::Symlink { target })
}
