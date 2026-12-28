//! The commands. Each one is a function from typed options to a typed result, which
//! becomes either text for people or JSON for programs.

mod archive;
mod cat;
mod config;
mod convert;
mod create;
mod edit;
mod extract;
mod formats;
mod hash;
mod info;
mod list;
mod open;
mod password;
mod repair;
mod search;
mod setup;
mod test;

use std::{io, path::PathBuf};

use babydeer_app::{
    i18n::Texts,
    jobs::{Report, Work},
};
use babydeer_core::{Error, ErrorCode};
use clap::{Args, Subcommand};
use schemars::JsonSchema;
use serde::Serialize;

use crate::{
    env::{Env, Input, absolute},
    outcome::{Document, Failures, Notice, Outcome, SCHEMA},
    ui::Ui,
};

pub use self::{
    cat::Cat,
    config::Config,
    convert::Convert,
    create::Create,
    edit::{Add, Comment, Delete, Mkdir, Rename},
    extract::Extract,
    formats::Formats,
    hash::Hash,
    info::Info,
    list::List,
    open::Open,
    password::PasswordCommand,
    repair::Repair,
    search::Search,
    setup::Setup,
    test::Test,
};

/// A command with its options.
pub trait Command: Args {
    /// What `data` contains in the JSON document.
    type Output: Serialize + JsonSchema;

    /// Do the work. Prints nothing.
    fn run(&self, env: &Env) -> Outcome<Self::Output>;

    /// Show the result to a person.
    fn print(&self, data: &Self::Output, ui: &Ui) -> io::Result<()>;

    /// For commands that ask questions of their own or whose output is too
    /// large to be kept: do everything, including printing. `None` means that
    /// the usual way is fine. Not called for `--json`.
    fn converse(&self, _env: &Env, _ui: &Ui) -> Option<io::Result<Outcome<()>>> {
        None
    }
}

