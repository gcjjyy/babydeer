use std::{
    io,
    path::{Path, PathBuf},
};

use babydeer_app::{
    Filter,
    jobs::{ConvertRequest, Converted, Recompress, Target},
    options::{CreateOptions, DEFAULT_LEVEL},
    text,
};
use clap::Args;
use schemars::JsonSchema;
use serde::Serialize;

use super::{
    Command, about_new_archive,
    create::{ArchiveOptions, deleting_too_early, to_stdout},
    finish, input_paths, paths, weak_encryption,
};
use crate::{
    env::{Env, Input, is_dash},
    options::{CompressionOptions, NewPasswordOptions, OnExisting, OpenOptions, SfxOptions, Size},
    outcome::{Notice, Outcome, first},
    text::{short_path, visible},
    ui::Ui,
};

#[derive(Debug, Clone, Args)]
pub struct Convert {
    /// The archives to repack, or - for standard input
    #[arg(value_name = "ARCHIVE", required = true)]
    pub archives: Vec<PathBuf>,
    /// The new archive, or a folder for the new archives; - for standard output
    #[arg(short, long, value_name = "PATH")]
    pub output: Option<PathBuf>,
    /// The new format; otherwise the name given with -o says it, or it stays the same
    #[arg(
        long,
        value_name = "FORMAT",
        visible_alias = "format",
        short_alias = 'f'
    )]
    pub to: Option<String>,
    /// What to do if the new archive already exists
    #[arg(long, value_name = "WHAT")]
    pub on_conflict: Option<OnExisting>,
    /// Only take over what matches this pattern. Can be repeated
    #[arg(long, value_name = "PATTERN")]
    pub include: Vec<String>,
    /// Leave out what matches this pattern. Can be repeated
    #[arg(short = 'x', long, value_name = "PATTERN")]
    pub exclude: Vec<String>,
    /// Test the new archive afterwards
    #[arg(long)]
    pub test: bool,
    /// Move the original to the trash after the new archive was tested
    #[arg(long)]
    pub delete_source: bool,
    #[command(flatten)]
    pub compression: CompressionOptions,
    #[command(flatten)]
    pub archive: ArchiveOptions,
    #[command(flatten)]
    pub sfx: SfxOptions,
    #[command(flatten)]
    pub open: OpenOptions,
    #[command(flatten)]
    pub new_password: NewPasswordOptions,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ConvertResult {
    pub files: u64,
    pub bytes: u64,
    pub archives: Vec<ConvertedArchive>,
}

#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct ConvertedArchive {
    /// The original.
    pub archive: String,
    pub converted: bool,
    /// Formats before and after.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub from: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub format: String,
    pub files: u64,
    pub folders: u64,
    /// Size of the files in it.
    pub bytes: u64,
    /// Size of the archive before and after.
    pub packed_size_before: u64,
    pub packed_size: u64,
    pub encrypted: bool,
    pub tested: bool,
    /// The original is in the trash now.
    pub trashed: bool,
    /// Why there is no new archive.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Notice>,
    /// Number of files the new archive consists of: more than one if it is split.
    pub output_count: usize,
    /// The first 100 of them.
    #[serde(serialize_with = "first")]
    #[schemars(with = "Vec<String>")]
    pub outputs: Vec<String>,
}

impl Convert {
    /// Tell whether a name given with -o is the new archive or a folder.
    fn target(&self, env: &Env) -> Target {
        let Some(output) = &self.output else {
            return Target::Beside;
        };
        let text = output.to_string_lossy();
        let folder = text.ends_with(['/', std::path::MAIN_SEPARATOR]) || output.is_dir();
        let engine = env.app.engine();
        let is_program = self.sfx.check_name(output).is_ok();
        let named = || match self.sfx.sfx {
            true => is_program,
            false => engine.writable_format(output, None).is_ok(),
        };
        if self.archives.len() > 1 || folder || (self.to.is_some() && !named()) {
            Target::Folder(output.clone())
        } else {
            Target::File(output.clone())
        }
    }

