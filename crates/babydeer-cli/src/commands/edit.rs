//! Commands that change an archive in place.

use std::{fs, io, path::PathBuf};

use babydeer_app::{
    jobs::{Change, EditRequest, Edited},
    options::{CreateOptions, DEFAULT_LEVEL},
    text,
};
use clap::Args;
use schemars::JsonSchema;
use serde::Serialize;

use super::{
    Command,
    archive::look_into,
    create::{CollectArgs, failures_on_disk},
    finish,
};
use crate::{
    env::{Env, is_dash},
    options::{CompressionOptions, EntryList, OpenOptions, read_text},
    outcome::{Failures, Notice, Outcome, first},
    text::{visible, visible_lines},
    ui::Ui,
};

/// What all commands that change an archive have in common.
#[derive(Debug, Clone, Default, Args)]
pub struct EditOptions {
    /// Move the previous version of the archive to the trash
    #[arg(long)]
    pub backup: bool,
    /// Show what would be changed, write nothing
    #[arg(long)]
    pub dry_run: bool,
    #[command(flatten)]
    pub open: OpenOptions,
}

/// What was changed, or with --dry-run would be.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct EditResult {
    pub archive: String,
    pub format: String,
    /// Whether the archive was written.
    pub changed: bool,
    /// The previous version is in the trash now.
    pub backed_up: bool,
    /// Size of the archive before and after.
    pub size_before: u64,
    pub size: u64,
    /// Files that could not be read and were not added.
    #[serde(flatten)]
    pub failed: Failures,
    pub added_count: usize,
    /// The first 100 of them, as in the other lists.
    #[serde(serialize_with = "first")]
    #[schemars(with = "Vec<String>")]
    pub added: Vec<String>,
    pub replaced_count: usize,
    #[serde(serialize_with = "first")]
    #[schemars(with = "Vec<String>")]
    pub replaced: Vec<String>,
    pub deleted_count: usize,
    #[serde(serialize_with = "first")]
    #[schemars(with = "Vec<String>")]
    pub deleted: Vec<String>,
    pub renamed_count: usize,
    #[serde(serialize_with = "first")]
    #[schemars(with = "Vec<Renamed>")]
    pub renamed: Vec<Renamed>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Renamed {
    pub from: String,
    pub to: String,
}

impl EditOptions {
    fn apply(
        &self,
        env: &Env,
        archive: &PathBuf,
        request: impl FnOnce() -> Result<EditRequest, Notice>,
    ) -> Outcome<EditResult> {
        let request = (|| {
            if is_dash(archive) {
                return Err(Notice::usage("standard input cannot be changed"));
            }
            Ok(EditRequest {
                archive: archive.clone(),
                access: self.open.access(env)?,
                backup: self.backup,
                dry_run: self.dry_run,
                ..request()?
            })
        })();
        let request = match request {
            Ok(request) => request,
            Err(e) => return Outcome::failed(e),
        };
        let report = env.app.edit(&request, &env.control);
        let given = std::slice::from_ref(archive);
        let mut outcome = finish(
            &report,
            given,
            |name, result, _| match result {
                Ok(done) => self.describe(name, done),
                Err(_) => EditResult {
                    archive: name,
                    ..EditResult::default()
                },
            },
            // There is always exactly one archive.
            |mut archives| archives.pop().unwrap_or_default(),
        );
        // These commands have no --on-conflict, which is the usual advice.
        let error = outcome.error.as_mut();
        if let Some(e) = error.filter(|e| e.code == "already_exists") {
            e.advice = Some(match e.entry {
                Some(_) => "errors.already_exists_hint",
                None => "cli.adviceAgain",
            });
        }
        outcome
    }

    fn describe(&self, archive: String, done: &Edited) -> EditResult {
        let renamed = done.renamed.iter().map(|(from, to)| Renamed {
            from: from.clone(),
            to: to.clone(),
        });
        EditResult {
            archive,
            format: done.format.clone(),
            changed: !self.dry_run && !done.is_unchanged(),
            added_count: done.added.len(),
            added: done.added.clone(),
            replaced_count: done.replaced.len(),
            replaced: done.replaced.clone(),
            deleted_count: done.deleted.len(),
            deleted: done.deleted.clone(),
            renamed_count: done.renamed.len(),
            renamed: renamed.collect(),
            size_before: done.size_before,
            size: done.size,
            failed: failures_on_disk(&done.failures),
            backed_up: done.backed_up,
        }
    }

