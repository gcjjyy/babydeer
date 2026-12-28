//! The program in front of a self-extracting archive.
//!
//! | module | |
//! |---|---|
//! | `package` | what the program carries with it, and extracting it |
//! | `place` | the folder to extract to |
//! | `arguments`, `silent` | use in scripts |
//! | `dialog` | use by people |
//! | `system` | everything that Windows has its own way for |
//!
//! It is meant for Windows. On other systems it can do what needs no window, so that most
//! of it can be tested everywhere.

#![cfg_attr(windows, windows_subsystem = "windows")]

mod arguments;
#[cfg(windows)]
mod dialog;
mod package;
mod place;
mod silent;
mod start;
mod system;
mod texts;

use std::{env, panic, process};

use babydeer_core::{Error, ErrorCode, Result};

use arguments::Arguments;
use package::Package;
use texts::Texts;

/// What scripts are told in the end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
enum Exit {
    Done = 0,
    Failed = 1,
    Cancelled = 2,
    /// Everything is there except for the file to start, in whose place another one was
    /// kept. Only the program itself hears this, see [`Arguments::start`].
    #[cfg(windows)]
    Kept = 3,
}

fn main() {
    system::prepare();
    panic::set_hook(Box::new(|info| {
        system::print_error(&info.to_string());
        process::exit(Exit::Failed as i32);
    }));
    process::exit(run() as i32);
}

fn run() -> Exit {
    let package = env::current_exe()
        .map_err(Error::from)
        .and_then(|program| Package::open(&program));
    let config = package.as_ref().ok().map(|package| &package.config);
    let language = config.and_then(|config| config.language.clone());
    let texts = Texts::new(&language.unwrap_or_else(system::language));
    let arguments = match Arguments::parse(env::args_os().skip(1)) {
        Ok(arguments) => arguments,
        Err(name) => {
            let problem = texts.fill("wrongArgument", &[("name", &name)]);
            // A script would wait for ever for somebody to close the window.
            if Arguments::want_silence(env::args_os().skip(1)) {
                system::print_error(&problem);
            } else {
                system::show(&texts, &problem, texts.get("help"));
            }
            return Exit::Failed;
        }
    };
    if arguments.help {
        let title = package.map_or_else(|_| "Baby Deer".into(), |package| package.title());
        if arguments.silent {
            system::print_error(texts.get("help"));
        } else {
            system::show(&texts, &title, texts.get("help"));
        }
        return Exit::Done;
    }
    #[cfg(windows)]
    if !arguments.silent {
        return dialog::run(package, arguments, texts);
    }
    match package.and_then(|package| without_window(&package, &arguments, &texts)) {
        Ok(exit) => exit,
        Err(e) => {
            system::print_error(&explain(&texts, &e));
            match e.code() {
                ErrorCode::Cancelled => Exit::Cancelled,
                _ => Exit::Failed,
            }
        }
    }
}

fn without_window(package: &Package, arguments: &Arguments, texts: &Texts) -> Result<Exit> {
    let outcome = silent::extract(package, arguments)?;
    let failures = outcome.report.failures.iter();
    for (path, code, message) in failures.map(|f| (&f.path, f.code, &f.message)) {
        let e = Error::new(code, message.clone()).with_entry(path.clone());
        system::print_error(&format!("{path}: {}", explain(texts, &e)));
    }
    if let Some(e) = outcome.report.stopped_by {
        return Err(e);
    }
    if !outcome.report.failures.is_empty() {
        return Ok(Exit::Failed);
    }
    let Some(name) = package.config.run.as_ref().filter(|_| !arguments.no_run) else {
        return Ok(Exit::Done);
    };
    let started = match &outcome.run {
        Some(file) => start::start(file, &outcome.report.dest).map_err(|e| e.to_string()),
        None => Err(texts.get("notReplaced").to_owned()),
    };
    match started {
        Ok(started) => {
            if let Some(folder) = outcome.temporary {
                started.wait_and_delete(folder);
            }
            Ok(Exit::Done)
        }
        Err(reason) => {
            let problem = texts.fill("notStarted", &[("name", name)]);
            system::print_error(&format!("{problem}: {reason}"));
            Ok(Exit::Failed)
        }
    }
}

/// What is wrong, in the language of the user if possible.
fn explain(texts: &Texts, error: &Error) -> String {
    let key = format!("error_{}", error.code().as_str());
    match texts.find(&key) {
        Some(text) => {
            let entry = error.entry().map(str::to_owned);
            let path = || error.path().map(|path| path.display().to_string());
            let name = entry.or_else(path).unwrap_or_default();
            text.replace("{name}", &name)
        }
        None => error.message().to_owned(),
    }
}
