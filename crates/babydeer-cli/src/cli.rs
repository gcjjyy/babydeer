//! The command line as a whole: options every command has, the text of `--help`
//! and what is said about mistakes.

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};

#[cfg(test)]
use std::collections::BTreeMap;

use babydeer_app::{i18n::Texts, text};
use babydeer_core::{Error, ErrorCode};
use clap::{
    ArgAction, Args, CommandFactory, Parser,
    error::{ContextKind, ContextValue, ErrorKind},
};

use crate::{
    commands::Commands,
    outcome::{Notice, exit_code},
    text::visible,
    ui::When,
};

/// Free archiver for ZIP, 7z, EGG, ALZ, RAR, TAR and many other formats
#[derive(Debug, Parser)]
#[command(
    name = "babydeer",
    version,
    disable_help_flag = true,
    disable_help_subcommand = true,
    disable_version_flag = true,
    arg_required_else_help = true,
    max_term_width = 100
)]
pub struct Cli {
    #[command(flatten)]
    pub global: Global,
    /// Print the version
    #[arg(short = 'V', long, action = ArgAction::Version, help_heading = COMMON)]
    version: Option<bool>,
    #[command(subcommand)]
    pub command: Commands,
}

/// Options of every command.
#[derive(Debug, Clone, Args)]
#[command(next_help_heading = COMMON)]
pub struct Global {
    /// Print one JSON document instead of text
    #[arg(long, global = true)]
    pub json: bool,
    /// Show progress; with --json as one JSON object per line on standard error
    #[arg(long, global = true, value_name = "WHEN", default_value = "auto")]
    pub progress: When,
    /// Print only errors
    #[arg(short, long, global = true)]
    pub quiet: bool,
    /// Never ask, fail instead. Default when standard input is not a terminal
    #[arg(long, global = true)]
    pub no_input: bool,
    /// Answer yes when a command wants to be sure
    #[arg(short, long, global = true)]
    pub yes: bool,
    /// Change to this folder first
    #[arg(short = 'C', long, global = true, value_name = "DIR")]
    pub directory: Option<PathBuf>,
    /// Number of threads, 0 = automatic
    #[arg(short, long, global = true, value_name = "N")]
    pub threads: Option<usize>,
    /// Language of messages, e.g. ko. JSON is always in English
    #[arg(long, global = true, value_name = "CODE")]
    pub lang: Option<String>,
    /// Use colours
    #[arg(long, global = true, value_name = "WHEN", default_value = "auto")]
    pub color: When,
    /// Explain the options; -h says less than --help
    #[arg(short, long, global = true, action = ArgAction::Help)]
    help: Option<bool>,
}

/// Heading of the options every command has.
const COMMON: &str = "Common options";

/// Short options that take a value, for `-o:DIR`.
const WITH_VALUE: &[char] = &['o', 'x', 'l', 'm', 'v', 'f', 'a', 'c', 'C', 't'];

/// Options that take a value and may stand before the command.
const GLOBAL_WITH_VALUE: &[&str] = &[
    "-C",
    "--directory",
    "-t",
    "--threads",
    "--lang",
    "--progress",
    "--color",
];

