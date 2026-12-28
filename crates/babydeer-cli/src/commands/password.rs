use std::io;

use babydeer_app::text;
use babydeer_core::{Error, ErrorCode};
use clap::{Args, Subcommand};
use schemars::JsonSchema;
use serde::Serialize;

use super::Command;
use crate::{
    env::Env,
    options::PasswordOptions,
    outcome::{Notice, Outcome},
    text::visible,
    ui::Ui,
};

#[derive(Debug, Clone, Args)]
pub struct PasswordCommand {
    #[command(subcommand)]
    pub action: Option<PasswordAction>,
}

#[derive(Debug, Clone, Subcommand)]
pub enum PasswordAction {
    /// Show the names of the saved passwords. This is the default
    List,
    /// Save a password in the credential store of the system
    #[command(visible_alias = "set")]
    Add {
        /// Name for the saved password. An existing one of this name is replaced
        name: String,
        #[command(flatten)]
        password: PasswordOptions,
    },
    /// Forget a saved password
    #[command(visible_alias = "rm", alias = "delete")]
    Remove { name: String },
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct SavedPasswords {
    /// Names of all saved passwords. The passwords themselves are never shown.
    pub names: Vec<String>,
}

impl PasswordCommand {
    fn action(&self) -> &PasswordAction {
        self.action.as_ref().unwrap_or(&PasswordAction::List)
    }
}

impl Command for PasswordCommand {
    type Output = SavedPasswords;

    fn run(&self, env: &Env) -> Outcome<SavedPasswords> {
        let vault = env.app.vault();
        let work = || {
            match self.action() {
                PasswordAction::List => {}
                PasswordAction::Add { name, password } => {
                    let password = match password.read(env)? {
                        Some(password) => password,
                        None => env.ask_new_password()?,
                    };
                    vault.set(name, &password)?;
                }
                PasswordAction::Remove { name } => {
                    if !vault.remove(name)? {
                        let e = format!("there is no saved password called {name:?}");
                        return Err(Error::new(ErrorCode::NotFound, e).into());
                    }
                }
            }
            Ok::<_, Notice>(SavedPasswords {
                names: vault.names()?,
            })
        };
        // The usual advice is about formats of archives.
        work().map_err(Notice::without_advice).into()
    }

    fn print(&self, data: &SavedPasswords, ui: &Ui) -> io::Result<()> {
        let texts = &ui.texts;
        match self.action() {
            PasswordAction::List if data.names.is_empty() => {
                if !ui.quiet {
                    ui.note(&text!(texts, "cli.noPasswords"));
                }
                Ok(())
            }
            PasswordAction::List => ui.lines(data.names.iter().map(|n| visible(n).into_owned())),
            PasswordAction::Add { name, .. } => {
                ui.done(&text!(texts, "cli.passwordSaved", name = &*visible(name)))
            }
            PasswordAction::Remove { name } => {
                ui.done(&text!(texts, "cli.passwordRemoved", name = &*visible(name)))
            }
        }
    }
}
