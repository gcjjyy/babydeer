//! What the application layer asks of the program with the windows: starting other
//! programs, the clipboard, and telling the page about changes.

use std::path::{Path, PathBuf};

use babydeer_app::desktop::{Host, Intent};
use babydeer_core::{Error, Result};
use serde::Serialize;
use tauri::AppHandle;

use crate::{clipboard, windows};

pub struct WindowHost {
    app: AppHandle,
    label: String,
}

impl WindowHost {
    pub fn new(app: AppHandle, label: String) -> Self {
        WindowHost { app, label }
    }
}

/// `onEntryChanged` of the contract.
#[derive(Clone, Serialize)]
struct EntryChanged {
    archive: u64,
    entry: String,
}

impl Host for WindowHost {
    fn open_file(&self, path: &Path) -> Result<()> {
        open_with_default(path)
    }

    fn reveal(&self, path: &Path) -> Result<()> {
        reveal(path)
    }

    fn open_archive(&self, path: &Path) -> Result<()> {
        let path = path.to_path_buf();
        match windows::open(&self.app, Intent::Open { path }) {
            Some(_) => Ok(()),
            None => Err(Error::internal("the window could not be opened")),
        }
    }

    fn copy_files(&self, files: &[PathBuf]) -> Result<()> {
        clipboard::set_files(&self.app, files.to_vec())
    }

    fn entry_changed(&self, archive: u64, entry: &str) {
        let event = EntryChanged {
            archive,
            entry: entry.to_owned(),
        };
        windows::emit(&self.app, &self.label, "entry-changed", event);
    }

    fn type_name(&self, file_name: &str) -> Option<String> {
        type_name(file_name)
    }
}

/// For the part of the application layer that belongs to no window, and so never asks for
/// anything.
pub struct Nobody;

impl Host for Nobody {
    fn open_file(&self, _: &Path) -> Result<()> {
        Err(no_window())
    }

    fn reveal(&self, _: &Path) -> Result<()> {
        Err(no_window())
    }

    fn open_archive(&self, _: &Path) -> Result<()> {
        Err(no_window())
    }

    fn copy_files(&self, _: &[PathBuf]) -> Result<()> {
        Err(no_window())
    }

    fn entry_changed(&self, _: u64, _: &str) {}
}

fn no_window() -> Error {
    Error::internal("there is no window")
}

fn launch(what: &std::ffi::OsStr) -> Result<()> {
    #[cfg(target_os = "linux")]
    if crate::image::content().is_some() {
        return linux::open_from_image(what);
    }
    open::that_detached(what).map_err(Error::from)
}

pub fn open_with_default(path: &Path) -> Result<()> {
    let path = std::path::absolute(path)?;
    path.metadata()
        .map_err(|e| Error::from(e).with_path(&path))?;
    launch(path.as_os_str()).map_err(|e| e.with_path(&path))
}

pub fn reveal(path: &Path) -> Result<()> {
    let path = std::path::absolute(path)?;
    path.symlink_metadata()
        .map_err(|e| Error::from(e).with_path(&path))?;
    reveal_item(&path).map_err(|e| e.with_path(&path))
}

pub fn open_url(url: &str) -> Result<()> {
    launch(url.as_ref())
}

#[cfg(target_os = "macos")]
fn reveal_item(path: &Path) -> Result<()> {
    let status = std::process::Command::new("/usr/bin/open")
        .arg("-R")
        .arg(path)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::new(babydeer_core::ErrorCode::Io, status.to_string()))
    }
}

#[cfg(windows)]
fn reveal_item(path: &Path) -> Result<()> {
    use std::{os::windows::process::CommandExt, process::Command};

    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    Command::new(PathBuf::from(root).join("explorer.exe"))
        .raw_arg(explorer_selection(path)?)
        .spawn()?;
    Ok(())
}

// Explorer parses commas itself, even when the name contains no spaces. Quote
// the entire path, rejecting anything that could end that quoted argument.
#[cfg(any(windows, test))]
fn explorer_selection(path: &Path) -> Result<std::ffi::OsString> {
    if !path.is_absolute() || path.as_os_str().as_encoded_bytes().contains(&b'"') {
        return Err(Error::new(
            babydeer_core::ErrorCode::UnsafePath,
            "invalid selection",
        ));
    }
    let mut argument = std::ffi::OsString::from("/select,\"");
    argument.push(path);
    argument.push("\"");
    Ok(argument)
}

