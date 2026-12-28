//! The program `babydeer`.
//!
//! Every command is a function from typed options to a typed result, see
//! [`commands::Command`]. What happens around it is the same for all of them:
//! reading the options, finding out whether there is somebody to ask, showing
//! progress, printing the result as text or JSON, and the exit code.

#![allow(
    clippy::result_large_err,
    reason = "a run makes only a few results, and most errors are the end of it"
)]

pub mod cli;
pub mod commands;
pub mod env;
mod keys;
mod listener;
pub mod options;
pub mod outcome;
pub mod schema;
#[cfg(feature = "testing")]
mod testing;
pub mod text;
pub mod ui;

use std::{
    collections::BTreeMap,
    ffi::OsString,
    io::{self, IsTerminal, Write},
    num::NonZeroUsize,
    process::ExitCode,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use babydeer_app::{
    App,
    i18n::{self, Texts},
    jobs::{Control, Listener},
};
use babydeer_core::{CancelToken, Error, ErrorCode, Limits};
use clap::{FromArgMatches, ValueEnum, error::ErrorKind};
use serde::Serialize;

use crate::{
    cli::{Cli, Global},
    commands::{Command, Commands, Visitor, envelope},
    env::{Env, Stdin, programs, unattended_limits},
    listener::{Progress, Reporter},
    outcome::{Notice, Outcome, exit_code},
    text::Escaping,
    ui::{Ui, When},
};

/// The page `babydeer guide` prints.
const GUIDE: &str = include_str!("../../../docs/agent-guide.md");

/// Run the program with the arguments of the process.
pub fn run() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let json = args
        .iter()
        .take_while(|a| *a != "--")
        .any(|a| a == "--json");
    // Somebody waits for an answer, even if there is a bug.
    let result = std::panic::catch_unwind(|| main(args, json));
    let code = match result {
        Ok(Ok(code)) => code,
        // Whoever has read the output has seen enough, like `head`.
        Ok(Err(e)) if e.kind() == io::ErrorKind::BrokenPipe => 0,
        Ok(Err(e)) => {
            let _ = writeln!(io::stderr(), "babydeer: cannot write the output: {e}");
            exit_code(Error::from(e).code())
        }
        Err(_) => {
            if json {
                let e = Notice::new(
                    ErrorCode::Internal,
                    "babydeer has a bug; see standard error",
                );
                let _ = print_json("", &Outcome::<()>::failed(e));
            }
            exit_code(ErrorCode::Internal)
        }
    };
    ExitCode::from(code)
}

/// The application, for tests with everything in one folder.
fn app() -> App {
    #[cfg(feature = "testing")]
    if let Some(app) = testing::app() {
        return app;
    }
    App::new(babydeer_formats::engine(), programs())
}

