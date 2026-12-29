//! Everything behind the windows of the desktop app: what they show, the jobs they
//! start, and the files they hand to other programs.
//!
//! The program with the windows only passes requests on. What needs the window system
//! or another program is done by its [`Host`]. This is what it does:
//!
//! 1. It makes an [`App`] with all formats and the first [`Desktop`], which knows what the
//!    program was started for ([`Desktop::intent`]). Each further window gets its own from
//!    [`Desktop::new_window`].
//! 2. It passes the calls of the interface on to the functions of the same name, and
//!    answers itself what concerns only the window: its title, dialogs, text on the
//!    clipboard, addresses to open.
//! 3. It answers requests for the address of the media with [`Desktop::serve`].
//! 4. When the first window is there, it calls [`App::refresh_system`] once, because an
//!    update may have moved the program.
//! 5. It calls [`Desktop::close_window`] for every window and [`Desktop::quit`] at the end.
//!
//! Types and names are those of the contract with the interface,
//! `apps/desktop/src/lib/api/types.ts`; `tests/contract` compares the two. The
//! interface expects a [`Problem`] where a function here returns an [`Error`].
//!
//! All functions block, some of them for seconds, so they do not belong on the thread
//! of the windows.

mod archives;
mod background;
mod intent;
mod job;
mod media;
mod outside;
mod request;
mod run;
mod scan;
mod stream;
pub use scan::ScanReport;

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use babydeer_core::{
    CancelToken, Error, Password, Result,
    charset::CodePage,
    format::{CipherInfo, ExtraInfo, FormatInfo, MethodInfo},
};
use babydeer_platform::{SystemChange, SystemState};
use serde::Serialize;

use crate::{
    App,
    contents::{self, EncodingSample, FolderNode, Found, PathInfo, Row, SearchRequest},
    i18n,
    jobs::{Access, Answer, Ask, Control},
    kinds::FIRST_VOLUME_EXTENSION,
    options::SelfExtractor,
    passwords::SavedPassword,
    recent::Recent,
    settings::Settings,
};

use archives::{Archives, Loaded};
use job::Job;
use outside::Outside;

pub use archives::ArchiveView;
pub use intent::{Intent, files_in};
pub use job::{Checksum, JobEvent, JobResult, Outcome};
pub use media::{MediaResponse, NoPreview, Preview};
pub use outside::Opened;
pub use request::{ArchiveChange, JobRequest, OpenRequest, PasswordChoice};

/// What only the program with the windows can do.
pub trait Host: Send + Sync {
    /// Open a file with its default program, or a folder in the file manager.
    fn open_file(&self, path: &Path) -> Result<()>;
    /// Show a file or folder in the file manager.
    fn reveal(&self, path: &Path) -> Result<()>;
    /// Show an archive in a window of its own. The path may lead into another archive.
    fn open_archive(&self, path: &Path) -> Result<()>;
    /// Put files on the clipboard.
    fn copy_files(&self, files: &[PathBuf]) -> Result<()>;
    /// An entry that was opened with [`Desktop::open_entry`] was changed by its program.
    /// `archive` is the one it was opened from.
    fn entry_changed(&self, archive: u64, entry: &str);
    /// What the system calls files with such a name, e.g. "Batch file".
    fn type_name(&self, _file_name: &str) -> Option<String> {
        None
    }
}

/// Bound the number of rows sent to the window at once.
const MAX_FOUND: usize = 10_000;

/// The backend of one window. Clones belong to the same one.
#[derive(Clone)]
pub struct Desktop {
    shared: Arc<Shared>,
    window: Arc<Window>,
}

/// What all windows of the process have in common.
struct Shared {
    app: App,
    /// Address the window gets pictures, sound and films from.
    media: String,
    archives: Archives,
    outside: Arc<Outside>,
}

