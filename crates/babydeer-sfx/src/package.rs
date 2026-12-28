//! What the program carries with it, and how it gets out.

use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use babydeer_core::{
    Archive, Ctx, Engine, Error, ErrorCode, Result,
    engine::{concat_files, program_end},
    extract::{
        Conflict, ConflictPolicy, ConflictResolver, ExtractOptions, ExtractReport, FolderMode,
        Resolution,
    },
    format::{Input, OpenOptions, program_volume_name},
    password::Passwords,
    source::{SharedSource, SourceExt},
};
use babydeer_sfx::{Config, KnownFolder, split_folder};
use tempfile::TempDir;

use crate::place;

/// Settings and archive.
#[derive(Clone)]
pub struct Package {
    pub config: Config,
    program: PathBuf,
    archive: SharedSource,
}

/// What the user wants.
pub struct Order {
    pub folder: PathBuf,
    /// The folder is only for the time that the started program runs.
    pub temporary: bool,
    pub passwords: Arc<Passwords>,
    pub resolver: Arc<dyn ConflictResolver>,
    /// Start what the settings name.
    pub run: bool,
}

/// What has become of it.
pub struct Outcome {
    pub report: ExtractReport,
    /// The file to start. It was extracted a moment ago; anything else that happens to
    /// be in its place is never started.
    pub run: Option<PathBuf>,
    /// Deletes the folder as soon as it is dropped.
    pub temporary: Option<TempDir>,
}

impl Package {
    /// Look into a self-extracting archive. All its volumes have to be there.
    pub fn open(program: &Path) -> Result<Package> {
        let mut files = vec![program.to_owned()];
        // The name may have become another one, but then all of them must have it.
        for index in 1.. {
            let next = program_volume_name(program, index);
            if !next.is_file() {
                break;
            }
            files.push(next);
        }
        let source = concat_files(&files)?;
        let end = program_end(&source).unwrap_or_default();
        let (config, start) = Config::read(&source, end)?.unwrap_or((Config::default(), end));
        if start >= source.size() {
            return Err(Error::new(
                ErrorCode::UnknownFormat,
                "this program contains no archive",
            ));
        }
        Ok(Package {
            config,
            program: program.to_owned(),
            archive: source.slice(start, source.size() - start)?,
        })
    }

    #[cfg(windows)]
    pub fn program(&self) -> &Path {
        &self.program
    }

    /// Name without extension.
    pub fn name(&self) -> String {
        let name = self.program.file_stem().unwrap_or(OsStr::new("Baby Deer"));
        name.to_string_lossy().into_owned()
    }

    pub fn title(&self) -> String {
        let title = Some(self.config.title.clone());
        title
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| self.name())
    }

    /// Whether the files are only needed for starting a program.
    pub fn is_temporary(&self) -> bool {
        let folder = split_folder(&self.config.folder);
        self.config.run.is_some() && matches!(folder, Ok((Some(KnownFolder::Temp), _)))
    }

    fn archive(&self, passwords: Arc<Passwords>, ctx: &Ctx) -> Result<Archive> {
        let mut handlers = babydeer_zip::handlers();
        handlers.extend(babydeer_7z::handlers());
        handlers.extend(babydeer_egg::handlers());
        handlers.extend(babydeer_alz::handlers());
        let input = Input {
            source: Arc::clone(&self.archive),
            path: Some(self.program.clone()),
            name: self.name(),
            origin: Input::from_path(&self.program)?.origin,
        };
        let options = OpenOptions {
            passwords,
            ..OpenOptions::default()
        };
        Engine::new(handlers).open_input(input, &options, ctx)
    }

    /// The folder to suggest. Only an archive that is damaged is an error, not a missing
    /// password.
    pub fn suggested_folder(
        &self,
        known: impl Fn(KnownFolder) -> Option<PathBuf>,
    ) -> Result<PathBuf> {
        let archive = match self.archive(Arc::default(), &Ctx::builder().build()) {
            Ok(archive) => Some(archive),
            Err(e) if e.code() == ErrorCode::PasswordRequired => None,
            Err(e) => return Err(e),
        };
        let entries = archive.as_ref().map(Archive::entries);
        place::suggested(&self.config, &self.program, entries, known)
    }

    pub fn extract(&self, order: &Order, ctx: &Ctx) -> Result<Outcome> {
        let mut archive = self.archive(Arc::clone(&order.passwords), ctx)?;
        let run = self.config.run.as_ref().filter(|_| order.run);
        // The last one of equal names counts.
        let run = run.map(|name| {
            let is_it = |entry: &&babydeer_core::Entry| entry.path == *name && entry.is_file();
            let entry = archive.entries().iter().rev().find(is_it);
            entry.map(|entry| entry.index).ok_or_else(|| {
                Error::new(
                    ErrorCode::NotFound,
                    "the program to start is not in the archive",
                )
                .with_entry(name.clone())
            })
        });
        let run = run.transpose()?;

        let mut folder = order.folder.clone();
        let mut temporary = None;
        if order.temporary {
            // Its name is new, so nobody has put anything there in advance.
            let parent = folder.parent().unwrap_or(&folder);
            fs::create_dir_all(parent)?;
            let prefix = format!("{}-", folder.file_name().unwrap_or_default().display());
            let new = tempfile::Builder::new()
                .prefix(&prefix)
                .tempdir_in(parent)?;
            folder = new.path().to_owned();
            temporary = Some(new);
        }
        let resolver = Arc::new(Watched {
            resolver: Arc::clone(&order.resolver),
            entry: run,
            replaced: Mutex::new(true),
        });
        let options = ExtractOptions {
            folder: FolderMode::Never,
            conflicts: ConflictPolicy::Ask(Arc::clone(&resolver) as Arc<dyn ConflictResolver>),
            ..ExtractOptions::new(&folder)
        };
        let report = archive.extract(&options, ctx)?;
        if temporary.is_none()
            && report.files == 0
            && let Some(denied) = report
                .failures
                .iter()
                .find(|failure| failure.code == ErrorCode::PermissionDenied)
        {
            return Err(Error::new(denied.code, denied.message.clone()).with_path(&folder));
        }
        let is_there = report.is_complete() && resolver.is_replaced();
        let run = run
            .filter(|_| is_there)
            .and_then(|index| archive.entries().get(index))
            .and_then(|entry| place::target(&report.dest, &entry.path));
        Ok(Outcome {
            report,
            run,
            temporary,
        })
    }
}

/// Remembers whether the user wanted to keep a file in the place of the one to start.
struct Watched {
    resolver: Arc<dyn ConflictResolver>,
    entry: Option<usize>,
    replaced: Mutex<bool>,
}

impl Watched {
    fn is_replaced(&self) -> bool {
        *self.replaced.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl ConflictResolver for Watched {
    fn resolve(&self, conflict: &Conflict<'_>) -> Resolution {
        let answer = self.resolver.resolve(conflict);
        if self.entry == Some(conflict.entry.index) && answer != Resolution::Overwrite {
            *self.replaced.lock().unwrap_or_else(PoisonError::into_inner) = false;
        }
        answer
    }
}
