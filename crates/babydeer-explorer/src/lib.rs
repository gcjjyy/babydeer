//! Explorer builds menus in a COM surrogate (Windows 11) or in-process (classic).
//! Both send the selection to the desktop app. Only the preview host reads bytes.

#[cfg(windows)]
#[allow(unsafe_code, reason = "COM shell selection and menu handles")]
mod classic;

#[cfg(windows)]
#[allow(unsafe_code, reason = "COM interfaces and DLL entry points")]
mod command;

#[cfg(any(windows, test))]
mod menu;

#[cfg(any(windows, test))]
mod listing;
#[cfg(windows)]
#[allow(unsafe_code, reason = "preview host COM stream and window handles")]
mod preview;
