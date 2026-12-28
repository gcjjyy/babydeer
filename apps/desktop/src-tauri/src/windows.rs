//! The windows: what each of them is there for, where they appear, and what happens when
//! the program is started once more while it runs.

use std::{
    collections::HashMap,
    env,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard, Once, PoisonError,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use babydeer_app::{
    App, CONFIG_DIR_VARIABLE, Problem,
    desktop::{Desktop, Intent, files_in},
    i18n::{self, Texts},
    paths,
    settings::Theme as ThemeSetting,
};
use tauri::{
    AppHandle, Emitter, EventTarget, LogicalSize, Manager, State, Theme, Url, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder, WindowEvent,
    webview::{Color, NewWindowResponse},
};

use crate::{
    grants::Grants,
    host::{Nobody, WindowHost},
    place::{self, Place},
    start::Start,
};

pub const TASK_WIDTH: f64 = 480.0;
const TASK_HEIGHT: f64 = 220.0;
/// Windows opens every selected file with a start of its own. They come this close together.
const TOGETHER: Duration = Duration::from_millis(250);
/// For so long, files that arrive are taken for the rest of a selection. Elsewhere, all of
/// them come at once.
const SAME_SELECTION: Duration = Duration::from_millis(if cfg!(windows) { 2500 } else { 300 });
/// The page shows its window when there is something to see. If it fails to, an empty window
/// is better than none.
const PATIENCE: Duration = Duration::from_secs(6);

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Everything the windows of the process share.
pub struct Windows {
    /// Belongs to no window. The others are made from it.
    root: Desktop,
    pub grants: Grants,
    open: Mutex<HashMap<String, Arc<Window>>>,
    next: AtomicU32,
    arriving: Mutex<Arriving>,
    updated: Once,
}

/// One window with its page.
pub struct Window {
    pub desktop: Desktop,
    page: Mutex<Page>,
    /// Nothing was done here since the start screen was shown.
    unused: AtomicBool,
    /// Entries are being dragged out. Until that ends, whatever is dragged over the window
    /// comes from there.
    pub dragging: AtomicBool,
    /// A verified download waiting for the start screen countdown.
    pub update: Mutex<Option<crate::commands::StagedUpdate>>,
    /// What was unpacked for that.
    #[cfg(any(windows, target_os = "macos"))]
    pub promised: Mutex<Vec<crate::promises::Promise>>,
    dragged: Mutex<Vec<PathBuf>>,
    pub attachments: Mutex<Option<crate::mail::Attachments>>,
}

struct Page {
    /// What the window is there for.
    intent: Intent,
    /// The page knows it.
    asked: bool,
    /// The page listens to events.
    ready: bool,
    waiting: Vec<Intent>,
}

/// Files that were opened by starting the program with them.
#[derive(Default)]
struct Arriving {
    files: Vec<PathBuf>,
    last: Option<Instant>,
    /// Somebody waits for the rest of them.
    awaited: bool,
    /// The window for those before them is being made.
    opening: bool,
    /// The window for the first ones: when it was opened, its label, and what it shows.
    shown: Option<(Instant, String, Vec<PathBuf>)>,
}

pub fn all(app: &AppHandle) -> State<'_, Windows> {
    app.state()
}

/// For dialogs and menus of the system.
pub fn texts(app: &App) -> Texts {
    let settings = app.settings().0;
    let locales = i18n::system_locales();
    Texts::new(i18n::choose(settings.language.as_deref(), &locales))
}

/// The window a page is in. It is gone when it has just been closed.
pub fn of(window: &WebviewWindow) -> Option<Arc<Window>> {
    all(window.app_handle()).get(window.label())
}

impl Window {
    /// The window is not empty any more, so it is not used for something else.
    pub fn touch(&self) {
        self.unused.store(false, Ordering::Relaxed);
    }

    pub fn set_dragged(&self, files: Vec<PathBuf>) {
        *locked(&self.dragged) = files;
    }

    pub fn take_dragged(&self) -> Vec<PathBuf> {
        std::mem::take(&mut *locked(&self.dragged))
    }

    /// What the page has to show at first.
    pub fn intent(&self) -> Intent {
        let mut page = locked(&self.page);
        page.asked = true;
        page.intent.clone()
    }
}

