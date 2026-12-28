//! What all formats need for testing.

use std::{io::Read, path::Path, sync::Arc};

use babydeer_core::{
    Ctx, Engine, Entry, Error, Password, Result,
    engine::Archive,
    format::{Input, OpenOptions},
    password::Passwords,
    reader::{Flow, Selection},
    testing,
};

pub fn engine() -> Engine {
    Engine::new(babydeer_legacy::handlers())
}

/// A file in the folder of fixtures.
pub fn fixture(path: &str) -> Vec<u8> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    std::fs::read(folder.join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

pub fn password(password: &str) -> OpenOptions {
    OpenOptions {
        passwords: Arc::new(Passwords::new([Password::new(password)])),
        ..OpenOptions::default()
    }
}

pub fn lenient() -> OpenOptions {
    OpenOptions {
        lenient: true,
        ..OpenOptions::default()
    }
}

/// Open data that has the given file name.
pub fn open(data: Vec<u8>, name: &str, options: &OpenOptions) -> Result<Archive> {
    let input = Input::from_source(Arc::new(data), name);
    engine().open_input(input, options, &Ctx::default())
}

/// Open a fixture that is in order.
pub fn open_fixture(path: &str) -> Archive {
    let archive = open(fixture(path), path, &OpenOptions::default());
    archive.unwrap_or_else(|e| panic!("{path}: {e:?}"))
}

/// The content of the chosen entries, or what was wrong with them.
pub fn read(archive: &mut Archive, selection: &Selection) -> Vec<(Entry, Result<Vec<u8>>)> {
    let mut all = Vec::new();
    let mut sink = |entry: &Entry, data: &mut dyn Read| {
        let mut content = Vec::new();
        let result = data.read_to_end(&mut content);
        all.push((entry.clone(), result.map(|_| content).map_err(Error::from)));
        Ok(Flow::Continue)
    };
    let result = archive.read_entries(selection, &Ctx::default(), &mut sink);
    result.unwrap();
    all
}

/// Path, size and CRC-32 of the content of all entries, which have to be intact.
pub fn contents(archive: &mut Archive) -> Vec<(String, usize, u32)> {
    let all = read(archive, &Selection::All).into_iter();
    all.map(|(entry, data)| {
        let data = data.unwrap_or_else(|e| panic!("{}: {e:?}", entry.path));
        let known = entry.size.is_none_or(|size| size == data.len() as u64);
        assert!(known, "the size of {} is wrong", entry.path);
        (entry.path, data.len(), crc32fast::hash(&data))
    })
    .collect()
}

/// Read damaged versions of a fixture.
pub fn mutate(path: &str, iterations: u32) {
    let name = Path::new(path).file_name().unwrap().to_str().unwrap();
    testing::mutate(&engine(), &fixture(path), name, iterations);
}