    fn print(&self, data: &EditResult, ui: &Ui) -> io::Result<()> {
        let texts = &ui.texts;
        ui.failures(&data.failed.failures);
        let archive = visible(&data.archive).into_owned();
        if self.dry_run {
            let signs = [
                ("+", &data.added),
                ("=", &data.replaced),
                ("-", &data.deleted),
            ];
            for (sign, entries) in signs {
                ui.lines(entries.iter().map(|e| format!("{sign} {}", visible(e))))?;
            }
            let moves = data.renamed.iter();
            ui.lines(moves.map(|r| format!("  {} -> {}", visible(&r.from), visible(&r.to))))?;
        }
        let mut parts = Vec::new();
        let mut part = |key: &str, count: usize| {
            if count > 0 {
                parts.push(text!(texts, key, count = count));
            }
        };
        part("cli.editAdded", data.added.len());
        part("cli.editReplaced", data.replaced.len());
        part("cli.editDeleted", data.deleted.len());
        part("cli.editRenamed", data.renamed.len());
        let line = match (parts.is_empty(), data.changed) {
            (true, false) => text!(texts, "cli.editNothing"),
            (true, true) => text!(texts, "cli.editDone"),
            (false, changed) => {
                let list = parts.join(", ");
                if changed {
                    list
                } else {
                    text!(texts, "cli.editPlanned", changes = list)
                }
            }
        };
        ui.done(&format!("{archive}: {line}"))
    }
}

#[derive(Debug, Clone, Args)]
pub struct Add {
    /// The archive to change
    #[arg(value_name = "ARCHIVE")]
    pub archive: PathBuf,
    /// Files and folders to add. Entries of the same name are replaced
    #[arg(value_name = "FILE", required_unless_present = "files_from")]
    pub files: Vec<PathBuf>,
    /// Folder inside the archive to put them in
    #[arg(
        long,
        value_name = "DIR",
        default_value = "",
        hide_default_value = true
    )]
    pub to: String,
    /// Only replace entries that are older than the file
    #[arg(long)]
    pub update: bool,
    #[command(flatten)]
    pub edit: EditOptions,
    #[command(flatten)]
    pub collect: CollectArgs,
    #[command(flatten)]
    pub compression: CompressionOptions,
}

impl Command for Add {
    type Output = EditResult;

    fn run(&self, env: &Env) -> Outcome<EditResult> {
        let mut outcome = self.edit.apply(env, &self.archive, || {
            Ok(EditRequest {
                changes: vec![Change::Add {
                    files: self.collect.files(&self.files, env)?,
                    folder: self.to.clone(),
                    collect: self.collect.options()?,
                    update: self.update,
                }],
                options: CreateOptions {
                    // That of the archive. What it cannot do is an error.
                    format: String::new(),
                    level: self.compression.level.unwrap_or(DEFAULT_LEVEL),
                    method: self.compression.method.clone(),
                    cipher: self.compression.encryption.clone(),
                    solid: self.compression.solid,
                    extra: self.compression.extra()?,
                    ..CreateOptions::default()
                },
                ..EditRequest::default()
            })
        });
        if let Some(e) = &mut outcome.error
            && e.code == "not_found"
            && fs::symlink_metadata(&self.archive).is_err()
        {
            e.advice = Some("cli.adviceCreate");
        }
        outcome
    }

    fn print(&self, data: &EditResult, ui: &Ui) -> io::Result<()> {
        self.edit.print(data, ui)
    }
}

#[derive(Debug, Clone, Args)]
pub struct Delete {
    /// The archive to change
    #[arg(value_name = "ARCHIVE")]
    pub archive: PathBuf,
    /// Paths, folders or patterns to delete
    #[arg(value_name = "ENTRY", required_unless_present = "entries_from")]
    pub entries: Vec<String>,
    #[command(flatten)]
    pub list: EntryList,
    #[command(flatten)]
    pub edit: EditOptions,
}

impl Command for Delete {
    type Output = EditResult;

    fn run(&self, env: &Env) -> Outcome<EditResult> {
        self.edit.apply(env, &self.archive, || {
            let mut entries = self.entries.clone();
            entries.extend(self.list.read(env)?);
            Ok(EditRequest {
                changes: vec![Change::Delete(entries)],
                ..EditRequest::default()
            })
        })
    }

    fn print(&self, data: &EditResult, ui: &Ui) -> io::Result<()> {
        self.edit.print(data, ui)
    }
}