impl Windows {
    pub fn new(app: App) -> Self {
        // Windows knows no other schemes than those of web pages.
        let media = if cfg!(windows) {
            "http://babydeer.localhost/"
        } else {
            "babydeer://localhost/"
        };
        let folders = app.dirs().map(|dirs| dirs.state.join("folders.json"));
        let grants = Grants::new(folders.ok());
        grants.settings(&app.settings().0);
        Windows {
            root: Desktop::new(app, Arc::new(Nobody), media),
            grants,
            open: Mutex::default(),
            next: AtomicU32::new(1),
            arriving: Mutex::default(),
            updated: Once::new(),
        }
    }

    pub fn app(&self) -> &App {
        self.root.app()
    }

    pub fn get(&self, label: &str) -> Option<Arc<Window>> {
        locked(&self.open).get(label).cloned()
    }

    pub fn automatic_update_allowed(&self, label: &str) -> bool {
        let settings = self.app().settings().0;
        if !settings.check_updates || !settings.auto_install_updates {
            return false;
        }
        let open = locked(&self.open);
        open.len() == 1
            && open.get(label).is_some_and(|window| {
                window.unused.load(Ordering::Acquire)
                    && !window.dragging.load(Ordering::Acquire)
                    && !window.desktop.has_unfinished_work()
            })
    }

    pub fn has_unfinished_work(&self) -> bool {
        let open = locked(&self.open);
        open.values()
            .any(|w| w.dragging.load(Ordering::Acquire) || w.desktop.has_unfinished_work())
    }

    /// Call when the process ends.
    pub fn quit(&self) {
        self.root.quit();
    }
}

// Starts

/// Do what the program was started for, whether it is the first start or another one.
/// Must not run on the thread of the windows: on Windows they cannot be created from there
/// while it handles an event.
pub fn follow(app: &AppHandle, start: &Start) {
    let windows = all(app);
    let files = if start.is_from_menu() {
        Vec::new()
    } else {
        files_in(&start.arguments, &start.folder)
    };
    if files.is_empty() {
        let intent = windows
            .root
            .intent(start.arguments.iter().cloned(), &start.folder);
        windows.grants.intent(&intent);
        show(app, intent);
    } else {
        open_files(app, files);
    }
}

/// Whether files were opened already. It takes a while until there is a window for them.
#[cfg(target_os = "macos")]
pub fn have_files_arrived(app: &AppHandle) -> bool {
    locked(&all(app).arriving).last.is_some()
}

/// Open files. Those that arrive shortly after one another are treated as one selection.
pub fn open_files(app: &AppHandle, files: Vec<PathBuf>) {
    let windows = all(app);
    let is_first = {
        let mut arriving = locked(&windows.arriving);
        let now = Instant::now();
        let is_first = arriving.last.is_none_or(|last| now - last > SAME_SELECTION);
        arriving.files.extend(files);
        arriving.last = Some(now);
        if arriving.awaited {
            return;
        }
        arriving.awaited = true;
        if is_first {
            arriving.shown = None;
        }
        is_first
    };
    // The first file is shown at once. If more follow, they join it.
    if !is_first {
        let is_settled = || {
            let arriving = locked(&windows.arriving);
            !arriving.opening && arriving.last.is_none_or(|last| last.elapsed() >= TOGETHER)
        };
        while !is_settled() {
            thread::sleep(TOGETHER / 5);
        }
    }
    let (files, shown) = {
        let mut arriving = locked(&windows.arriving);
        arriving.awaited = false;
        arriving.opening = true;
        (std::mem::take(&mut arriving.files), arriving.shown.take())
    };
    let joined = shown.filter(|(opened, label, _)| {
        opened.elapsed() < SAME_SELECTION && windows.get(label).is_some()
    });
    let (all_files, label) = match joined {
        Some((_, label, before)) => ([before, files.clone()].concat(), Some(label)),
        None => (files.clone(), None),
    };
    let mut intent = windows.root.intent_for(all_files.clone());
    windows.grants.intent(&intent);
    let label = match label {
        Some(label) if !matches!(intent, Intent::Task { .. }) => {
            send(app, &label, intent);
            Some(label)
        }
        _ => {
            if label.is_some() {
                // The first ones are being extracted already.
                intent = windows.root.intent_for(files);
            }
            show(app, intent)
        }
    };
    let mut arriving = locked(&windows.arriving);
    arriving.opening = false;
    if let Some(label) = label {
        arriving.shown = Some((Instant::now(), label, all_files));
    }
}

