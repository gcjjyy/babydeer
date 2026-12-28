//! The part of the program that calls Windows, and the only one with `unsafe`. What it
//! offers to the others cannot be used in a wrong way.
#![allow(unsafe_code)]

use std::{
    cell::RefCell,
    env,
    ffi::OsString,
    fs, io,
    mem::size_of,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
};

use babydeer_sfx::KnownFolder;
#[cfg(target_pointer_width = "64")]
use windows::Win32::UI::WindowsAndMessaging::{GetWindowLongPtrW, SetWindowLongPtrW};
#[cfg(target_pointer_width = "32")]
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowLongW as GetWindowLongPtrW, SetWindowLongW as SetWindowLongPtrW,
};
use windows::{
    Win32::{
        Foundation::{
            ERROR_CANCELLED, FILETIME, HANDLE, HINSTANCE, HWND, LPARAM, RECT, SYSTEMTIME, WPARAM,
        },
        Globalization::{
            DATE_SHORTDATE, GetDateFormatEx, GetTimeFormatEx, GetUserDefaultUILanguage,
            LCIDToLocaleName, TIME_NOSECONDS,
        },
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree,
            },
            Console::{
                ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, SetStdHandle,
            },
            LibraryLoader::{
                GetModuleHandleW, LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
            },
            Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject},
            Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
        },
        UI::{
            Controls::{
                LoadIconWithScaleDown, PBM_SETPOS, TASKDIALOG_BUTTON, TASKDIALOG_FLAGS,
                TASKDIALOGCONFIG, TASKDIALOGCONFIG_0, TD_ERROR_ICON, TD_INFORMATION_ICON,
                TD_SHIELD_ICON, TD_WARNING_ICON, TDF_ALLOW_DIALOG_CANCELLATION,
                TDF_POSITION_RELATIVE_TO_WINDOW, TDF_SIZE_TO_CONTENT, TDF_USE_COMMAND_LINKS,
                TaskDialogIndirect,
            },
            Input::KeyboardAndMouse::{EnableWindow, SetFocus},
            Shell::{
                FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_ProgramFiles, FOS_FORCEFILESYSTEM,
                FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, IShellItem, KF_FLAG_DEFAULT,
                SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHCreateItemFromParsingName,
                SHELLEXECUTEINFOW, SHGetKnownFolderPath, SIGDN_FILESYSPATH, ShellExecuteExW,
            },
            WindowsAndMessaging::{
                DLGTEMPLATE, DM_SETDEFID, DialogBoxIndirectParamW, EndDialog, GetClientRect,
                GetDlgItem, GetWindowTextLengthW, GetWindowTextW, ICON_BIG, ICON_SMALL,
                NONCLIENTMETRICSW, SPI_GETNONCLIENTMETRICS, STM_SETICON, SW_HIDE, SW_SHOW,
                SW_SHOWNORMAL, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SendMessageW,
                SetForegroundWindow, SetTimer, SetWindowTextW, ShowWindow, SystemParametersInfoW,
                WINDOW_LONG_PTR_INDEX, WM_COMMAND, WM_INITDIALOG, WM_NEXTDLGCTL, WM_SETICON,
                WM_TIMER,
            },
        },
    },
    core::{BOOL, GUID, HSTRING, PCWSTR, PWSTR},
};

use crate::texts::Texts;

/// Number of the icon among the resources, see `resources/program.rc`.
const ICON: PCWSTR = PCWSTR(1 as _);

/// To be called before anything else.
pub fn prepare() {
    // SAFETY: both only change settings of this process.
    unsafe {
        // The program is usually started in a folder full of downloads. Nothing in there
        // may take the place of a library of the system.
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
        // For the dialog that chooses a folder.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
}

pub fn known_folder(folder: KnownFolder) -> Option<PathBuf> {
    let id: &GUID = match folder {
        KnownFolder::Temp => return Some(env::temp_dir()),
        KnownFolder::ProgramFiles => {
            // What the others call Program Files; programs with 32 bits have their own.
            if let Some(folder) = env::var_os("ProgramW6432") {
                return Some(folder.into());
            }
            &FOLDERID_ProgramFiles
        }
        KnownFolder::Desktop => &FOLDERID_Desktop,
        KnownFolder::Documents => &FOLDERID_Documents,
    };
    // SAFETY: `id` is valid, and `take_text` frees the result.
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        Some(PathBuf::from(take_text(path)))
    }
}

