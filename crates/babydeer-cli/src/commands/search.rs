use std::{io, path::PathBuf};

use babydeer_app::{
    Filter,
    jobs::{Hit, SearchFilesRequest, Skipped},
    text,
};
use clap::Args;
use schemars::JsonSchema;
use serde::Serialize;

use super::{Command, failures, finish};
use crate::{
    env::Env,
    options::OpenOptions,
    outcome::{Failures, Notice, Outcome},
    text::visible,
    ui::{Style, Ui},
};

#[derive(Debug, Clone, Args)]
pub struct Search {
    /// The archive, or - for standard input
    #[arg(value_name = "ARCHIVE")]
    pub archive: PathBuf,
    /// What to look for
    #[arg(value_name = "TEXT")]
    pub text: String,
    /// The text is a regular expression
    #[arg(short = 'e', long)]
    pub regex: bool,
    /// Upper and lower case are the same
    #[arg(short, long)]
    pub ignore_case: bool,
    /// Only look into files matching this pattern. Can be repeated
    #[arg(long, value_name = "PATTERN", visible_alias = "include")]
    pub only: Vec<String>,
    /// Search the paths instead of the content
    #[arg(long)]
    pub names: bool,
    /// Also print this many lines before and after each hit
    #[arg(long, value_name = "N", default_value_t = 0)]
    pub context: usize,
    /// Stop after this many hits
    #[arg(long, value_name = "N", default_value_t = 200)]
    pub limit: usize,
    #[command(flatten)]
    pub open: OpenOptions,
}

#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct Found {
    /// Number of `hits`.
    pub hit_count: usize,
    /// There may be more hits than these.
    pub truncated: bool,
    /// Number of files that were searched.
    pub files: u64,
    /// Files that were not searched, because they are too large or not text.
    pub skipped: u64,
    /// The first 100 of them.
    pub skipped_entries: Vec<SkippedEntry>,
    /// Files that could not be read.
    #[serde(flatten)]
    pub failed: Failures,
    pub hits: Vec<FoundLine>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct SkippedEntry {
    pub entry: String,
    pub reason: Reason,
}

#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// More than 64 MB.
    TooLarge,
    /// A picture or a program, for example.
    NotText,
}

impl From<&(String, Skipped)> for SkippedEntry {
    fn from((entry, why): &(String, Skipped)) -> Self {
        SkippedEntry {
            entry: entry.clone(),
            reason: match why {
                Skipped::TooLarge => Reason::TooLarge,
                Skipped::NoText => Reason::NotText,
            },
        }
    }
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct FoundLine {
    pub entry: String,
    /// Counted from 1. Absent with --names.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    /// The line, or the part around the hit if it is very long.
    pub text: String,
    /// Where in `text` the hit is, in bytes of UTF-8.
    pub start: usize,
    pub end: usize,
    /// Neighbouring lines, with --context.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub before: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<String>,
}

impl From<&Hit> for FoundLine {
    fn from(hit: &Hit) -> Self {
        FoundLine {
            entry: hit.entry.clone(),
            line: hit.line,
            text: hit.text.clone(),
            start: hit.start,
            end: hit.end,
            before: hit.before.clone(),
            after: hit.after.clone(),
        }
    }
}

impl Command for Search {
    type Output = Found;

    fn run(&self, env: &Env) -> Outcome<Found> {
        let request = (|| {
            let input = env.input(&self.archive)?;
            let request = SearchFilesRequest {
                archive: input.path.clone(),
                access: self.open.access(env)?,
                filter: Filter {
                    include: self.only.clone(),
                    ..Filter::default()
                },
                text: self.text.clone(),
                regex: self.regex,
                ignore_case: self.ignore_case,
                names: self.names,
                context: self.context,
                limit: self.limit,
            };
            Ok::<_, Notice>((request, input))
        })();
        let (request, _input) = match request {
            Ok(request) => request,
            Err(e) => return Outcome::failed(e),
        };
        let report = env.app.search(&request, &env.control);
        finish(
            &report,
            std::slice::from_ref(&self.archive),
            |_, result, _| match result {
                Ok(done) => Found {
                    hit_count: done.hits.len(),
                    hits: done.hits.iter().map(FoundLine::from).collect(),
                    truncated: done.truncated,
                    files: done.files,
                    skipped: done.skipped,
                    skipped_entries: done.skipped_files.iter().map(SkippedEntry::from).collect(),
                    failed: failures(&done.failures),
                },
                Err(_) => Found::default(),
            },
            // There is always exactly one archive.
            |mut archives| archives.pop().unwrap_or_default(),
        )
    }

    fn print(&self, data: &Found, ui: &Ui) -> io::Result<()> {
        let texts = &ui.texts;
        let mut lines = Vec::new();
        for (i, hit) in data.hits.iter().enumerate() {
            let line = marked(hit, ui);
            let Some(number) = hit.line else {
                lines.push(line);
                continue;
            };
            if self.context > 0 && i > 0 {
                lines.push("--".to_owned());
            }
            let place = |number: u64, separator: char| {
                let entry = visible(&hit.entry);
                ui.out.paint(
                    Style::Dim,
                    &format!("{entry}{separator}{number}{separator}"),
                )
            };
            let first = number.saturating_sub(hit.before.len() as u64);
            let before = (first..).zip(&hit.before);
            lines.extend(before.map(|(n, text)| format!("{} {}", place(n, '-'), visible(text))));
            lines.push(format!("{} {line}", place(number, ':')));
            let after = (number + 1..).zip(&hit.after);
            lines.extend(after.map(|(n, text)| format!("{} {}", place(n, '-'), visible(text))));
        }
        ui.lines(lines)?;
        ui.failures(&data.failed.failures);
        if ui.quiet {
            return Ok(());
        }
        if data.hits.is_empty() {
            ui.note(&text!(
                texts,
                "cli.nothingFound",
                files = ui.files(data.files)
            ));
        } else if data.truncated {
            ui.note(&text!(texts, "cli.moreHits", count = data.hits.len()));
        }
        Ok(())
    }
}

/// The line with the hit in bold.
fn marked(hit: &FoundLine, ui: &Ui) -> String {
    let parts = || {
        let before = hit.text.get(..hit.start)?;
        let found = hit.text.get(hit.start..hit.end)?;
        Some((before, found, hit.text.get(hit.end..)?))
    };
    match parts() {
        Some((before, found, after)) => {
            let found = ui.out.paint(Style::Bold, &visible(found));
            format!("{}{found}{}", visible(before), visible(after))
        }
        None => visible(&hit.text).into_owned(),
    }
}