/// Show something in a window that is there for nothing else yet, or in a new one.
/// Returns the label of the window.
pub fn show(app: &AppHandle, intent: Intent) -> Option<String> {
    let unused = locked(&all(app).open)
        .iter()
        .find(|(_, window)| window.unused.load(Ordering::Relaxed))
        .map(|(label, _)| label.clone());
    match unused {
        Some(label) if !matches!(intent, Intent::Task { .. }) => {
            send(app, &label, intent);
            Some(label)
        }
        _ => open(app, intent),
    }
}

/// Tell a window to show something else.
pub fn send(app: &AppHandle, label: &str, intent: Intent) {
    let Some(state) = all(app).get(label) else {
        return;
    };
    if !matches!(intent, Intent::Home) {
        state.touch();
    }
    let mut page = locked(&state.page);
    if page.ready {
        drop(page);
        if let Some(window) = app.get_webview_window(label) {
            let _ = window.unminimize();
            let _ = window.set_focus();
        }
        emit(app, label, "intent", intent);
    } else if page.asked {
        page.waiting.push(intent);
    } else {
        page.intent = intent;
    }
}

pub fn emit(app: &AppHandle, label: &str, event: &str, content: impl serde::Serialize + Clone) {
    // It fails if the window is gone, and nobody misses the event then.
    let _ = app.emit_to(EventTarget::webview_window(label), event, content);
}

// Windows

/// Open a new window. Returns its label.
pub fn open(app: &AppHandle, intent: Intent) -> Option<String> {
    let windows = all(app);
    let is_task = matches!(intent, Intent::Task { .. });
    let kind = if is_task { "task" } else { "main" };
    let number = windows.next.fetch_add(1, Ordering::Relaxed);
    let label = format!("{kind}-{number}");
    let host = Arc::new(WindowHost::new(app.clone(), label.clone()));
    let state = Window {
        desktop: windows.root.new_window(host),
        unused: AtomicBool::new(matches!(intent, Intent::Home)),
        page: Mutex::new(Page {
            intent,
            asked: false,
            ready: false,
            waiting: Vec::new(),
        }),
        dragging: AtomicBool::new(false),
        update: Mutex::default(),
        #[cfg(any(windows, target_os = "macos"))]
        promised: Mutex::default(),
        dragged: Mutex::default(),
        attachments: Mutex::default(),
    };
    // The page may ask for it before the function that creates the window returns.
    locked(&windows.open).insert(label.clone(), Arc::new(state));
    let created = if is_task {
        task_window(app, &label)
    } else {
        main_window(app, &label)
    };
    match created {
        Ok(window) => {
            listen(&window);
            Some(label)
        }
        Err(e) => {
            eprintln!("cannot open a window: {e}");
            locked(&windows.open).remove(&label);
            None
        }
    }
}

fn main_window(app: &AppHandle, label: &str) -> tauri::Result<WebviewWindow> {
    let file = place_file(app);
    let place = file.and_then(|file| Place::read(&file)).unwrap_or_default();
    let window = base(app, label)
        .inner_size(place.width, place.height)
        .min_inner_size(place::MIN_WIDTH, place::MIN_HEIGHT)
        // The page shows it when it has been drawn, otherwise it would flash.
        .visible(false)
        .build()?;
    let others: Vec<_> = app
        .webview_windows()
        .into_values()
        .filter(|other| other.label() != label && other.label().starts_with("main-"))
        .filter_map(|other| other.outer_position().ok())
        .collect();
    if let Some(position) = place.position_on(&window, &others) {
        let _ = window.set_position(position);
    }
    if place.maximized {
        let _ = window.maximize();
    }
    let _ = window.set_background_color(Some(background(&window)));
    let late = window.clone();
    thread::spawn(move || {
        thread::sleep(PATIENCE);
        if late.is_visible().is_ok_and(|visible| !visible) {
            let _ = late.show();
        }
    });
    Ok(window)
}

