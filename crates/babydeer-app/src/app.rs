//! The engine together with everything around it on this computer.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use babydeer_core::{Archive, Engine, Password, Result, format::FormatInfo};
use babydeer_platform::Programs;

use crate::{
    contents::{ArchiveDetails, Contents},
    dirs::Dirs,
    i18n,
    jobs::{self, Access, Control},
    names,
    nested::{self, Memory},
    passwords::{MemoryVault, SystemVault, Vault},
    problem::Problem,
    recent::{Recent, RecentFile},
    settings::{Destination, Settings, SettingsFile},
    setup::{PretendedSystem, System, ThisSystem},
    store::no_home,
    trash::{FolderTrash, SystemTrash, Trash},
};

/// What both front ends are built on. Clones are cheap and share everything.
#[derive(Clone)]
pub struct App {
    pub(crate) engine: Arc<Engine>,
    dirs: Option<Dirs>,
    pub(crate) vault: Arc<dyn Vault>,
    pub(crate) trash: Arc<dyn Trash>,
    pub(crate) system: Arc<dyn System>,
    pub(crate) programs: Programs,
    /// Hint for the encoding of old archives.
    pub(crate) locale: Option<String>,
    /// What was wrong with the settings. A damaged file is only found once,
    /// because it gets another name then.
    problems: Arc<Mutex<Vec<Problem>>>,
    pub(crate) memory: Arc<Memory>,
}

impl std::fmt::Debug for App {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("App")
            .field("engine", &self.engine)
            .field("dirs", &self.dirs)
            .field("programs", &self.programs)
            .field("locale", &self.locale)
            .finish_non_exhaustive()
    }
}

impl App {
    /// With the settings, the saved passwords and the trash of the user.
    pub fn new(engine: Engine, programs: Programs) -> Self {
        let app = App {
            engine: Arc::new(engine),
            dirs: Dirs::system(),
            vault: Arc::new(SystemVault),
            trash: Arc::new(SystemTrash),
            system: Arc::new(ThisSystem),
            programs,
            locale: None,
            problems: Arc::default(),
            memory: Arc::default(),
        };
        let language = app.settings().0.language;
        let locale = i18n::legacy_locale(language.as_deref(), &i18n::system_locales());
        App { locale, ..app }
    }

    /// Keeps everything in one folder, for tests and trials.
    pub fn in_folder(engine: Engine, folder: &Path) -> Self {
        App {
            engine: Arc::new(engine),
            dirs: Some(Dirs::in_folder(folder)),
            vault: Arc::new(MemoryVault::default()),
            trash: Arc::new(FolderTrash(folder.join("trash"))),
            system: Arc::new(PretendedSystem::default()),
            programs: Programs::default(),
            locale: None,
            problems: Arc::default(),
            memory: Arc::default(),
        }
    }

    /// Keep passwords somewhere else.
    pub fn with_vault(self, vault: Arc<dyn Vault>) -> Self {
        App { vault, ..self }
    }

    pub fn with_trash(self, trash: Arc<dyn Trash>) -> Self {
        App { trash, ..self }
    }

    pub fn with_system(self, system: Arc<dyn System>) -> Self {
        App { system, ..self }
    }

    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// The saved passwords.
    pub fn vault(&self) -> &dyn Vault {
        &*self.vault
    }

    pub fn trash(&self) -> &dyn Trash {
        &*self.trash
    }

    /// Paths of the programs to register with the system.
    pub fn programs(&self) -> &Programs {
        &self.programs
    }

    pub fn dirs(&self) -> Result<&Dirs> {
        self.dirs.as_ref().ok_or_else(no_home)
    }

    pub fn settings_file(&self) -> Result<SettingsFile> {
        Ok(SettingsFile::new(self.dirs()?.config.join("config.json")))
    }

