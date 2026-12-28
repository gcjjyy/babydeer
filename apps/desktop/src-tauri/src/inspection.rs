//! Explicit checkout to a local scanner or read-only disk image tool. No command
//! line is constructed from archive text and the scanner never receives passwords.
use serde::Deserialize;
use std::{
    path::Path,
    process::{Command, Stdio},
};

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Inspection {
    Scan,
    Mount,
}

impl Inspection {
    pub fn label(self) -> &'static str {
        match self {
            Self::Mount => "settings.mount",
            Self::Scan => "settings.scan",
        }
    }

    pub fn run(self, path: &Path) -> &'static str {
        match self {
            Self::Mount => {
                if mount(path).unwrap_or(false) {
                    "settings.mounted"
                } else {
                    "settings.mountFailed"
                }
            }
            Self::Scan => match scan(path) {
                Ok(Some(0)) => "settings.noDetection",
                #[cfg(windows)]
                Ok(Some(2)) => "settings.detection",
                #[cfg(unix)]
                Ok(Some(1)) => "settings.detection",
                _ => "settings.scanFailed",
            },
        }
    }
}

fn status(c: &mut Command) -> std::io::Result<Option<i32>> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x08000000);
    }
    Ok(c.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?
        .code())
}

#[cfg(windows)]
fn scan(path: &Path) -> std::io::Result<Option<i32>> {
    let base = std::env::var_os("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into());
    let tool = Path::new(&base).join(r"Windows Defender\MpCmdRun.exe");
    status(
        Command::new(tool)
            .args(["-Scan", "-ScanType", "3", "-DisableRemediation", "-File"])
            .arg(path),
    )
}

#[cfg(unix)]
fn scan(path: &Path) -> std::io::Result<Option<i32>> {
    let scanner = [
        "/usr/bin/clamscan",
        "/opt/homebrew/bin/clamscan",
        "/usr/local/bin/clamscan",
    ]
    .into_iter()
    .find(|p| Path::new(p).is_file())
    .ok_or(std::io::ErrorKind::NotFound)?;
    status(
        Command::new(scanner)
            .args(["--no-summary", "--alert-exceeds-max=yes", "--"])
            .arg(path),
    )
}

#[cfg(windows)]
fn mount(path: &Path) -> std::io::Result<bool> {
    let base = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let tool = Path::new(&base).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut command = Command::new(tool);
    command.env("BABYDEER_IMAGE", path).args(["-NoProfile", "-NonInteractive", "-Command",
        "Mount-DiskImage -Access ReadOnly -StorageType ISO -ImagePath $env:BABYDEER_IMAGE -ErrorAction Stop"]);
    Ok(status(&mut command)? == Some(0))
}

#[cfg(target_os = "macos")]
fn mount(path: &Path) -> std::io::Result<bool> {
    Ok(status(
        Command::new("/usr/bin/hdiutil")
            .args(["attach", "-readonly", "-noautoopen"])
            .arg(path),
    )? == Some(0))
}

#[cfg(target_os = "linux")]
fn device(output: &str) -> Option<&str> {
    output
        .split_whitespace()
        .last()?
        .trim_end_matches('.')
        .strip_prefix("/dev/loop")
        .filter(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
}

#[cfg(target_os = "linux")]
fn mount(path: &Path) -> std::io::Result<bool> {
    const DISKS: &str = "/usr/bin/udisksctl";
    let out = Command::new(DISKS)
        .env("LC_ALL", "C")
        .args(["loop-setup", "--read-only", "--file"])
        .arg(path)
        .output()?;
    if !out.status.success() {
        return Ok(false);
    }
    let output = String::from_utf8_lossy(&out.stdout);
    let Some(number) = device(&output) else {
        return Ok(false);
    };
    let name = format!("/dev/loop{number}");
    let mounted = status(Command::new(DISKS).args([
        "mount",
        "--options",
        "ro,nosuid,nodev,noexec",
        "-b",
        &name,
    ]));
    if !matches!(mounted, Ok(Some(0))) {
        let _ = status(Command::new(DISKS).args(["loop-delete", "-b", &name]));
    }
    Ok(mounted? == Some(0))
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn only_loop_devices_are_mounted() {
    assert_eq!(
        device("Mapped file /tmp/name to /dev/loop105.\n"),
        Some("105")
    );
    assert_eq!(device("Mapped file /dev/loop2 to /dev/sda."), None);
    assert_eq!(device("Unrecognized output"), None);
}

#[cfg(windows)]
#[allow(
    unsafe_code,
    reason = "Call Windows AMSI with a live, bounded Rust slice"
)]
mod amsi {
    use windows::{
        Win32::System::Antimalware::{
            AMSI_RESULT_BLOCKED_BY_ADMIN_END, AMSI_RESULT_BLOCKED_BY_ADMIN_START,
            AMSI_RESULT_DETECTED, AmsiInitialize, AmsiScanBuffer, AmsiUninitialize, HAMSICONTEXT,
        },
        core::{HSTRING, w},
    };

    pub struct Scanner(HAMSICONTEXT);

    impl Scanner {
        pub fn new() -> Option<Self> {
            // SAFETY: the application name is static and NUL terminated.
            unsafe { AmsiInitialize(w!("Baby Deer")) }.ok().map(Self)
        }

        pub fn check(&self, name: &str, data: &[u8]) -> Option<bool> {
            let name = HSTRING::from(name);
            let length = u32::try_from(data.len()).ok()?;
            // SAFETY: the name and byte slice are borrowed for the synchronous
            // scan. The context lives until the entire archive has been checked.
            let result =
                unsafe { AmsiScanBuffer(self.0, data.as_ptr().cast(), length, &name, None) }
                    .ok()?;
            Some(
                result.0 >= AMSI_RESULT_DETECTED.0
                    || (AMSI_RESULT_BLOCKED_BY_ADMIN_START.0..=AMSI_RESULT_BLOCKED_BY_ADMIN_END.0)
                        .contains(&result.0),
            )
        }
    }

    impl Drop for Scanner {
        fn drop(&mut self) {
            // SAFETY: one successful initialization, released exactly once.
            unsafe { AmsiUninitialize(self.0) }
        }
    }
}

#[cfg(windows)]
pub fn scan_members(
    desktop: &babydeer_app::desktop::Desktop,
    archive: u64,
    texts: &babydeer_app::i18n::Texts,
) -> babydeer_core::Result<Option<String>> {
    let Some(scanner) = amsi::Scanner::new() else {
        return Ok(None);
    };
    let result = desktop.scan_members(archive, |name, data| scanner.check(name, data))?;
    if result.checked == 0 {
        return Ok(None);
    }
    let counts = texts.text(
        "settings.scanSummary",
        &[
            ("checked", result.checked.into()),
            ("skipped", result.skipped.into()),
        ],
    );
    Ok(Some(match result.detection {
        Some(name) => format!(
            "{}\n{name}\n\n{counts}",
            texts.text("settings.detection", &[])
        ),
        None => format!("{}\n\n{counts}", texts.text("settings.noDetection", &[])),
    }))
}