    fn request(&self, env: &Env) -> Result<(ConvertRequest, Vec<Input>), Notice> {
        if self.output.as_deref().is_some_and(is_dash) {
            return Err(Notice::usage(
                "an archive cannot be written into a JSON document",
            ));
        }
        let mut target = self.target(env);
        if self.output.is_none() && self.archives.iter().any(|a| is_dash(a)) {
            target = Target::Folder(PathBuf::from("."));
        }
        if let Target::File(file) = &target {
            self.sfx.check_name(file)?;
        }
        let format = match (&self.to, &target) {
            (Some(format), _) => env.app.format(format)?.id.to_owned(),
            // As it is, if the program can read it.
            (None, _) if self.sfx.sfx => String::new(),
            (None, Target::File(file)) => {
                let (_, format) = env.app.engine().writable_format(file, None)?;
                format.id.to_owned()
            }
            _ => String::new(),
        };
        let password = self.new_password.read(env)?;
        let compression = &self.compression;
        let inputs = env.inputs(&self.archives)?;
        let request = ConvertRequest {
            archives: input_paths(&inputs),
            access: self.open.access(env)?,
            filter: Filter {
                include: self.include.clone(),
                exclude: self.exclude.clone(),
                ..Filter::default()
            },
            target,
            options: CreateOptions {
                format,
                level: compression.level.unwrap_or(DEFAULT_LEVEL),
                method: compression.method.clone(),
                cipher: compression.encryption.clone(),
                encrypt_names: self.archive.encrypt_names,
                solid: compression.solid,
                volume_size: self.archive.volume.map(|Size(bytes)| bytes),
                extra: compression.extra()?,
                test: self.test,
                trash_source: self.delete_source,
            },
            password,
            comment: self.archive.comment()?,
            recompress: if compression.is_given() {
                Recompress::Always
            } else {
                Recompress::Never
            },
            conflicts: OnExisting::policy(self.on_conflict),
            self_extracting: self.sfx.read(),
            allow_unencrypted: false,
        };
        Ok((request, inputs))
    }

    fn describe(archive: String, done: &Converted) -> ConvertedArchive {
        ConvertedArchive {
            archive,
            converted: true,
            from: done.from.clone(),
            format: done.format.clone(),
            output_count: done.outputs.len(),
            outputs: paths(&done.outputs),
            files: done.files,
            folders: done.folders,
            bytes: done.bytes,
            packed_size_before: done.packed_before,
            packed_size: done.packed,
            encrypted: done.encrypted,
            tested: done.tested,
            trashed: done.trashed,
            error: None,
        }
    }
}

impl Command for Convert {
    type Output = ConvertResult;

    fn run(&self, env: &Env) -> Outcome<ConvertResult> {
        let (request, _inputs) = match self.request(env) {
            Ok(request) => request,
            Err(e) => return Outcome::failed(e),
        };
        let report = env.app.convert(&request, &env.control);
        let (files, bytes) = (report.files(), report.bytes());
        let weak = report.items.iter().find_map(|item| {
            let done = item.result.as_ref().ok().filter(|done| done.encrypted)?;
            let path = done.outputs.first()?.display().to_string();
            weak_encryption(env, &done.format, request.options.cipher.as_deref(), path)
        });
        let outcome = about_new_archive(finish(
            &report,
            &self.archives,
            |archive, result, _| match result {
                Ok(done) => Self::describe(archive, done),
                Err(e) => ConvertedArchive {
                    archive,
                    error: Some(e),
                    ..ConvertedArchive::default()
                },
            },
            |archives| ConvertResult {
                files,
                bytes,
                archives,
            },
        ));
        outcome.with_warnings(weak)
    }

    fn print(&self, data: &ConvertResult, ui: &Ui) -> io::Result<()> {
        let texts = &ui.texts;
        for archive in &data.archives {
            if let Some(e) = &archive.error {
                if data.archives.len() > 1 {
                    ui.failure(e);
                }
                continue;
            }
            let first = archive
                .outputs
                .first()
                .map(String::as_str)
                .unwrap_or_default();
            let mut line = text!(
                texts,
                "cli.converted",
                archive = &*visible(&archive.archive),
                output = &*visible(&short_path(first)),
                before = texts.size(archive.packed_size_before),
                after = texts.size(archive.packed_size),
            );
            if archive.outputs.len() > 1 {
                let parts = archive.outputs.len() as u64;
                line = format!("{line} {}", text!(texts, "cli.inParts", count = parts));
            }
            ui.done(&line)?;
        }
        Ok(())
    }

    fn converse(&self, env: &Env, ui: &Ui) -> Option<io::Result<Outcome<()>>> {
        if !self.output.as_deref().is_some_and(is_dash) {
            return None;
        }
        let name = if self.sfx.sfx {
            "archive.exe"
        } else {
            "archive"
        };
        Some(to_stdout(ui, name, |path| {
            if self.delete_source {
                return deleting_too_early();
            }
            if self.archives.len() > 1 || self.archive.volume.is_some() {
                let e = "only a single, unsplit archive can be written to standard output";
                return Outcome::failed(Notice::usage(e));
            }
            // The name of the temporary file says nothing about the format.
            let known = || {
                let name: &Path = self.archives.first()?;
                let (_, format) = env.app.engine().writable_format(name, None).ok()?;
                Some(format.id.to_owned())
            };
            let Some(format) = self.to.clone().or_else(known) else {
                let e = "the format is missing; add for example --to tar.gz";
                return Outcome::failed(Notice::usage(e));
            };
            let mut request = match (Convert {
                output: Some(path.clone()),
                to: Some(format),
                ..self.clone()
            })
            .request(env)
            {
                Ok(request) => request,
                Err(e) => return Outcome::failed(e),
            };
            request.0.target = Target::File(path);
            let report = env.app.convert(&request.0, &env.control);
            finish(&report, &self.archives, |_, _, _| (), |_| ())
        }))
    }
}
