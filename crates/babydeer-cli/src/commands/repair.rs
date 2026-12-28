use std::{io, path::PathBuf};

use babydeer_app::{jobs::RepairRequest, text};
use babydeer_core::ErrorCode;
use clap::Args;
use schemars::JsonSchema;
use serde::Serialize;

use super::{Command, about_new_archive, failures, finish, paths};
use crate::{
    env::Env,
    options::{OnExisting, OpenOptions},
    outcome::{Failures, Notice, Outcome},
    text::{short_path, visible},
    ui::Ui,
};

#[derive(Debug, Clone, Args)]
pub struct Repair {
    /// The damaged archive, which stays as it is
    #[arg(value_name = "ARCHIVE")]
    pub archive: PathBuf,
    /// The new archive [default: <name>.repair.<ext> next to the damaged one]
    #[arg(short, long, value_name = "FILE")]
    pub output: Option<PathBuf>,
    /// What to do if the new archive already exists
    #[arg(long, value_name = "WHAT")]
    pub on_conflict: Option<OnExisting>,
    #[command(flatten)]
    pub open: OpenOptions,
}

#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct RepairResult {
    pub archive: String,
    /// Nothing is wrong with the archive, so there is no new one.
    pub intact: bool,
    /// Formats of the damaged and of the new archive. They differ if Baby Deer can
    /// only read the original format.
    pub from: String,
    pub format: String,
    /// Files that were rescued.
    pub files: u64,
    pub bytes: u64,
    /// The new archive.
    pub outputs: Vec<String>,
    /// Files that are lost, completely or in part.
    #[serde(flatten)]
    pub failed: Failures,
}

impl Command for Repair {
    type Output = RepairResult;

    fn run(&self, env: &Env) -> Outcome<RepairResult> {
        let request = (|| {
            let input = env.input(&self.archive)?;
            let mut output = self.output.clone();
            if output.is_none() && input.path != self.archive {
                return Err(Notice::usage("name the new archive with -o"));
            }
            let request = RepairRequest {
                archive: input.path.clone(),
                access: self.open.access(env)?,
                output: output.take(),
                conflicts: OnExisting::policy(self.on_conflict),
            };
            Ok((request, input))
        })();
        let (request, _input) = match request {
            Ok(request) => request,
            Err(e) => return Outcome::failed(e),
        };
        let report = env.app.repair(&request, &env.control);
        let mut outcome = about_new_archive(finish(
            &report,
            std::slice::from_ref(&self.archive),
            |archive, result, _| match result {
                Ok(done) => RepairResult {
                    archive,
                    intact: done.sound,
                    from: done.from.clone(),
                    format: done.format.clone(),
                    outputs: paths(&done.outputs),
                    files: done.files,
                    bytes: done.bytes,
                    failed: failures(&done.lost),
                },
                Err(_) => RepairResult {
                    archive,
                    ..RepairResult::default()
                },
            },
            // There is always exactly one archive.
            |mut archives| archives.pop().unwrap_or_default(),
        ));
        if let (Some(e), Some(data)) = (&mut outcome.error, &outcome.data)
            && e.code == ErrorCode::PartialFailure.as_str()
        {
            let (rescued, lost) = (data.files, data.failed.failure_count);
            e.message = format!("files rescued: {rescued}, damaged or lost: {lost}");
        }
        outcome
    }

    fn print(&self, data: &RepairResult, ui: &Ui) -> io::Result<()> {
        let texts = &ui.texts;
        let archive = visible(&data.archive).into_owned();
        if data.intact {
            return ui.done(&format!(
                "{archive}: {}",
                text!(texts, "cli.nothingToRepair")
            ));
        }
        ui.failures(&data.failed.failures);
        let Some(output) = data.outputs.first() else {
            return Ok(());
        };
        ui.done(&text!(
            texts,
            "cli.repaired",
            files = ui.files(data.files),
            size = texts.size(data.bytes),
            output = &*visible(&short_path(output)),
        ))
    }
}
