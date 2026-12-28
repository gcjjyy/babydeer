//! Tests with archives made by other programs, and of those written here.

mod asar;
mod cab;
mod chm;
mod msi;
mod nsis;

use std::{io::Read, path::PathBuf, sync::Arc};

use babydeer_core::{
    Ctx, Engine, Entry, Error, Result,
    engine::Archive,
    format::{Input, OpenOptions},
    reader::{Flow, Selection},
};

fn engine() -> Engine {
    Engine::new(babydeer_packages::handlers())
}

fn fixture_path(name: &str) -> PathBuf {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/");
    PathBuf::from(format!("{folder}{name}"))
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(fixture_path(name)).unwrap()
}

fn open(data: Vec<u8>, name: &str, lenient: bool) -> Result<Archive> {
    let options = OpenOptions {
        lenient,
        ..OpenOptions::default()
    };
    let input = Input::from_source(Arc::new(data), name);
    engine().open_input(input, &options, &Ctx::default())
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
    all.sort_by_key(|(entry, _)| entry.index);
    all
}

/// Name and content of all entries of an undamaged archive.
fn unpack(name: &str) -> Vec<(String, Vec<u8>)> {
    let path = fixture_path(name);
    let mut archive = engine()
        .open(&path, &OpenOptions::default(), &Ctx::default())
        .unwrap();
    let all = read_all(&mut archive).into_iter();
    all.map(|(entry, data)| (entry.path, data.unwrap()))
        .collect()
}