/// The small window for jobs from the menu of the file manager. It must not take the
/// focus from whatever somebody is doing. Showing a hidden window would do so on Windows
/// and macOS, so it is visible from the beginning.
fn task_window(app: &AppHandle, label: &str) -> tauri::Result<WebviewWindow> {
    let builder = base(app, label);
    // Tauri's default macOS style counts the title bar in the webview height.
    // Keep the native controls, but reserve the requested height below them.
    #[cfg(target_os = "macos")]
    let builder = builder.title_bar_style(tauri::TitleBarStyle::Transparent);
    let window = builder
        .inner_size(TASK_WIDTH, TASK_HEIGHT)
        .resizable(false)
        .maximizable(false)
        .focused(false)
        .build()?;
    let _ = window.set_background_color(Some(background(&window)));
    Ok(window)
}

fn base<'a>(app: &'a AppHandle, label: &str) -> WebviewWindowBuilder<'a, tauri::Wry, AppHandle> {
    let mut builder = WebviewWindowBuilder::new(app, label, WebviewUrl::App("index.html".into()));
    if env::var_os(CONFIG_DIR_VARIABLE).is_some()
        && let Ok(dirs) = all(app).app().dirs()
    {
        // Everything is in one folder then.
        builder = builder.data_directory(dirs.cache.join("webview"));
    }
    builder
        .title("Baby Deer")
        .prevent_overflow()
        .browser_accelerator_keys(cfg!(debug_assertions))
        .on_navigation(is_own_page)
        .on_new_window(|_, _| NewWindowResponse::Deny)
}

fn is_own_page(url: &Url) -> bool {
    // The last one is the server of `npm run dev`.
    match (url.scheme(), url.host_str()) {
        ("tauri", _) | ("http", Some("tauri.localhost")) => true,
        (scheme, host) => cfg!(dev) && (scheme, host) == ("http", Some("localhost")),
    }
}

/// `--ramie` in `styles/tokens.css`, for the moments when there is no page to be seen.
fn background(window: &WebviewWindow) -> Color {
    match window.theme() {
        Ok(Theme::Dark) => Color(0x19, 0x21, 0x1f, 255),
        _ => Color(0xff, 0xff, 0xff, 255),
    }
}

/// Frames and dialogs follow the setting as well.
pub fn set_theme(app: &AppHandle, theme: ThemeSetting) {
    app.set_theme(match theme {
        ThemeSetting::System => None,
        ThemeSetting::Light => Some(Theme::Light),
        ThemeSetting::Dark => Some(Theme::Dark),
    });
}

/// The page has drawn what the window is for, and listens to events.
pub fn ready(window: &WebviewWindow) {
    let app = window.app_handle();
    let windows = all(app);
    let Some(state) = windows.get(window.label()) else {
        return;
    };
    if window.is_visible().is_ok_and(|visible| !visible) {
        let _ = window.show();
        let _ = window.set_focus();
    }
    let waiting = {
        let mut page = locked(&state.page);
        page.ready = true;
        std::mem::take(&mut page.waiting)
    };
    for intent in waiting {
        emit(app, window.label(), "intent", intent);
    }
    windows.updated.call_once(|| {
        let core = windows.app().clone();
        // Another version may be at another place. This is not worth a message, since the
        // settings show how things are.
        thread::spawn(move || core.refresh_system());
    });
}

fn listen(window: &WebviewWindow) {
    let this = window.clone();
    window.on_window_event(move |event| match event {
        WindowEvent::CloseRequested { api, .. } => {
            remember_place(&this);
            if of(&this).is_some_and(|state| state.desktop.has_unfinished_work()) {
                // The page asks what to do about it.
                api.prevent_close();
                emit(this.app_handle(), this.label(), "close", ());
            }
        }
        WindowEvent::Destroyed => {
            let state = locked(&all(this.app_handle()).open).remove(this.label());
            if let Some(state) = state {
                thread::spawn(move || state.desktop.close_window());
            }
        }
        WindowEvent::DragDrop(event) => dragged_over(&this, event),
        _ => {}
    });
}

/// Close a window whatever it does. Waits for its jobs to clean up.
pub fn close(window: &WebviewWindow) -> tauri::Result<()> {
    remember_place(window);
    window.hide()?;
    let state = locked(&all(window.app_handle()).open).remove(window.label());
    if let Some(state) = state {
        state.desktop.close_window();
    }
    window.destroy()
}

