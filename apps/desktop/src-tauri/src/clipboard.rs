//! Files and text on the clipboard. Systems want that done on the thread of the windows.

use std::{path::PathBuf, sync::mpsc, time::Duration};

use babydeer_core::{Error, Result};
use tauri::AppHandle;

/// Another program may have to be asked for what it has copied.
const PATIENCE: Duration = Duration::from_secs(5);

/// Run something on the thread of the windows. It answers through the sender, maybe later.
fn on_main<T: Send + 'static>(
    app: &AppHandle,
    action: impl FnOnce(mpsc::Sender<Result<T>>) + Send + 'static,
) -> Result<T> {
    let (sender, receiver) = mpsc::channel();
    let started = app.run_on_main_thread(move || action(sender));
    started.map_err(|e| Error::internal(e.to_string()))?;
    let answer = receiver.recv_timeout(PATIENCE);
    answer.unwrap_or_else(|_| Err(Error::internal("the clipboard does not answer")))
}

pub fn set_files(app: &AppHandle, files: Vec<PathBuf>) -> Result<()> {
    on_main(app, move |done| {
        let _ = done.send(system::set_files(files));
    })
}

pub fn set_text(app: &AppHandle, text: String) -> Result<()> {
    on_main(app, move |done| {
        let _ = done.send(system::set_text(text));
    })
}

/// Files copied in the file manager, or none.
pub fn files(app: &AppHandle) -> Result<Vec<PathBuf>> {
    on_main(app, system::files)
}

#[cfg(target_os = "linux")]
mod system {
    use std::{path::PathBuf, sync::mpsc::Sender};

    use babydeer_core::{Error, Result};
    use gtk::{Clipboard, TargetEntry, TargetFlags, gdk, glib};

    /// The usual list of files, and what GNOME and its relatives ask for.
    const URIS: &str = "text/uri-list";
    const GNOME: &str = "x-special/gnome-copied-files";

    fn clipboard() -> Clipboard {
        Clipboard::get(&gdk::SELECTION_CLIPBOARD)
    }

    pub fn set_files(files: Vec<PathBuf>) -> Result<()> {
        let uris = files.iter().map(|file| glib::filename_to_uri(file, None));
        let uris: Vec<String> = uris
            .map(|uri| uri.map(String::from))
            .collect::<std::result::Result<_, _>>()
            .map_err(|e| Error::internal(e.to_string()))?;
        let targets = [URIS, GNOME].map(|name| TargetEntry::new(name, TargetFlags::empty(), 0));
        let is_set = clipboard().set_with_data(&targets, move |_, data, _| {
            if data.target().name() == GNOME {
                let text = format!("copy\n{}", uris.join("\n"));
                data.set(&data.target(), 8, text.as_bytes());
            } else {
                let uris: Vec<&str> = uris.iter().map(String::as_str).collect();
                data.set_uris(&uris);
            }
        });
        if is_set {
            Ok(())
        } else {
            Err(Error::internal("the clipboard cannot be used"))
        }
    }

    pub fn set_text(text: String) -> Result<()> {
        clipboard().set_text(&text);
        Ok(())
    }

    pub fn files(done: Sender<Result<Vec<PathBuf>>>) {
        clipboard().request_uris(move |_, uris| {
            let files = uris.iter().filter_map(|uri| {
                let (path, _) = glib::filename_from_uri(uri).ok()?;
                Some(path)
            });
            let _ = done.send(Ok(files.collect()));
        });
    }
}

#[cfg(any(windows, target_os = "macos"))]
mod system {
    use std::{path::PathBuf, sync::mpsc::Sender};

    use arboard::Clipboard;
    use babydeer_core::{Error, Result};

    fn failed(error: arboard::Error) -> Error {
        Error::internal(error.to_string())
    }

    pub fn set_files(files: Vec<PathBuf>) -> Result<()> {
        let mut clipboard = Clipboard::new().map_err(failed)?;
        clipboard.set().file_list(&files).map_err(failed)
    }

    pub fn set_text(text: String) -> Result<()> {
        let mut clipboard = Clipboard::new().map_err(failed)?;
        clipboard.set_text(text).map_err(failed)
    }

    pub fn files(done: Sender<Result<Vec<PathBuf>>>) {
        let files = Clipboard::new().and_then(|mut clipboard| clipboard.get().file_list());
        // An error only means that something else is there.
        let _ = done.send(Ok(files.unwrap_or_default()));
    }
}
