//! For tests that start the real program: the test format, and a folder that
//! stands in for everything the program would otherwise change on this computer.

use std::{collections::BTreeMap, env, fs, path::PathBuf, sync::Arc};

use babydeer_app::{
    App,
    passwords::Vault,
    setup::{PretendedSystem, System},
};
use babydeer_core::{Engine, Password, Result, testing::TestBox};
use babydeer_platform::{
    Association, Group, Options, Outcome, Programs, SystemChange, SystemState,
};

/// `None` unless `BABYDEER_TEST_DIR` is set, so that a program built for testing
/// is otherwise the same.
pub fn app() -> Option<App> {
    let folder = PathBuf::from(env::var_os("BABYDEER_TEST_DIR")?);
    let mut handlers = babydeer_formats::handlers();
    handlers.push(Arc::new(TestBox));
    let app = App::in_folder(Engine::new(handlers), &folder)
        .with_vault(Arc::new(FileVault(folder.join("passwords.json"))))
        .with_system(Arc::new(FileSystem(folder.join("system.json"))));
    Some(app)
}

/// Passwords for a test, which are no secret.
struct FileVault(PathBuf);

impl FileVault {
    fn read(&self) -> BTreeMap<String, String> {
        let text = fs::read_to_string(&self.0).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or_default()
    }

    fn write(&self, passwords: &BTreeMap<String, String>) -> Result<()> {
        fs::write(&self.0, serde_json::to_vec(passwords).unwrap_or_default())?;
        Ok(())
    }
}

impl Vault for FileVault {
    fn names(&self) -> Result<Vec<String>> {
        Ok(self.read().into_keys().collect())
    }

    fn get(&self, name: &str) -> Result<Option<Password>> {
        Ok(self.read().remove(name).map(Password::new))
    }

    fn set(&self, name: &str, password: &Password) -> Result<()> {
        let mut passwords = self.read();
        passwords.insert(name.to_owned(), password.as_str().to_owned());
        self.write(&passwords)
    }

    fn remove(&self, name: &str) -> Result<bool> {
        let mut passwords = self.read();
        let found = passwords.remove(name).is_some();
        self.write(&passwords)?;
        Ok(found)
    }
}

/// Remembers in a file what the real one would register.
struct FileSystem(PathBuf);

impl FileSystem {
    fn read(&self) -> PretendedSystem {
        let stored = fs::read(&self.0).ok();
        let state = stored.and_then(|s| serde_json::from_slice(&s).ok());
        let association = |id: &str, name: &str, group| Association {
            id: id.to_owned(),
            extensions: vec![id.to_owned()],
            name: name.to_owned(),
            group,
            ours: false,
            current: None,
        };
        PretendedSystem::new(state.unwrap_or_else(|| SystemState {
            associations: vec![
                association("zip", "ZIP", Group::Essential),
                association("7z", "7-Zip", Group::Essential),
                association("lzh", "LHA", Group::More),
                association("iso", "ISO 9660", Group::Disc),
            ],
            ..SystemState::default()
        }))
    }

    fn write(&self, state: &SystemState) -> Result<()> {
        fs::write(&self.0, serde_json::to_vec(state).unwrap_or_default())?;
        Ok(())
    }
}

impl System for FileSystem {
    fn state(&self, programs: &Programs) -> Result<SystemState> {
        self.read().state(programs)
    }

    fn apply(
        &self,
        programs: &Programs,
        change: &SystemChange,
        options: &Options,
    ) -> Result<Outcome> {
        let outcome = self.read().apply(programs, change, options)?;
        self.write(&outcome.state)?;
        Ok(outcome)
    }

    fn refresh(&self, programs: &Programs, options: &Options) -> Result<bool> {
        self.read().refresh(programs, options)
    }

    fn undo(&self, programs: &Programs) -> Result<()> {
        let nothing = SystemChange::default();
        self.apply(programs, &nothing, &Options::default())
            .map(drop)
    }

    fn open_settings(&self) -> Result<()> {
        Ok(())
    }
}