#[derive(Debug, Clone, Args)]
pub struct Rename {
    /// The archive to change
    #[arg(value_name = "ARCHIVE")]
    pub archive: PathBuf,
    /// Pairs of the present path and the new full path. A new path ending with / is a folder to move the entry into
    #[arg(value_name = "OLD NEW", required = true, num_args = 2..)]
    pub names: Vec<String>,
    #[command(flatten)]
    pub edit: EditOptions,
}

impl Command for Rename {
    type Output = EditResult;

    fn run(&self, env: &Env) -> Outcome<EditResult> {
        self.edit.apply(env, &self.archive, || {
            let (pairs, rest) = self.names.as_chunks();
            if pairs.is_empty() || !rest.is_empty() {
                let e = "every old path needs a new one, as in: OLD NEW OLD NEW";
                return Err(Notice::usage(e));
            }
            let changes = pairs.iter().map(|[entry, to]| Change::Rename {
                entry: entry.clone(),
                to: to.clone(),
            });
            Ok(EditRequest {
                changes: changes.collect(),
                ..EditRequest::default()
            })
        })
    }

    fn print(&self, data: &EditResult, ui: &Ui) -> io::Result<()> {
        self.edit.print(data, ui)
    }
}

#[derive(Debug, Clone, Args)]
pub struct Mkdir {
    /// The archive to change
    #[arg(value_name = "ARCHIVE")]
    pub archive: PathBuf,
    /// Folders to create
    #[arg(value_name = "DIR", required = true)]
    pub folders: Vec<String>,
    #[command(flatten)]
    pub edit: EditOptions,
}

impl Command for Mkdir {
    type Output = EditResult;

    fn run(&self, env: &Env) -> Outcome<EditResult> {
        self.edit.apply(env, &self.archive, || {
            Ok(EditRequest {
                changes: self
                    .folders
                    .iter()
                    .cloned()
                    .map(Change::CreateFolder)
                    .collect(),
                ..EditRequest::default()
            })
        })
    }

    fn print(&self, data: &EditResult, ui: &Ui) -> io::Result<()> {
        self.edit.print(data, ui)
    }
}

#[derive(Debug, Clone, Args)]
pub struct Comment {
    /// The archive
    #[arg(value_name = "ARCHIVE")]
    pub archive: PathBuf,
    /// The new comment; shows the present one if not given
    #[arg(value_name = "TEXT", conflicts_with_all = ["file", "remove"])]
    pub text: Option<String>,
    /// Read the new comment from this file
    #[arg(long, value_name = "FILE", conflicts_with = "remove")]
    pub file: Option<PathBuf>,
    /// Remove the comment
    #[arg(long)]
    pub remove: bool,
    #[command(flatten)]
    pub edit: EditOptions,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct CommentResult {
    pub archive: String,
    /// The comment as it is now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// Whether the archive was written.
    pub changed: bool,
}

impl Command for Comment {
    type Output = CommentResult;

    fn run(&self, env: &Env) -> Outcome<CommentResult> {
        if self.text.is_none() && self.file.is_none() && !self.remove {
            return look_into(env, &self.archive, &self.edit.open, |opened, archive| {
                Ok(CommentResult {
                    archive,
                    comment: opened.details.comment.clone(),
                    changed: false,
                })
            });
        }
        let comment = match (&self.text, &self.file) {
            (Some(text), _) => Ok(Some(text.clone())),
            (None, Some(file)) => read_text(file).map(Some),
            (None, None) => Ok(None),
        };
        let comment = match comment {
            Ok(comment) => comment.filter(|c| !c.is_empty()),
            Err(e) => return Outcome::failed(e),
        };
        let edited = self.edit.apply(env, &self.archive, || {
            Ok(EditRequest {
                changes: vec![Change::Comment(comment.clone())],
                ..EditRequest::default()
            })
        });
        edited.map(|done| CommentResult {
            archive: self.archive.display().to_string(),
            comment,
            changed: done.changed,
        })
    }

    fn print(&self, data: &CommentResult, ui: &Ui) -> io::Result<()> {
        let texts = &ui.texts;
        let showing = self.text.is_none() && self.file.is_none() && !self.remove;
        match &data.comment {
            Some(comment) if showing => ui.lines(visible_lines(comment)),
            None if showing => {
                if !ui.quiet {
                    ui.note(&text!(texts, "cli.noComment"));
                }
                Ok(())
            }
            _ => {
                let key = if data.changed {
                    "cli.commentChanged"
                } else {
                    "cli.editNothing"
                };
                ui.done(&format!(
                    "{}: {}",
                    visible(&data.archive),
                    text!(texts, key)
                ))
            }
        }
    }
}
