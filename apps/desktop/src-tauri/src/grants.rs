//! Which files a window may read and write. The page names the paths of what it wants done,
//! but it can only name places somebody has shown it: files that were opened, dropped or
//! chosen in a dialog, with the folders they are in, and the usual folders. If a page was
//! ever tricked by an archive, it could not touch the rest of the disk, nor ask another
//! computer for a file, which on Windows only takes a path.

use std::{
    collections::{BTreeSet, HashSet},
    fs,
    path::{Component, Path, PathBuf},
    sync::{Mutex, PoisonError},
};

use babydeer_app::{
    desktop::{ArchiveChange, Intent, JobRequest},
    paths,
    settings::{Destination, Settings},
};
use babydeer_core::{Error, ErrorCode, Result};

/// Chosen folders are offered again, so they have to be known after the next start.
const MAX_KEPT: usize = 50;

#[derive(Debug, Default)]
pub struct Grants {
    /// Everything in here may be used.
    places: Mutex<BTreeSet<PathBuf>>,
    /// Files chosen in dialogs. The settings name places themselves, so it is not enough
    /// that a file with some is in one: it may come from an archive.
    picked: Mutex<HashSet<PathBuf>>,
    /// Folders chosen in dialogs, the last one first.
    chosen: Mutex<Vec<PathBuf>>,
    /// Where these are kept.
    file: Option<PathBuf>,
}

impl Grants {
    pub fn new(file: Option<PathBuf>) -> Self {
        let text = file.as_ref().and_then(|file| fs::read(file).ok());
        let chosen: Vec<String> = text
            .and_then(|text| serde_json::from_slice(&text).ok())
            .unwrap_or_default();
        let chosen: Vec<PathBuf> = chosen.iter().map(|text| paths::from_text(text)).collect();
        Grants {
            places: Mutex::new(chosen.iter().cloned().collect()),
            picked: Mutex::default(),
            chosen: Mutex::new(chosen),
            file,
        }
    }

    pub fn folder(&self, folder: impl Into<PathBuf>) {
        let folder = folder.into();
        if folder.has_root() {
            let mut places = self.places.lock().unwrap_or_else(PoisonError::into_inner);
            places.insert(folder);
        }
    }

    /// A file or folder, and what is next to it.
    pub fn file(&self, path: &Path) {
        self.folder(path);
        if let Some(folder) = path.parent() {
            self.folder(folder);
        }
    }

    pub fn files<'a>(&self, paths: impl IntoIterator<Item = &'a PathBuf>) {
        paths.into_iter().for_each(|path| self.file(path));
    }

    /// Files from a dialog.
    pub fn picked(&self, files: &[PathBuf]) {
        self.files(files);
        let mut picked = self.picked.lock().unwrap_or_else(PoisonError::into_inner);
        picked.extend(files.iter().cloned());
    }

    /// A folder from a dialog. With `keep` it is still known after the next start.
    pub fn chosen(&self, folder: &Path, keep: bool) {
        self.folder(folder);
        if !keep {
            return;
        }
        let mut chosen = self.chosen.lock().unwrap_or_else(PoisonError::into_inner);
        chosen.retain(|known| known != folder);
        chosen.insert(0, folder.to_path_buf());
        chosen.truncate(MAX_KEPT);
        let texts: Vec<String> = chosen.iter().map(|path| paths::to_text(path)).collect();
        if let (Some(file), Ok(text)) = (&self.file, serde_json::to_vec(&texts)) {
            // At worst the folder has to be chosen again.
            let _ = file.parent().map(fs::create_dir_all);
            let _ = fs::write(file, text);
        }
    }

    /// Nothing about the past is to be kept on the disk.
    pub fn forget(&self) {
        let mut chosen = self.chosen.lock().unwrap_or_else(PoisonError::into_inner);
        chosen.clear();
        if let Some(file) = &self.file {
            let _ = fs::remove_file(file);
        }
    }

    /// The folders named in the settings.
    pub fn settings(&self, settings: &Settings) {
        for folder in folders_in(settings) {
            self.folder(folder);
        }
    }

    /// What the program was started for, by somebody outside of the page.
    pub fn intent(&self, intent: &Intent) {
        match intent {
            Intent::Home | Intent::Setup | Intent::Settings { .. } => {}
            Intent::Open { path } => self.file(path),
            Intent::Archives { paths: files }
            | Intent::Create { inputs: files }
            | Intent::ExtractTo { archives: files }
            | Intent::Convert { archives: files }
            | Intent::Hash { files } => self.files(files),
            Intent::Task { request } => self.files(named_in(request)),
        }
    }

    pub fn check(&self, path: &Path) -> Result<()> {
        let places = self.places.lock().unwrap_or_else(PoisonError::into_inner);
        let is_plain = path.components().all(|part| part != Component::ParentDir);
        if is_plain && path.ancestors().any(|above| places.contains(above)) {
            return Ok(());
        }
        let message = "nobody has chosen this place in the window";
        Err(Error::new(ErrorCode::PermissionDenied, message).with_path(path))
    }

    /// Whether somebody has chosen this very file.
    pub fn check_picked(&self, file: &Path) -> Result<()> {
        let picked = self.picked.lock().unwrap_or_else(PoisonError::into_inner);
        if picked.contains(file) {
            return Ok(());
        }
        let message = "nobody has chosen this file in a dialog";
        Err(Error::new(ErrorCode::PermissionDenied, message).with_path(file))
    }

    pub fn check_all<'a>(&self, paths: impl IntoIterator<Item = &'a PathBuf>) -> Result<()> {
        paths.into_iter().try_for_each(|path| self.check(path))
    }

    pub fn check_job(&self, request: &JobRequest) -> Result<()> {
        self.check_all(named_in(request))
    }

    pub fn check_settings(&self, settings: &Settings) -> Result<()> {
        self.check_all(folders_in(settings))
    }
}

