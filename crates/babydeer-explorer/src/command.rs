//! Windows 11's IExplorerCommand, hosted in a separate COM surrogate.
//! <https://learn.microsoft.com/windows/apps/desktop/modernize/integrate-packaged-app-with-file-explorer>

use std::{
    ffi::{OsString, c_void},
    os::windows::ffi::OsStringExt,
    path::Path,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
};

use windows::{
    Win32::{
        Foundation::{
            CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_NOTIMPL, E_POINTER, S_FALSE, S_OK,
        },
        System::Com::{
            CLSCTX_LOCAL_SERVER, CoCreateInstance, CoTaskMemFree, IBindCtx, IClassFactory,
            IClassFactory_Impl,
        },
        UI::Shell::{
            ECF_DEFAULT, ECF_HASSUBCOMMANDS, ECF_SEPARATORBEFORE, ECS_ENABLED, ECS_HIDDEN,
            IEnumExplorerCommand, IEnumExplorerCommand_Impl, IExecuteCommand, IExplorerCommand,
            IExplorerCommand_Impl, IObjectWithSelection, IShellItemArray, SHStrDupW,
            SIGDN_FILESYSPATH,
        },
    },
    core::{BOOL, GUID, HRESULT, HSTRING, IUnknown, Interface, PWSTR, Ref, Result, implement},
};
use windows_registry::CURRENT_USER;

use crate::menu::{self, Menu, Verb};

/// The command shared by files and directories in AppxManifest.xml.
const CLASS: GUID = GUID::from_u128(0x41952ce9_2795_40ed_9135_1b9e6f07882b);
static OBJECTS: AtomicUsize = AtomicUsize::new(0);
static LOCKS: AtomicUsize = AtomicUsize::new(0);

pub(crate) struct Lifetime;

impl Lifetime {
    pub(crate) fn new() -> Self {
        OBJECTS.fetch_add(1, Ordering::Relaxed);
        Self
    }
}

impl Drop for Lifetime {
    fn drop(&mut self) {
        OBJECTS.fetch_sub(1, Ordering::Release);
    }
}

#[unsafe(no_mangle)]
extern "system" fn DllCanUnloadNow() -> HRESULT {
    if OBJECTS.load(Ordering::Acquire) == 0 && LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

#[unsafe(no_mangle)]
unsafe extern "system" fn DllGetClassObject(
    class: *const GUID,
    interface: *const GUID,
    object: *mut *mut c_void,
) -> HRESULT {
    if class.is_null() || interface.is_null() || object.is_null() {
        return E_POINTER;
    }
    // SAFETY: COM provides pointers to two identifiers and the output slot.
    unsafe {
        object.write(std::ptr::null_mut());
        if *class != CLASS && *class != crate::preview::CLASS {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        let factory: IClassFactory = Factory {
            preview: *class == crate::preview::CLASS,
            _lifetime: Lifetime::new(),
        }
        .into();
        factory.query(interface, object)
    }
}

#[implement(IClassFactory)]
struct Factory {
    preview: bool,
    _lifetime: Lifetime,
}

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<IUnknown>,
        interface: *const GUID,
        object: *mut *mut c_void,
    ) -> Result<()> {
        if !outer.is_null() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        if interface.is_null() || object.is_null() {
            return Err(E_POINTER.into());
        }
        let root: IUnknown = if self.preview {
            crate::preview::handler()
        } else {
            Command::new(None).into()
        };
        // SAFETY: the interface id and the output slot belong to the COM caller.
        unsafe { root.query(interface, object).ok() }
    }

    fn LockServer(&self, lock: BOOL) -> Result<()> {
        if lock.as_bool() {
            LOCKS.fetch_add(1, Ordering::Relaxed);
        } else {
            let _ = LOCKS.try_update(Ordering::Release, Ordering::Relaxed, |n| n.checked_sub(1));
        }
        Ok(())
    }
}

/// Explorer decides which verbs to offer from the first item. The desktop app
/// still receives the whole selection, including long and non-Unicode paths.
fn menu_for(items: &IShellItemArray) -> Option<Menu> {
    // SAFETY: the array is valid for the duration of the shell call. Windows
    // returns a terminated name that the caller frees with CoTaskMemFree.
    let path = unsafe {
        let name = items
            .GetItemAt(0)
            .ok()?
            .GetDisplayName(SIGDN_FILESYSPATH)
            .ok()?;
        let path = OsString::from_wide(name.as_wide());
        CoTaskMemFree(Some(name.as_ptr().cast()));
        path
    };
    menu::read(
        Path::new(&path),
        |key, name| {
            let key = CURRENT_USER.open(key).ok()?;
            if name == "CommandFlags" {
                return key.get_u32(name).ok().map(|flags| flags.to_string());
            }
            key.get_string(name).ok()
        },
        |key| {
            CURRENT_USER
                .open(key)
                .and_then(|k| Ok(k.keys()?.collect()))
                .unwrap_or_default()
        },
    )
}

fn text(label: &str) -> Result<PWSTR> {
    // SAFETY: the HSTRING outlives the copy. The shell owns the new string.
    unsafe { SHStrDupW(&HSTRING::from(label)) }
}

