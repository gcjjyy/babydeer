//! The real registry, and the few functions of Windows that are needed besides.

use std::{cell::Cell, io};

use babydeer_core::{Error, Result};
use windows::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, LPARAM, WPARAM},
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize,
            },
            Console::GetConsoleOutputCP,
            Environment::ExpandEnvironmentStringsW,
        },
        UI::{
            Shell::{
                AL_EFFECTIVE, ASSOCF_INIT_IGNOREUNKNOWN, ASSOCSTR_FRIENDLYAPPNAME,
                AT_FILEEXTENSION, ApplicationAssociationRegistration, AssocQueryStringW,
                IApplicationAssociationRegistration, SHCNE_ASSOCCHANGED, SHCNF_FLUSHNOWAIT,
                SHCNF_IDLIST, SHChangeNotify, ShellExecuteW,
            },
            WindowsAndMessaging::{
                HWND_BROADCAST, SMTO_ABORTIFHUNG, SW_SHOWNORMAL, SendMessageTimeoutW,
                WM_SETTINGCHANGE,
            },
        },
    },
    core::{HSTRING, PWSTR, w},
};
use windows_registry::{CLASSES_ROOT, CURRENT_USER, LOCAL_MACHINE, Type};

use super::registry::{Registry, Value};

const COMMON_ENVIRONMENT: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment";

fn is_missing(error: &windows::core::Error) -> bool {
    error.code() == ERROR_FILE_NOT_FOUND.to_hresult()
}

fn failed(error: windows::core::Error) -> Error {
    io::Error::from(error).into()
}

/// The computer this program runs on. In the end, others are told what has changed.
pub struct ThisComputer {
    // Must not live longer than COM, and fields are dropped in this order.
    associations: Option<IApplicationAssociationRegistration>,
    _com: Option<Com>,
    classes_changed: Cell<bool>,
    environment_changed: Cell<bool>,
}

impl ThisComputer {
    pub fn new() -> Self {
        let com = Com::start();
        // SAFETY: COM is ready on this thread, and the interface belongs to the class.
        // Without it, no program is known for any type.
        let associations = unsafe {
            CoCreateInstance(
                &ApplicationAssociationRegistration,
                None,
                CLSCTX_INPROC_SERVER,
            )
        };
        ThisComputer {
            associations: associations.ok(),
            _com: com,
            classes_changed: Cell::new(false),
            environment_changed: Cell::new(false),
        }
    }

    fn removed(&self, key: &str, result: windows::core::Result<()>) -> Result<()> {
        match result {
            Ok(()) => self.note_change(key),
            Err(error) if is_missing(&error) => {}
            Err(error) => return Err(failed(error)),
        }
        Ok(())
    }

    fn note_change(&self, key: &str) {
        if key == super::search_path::KEY {
            self.environment_changed.set(true);
        } else {
            self.classes_changed.set(true);
        }
    }
}

impl Drop for ThisComputer {
    fn drop(&mut self) {
        if self.classes_changed.get() {
            announce_classes();
        }
        if self.environment_changed.get() {
            announce_environment();
        }
    }
}

/// Consoles have an encoding for what programs print. A program without one is read by
/// something else, which knows what it does.
pub fn console_is_utf8() -> bool {
    // SAFETY: takes nothing and returns a number.
    matches!(unsafe { GetConsoleOutputCP() }, 0 | CP_UTF8)
}

const CP_UTF8: u32 = 65001;

/// COM on this thread, until it is dropped.
pub struct Com(());

impl Com {
    /// `None` if the thread already uses COM in another way, which is fine as well.
    pub fn start() -> Option<Self> {
        // SAFETY: may be called on any thread. Successful calls are balanced by `drop`.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
            .is_ok()
            .then_some(Com(()))
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: balances the call in `start`, whose thread it is still on, because
        // neither owner of this type is sent to another one.
        unsafe { CoUninitialize() }
    }
}

impl Registry for ThisComputer {
    fn value(&self, key: &str, name: &str) -> Result<Option<Value>> {
        let value = match CURRENT_USER.open(key).and_then(|key| key.get_value(name)) {
            Ok(value) => value,
            Err(error) if is_missing(&error) => return Ok(None),
            Err(error) => return Err(failed(error)),
        };
        let kind = value.ty();
        Ok(Some(match kind {
            Type::String => Value::Text(value.try_into().map_err(failed)?),
            Type::ExpandString => Value::Expandable(value.try_into().map_err(failed)?),
            Type::U32 => Value::Number(value.try_into().map_err(failed)?),
            _ => Value::Other,
        }))
    }