struct Window {
    host: Arc<dyn Host>,
    /// As this window knows them. Another one may have changed others.
    settings: Mutex<Option<Settings>>,
    archives: Mutex<HashSet<u64>>,
    jobs: Mutex<HashMap<u64, Arc<Job>>>,
    job_ended: Condvar,
    /// Stops what is not a job when the window is closed.
    closing: CancelToken,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Window {
    fn new(host: Arc<dyn Host>) -> Arc<Self> {
        Arc::new(Window {
            host,
            settings: Mutex::default(),
            archives: Mutex::default(),
            jobs: Mutex::default(),
            job_ended: Condvar::new(),
            closing: CancelToken::new(),
        })
    }

    fn end_job(&self, id: u64) {
        locked(&self.jobs).remove(&id);
        self.job_ended.notify_all();
    }
}

impl std::fmt::Debug for Desktop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Desktop")
            .field("app", &self.shared.app)
            .field("media", &self.shared.media)
            .finish_non_exhaustive()
    }
}

/// The process with its windows.
impl Desktop {
    /// The first window. `media` is the address under which [`Desktop::serve`] answers,
    /// with a slash at the end: `babydeer://localhost/`, or on Windows
    /// `http://babydeer.localhost/`.
    pub fn new(app: App, host: Arc<dyn Host>, media: impl Into<String>) -> Self {
        let cache = app.dirs().ok().map(|dirs| dirs.cache.clone());
        Desktop {
            shared: Arc::new(Shared {
                app,
                media: media.into(),
                archives: Archives::default(),
                outside: Arc::new(Outside::new(cache)),
            }),
            window: Window::new(host),
        }
    }

    /// Another window of the same process.
    pub fn new_window(&self, host: Arc<dyn Host>) -> Self {
        Desktop {
            shared: Arc::clone(&self.shared),
            window: Window::new(host),
        }
    }

    pub fn app(&self) -> &App {
        &self.shared.app
    }

    /// Whether something is being done that would be lost if the window was closed.
    pub fn is_busy(&self) -> bool {
        !locked(&self.window.jobs).is_empty()
    }

    /// Whether the window has to ask before it is closed: a job is running, or a file was
    /// changed by another program and its archive does not have the change. The host is
    /// told about such files at once, not only after the next look at them.
    pub fn has_unfinished_work(&self) -> bool {
        let has_changes = self.shared.outside.has_changes(&self.window.host);
        self.is_busy() || has_changes
    }

    /// Call when the window is closed. Cancels its jobs and waits until they have
    /// cleaned up behind them.
    pub fn close_window(&self) {
        const PATIENCE: Duration = Duration::from_secs(10);
        self.window.closing.cancel();
        let end = Instant::now() + PATIENCE;
        let mut jobs = locked(&self.window.jobs);
        for job in jobs.values() {
            job.cancel();
        }
        while let Some(left) = end.checked_duration_since(Instant::now())
            && !jobs.is_empty()
        {
            let woken = self.window.job_ended.wait_timeout(jobs, left);
            jobs = woken.unwrap_or_else(PoisonError::into_inner).0;
        }
        drop(jobs);
        for archive in locked(&self.window.archives).drain() {
            self.shared.archives.remove(archive);
        }
    }

    /// Call before the process ends. Removes the files that were unpacked for other
    /// programs, except for changed ones that are not in their archive yet.
    pub fn quit(&self) {
        self.shared.outside.clear();
    }

    /// For work the interface waits for.
    fn control(&self) -> Control {
        Control {
            limits: self.settings().extract.limits(),
            cancel: self.window.closing.clone(),
            ..Control::silent()
        }
    }

    fn settings(&self) -> Settings {
        self.shared.app.settings().0
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Startup {
    pub version: &'static str,
    pub platform: &'static str,
    /// Preferred languages of the system, best first.
    pub locales: Vec<String>,
    pub settings: Settings,
    /// The settings of a new installation.
    pub defaults: Settings,
    pub formats: Vec<FormatView>,
    /// Encodings offered for file names.
    pub encodings: &'static [&'static str],
    pub places: Places,
    pub intent: Intent,
}

/// Folders the system knows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Places {
    #[serde(with = "crate::paths")]
    pub downloads: Option<PathBuf>,
    #[serde(with = "crate::paths")]
    pub documents: Option<PathBuf>,
    #[serde(with = "crate::paths")]
    pub desktop: Option<PathBuf>,
}