fn main(args: Vec<OsString>, json: bool) -> io::Result<u8> {
    let app = app();
    let name = cli::command_name(&args);
    let fail = |ui: &Ui, json: bool, e: Notice| fail(ui, json, &name, e);
    let texts = match language(&app, &args, json) {
        Ok(texts) => texts,
        Err(e) => return fail(&Ui::new(Texts::english(), When::Auto, false), json, e),
    };
    let color = cli::early_value(&args, "--color");
    let color = color
        .and_then(|c| When::from_str(&c, true).ok())
        .unwrap_or_default();
    let ui = Ui::new(texts, color, false);

    let args = match cli::translate_habits(args) {
        Ok(args) => args,
        Err(e) => return fail(&ui, json, e),
    };
    let args = std::iter::once(OsString::from("babydeer")).chain(args);
    let choice = match color {
        When::Auto => clap::ColorChoice::Auto,
        When::Always => clap::ColorChoice::Always,
        When::Never => clap::ColorChoice::Never,
    };
    let matches = cli::command(&texts)
        .color(choice)
        .try_get_matches_from(args);
    let cli = match matches.and_then(|m| Cli::from_arg_matches(&m)) {
        Ok(cli) => cli,
        Err(e) => return misused(&e, &ui, json, &name),
    };
    let ui = Ui {
        quiet: cli.global.quiet,
        ..ui
    };
    if let Some(folder) = &cli.global.directory
        && let Err(e) = std::env::set_current_dir(folder)
    {
        return fail(&ui, json, Error::from(e).with_path(folder).into());
    }
    match &cli.command {
        Commands::Schema { command, all } => match (command, all) {
            (Some(name), _) => match schema::commands(Some(name)) {
                Ok(found) => describe(&found.first(), json),
                Err(e) => fail(&ui, json, e),
            },
            (None, true) => match schema::everything() {
                Ok(everything) => describe(&everything, json),
                Err(e) => fail(&ui, json, e),
            },
            (None, false) => describe(&schema::index(), json),
        },
        Commands::Guide => print("guide", GUIDE, json),
        Commands::Completions { shell } => {
            let mut script = Vec::new();
            let mut cli = cli::command(&Texts::english());
            clap_complete::generate(*shell, &mut cli, "babydeer", &mut script);
            print("completions", &String::from_utf8_lossy(&script), json)
        }
        Commands::Help {
            command, man: true, ..
        } => match cli::manual(&texts, command.as_deref()) {
            Ok(page) => print("help", &page, json),
            Err(e) => fail(&ui, json, e),
        },
        Commands::Help { command, all, .. } => {
            let columns = ui.columns().unwrap_or(100).min(100);
            if *all {
                return print("help", &cli::help_all(&texts, columns), json);
            }
            match cli::help(&texts, command.as_deref(), columns) {
                Ok(help) => print("help", &help, json),
                Err(e) => fail(&ui, json, e),
            }
        }
        command => {
            let ui = Arc::new(ui);
            let (env, reporter) = environment(app, &cli.global, &ui);
            let runner = Runner {
                env: &env,
                reporter: &reporter,
                ui: &ui,
                json,
            };
            command.visit(runner).unwrap_or(Ok(0))
        }
    }
}

/// The language of messages: as asked for, else as set, else as the system.
fn language(app: &App, args: &[OsString], json: bool) -> Result<Texts, Notice> {
    let given = cli::early_value(args, "--lang");
    if let Some(code) = &given
        && !i18n::available().any(|l| l.code.eq_ignore_ascii_case(code))
    {
        let known: Vec<&str> = i18n::available().map(|l| l.code).collect();
        let message = format!(
            "there is no language {code:?}; choose from {}",
            known.join(", ")
        );
        return Err(Notice::usage(message));
    }
    if json {
        return Ok(Texts::english());
    }
    let setting = given.or_else(|| app.settings().0.language);
    Ok(Texts::new(i18n::choose(
        setting.as_deref(),
        &i18n::system_locales(),
    )))
}

fn environment(app: App, global: &Global, ui: &Arc<Ui>) -> (Env, Arc<Reporter>) {
    let cancel = CancelToken::new();
    stop_on_signals(&cancel);
    // Questions go to standard error, so that the output can go elsewhere.
    let can_ask = io::stdin().is_terminal() && ui.err.terminal && !global.no_input && !global.json;
    let progress = match global.progress {
        When::Never => Progress::None,
        When::Always if global.json => Progress::Events,
        When::Always if ui.err.terminal => Progress::Line,
        When::Always => Progress::Log,
        When::Auto if ui.err.terminal && !global.json && !global.quiet => Progress::Line,
        When::Auto => Progress::None,
    };
    let reporter = Arc::new(Reporter {
        ui: Arc::clone(ui),
        cancel: cancel.clone(),
        progress,
        can_ask,
        last: Mutex::default(),
        waiting: Mutex::default(),
    });
    let threads = global
        .threads
        .unwrap_or_else(|| app.settings().0.threads as usize);
    let env = Env {
        stdin: Stdin::new(cancel.clone()),
        app,
        control: Control {
            cancel,
            threads: NonZeroUsize::new(threads),
            limits: if can_ask {
                Limits::default()
            } else {
                unattended_limits()
            },
            ..Control::new(Arc::clone(&reporter) as Arc<dyn Listener>)
        },
        person: can_ask.then(|| Arc::clone(ui)),
        yes: global.yes,
    };
    (env, reporter)
}

