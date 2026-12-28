//! A description of the program for programs, made from the same definitions that
//! read the command line and write the results.

use babydeer_app::i18n::Texts;
use babydeer_core::ErrorCode;
use clap::ArgAction;
use schemars::{JsonSchema, Schema, generate::SchemaSettings};
use serde::Serialize;

use crate::{
    cli::{self, EXIT_CODES},
    commands::outputs,
    outcome::{Document, Notice, SCHEMA, exit_code},
};

/// The JSON Schema of something the program prints.
pub fn of<T: JsonSchema>() -> Schema {
    SchemaSettings::draft2020_12()
        .for_serialize()
        .with(|s| s.meta_schema = None)
        .into_generator()
        .into_root_schema_for::<T>()
}

/// An overview that is short enough to be read as a whole.
#[derive(Debug, Serialize)]
pub struct Index {
    pub program: &'static str,
    pub version: &'static str,
    pub more: &'static str,
    pub commands: Vec<Summary>,
    /// These work with every command.
    pub common_options: Vec<Argument>,
    pub exit_codes: Vec<ExitCode>,
    /// Codes that can appear in `warnings`.
    pub warning_codes: Vec<&'static str>,
    /// What every command prints with `--json`.
    pub document: Schema,
}

#[derive(Debug, Serialize)]
pub struct Summary {
    pub name: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    pub description: String,
}

#[derive(Debug, Serialize)]
pub struct ExitCode {
    pub code: u8,
    pub meaning: String,
    /// The values of `error.code` that lead to it.
    pub errors: Vec<&'static str>,
}

/// Everything about one command.
#[derive(Debug, Serialize)]
pub struct Description {
    #[serde(flatten)]
    pub summary: Summary,
    pub usage: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub arguments: Vec<Argument>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<Argument>,
    /// Commands of this command, such as `config set`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<Description>,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    pub examples: &'static [&'static str],
    /// `data` in the JSON document.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Schema>,
}

#[derive(Debug, Serialize)]
pub struct Argument {
    /// `--limit`, or for an argument without a name what stands for it in `usage`.
    pub name: String,
    /// Other ways to write it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// What follows it. Absent if nothing does.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    pub description: String,
    /// The only values that are accepted.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,
    /// Whether there can be several.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub repeatable: bool,
}

#[derive(Debug, Serialize)]
pub struct Value {
    pub value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl From<&clap::Arg> for Argument {
    fn from(arg: &clap::Arg) -> Self {
        let takes_value = arg.get_action().takes_values();
        let value = arg.get_value_names().map(|names| names.join(" "));
        let mut aliases: Vec<String> = arg.get_short().iter().map(|c| format!("-{c}")).collect();
        let others = arg.get_visible_aliases().unwrap_or_default();
        aliases.extend(others.iter().map(|name| format!("--{name}")));
        let values = arg.get_possible_values().into_iter().map(|v| Value {
            value: v.get_name().to_owned(),
            description: v.get_help().map(ToString::to_string),
        });
        let defaults = arg.get_default_values().iter().map(|v| v.to_string_lossy());
        let default = defaults.collect::<Vec<_>>().join(",");
        Argument {
            name: match arg.get_long() {
                Some(long) => format!("--{long}"),
                None => value.clone().unwrap_or_default(),
            },
            aliases,
            value: value.filter(|_| takes_value && !arg.is_positional()),
            description: arg.get_help().map(ToString::to_string).unwrap_or_default(),
            values: if takes_value {
                values.collect()
            } else {
                Vec::new()
            },
            default: Some(default).filter(|d| takes_value && !d.is_empty()),
            required: arg.is_required_set(),
            repeatable: matches!(arg.get_action(), ArgAction::Append)
                || arg.get_num_args().is_some_and(|n| n.max_values() > 1),
        }
    }
}

fn summary(command: &clap::Command) -> Summary {
    Summary {
        name: command.get_name().to_owned(),
        aliases: command.get_visible_aliases().map(str::to_owned).collect(),
        description: command
            .get_about()
            .map(ToString::to_string)
            .unwrap_or_default(),
    }
}

fn describe(command: &clap::Command, data: Option<Schema>) -> Description {
    let usage = command.clone().render_usage().to_string();
    let own = || {
        let args = command.get_arguments();
        args.filter(|a| !a.is_global_set() && !a.is_hide_set())
    };
    Description {
        summary: summary(command),
        usage: usage.trim_start_matches("Usage:").trim().to_owned(),
        arguments: own()
            .filter(|a| a.is_positional())
            .map(Argument::from)
            .collect(),
        options: own()
            .filter(|a| !a.is_positional())
            .map(Argument::from)
            .collect(),
        commands: command
            .get_subcommands()
            .map(|c| describe(c, None))
            .collect(),
        examples: cli::examples(command.get_name()),
        data,
    }
}

/// The command line with all details filled in, in English.
fn definition() -> clap::Command {
    let mut cli = cli::command(&Texts::english());
    cli.build();
    cli
}

pub fn index() -> Index {
    let cli = definition();
    let common = cli.get_arguments().filter(|a| a.is_global_set());
    let texts = Texts::english();
    let bug = (exit_code(ErrorCode::Internal), "errors.internal_error");
    let codes = EXIT_CODES.into_iter().chain([bug]);
    Index {
        program: "babydeer",
        version: env!("CARGO_PKG_VERSION"),
        more: "`babydeer schema COMMAND` describes the options of a command and what it prints",
        commands: cli.get_subcommands().map(summary).collect(),
        common_options: common.map(Argument::from).collect(),
        exit_codes: codes
            .map(|(code, key)| ExitCode {
                code,
                meaning: texts.text(key, &[]),
                errors: ErrorCode::ALL
                    .iter()
                    .filter(|e| exit_code(**e) == code)
                    .map(|e| e.as_str())
                    .collect(),
            })
            .collect(),
        warning_codes: Texts::warning_codes(),
        document: of::<Document<'static, serde_json::Value>>(),
    }
}

/// The description of one command, or of all of them without a name.
pub fn commands(only: Option<&str>) -> Result<Vec<Description>, Notice> {
    let cli = definition();
    let mut outputs = outputs();
    let mut describe = |command: &clap::Command| {
        let at = outputs
            .iter()
            .position(|(name, _)| *name == command.get_name());
        describe(command, at.map(|i| outputs.swap_remove(i).1))
    };
    match only {
        None => Ok(cli.get_subcommands().map(describe).collect()),
        Some(name) => match cli.find_subcommand(name) {
            Some(command) => Ok(vec![describe(command)]),
            None => Err(cli::wrong_command(name, &Texts::english())),
        },
    }
}

/// Everything about the program.
#[derive(Debug, Serialize)]
pub struct Everything {
    pub schema: u32,
    #[serde(flatten)]
    pub index: Index,
    pub details: Vec<Description>,
}

pub fn everything() -> Result<Everything, Notice> {
    Ok(Everything {
        schema: SCHEMA,
        index: index(),
        details: commands(None)?,
    })
}