/// An archive format as the interface knows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FormatView {
    pub id: &'static str,
    pub name: &'static str,
    pub extensions: &'static [&'static str],
    /// `None` if Baby Deer cannot create it.
    pub write: Option<WriteView>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteView {
    pub methods: Vec<MethodView>,
    pub ciphers: Vec<CipherView>,
    pub encrypt_names: bool,
    pub ascii_passwords: bool,
    pub solid: bool,
    pub volumes: bool,
    pub comment: bool,
    pub edit: bool,
    pub multiple_files: bool,
    pub self_extracting: bool,
    pub extra: Vec<ExtraView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MethodView {
    pub id: &'static str,
    pub name: &'static str,
    /// Whether the level makes a difference.
    pub levels: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CipherView {
    pub id: &'static str,
    pub name: &'static str,
    /// Easy to break.
    pub weak: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExtraView {
    pub key: &'static str,
    pub description: &'static str,
}

/// Documents and packages that are ZIP files. They can be changed, but nobody makes a
/// new one with an archiver.
const BASED_ON_ZIP: &str = "zip-based";

impl From<&'static FormatInfo> for FormatView {
    fn from(format: &'static FormatInfo) -> Self {
        let write = format.write.as_ref().filter(|_| format.id != BASED_ON_ZIP);
        FormatView {
            id: format.id,
            name: format.name,
            extensions: format.extensions,
            write: write.map(|caps| WriteView {
                methods: caps
                    .methods
                    .iter()
                    .map(|&MethodInfo { id, name, levels }| MethodView { id, name, levels })
                    .collect(),
                ciphers: caps
                    .encryption
                    .iter()
                    .map(|&CipherInfo { id, name, weak }| CipherView { id, name, weak })
                    .collect(),
                encrypt_names: caps.encrypt_names,
                ascii_passwords: caps.ascii_passwords,
                solid: caps.solid,
                volumes: caps.volumes,
                comment: caps.comment,
                edit: caps.edit,
                multiple_files: caps.multiple_entries,
                self_extracting: SelfExtractor::is_available(format),
                extra: caps
                    .extra
                    .iter()
                    .map(
                        |&ExtraInfo {
                             key, description, ..
                         }| ExtraView { key, description },
                    )
                    .collect(),
            }),
        }
    }
}

/// File types and menus as the system sees them now.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SystemView {
    #[serde(flatten)]
    pub state: SystemState,
    /// What Baby Deer suggests here.
    pub recommended: SystemChange,
}

impl From<SystemState> for SystemView {
    fn from(state: SystemState) -> Self {
        SystemView {
            recommended: SystemChange::recommended(&state),
            state,
        }
    }
}

/// Start and settings.
impl Desktop {
    /// Everything a window needs to show something.
    pub fn startup(&self, places: Places, intent: Intent) -> Startup {
        let app = &self.shared.app;
        let settings = self.settings();
        *locked(&self.window.settings) = Some(settings.clone());
        Startup {
            version: env!("CARGO_PKG_VERSION"),
            platform: if cfg!(windows) {
                "windows"
            } else if cfg!(target_os = "macos") {
                "macos"
            } else {
                "linux"
            },
            locales: i18n::system_locales(),
            settings,
            defaults: Settings::default(),
            formats: app.engine.formats().map(FormatView::from).collect(),
            encodings: CodePage::selectable(),
            places,
            intent,
        }
    }

    /// Save what the window has changed. Changes that were made elsewhere stay.
    pub fn save_settings(&self, settings: &Settings) -> Result<()> {
        let mut known = locked(&self.window.settings);
        let old = known.take().unwrap_or_else(|| self.settings());
        let saved = self.shared.app.save_settings(&old, settings);
        *known = Some(if saved.is_ok() { settings.clone() } else { old });
        saved
    }

    /// Write the settings to a file. Passwords are not among them.
    pub fn export_settings(&self, path: &Path) -> Result<()> {
        self.settings().export(path)
    }

    /// Read them back and save them.
    pub fn import_settings(&self, path: &Path) -> Result<Settings> {
        let old = self.settings();
        let new = old.import(path)?;
        self.shared.app.save_settings(&old, &new)?;
        *locked(&self.window.settings) = Some(new.clone());
        Ok(new)
    }

    pub fn system_state(&self) -> Result<SystemView> {
        self.shared.app.system_state().map(SystemView::from)
    }

    /// Returns the state afterwards. Types the system refused stay with `ours: false`.
    pub fn change_system(&self, change: &SystemChange) -> Result<SystemView> {
        let done = self.shared.app.change_system_to(change)?;
        Ok(done.state.into())
    }

    pub fn open_system_settings(&self) -> Result<()> {
        self.shared.app.open_system_settings()
    }

    pub fn recent(&self) -> Vec<Recent> {
        self.shared.app.recent()
    }

    pub fn clear_recent(&self) -> Result<()> {
        self.shared.app.clear_recent()
    }

    pub fn passwords(&self) -> Result<Vec<SavedPassword>> {
        let names = self.shared.app.vault.names()?.into_iter();
        Ok(names.map(SavedPassword::from).collect())
    }

    pub fn add_password(&self, name: &str, password: &str) -> Result<()> {
        self.shared.app.vault.set(name, &Password::new(password))
    }

    pub fn rename_password(&self, id: &str, name: &str) -> Result<()> {
        self.shared.app.vault.rename(id, name)
    }

    pub fn remove_password(&self, id: &str) -> Result<()> {
        self.shared.app.vault.remove(id).map(drop)
    }
}

/// Archives.
impl Desktop {
    fn archive(&self, id: u64) -> Result<Arc<Loaded>> {
        self.shared.archives.get(id)
    }

    /// Only an open, local archive can be passed to a system tool. The caller
    /// supplies its handle, never the path to run a program on.
    pub fn inspection_path(&self, archive: u64, mount: bool) -> Result<PathBuf> {
        let loaded = self.archive(archive)?;
        let details = &loaded.view.details;
        if !details.inside.is_empty() || details.volumes.len() > 1 || (mount && !details.can_mount)
        {
            return Err(Error::unsupported_operation(
                "a single local file is required",
            ));
        }
        if !std::fs::symlink_metadata(&details.path)?.is_file() {
            return Err(Error::unsupported_operation("not a regular file"));
        }
        Ok(details.path.clone())
    }

    /// Open an archive for looking at it. Nobody is asked for a password: without the
    /// right one, this fails with `password_required` or `wrong_password`.
    pub fn open(&self, request: &OpenRequest) -> Result<ArchiveView> {
        let app = &self.shared.app;
        let access = Access {
            passwords: request.password.iter().cloned().collect(),
            check_passwords: true,
            use_saved: self.settings().use_saved_passwords,
            ask: Ask::Never,
            encoding: request.encoding.clone(),
            ..Access::default()
        };
        let path = std::path::absolute(&request.path).unwrap_or_else(|_| request.path.clone());
        let opened = app.open(&path, &access, &self.control())?;
        // That it opens is more important than that somebody remembers it.
        let _ = app.add_recent(&path, &opened.details.format);
        let loaded = self.shared.archives.add(opened, request.encoding.clone());
        let view = loaded.view.clone();
        locked(&self.window.archives).insert(view.id);
        // The window was closed in the meantime, and nobody else would let go of it.
        if self.window.closing.is_cancelled() {
            self.close(view.id);
            return Err(Error::cancelled());
        }
        Ok(view)
    }

    pub fn close(&self, archive: u64) {
        locked(&self.window.archives).remove(&archive);
        self.shared.archives.remove(archive);
    }

    /// What is in a folder.
    pub fn list(&self, archive: u64, folder: &str) -> Result<Vec<Row>> {
        self.archive(archive)?.rows(folder)
    }

    /// The folders in a folder; none if it does not exist.
    pub fn folders(&self, archive: u64, folder: &str) -> Result<Vec<FolderNode>> {
        Ok(self.archive(archive)?.folders(folder))
    }

    pub fn search(&self, archive: u64, request: &SearchRequest) -> Result<Found> {
        let loaded = self.archive(archive)?;
        if !request.content.is_empty() {
            return self.search_content(&loaded, request, MAX_FOUND);
        }
        Ok(loaded.search(request, MAX_FOUND))
    }

    /// How the names in an archive look with other encodings.
    pub fn preview_encodings(&self, path: &Path) -> Result<Vec<EncodingSample>> {
        const NAMES: usize = 4;
        if let Some(open) = self.shared.archives.at(path) {
            return Ok(open.entries(|entries| contents::preview_encodings(entries, NAMES)));
        }
        let access = Access {
            use_saved: self.settings().use_saved_passwords,
            ask: Ask::Never,
            ..Access::default()
        };
        let opened = self.shared.app.open(path, &access, &self.control())?;
        let entries = opened.archive.entries();
        Ok(contents::preview_encodings(entries, NAMES))
    }
}

/// Files on the disk.
impl Desktop {
    /// Describe files and folders. Folders are counted, which may take a while.
    pub fn inspect(&self, paths: &[PathBuf]) -> Vec<PathInfo> {
        contents::inspect(&self.shared.app.engine, paths, &self.window.closing)
    }

    /// A free name for a new archive made from these files.
    pub fn suggest_output(&self, inputs: &[PathBuf], format: &str) -> Result<PathBuf> {
        let settings = self.settings();
        self.shared.app.suggest_output(inputs, format, &settings)
    }

    /// Where an archive would be extracted to.
    pub fn suggest_destination(&self, archive: &Path) -> PathBuf {
        App::suggest_destination(archive, &self.settings())
    }

    /// Extensions for the dialog in which files are chosen: those of a format, or of all
    /// archives. Without dots, the usual one first.
    pub fn extensions(&self, format: Option<&str>) -> Vec<&'static str> {
        let formats = self.shared.app.engine.formats();
        let wanted = formats.filter(|f| format.is_none_or(|id| f.id == id));
        let mut known = HashSet::new();
        wanted
            .flat_map(|f| f.extensions.iter().copied())
            .chain(format.is_none().then_some(FIRST_VOLUME_EXTENSION))
            .filter(|extension| known.insert(*extension))
            .collect()
    }

    /// Move files to the trash. Stops at the first that has to stay.
    pub fn trash(&self, paths: &[PathBuf]) -> Result<()> {
        paths
            .iter()
            .try_for_each(|path| self.shared.app.trash.trash(path))
    }
}

