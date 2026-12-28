//! The menu bar of macOS. Without the entries of *Edit*, their shortcuts would not even
//! work in text fields. Copying and pasting files works through them as well: the web view
//! passes them on to the page as the events `copy` and `paste`.

use babydeer_app::desktop::Intent;
use tauri::{
    AppHandle, Wry,
    menu::{
        AboutMetadata, HELP_SUBMENU_ID, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu,
        WINDOW_SUBMENU_ID,
    },
};

use crate::windows;

const QUIT: &str = "quit";
const SETTINGS: &str = "settings";
const NEW_WINDOW: &str = "new-window";

pub fn new(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let texts = windows::texts(windows::all(app).app());
    let text = |key: &str| texts.text(&format!("desktop.{key}"), &[]);
    let line = || PredefinedMenuItem::separator(app);
    let own = |id, key, keys: &str| MenuItem::with_id(app, id, text(key), true, Some(keys));

    let program = Submenu::with_items(
        app,
        texts.text("common.appName", &[]),
        true,
        &[
            &PredefinedMenuItem::about(app, Some(&text("about")), Some(AboutMetadata::default()))?,
            &line()?,
            &own(SETTINGS, "settings", "Cmd+,")?,
            &line()?,
            &PredefinedMenuItem::services(app, Some(&text("services")))?,
            &line()?,
            &PredefinedMenuItem::hide(app, Some(&text("hide")))?,
            &PredefinedMenuItem::hide_others(app, Some(&text("hideOthers")))?,
            &PredefinedMenuItem::show_all(app, Some(&text("showAll")))?,
            &line()?,
            // The one of the system would not ask about running jobs.
            &own(QUIT, "quit", "Cmd+Q")?,
        ],
    )?;
    let file = Submenu::with_items(
        app,
        text("file"),
        true,
        &[
            &own(NEW_WINDOW, "newWindow", "Cmd+Shift+N")?,
            &line()?,
            &PredefinedMenuItem::close_window(app, Some(&text("closeWindow")))?,
        ],
    )?;
    let edit = Submenu::with_items(
        app,
        text("edit"),
        true,
        &[
            &PredefinedMenuItem::undo(app, Some(&text("undo")))?,
            &PredefinedMenuItem::redo(app, Some(&text("redo")))?,
            &line()?,
            &PredefinedMenuItem::cut(app, Some(&text("cut")))?,
            &PredefinedMenuItem::copy(app, Some(&text("copy")))?,
            &PredefinedMenuItem::paste(app, Some(&text("paste")))?,
            &PredefinedMenuItem::select_all(app, Some(&text("selectAll")))?,
        ],
    )?;
    let window = Submenu::with_id_and_items(
        app,
        WINDOW_SUBMENU_ID,
        text("window"),
        true,
        &[
            &PredefinedMenuItem::minimize(app, Some(&text("minimize")))?,
            &PredefinedMenuItem::maximize(app, Some(&text("zoom")))?,
            &PredefinedMenuItem::fullscreen(app, Some(&text("fullscreen")))?,
        ],
    )?;
    let help = Submenu::with_id_and_items(app, HELP_SUBMENU_ID, text("help"), true, &[])?;
    Menu::with_items(app, &[&program, &file, &edit, &window, &help])
}

pub fn clicked(app: &AppHandle, event: MenuEvent) {
    let app = app.clone();
    let id = event.id().as_ref().to_owned();
    // Windows are not created while an event is being handled.
    std::thread::spawn(move || match id.as_str() {
        QUIT => windows::quit(&app),
        NEW_WINDOW => drop(windows::open(&app, Intent::Home)),
        SETTINGS => windows::show_settings(&app),
        _ => {}
    });
}
