//! Rescuing what is left of a damaged archive.

use std::path::{Path, PathBuf};

use babydeer_core::{
    Error, ErrorCode, Result,
    ops::{RepackRequest, Salvage},
    reader::Selection,
    writer::CreateOptions,
};

use super::{
    Access, Control, Report, Run, Stop, Work,
    access::{How, Opened, is_password_error},
};
use crate::{App, names, nested::folder_of, options::ConflictPolicy, problem::Problem};

#[derive(Debug, Clone, Default)]
pub struct RepairRequest {
    pub archive: PathBuf,
    pub access: Access,
    /// `None` means next to the archive, as `<name>.repair.<ext>`.
    pub output: Option<PathBuf>,
    pub conflicts: ConflictPolicy,
}

/// What could be done for an archive.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Repaired {
    /// Id of the format of the archive.
    pub from: String,
    /// Id of the format of the new one. It differs if Baby Deer can only read the
    /// original format.
    pub format: String,
    /// Nothing is wrong with the archive, so there is no new one.
    pub sound: bool,
    pub outputs: Vec<PathBuf>,
    /// Files in the new archive, or in the original if it is sound.
    pub files: u64,
    pub bytes: u64,
    pub packed: Option<u64>,
    /// What could not be rescued.
    pub lost: Vec<Problem>,
}

impl Work for Repaired {
    fn files(&self) -> u64 {
        self.files
    }

    fn bytes(&self) -> u64 {
        self.bytes
    }

    fn failures(&self) -> &[Problem] {
        &self.lost
    }

    fn outputs(&self) -> &[PathBuf] {
        &self.outputs
    }

    fn output_size(&self) -> Option<u64> {
        self.packed
    }
}

impl App {
    /// Write every file that can still be decoded without errors to a new
    /// archive. The damaged one is never changed.
    pub fn repair(&self, request: &RepairRequest, control: &Control) -> Report<Repaired> {
        let run = Run::new(self, control);
        let archive = std::slice::from_ref(&request.archive);
        run.each(archive, |path| run.repair(request, path))
    }
}

impl Run<'_> {
    fn repair(&self, request: &RepairRequest, path: &Path) -> Result<Repaired, Stop> {
        let strict = match self.examine(&request.access, path, false) {
            Ok((opened, salvage)) if salvage.report.is_ok() => {
                return Ok(Repaired {
                    from: opened.archive.format().id.to_owned(),
                    format: opened.archive.format().id.to_owned(),
                    sound: true,
                    files: salvage.report.files,
                    bytes: salvage.report.bytes,
                    ..Repaired::default()
                });
            }
            Err(Stop::Failed(e)) if e.is_fatal() || !is_damage(&e) => return Err(e.into()),
            Err(Stop::LeftOut(e)) => return Err(Stop::LeftOut(e)),
            other => other,
        };
        // Without its directory more may be found in an archive, or less.
        let lenient = self.examine(&request.access, path, true);
        let (mut opened, salvage) = match (strict, lenient) {
            (Ok(a), Ok(b)) if a.1.intact.len() >= b.1.intact.len() => a,
            (_, Ok(b)) => b,
            (Ok(a), Err(_)) => a,
            (Err(e), Err(_)) => return Err(e),
        };
        let files = opened.archive.entries().iter();
        let intact = files.filter(|e| !e.is_dir() && salvage.intact.contains(&e.index));
        let sizes: Vec<Option<u64>> = intact.map(|e| e.size).collect();
        if sizes.is_empty() {
            let first = salvage.report.failures.first();
            let code = first.map_or(ErrorCode::Corrupt, |f| f.code);
            let e = Error::new(code, "not a single file in the archive is intact");
            return Err(e.with_path(path).into());
        }

        let from = opened.archive.format();
        let id = if from.write.is_some() { from.id } else { "zip" };
        let format = self.app.format(id)?;
        let output = request.output.clone().unwrap_or_else(|| {
            let stem = opened.archive.stem();
            let name = format!("{stem}.repair.{}", names::extension(format));
            folder_of(path).join(name)
        });
        let (output, overwrite) = self.settle_output(&output, format, false, request.conflicts)?;
        let password = self.password_of(&opened);
        let info = opened.archive.info();
        let engine_request = RepackRequest {
            output,
            format: Some(format.id.to_owned()),
            selection: Selection::Indices(salvage.intact.clone()),
            options: CreateOptions {
                encrypt_names: info.names_encrypted
                    && password.is_some()
                    && format.write.is_some_and(|w| w.encrypt_names),
                password,
                ..CreateOptions::default()
            },
            raw: true,
            remove_encryption: false,
            overwrite,
        };
        let ctx = self.second_pass();
        let engine = &self.app.engine;
        let report = engine.repack(&mut opened.archive, &engine_request, &ctx)?;
        self.remember_password(&opened);
        Ok(Repaired {
            from: from.id.to_owned(),
            format: format.id.to_owned(),
            sound: false,
            outputs: report.summary.files,
            files: salvage.report.files,
            // What was read contains parts of files that are lost.
            bytes: match sizes.into_iter().sum() {
                Some(known) => known,
                None => salvage.report.bytes,
            },
            packed: Some(report.summary.output_bytes),
            lost: salvage.report.failures.iter().map(Problem::from).collect(),
        })
    }

    /// Decode everything and find out what is intact.
    fn examine(
        &self,
        access: &Access,
        path: &Path,
        lenient: bool,
    ) -> Result<(Opened, Salvage), Stop> {
        let how = How {
            lenient,
            ..How::default()
        };
        let mut opened = self.open(access, path, how, &self.opening())?;
        self.unlock(&mut opened, access, Selection::All)?;
        let salvage = opened.archive.salvage(&self.step(0.5))?;
        Ok((opened, salvage))
    }
}

/// Whether reading an archive in another way may help.
fn is_damage(error: &Error) -> bool {
    !is_password_error(error)
        && !matches!(
            error.code(),
            ErrorCode::NotFound
                | ErrorCode::PermissionDenied
                | ErrorCode::UnknownFormat
                | ErrorCode::WebPage
                | ErrorCode::EmptyFile
                | ErrorCode::UnsupportedFormat
                | ErrorCode::InvalidArgument
        )
}