/// Ctrl+C ends the job, which then removes what is not finished. Pressing it
/// again ends the program at once.
fn stop_on_signals(cancel: &CancelToken) {
    let cancel = cancel.clone();
    let pressed = AtomicBool::new(false);
    // Without a handler the system ends the program, which is not so bad.
    let _ = ctrlc::set_handler(move || {
        if pressed.swap(true, Ordering::Relaxed) {
            let _ = crossterm::terminal::disable_raw_mode();
            std::process::exit(i32::from(exit_code(ErrorCode::Cancelled)));
        }
        cancel.cancel();
    });
}

/// Runs a command of any type and prints its result.
struct Runner<'a> {
    env: &'a Env,
    reporter: &'a Reporter,
    ui: &'a Ui,
    json: bool,
}

impl Visitor for Runner<'_> {
    type Result = io::Result<u8>;

    fn visit<C: Command>(self, name: &'static str, command: &C) -> io::Result<u8> {
        let Runner {
            env,
            reporter,
            ui,
            json,
        } = self;
        if json {
            let outcome = command.run(env);
            reporter.finish();
            unless_closed(print_json(name, &outcome))?;
            return Ok(outcome.exit_code());
        }
        let outcome = match command.converse(env, ui) {
            Some(outcome) => outcome?,
            None => {
                let outcome = command.run(env);
                if let Some(data) = &outcome.data {
                    unless_closed(command.print(data, ui))?;
                }
                outcome.map(drop)
            }
        };
        ui.warnings(&outcome.warnings);
        if let Some(e) = &outcome.error {
            ui.error(e);
        }
        ui.status.clear();
        Ok(outcome.exit_code())
    }
}

/// Whoever has read the output has seen enough, like `head`. That changes nothing about
/// what the command has done.
fn unless_closed(written: io::Result<()>) -> io::Result<()> {
    match written {
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        written => written,
    }
}

/// End with an error before the command has begun.
fn fail(ui: &Ui, json: bool, command: &str, error: Notice) -> io::Result<u8> {
    let code = exit_code(error.error_code());
    if json {
        print_json(command, &Outcome::<()>::failed(error))?;
    } else {
        ui.error(&error);
    }
    Ok(code)
}

/// Wrong options, or a wish for help.
fn misused(error: &clap::Error, ui: &Ui, json: bool, command: &str) -> io::Result<u8> {
    match error.kind() {
        ErrorKind::DisplayHelp if json => print("help", &error.to_string(), json),
        ErrorKind::DisplayVersion if json => print("version", &error.to_string(), json),
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
            error.print()?;
            Ok(0)
        }
        ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
            error.print()?;
            Ok(cli::usage_code())
        }
        _ => fail(ui, json, command, cli::usage_notice(error, &ui.texts)),
    }
}

/// A description is JSON in any case, and with `--json` it is the data of the usual
/// document.
fn describe<T: Serialize>(description: &T, json: bool) -> io::Result<u8> {
    if json {
        print_json("schema", &Outcome::done(description))?;
    } else {
        write_json(description)?;
    }
    Ok(0)
}

/// Print a text that is the same for everybody.
fn print(command: &str, text: &str, json: bool) -> io::Result<u8> {
    if json {
        let data = BTreeMap::from([("text", text.trim_end())]);
        print_json(command, &Outcome::done(data))?;
        return Ok(0);
    }
    let mut out = io::stdout().lock();
    out.write_all(text.trim_end().as_bytes())?;
    out.write_all(b"\n")?;
    out.flush()?;
    Ok(0)
}

fn print_json<T: Serialize>(command: &str, outcome: &Outcome<T>) -> io::Result<()> {
    write_json(&envelope(command, outcome))
}

/// One line for programs, indented for people.
fn write_json<T: Serialize>(document: &T) -> io::Result<()> {
    let stdout = io::stdout();
    let pretty = stdout.is_terminal();
    let mut out = Escaping::new(io::BufWriter::new(stdout.lock()));
    if pretty {
        serde_json::to_writer_pretty(&mut out, document)?;
    } else {
        serde_json::to_writer(&mut out, document)?;
    }
    out.write_all(b"\n")?;
    out.flush()
}
