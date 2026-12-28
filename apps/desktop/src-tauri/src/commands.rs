//! The calls of the contract, `src/lib/api/types.ts`. Their names and those of the
//! arguments are the same as there; `src/lib/api/tauri.test.ts` compares the two. What is
//! behind them is in `babydeer_app::desktop`.
//!
//! A page may call only what is listed in `capabilities/windows.json`. All of it works
//! in the background: what blocks the thread of the windows freezes all of them.

use std::{
    path::PathBuf,
    sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard, atomic::Ordering, mpsc},
    time::Duration,
};

use babydeer_app::{
    Problem, Recent,
    contents::{EncodingSample, FolderNode, Found, PathInfo, Row, SearchRequest},
    desktop::{
        ArchiveView, Desktop, Intent, JobEvent, JobRequest, OpenRequest, Opened, Places, Preview,
        Startup, SystemView,
    },
    jobs::Answer,
    passwords::SavedPassword,
    paths,
    settings::Settings,
};
use babydeer_core::{Error, Result};
use babydeer_platform::SystemChange;
use tauri::{
    Manager, WebviewWindow,
    ipc::Channel,
    path::BaseDirectory,
    window::{ProgressBarState, ProgressBarStatus},
};
use tauri_plugin_dialog::{
    DialogExt, FileDialogBuilder, FilePath, MessageDialogButtons, MessageDialogKind,
};

use crate::{
    clipboard,
    grants::Grants,
    host,
    windows::{self, Window, problem},
};

type Reply<T> = std::result::Result<T, Problem>;

/// Two windows can request a restart or shutdown at the same time. Reserve
/// that action until its dialog, download and installer have finished.
static SYSTEM_CHANGE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

// Starting a job registers it with the window before releasing this lock.
// A final idle check and installation must be indivisible with respect to
// new jobs and deliveries. Downloads and confirmation dialogs do not block work.
static WORK: RwLock<()> = RwLock::new(());

pub(crate) fn begin_work() -> Result<RwLockReadGuard<'static, ()>> {
    WORK.try_read().map_err(|_| Error::cancelled())
}

struct SystemAction;

impl SystemAction {
    fn reserve() -> Result<Self> {
        SYSTEM_CHANGE
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| Self)
            .map_err(|_| Error::cancelled())
    }

    fn commit(&self) -> Result<RwLockWriteGuard<'static, ()>> {
        WORK.try_write().map_err(|_| Error::cancelled())
    }
}

impl Drop for SystemAction {
    fn drop(&mut self) {
        SYSTEM_CHANGE.store(false, Ordering::Release);
    }
}

/// The only address a page may open in the browser.
const WEBSITE: &str = "https://github.com/gcjjyy/babydeer";

/// Do something in the background with the application layer of this window.
async fn run<T: Send + 'static>(
    window: &WebviewWindow,
    action: impl FnOnce(&Desktop) -> Result<T> + Send + 'static,
) -> Reply<T> {
    with_window(window, move |state, _| action(&state.desktop)).await
}

/// The same for what needs to know more about the window.
async fn with_window<T: Send + 'static>(
    window: &WebviewWindow,
    action: impl FnOnce(&Arc<Window>, &WebviewWindow) -> Result<T> + Send + 'static,
) -> Reply<T> {
    let window = window.clone();
    let done = tauri::async_runtime::spawn_blocking(move || {
        let state = windows::of(&window).ok_or_else(Error::cancelled)?;
        action(&state, &window)
    });
    done.await.map_err(problem)?.map_err(Problem::from)
}

fn grants(window: &WebviewWindow) -> &Grants {
    &windows::all(window.app_handle()).inner().grants
}

fn all_paths(texts: &[String]) -> Vec<PathBuf> {
    texts.iter().map(|text| paths::from_text(text)).collect()
}

fn all_texts(files: &[PathBuf]) -> Vec<String> {
    files.iter().map(|path| paths::to_text(path)).collect()
}

// Start and settings