/// Accept some habits from other programs: `-o:DIR`, and `e` for extracting
/// without folders.
pub fn translate_habits(args: Vec<OsString>) -> Result<Vec<OsString>, Notice> {
    let mut out: Vec<OsString> = Vec::with_capacity(args.len() + 1);
    let mut args = args.into_iter();
    let mut command_seen = false;
    let mut value_follows = false;
    while let Some(arg) = args.next() {
        let Some(text) = arg.to_str().map(str::to_owned) else {
            value_follows = false;
            out.push(arg);
            continue;
        };
        if text == "--" {
            out.push(arg);
            out.extend(args);
            break;
        }
        if std::mem::take(&mut value_follows) {
            out.push(arg);
            continue;
        }
        if !text.starts_with('-') || text == "-" {
            if !command_seen && text == "e" {
                out.extend(["extract".into(), "--flat".into()]);
            } else {
                out.push(arg);
            }
            command_seen = true;
            continue;
        }
        if !command_seen {
            value_follows = GLOBAL_WITH_VALUE.contains(&text.as_str());
        }
        let mut chars = text.chars();
        chars.next();
        match (chars.next(), chars.next()) {
            // The colon may belong to the password or not, and a wrong guess
            // locks the archive with a password nobody knows.
            (Some('p'), Some(':')) => {
                return Err(Notice::usage(
                    "write -p TEXT; it is unclear whether the colon in -p:TEXT belongs to the \
                     password",
                ));
            }
            (Some(letter), Some(':')) if WITH_VALUE.contains(&letter) => {
                out.push(format!("-{letter}={}", chars.as_str()).into());
            }
            _ => out.push(arg),
        }
    }
    Ok(out)
}

/// The full name of the command, or nothing if there is none.
pub fn command_name(args: &[OsString]) -> String {
    let mut args = args.iter().map(|a| a.to_str().unwrap_or_default());
    while let Some(arg) = args.next() {
        if GLOBAL_WITH_VALUE.contains(&arg) {
            args.next();
        } else if !arg.starts_with('-') {
            let known = Cli::command();
            let found = known.find_subcommand(if arg == "e" { "extract" } else { arg });
            return found.map(|c| c.get_name().to_owned()).unwrap_or_default();
        }
    }
    String::new()
}

/// The value of an option that has to be known before the others can be read.
pub fn early_value(args: &[OsString], name: &str) -> Option<String> {
    let before_end = args
        .iter()
        .map_while(|a| Some(a.to_str().unwrap_or_default()).filter(|a| *a != "--"));
    let args: Vec<&str> = before_end.collect();
    let at = args.iter().position(|a| {
        a.strip_prefix(name)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('='))
    })?;
    match args[at].split_once('=') {
        Some((_, value)) => Some(value.to_owned()),
        None => Some(args.get(at + 1).copied().unwrap_or_default().to_owned()),
    }
}

/// Typical calls, most important first.
pub fn examples(command: &str) -> &'static [&'static str] {
    match command {
        "" => &[
            "babydeer extract photos.zip",
            "babydeer list photos.zip",
            "babydeer create photos.zip photos/",
            "babydeer help create",
        ],
        "extract" => &[
            "babydeer extract photos.zip",
            "babydeer extract photos.zip 2024/ '*.jpg' -o out",
            "babydeer extract --each *.alz *.egg -o out --on-conflict skip",
        ],
        "list" => &[
            "babydeer list photos.zip",
            "babydeer list photos.zip --tree --depth 2",
            "babydeer list photos.zip '*.jpg' --sort size --limit 10",
        ],
        "info" => &["babydeer info photos.zip"],
        "test" => &["babydeer test *.zip"],
        "cat" => &[
            "babydeer cat source.zip README.md",
            "babydeer cat logs.7z server.log --lines 1:50",
        ],
        "search" => &[
            "babydeer search source.zip TODO --only '*.rs'",
            "babydeer search source.zip -e 'fn \\w+' --context 2",
        ],
        "create" => &[
            "babydeer create photos.zip photos/",
            "babydeer create backup.7z src docs -l 9 -x '*.log' --ask-password --encrypt-names",
            "babydeer create share.egg video.mp4 -v 25M",
            "babydeer create --each -f zip */ -o out",
        ],
        "add" => &["babydeer add photos.zip new.jpg --to 2024"],
        "delete" => &["babydeer delete photos.zip '*.tmp' old/"],
        "rename" => &[
            "babydeer rename photos.zip a.jpg b.jpg",
            "babydeer rename photos.zip a.jpg 2024/",
        ],
        "mkdir" => &["babydeer mkdir photos.zip 2024/summer"],
        "comment" => &[
            "babydeer comment photos.zip",
            "babydeer comment photos.zip 'Summer 2024'",
        ],
        "convert" => &[
            "babydeer convert old.alz -o new.zip",
            "babydeer convert *.egg --to 7z -o out",
            "babydeer convert big.zip -v 100M -o parts/",
            "babydeer convert secret.zip -o open.zip --new-password ''",
        ],
        "repair" => &["babydeer repair damaged.zip"],
        "hash" => &[
            "babydeer hash photos.zip -a sha256,md5",
            "babydeer hash photos.zip --entries",
            "babydeer hash --check SHA256SUMS",
        ],
        "formats" => &["babydeer formats --writable", "babydeer formats 7z"],
        "setup" => &["babydeer setup", "babydeer setup --defaults"],
        "config" => &[
            "babydeer config",
            "babydeer config set extract.conflicts rename",
        ],
        "password" => &["babydeer password add work"],
        "completions" => {
            &["babydeer completions bash > ~/.local/share/bash-completion/completions/babydeer"]
        }
        _ => &[],
    }
}