fn folders_in(settings: &Settings) -> impl Iterator<Item = &PathBuf> {
    [&settings.extract.destination, &settings.create.destination]
        .into_iter()
        .filter_map(|destination| match destination {
            Destination::Folder { path } => Some(path),
            Destination::Beside => None,
        })
        .chain(settings.extract_presets.iter().map(|preset| &preset.path))
}

/// All files and folders a job is about.
fn named_in(request: &JobRequest) -> Vec<&PathBuf> {
    let (sources, target) = match request {
        JobRequest::Extract {
            archives,
            destination,
            ..
        }
        | JobRequest::Convert {
            archives,
            destination,
            ..
        } => (archives.as_slice(), destination.as_ref()),
        JobRequest::Create { inputs, output, .. } => (inputs.as_slice(), output.as_ref()),
        JobRequest::Repair { archive } => (std::slice::from_ref(archive), None),
        JobRequest::Test { archives, .. } => (archives.as_slice(), None),
        JobRequest::Hash { files, .. } => (files.as_slice(), None),
        JobRequest::Verify { lists } => (lists.as_slice(), None),
        JobRequest::Edit { change, .. } => match change {
            ArchiveChange::Add { files, .. } => (files.as_slice(), None),
            _ => return Vec::new(),
        },
        // An open archive, and a private folder.
        JobRequest::HashEntries { .. } | JobRequest::Copy { .. } => return Vec::new(),
    };
    sources.iter().chain(target).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn extract(archive: &str, destination: Option<&str>, trash: bool) -> JobRequest {
        serde_json::from_value(json!({
            "kind": "extract", "archives": [archive], "entries": null, "base": null,
            "destination": destination, "folder": "smart", "conflicts": "ask",
            "password": null, "encoding": null, "openFolder": false, "trashArchive": trash,
        }))
        .unwrap()
    }

    #[test]
    fn only_known_places_can_be_changed() {
        let grants = Grants::default();
        grants.file(Path::new("/home/mina/Downloads/a.zip"));
        grants.file(Path::new("relative.zip"));
        for allowed in [
            "/home/mina/Downloads/a.zip",
            "/home/mina/Downloads/a.zip/inner.7z",
            "/home/mina/Downloads/new/deep",
        ] {
            assert!(grants.check(Path::new(allowed)).is_ok(), "{allowed}");
        }
        for refused in [
            "/home/mina/.bashrc",
            "/home/mina/Downloads2/x",
            "/home/mina/Downloads/../.bashrc",
            "Downloads",
            "",
        ] {
            assert!(grants.check(Path::new(refused)).is_err(), "{refused}");
        }
    }

    #[test]
    fn jobs_use_only_known_places() {
        let grants = Grants::default();
        grants.folder("/in");
        grants.folder("/out");
        for (archive, destination, is_allowed) in [
            ("/in/a.zip", Some("/out"), true),
            ("/in/a.zip", None, true),
            ("/in/a.zip", Some("/etc"), false),
            ("/home/mina/.ssh/id", Some("/out"), false),
            (r"\\elsewhere\share\a.zip", Some("/out"), false),
        ] {
            let checked = grants.check_job(&extract(archive, destination, false));
            assert_eq!(checked.is_ok(), is_allowed, "{archive} to {destination:?}");
        }
        let hash = |file: &str| {
            let request = json!({"kind": "hash", "files": [file], "algorithms": ["md5"]});
            grants.check_job(&serde_json::from_value(request).unwrap())
        };
        assert!(hash("/in/a").is_ok() && hash("/etc/shadow").is_err());
    }

    #[test]
    fn extraction_shortcuts_need_a_known_destination() {
        let grants = Grants::default();
        let settings: Settings = serde_json::from_value(json!({
            "extractPresets": [{
                "name":"Trips", "path":"/photos/trips", "folder":"smart", "conflicts":"ask"
            }]
        }))
        .unwrap();
        assert!(grants.check_settings(&settings).is_err());
        grants.chosen(Path::new("/photos/trips"), false);
        grants.check_settings(&settings).unwrap();
        let next = Grants::default();
        next.settings(&settings);
        next.check(Path::new("/photos/trips/summer")).unwrap();
        assert!(next.check(Path::new("/photos/private")).is_err());
    }

    #[test]
    fn settings_come_only_from_a_file_that_was_chosen() {
        let grants = Grants::default();
        let chosen = PathBuf::from("/in/settings.json");
        grants.picked(std::slice::from_ref(&chosen));
        assert!(grants.check_picked(&chosen).is_ok());
        let beside = Path::new("/in/from-an-archive.json");
        assert!(grants.check(beside).is_ok() && grants.check_picked(beside).is_err());
    }

    #[test]
    fn what_the_program_was_started_for_is_allowed() {
        let grants = Grants::default();
        let request = Box::new(extract("/usb/a.zip", None, true));
        grants.intent(&Intent::Task { request });
        assert!(grants.check_job(&extract("/usb/a.zip", None, true)).is_ok());
    }

    #[test]
    fn chosen_folders_are_known_after_the_next_start() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("state/folders.json");
        let grants = Grants::new(Some(file.clone()));
        grants.chosen(Path::new("/kept"), true);
        grants.chosen(Path::new("/once"), false);
        let grants = Grants::new(Some(file.clone()));
        assert!(grants.check(Path::new("/kept/a")).is_ok());
        assert!(grants.check(Path::new("/once")).is_err());
        grants.forget();
        assert!(Grants::new(Some(file)).check(Path::new("/kept")).is_err());
    }
}