/// Show the settings in the window in front, or in a new one.
#[cfg(target_os = "macos")]
pub fn show_settings(app: &AppHandle) {
    let intent = Intent::Settings { page: None };
    let in_front = app.webview_windows().into_values().find(|window| {
        window.label().starts_with("main-") && window.is_focused().unwrap_or_default()
    });
    match in_front {
        Some(window) => send(app, window.label(), intent),
        None => drop(show(app, intent)),
    }
}

/// Close all windows. Those with unfinished work ask first.
#[cfg(target_os = "macos")]
pub fn quit(app: &AppHandle) {
    let windows = all(app);
    if !windows.has_unfinished_work() {
        return app.exit(0);
    }
    for window in app.webview_windows().into_values() {
        let _ = window.close();
    }
}

fn place_file(app: &AppHandle) -> Option<PathBuf> {
    let windows = all(app);
    let dirs = windows.app().dirs().ok()?;
    Some(dirs.state.join("window.json"))
}

fn remember_place(window: &WebviewWindow) {
    if window.label().starts_with("main-")
        && let Some(file) = place_file(window.app_handle())
        && let Some(place) = Place::of(window, Place::read(&file))
    {
        place.write(&file);
    }
}

/// Make the small window as high as its content.
pub fn set_height(window: &WebviewWindow, height: f64) -> tauri::Result<()> {
    if !window.label().starts_with("task-") || !height.is_finite() {
        return Ok(());
    }
    window.set_size(LogicalSize::new(
        TASK_WIDTH,
        height.clamp(TASK_HEIGHT, 900.0),
    ))
}

/// What is dragged over the window, as `DropEvent` of the contract.
#[derive(Clone, serde::Serialize)]
struct Dropped {
    phase: &'static str,
    paths: Vec<String>,
    x: f64,
    y: f64,
}

fn dragged_over(window: &WebviewWindow, event: &tauri::DragDropEvent) {
    use tauri::DragDropEvent;
    let app = window.app_handle();
    if of(window).is_none_or(|state| state.dragging.load(Ordering::Relaxed)) {
        return;
    }
    let (phase, files, position) = match event {
        DragDropEvent::Enter { paths, position } => ("enter", paths.as_slice(), Some(position)),
        DragDropEvent::Over { position } => ("over", [].as_slice(), Some(position)),
        DragDropEvent::Drop { paths, position } => ("drop", paths.as_slice(), Some(position)),
        _ => ("leave", [].as_slice(), None),
    };
    if phase == "drop" {
        all(app).grants.files(files);
    }
    // GTK counts in units of the page already, whatever the type says.
    let scale = if cfg!(target_os = "linux") {
        1.0
    } else {
        window.scale_factor().unwrap_or(1.0)
    };
    let dropped = Dropped {
        phase,
        paths: files.iter().map(|path| paths::to_text(path)).collect(),
        x: position.map_or(0.0, |p| p.x / scale),
        y: position.map_or(0.0, |p| p.y / scale),
    };
    emit(app, window.label(), "drop", dropped);
}

/// A failure of the window system.
pub fn problem(error: impl std::fmt::Display) -> Problem {
    Problem {
        code: "internal_error",
        message: error.to_string(),
        path: None,
    }
}

/// Where the first process finds what the others were started for.
#[cfg(not(target_os = "macos"))]
pub fn starts_folder(app: &App) -> Option<PathBuf> {
    app.dirs().ok().map(|dirs| dirs.cache.join("starts"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialogs_and_menus_have_texts() {
        let source = [include_str!("commands.rs"), include_str!("menu.rs")].concat();
        let texts = Texts::english();
        // In quotes, and in the menu without the name of the group.
        let named = source.split('"').skip(1).step_by(2);
        let keys: Vec<_> = named
            .filter(|text| text.starts_with("desktop.") || text.starts_with("archive."))
            .collect();
        assert!(keys.len() >= 4);
        for key in keys.into_iter().filter(|key| !key.contains('{')) {
            assert!(texts.has(key), "{key}");
        }
        for name in source
            .split("text(\"")
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
        {
            assert!(
                texts.has(name) || texts.has(&format!("desktop.{name}")),
                "{name}"
            );
        }
    }
}
