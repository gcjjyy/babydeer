use std::{io, path::PathBuf};

use babydeer_app::text;
use clap::Args;
use schemars::JsonSchema;
use serde::Serialize;

use super::{Command, archive::look_into, paths};
use crate::{
    env::Env,
    options::OpenOptions,
    outcome::Outcome,
    text::{Align, Table, visible, visible_lines},
    ui::{Style, Ui},
};

#[derive(Debug, Clone, Args)]
pub struct Info {
    /// The archive, or - for standard input
    #[arg(value_name = "ARCHIVE")]
    pub archive: PathBuf,
    #[command(flatten)]
    pub open: OpenOptions,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ArchiveInfo {
    pub archive: String,
    /// Id of the format, e.g. `7z`.
    pub format: String,
    pub format_name: String,
    /// Most frequent first.
    pub methods: Vec<String>,
    /// Whether any file needs a password.
    pub encrypted: bool,
    /// Whether not even the names can be read without the password.
    pub names_encrypted: bool,
    /// Whether files are compressed as one block.
    pub solid: bool,
    /// All parts, if the archive is split.
    pub volumes: Vec<String>,
    /// Encoding of the file names. Absent if they are Unicode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encoding: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// Files and links.
    pub files: u64,
    pub folders: u64,
    /// Size of all files when they are extracted. Absent if the archive does not say it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Size of the archive with all its parts.
    pub packed_size: u64,
    /// Whether `add`, `delete` and `rename` work.
    pub can_edit: bool,
    /// Whether the archive can have a comment.
    pub can_comment: bool,
}

impl Command for Info {
    type Output = ArchiveInfo;

    fn run(&self, env: &Env) -> Outcome<ArchiveInfo> {
        look_into(env, &self.archive, &self.open, |opened, name| {
            let details = &opened.details;
            Ok(ArchiveInfo {
                archive: name,
                format: details.format.clone(),
                format_name: details.format_name.clone(),
                methods: details.methods.clone(),
                encrypted: details.encrypted,
                names_encrypted: details.names_encrypted,
                solid: details.solid,
                volumes: paths(&details.volumes),
                encoding: details.encoding.clone(),
                comment: details.comment.clone(),
                files: details.files,
                folders: details.folders,
                size: details.size,
                packed_size: details.packed_size,
                can_edit: details.can_edit,
                can_comment: details.can_comment,
            })
        })
    }

    fn print(&self, data: &ArchiveInfo, ui: &Ui) -> io::Result<()> {
        let texts = &ui.texts;
        let mut table = Table::new([Align::Left, Align::Left]);
        let mut row = |key: &str, value: String| {
            let label = ui.out.paint(Style::Dim, &texts.text(key, &[]));
            table.row([label, value]);
        };
        row("cli.infoArchive", visible(&data.archive).into_owned());
        // The name says more than the id, such as the version, but not always enough.
        let known = data.format_name.to_lowercase().contains(&data.format);
        row(
            "cli.infoFormat",
            if known {
                data.format_name.clone()
            } else {
                format!("{} ({})", data.format, data.format_name)
            },
        );
        if !data.methods.is_empty() {
            row(
                "cli.infoMethods",
                visible(&data.methods.join(", ")).into_owned(),
            );
        }
        let mut content = ui.files(data.files);
        if data.folders > 0 {
            content = format!("{content}, {}", ui.folders(data.folders));
        }
        row("cli.infoContent", content);
        let size = match data.size {
            Some(size) => ui.sizes(size, Some(data.packed_size)),
            None => text!(
                texts,
                "cli.packed",
                size = text!(texts, "cli.sizeUnknown"),
                packed = texts.size(data.packed_size)
            ),
        };
        row("cli.infoSize", size);
        if data.names_encrypted {
            row("cli.infoEncryption", text!(texts, "cli.encryptedNames"));
        } else if data.encrypted {
            row("cli.infoEncryption", text!(texts, "cli.encryptedFiles"));
        }
        if data.solid {
            row("cli.infoSolid", text!(texts, "common.yes"));
        }
        if data.volumes.len() > 1 {
            row("cli.infoVolumes", texts.number(data.volumes.len() as u64));
        }
        if let Some(encoding) = &data.encoding {
            row("cli.infoEncoding", encoding.clone());
        }
        ui.lines(table.lines())?;
        if let Some(comment) = &data.comment {
            ui.line("")?;
            ui.lines(visible_lines(comment))?;
        }
        Ok(())
    }
}