/// Exit codes with an example of an error each.
pub const EXIT_CODES: [(u8, &str); 11] = [
    (0, "cli.exitDone"),
    (1, "cli.exitPartial"),
    (2, "cli.exitUsage"),
    (3, "cli.exitNotFound"),
    (4, "cli.exitUnsupported"),
    (5, "cli.exitDamaged"),
    (6, "cli.exitPassword"),
    (7, "cli.exitExists"),
    (8, "cli.exitIo"),
    (9, "cli.exitUnsafe"),
    (130, "cli.exitCancelled"),
];

/// The command line with help in the language of the user.
pub fn command(texts: &Texts) -> clap::Command {
    let mut cli = Cli::command();
    let decorate = |name: &str, command: clap::Command| {
        let examples = examples(name);
        if examples.is_empty() {
            return command;
        }
        let mut after = text!(texts, "cli.examples");
        for example in examples {
            after.push_str("\n  ");
            after.push_str(example);
        }
        command.after_help(after)
    };
    cli = cli.mut_subcommands(|c| {
        let name = c.get_name().to_owned();
        decorate(&name, c)
    });
    cli = decorate("", cli);
    let mut after = cli
        .get_after_help()
        .map(ToString::to_string)
        .unwrap_or_default();
    after.push_str("\n\n");
    after.push_str(&text!(texts, "cli.exitCodes"));
    for (code, key) in EXIT_CODES {
        after.push_str(&format!("\n  {code:>3}  {}", texts.text(key, &[])));
    }
    cli = cli.after_long_help(after);
    if texts.language().code != "en" {
        cli = translate(cli, texts);
    }
    cli
}

/// Replace the English texts, which come from the comments in the code, by
/// those of the namespace `help`: `<command>`, `<command>.<option>` and
/// `<command>.<option>.<value>`, or with `any` instead of the command.
fn translate(cli: clap::Command, texts: &Texts) -> clap::Command {
    let cli = cli.mut_args(|a| translate_arg(a, "babydeer", texts));
    let cli = translate_command(cli, "babydeer", texts);
    cli.mut_subcommands(|c| {
        let name = c.get_name().to_owned();
        let c = c.mut_args(|a| translate_arg(a, &name, texts));
        translate_command(c, &name, texts).mut_subcommands(|sub| {
            let name = format!("{name}-{}", sub.get_name());
            let sub = sub.mut_args(|a| translate_arg(a, &name, texts));
            translate_command(sub, &name, texts)
        })
    })
}

fn help_text(texts: &Texts, key: &str) -> Option<String> {
    let key = format!("help.{key}");
    texts.has(&key).then(|| texts.text(&key, &[]))
}

fn translate_command(command: clap::Command, name: &str, texts: &Texts) -> clap::Command {
    let command = match help_text(texts, name) {
        Some(text) => command.about(text),
        None => command,
    };
    let usage = text!(texts, "cli.usage");
    command
        .subcommand_help_heading(text!(texts, "cli.commands"))
        .help_template(format!(
            "{{about-with-newline}}\n{usage} {{usage}}\n\n{{all-args}}{{after-help}}"
        ))
}

