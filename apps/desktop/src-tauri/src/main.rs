//! The desktop app. The pages are in `apps/desktop/src`; what they can ask for is in
//! [`commands`], and what is behind that in `babydeer_app::desktop`. Here is only what
//! needs windows.

// No console next to the windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod clipboard;
mod commands;
mod grants;
mod host;
#[cfg(target_os = "linux")]
mod image;
mod inspection;
#[cfg(not(target_os = "macos"))]
mod instance;
#[cfg(target_os = "macos")]
mod mac_drag;
mod mail;
mod media;
#[cfg(target_os = "macos")]
mod menu;
mod place;
mod power;
#[cfg(any(windows, target_os = "macos"))]
mod promises;
mod start;
#[cfg(windows)]
mod virtual_drag;
mod windows;

use std::{error::Error, thread};

use babydeer_app::App;
use babydeer_platform::Programs;
use tauri::{Manager, RunEvent};

use start::Start;
use windows::Windows;

fn main() -> Result<(), Box<dyn Error>> {
    #[cfg(target_os = "linux")]
    start::replace_if_needed();
    let start = Start::of_this_process();
    let programs = Programs::find();
    // This is how desktops know which icon belongs to a window.
    #[cfg(target_os = "linux")]
    gtk::glib::set_prgname(Some(babydeer_platform::window_class(&programs)));

    let core = App::new(babydeer_formats::engine(), programs);
    let theme = core.settings().0.theme;
    #[cfg(not(target_os = "macos"))]
    let mut listener =
        match windows::starts_folder(&core).map(|folder| instance::register(&folder, &start)) {
            Some(instance::Instance::Delivered) => return Ok(()),
            Some(instance::Instance::First(listener)) => Some(listener),
            _ => None,
        };

    // A restart after an update must not replay a Finder or Explorer action.
    // Tauri and its Windows installer both skip the executable in slot zero.
    let mut restart_env = tauri::Env::default();
    restart_env.args_os.truncate(1);
    let builder = tauri::Builder::default().manage(restart_env);
    #[cfg(target_os = "macos")]
    let builder = builder
        .activate_ignoring_other_apps(!start.is_from_menu())
        .menu(menu::new)
        .on_menu_event(menu::clicked);

    #[cfg(target_os = "macos")]
    let is_from_menu = start.is_from_menu();
    #[cfg_attr(target_os = "macos", expect(unused_mut))]
    let mut context = tauri::generate_context!();
    #[cfg(not(target_os = "macos"))]
    if let Some(suffix) = start::own_name() {
        context.config_mut().identifier.push_str(&suffix);
    }
    let mut start = Some(start);
    let app = builder
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_dialog::init())
        .register_asynchronous_uri_scheme_protocol(media::SCHEME, media::answer)
        .manage(Windows::new(core))
        .invoke_handler(tauri::generate_handler![
            commands::startup,
            commands::ready,
            commands::save_settings,
            commands::system_state,
            commands::change_system,
            commands::open_system_settings,
            commands::power,
            commands::check_update,
            commands::inspect_archive,
            commands::export_settings,
            commands::import_settings,
            commands::licences,
            commands::recent,
            commands::clear_recent,
            commands::open,
            commands::close,
            commands::list,
            commands::folders,
            commands::search,
            commands::preview,
            commands::open_entry,
            commands::preview_encodings,
            commands::prepare_drag,
            commands::start_drag,
            commands::inspect,
            commands::suggest_output,
            commands::suggest_destination,
            commands::start,
            commands::answer,
            commands::pause,
            commands::resume,
            commands::cancel,
            commands::choose_files,
            commands::choose_folder,
            commands::choose_save,
            commands::reveal,
            commands::compose_mail,
            commands::trash,
            commands::open_url,
            commands::copy_text,
            commands::copied_files,
            commands::passwords,
            commands::add_password,
            commands::rename_password,
            commands::remove_password,
            commands::set_title,
            commands::set_height,
            commands::new_window,
            commands::close_window,
        ])
        .setup(move |app| {
            #[cfg(target_os = "linux")]
            hint_slightly();
            windows::set_theme(app.handle(), theme);
            Ok(())
        })
        .build(context)?;

    app.run(move |app, event| match event {
        RunEvent::Ready => {
            #[cfg(not(target_os = "macos"))]
            if let Some(listener) = listener.take() {
                let app = app.clone();
                thread::spawn(move || listener.listen(|start| windows::follow(&app, start)));
            }
            if let Some(start) = start.take() {
                let app = app.clone();
                thread::spawn(move || first_window(&app, &start));
            }
        }
        #[cfg(target_os = "macos")]
        RunEvent::Opened { urls } => {
            let files = urls.iter().filter_map(|url| url.to_file_path().ok());
            let (app, files) = (app.clone(), files.collect());
            thread::spawn(move || windows::open_files(&app, files));
        }
        #[cfg(target_os = "macos")]
        RunEvent::Reopen {
            has_visible_windows: false,
            ..
        } => {
            let app = app.clone();
            thread::spawn(move || windows::follow(&app, &Start::default()));
        }
        // Programs stay in the dock without a window, but not one for a single job.
        #[cfg(target_os = "macos")]
        RunEvent::ExitRequested {
            code: None, api, ..
        } if !is_from_menu => api.prevent_exit(),
        RunEvent::Exit => app.state::<Windows>().quit(),
        _ => {}
    });
    Ok(())
}

/// With more than slight hinting, some letters of our font get much wider than others, "o"
/// for example. Desktops ask for slight hinting, but without one, GTK does not.
#[cfg(target_os = "linux")]
fn hint_slightly() {
    use gtk::prelude::GtkSettingsExt;
    let Some(settings) = gtk::Settings::default() else {
        return;
    };
    let style = settings.gtk_xft_hintstyle();
    let is_strong = !matches!(style.as_deref(), Some("hintnone" | "hintslight"));
    if settings.gtk_xft_hinting() != 0 && is_strong {
        settings.set_gtk_xft_hinting(1);
        settings.set_gtk_xft_hintstyle(Some("hintslight"));
    }
}

fn first_window(app: &tauri::AppHandle, start: &Start) {
    // On macOS, files to be opened come as an event at about the same time. They need no
    // other window, and no questions of the setup in front of theirs.
    #[cfg(target_os = "macos")]
    if start.arguments.is_empty() {
        thread::sleep(std::time::Duration::from_millis(100));
        if windows::have_files_arrived(app) {
            return;
        }
    }
    windows::follow(app, start);
}