/// Defines the commands and what can be done with all of them.
macro_rules! commands {
    ($($(#[$meta:meta])* $variant:ident($name:literal, $options:ty),)*) => {
        #[derive(Debug, Subcommand)]
        pub enum Commands {
            $($(#[$meta])* #[command(name = $name)] $variant($options),)*
            /// Machine-readable description of the commands
            Schema {
                /// Everything about this command: options and the JSON it prints
                command: Option<String>,
                /// Everything about all commands
                #[arg(long, conflicts_with = "command")]
                all: bool,
            },
            /// How to use babydeer, on one page for AI agents
            Guide,
            /// Completion script for a shell
            Completions {
                shell: clap_complete::Shell,
            },
            /// Explain a command
            Help {
                command: Option<String>,
                /// Explain all commands at once
                #[arg(long, conflicts_with = "command")]
                all: bool,
                /// Print a manual page for the program `man`
                #[arg(long, conflicts_with = "all")]
                man: bool,
            },
        }

        impl Commands {
            /// Run a command by way of this visitor, if it has typed options.
            pub fn visit<V: Visitor>(&self, visitor: V) -> Option<V::Result> {
                match self {
                    $(Commands::$variant(options) => Some(visitor.visit($name, options)),)*
                    _ => None,
                }
            }
        }

        /// What `data` contains for each command with typed options.
        pub fn outputs() -> Vec<(&'static str, schemars::Schema)> {
            vec![$(($name, crate::schema::of::<<$options as Command>::Output>())),*]
        }
    };
}

/// Does something with a command of any type.
pub trait Visitor {
    type Result;
    fn visit<C: Command>(self, name: &'static str, command: &C) -> Self::Result;
}

commands! {
    /// Extract an archive
    #[command(visible_alias = "x", aliases = ["unzip", "unpack", "decompress", "uncompress", "expand"])]
    Extract("extract", Extract),
    /// List the content of an archive
    #[command(visible_aliases = ["l", "ls"], aliases = ["show", "contents", "dir"])]
    List("list", List),
    /// Show format, encryption, sizes and comment
    #[command(visible_alias = "i", aliases = ["identify", "stat"])]
    Info("info", Info),
    /// Verify all checksums without writing anything
    #[command(visible_alias = "t", aliases = ["verify", "check"])]
    Test("test", Test),
    /// Print files from an archive
    #[command(aliases = ["print", "view"])]
    Cat("cat", Cat),
    /// Find text in the files of an archive
    #[command(aliases = ["grep", "find"])]
    Search("search", Search),
    /// Create an archive
    #[command(visible_alias = "c", aliases = ["compress", "pack", "zip", "archive", "new"])]
    Create("create", Create),
    /// Add or replace files
    #[command(visible_alias = "a", aliases = ["update", "u"])]
    Add("add", Add),
    /// Delete entries from an archive
    #[command(visible_aliases = ["d", "rm"], aliases = ["remove", "del"])]
    Delete("delete", Delete),
    /// Rename or move entries
    #[command(visible_aliases = ["rn", "mv"], aliases = ["move", "ren"])]
    Rename("rename", Rename),
    /// Create empty folders in an archive
    Mkdir("mkdir", Mkdir),
    /// Show or change the comment of an archive
    Comment("comment", Comment),
    /// Repack into another format, split, join, change the password
    #[command(aliases = ["repack", "split", "join"])]
    Convert("convert", Convert),
    /// Rescue what is left of a damaged archive
    #[command(aliases = ["fix", "recover", "rescue"])]
    Repair("repair", Repair),
    /// Checksums of files or entries
    #[command(visible_alias = "h", aliases = ["checksum", "sum", "sha256"])]
    Hash("hash", Hash),
    /// Supported formats and what they can do
    Formats("formats", Formats),
    /// Set up file types, menus and this command
    Setup("setup", Setup),
    /// Read and change settings
    #[command(aliases = ["settings"])]
    Config("config", Config),
    /// Manage saved passwords
    #[command(aliases = ["passwords"])]
    Password("password", PasswordCommand),
    /// Open an archive in the desktop app
    #[command(aliases = ["gui"])]
    Open("open", Open),
}

/// The JSON document for the result of a command.
pub fn envelope<'a, T: Serialize>(command: &'a str, outcome: &'a Outcome<T>) -> Document<'a, T> {
    // People have already read which files it is about.
    let details = |e: &Notice| {
        let several = e.code == ErrorCode::PartialFailure.as_str();
        several.then(|| "`data` tells which ones, in `failures` or `error`.".to_owned())
    };
    let error = outcome.error.as_ref().map(|e| Notice {
        hint: e.hint_in(&Texts::english()).or_else(|| details(e)),
        ..e.clone()
    });
    Document {
        schema: SCHEMA,
        command,
        ok: error.is_none(),
        error,
        warning_count: outcome.warnings.len(),
        warnings: &outcome.warnings,
        data: outcome.data.as_ref(),
    }
}

/// Turn the report of a job over several archives into the result of a command.
///
/// Names given as `-` are shown like that instead of the file that stands in for
/// them.
fn finish<T: Work, A, D>(
    report: &Report<T>,
    inputs: &[PathBuf],
    each: impl Fn(String, Result<&T, Notice>, bool) -> A,
    data: impl FnOnce(Vec<A>) -> D,
) -> Outcome<D> {
    let name = |i: usize, path: &std::path::Path| match inputs.get(i) {
        Some(given) => given.display().to_string(),
        None => path.display().to_string(),
    };
    let archives = report.items.iter().enumerate().map(|(i, item)| {
        let result = item.result.as_ref().map_err(|e| Notice {
            path: Some(name(i, &item.path)),
            ..Notice::from(e)
        });
        each(name(i, &item.path), result, item.left_out)
    });
    let archives: Vec<A> = archives.collect();
    let nothing = report.items.iter().all(|i| i.result.is_err());
    let error = report.error().map(|e| {
        let mut notice = Notice::from(&e);
        // The first file it is about, by the name the user gave it.
        let paths = report.items.iter().position(|i| e.path() == Some(&i.path));
        if let Some(i) = paths {
            notice.path = Some(name(i, &report.items[i].path));
        }
        notice
    });
    let mut warnings = warnings(report, &name);
    // An exit code of 0 must not hide that nothing was done.
    let left_out = |e: &Error| {
        matches!(
            e.code(),
            ErrorCode::PasswordRequired | ErrorCode::WrongPassword
        )
    };
    for (i, item) in report.items.iter().enumerate().filter(|(_, i)| i.left_out) {
        if item.result.as_ref().is_err_and(left_out) {
            warnings.push(Notice {
                path: Some(name(i, &item.path)),
                ..Notice::with_code(
                    "skipped_encrypted",
                    "the archive is encrypted and was left out".to_owned(),
                )
            });
        }
    }
    Outcome {
        data: (!nothing || archives.len() > 1 || error.is_none()).then(|| data(archives)),
        error,
        warnings,
    }
}

/// Something is in the way of a new archive, not of extracted files.
fn about_new_archive<T>(mut outcome: Outcome<T>) -> Outcome<T> {
    if let Some(e) = outcome
        .error
        .as_mut()
        .filter(|e| e.code == "already_exists")
    {
        e.advice = Some("cli.adviceNewArchive");
    }
    outcome
}

fn warnings<T>(
    report: &Report<T>,
    name: &dyn Fn(usize, &std::path::Path) -> String,
) -> Vec<Notice> {
    let mut all = Vec::new();
    for (i, item) in report.items.iter().enumerate() {
        let start = all.len();
        for problem in &item.warnings {
            let own = item.path.display().to_string();
            // Some are about the archive, most about something in it.
            let of_archive = problem.path.as_ref().is_none_or(|p| *p == own);
            let notice = if of_archive {
                Notice::of_file(problem)
            } else {
                Notice::of_entry(problem)
            };
            all.push(Notice {
                path: Some(name(i, &item.path)),
                ..notice
            });
        }
        // They come from several threads, and the same command has to print the same.
        all[start..].sort_by(|a: &Notice, b| (&a.entry, a.code).cmp(&(&b.entry, b.code)));
    }
    all
}

/// Tell if an archive is encrypted in a way that only looks safe.
fn weak_encryption(env: &Env, format: &str, cipher: Option<&str>, path: String) -> Option<Notice> {
    let (_, format) = env.app.engine().format_by_id(format)?;
    let mut ciphers = format.write?.encryption.iter();
    let used = match cipher {
        Some(id) => ciphers.find(|c| c.id == id),
        None => ciphers.next(),
    };
    let used = used.filter(|c| c.weak)?;
    let message = format!("{} is easy to break", used.name);
    Some(Notice {
        path: Some(path),
        ..Notice::with_code("weak_encryption", message)
    })
}

/// Why there is only a part of a result.
fn stopped_by(done: &impl Work, archive: &str) -> Option<Notice> {
    done.stopped_by().map(|e| Notice {
        path: Some(archive.to_owned()),
        ..Notice::from(e)
    })
}

/// Problems of entries.
fn failures(problems: &[babydeer_app::Problem]) -> Failures {
    let notices: Vec<_> = problems.iter().map(Notice::of_entry).collect();
    notices.into()
}

fn paths(paths: &[PathBuf]) -> Vec<String> {
    paths.iter().map(|p| absolute(p)).collect()
}

fn input_paths(inputs: &[Input]) -> Vec<PathBuf> {
    inputs.iter().map(|i| i.path.clone()).collect()
}
