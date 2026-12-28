//! Files spread over several volumes.

use std::{
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

use babydeer_core::{
    error::{Error, ErrorCode, Result},
    source::{ConcatSource, SharedSource},
};

pub(crate) fn missing(path: Option<&Path>) -> Error {
    let message = "a volume of the archive is missing";
    let error = Error::new(ErrorCode::MissingVolume, message);
    match path {
        Some(path) => error.with_path(path),
        None => error,
    }
}

/// All volumes one after the other. `first` is the first of `paths`, if it has one.
pub(crate) fn join(first: SharedSource, paths: &[PathBuf]) -> Result<SharedSource> {
    match paths {
        [_, others @ ..] if !others.is_empty() => {
            let others: SharedSource = Arc::new(ConcatSource::from_files(others)?);
            Ok(Arc::new(ConcatSource::new(vec![first, others])))
        }
        _ => Ok(first),
    }
}

/// The parts of a file one after the other.
pub(crate) struct Parts<I> {
    parts: I,
    part: Option<Box<dyn Read>>,
    /// Whether there should be another one.
    is_incomplete: bool,
}

impl<I> Parts<I> {
    pub fn new(parts: I, is_incomplete: bool) -> Self {
        Parts {
            parts,
            part: None,
            is_incomplete,
        }
    }
}

impl<I: Iterator<Item = Result<Box<dyn Read>>>> Read for Parts<I> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if let Some(part) = &mut self.part {
                let n = part.read(buf)?;
                if n > 0 {
                    return Ok(n);
                }
            }
            match self.parts.next() {
                Some(part) => self.part = Some(part?),
                None if self.is_incomplete => return Err(missing(None).into()),
                None => return Ok(0),
            }
        }
    }
}