    fn set_value(&self, key: &str, name: &str, value: Value) -> Result<()> {
        self.note_change(key);
        let key = CURRENT_USER.create(key).map_err(failed)?;
        let result = match value {
            Value::Text(text) => key.set_string(name, text),
            Value::Expandable(text) => key.set_expand_string(name, text),
            Value::Number(number) => key.set_u32(name, number),
            Value::Other => return Err(Error::internal("this type of value is never written")),
        };
        result.map_err(failed)
    }

    fn remove_value(&self, key: &str, name: &str) -> Result<()> {
        let opened = CURRENT_USER.options().read().write().open(key);
        self.removed(key, opened.and_then(|key| key.remove_value(name)))
    }

    fn remove_key(&self, key: &str) -> Result<()> {
        self.removed(key, CURRENT_USER.remove_tree(key))
    }

    fn keys(&self, key: &str) -> Vec<String> {
        let key = CURRENT_USER.open(key);
        let names = key.and_then(|key| Ok(key.keys()?.collect::<Vec<String>>()));
        let mut names = names.unwrap_or_default();
        names.sort_by_key(|name| name.to_lowercase());
        names
    }

    fn values(&self, key: &str) -> Vec<String> {
        let key = CURRENT_USER.open(key);
        let names = key.and_then(|key| Ok(key.values()?.map(|(name, _)| name).collect()));
        names.unwrap_or_default()
    }

    fn class_exists(&self, class: &str) -> bool {
        !class.is_empty() && CLASSES_ROOT.open(class).is_ok()
    }

    fn class_of(&self, extension: &str) -> Option<String> {
        let extension = HSTRING::from(format!(".{extension}"));
        let associations = self.associations.as_ref()?;
        // SAFETY: the text lives until the call returns. The answer is a string that
        // belongs to the caller, who has to free it.
        unsafe {
            let class = associations
                .QueryCurrentDefault(&extension, AT_FILEEXTENSION, AL_EFFECTIVE)
                .ok()?;
            let text = class.to_string().ok();
            CoTaskMemFree(Some(class.as_ptr().cast()));
            text.filter(|text| !text.is_empty())
        }
    }

    fn program_of(&self, extension: &str) -> Option<String> {
        let extension = HSTRING::from(format!(".{extension}"));
        let mut buffer = [0u16; 1024];
        let mut len = 1024;
        // SAFETY: the buffer is as long as `len` says, and both live until the call
        // returns.
        let result = unsafe {
            AssocQueryStringW(
                // Without this, the name of the dialog "Open with" is the answer for
                // types nobody opens.
                ASSOCF_INIT_IGNOREUNKNOWN,
                ASSOCSTR_FRIENDLYAPPNAME,
                &extension,
                w!("open"),
                Some(PWSTR(buffer.as_mut_ptr())),
                &mut len,
            )
        };
        let text = buffer
            .split(|unit| *unit == 0)
            .next()
            .filter(|_| result.is_ok())?;
        (!text.is_empty()).then(|| String::from_utf16_lossy(text))
    }

    fn expand(&self, text: &str) -> String {
        // The longest variable there can be, and one for the end.
        let mut buffer = vec![0u16; 32_768];
        // SAFETY: the text and the buffer live until the call returns, and the length
        // of the buffer is passed with it.
        let len = unsafe { ExpandEnvironmentStringsW(&HSTRING::from(text), Some(&mut buffer)) };
        // The length includes the zero at the end, and is 0 after a failure.
        let end = usize::try_from(len).ok().and_then(|len| len.checked_sub(1));
        let expanded = end.and_then(|end| buffer.get(..end));
        expanded.map_or_else(|| text.to_owned(), String::from_utf16_lossy)
    }

    fn common_search_path(&self) -> String {
        let key = LOCAL_MACHINE.open(COMMON_ENVIRONMENT);
        key.and_then(|key| key.get_string("Path"))
            .unwrap_or_default()
    }
}

/// Explorer reads icons and programs again.
fn announce_classes() {
    // This process may end before Windows would send it by itself.
    let flags = SHCNF_IDLIST | SHCNF_FLUSHNOWAIT;
    // SAFETY: this event has no parameters.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, flags, None, None) }
}

/// Programs that start others, above all Explorer, read the environment again.
fn announce_environment() {
    let name = w!("Environment");
    // SAFETY: the text is a constant. Windows passes on texts of this message to
    // other processes itself, and nobody waits longer than the given time.
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(name.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            1000,
            None,
        );
    }
}

/// Opens an address like a double click would.
pub fn open(address: &str) -> Result<()> {
    let _com = Com::start();
    // SAFETY: the texts live until the call returns.
    let result = unsafe {
        let address = HSTRING::from(address);
        ShellExecuteW(None, w!("open"), &address, None, None, SW_SHOWNORMAL)
    };
    // Not a handle in spite of its type: numbers up to 32 are errors.
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err(Error::unsupported_operation(
            "windows cannot open its settings",
        ))
    }
}