fn translate_arg(arg: clap::Arg, command: &str, texts: &Texts) -> clap::Arg {
    let id = arg.get_id().to_string();
    let keys = [format!("{command}.{id}"), format!("any.{id}")];
    let find = |suffix: &str| {
        keys.iter()
            .find_map(|k| help_text(texts, &format!("{k}{suffix}")))
    };
    let heading = match arg.get_help_heading() {
        Some(COMMON) => "cli.headingCommon",
        Some("Password") => "cli.headingPassword",
        Some("Compression") => "cli.headingCompression",
        Some("Files") => "cli.headingFiles",
        _ if arg.is_positional() => "cli.headingArguments",
        _ => "cli.headingOptions",
    };
    let mut arg = arg.help_heading(text!(texts, heading));
    let Some(help) = find("") else {
        return arg;
    };
    // The names of the values stay, but clap has no way to change what is said
    // about them.
    let values = arg.get_possible_values();
    let described = values.iter().filter(|v| v.get_help().is_some());
    let mut long = help.clone();
    for value in described {
        let name = value.get_name();
        let text = find(&format!(".{name}")).unwrap_or_default();
        long.push_str(&format!("\n- {name}: {text}"));
    }
    if long != help {
        arg = arg.hide_possible_values(true).long_help(long);
    }
    arg.help(help)
}

/// Everything there is to say about the commands, in English, under the keys that
/// [`translate`] looks for. `any` stands for all commands where a text is the usual one.
#[cfg(test)]
fn english_help() -> BTreeMap<String, String> {
    let shown = |text: Option<&clap::builder::StyledStr>| text.map(ToString::to_string);
    let mut commands = BTreeMap::new();
    // Option → text → commands
    let mut options: BTreeMap<String, BTreeMap<String, Vec<String>>> = BTreeMap::new();
    let mut read = |command: &clap::Command, name: &str| {
        commands.insert(
            name.to_owned(),
            shown(command.get_about()).unwrap_or_default(),
        );
        for arg in command.get_arguments() {
            let id = arg.get_id();
            let values = arg.get_possible_values();
            let values = values
                .iter()
                .map(|v| (format!("{id}.{}", v.get_name()), shown(v.get_help())));
            for (key, text) in values.chain([(id.to_string(), shown(arg.get_help()))]) {
                let users = options.entry(key).or_default();
                let users = users.entry(text.unwrap_or_default()).or_default();
                users.push(name.to_owned());
            }
        }
    };
    let cli = Cli::command();
    read(&cli, "babydeer");
    for command in cli.get_subcommands() {
        read(command, command.get_name());
        for sub in command.get_subcommands() {
            read(sub, &format!("{}-{}", command.get_name(), sub.get_name()));
        }
    }
    let mut texts = commands;
    for (key, mut versions) in options {
        versions.remove("");
        let usual = versions
            .iter()
            .max_by_key(|(_, users)| users.len())
            .map(|(text, _)| text.clone());
        for (text, users) in versions {
            if Some(&text) == usual.as_ref() {
                texts.insert(format!("any.{key}"), text);
                continue;
            }
            for user in users {
                texts.insert(format!("{user}.{key}"), text.clone());
            }
        }
    }
    texts
}

/// Help for one command, or without a name for the program.
pub fn help(texts: &Texts, name: Option<&str>, columns: usize) -> Result<String, Notice> {
    let mut cli = command(texts).term_width(columns);
    cli.build();
    let Some(name) = name else {
        return Ok(cli.render_long_help().to_string());
    };
    let found = cli.find_subcommand_mut(name);
    let found = found.ok_or_else(|| wrong_command(name, texts))?;
    Ok(found.render_long_help().to_string())
}

