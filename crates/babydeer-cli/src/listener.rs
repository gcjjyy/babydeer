//! Progress and questions of jobs.

use std::{
    io::{self, Write},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use babydeer_app::{
    jobs::{Answer, ConflictAction, FileFacts, JobProgress, Listener, Question},
    text,
};
use babydeer_core::CancelToken;
use serde::Serialize;

use crate::{
    text::{Align, Escaping, Table, pad_left, shorten, visible, width},
    ui::{Style, Ui, fit},
};

/// How progress is reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    None,
    /// One line that changes.
    Line,
    /// A new line every now and then, for log files.
    Log,
    /// JSON objects.
    Events,
}

/// Tells people at a terminal, or programs that want to know, how far a job is.
pub struct Reporter {
    pub ui: Arc<Ui>,
    pub cancel: CancelToken,
    pub progress: Progress,
    pub can_ask: bool,
    /// When the last line of a log or the last event was written.
    pub last: Mutex<Option<Instant>>,
    /// The latest event, if it came too early to be written.
    pub waiting: Mutex<Option<String>>,
}

/// One line of `--json --progress always`.
#[derive(Debug, Serialize)]
struct Event<'a> {
    event: &'static str,
    done_bytes: u64,
    total_bytes: Option<u64>,
    done_entries: u64,
    total_entries: Option<u64>,
    /// Name of the archive, if there are several.
    #[serde(skip_serializing_if = "Option::is_none")]
    archive: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    entry: Option<&'a str>,
    speed: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    remaining: Option<u64>,
}

impl Reporter {
    /// Whether it is time for another one.
    fn is_due(&self, interval: Duration) -> bool {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let due = last.is_none_or(|l| l.elapsed() >= interval);
        if due {
            *last = Some(Instant::now());
        }
        due
    }

    /// Write the last event, which tells how far the job got.
    pub fn finish(&self) {
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(line) = waiting.take() {
            self.ui.note(&line);
        }
    }

    fn describe(&self, progress: &JobProgress, columns: usize) -> String {
        const BAR: usize = 24;
        let texts = &self.ui.texts;
        let percent = (progress.fraction * 100.0).floor() as usize;
        let filled = (progress.fraction * BAR as f64).round() as usize;
        let bar = format!("[{}{}]", "=".repeat(filled), " ".repeat(BAR - filled));
        let known = progress.fraction > 0.0;
        let done = texts.size(progress.done_bytes);
        let amount = match progress.total_bytes {
            Some(total) => text!(texts, "cli.doneOf", done = done, total = texts.size(total)),
            None => done,
        };
        let parts = [
            if known {
                pad_left(&format!("{percent}%"), 4)
            } else {
                String::new()
            },
            if known && columns >= 80 {
                bar
            } else {
                String::new()
            },
            amount,
            if progress.speed > 0 {
                texts.speed(progress.speed)
            } else {
                String::new()
            },
            match progress.remaining {
                Some(seconds) => {
                    text!(
                        texts,
                        "cli.remaining",
                        time = texts.duration(seconds as f64)
                    )
                }
                None => String::new(),
            },
            progress
                .archive
                .as_deref()
                .map(|a| visible(a).into_owned())
                .unwrap_or_default(),
        ];
        let mut line = fit(&parts, columns);
        let room = columns.saturating_sub(width(&line) + 2);
        if let Some(current) = progress.current.as_deref().filter(|_| room >= 12) {
            line.push_str("  ");
            line.push_str(&shorten(&visible(current), room));
        }
        line
    }

    fn ask_password(&self, archive: &str, entry: Option<&str>, retry: bool) -> Answer {
        let texts = &self.ui.texts;
        if retry {
            self.ui.note(&texts.error("wrong_password"));
        }
        let archive = visible(archive);
        let prompt = match entry {
            Some(entry) => {
                text!(
                    texts,
                    "cli.askPasswordEntry",
                    archive = &*archive,
                    entry = &*visible(entry)
                )
            }
            None => text!(texts, "cli.askPassword", archive = &*archive),
        };
        match self.ui.ask_password(&prompt, &self.cancel) {
            Ok(Some(password)) if password.is_empty() => Answer::Skip,
            Ok(Some(password)) => Answer::Password {
                password,
                save: false,
            },
            Ok(None) | Err(_) => Answer::Cancel,
        }
    }