#[tauri::command]
pub async fn startup(window: WebviewWindow) -> Reply<Startup> {
    with_window(&window, |state, window| {
        let folder = |place| window.app_handle().path().resolve("", place).ok();
        let places = Places {
            downloads: folder(BaseDirectory::Download),
            documents: folder(BaseDirectory::Document),
            desktop: folder(BaseDirectory::Desktop),
        };
        for place in [&places.downloads, &places.documents, &places.desktop] {
            place
                .iter()
                .for_each(|folder| grants(window).folder(folder));
        }
        let startup = state.desktop.startup(places, state.intent());
        // The command line may have changed them.
        grants(window).settings(&startup.settings);
        Ok(startup)
    })
    .await
}

/// The first view has been drawn, and the page listens to events.
#[tauri::command]
pub async fn ready(window: WebviewWindow) -> Reply<()> {
    windows::ready(&window);
    Ok(())
}

#[tauri::command]
pub async fn save_settings(window: WebviewWindow, settings: Settings) -> Reply<()> {
    with_window(&window, move |state, window| {
        grants(window).check_settings(&settings)?;
        // A page cannot silently turn a manual update into an unattended restart.
        if settings.auto_install_updates && settings.check_updates {
            let previous = state.desktop.app().settings().0;
            if !(previous.auto_install_updates && previous.check_updates) {
                let texts = windows::texts(state.desktop.app());
                let confirmed = window
                    .dialog()
                    .message(texts.text("settings.autoInstallUpdates", &[]))
                    .title("Baby Deer")
                    .buttons(MessageDialogButtons::OkCancelCustom(
                        texts.text("common.yes", &[]),
                        texts.text("common.cancel", &[]),
                    ))
                    .parent(window)
                    .blocking_show();
                if !confirmed {
                    return Err(Error::cancelled());
                }
            }
        }
        state.desktop.save_settings(&settings)?;
        windows::set_theme(window.app_handle(), settings.theme);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn system_state(window: WebviewWindow) -> Reply<SystemView> {
    run(&window, Desktop::system_state).await
}

#[tauri::command]
pub async fn change_system(window: WebviewWindow, change: SystemChange) -> Reply<SystemView> {
    run(&window, move |desktop| desktop.change_system(&change)).await
}

#[tauri::command]
pub async fn open_system_settings(window: WebviewWindow) -> Reply<()> {
    run(&window, Desktop::open_system_settings).await
}

#[tauri::command]
pub async fn power(window: WebviewWindow, action: crate::power::Power) -> Reply<()> {
    with_window(&window, move |state, window| {
        let reserved = SystemAction::reserve()?;
        let texts = windows::texts(state.desktop.app());
        let windows = windows::all(window.app_handle());
        if windows.has_unfinished_work() {
            return Err(Error::cancelled());
        }
        let confirmed = window
            .dialog()
            .message(texts.text(action.question(), &[]))
            .title("Baby Deer")
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancelCustom(
                texts.text("common.yes", &[]),
                texts.text("common.cancel", &[]),
            ))
            .parent(window)
            .blocking_show();
        if confirmed {
            let _idle = reserved.commit()?;
            if !windows.has_unfinished_work() {
                action.request()?;
            }
        }
        Ok(())
    })
    .await
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateMode {
    Check,
    Install,
    Prepare,
    Apply,
    Discard,
}

pub struct StagedUpdate {
    update: tauri_plugin_updater::Update,
    bytes: Vec<u8>,
    ready: std::time::Instant,
}

/// The web view never selects the endpoint, package, version or signing key.
/// A staged package belongs to one window and is consumed once.
#[tauri::command]
pub async fn check_update(window: WebviewWindow, mode: UpdateMode) -> Reply<Option<String>> {
    use tauri_plugin_updater::UpdaterExt;
    let state = windows::of(&window).ok_or_else(|| Problem::from(Error::cancelled()))?;
    let staged = || {
        state
            .update
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    if mode == UpdateMode::Discard {
        staged().take();
        return Ok(None);
    }
    let automatic = matches!(mode, UpdateMode::Prepare | UpdateMode::Apply);
    let allowed = || windows::all(window.app_handle()).automatic_update_allowed(window.label());
    if mode == UpdateMode::Prepare && !allowed() {
        return Ok(None);
    }
    if mode == UpdateMode::Apply {
        let reserved = SystemAction::reserve().map_err(Problem::from)?;
        let package = staged()
            .take()
            .ok_or_else(|| Problem::from(Error::cancelled()))?;
        if package.ready.elapsed() < Duration::from_secs(10)
            || !allowed()
            || !window.is_focused().unwrap_or(false)
        {
            return Err(Error::cancelled().into());
        }
        return install_verified(window, reserved, package.update, package.bytes, true).await;
    }
    let updater = window
        .app_handle()
        .updater_builder()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(problem)?;
    let Some(mut update) = updater.check().await.map_err(problem)? else {
        return Ok(None);
    };
    if mode == UpdateMode::Check {
        return Ok(Some(update.version));
    }
    let reserved = SystemAction::reserve().map_err(Problem::from)?;
    let prefix = format!("{WEBSITE}/releases/download/v{}/", update.version);
    if !update.download_url.as_str().starts_with(&prefix) {
        return Err(problem("unexpected update location"));
    }
    let version = update.version.clone();
    let confirmed = automatic
        || with_window(&window, move |state, window| {
            let texts = windows::texts(state.desktop.app());
            if windows::all(window.app_handle()).has_unfinished_work() {
                return Err(Error::cancelled());
            }
            Ok(window
                .dialog()
                .message(texts.text("settings.updateConfirm", &[("version", version.into())]))
                .title("Baby Deer")
                .buttons(MessageDialogButtons::OkCancelCustom(
                    texts.text("common.yes", &[]),
                    texts.text("common.cancel", &[]),
                ))
                .parent(window)
                .blocking_show())
        })
        .await?;
    if !confirmed {
        return Ok(Some(update.version));
    }
    update.timeout = Some(Duration::from_secs(600));
    // download() verifies the package signature and the signed version before returning.
    let bytes = update.download(|_, _| {}, || {}).await.map_err(problem)?;
    if automatic {
        if !allowed() {
            return Ok(None);
        }
        let version = update.version.clone();
        *staged() = Some(StagedUpdate {
            update,
            bytes,
            ready: std::time::Instant::now(),
        });
        return Ok(Some(version));
    }
    install_verified(window, reserved, update, bytes, false).await
}

async fn install_verified(
    window: WebviewWindow,
    reserved: SystemAction,
    update: tauri_plugin_updater::Update,
    bytes: Vec<u8>,
    automatic: bool,
) -> Reply<Option<String>> {
    tauri::async_runtime::spawn_blocking(move || {
        let _idle = reserved.commit().map_err(Problem::from)?;
        if windows::of(&window).is_none()
            || windows::all(window.app_handle()).has_unfinished_work()
            || (automatic
                && !windows::all(window.app_handle()).automatic_update_allowed(window.label()))
        {
            return Err(problem("work in progress"));
        }
        #[cfg(target_os = "linux")]
        install_linux(&update, &bytes)?;
        #[cfg(not(target_os = "linux"))]
        update.install(bytes).map_err(problem)?;
        window.app_handle().restart()
    })
    .await
    .map_err(problem)?
}

/// On a packaged Linux installation, leave authentication entirely to the
/// system. In particular, do not ask for a password again after cancellation.
#[cfg(target_os = "linux")]
fn install_linux(update: &tauri_plugin_updater::Update, bytes: &[u8]) -> Reply<()> {
    use std::os::unix::fs::PermissionsExt;
    use tauri::utils::{config::BundleType, platform::bundle_type};

    let (program, argument, name) = match bundle_type() {
        Some(BundleType::Deb) => ("/usr/bin/dpkg", "-i", "babydeer.deb"),
        Some(BundleType::Rpm) => ("/usr/bin/rpm", "-U", "babydeer.rpm"),
        _ => return update.install(bytes).map_err(problem),
    };
    update.verify(bytes).map_err(problem)?;
    let dir = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")
        .map_err(problem)?;
    let path = dir.path().join(name);
    std::fs::write(&path, bytes).map_err(problem)?;
    let status = std::process::Command::new("/usr/bin/pkexec")
        .args([program, argument])
        .arg(path)
        .status()
        .map_err(problem)?;
    if status.success() {
        Ok(())
    } else if status.code() == Some(126) {
        Err(Error::cancelled().into())
    } else {
        Err(problem(status))
    }
}

#[tauri::command]
pub async fn inspect_archive(
    window: WebviewWindow,
    archive: u64,
    action: crate::inspection::Inspection,
) -> Reply<()> {
    with_window(&window, move |state, window| {
        let mount = matches!(action, crate::inspection::Inspection::Mount);
        let path = state.desktop.inspection_path(archive, mount)?;
        grants(window).check(&path)?;
        let texts = windows::texts(state.desktop.app());
        let confirmed = window
            .dialog()
            .message(path.to_string_lossy())
            .title(texts.text(action.label(), &[]))
            .buttons(MessageDialogButtons::OkCancelCustom(
                texts.text("common.yes", &[]),
                texts.text("common.cancel", &[]),
            ))
            .parent(window)
            .blocking_show();
        if confirmed && state.desktop.inspection_path(archive, mount)? == path {
            let _work = begin_work()?;
            let fallback = || texts.text(action.run(&path), &[]);
            #[cfg(windows)]
            let report = if !mount {
                crate::inspection::scan_members(&state.desktop, archive, &texts)?.unwrap_or_else(
                    || {
                        format!(
                            "{}\n\n{}",
                            fallback(),
                            texts.text("settings.scanContainer", &[])
                        )
                    },
                )
            } else {
                fallback()
            };
            #[cfg(not(windows))]
            let report = fallback();
            window
                .dialog()
                .message(report)
                .title(texts.text(action.label(), &[]))
                .parent(window)
                .blocking_show();
        }
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn export_settings(window: WebviewWindow, path: String) -> Reply<()> {
    with_window(&window, move |state, window| {
        let path = paths::from_text(&path);
        grants(window).check(&path)?;
        state.desktop.export_settings(&path)
    })
    .await
}

#[tauri::command]
pub async fn import_settings(window: WebviewWindow, path: String) -> Reply<Settings> {
    with_window(&window, move |state, window| {
        let path = paths::from_text(&path);
        grants(window).check_picked(&path)?;
        let settings = state.desktop.import_settings(&path)?;
        grants(window).settings(&settings);
        windows::set_theme(window.app_handle(), settings.theme);
        Ok(settings)
    })
    .await
}

#[tauri::command]
pub async fn licences() -> &'static str {
    include_str!(concat!(env!("OUT_DIR"), "/licences.txt"))
}

#[tauri::command]
pub async fn recent(window: WebviewWindow) -> Reply<Vec<Recent>> {
    with_window(&window, |state, window| {
        let recent = state.desktop.recent();
        grants(window).files(recent.iter().map(|one| &one.path));
        Ok(recent)
    })
    .await
}

#[tauri::command]
pub async fn clear_recent(window: WebviewWindow) -> Reply<()> {
    grants(&window).forget();
    run(&window, Desktop::clear_recent).await
}

// Archives

#[tauri::command]
pub async fn open(window: WebviewWindow, request: OpenRequest) -> Reply<ArchiveView> {
    with_window(&window, move |state, window| {
        state.touch();
        grants(window).check(&request.path)?;
        state.desktop.open(&request)
    })
    .await
}

#[tauri::command]
pub async fn close(window: WebviewWindow, archive: u64) -> Reply<()> {
    run(&window, move |desktop| {
        desktop.close(archive);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn list(window: WebviewWindow, archive: u64, folder: String) -> Reply<Vec<Row>> {
    run(&window, move |desktop| desktop.list(archive, &folder)).await
}

#[tauri::command]
pub async fn folders(
    window: WebviewWindow,
    archive: u64,
    folder: String,
) -> Reply<Vec<FolderNode>> {
    run(&window, move |desktop| desktop.folders(archive, &folder)).await
}

#[tauri::command]
pub async fn search(window: WebviewWindow, archive: u64, request: SearchRequest) -> Reply<Found> {
    run(&window, move |desktop| desktop.search(archive, &request)).await
}

#[tauri::command]
pub async fn preview(window: WebviewWindow, archive: u64, entry: String) -> Reply<Preview> {
    run(&window, move |desktop| desktop.preview(archive, &entry)).await
}

#[tauri::command]
pub async fn open_entry(
    window: WebviewWindow,
    archive: u64,
    entry: String,
    confirmed: bool,
) -> Reply<Opened> {
    with_window(&window, move |state, window| {
        let opened = state.desktop.open_entry(archive, &entry, false)?;
        match &opened {
            Opened::Program { name, .. } if confirmed && may_run(window, name) => {
                state.desktop.open_entry(archive, &entry, true)
            }
            _ => Ok(opened),
        }
    })
    .await
}

/// The page has asked already, but it is the page that shows what strangers have made. This
/// is the only call that starts a program of theirs, so the system asks once more.
fn may_run(window: &WebviewWindow, name: &str) -> bool {
    let texts = windows::texts(windows::all(window.app_handle()).app());
    let buttons = MessageDialogButtons::OkCancelCustom(
        texts.text("archive.runAnyway", &[]),
        texts.text("common.cancel", &[]),
    );
    let dialog = window
        .dialog()
        .message(texts.text("archive.programHint", &[]));
    dialog
        .title(texts.text("archive.isProgram", &[("name", name.into())]))
        .kind(MessageDialogKind::Warning)
        .buttons(buttons)
        .parent(window)
        .blocking_show()
}

#[tauri::command]
pub async fn preview_encodings(window: WebviewWindow, path: String) -> Reply<Vec<EncodingSample>> {
    with_window(&window, move |state, window| {
        let path = paths::from_text(&path);
        grants(window).check(&path)?;
        state.desktop.preview_encodings(&path)
    })
    .await
}

/// Prepare a native file promise when supported. Otherwise unpack the files
/// into private storage before handing them to the file manager.
#[tauri::command]
pub async fn prepare_drag(window: WebviewWindow, archive: u64, entries: Vec<String>) -> Reply<()> {
    with_window(&window, move |state, _| {
        let _work = begin_work()?;
        #[cfg(any(windows, target_os = "macos"))]
        if crate::promises::prepare(state, archive, &entries)? {
            return Ok(());
        }
        let files = state.desktop.take_out(archive, &entries)?;
        state.set_dragged(files);
        Ok(())
    })
    .await
}

/// To be called while the button of the mouse is still down. Ends when the files have been
/// dropped.
#[tauri::command]
pub async fn start_drag(window: WebviewWindow) -> Reply<()> {
    with_window(&window, |state, window| {
        let _work = begin_work()?;
        #[cfg(any(windows, target_os = "macos"))]
        if let Some(result) = crate::promises::start(state, window) {
            return result;
        }
        let files = state.take_dragged();
        if files.is_empty() {
            return Ok(());
        }
        state.dragging.store(true, Ordering::Relaxed);
        let dropped = drag_out(window, files);
        state.dragging.store(false, Ordering::Relaxed);
        dropped
    })
    .await
}

fn drag_out(window: &WebviewWindow, files: Vec<PathBuf>) -> Result<()> {
    /// Whoever drags files for longer has forgotten them.
    const PATIENCE: Duration = Duration::from_secs(600);
    let failed = |e: &dyn std::fmt::Display| Error::internal(e.to_string());
    let (sender, receiver) = mpsc::channel();
    let target = window.clone();
    let started = window.run_on_main_thread(move || {
        #[cfg(target_os = "linux")]
        let target = match target.gtk_window() {
            Ok(target) => target,
            Err(e) => return drop(sender.send(Err(e.to_string()))),
        };
        let done = sender.clone();
        let started = drag::start_drag(
            &target,
            drag::DragItem::Files(files),
            drag::Image::Raw(include_bytes!("../icons/32x32.png").to_vec()),
            move |_, _| drop(done.send(Ok(()))),
            drag::Options::default(),
        );
        if let Err(e) = started {
            let _ = sender.send(Err(e.to_string()));
        }
    });
    started.map_err(|e| failed(&e))?;
    match receiver.recv_timeout(PATIENCE) {
        Ok(Err(e)) => Err(failed(&e)),
        _ => Ok(()),
    }
}

// Files on the disk

#[tauri::command]
pub async fn inspect(window: WebviewWindow, paths: Vec<String>) -> Reply<Vec<PathInfo>> {
    with_window(&window, move |state, window| {
        state.touch();
        let paths = all_paths(&paths);
        grants(window).check_all(&paths)?;
        Ok(state.desktop.inspect(&paths))
    })
    .await
}

#[tauri::command]
pub async fn suggest_output(
    window: WebviewWindow,
    inputs: Vec<String>,
    format: String,
) -> Reply<String> {
    with_window(&window, move |state, window| {
        let inputs = all_paths(&inputs);
        grants(window).check_all(&inputs)?;
        let output = state.desktop.suggest_output(&inputs, &format)?;
        Ok(paths::to_text(&output))
    })
    .await
}

#[tauri::command]
pub async fn suggest_destination(window: WebviewWindow, archive: String) -> Reply<String> {
    with_window(&window, move |state, window| {
        let archive = paths::from_text(&archive);
        grants(window).check(&archive)?;
        let folder = state.desktop.suggest_destination(&archive);
        Ok(paths::to_text(&folder))
    })
    .await
}

// Jobs

/// Returns the number of the job at once. Everything else comes through `events`.
#[tauri::command]
pub async fn start(
    window: WebviewWindow,
    request: JobRequest,
    events: Channel<JobEvent>,
) -> Reply<u64> {
    with_window(&window, move |state, window| {
        let _work = begin_work()?;
        state.touch();
        grants(window).check_job(&request)?;
        let window = window.clone();
        let can_attach = matches!(
            request,
            JobRequest::Create { .. } | JobRequest::Convert { .. }
        );
        let owner = Arc::downgrade(state);
        state.desktop.start(request, move |event| {
            if let JobEvent::Finished { result } = &event
                && let Some(owner) = owner.upgrade()
            {
                let attachments =
                    if can_attach && result.outcome == babydeer_app::desktop::Outcome::Done {
                        crate::mail::Attachments::of(&result.outputs)
                    } else {
                        None
                    };
                *owner
                    .attachments
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = attachments;
            }
            show_progress(&window, &event);
            // It fails if the window is gone.
            let _ = events.send(event);
        })
    })
    .await
}

/// In the task bar or the dock, where the system has something like that.
fn show_progress(window: &WebviewWindow, event: &JobEvent) {
    let (status, progress) = match event {
        JobEvent::Progress(now) => {
            // Between 0 and 1.
            let percent = (now.fraction * 100.0) as u64;
            (ProgressBarStatus::Normal, Some(percent.min(100)))
        }
        JobEvent::Question { .. } => (ProgressBarStatus::Paused, None),
        JobEvent::Finished { .. } => (ProgressBarStatus::None, None),
    };
    let state = ProgressBarState {
        status: Some(status),
        progress,
    };
    let _ = window.set_progress_bar(state);
}

#[tauri::command]
pub async fn answer(window: WebviewWindow, job: u64, question: u64, answer: Answer) -> Reply<()> {
    on_job(&window, move |desktop| {
        desktop.answer(job, question, answer)
    })
}

#[tauri::command]
pub async fn pause(window: WebviewWindow, job: u64) -> Reply<()> {
    on_job(&window, |desktop| desktop.pause(job))
}

#[tauri::command]
pub async fn resume(window: WebviewWindow, job: u64) -> Reply<()> {
    on_job(&window, |desktop| desktop.resume(job))
}

#[tauri::command]
pub async fn cancel(window: WebviewWindow, job: u64) -> Reply<()> {
    on_job(&window, |desktop| desktop.cancel(job))
}

/// These do not take any time, and have to work when everything else is busy.
fn on_job(window: &WebviewWindow, action: impl FnOnce(&Desktop)) -> Reply<()> {
    if let Some(state) = windows::of(window) {
        action(&state.desktop);
    }
    Ok(())
}

// Dialogs of the system

type Dialog = FileDialogBuilder<tauri::Wry>;

fn dialog(window: &WebviewWindow, title: String) -> Dialog {
    let dialog = window.dialog().file();
    dialog.set_parent(window).set_title(title)
}

fn into_path(file: FilePath) -> Option<PathBuf> {
    file.into_path().ok()
}

#[tauri::command]
pub async fn choose_files(
    window: WebviewWindow,
    title: String,
    multiple: bool,
    archives: bool,
) -> Reply<Vec<String>> {
    with_window(&window, move |state, window| {
        let mut dialog = dialog(window, title);
        if archives {
            // Volumes and programs that extract themselves have other extensions.
            let texts = windows::texts(state.desktop.app());
            let extensions = state.desktop.extensions(None);
            dialog = dialog
                .add_filter(texts.text("desktop.archives", &[]), &extensions)
                .add_filter(texts.text("desktop.allFiles", &[]), &["*"]);
        }
        let files = if multiple {
            dialog.blocking_pick_files().unwrap_or_default()
        } else {
            dialog.blocking_pick_file().into_iter().collect()
        };
        let files: Vec<PathBuf> = files.into_iter().filter_map(into_path).collect();
        grants(window).picked(&files);
        Ok(all_texts(&files))
    })
    .await
}

#[tauri::command]
pub async fn choose_folder(
    window: WebviewWindow,
    title: String,
    start: Option<String>,
) -> Reply<Option<String>> {
    with_window(&window, move |state, window| {
        let mut dialog = dialog(window, title);
        if let Some(start) = start
            .as_deref()
            .map(paths::from_text)
            .filter(|s| s.is_dir())
        {
            dialog = dialog.set_directory(start);
        }
        let folder = dialog.blocking_pick_folder().and_then(into_path);
        if let Some(folder) = &folder {
            let keep = state.desktop.app().settings().0.remember;
            grants(window).chosen(folder, keep);
        }
        Ok(folder.map(|folder| paths::to_text(&folder)))
    })
    .await
}

#[tauri::command]
pub async fn choose_save(
    window: WebviewWindow,
    title: String,
    suggested: String,
    format: Option<String>,
) -> Reply<Option<String>> {
    with_window(&window, move |state, window| {
        let suggested = paths::from_text(&suggested);
        let mut dialog = dialog(window, title);
        if let Some(folder) = suggested.parent().filter(|folder| folder.is_dir()) {
            dialog = dialog.set_directory(folder);
        }
        if let Some(name) = suggested.file_name() {
            dialog = dialog.set_file_name(name.to_string_lossy());
        }
        if let Some(format) = &format {
            let extensions = state.desktop.extensions(Some(format));
            dialog = dialog.add_filter(extensions.join(", "), &extensions);
        }
        let file = dialog.blocking_save_file().and_then(into_path);
        file.iter().for_each(|file| grants(window).file(file));
        Ok(file.map(|file| paths::to_text(&file)))
    })
    .await
}

#[tauri::command]
pub async fn reveal(window: WebviewWindow, path: String) -> Reply<()> {
    with_window(&window, move |_, window| {
        let path = paths::from_text(&path);
        grants(window).check(&path)?;
        // For an archive in another one, show that one.
        let shown = path.ancestors().find(|path| path.exists());
        host::reveal(shown.unwrap_or(&path))
    })
    .await
}

#[tauri::command]
pub async fn compose_mail(window: WebviewWindow) -> Reply<()> {
    with_window(&window, move |state, window| {
        let _work = begin_work()?;
        // The page cannot provide paths, recipients or message contents.
        let latest = || {
            state
                .attachments
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        };
        let attachments =
            latest().ok_or_else(|| Error::invalid_argument("no new archive to attach"))?;
        let files = attachments.paths();
        grants(window).check_all(&files)?;
        let texts = windows::texts(state.desktop.app());
        let confirmed = window
            .dialog()
            .message(format!(
                "{}\n\n{}",
                texts.text("common.composeMail", &[]),
                all_texts(&files).join("\n")
            ))
            .title("Baby Deer")
            .buttons(MessageDialogButtons::OkCancelCustom(
                texts.text("common.composeMail", &[]),
                texts.text("common.cancel", &[]),
            ))
            .parent(window)
            .blocking_show();
        if confirmed {
            if latest().as_ref() != Some(&attachments)
                || crate::mail::Attachments::of(&files).as_ref() != Some(&attachments)
            {
                return Err(Error::invalid_argument("the archive changed"));
            }
            crate::mail::compose(window, files)?;
        }
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn trash(window: WebviewWindow, paths: Vec<String>) -> Reply<()> {
    with_window(&window, move |state, window| {
        let files = all_paths(&paths);
        grants(window).check_all(&files)?;
        state.desktop.trash(&files)
    })
    .await
}

#[tauri::command]
pub async fn open_url(window: WebviewWindow, url: String) -> Reply<()> {
    run(&window, move |_| {
        if !is_ours(&url) {
            return Err(Error::invalid_argument("only the website can be opened"));
        }
        host::open_url(&url)
    })
    .await
}

fn is_ours(url: &str) -> bool {
    // Browsers understand "..", also if it is written as "%2e%2E".
    let is_plain = |c: char| c.is_ascii_alphanumeric() || "/-_.#".contains(c);
    let rest = url.strip_prefix(WEBSITE);
    rest.is_some_and(|rest| {
        (rest.is_empty() || rest.starts_with('/'))
            && !rest.contains("..")
            && rest.chars().all(is_plain)
    })
}

#[tauri::command]
pub async fn copy_text(window: WebviewWindow, text: String) -> Reply<()> {
    with_window(&window, |_, window| {
        clipboard::set_text(window.app_handle(), text)
    })
    .await
}

#[tauri::command]
pub async fn copied_files(window: WebviewWindow) -> Reply<Vec<String>> {
    with_window(&window, |_, window| {
        let files = clipboard::files(window.app_handle())?;
        grants(window).files(&files);
        Ok(all_texts(&files))
    })
    .await
}

// Saved passwords

#[tauri::command]
pub async fn passwords(window: WebviewWindow) -> Reply<Vec<SavedPassword>> {
    run(&window, Desktop::passwords).await
}

#[tauri::command]
pub async fn add_password(window: WebviewWindow, name: String, password: String) -> Reply<()> {
    run(&window, move |desktop| {
        desktop.add_password(&name, &password)
    })
    .await
}

#[tauri::command]
pub async fn rename_password(window: WebviewWindow, id: String, name: String) -> Reply<()> {
    run(&window, move |desktop| desktop.rename_password(&id, &name)).await
}

#[tauri::command]
pub async fn remove_password(window: WebviewWindow, id: String) -> Reply<()> {
    run(&window, move |desktop| desktop.remove_password(&id)).await
}

// The window

#[tauri::command]
pub async fn set_title(window: WebviewWindow, title: String) -> Reply<()> {
    window.set_title(&title).map_err(problem)
}

#[tauri::command]
pub async fn set_height(window: WebviewWindow, height: f64) -> Reply<()> {
    windows::set_height(&window, height).map_err(problem)
}

#[tauri::command]
pub async fn new_window(window: WebviewWindow, intent: Intent) -> Reply<()> {
    with_window(&window, |_, window| {
        // What the page may not do, another page may not do either: nothing is granted.
        windows::open(window.app_handle(), intent);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn close_window(window: WebviewWindow) -> Reply<()> {
    let closed = tauri::async_runtime::spawn_blocking(move || windows::close(&window));
    closed.await.map_err(problem)?.map_err(problem)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_website_is_opened() {
        assert!(is_ours(WEBSITE));
        assert!(is_ours("https://github.com/gcjjyy/babydeer/releases"));
        for other in [
            "https://github.com/gcjjyy/babydeer-evil",
            "http://github.com/gcjjyy/babydeer",
            "https://github.com/gcjjyy/babydeer/../../elsewhere/tool",
            "https://github.com/gcjjyy/babydeer/%2e%2E/%2e./elsewhere",
            "https://github.com/gcjjyy/babydeer/\\..",
            "file:///etc/passwd",
            "",
        ] {
            assert!(!is_ours(other), "{other}");
        }
    }

    #[test]
    fn system_actions_are_exclusive_until_released() {
        let first = SystemAction::reserve().unwrap();
        assert!(SystemAction::reserve().is_err());
        let work = begin_work().unwrap();
        assert!(first.commit().is_err());
        drop(work);
        let idle = first.commit().unwrap();
        assert!(begin_work().is_err());
        drop(idle);
        assert!(begin_work().is_ok());
        drop(first);
        assert!(SystemAction::reserve().is_ok());
    }
}
