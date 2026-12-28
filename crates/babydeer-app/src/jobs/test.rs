//! Checking whether archives are intact.

use std::path::{Path, PathBuf};

use babydeer_core::{Error, Result, reader::Selection};

use super::{Access, Control, Report, Run, Stop, Work, access::How};
use crate::{App, problem::Problem, select::Filter};

#[derive(Debug, Clone, Default)]
pub struct TestRequest {
    pub archives: Vec<PathBuf>,
    pub access: Access,
    pub filter: Filter,
}

/// An archive that was read, usually from beginning to end.
#[derive(Debug, Clone, Default)]
pub struct Tested {
    /// Id of the format.
    pub format: String,
    /// Files that are intact.
    pub files: u64,
    pub bytes: u64,
    /// Files that are not.
    pub failures: Vec<Problem>,
    /// Why the rest of the archive could not be read.
    pub stopped_by: Option<Error>,
}

impl Work for Tested {
    fn files(&self) -> u64 {
        self.files
    }

    fn bytes(&self) -> u64 {
        self.bytes
    }

    fn failures(&self) -> &[Problem] {
        &self.failures
    }

    fn stopped_by(&self) -> Option<&Error> {
        self.stopped_by.as_ref()
    }
}

impl App {
    /// Decode everything and compare the checksums, without writing anything.
    pub fn test(&self, request: &TestRequest, control: &Control) -> Report<Tested> {
        let run = Run::new(self, control);
        run.each(&request.archives, |path| run.test(request, path))
    }
}

impl Run<'_> {
    fn test(&self, request: &TestRequest, path: &Path) -> Result<Tested, Stop> {
        let how = How {
            defer_listing: request.filter.is_all(),
            ..How::default()
        };
        let mut opened = self.open(&request.access, path, how, &self.opening())?;
        let mut selection = Selection::All;
        if opened.archive.reader().is_listed() {
            selection = request.filter.select(&opened.archive)?;
            selection = self.unlock(&mut opened, &request.access, selection)?;
        }
        let report = opened.archive.test(&selection, &self.step(1.0))?;
        self.remember_password(&opened);
        Ok(Tested {
            format: opened.archive.format().id.to_owned(),
            files: report.files,
            bytes: report.bytes,
            failures: report.failures.iter().map(Problem::from).collect(),
            stopped_by: report.stopped_by,
        })
    }
}