/// The page `man babydeer` or `man babydeer-extract` shows.
pub fn manual(texts: &Texts, name: Option<&str>) -> Result<String, Notice> {
    let mut cli = command(texts);
    cli.build();
    let page = match name {
        None => cli,
        Some(name) => {
            let found = cli.find_subcommand(name).cloned();
            let found = found.ok_or_else(|| wrong_command(name, texts))?;
            let full_name = format!("babydeer-{}", found.get_name());
            found.name(full_name)
        }
    };
    let mut roff = Vec::new();
    let written = clap_mangen::Man::new(page).render(&mut roff);
    written.map_err(Error::from)?;
    Ok(String::from_utf8_lossy(&roff).into_owned())
}

/// Help for everything at once.
pub fn help_all(texts: &Texts, columns: usize) -> String {
    let mut cli = command(texts).term_width(columns);
    cli.build();
    let mut all = cli.render_long_help().to_string();
    let names: Vec<String> = cli
        .get_subcommands()
        .map(|c| c.get_name().to_owned())
        .collect();
    for name in names {
        // The options all commands have were explained once.
        let hide = |arg: clap::Arg| {
            let hidden = arg.is_global_set();
            arg.hide(hidden)
        };
        let Some(found) = cli.find_subcommand_mut(&name) else {
            continue;
        };
        let mut found = found.clone().mut_args(hide);
        all.push_str(&format!(
            "\n\n{}\nbabydeer {name}\n\n",
            "-".repeat(columns.min(80))
        ));
        all.push_str(&found.render_long_help().to_string());
    }
    all
}

/// What is wrong with the options, for a program or in the language of a person.
/// Most English texts are written by clap, which knows best.
pub fn usage_notice(error: &clap::Error, texts: &Texts) -> Notice {
    if error.kind() == ErrorKind::MissingSubcommand {
        let hint = text!(texts, "cli.seeHelp");
        return translated(text!(texts, "cli.missingCommand"), hint);
    }
    if let Some(name) = context(error, ContextKind::InvalidSubcommand) {
        return wrong_command(&name, texts);
    }
    let english = || {
        let text = error.render().to_string();
        let text = text.strip_prefix("error: ").unwrap_or(&text);
        let mut paragraphs = text.split("\n\n");
        let message = paragraphs.next().unwrap_or_default();
        let message = message.split_whitespace().collect::<Vec<_>>().join(" ");
        let meant = [ContextKind::SuggestedArg, ContextKind::SuggestedValue];
        let meant = meant.into_iter().find_map(|kind| context(error, kind));
        let meant = meant.map(|name| text!(texts, "cli.didYouMean", name = name));
        let tips = text
            .lines()
            .map(str::trim)
            .filter_map(|l| l.strip_prefix("tip: "))
            .filter(|t| !t.starts_with("a similar "))
            .map(|t| format!("{t}."));
        let usage = text.lines().find_map(|l| l.strip_prefix("Usage: "));
        let usage = usage.map(|u| format!("Usage: {u}"));
        let hint: Vec<String> = meant.into_iter().chain(tips).chain(usage).collect();
        (message, hint.join(" "))
    };
    let (message, hint) = if texts.language().code == "en" {
        english()
    } else {
        explain(error, texts)
    };
    translated(message, hint)
}

/// In the language the texts were taken from.
fn translated(message: String, hint: String) -> Notice {
    Notice {
        hint: Some(hint).filter(|h| !h.is_empty()),
        translated: true,
        ..Notice::usage(message)
    }
}