#[cfg(target_os = "linux")]
use linux::{reveal_item, type_name};

#[cfg(target_os = "linux")]
mod linux {
    use std::{
        ffi::OsStr,
        path::Path,
        process::{Command, Stdio},
    };

    use babydeer_core::{Error, ErrorCode, Result};
    use gtk::{
        gio::{self, prelude::*},
        glib,
    };

    use crate::image;

    pub fn type_name(file_name: &str) -> Option<String> {
        let (content_type, _) = gio::content_type_guess(Some(file_name), None::<&[u8]>);
        Some(gio::content_type_get_description(&content_type).into())
    }

    fn selection(path: &Path) -> glib::Variant {
        let uri = gio::File::for_path(path).uri();
        (vec![uri.as_str()], "").to_variant()
    }

    pub fn reveal_item(path: &Path) -> Result<()> {
        const MANAGER: &str = "org.freedesktop.FileManager1";
        let shown =
            gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).and_then(|bus| {
                bus.call_sync(
                    Some(MANAGER),
                    "/org/freedesktop/FileManager1",
                    MANAGER,
                    "ShowItems",
                    Some(&selection(path)),
                    None,
                    gio::DBusCallFlags::NONE,
                    5000,
                    gio::Cancellable::NONE,
                )
            });
        if shown.is_ok() {
            return Ok(());
        }
        // Some desktops have a file manager but no selection service.
        super::open_with_default(path.parent().unwrap_or(path))
    }

    pub fn open_from_image(what: &OsStr) -> Result<()> {
        let mut command = Command::new("xdg-open");
        command.arg(what).stdin(Stdio::null());
        command.stdout(Stdio::null()).stderr(Stdio::null());
        image::clean_environment(&mut command);
        let mut child = command.spawn()?;
        // It ends as soon as it has started the right program, and says whether it could.
        let status = child.wait()?;
        if status.success() {
            return Ok(());
        }
        Err(Error::new(ErrorCode::Io, "no program for it was found"))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn types_have_names() {
            assert!(type_name("run.sh").is_some_and(|name| !name.is_empty()));
        }

        #[test]
        fn file_manager_gets_one_encoded_uri() {
            let arguments = selection(Path::new("/tmp/a file #1.zip"));
            assert_eq!(arguments.type_().as_str(), "(ass)");
            assert_eq!(
                arguments.get::<(Vec<String>, String)>(),
                Some((
                    vec!["file:///tmp/a%20file%20%231.zip".into()],
                    String::new()
                ))
            );
        }
    }
}

#[test]
fn explorer_quotes_one_absolute_selection() {
    let root = std::path::absolute(std::env::temp_dir()).unwrap();
    let file = root.join("아기사슴,a & b.zip");
    assert_eq!(
        explorer_selection(&file).unwrap(),
        format!("/select,\"{}\"", file.display()).as_str()
    );
    assert!(explorer_selection(Path::new("file.zip")).is_err());
    assert!(explorer_selection(&root.join("a\",b")).is_err());
}

#[cfg(windows)]
fn type_name(file_name: &str) -> Option<String> {
    use winsafe::{SHGetFileInfo, co};
    // The name is enough. There is no such file.
    let flags = co::SHGFI::TYPENAME | co::SHGFI::USEFILEATTRIBUTES;
    let (_, info) = SHGetFileInfo(file_name, co::FILE_ATTRIBUTE::NORMAL, flags).ok()?;
    Some(info.szTypeName()).filter(|name| !name.is_empty())
}

#[cfg(target_os = "macos")]
fn type_name(file_name: &str) -> Option<String> {
    use objc2_foundation::NSString;
    use objc2_uniform_type_identifiers::UTType;
    let (_, extension) = file_name.rsplit_once('.')?;
    let known = UTType::typeWithFilenameExtension(&NSString::from_str(extension))?;
    Some(known.localizedDescription()?.to_string())
}