#[implement(IExplorerCommand)]
struct Command {
    verb: Option<Verb>,
    menu: Mutex<Menu>,
    _lifetime: Lifetime,
}

impl Command {
    fn new(verb: Option<Verb>) -> Self {
        Self {
            verb,
            menu: Mutex::default(),
            _lifetime: Lifetime::new(),
        }
    }

    fn current(&self, items: Ref<IShellItemArray>) -> std::sync::MutexGuard<'_, Menu> {
        let snapshot = items
            .as_ref()
            .map(|items| menu_for(items).unwrap_or_default());
        let mut menu = self.menu.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(snapshot) = snapshot {
            *menu = snapshot;
        }
        menu
    }
}

impl IExplorerCommand_Impl for Command_Impl {
    fn GetTitle(&self, items: Ref<IShellItemArray>) -> Result<PWSTR> {
        if let Some(verb) = &self.verb {
            return text(&verb.title);
        }
        let menu = self.current(items);
        text(if menu.title.is_empty() {
            "Baby Deer"
        } else {
            &menu.title
        })
    }

    fn GetIcon(&self, items: Ref<IShellItemArray>) -> Result<PWSTR> {
        if self.verb.is_some() {
            return Err(E_NOTIMPL.into());
        }
        text(&self.current(items).icon)
    }

    fn GetToolTip(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        Err(E_NOTIMPL.into())
    }

    fn GetCanonicalName(&self) -> Result<GUID> {
        match &self.verb {
            Some(verb) => GUID::try_from(verb.class.as_str()),
            None => Ok(CLASS),
        }
    }

    fn GetState(&self, items: Ref<IShellItemArray>, _: BOOL) -> Result<u32> {
        let visible = self.verb.is_some() || !self.current(items).verbs.is_empty();
        Ok(if visible { ECS_ENABLED } else { ECS_HIDDEN }.0 as u32)
    }

    fn Invoke(&self, items: Ref<IShellItemArray>, _: Ref<IBindCtx>) -> Result<()> {
        if self.verb.is_none() {
            return Err(E_NOTIMPL.into());
        }
        let class = self.GetCanonicalName()?;
        let items = items.ok()?;
        // SAFETY: Explorer has initialised COM. Only the existing out-of-process
        // server for this action is allowed. The selection is valid until return.
        unsafe {
            let action: IExecuteCommand = CoCreateInstance(&class, None, CLSCTX_LOCAL_SERVER)?;
            action.cast::<IObjectWithSelection>()?.SetSelection(items)?;
            action.Execute()
        }
    }

    fn GetFlags(&self) -> Result<u32> {
        let flags = match self.verb.as_ref() {
            None => ECF_HASSUBCOMMANDS,
            Some(verb) if verb.separator => ECF_SEPARATORBEFORE,
            Some(_) => ECF_DEFAULT,
        };
        Ok(flags.0 as u32)
    }

    fn EnumSubCommands(&self) -> Result<IEnumExplorerCommand> {
        if self.verb.is_some() {
            return Err(E_NOTIMPL.into());
        }
        let menu = self.menu.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(Commands::new(menu.verbs.clone().into(), 0).into())
    }
}

#[implement(IEnumExplorerCommand)]
struct Commands {
    verbs: Arc<[Verb]>,
    cursor: Mutex<usize>,
    _lifetime: Lifetime,
}

impl Commands {
    fn new(verbs: Arc<[Verb]>, offset: usize) -> Self {
        Self {
            verbs,
            cursor: Mutex::new(offset),
            _lifetime: Lifetime::new(),
        }
    }

    fn position(&self) -> std::sync::MutexGuard<'_, usize> {
        self.cursor.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl IEnumExplorerCommand_Impl for Commands_Impl {
    fn Next(
        &self,
        count: u32,
        output: *mut Option<IExplorerCommand>,
        fetched: *mut u32,
    ) -> HRESULT {
        if output.is_null() || (fetched.is_null() && count != 1) {
            return E_POINTER;
        }
        let mut position = self.position();
        let mut done = 0;
        for verb in self.verbs.iter().skip(*position).take(count as usize) {
            let entry = Command::new(Some(verb.clone())).into();
            // SAFETY: the caller provides count writable slots. Transfer one
            // reference per returned entry, without reading uninitialised memory.
            unsafe {
                output.add(done as usize).write(Some(entry));
            }
            done += 1;
        }
        if !fetched.is_null() {
            // SAFETY: this optional output is a writable count when present.
            unsafe {
                fetched.write(done);
            }
        }
        *position += done as usize;
        if done == count { S_OK } else { S_FALSE }
    }

    fn Skip(&self, count: u32) -> Result<()> {
        let mut position = self.position();
        let next = position.saturating_add(count as usize);
        *position = next.min(self.verbs.len());
        if next > self.verbs.len() {
            Err(S_FALSE.into())
        } else {
            Ok(())
        }
    }

    fn Reset(&self) -> Result<()> {
        *self.position() = 0;
        Ok(())
    }

    fn Clone(&self) -> Result<IEnumExplorerCommand> {
        Ok(Commands::new(self.verbs.clone(), *self.position()).into())
    }
}