/// Jobs.
impl Desktop {
    /// Do something in the background. `on_event` is called from other threads, the last
    /// time with the result. Returns the number of the job.
    pub fn start(
        &self,
        request: JobRequest,
        on_event: impl Fn(JobEvent) + Send + Sync + 'static,
    ) -> Result<u64> {
        let job = Arc::new(Job::new());
        let id = job.id;
        locked(&self.window.jobs).insert(id, Arc::clone(&job));
        let window = Arc::clone(&self.window);
        let on_event = move |event: JobEvent| {
            // Whoever hears of the end may close the window at once.
            if matches!(event, JobEvent::Finished { .. }) {
                window.end_job(id);
            }
            on_event(event);
        };
        let desktop = self.clone();
        let started = job.start(on_event, move |listener, cancel| {
            desktop.run(request, listener, cancel)
        });
        if let Err(e) = started {
            self.window.end_job(id);
            return Err(e.into());
        }
        Ok(id)
    }

    /// A job that has just ended is no mistake. There is nothing left to do about it.
    fn with_job(&self, id: u64, change: impl FnOnce(&Job)) {
        let job = locked(&self.window.jobs).get(&id).cloned();
        if let Some(job) = job {
            change(&job);
        }
    }

    /// Answer the question a job is waiting with.
    pub fn answer(&self, job: u64, question: u64, answer: Answer) {
        self.with_job(job, |job| job.answer(question, answer));
    }

    pub fn pause(&self, job: u64) {
        self.with_job(job, |job| job.cancel.pause());
    }

    pub fn resume(&self, job: u64) {
        self.with_job(job, |job| job.cancel.resume());
    }

    pub fn cancel(&self, job: u64) {
        self.with_job(job, Job::cancel);
    }
}

/// The name of a file in an archive, without its folder.
fn last_part(entry: &str) -> &str {
    entry.rsplit('/').next().unwrap_or(entry)
}

/// The folder an entry is in; "" for the root.
fn folder_of(entry: &str) -> &str {
    entry.rsplit_once('/').map_or("", |(folder, _)| folder)
}

/// Whether Baby Deer can open files with such a name.
fn is_archive_name(app: &App, name: &str) -> bool {
    app.engine.format_by_name(name).is_some()
}
