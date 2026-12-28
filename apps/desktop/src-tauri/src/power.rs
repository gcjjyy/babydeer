//! Actions after a successful queue. Only called after the native confirmation.
use std::process::Command;

use babydeer_core::{Error, ErrorCode, Result};
use serde::Deserialize;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Power {
    Sleep,
    Shutdown,
}

impl Power {
    pub fn question(self) -> &'static str {
        match self {
            Self::Sleep => "jobs.powerSleepConfirm",
            Self::Shutdown => "jobs.powerShutdownConfirm",
        }
    }

    pub fn request(self) -> Result<()> {
        let status = self.command().status()?;
        if status.success() {
            Ok(())
        } else {
            Err(Error::new(
                ErrorCode::PermissionDenied,
                "the system refused the power request",
            ))
        }
    }

    #[cfg(target_os = "linux")]
    fn command(self) -> Command {
        let mut command = Command::new("/usr/bin/systemctl");
        command.arg(match self {
            Self::Sleep => "suspend",
            Self::Shutdown => "poweroff",
        });
        command
    }

    #[cfg(target_os = "macos")]
    fn command(self) -> Command {
        let mut command = Command::new("/usr/bin/osascript");
        command.arg("-e").arg(match self {
            Self::Sleep => r#"tell application "System Events" to sleep"#,
            Self::Shutdown => r#"tell application "System Events" to shut down"#,
        });
        command
    }

    #[cfg(windows)]
    fn command(self) -> Command {
        use std::{os::windows::process::CommandExt, path::PathBuf};
        let system =
            PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
                .join("System32");
        let mut command = match self {
            Self::Sleep => {
                let mut command =
                    Command::new(system.join(r"WindowsPowerShell\v1.0\powershell.exe"));
                command.args(["-NoProfile", "-NonInteractive", "-Command",
                    "Add-Type -AssemblyName System.Windows.Forms; if (-not [System.Windows.Forms.Application]::SetSuspendState('Suspend', $false, $false)) { exit 1 }"]);
                command
            }
            Self::Shutdown => {
                let mut command = Command::new(system.join("shutdown.exe"));
                command.args(["/s", "/t", "0"]);
                command
            }
        };
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        command
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requests_are_distinct_and_only_accept_known_actions() {
        let sleep = Power::Sleep;
        let shutdown = Power::Shutdown;
        assert_ne!(sleep.question(), shutdown.question());
        assert_ne!(
            format!("{:?}", sleep.command()),
            format!("{:?}", shutdown.command())
        );
        assert!(serde_json::from_str::<Power>(r#""restart""#).is_err());
    }
}
