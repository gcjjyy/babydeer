//! The COM server behind the entries of the right-click menu.
//!
//! After a click, Explorer looks for the class of the entry, and Windows starts its
//! server: `babydeer-gui.exe --shell-verb extract-here -Embedding`. This process
//! registers a factory. Explorer creates an object with it, tells it the selection
//! and calls `Execute`. Explorer waits for the answer, so the work begins after the
//! end of this conversation, when the process has become an ordinary program that
//! knows its files.
//! <https://learn.microsoft.com/windows/win32/shell/how-to-employ-the-verb-selection-model>

use std::{
    ffi::{OsString, c_void},
    os::windows::ffi::OsStringExt as _,
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
};

use babydeer_core::{Error, Result};
use windows::{
    Win32::{
        Foundation::{CLASS_E_NOAGGREGATION, E_NOTIMPL, LPARAM, POINT, WPARAM},
        System::{
            Com::{
                CLSCTX_LOCAL_SERVER, CoRegisterClassObject, CoRevokeClassObject, CoTaskMemFree,
                IClassFactory, IClassFactory_Impl, REGCLS_SINGLEUSE,
                StructuredStorage::IPropertyBag,
            },
            Threading::GetCurrentThreadId,
        },
        UI::{
            Shell::{
                IExecuteCommand, IExecuteCommand_Impl, IInitializeCommand, IInitializeCommand_Impl,
                IObjectWithSelection, IObjectWithSelection_Impl, IShellItemArray,
                SIGDN_FILESYSPATH,
            },
            WindowsAndMessaging::{
                DispatchMessageW, GetMessageW, KillTimer, MSG, PostThreadMessageW, SetTimer,
                TranslateMessage, WM_QUIT, WM_TIMER,
            },
        },
    },
    core::{BOOL, GUID, IUnknown, Interface as _, PCWSTR, Ref, implement},
};

use super::shell::Com;

/// COM itself gives up on a server after this time, in milliseconds.
const PATIENCE: u32 = 60_000;

type Paths = Arc<Mutex<Vec<PathBuf>>>;

/// The thread that waits, and what it is waiting for.
#[derive(Clone)]
struct Receiver {
    thread: u32,
    paths: Paths,
}

impl Receiver {
    fn new() -> Self {
        Receiver {
            // SAFETY: only returns a number.
            thread: unsafe { GetCurrentThreadId() },
            paths: Paths::default(),
        }
    }
}

/// Waits for the call of Explorer. Things without a path, such as the photos on a
/// phone, are left out.
pub fn receive_selection(class: u128) -> Result<Vec<PathBuf>> {
    let com = Com::start();
    let receiver = Receiver::new();
    let paths = receiver.paths.clone();
    let factory: IClassFactory = Factory(receiver).into();
    let served = serve(&GUID::from_u128(class), &factory);
    drop(factory);
    drop(com);
    served.map_err(|error| {
        let message = "the menu of windows cannot be answered";
        Error::unsupported_operation(message).with_source(std::io::Error::from(error))
    })?;
    let paths = std::mem::take(&mut *paths.lock().unwrap_or_else(PoisonError::into_inner));
    if paths.is_empty() {
        return Err(Error::invalid_argument("windows did not pass any file"));
    }
    Ok(paths)
}

/// Offers the factory until [`Command`] has ended the loop.
fn serve(class: &GUID, factory: &IClassFactory) -> windows::core::Result<()> {
    // SAFETY: COM is ready on this thread, and the factory outlives its registration,
    // which ends before this function does.
    let registration =
        unsafe { CoRegisterClassObject(class, factory, CLSCTX_LOCAL_SERVER, REGCLS_SINGLEUSE)? };
    // SAFETY: a timer without window and function only sends messages to this thread.
    let timer = unsafe { SetTimer(None, 0, PATIENCE, None) };
    let mut message = MSG::default();
    // Calls from other processes arrive as messages.
    // SAFETY: the message lives as long as the loop, and all calls are about this
    // thread, as COM demands.
    unsafe {
        // The result is -1 after an error, which must not be taken for a message.
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            if message.message == WM_TIMER && message.wParam.0 == timer {
                break;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        let _ = KillTimer(None, timer);
        CoRevokeClassObject(registration)
    }
}

#[implement(IClassFactory)]
struct Factory(Receiver);

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        interface: *const GUID,
        object: *mut *mut c_void,
    ) -> windows::core::Result<()> {
        if !outer.is_null() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let command: IExecuteCommand = Command(self.0.clone()).into();
        // SAFETY: the caller passes valid pointers, that is the contract of this method.
        unsafe { command.query(interface, object).ok() }
    }

    fn LockServer(&self, _lock: BOOL) -> windows::core::Result<()> {
        Ok(())
    }
}

