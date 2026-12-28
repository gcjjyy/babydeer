//! What a window is opened for.

use std::{
    ffi::OsString,
    fs,
    path::{Component, Path, PathBuf},
};

use babydeer_platform::{MenuAction, MenuCall, MenuCommand, menu_call};
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};

use super::{Desktop, JobRequest};
use crate::{
    contents::{can_open, is_archive},
    jobs::read_sums,
    nested,
    options::{ConflictPolicy, CreateOptions, FolderMode},
    settings::{Destination, DoubleClick, Settings},
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Intent {
    Home,
    Setup,
    Settings {
        page: Option<String>,
    },
    Open {
        #[serde(with = "crate::paths")]
        path: PathBuf,
    },
    /// Several archives at once: asks what to do with them.
    Archives {
        #[serde(with = "crate::paths")]
        paths: Vec<PathBuf>,
    },
    Create {
        #[serde(with = "crate::paths")]
        inputs: Vec<PathBuf>,
    },
    /// Ask for a destination immediately, even for a single archive.
    #[serde(rename = "extract-to")]
    ExtractTo {
        #[serde(with = "crate::paths")]
        archives: Vec<PathBuf>,
    },
    Convert {
        #[serde(with = "crate::paths")]
        archives: Vec<PathBuf>,
    },
    /// Checksums of files, or of the files a list of checksums names.
    Hash {
        #[serde(with = "crate::paths")]
        files: Vec<PathBuf>,
    },
    /// Started from the right-click menu: runs at once in a small window.
    Task {
        request: Box<JobRequest>,
    },
}

impl Desktop {
    /// What to show if the program is started with these arguments, without its name:
    /// by itself, with files, or from the right-click menu. Relative paths begin at
    /// `folder`.
    ///
    /// On Windows, call it on a thread that does not use COM yet, so not on the one of a
    /// window: the menu passes on what is selected with it.
    pub fn intent(&self, arguments: impl IntoIterator<Item = OsString>, folder: &Path) -> Intent {
        let arguments: Vec<OsString> = arguments.into_iter().collect();
        match menu_call(arguments.iter().cloned()) {
            Some(Ok(call)) => self.intent_of_menu(call, folder),
            // An entry of a menu from another version. There is nothing to be said about
            // it that would help anybody.
            Some(Err(_)) => Intent::Home,
            None => self.intent_for(files_in(&arguments, folder)),
        }
    }

    /// What to show for files that were opened with Baby Deer.
    pub fn intent_for(&self, files: Vec<PathBuf>) -> Intent {
        let settings = self.settings();
        let is_archive = |path: &PathBuf| self.is_archive(path);
        match files.as_slice() {
            [] if settings.setup_done => Intent::Home,
            [] => Intent::Setup,
            // Whoever wants to open a file that is gone has to hear about it. And whoever
            // opens a single document with Baby Deer wants to see what is in it.
            [only] if !only.exists() || self.can_open(only) => {
                match settings.extract.double_click {
                    DoubleClick::Extract if is_archive(only) => extract(files, &settings),
                    _ => Intent::Open { path: only.clone() },
                }
            }
            all if all.iter().all(is_archive) => match settings.extract.double_click {
                DoubleClick::Extract => extract(files, &settings),
                DoubleClick::Open => Intent::Archives { paths: files },
            },
            all if all.iter().all(|path| read_sums(path, None).is_ok()) => Intent::Hash { files },
            _ => Intent::Create { inputs: files },
        }
    }

    fn can_open(&self, path: &Path) -> bool {
        self.is_archive(path) || (path.is_file() && can_open(&self.shared.app.engine, path, true))
    }

    fn is_archive(&self, path: &Path) -> bool {
        // The path may lead into another archive.
        nested::split(path).is_some()
            || (path.is_file() && is_archive(&self.shared.app.engine, path, true))
    }

    fn intent_of_menu(&self, call: MenuCall, folder: &Path) -> Intent {
        let MenuCall { command, mut paths } = call;
        for path in &mut paths {
            *path = without_dots(folder.join(&path));
        }
        if command.is_for_archives() {
            // Windows passes everything that is selected.
            let archives: Vec<PathBuf> = paths
                .iter()
                .filter(|path| self.is_archive(path))
                .cloned()
                .collect();
            if !archives.is_empty() {
                paths = archives;
            }
        }
        let settings = self.settings();
        let with_format = |format: &str| CreateOptions {
            format: format.to_owned(),
            ..settings.create.options.clone()
        };
        let action = match command {
            MenuCommand::Action(action) => action,
            MenuCommand::ExtractPreset(name) => {
                let preset = settings.extract_presets.iter().find(|p| p.name == name);
                // A removed shortcut or disconnected drive calls for a fresh choice.
                let Some(preset) = preset.filter(|p| p.path.is_dir()) else {
                    return Intent::ExtractTo { archives: paths };
                };
                let mut options = settings.extract;
                options.conflicts = preset.conflicts;
                options.trash_archive = false;
                return extract_to(paths, Some(preset.path.clone()), preset.folder, &options);
            }
            MenuCommand::Preset(name) => {
                let preset = settings.presets.iter().find(|preset| preset.name == name);
                return match preset {
                    Some(preset) => self.compress(paths, preset.options.clone(), &settings),
                    None => Intent::Create { inputs: paths },
                };
            }
        };
        match action {
            MenuAction::ExtractHere => extract_beside(paths, FolderMode::Never, &settings),
            MenuAction::ExtractSmart => extract_beside(paths, FolderMode::Smart, &settings),
            MenuAction::ExtractFolder => extract_beside(paths, FolderMode::Always, &settings),
            MenuAction::ExtractTo => Intent::ExtractTo { archives: paths },
            MenuAction::Open => match <[PathBuf; 1]>::try_from(paths) {
                Ok([path]) => Intent::Open { path },
                Err(paths) => Intent::Archives { paths },
            },
            MenuAction::Test => task(JobRequest::Test {
                archives: paths,
                password: None,
            }),
            MenuAction::Convert => Intent::Convert { archives: paths },
            MenuAction::Compress => Intent::Create { inputs: paths },
            MenuAction::CompressZip => self.compress(paths, with_format("zip"), &settings),
            MenuAction::Compress7z => self.compress(paths, with_format("7z"), &settings),
            MenuAction::CompressEach => {
                let options = settings.create.options.clone();
                let output = match &settings.create.destination {
                    Destination::Beside => None,
                    Destination::Folder { path } => Some(path.clone()),
                };
                self.create(paths, output, true, options, &settings)
            }
            MenuAction::Checksums => Intent::Hash { files: paths },
        }
    }

    /// Make an archive without any questions.
    fn compress(
        &self,
        inputs: Vec<PathBuf>,
        options: CreateOptions,
        settings: &Settings,
    ) -> Intent {
        let app = &self.shared.app;
        match app.suggest_output(&inputs, &options.format, settings) {
            Ok(output) => self.create(inputs, Some(output), false, options, settings),
            Err(_) => Intent::Create { inputs },
        }
    }

    fn create(
        &self,
        inputs: Vec<PathBuf>,
        output: Option<PathBuf>,
        each: bool,
        options: CreateOptions,
        settings: &Settings,
    ) -> Intent {
        let Ok(format) = self.shared.app.format(&options.format) else {
            return Intent::Create { inputs };
        };
        task(JobRequest::Create {
            inputs,
            output,
            each,
            options: options.fitted_to(format),
            password: None,
            saved_password: None,
            comment: None,
            exclude: settings.create.exclude.clone(),
            self_extracting: None,
            conflicts: ConflictPolicy::Rename,
        })
    }
}

fn task(request: JobRequest) -> Intent {
    Intent::Task {
        request: Box::new(request),
    }
}

/// Extract archives as the settings say.
fn extract(archives: Vec<PathBuf>, settings: &Settings) -> Intent {
    let destination = match &settings.extract.destination {
        Destination::Beside => None,
        Destination::Folder { path } => Some(path.clone()),
    };
    extract_to(
        archives,
        destination,
        settings.extract.folder,
        &settings.extract,
    )
}

fn extract_beside(archives: Vec<PathBuf>, folder: FolderMode, settings: &Settings) -> Intent {
    extract_to(archives, None, folder, &settings.extract)
}

fn extract_to(
    archives: Vec<PathBuf>,
    destination: Option<PathBuf>,
    folder: FolderMode,
    settings: &crate::settings::ExtractSettings,
) -> Intent {
    task(JobRequest::Extract {
        archives,
        entries: None,
        base: None,
        destination,
        folder,
        conflicts: settings.conflicts,
        password: None,
        encoding: None,
        open_folder: settings.open_folder,
        trash_archive: settings.trash_archive,
    })
}

/// The files among the arguments of a program that was started without a menu. Relative
/// paths begin at `folder`.
pub fn files_in(arguments: &[OsString], folder: &Path) -> Vec<PathBuf> {
    let files = arguments.iter().filter_map(|one| file_of(one, folder));
    files.collect()
}

/// The file an argument stands for, or `None` for options, of which there are none.
fn file_of(argument: &OsString, folder: &Path) -> Option<PathBuf> {
    let text = argument.to_str().unwrap_or_default();
    if let Some(address) = text.strip_prefix("file://") {
        let path = address.find('/').and_then(|start| address.get(start..))?;
        // "file:///C:/Users/mina/a.zip"
        let path = if cfg!(windows) {
            path.trim_start_matches('/')
        } else {
            path
        };
        return Some(from_bytes(percent_decode_str(path).collect()));
    }
    let path = without_dots(folder.join(argument));
    (!text.starts_with('-') || path.exists()).then_some(path)
}

/// A path without `..`, whose text says where it leads. Windows does not follow links before
/// it goes up, the others do.
fn without_dots(path: PathBuf) -> PathBuf {
    if !path.components().any(|part| part == Component::ParentDir) {
        return path;
    }
    let known = match (path.parent(), path.file_name()) {
        _ if cfg!(windows) => std::path::absolute(&path),
        // The file itself may be a link, or gone.
        (Some(folder), Some(name)) => fs::canonicalize(folder).map(|folder| folder.join(name)),
        _ => fs::canonicalize(&path),
    };
    known.unwrap_or(path)
}

#[cfg(unix)]
fn from_bytes(path: Vec<u8>) -> PathBuf {
    <OsString as std::os::unix::ffi::OsStringExt>::from_vec(path).into()
}

#[cfg(not(unix))]
fn from_bytes(path: Vec<u8>) -> PathBuf {
    String::from_utf8_lossy(&path).into_owned().into()
}
