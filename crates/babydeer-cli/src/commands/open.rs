use std::{
    fs, io,
    path::{Path, PathBuf},
    process::{Command as Process, Stdio},
};

use babydeer_app::text;
use babydeer_core::{Error, ErrorCode};
use clap::Args;
use schemars::JsonSchema;
use serde::Serialize;

use super::Command;
use crate::{
    env::{Env, absolute},
    outcome::{Notice, Outcome},
    ui::Ui,
};

#[derive(Debug, Clone, Args)]
pub struct Open {
    /// Archives to open
    #[arg(value_name = "ARCHIVE")]
    pub archives: Vec<PathBuf>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Opened {
    /// The program that was started.
    pub program: String,
    pub archives: Vec<String>,
}

impl Command for Open {
    type Output = Opened;

    fn run(&self, env: &Env) -> Outcome<Opened> {
        start(env, &self.archives).into()
    }

    fn print(&self, _: &Opened, ui: &Ui) -> io::Result<()> {
        ui.done(&text!(ui.texts, "cli.appStarted"))
    }
}

fn start(env: &Env, archives: &[PathBuf]) -> Result<Opened, Notice> {
    for path in archives {
        fs::metadata(path).map_err(|e| Error::from(e).with_path(path))?;
    }
    let Some(program) = &env.app.programs().gui else {
        let e = Notice::new(ErrorCode::NotFound, "the desktop app is not installed");
        return Err(e.advise("cli.adviceApp"));
    };
    let archives: Vec<String> = archives.iter().map(|p| absolute(p)).collect();
    let mut process = Process::new(program);
    process.args(&archives);
    detach(&mut process);
    process
        .spawn()
        .map_err(|e| Error::from(e).with_path(program))?;
    Ok(Opened {
        program: show(program),
        archives,
    })
}

fn show(path: &Path) -> String {
    path.display().to_string()
}

/// The app has to survive the end of this program and of the terminal, and must
/// not write into it.
fn detach(process: &mut Process) {
    process
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        process.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        process.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
}