/// The object Explorer talks to. It asks for all three interfaces.
#[implement(IExecuteCommand, IObjectWithSelection, IInitializeCommand)]
struct Command(Receiver);

impl IObjectWithSelection_Impl for Command_Impl {
    fn SetSelection(&self, items: Ref<IShellItemArray>) -> windows::core::Result<()> {
        let found = items
            .as_ref()
            .map(file_paths)
            .transpose()?
            .unwrap_or_default();
        *self.0.paths.lock().unwrap_or_else(PoisonError::into_inner) = found;
        Ok(())
    }

    fn GetSelection(&self, _: *const GUID, _: *mut *mut c_void) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
}

impl IExecuteCommand_Impl for Command_Impl {
    fn SetKeyState(&self, _: u32) -> windows::core::Result<()> {
        Ok(())
    }

    fn SetParameters(&self, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }

    fn SetPosition(&self, _: &POINT) -> windows::core::Result<()> {
        Ok(())
    }

    fn SetShowWindow(&self, _: i32) -> windows::core::Result<()> {
        Ok(())
    }

    fn SetNoShowUI(&self, _: BOOL) -> windows::core::Result<()> {
        Ok(())
    }

    fn SetDirectory(&self, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }

    fn Execute(&self) -> windows::core::Result<()> {
        // SAFETY: may be called on any thread. The message ends the loop in `serve`,
        // but only after the answer to this call was sent.
        unsafe { PostThreadMessageW(self.0.thread, WM_QUIT, WPARAM(0), LPARAM(0)) }
    }
}

impl IInitializeCommand_Impl for Command_Impl {
    fn Initialize(&self, _: &PCWSTR, _: Ref<IPropertyBag>) -> windows::core::Result<()> {
        Ok(())
    }
}

fn file_paths(items: &IShellItemArray) -> windows::core::Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    // SAFETY: the interface is valid during the call it came with. Each name is a
    // string that belongs to the caller, who has to free it.
    unsafe {
        for i in 0..items.GetCount()? {
            let Ok(name) = items.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH) else {
                continue;
            };
            paths.push(OsString::from_wide(name.as_wide()).into());
            CoTaskMemFree(Some(name.as_ptr().cast()));
        }
    }
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use windows::{
        Win32::UI::Shell::{
            Common::ITEMIDLIST, SHCreateShellItemArrayFromIDLists, SHParseDisplayName,
        },
        core::HSTRING,
    };

    use super::*;

    fn selection(paths: &[PathBuf]) -> IShellItemArray {
        // SAFETY: only results of the previous calls are passed on, as documented. The
        // lists of a test need not be freed.
        unsafe {
            let ids: Vec<*const ITEMIDLIST> = paths
                .iter()
                .map(|path| {
                    let mut id = std::ptr::null_mut();
                    let path = HSTRING::from(path.as_path());
                    SHParseDisplayName(&path, None, &mut id, 0, None).unwrap();
                    id.cast_const()
                })
                .collect();
            SHCreateShellItemArrayFromIDLists(&ids).unwrap()
        }
    }

    /// The part of Explorer, but in the same process. `tests/system` has the whole
    /// conversation.
    #[test]
    fn receives_everything_that_was_selected() {
        let folder = tempfile::tempdir().unwrap();
        let mut paths = vec![folder.path().join("a folder")];
        fs::create_dir(&paths[0]).unwrap();
        for i in 0..200 {
            paths.push(folder.path().join(format!("파일 {i}.zip")));
            fs::write(&paths[i + 1], "x").unwrap();
        }
        let receiver = Receiver::new();
        let shared = receiver.paths.clone();
        let factory: IClassFactory = Factory(receiver).into();
        let _com = Com::start();
        // SAFETY: COM is ready on this thread, and all objects belong to it.
        unsafe {
            let command: IExecuteCommand = factory.CreateInstance(None).unwrap();
            let with_selection: IObjectWithSelection = command.cast().unwrap();
            with_selection.SetSelection(&selection(&paths)).unwrap();
            command.Execute().unwrap();
        }
        let mut message = MSG::default();
        // SAFETY: the message lives until the call returns.
        assert_eq!(
            unsafe { GetMessageW(&mut message, None, 0, 0) }.0,
            0,
            "the loop has to end"
        );
        // Explorer writes out what is shortened in the path of a folder ("RUNNER~1").
        let real = |paths: &[PathBuf]| -> Vec<_> {
            let real = paths.iter().map(|path| fs::canonicalize(path).unwrap());
            real.collect()
        };
        assert_eq!(real(&shared.lock().unwrap()), real(&paths));
    }
}
