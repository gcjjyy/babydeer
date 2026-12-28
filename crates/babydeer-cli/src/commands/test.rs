use std::{io, path::PathBuf};

use babydeer_app::{Filter, jobs::TestRequest, text};
use clap::Args;
use schemars::JsonSchema;
use serde::Serialize;

use super::{Command, failures, finish, input_paths, stopped_by};
use crate::{
    env::Env,
    options::{OpenOptions, OutputLimits},
    outcome::{Failures, Notice, Outcome},
    text::visible,
    ui::{Style, Ui},
};

#[derive(Debug, Clone, Args)]
pub struct Test {
    /// The archives, or - for standard input
    #[arg(value_name = "ARCHIVE", required = true)]
    pub archives: Vec<PathBuf>,
    /// Only test files matching this pattern. Can be repeated
    #[arg(long, value_name = "PATTERN")]
    pub include: Vec<String>,
    #[command(flatten)]
    pub limits: OutputLimits,
    #[command(flatten)]
    pub open: OpenOptions,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TestResult {
    /// Intact files in all archives.
    pub files: u64,
    pub bytes: u64,
    pub archives: Vec<TestedArchive>,
}

#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct TestedArchive {
    pub archive: String,
    /// Whether every file is intact.
    pub intact: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub format: String,
    /// Files that are intact. Links have nothing to test.
    pub files: u64,
    pub bytes: u64,
    /// Why the archive could not be tested, or not to its end.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Notice>,
    /// Files that are damaged.
    #[serde(flatten)]
    pub failed: Failures,
}

impl Command for Test {
    type Output = TestResult;

    fn run(&self, env: &Env) -> Outcome<TestResult> {
        let request = (|| {
            let inputs = env.inputs(&self.archives)?;
            let request = TestRequest {
                archives: input_paths(&inputs),
                access: self.open.access(env)?,
                filter: Filter {
                    include: self.include.clone(),
                    ..Filter::default()
                },
            };
            Ok::<_, Notice>((request, inputs))
        })();
        let (request, _inputs) = match request {
            Ok(request) => request,
            Err(e) => return Outcome::failed(e),
        };
        let mut control = env.control.clone();
        self.limits.apply(&mut control.limits);
        let report = env.app.test(&request, &control);
        let (files, bytes) = (report.files(), report.bytes());
        finish(
            &report,
            &self.archives,
            |archive, result, _| match result {
                Ok(done) => TestedArchive {
                    error: stopped_by(done, &archive),
                    archive,
                    intact: done.failures.is_empty() && done.stopped_by.is_none(),
                    format: done.format.clone(),
                    files: done.files,
                    bytes: done.bytes,
                    failed: failures(&done.failures),
                },
                Err(e) => TestedArchive {
                    archive,
                    error: Some(e),
                    ..TestedArchive::default()
                },
            },
            |archives| TestResult {
                files,
                bytes,
                archives,
            },
        )
    }

    fn print(&self, data: &TestResult, ui: &Ui) -> io::Result<()> {
        let texts = &ui.texts;
        for archive in &data.archives {
            ui.failures(&archive.failed.failures);
            if let Some(e) = &archive.error {
                if data.archives.len() > 1 {
                    ui.failure(e);
                }
                continue;
            }
            let line = if archive.intact {
                let ok = ui.out.paint(Style::Green, &text!(texts, "cli.intact"));
                let content = text!(
                    texts,
                    "common.filesAndSize",
                    files = ui.files(archive.files),
                    size = texts.size(archive.bytes),
                );
                format!("{ok} ({content})")
            } else {
                let count = archive.failed.failure_count;
                ui.out
                    .paint(Style::Red, &text!(texts, "cli.damagedFiles", count = count))
            };
            ui.done(&format!("{}: {line}", visible(&archive.archive)))?;
        }
        Ok(())
    }
}
