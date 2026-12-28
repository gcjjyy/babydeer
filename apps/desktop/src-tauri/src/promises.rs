//! Promise leaves the archive untouched until Finder or Explorer requests the data.
#[cfg(target_os = "macos")]
use crate::mac_drag as native;
#[cfg(windows)]
use crate::virtual_drag as native;
use crate::windows::Window;
use babydeer_core::{Error, Result};
use std::{
    sync::{atomic::Ordering, mpsc},
    time::Duration,
};
use tauri::WebviewWindow;

pub struct Promise {
    pub name: String,
    #[cfg(windows)]
    pub size: Option<u64>,
    #[cfg(windows)]
    pub read: native::Source,
    #[cfg(target_os = "macos")]
    pub write: Box<dyn Fn(&std::path::Path) -> bool + Send + Sync>,
}

pub fn prepare(state: &Window, archive: u64, paths: &[String]) -> Result<bool> {
    state.set_dragged(Vec::new());
    let mut pending = state
        .promised
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    pending.clear();
    let files = state
        .desktop
        .promised_files(archive, paths, cfg!(windows))?;
    for file in files {
        let desktop = state.desktop.clone();
        pending.push(Promise {
            name: file.name().to_owned(),
            #[cfg(windows)]
            size: file.size,
            #[cfg(windows)]
            read: if file.size.is_some_and(|n| n > 16 << 20) {
                native::Source::Streaming(std::sync::Arc::new(move || desktop.promised_stream(archive, &file).ok()))
            } else {
                native::Source::Buffered(Box::new(move || desktop.promised_bytes(archive, &file).ok()))
            },
            #[cfg(target_os = "macos")]
            // Finder may request the data after the drag session has ended.
            write: Box::new(move |target| {
                crate::commands::begin_work()
                    .and_then(|_work| desktop.deliver_file(archive, &file, target))
                    .is_ok()
            }),
        });
    }
    Ok(!pending.is_empty())
}

pub fn start(state: &Window, window: &WebviewWindow) -> Option<Result<()>> {
    let files = std::mem::take(
        &mut *state
            .promised
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    if files.is_empty() {
        return None;
    }
    let (send, receive) = mpsc::channel();
    state.dragging.store(true, Ordering::Relaxed);
    let started = window.run_on_main_thread(move || {
        if let Err(error) = native::start(files, send.clone()) {
            let _ = send.send(Err(error));
        }
    });
    let result = match started {
        Ok(()) => match receive.recv_timeout(Duration::from_secs(600)) {
            Ok(Err(error)) => Err(Error::internal(error)),
            _ => Ok(()),
        },
        Err(error) => Err(Error::internal(error.to_string())),
    };
    state.dragging.store(false, Ordering::Relaxed);
    Some(result)
}