/// Copy a text that Windows has allocated, and free it.
///
/// # Safety
/// `text` ends with a zero and comes from the allocator of COM.
unsafe fn take_text(text: PWSTR) -> OsString {
    // SAFETY: the caller promises it.
    unsafe {
        let copy = OsString::from_wide(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        copy
    }
}

/// Language of the menus and windows of Windows, for example `ko-KR`.
pub fn language() -> String {
    let mut name = [0; 85];
    // SAFETY: the function gets the length of the buffer together with it.
    let len = unsafe { LCIDToLocaleName(GetUserDefaultUILanguage().into(), Some(&mut name), 0) };
    let len = usize::try_from(len).unwrap_or_default().saturating_sub(1);
    String::from_utf16_lossy(name.get(..len).unwrap_or_default())
}

/// A time in 100 nanoseconds since 1601, the way the user has chosen for this computer.
pub fn date_time(ticks: u64) -> Option<String> {
    let time = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    let (mut date, mut hours) = ([0; 80], [0; 80]);
    // SAFETY: the functions get the length of the buffers together with them.
    let (date_len, hours_len) = unsafe {
        FileTimeToSystemTime(&time, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
        let local = Some(&raw const local);
        let user = PCWSTR::null();
        (
            GetDateFormatEx(user, DATE_SHORTDATE, local, None, Some(&mut date), None),
            GetTimeFormatEx(user, TIME_NOSECONDS, local, None, Some(&mut hours)),
        )
    };
    let text = |buffer: &[u16], len: i32| {
        let len = usize::try_from(len).ok()?.checked_sub(1)?;
        buffer.get(..len).map(String::from_utf16_lossy)
    };
    Some(format!(
        "{} {}",
        text(&date, date_len)?,
        text(&hours, hours_len)?
    ))
}

/// Write to where a script expects messages, or to the console that the program was
/// started from. There is none if somebody has clicked on it.
pub fn print_error(text: &str) {
    // SAFETY: the handle that is set stays open, because `into_raw_handle` gives it away.
    unsafe {
        let is_connected = GetStdHandle(STD_ERROR_HANDLE).is_ok_and(|h| !h.is_invalid());
        if !is_connected && AttachConsole(ATTACH_PARENT_PROCESS).is_ok() {
            let console = fs::File::options().read(true).write(true).open("CONOUT$");
            if let Ok(console) = console {
                let _ = SetStdHandle(STD_ERROR_HANDLE, HANDLE(console.into_raw_handle()));
            }
        }
    }
    eprintln!("{text}");
}

pub fn show(texts: &Texts, title: &str, text: &str) {
    ask(
        None,
        &Question {
            title,
            heading: title,
            text,
            icon: Icon::Information,
            buttons: &[(1, texts.get("close"))],
            ..Question::default()
        },
    );
}

/// A program that was started with other rights.
pub struct Process(OwnedHandle);

impl Process {
    /// Wait for its end. Returns what it says about its success.
    pub fn wait(&self) -> i32 {
        let handle = HANDLE(self.0.as_raw_handle());
        let mut code = 1;
        // SAFETY: the handle is open as long as `self` exists.
        unsafe {
            WaitForSingleObject(handle, INFINITE);
            let _ = GetExitCodeProcess(handle, &mut code);
        }
        code as i32
    }
}

/// Start a program as administrator. Windows asks the user.
pub fn start_elevated(program: &Path, arguments: &str, folder: &Path) -> io::Result<Process> {
    let (program, arguments) = (HSTRING::from(program), HSTRING::from(arguments));
    let folder = HSTRING::from(folder);
    let verb = HSTRING::from("runas");
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(program.as_ptr()),
        lpParameters: PCWSTR(arguments.as_ptr()),
        lpDirectory: PCWSTR(folder.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..SHELLEXECUTEINFOW::default()
    };
    // SAFETY: all texts live until the end of the function, and the handle of the process
    // belongs to whoever asks for it by `SEE_MASK_NOCLOSEPROCESS`.
    unsafe {
        ShellExecuteExW(&mut info).map_err(|e| match e {
            e if e.code() == ERROR_CANCELLED.to_hresult() => io::ErrorKind::PermissionDenied.into(),
            e => io::Error::from(e),
        })?;
        let process = info.hProcess;
        if process.is_invalid() {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(Process(OwnedHandle::from_raw_handle(process.0)))
    }
}

/// Font of messages, and its size in points.
pub fn message_font() -> (String, u16) {
    let mut metrics = NONCLIENTMETRICSW {
        cbSize: size_of::<NONCLIENTMETRICSW>() as u32,
        ..NONCLIENTMETRICSW::default()
    };
    // SAFETY: `metrics` has the size it says.
    let result = unsafe {
        SystemParametersInfoW(
            SPI_GETNONCLIENTMETRICS,
            metrics.cbSize,
            Some((&raw mut metrics).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    let name = metrics.lfMessageFont.lfFaceName;
    let len = name.iter().position(|c| *c == 0).unwrap_or(name.len());
    match result {
        // Nine points everywhere; larger letters are a matter of the resolution.
        Ok(()) if len > 0 => (String::from_utf16_lossy(&name[..len]), 9),
        _ => ("Segoe UI".into(), 9),
    }
}

/// An open dialog. After it was closed, all functions do nothing.
#[derive(Debug, Clone, Copy)]
pub struct Dialog(HWND);

pub enum Event {
    /// It is about to appear. Something has to get the focus.
    Opened,
    /// A button was pressed. Closing the window counts as [`Dialog::CANCEL`].
    Pressed(u16),
    /// Some time has passed, see [`Dialog::tick`].
    Tick,
}

type Handler<'a> = RefCell<&'a mut dyn FnMut(Dialog, Event)>;

/// Show a dialog until [`Dialog::close`]. `template` is a DLGTEMPLATEEX.
pub fn show_dialog(
    owner: Option<Dialog>,
    template: &[u32],
    handler: &mut dyn FnMut(Dialog, Event),
) {
    let handler: Handler<'_> = RefCell::new(handler);
    let template = template.as_ptr().cast::<DLGTEMPLATE>();
    // SAFETY: the template is aligned and complete, see `dialog::template`. The handler
    // lives until the dialog is closed, and that is when the function returns.
    unsafe {
        DialogBoxIndirectParamW(
            Some(module()),
            template,
            owner.map(|owner| owner.0),
            Some(on_message),
            LPARAM(&raw const handler as isize),
        );
    }
}

/// This program, where its icon is.
fn module() -> HINSTANCE {
    // SAFETY: without a name it is the program itself, which is always there.
    unsafe { GetModuleHandleW(None) }.unwrap_or_default().into()
}

unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    let event = match message {
        WM_INITDIALOG => {
            // SAFETY: every dialog has this place for its own use.
            unsafe { SetWindowLongPtrW(window, USER_DATA, lparam.0 as _) };
            Event::Opened
        }
        // The upper half is 0 for buttons that were pressed.
        WM_COMMAND if wparam.0 >> 16 == 0 => Event::Pressed(wparam.0 as u16),
        WM_TIMER => Event::Tick,
        _ => return 0,
    };
    // SAFETY: it is null before WM_INITDIALOG, and a handler that outlives the dialog
    // afterwards, see `show_dialog`.
    let handler = unsafe {
        let handler = GetWindowLongPtrW(window, USER_DATA) as *const Handler<'_>;
        handler.as_ref()
    };
    // While the handler shows another dialog, this one keeps on receiving messages.
    if let Some(mut handler) = handler.and_then(|handler| handler.try_borrow_mut().ok()) {
        handler(Dialog(window), event);
    }
    // After WM_INITDIALOG, 1 would give the focus to the first control. That may be a long
    // message, which Windows then shows selected and from its end.
    isize::from(message != WM_INITDIALOG)
}

/// `DWLP_USER`: every dialog has a place for its own use, behind a result and the address
/// of its function.
const USER_DATA: WINDOW_LONG_PTR_INDEX = WINDOW_LONG_PTR_INDEX(2 * size_of::<usize>() as i32);

/// SAFETY of all functions below: Windows checks handles of windows itself, and texts live
/// until the calls have returned.
impl Dialog {
    /// Number of the button for Escape and for closing the window.
    pub const CANCEL: u16 = 2;

    fn item(self, id: u16) -> Option<HWND> {
        unsafe { GetDlgItem(Some(self.0), id.into()) }.ok()
    }

    fn send(self, id: Option<u16>, message: u32, wparam: usize, lparam: isize) {
        let window = id.map_or(Some(self.0), |id| self.item(id));
        if let Some(window) = window {
            unsafe { SendMessageW(window, message, Some(WPARAM(wparam)), Some(LPARAM(lparam))) };
        }
    }

    pub fn close(self) {
        let _ = unsafe { EndDialog(self.0, 0) };
    }

    /// Call the handler again and again.
    pub fn tick(self, milliseconds: u32) {
        unsafe { SetTimer(Some(self.0), 1, milliseconds, None) };
    }

    pub fn set_text(self, id: u16, text: &str) {
        // Writing the same again would flicker, and be read out again.
        if let Some(item) = self.item(id).filter(|_| self.text(id) != text) {
            let _ = unsafe { SetWindowTextW(item, &HSTRING::from(text)) };
        }
    }

    pub fn text(self, id: u16) -> OsString {
        let Some(item) = self.item(id) else {
            return OsString::new();
        };
        let len = unsafe { GetWindowTextLengthW(item) };
        let mut text = vec![0; usize::try_from(len).unwrap_or_default() + 1];
        let len = unsafe { GetWindowTextW(item, &mut text) };
        text.truncate(usize::try_from(len).unwrap_or_default());
        OsString::from_wide(&text)
    }

    pub fn set_path(self, id: u16, path: &Path) {
        if let Some(item) = self.item(id) {
            let _ = unsafe { SetWindowTextW(item, &HSTRING::from(path)) };
        }
    }

    pub fn show(self, id: u16, visible: bool) {
        if let Some(item) = self.item(id) {
            let how = if visible { SW_SHOW } else { SW_HIDE };
            let _ = unsafe { ShowWindow(item, how) };
        }
    }

    pub fn enable(self, id: u16, enabled: bool) {
        if let Some(item) = self.item(id) {
            let _ = unsafe { EnableWindow(item, enabled) };
        }
    }

    pub fn focus(self, id: u16) {
        if let Some(item) = self.item(id) {
            // Unlike `SetFocus` this moves the frame of the default button as well.
            self.send(None, WM_NEXTDLGCTL, item.0 as usize, 1);
            let _ = unsafe { SetFocus(Some(item)) };
        }
    }

    /// The button for Enter.
    pub fn set_default(self, id: u16) {
        self.send(None, DM_SETDEFID, id.into(), 0);
    }

    pub fn set_progress(self, id: u16, percent: u32) {
        self.send(Some(id), PBM_SETPOS, percent as usize, 0);
    }

    /// Show the icon of the program in the title and in the control `id`.
    pub fn set_icon(self, id: u16) {
        let load = |size| unsafe { LoadIconWithScaleDown(Some(module()), ICON, size, size) };
        let mut area = RECT::default();
        if let Some(item) = self.item(id) {
            let _ = unsafe { GetClientRect(item, &mut area) };
        }
        let size = area.bottom.max(32);
        if let Ok(icon) = load(size) {
            self.send(Some(id), STM_SETICON, icon.0 as usize, 0);
            self.send(None, WM_SETICON, ICON_BIG as usize, icon.0 as isize);
        }
        if let Ok(icon) = load(size / 2) {
            self.send(None, WM_SETICON, ICON_SMALL as usize, icon.0 as isize);
        }
    }

    pub fn to_front(self) {
        let _ = unsafe { SetForegroundWindow(self.0) };
    }

    pub fn set_visible(self, visible: bool) {
        let how = if visible { SW_SHOW } else { SW_HIDE };
        let _ = unsafe { ShowWindow(self.0, how) };
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub enum Icon {
    #[default]
    Information,
    Warning,
    Error,
    /// Administrator rights.
    Shield,
}

/// A message with buttons in the style of the system.
#[derive(Debug, Default)]
pub struct Question<'a> {
    pub title: &'a str,
    pub heading: &'a str,
    pub text: &'a str,
    pub icon: Icon,
    /// Number and text of each button. The first one is the default.
    pub buttons: &'a [(i32, &'a str)],
    /// Show them as a list below each other.
    pub links: bool,
    pub checkbox: Option<&'a str>,
}

/// The number of the button, `None` if the message was closed, and the state of the
/// checkbox.
pub fn ask(owner: Option<Dialog>, question: &Question<'_>) -> (Option<i32>, bool) {
    let [title, heading, text] =
        [question.title, question.heading, question.text].map(HSTRING::from);
    let checkbox = question.checkbox.map(HSTRING::from);
    let labels: Vec<HSTRING> = question.buttons.iter().map(|b| b.1.into()).collect();
    let numbers = question.buttons.iter().map(|b| b.0);
    let buttons: Vec<TASKDIALOG_BUTTON> = numbers
        .zip(&labels)
        .map(|(id, label)| TASKDIALOG_BUTTON {
            nButtonID: id,
            pszButtonText: PCWSTR(label.as_ptr()),
        })
        .collect();
    let mut flags =
        TDF_ALLOW_DIALOG_CANCELLATION | TDF_POSITION_RELATIVE_TO_WINDOW | TDF_SIZE_TO_CONTENT;
    if question.links {
        flags |= TDF_USE_COMMAND_LINKS;
    }
    let config = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        hwndParent: owner.map(|owner| owner.0).unwrap_or_default(),
        dwFlags: TASKDIALOG_FLAGS(flags.0),
        pszWindowTitle: PCWSTR(title.as_ptr()),
        Anonymous1: TASKDIALOGCONFIG_0 {
            pszMainIcon: match question.icon {
                Icon::Information => TD_INFORMATION_ICON,
                Icon::Warning => TD_WARNING_ICON,
                Icon::Error => TD_ERROR_ICON,
                Icon::Shield => TD_SHIELD_ICON,
            },
        },
        pszMainInstruction: PCWSTR(heading.as_ptr()),
        pszContent: PCWSTR(text.as_ptr()),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        pszVerificationText: checkbox
            .as_ref()
            .map_or(PCWSTR::null(), |text| PCWSTR(text.as_ptr())),
        ..TASKDIALOGCONFIG::default()
    };
    let (mut pressed, mut checked) = (0, BOOL(0));
    // SAFETY: all texts and the buttons live until the end of the function.
    let result =
        unsafe { TaskDialogIndirect(&config, Some(&mut pressed), None, Some(&mut checked)) };
    let known = question.buttons.iter().any(|(id, _)| *id == pressed);
    (
        (result.is_ok() && known).then_some(pressed),
        checked.as_bool(),
    )
}

/// Let the user choose a folder, beginning with one that need not exist yet.
pub fn choose_folder(owner: Dialog, title: &str, start: &Path) -> Option<PathBuf> {
    let start = start.ancestors().find(|path| path.is_dir());
    // SAFETY: COM was initialised by `prepare`; the objects count their users themselves.
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let options = dialog.GetOptions().ok()?;
        dialog
            .SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)
            .ok()?;
        dialog.SetTitle(&HSTRING::from(title)).ok()?;
        if let Some(start) = start {
            let item = SHCreateItemFromParsingName(&HSTRING::from(start), None);
            if let Ok(item) = item as windows::core::Result<IShellItem> {
                let _ = dialog.SetFolder(&item);
            }
        }
        dialog.Show(Some(owner.0)).ok()?;
        let path = dialog.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH);
        Some(PathBuf::from(take_text(path.ok()?)))
    }
}
