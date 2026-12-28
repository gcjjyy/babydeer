//! Pass only the newly created archives to a compose window. No recipients,
//! message, shell, or mail transport are involved.
use std::{fs, path::PathBuf, time::SystemTime};

use babydeer_core::{Error, Result};
use tauri::WebviewWindow;

#[derive(Debug, PartialEq, Eq, Clone)]
struct File {
    path: PathBuf,
    target: PathBuf,
    bytes: u64,
    modified: SystemTime,
}

#[derive(Debug, PartialEq, Eq, Clone)]
pub struct Attachments(Vec<File>);

impl Attachments {
    pub fn of(paths: &[PathBuf]) -> Option<Self> {
        // All paths have to fit in the native confirmation dialog.
        if paths.is_empty() || paths.len() > 32 {
            return None;
        }
        let mut left = 4096usize;
        let mut files = Vec::new();
        for path in paths {
            let text = path.to_str()?;
            left = left.checked_sub(text.len())?;
            let misleading = |c: char| {
                c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            };
            if !path.is_absolute() || text.chars().any(misleading) {
                return None;
            }
            let metadata = fs::symlink_metadata(path).ok()?;
            if !metadata.is_file() {
                return None;
            }
            files.push(File {
                path: path.clone(),
                target: path.canonicalize().ok()?,
                bytes: metadata.len(),
                modified: metadata.modified().ok()?,
            });
        }
        Some(Self(files))
    }

    pub fn paths(&self) -> Vec<PathBuf> {
        self.0.iter().map(|file| file.path.clone()).collect()
    }
}

fn unavailable() -> Error {
    Error::unsupported_operation("could not open a mail composer with attachments")
}

// https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.Email.html
#[cfg(target_os = "linux")]
pub fn compose(_: &WebviewWindow, paths: Vec<PathBuf>) -> Result<()> {
    use gtk::{
        gio::{self, prelude::*},
        glib::variant::Handle,
    };
    let fds = gio::UnixFDList::new();
    let mut handles = Vec::new();
    for path in paths {
        let file = fs::File::open(path)?;
        handles.push(Handle(fds.append(file).map_err(|_| unavailable())?));
    }
    let options = std::collections::HashMap::from([("attachment_fds", handles.to_variant())]);
    let params = ("", options).to_variant();
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
        .map_err(|_| unavailable())?;
    bus.call_with_unix_fd_list_sync(
        Some("org.freedesktop.portal.Desktop"),
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Email",
        "ComposeEmail",
        Some(&params),
        None,
        gio::DBusCallFlags::NONE,
        5000,
        Some(&fds),
        gio::Cancellable::NONE,
    )
    .map_err(|_| unavailable())?;
    Ok(())
}

// https://developer.apple.com/documentation/appkit/nssharingservice/name/composeemail
#[cfg(target_os = "macos")]
#[allow(unsafe_code, reason = "AppKit takes a type-erased array of file URLs")]
pub fn compose(window: &WebviewWindow, paths: Vec<PathBuf>) -> Result<()> {
    use objc2::{rc::Retained, runtime::AnyObject};
    use objc2_app_kit::{NSSharingService, NSSharingServiceNameComposeEmail};
    use objc2_foundation::{NSArray, NSURL};
    let (tx, rx) = std::sync::mpsc::channel();
    window
        .run_on_main_thread(move || {
            let show = || {
                let urls: Vec<Retained<AnyObject>> = paths
                    .iter()
                    .map(|p| NSURL::from_file_path(p).map(Into::into))
                    .collect::<Option<_>>()?;
                let items = NSArray::from_retained_slice(&urls);
                // SAFETY: on the main thread with a system-defined service name.
                // Every element is a retained NSURL implementing NSPasteboardWriting.
                unsafe {
                    let service =
                        NSSharingService::sharingServiceNamed(NSSharingServiceNameComposeEmail)?;
                    if !service.canPerformWithItems(Some(&items)) {
                        return None;
                    }
                    service.performWithItems(&items);
                }
                Some(())
            };
            let _ = tx.send(show());
        })
        .map_err(|_| unavailable())?;
    rx.recv().ok().flatten().ok_or_else(unavailable)
}

// https://learn.microsoft.com/windows/win32/api/mapi/nc-mapi-mapisendmailw
#[cfg(windows)]
#[allow(
    unsafe_code,
    reason = "Simple MAPI only exposes its Unicode compose dialog through a callback"
)]
pub fn compose(_: &WebviewWindow, paths: Vec<PathBuf>) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        Win32::{
            Foundation::FreeLibrary,
            System::{
                LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
                Mapi::{
                    LPMAPISENDMAILW, MAPI_DIALOG, MAPI_LOGON_UI, MAPI_USER_ABORT, MapiFileDescW,
                    MapiMessageW,
                },
            },
        },
        core::{PWSTR, s, w},
    };
    let mut names: Vec<Vec<u16>> = paths
        .iter()
        .map(|p| p.as_os_str().encode_wide().chain([0]).collect())
        .collect();
    let mut files: Vec<_> = names
        .iter_mut()
        .map(|name| MapiFileDescW {
            nPosition: u32::MAX,
            lpszPathName: PWSTR(name.as_mut_ptr()),
            ..Default::default()
        })
        .collect();
    let message = MapiMessageW {
        nFileCount: u32::try_from(files.len()).map_err(|_| unavailable())?,
        lpFiles: files.as_mut_ptr(),
        ..Default::default()
    };
    // SAFETY: load only the system library. The exported function has the
    // LPMAPISENDMAILW ABI. All descriptors and NUL-terminated paths live until
    // the modal dialog returns. A missing client never prevents app startup.
    let status = unsafe {
        let module = LoadLibraryExW(w!("mapi32.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
            .map_err(|_| unavailable())?;
        let address = GetProcAddress(module, s!("MAPISendMailW"));
        let show: LPMAPISENDMAILW = std::mem::transmute(address);
        let result = show.map(|f| f(0, 0, &message, MAPI_DIALOG | MAPI_LOGON_UI, 0));
        let _ = FreeLibrary(module);
        result
    };
    match status {
        Some(0 | MAPI_USER_ABORT) => Ok(()),
        _ => Err(unavailable()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachments_must_still_be_the_same_regular_files() {
        let folder = tempfile::tempdir().unwrap();
        let archive = folder.path().join("자료.zip");
        fs::write(&archive, b"test").unwrap();
        let paths = [archive.clone()];
        let approved = Attachments::of(&paths).unwrap();
        assert_eq!(approved.paths(), paths);
        fs::write(&archive, b"changed").unwrap();
        assert_ne!(Attachments::of(&paths), Some(approved));
        assert_eq!(Attachments::of(&[folder.path().to_path_buf()]), None);
        assert_eq!(Attachments::of(&[]), None);
        assert_eq!(Attachments::of(&vec![archive.clone(); 33]), None);
        #[cfg(unix)]
        {
            let alias = folder.path().join("alias.zip");
            std::os::unix::fs::symlink(&archive, &alias).unwrap();
            assert_eq!(Attachments::of(&[alias]), None);
        }
    }
}
