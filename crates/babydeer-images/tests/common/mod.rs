//! What the tests of all images need.
#![allow(dead_code)]

use std::{collections::BTreeMap, io::Read, path::Path};

use babydeer_core::{
    Archive, Ctx, Engine, Entry, EntryKind, Result,
    format::{Input, OpenOptions},
    reader::{Flow, Selection},
};
use flate2::read::GzDecoder;

pub fn engine() -> Engine {
    Engine::new(babydeer_images::handlers())
}

/// An image made by another program, see the README there.
pub fn fixture(name: &str) -> Vec<u8> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let packed = std::fs::read(folder.join(format!("{name}.gz"))).unwrap();
    let mut image = Vec::new();
    GzDecoder::new(&packed[..]).read_to_end(&mut image).unwrap();
    image
}

pub fn open(image: Vec<u8>, name: &str) -> Result<Archive> {
    open_with(image, name, &OpenOptions::default())
}

pub fn open_with(image: Vec<u8>, name: &str, options: &OpenOptions) -> Result<Archive> {
    let input = Input::from_source(std::sync::Arc::new(image), name);
    engine().open_input(input, options, &Ctx::default())
}

/// The content of all files.
pub fn contents(archive: &mut Archive) -> BTreeMap<String, Result<Vec<u8>>> {
    let mut contents = BTreeMap::new();
    let mut sink = |entry: &Entry, data: &mut dyn Read| {
        let mut content = Vec::new();
        let result = data.read_to_end(&mut content);
        if entry.is_file() {
            let result = result.map(|_| content).map_err(Into::into);
            contents.insert(entry.path.clone(), result);
        }
        Ok(Flow::Continue)
    };
    let reader = archive.reader();
    reader
        .read_entries(&Selection::All, &Ctx::default(), &mut sink)
        .unwrap();
    contents
}

/// Paths with a sign for what they are.
pub fn listing(archive: &Archive) -> Vec<String> {
    let line = |entry: &Entry| match &entry.meta.kind {
        EntryKind::File => entry.path.clone(),
        EntryKind::Directory => format!("{}/", entry.path),
        EntryKind::Symlink { target } => format!("{} -> {target}", entry.path),
        EntryKind::Hardlink { target } => format!("{} = {target}", entry.path),
        other => format!("{} {other:?}", entry.path),
    };
    archive.entries().iter().map(line).collect()
}

/// The texts of small files.
pub fn text(contents: &BTreeMap<String, Result<Vec<u8>>>, path: &str) -> String {
    let content = contents
        .get(path)
        .unwrap_or_else(|| panic!("{path} is missing"));
    String::from_utf8(content.as_ref().unwrap().clone()).unwrap()
}
