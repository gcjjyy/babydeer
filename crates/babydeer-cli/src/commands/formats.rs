use std::io;

use babydeer_app::{i18n::Texts, options::SelfExtractor, text};
use clap::Args;
use schemars::JsonSchema;
use serde::Serialize;

use super::Command;
use crate::{
    env::Env,
    outcome::{Notice, Outcome},
    text::{Align, Table, width, wrap},
    ui::{Style, Ui},
};

#[derive(Debug, Clone, Args)]
pub struct Formats {
    /// Show everything about this format
    #[arg(value_name = "FORMAT")]
    pub format: Option<String>,
    /// Only formats that can be created
    #[arg(long)]
    pub writable: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct FormatList {
    pub formats: Vec<Format>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Format {
    /// For --format and --to.
    pub id: String,
    pub name: String,
    /// The usual one first.
    pub extensions: Vec<String>,
    /// Whether archives can be created.
    pub writable: bool,
    /// What new archives can have. Absent if there are none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub create: Option<Abilities>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Abilities {
    /// For --method, the usual one first.
    pub methods: Vec<Method>,
    /// For --encryption, the usual one first. Empty if there is none.
    pub encryption: Vec<Cipher>,
    pub encrypt_names: bool,
    /// Whether other programs may not accept a password that contains more than English
    /// letters, digits and punctuation.
    pub ascii_passwords: bool,
    pub solid: bool,
    pub volumes: bool,
    /// Whether this build of Baby Deer can make self-extracting programs of them.
    pub self_extracting: bool,
    pub comment: bool,
    pub symlinks: bool,
    /// Whether existing archives can be changed.
    pub edit: bool,
    /// Whether an archive can hold more than one file.
    pub several_files: bool,
    /// For --set.
    pub options: Vec<ExpertOption>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Method {
    pub id: String,
    pub name: String,
    /// Whether --level makes a difference.
    pub levels: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Cipher {
    pub id: String,
    pub name: String,
    /// Easy to break, offered only because old programs know nothing else.
    pub weak: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ExpertOption {
    pub key: String,
    /// What they look like, e.g. `64k-1g` or `zip|pieces`.
    pub values: String,
    /// In English.
    pub description: String,
}

impl Command for Formats {
    type Output = FormatList;

    fn run(&self, env: &Env) -> Outcome<FormatList> {
        let owned = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let engine = env.app.engine();
        let wanted = match &self.format {
            Some(name) => {
                let found = engine.format_by_id(name);
                let found = found.or_else(|| engine.format_by_name(&format!("x.{name}")));
                match found {
                    Some((_, format)) => Some(format.id),
                    None => {
                        let e = format!("there is no format {name:?}");
                        return Outcome::failed(Notice::usage(e));
                    }
                }
            }
            None => None,
        };
        let formats = engine.formats().filter(|f| {
            wanted.is_none_or(|id| f.id == id) && (f.write.is_some() || !self.writable)
        });
        let formats = formats.map(|f| Format {
            id: f.id.to_owned(),
            name: f.name.to_owned(),
            extensions: owned(f.extensions),
            writable: f.write.is_some(),
            create: f.write.map(|w| Abilities {
                methods: w
                    .methods
                    .iter()
                    .map(|m| Method {
                        id: m.id.to_owned(),
                        name: m.name.to_owned(),
                        levels: m.levels,
                    })
                    .collect(),
                encryption: w
                    .encryption
                    .iter()
                    .map(|c| Cipher {
                        id: c.id.to_owned(),
                        name: c.name.to_owned(),
                        weak: c.weak,
                    })
                    .collect(),
                encrypt_names: w.encrypt_names,
                ascii_passwords: w.ascii_passwords,
                solid: w.solid,
                volumes: w.volumes,
                self_extracting: SelfExtractor::is_available(f),
                comment: w.comment,
                symlinks: w.symlinks,
                edit: w.edit,
                several_files: w.multiple_entries,
                options: w
                    .extra
                    .iter()
                    .map(|e| ExpertOption {
                        key: e.key.to_owned(),
                        values: e.values.to_owned(),
                        description: e.description.to_owned(),
                    })
                    .collect(),
            }),
        });
        Outcome::done(FormatList {
            formats: formats.collect(),
        })
    }

    fn print(&self, data: &FormatList, ui: &Ui) -> io::Result<()> {
        let texts = &ui.texts;
        if self.format.is_some() {
            return data.formats.iter().try_for_each(|f| print_one(f, ui));
        }
        let columns = ui.columns().unwrap_or(usize::MAX);
        // The methods need much room and are only interesting for one format.
        let with_methods = columns >= 110;
        let widest = data.formats.iter().map(|f| f.id.len()).max().unwrap_or(0);
        let able = data.formats.iter().map(|f| width(&abilities(f, ui)));
        let able = able.max().unwrap_or(0);
        let room = columns.saturating_sub(widest + able + 4).clamp(8, 24);
        let mut table = Table::new([Align::Left; 4]);
        let mut row = |cells: [String; 4]| {
            let count = if with_methods { 4 } else { 3 };
            table.row(cells.into_iter().take(count));
        };
        let title = |key: &str| ui.out.paint(Style::Dim, &texts.text(key, &[]));
        row([
            title("cli.columnFormat"),
            title("cli.columnExtensions"),
            title("cli.columnAbilities"),
            title("cli.columnMethods"),
        ]);
        for format in &data.formats {
            let methods = format.create.iter().flat_map(|c| &c.methods);
            row([
                ui.out.paint(Style::Bold, &format.id),
                as_fit(&format.extensions, room),
                abilities(format, ui),
                methods.map(|m| m.id.as_str()).collect::<Vec<_>>().join(" "),
            ]);
        }
        ui.lines(table.lines())?;
        if ui.out.terminal && !ui.quiet {
            ui.note(&ui.err.paint(Style::Dim, &text!(texts, "cli.formatsMore")));
        }
        Ok(())
    }
}

/// As many words as there is room for, and how many more there are.
fn as_fit(words: &[String], room: usize) -> String {
    let mut line = String::new();
    for (i, word) in words.iter().enumerate() {
        let left = words.len() - i;
        let more = if left > 1 {
            format!(" +{}", left - 1)
        } else {
            String::new()
        };
        if i > 0 && line.len() + 1 + word.len() + more.len() > room {
            return format!("{line} +{left}");
        }
        if i > 0 {
            line.push(' ');
        }
        line.push_str(word);
    }
    line
}

/// "create, edit", or "open" if that is all.
fn abilities(format: &Format, ui: &Ui) -> String {
    let mut can = Vec::new();
    if let Some(create) = &format.create {
        can.push("cli.canCreate");
        if create.edit {
            can.push("cli.canEdit");
        }
        if !create.encryption.is_empty() {
            can.push("cli.canEncrypt");
        }
        if create.volumes {
            can.push("cli.canSplit");
        }
        if create.self_extracting {
            can.push("cli.canExtractItself");
        }
    } else {
        can.push("cli.canOpen");
    }
    can.iter()
        .map(|key| ui.texts.text(key, &[]))
        .collect::<Vec<_>>()
        .join(", ")
}

fn print_one(format: &Format, ui: &Ui) -> io::Result<()> {
    let texts = &ui.texts;
    let mut table = Table::new([Align::Left; 2]);
    let room = ui.columns().unwrap_or(100).clamp(40, 100);
    let mut row = |key: &str, value: String| {
        for (i, line) in wrap(&value, room - 18).into_iter().enumerate() {
            let label = if i == 0 {
                texts.text(key, &[])
            } else {
                String::new()
            };
            table.row([ui.out.paint(Style::Dim, &label), line]);
        }
    };
    row(
        "cli.columnFormat",
        if format.name == format.id {
            format.id.clone()
        } else {
            format!("{} ({})", format.name, format.id)
        },
    );
    row("cli.columnExtensions", format.extensions.join(", "));
    row("cli.columnAbilities", abilities(format, ui));
    if let Some(create) = &format.create {
        let methods = create.methods.iter().map(|m| {
            let level = if m.levels { "" } else { "*" };
            format!("{}{level}", m.id)
        });
        let methods = methods.collect::<Vec<_>>().join(", ");
        if !methods.is_empty() {
            row("cli.columnMethods", methods);
        }
        if !create.encryption.is_empty() {
            let ciphers = create.encryption.iter().map(|c| {
                let id = &c.id;
                if c.weak {
                    text!(texts, "cli.weakCipher", cipher = id)
                } else {
                    id.clone()
                }
            });
            row("cli.infoEncryption", ciphers.collect::<Vec<_>>().join(", "));
        }
    }
    ui.lines(table.lines())?;
    if format
        .create
        .as_ref()
        .is_some_and(|c| c.methods.iter().any(|m| !m.levels))
    {
        ui.line(&ui.out.paint(Style::Dim, &text!(texts, "cli.withoutLevels")))?;
    }
    for option in format.create.iter().flat_map(|c| &c.options) {
        ui.line(&format!("--set {}={}", option.key, option.values))?;
        let lines = wrap(&explanation(option, texts), room - 6);
        ui.lines(lines.iter().map(|line| format!("      {line}")))?;
    }
    Ok(())
}

/// The format has only the English one, but that knows its peculiarities.
fn explanation(option: &ExpertOption, texts: &Texts) -> String {
    let name = format!("formats.{}", option.key);
    let hint = format!("{name}Hint");
    if texts.language().code == "en" || !texts.has(&name) || !texts.has(&hint) {
        return option.description.clone();
    }
    format!("{}: {}", texts.text(&name, &[]), texts.text(&hint, &[]))
}
