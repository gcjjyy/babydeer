use std::{collections::BTreeMap, io};

use babydeer_app::{settings::Settings, text};
use clap::{Args, Subcommand};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use super::Command;
use crate::{
    cli::most_similar,
    env::Env,
    outcome::{Notice, Outcome},
    text::{Align, Table, visible},
    ui::{Style, Ui},
};

#[derive(Debug, Clone, Args)]
pub struct Config {
    #[command(subcommand)]
    pub action: Option<ConfigAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum ConfigAction {
    /// Show all settings. This is the default
    List,
    /// Show one setting
    Get { key: String },
    /// Change a setting
    Set {
        key: String,
        /// yes, no, a number, a size, a name, or several separated by commas
        #[arg(allow_hyphen_values = true)]
        value: String,
    },
    /// Go back to the default of a setting
    Unset { key: String },
    /// Show the path of the file with the settings
    Path,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ConfigResult {
    /// The file with the settings. It may not exist yet.
    pub path: String,
    /// The settings that were asked for or changed, with their present values.
    pub settings: BTreeMap<String, Value>,
}

impl Config {
    fn action(&self) -> &ConfigAction {
        self.action.as_ref().unwrap_or(&ConfigAction::List)
    }
}

impl Command for Config {
    type Output = ConfigResult;

    fn run(&self, env: &Env) -> Outcome<ConfigResult> {
        let (settings, problems) = env.app.settings();
        let work = || {
            let file = env.app.settings_file()?;
            if let ConfigAction::Get { key }
            | ConfigAction::Set { key, .. }
            | ConfigAction::Unset { key } = self.action()
            {
                check_key(&settings, key)?;
            }
            let one = |key: &str| -> Result<_, Notice> {
                // As it is now, in the usual spelling.
                let value = env.app.settings().0.get(key)?;
                Ok(BTreeMap::from([(key.to_owned(), value)]))
            };
            let settings = match self.action() {
                ConfigAction::List => settings.to_map(),
                ConfigAction::Get { key } => one(key)?,
                ConfigAction::Set { key, value } => {
                    let mut new = settings.clone();
                    new.set(key, value)?;
                    env.app.save_settings(&settings, &new)?;
                    one(key)?
                }
                ConfigAction::Unset { key } => {
                    file.unset(key)?;
                    one(key)?
                }
                ConfigAction::Path => BTreeMap::new(),
            };
            Ok::<_, Notice>(ConfigResult {
                path: file.path().display().to_string(),
                settings,
            })
        };
        Outcome::from(work()).with_warnings(problems.iter().map(Notice::of_file))
    }

    fn print(&self, data: &ConfigResult, ui: &Ui) -> io::Result<()> {
        let one = || data.settings.values().next().map(shown).unwrap_or_default();
        match self.action() {
            ConfigAction::List => {
                let mut table = Table::new([Align::Left; 2]);
                for (key, value) in &data.settings {
                    let shown = shown(value);
                    let dim = value.is_null();
                    table.row([
                        key.clone(),
                        if dim {
                            ui.out.paint(Style::Dim, &shown)
                        } else {
                            shown
                        },
                    ]);
                }
                ui.lines(table.lines())
            }
            ConfigAction::Get { .. } => ui.line(&one()),
            ConfigAction::Set { key, .. } => ui.done(&format!("{key} = {}", one())),
            ConfigAction::Unset { key } => {
                let note = text!(ui.texts, "cli.isDefault");
                ui.done(&format!("{key} = {} ({note})", one()))
            }
            ConfigAction::Path => ui.line(&visible(&data.path)),
        }
    }
}

fn check_key(settings: &Settings, key: &str) -> Result<(), Notice> {
    if settings.get(key).is_ok() {
        return Ok(());
    }
    let mut message = format!("there is no setting {key:?}");
    let all = settings.to_map();
    if let Some(meant) = most_similar(all.keys().map(String::as_str), key) {
        message.push_str(&format!("; did you mean {meant:?}?"));
    }
    Err(Notice::usage(message))
}

/// A value in the way `config set` accepts it.
fn shown(value: &Value) -> String {
    match value {
        Value::Null => "auto".to_owned(),
        Value::Bool(true) => "yes".to_owned(),
        Value::Bool(false) => "no".to_owned(),
        Value::String(text) => visible(text).into_owned(),
        Value::Array(items) if items.iter().all(Value::is_string) => {
            items.iter().map(shown).collect::<Vec<_>>().join(",")
        }
        Value::Object(map) if map.is_empty() => "auto".to_owned(),
        Value::Object(map) => match map.get("path").or(map.get("kind")) {
            // A place for files, which is a name or a path.
            Some(place) => shown(place),
            None => {
                let pairs = map
                    .iter()
                    .map(|(k, v)| format!("{}={}", visible(k), shown(v)));
                pairs.collect::<Vec<_>>().join(",")
            }
        },
        other => other.to_string(),
    }
}
