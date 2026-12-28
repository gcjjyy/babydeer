use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use babydeer_app::{
    Filter,
    jobs::{Algorithm, HashRequest, parse_sums, sum_line},
    paths, text,
};
use clap::Args;
use schemars::JsonSchema;
use serde::Serialize;

use babydeer_core::ErrorCode;

use super::{Command, failures, finish, input_paths};
use crate::{
    env::{Env, is_dash},
    options::{OpenOptions, read_text},
    outcome::{Failures, Notice, Outcome},
    text::visible,
    ui::{Style, Ui},
};

#[derive(Debug, Clone, Args)]
pub struct Hash {
    /// Files, folders, or - for standard input
    #[arg(value_name = "FILE", required_unless_present = "check")]
    pub files: Vec<PathBuf>,
    /// crc32, md5, sha1, sha256, sha512, sha3-256, blake3 or xxh3; several with commas [default: sha256]
    #[arg(
        short,
        long,
        alias = "algo",
        value_name = "NAME",
        value_delimiter = ','
    )]
    pub algorithm: Vec<Algorithm>,
    /// Look into the files as archives and hash their entries
    #[arg(long)]
    pub entries: bool,
    /// With --entries, only what matches this pattern. Can be repeated
    #[arg(long, value_name = "PATTERN", requires = "entries")]
    pub include: Vec<String>,
    /// Compare files with the checksums in this list, or - for standard input
    #[arg(short, long, value_name = "SUMS", conflicts_with_all = ["files", "entries"])]
    pub check: Option<PathBuf>,
    #[command(flatten)]
    pub open: OpenOptions,
}

#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct HashResult {
    /// Number of files and their size.
    pub files: u64,
    pub bytes: u64,
    /// Files that could not be read, or with --check are missing or different.
    #[serde(flatten)]
    pub failed: Failures,
    pub sums: Vec<Checksum>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Checksum {
    /// The file, or with --entries the path inside the archive.
    pub path: String,
    /// The archive the entry is in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archive: Option<String>,
    pub algorithm: &'static str,
    /// Hexadecimal.
    pub value: String,
}

impl Hash {
    fn check(&self, env: &Env, list: &Path) -> Outcome<HashResult> {
        let read = || {
            let text = if is_dash(list) {
                env.stdin.text()?
            } else {
                read_text(list)?
            };
            let algorithm = self.algorithm.first().copied();
            parse_sums(&text, algorithm).map_err(|e| Notice::from(e).at(list))
        };
        let lines = match read() {
            Ok(lines) => lines,
            Err(e) => return Outcome::failed(e),
        };
        let folder = list
            .parent()
            .filter(|_| !is_dash(list))
            .unwrap_or(Path::new(""));
        let report = env.app.check_sums(&lines, folder, &env.control);
        let bytes = report.bytes();
        let mut result = HashResult {
            bytes,
            ..HashResult::default()
        };
        for (line, item) in lines.iter().zip(&report.items) {
            match &item.result {
                Ok(done) if done.failures.is_empty() => {
                    result.files += 1;
                    result.sums.push(Checksum {
                        path: line.path.clone(),
                        archive: None,
                        algorithm: done.sum.algorithm.id(),
                        value: line.value.clone(),
                    });
                }
                Ok(done) => {
                    let failures = done.failures.iter().map(|failure| Notice {
                        path: Some(line.path.clone()),
                        ..Notice::of_file(failure)
                    });
                    result.failed.extend(failures);
                }
                Err(e) => result.failed.push(Notice {
                    path: Some(line.path.clone()),
                    ..Notice::from(e)
                }),
            }
        }
        let error = report.error().map(|e| {
            let wrong = result.failed.failure_count;
            let mut notice = Notice::from(e);
            if notice.code == ErrorCode::PartialFailure.as_str() {
                notice.advice = Some("cli.adviceChanged");
                notice.message = format!("files that are missing or have changed: {wrong}");
            }
            notice
        });
        Outcome {
            data: Some(result),
            error,
            warnings: Vec::new(),
        }
    }
}

impl Command for Hash {
    type Output = HashResult;

    fn run(&self, env: &Env) -> Outcome<HashResult> {
        if let Some(list) = &self.check {
            return self.check(env, list);
        }
        let request = (|| {
            if self.files.is_empty() {
                return Err(Notice::usage("there are no files"));
            }
            let inputs = env.inputs(&self.files)?;
            let request = HashRequest {
                files: input_paths(&inputs),
                algorithms: match self.algorithm.as_slice() {
                    [] => vec![Algorithm::Sha256],
                    given => given.to_vec(),
                },
                entries: self.entries.then(|| Filter {
                    include: self.include.clone(),
                    ..Filter::default()
                }),
                access: self.open.access(env)?,
                // `babydeer hash * > SHA256SUMS`
                list: same_file::Handle::stdout().ok().map(Arc::new),
            };
            Ok((request, inputs))
        })();
        let (request, inputs) = match request {
            Ok(request) => request,
            Err(e) => return Outcome::failed(e),
        };
        let report = env.app.hash(&request, &env.control);
        let mut result = HashResult {
            files: report.files(),
            bytes: report.bytes(),
            ..HashResult::default()
        };
        for ((given, input), item) in self.files.iter().zip(&inputs).zip(&report.items) {
            let given_name = given.display().to_string();
            let own_name = paths::to_text(&input.path);
            let Ok(done) = &item.result else { continue };
            result.sums.extend(done.sums.iter().map(|sum| Checksum {
                path: if sum.path == own_name {
                    given_name.clone()
                } else {
                    sum.path.clone()
                },
                archive: self.entries.then(|| given_name.clone()),
                algorithm: sum.algorithm.id(),
                value: sum.value.clone(),
            }));
            result.failed.extend(if self.entries {
                failures(&done.failures).failures
            } else {
                super::create::failures_on_disk(&done.failures).failures
            });
        }
        let several = report.items.len() > 1;
        let outcome = finish(
            &report,
            &self.files,
            |_, item, _| item.err().filter(|_| several),
            |problems| problems.into_iter().flatten().collect::<Vec<_>>(),
        );
        outcome.map(|problems| {
            result.failed.extend(problems);
            result
        })
    }

    fn print(&self, data: &HashResult, ui: &Ui) -> io::Result<()> {
        let texts = &ui.texts;
        if self.check.is_some() {
            if !ui.quiet {
                let ok = ui.out.paint(Style::Green, &text!(texts, "cli.checkOk"));
                ui.lines(
                    data.sums
                        .iter()
                        .map(|s| format!("{}: {ok}", visible(&s.path))),
                )?;
            }
            ui.failures(&data.failed.failures);
            return Ok(());
        }
        ui.failures(&data.failed.failures);
        let name = |sum: &Checksum| {
            // Exactly as it is, unless it could harm a terminal.
            if ui.out.terminal {
                visible(&sum.path).into_owned()
            } else {
                sum.path.clone()
            }
        };
        // The formats of `sha256sum`, and of `sha256sum --tag`, which names the
        // algorithm.
        let tagged = self.algorithm.len() > 1;
        ui.lines(
            data.sums
                .iter()
                .map(|sum| sum_line(&name(sum), sum.algorithm, &sum.value, tagged)),
        )
    }
}
