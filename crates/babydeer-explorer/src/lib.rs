//! Explorer hosts the commands in a COM surrogate. They send the selection to
//! the desktop app. Only the separate, low-integrity preview host reads bytes.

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
