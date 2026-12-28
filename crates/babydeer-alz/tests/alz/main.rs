//! Tests of the ALZ format through the engine.

mod conformance;
mod damage;
mod reading;
mod volumes;
mod writing;

use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};

use babydeer_core::{
    Archive, Ctx, Engine, Entry, Error, ErrorCode, Password,
    format::OpenOptions,
    password::Passwords,
    reader::{Flow, Selection},
};

/// Of all encrypted fixtures.
const PASSWORD: &str = "test1234";

fn engine() -> Engine {
    Engine::new(babydeer_alz::handlers())
}

fn fixture(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    folder.join(name)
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