fn context(error: &clap::Error, kind: ContextKind) -> Option<String> {
    match error.get(kind)? {
        ContextValue::String(text) => Some(text.clone()),
        ContextValue::Strings(texts) => Some(texts.join(", ")),
        ContextValue::StyledStr(text) => Some(text.to_string()),
        ContextValue::StyledStrs(texts) => Some(
            texts
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(" "),
        ),
        ContextValue::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

pub fn wrong_command(given: &str, texts: &Texts) -> Notice {
    let name = &*visible(given);
    if fs::symlink_metadata(Path::new(given)).is_ok() {
        // `babydeer photos.zip` leaves open what is wanted.
        return translated(
            text!(texts, "cli.fileNoCommand", name = name),
            text!(texts, "cli.fileNoCommandHint", name = name),
        );
    }
    let cli = Cli::command();
    let hint = match most_similar(cli.get_subcommands().map(|c| c.get_name()), given) {
        Some(name) => text!(texts, "cli.didYouMean", name = format!("babydeer {name}")),
        None => text!(texts, "cli.seeHelp"),
    };
    translated(text!(texts, "cli.wrongCommand", name = name), hint)
}

/// What somebody meant who wrote something that does not exist.
pub fn most_similar<'a>(known: impl Iterator<Item = &'a str>, given: &str) -> Option<&'a str> {
    let similar = known.map(|k| (strsim::jaro_winkler(k, given), k));
    let best = similar.max_by(|a, b| a.0.total_cmp(&b.0));
    best.filter(|(score, _)| *score > 0.75)
        .map(|(_, name)| name)
}

/// The most frequent mistakes in the language of the user.
fn explain(error: &clap::Error, texts: &Texts) -> (String, String) {
    let get = |kind| context(error, kind).unwrap_or_default();
    let arg = get(ContextKind::InvalidArg);
    let value = get(ContextKind::InvalidValue);
    let message = match error.kind() {
        ErrorKind::UnknownArgument => text!(texts, "cli.wrongOption", name = arg),
        ErrorKind::InvalidValue if value.is_empty() => {
            text!(texts, "cli.missingValue", name = arg)
        }
        ErrorKind::InvalidValue | ErrorKind::ValueValidation => {
            text!(texts, "cli.wrongValue", name = arg, value = value)
        }
        ErrorKind::MissingRequiredArgument => text!(texts, "cli.missingArgument", name = arg),
        ErrorKind::ArgumentConflict => {
            let other = get(ContextKind::PriorArg);
            text!(texts, "cli.conflictingOptions", name = arg, other = other)
        }
        _ => text!(texts, "cli.wrongUsage", name = arg),
    };
    let suggested = [ContextKind::SuggestedArg, ContextKind::SuggestedValue];
    let suggested = suggested.into_iter().find_map(|kind| context(error, kind));
    let valid = context(error, ContextKind::ValidValue).filter(|v| !v.is_empty());
    let mut hints = Vec::new();
    if let Some(name) = suggested {
        hints.push(text!(texts, "cli.didYouMean", name = name));
    } else if let Some(values) = valid {
        hints.push(text!(texts, "cli.possibleValues", values = values));
    }
    if let Some(usage) = context(error, ContextKind::Usage) {
        let usage = usage.trim_start_matches("Usage:").trim().to_owned();
        hints.push(format!("{} {usage}", text!(texts, "cli.usage")));
    }
    (message, hints.join(" "))
}

/// Exit code for wrong usage.
pub fn usage_code() -> u8 {
    exit_code(ErrorCode::InvalidArgument)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The English texts are written in the code. The copy in `locales/en` is there for
    /// translators, and tells which texts the other languages need.
    #[test]
    fn the_texts_for_translators_are_up_to_date() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../locales/en/help.json");
        let copy = fs::read_to_string(&path).unwrap_or_default();
        let new = serde_json::to_string_pretty(&english_help()).unwrap() + "\n";
        if std::env::var_os("UPDATE_HELP").is_some() {
            fs::write(&path, &new).unwrap();
        } else {
            assert!(
                copy == new,
                "run `UPDATE_HELP=1 cargo test -p babydeer-cli` and translate what is new"
            );
        }
    }

    #[test]
    fn the_command_line_is_sound_in_every_language() {
        for language in babydeer_app::i18n::available() {
            command(&Texts::new(language)).debug_assert();
        }
    }
}
