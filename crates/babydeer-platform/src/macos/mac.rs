//! What the other modules need of macOS. They only decide what to change, so they
//! can be tested on every computer, with a system that is just a table.

use std::path::{Path, PathBuf};

use babydeer_core::Result;

pub trait Mac {
    /// The app that opens files with this extension.
    fn app_for(&self, extension: &str) -> Option<PathBuf>;
    /// All apps that list them among their types, the best ones first. Those that open
    /// everything, such as editors for bytes, are of no use here.
    fn apps_for(&self, extension: &str) -> Vec<PathBuf>;
    /// Makes the app open these files. The user may be asked, and an answer in the
    /// negative is an error.
    fn set_app_for(&self, extension: &str, app: &Path) -> Result<()>;
    /// Whether both are the same app, or two copies of it.
    fn is_same_app(&self, a: &Path, b: &Path) -> bool;
    /// Whether the app is Baby Deer, wherever it is.
    fn is_babydeer(&self, app: &Path) -> bool;
    /// In the language of the user.
    fn name_of(&self, app: &Path) -> String;
    /// Has the `Info.plist` of an app read again.
    fn read_again(&self, app: &Path);
    /// A small picture in PNG format.
    fn icon_of(&self, app: &Path) -> Option<Vec<u8>>;
    /// All registered type identifiers for this extension.
    fn types_of(&self, extension: &str) -> Vec<String>;

    /// New entries of the menu are off until the user has found them in the
    /// settings. Those the user has switched off stay so.
    fn switch_on(&self, labels: &[String]) -> bool;
    /// Removes the switches of entries that are gone.
    fn forget(&self, labels: &[String]);
    /// Has the entries of the menu read again.
    fn update_menu(&self);
}

#[cfg(test)]
pub mod pretended {
    use std::{
        cell::{Cell, RefCell},
        collections::{BTreeMap, BTreeSet},
    };

    use babydeer_core::Error;

    use super::*;

    /// A Mac on which the user answers a number of questions with yes.
    #[derive(Debug, Default)]
    pub struct Pretended {
        /// Extension → apps that know it. The first one opens it.
        pub apps: RefCell<BTreeMap<String, Vec<PathBuf>>>,
        pub patience: Cell<usize>,
        /// The extensions the user was asked about.
        pub questions: RefCell<Vec<String>>,
        /// The computer is switched off when an icon is needed.
        pub is_interrupted: Cell<bool>,
        /// Labels that are switched on.
        pub switches: RefCell<BTreeSet<String>>,
        pub updates: Cell<usize>,
        /// A folder that somebody else removes while the system is asked about types.
        pub removed_meanwhile: RefCell<Option<PathBuf>>,
    }

    impl Mac for Pretended {
        fn app_for(&self, extension: &str) -> Option<PathBuf> {
            self.apps_for(extension).into_iter().next()
        }

        fn apps_for(&self, extension: &str) -> Vec<PathBuf> {
            self.apps
                .borrow()
                .get(extension)
                .cloned()
                .unwrap_or_default()
        }

        fn set_app_for(&self, extension: &str, app: &Path) -> Result<()> {
            if self.app_for(extension).as_deref() != Some(app) {
                self.questions.borrow_mut().push(extension.to_owned());
                let left = self.patience.get().checked_sub(1);
                self.patience.set(left.ok_or_else(Error::cancelled)?);
            }
            let mut apps = self.apps.borrow_mut();
            let apps = apps.entry(extension.to_owned()).or_default();
            apps.retain(|other| other != app);
            apps.insert(0, app.to_path_buf());
            Ok(())
        }

        fn is_same_app(&self, a: &Path, b: &Path) -> bool {
            a.file_name() == b.file_name()
        }

        fn is_babydeer(&self, app: &Path) -> bool {
            app.ends_with("Baby Deer.app")
        }

        fn name_of(&self, app: &Path) -> String {
            app.file_stem().unwrap().to_string_lossy().into_owned()
        }

        fn read_again(&self, _: &Path) {}

        fn icon_of(&self, _: &Path) -> Option<Vec<u8>> {
            assert!(!self.is_interrupted.get(), "switched off");
            Some(b"PNG".to_vec())
        }

        fn types_of(&self, extension: &str) -> Vec<String> {
            if let Some(folder) = self.removed_meanwhile.take() {
                std::fs::remove_dir_all(folder).unwrap();
            }
            vec![format!("test.{extension}"), format!("other.{extension}")]
        }

        fn switch_on(&self, labels: &[String]) -> bool {
            let mut switches = self.switches.borrow_mut();
            let before = switches.len();
            switches.extend(labels.iter().cloned());
            switches.len() != before
        }

        fn forget(&self, labels: &[String]) {
            self.switches
                .borrow_mut()
                .retain(|label| !labels.contains(label));
        }

        fn update_menu(&self) {
            self.updates.update(|updates| updates + 1);
        }
    }
}