    fn ask_conflict(&self, existing: &FileFacts, incoming: &FileFacts) -> Answer {
        let texts = &self.ui.texts;
        let path = self.ui.err.paint(Style::Bold, &visible(&existing.path));
        self.ui.note(&text!(texts, "cli.conflict", path = path));
        let mut table = Table::new([Align::Left, Align::Right, Align::Left]);
        let mut row = |label: &str, facts: &FileFacts| {
            if facts.size.is_some() || facts.modified.is_some() {
                table.row([
                    format!("  {}", text!(texts, label)),
                    facts.size.map(|s| texts.size(s)).unwrap_or_default(),
                    facts
                        .modified
                        .map(|t| texts.date_time(t))
                        .unwrap_or_default(),
                ]);
            }
        };
        row("cli.conflictExisting", existing);
        row("cli.conflictIncoming", incoming);
        for line in table.lines() {
            self.ui.note(&line);
        }
        let all = AtomicBool::new(false);
        let accept = |c: char| match c {
            'a' | 'A' => {
                let on = !all.fetch_xor(true, Ordering::Relaxed);
                let text = text!(
                    texts,
                    if on {
                        "cli.conflictAll"
                    } else {
                        "cli.conflictOne"
                    }
                );
                eprint!("({text}) ");
                let _ = io::stderr().flush();
                false
            }
            c => "krsq".contains(c.to_ascii_lowercase()),
        };
        let prompt = text!(texts, "cli.conflictPrompt");
        let answer = self.ui.ask_key(&prompt, &self.cancel, accept, None);
        let Ok(Some(key)) = answer else {
            return Answer::Cancel;
        };
        let action = match key.to_ascii_lowercase() {
            'k' => ConflictAction::Rename,
            'r' => ConflictAction::Overwrite,
            's' => ConflictAction::Skip,
            _ => return Answer::Cancel,
        };
        Answer::Conflict {
            action,
            all: all.into_inner() || key.is_ascii_uppercase(),
        }
    }
}

impl Listener for Reporter {
    fn progress(&self, progress: &JobProgress) {
        match self.progress {
            Progress::None => {}
            Progress::Line => self
                .ui
                .status
                .show(|columns| self.describe(progress, columns)),
            Progress::Log => {
                if self.is_due(Duration::from_secs(2)) {
                    self.ui.note(&self.describe(progress, 120));
                }
            }
            Progress::Events => {
                let event = Event {
                    event: "progress",
                    done_bytes: progress.done_bytes,
                    total_bytes: progress.total_bytes,
                    done_entries: progress.done_files,
                    total_entries: progress.total_files,
                    archive: progress.archive.as_deref(),
                    entry: progress.current.as_deref(),
                    speed: progress.speed,
                    remaining: progress.remaining,
                };
                let mut line = Vec::new();
                if serde_json::to_writer(Escaping::new(&mut line), &event).is_err() {
                    return;
                }
                let line = String::from_utf8_lossy(&line).into_owned();
                let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
                if self.is_due(Duration::from_millis(250)) {
                    self.ui.note(&line);
                    *waiting = None;
                } else {
                    *waiting = Some(line);
                }
            }
        }
    }

    fn can_ask(&self) -> bool {
        self.can_ask
    }

    fn ask(&self, question: &Question) -> Answer {
        match question {
            Question::Password {
                archive,
                entry,
                retry,
            } => self.ask_password(archive, entry.as_deref(), *retry),
            Question::Conflict { existing, incoming } => self.ask_conflict(existing, incoming),
            // Only desktop extraction requests ask for this.
            Question::Review { .. } => Answer::Cancel,
        }
    }
}