    /// The settings, and what has been wrong with the file they come from since
    /// the start of the program. There are always some, if need be the defaults.
    pub fn settings(&self) -> (Settings, Vec<Problem>) {
        let Ok(file) = self.settings_file() else {
            return Default::default();
        };
        let (settings, new) = file.load();
        let mut problems = self.problems.lock().unwrap_or_else(PoisonError::into_inner);
        for problem in new {
            if !problems.contains(&problem) {
                problems.push(problem);
            }
        }
        (settings, problems.clone())
    }

    /// Save what is different from `old`, so that changes made by another
    /// window or program in the meantime survive.
    pub fn save_settings(&self, old: &Settings, new: &Settings) -> Result<()> {
        self.settings_file()?.save(old, new)?;
        let in_menu = |settings: &Settings| -> Vec<String> {
            let presets = settings.presets.iter().filter(|preset| preset.in_menu);
            presets.map(|preset| preset.name.clone()).collect()
        };
        if old.language != new.language
            || in_menu(old) != in_menu(new)
            || old.extract_presets != new.extract_presets
        {
            // The settings are saved, whatever the system thinks of the menu.
            let _ = self.refresh_system();
        }
        if !new.remember {
            self.clear_recent()?;
        }
        Ok(())
    }

    fn recent_file(&self) -> Result<RecentFile> {
        Ok(RecentFile::new(self.dirs()?.state.join("recent.json")))
    }

    /// Archives opened lately, the last one first.
    pub fn recent(&self) -> Vec<Recent> {
        self.recent_file().map(|f| f.list()).unwrap_or_default()
    }

    /// Note that an archive was opened, unless the user does not want that.
    pub fn add_recent(&self, path: &Path, format: &str) -> Result<()> {
        if !self.settings().0.remember || nested::split(path).is_some() {
            return Ok(());
        }
        self.recent_file()?.add(path, format)
    }

    pub fn clear_recent(&self) -> Result<()> {
        self.recent_file()?.clear()
    }

    /// A format that can be created, by its id or one of its extensions.
    pub fn format(&self, id: &str) -> Result<&'static FormatInfo> {
        let found = self.engine.writable_format(Path::new(""), Some(id));
        found.map(|(_, format)| format)
    }

    /// A free name for a new archive made from these files, where the settings want it.
    pub fn suggest_output(
        &self,
        inputs: &[PathBuf],
        format: &str,
        settings: &Settings,
    ) -> Result<PathBuf> {
        let format = self.format(format)?;
        let mut path = names::suggested_output(&self.engine, inputs, format);
        path = names::named(&path, format, &names::name_pattern(&settings.create));
        if let Destination::Folder { path: folder } = &settings.create.destination {
            path = folder.join(names::file_name(&path));
        }
        let taken = |p: &Path| names::is_taken(&self.engine, p, format, false);
        Ok(names::free_path(&self.engine, &path, taken))
    }

    /// Where an archive is extracted to with these settings.
    pub fn suggest_destination(archive: &Path, settings: &Settings) -> PathBuf {
        match &settings.extract.destination {
            Destination::Beside => nested::folder_of(archive),
            Destination::Folder { path } => path.clone(),
        }
    }

    /// Open an archive for looking at it. As in all jobs, it may also be in another one:
    /// `/home/mina/laptop.7z/Programs/drivers.zip`.
    ///
    /// Blocks while the listener is asked for a password, and for streams while
    /// they are read.
    pub fn open(&self, path: &Path, access: &Access, control: &Control) -> Result<OpenArchive> {
        let opened = jobs::open(self, path, access, control)?;
        let contents = Contents::new(opened.archive.entries());
        Ok(OpenArchive {
            details: contents.describe(
                &opened.archive,
                path.to_path_buf(),
                opened.inside,
                opened.warnings,
            ),
            archive: opened.archive,
            contents,
            password: opened.password,
        })
    }
}

/// An archive somebody is looking at.
#[derive(Debug)]
pub struct OpenArchive {
    pub archive: Archive,
    pub contents: Contents,
    pub details: ArchiveDetails,
    /// The password that turned out to be the right one. Pass it on with jobs
    /// for this archive, so that nobody is asked twice.
    pub password: Option<Password>,
}
