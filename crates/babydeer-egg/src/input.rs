//! Content on its way into an archive.

use std::io::{self, Cursor, Read};

use babydeer_core::{Ctx, Error, Result, writer::ProgressReader};

/// Content that is being written while it is read. If reading fails, its header is
/// in the archive already, so zeros take the place of what is missing.
pub struct Input<'a> {
    pub start: Cursor<Vec<u8>>,
    rest: ProgressReader<'a, Box<dyn Read + 'a>>,
    pub size: Option<u64>,
    count: u64,
    pub failure: Option<Error>,
}

impl<'a> Input<'a> {
    pub fn new(rest: Box<dyn Read + 'a>, size: Option<u64>, ctx: &'a Ctx) -> Self {
        Input {
            start: Cursor::default(),
            rest: ProgressReader::new(rest, ctx),
            size,
            count: 0,
            failure: None,
        }
    }

    /// Read ahead. Returns whether this is everything.
    pub fn preview(&mut self, len: u64) -> io::Result<bool> {
        let mut start = Vec::new();
        (&mut self.rest).take(len + 1).read_to_end(&mut start)?;
        let complete = start.len() as u64 <= len;
        self.start = Cursor::new(start);
        Ok(complete)
    }

    /// The error of the input that was the reason for `error`, or else `error`.
    pub fn reason(&mut self, error: io::Error) -> Result<Error> {
        self.rest.take_failure().ok_or(error.into())
    }
}

impl Read for Input<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut n = self.start.read(buf)?;
        if n == 0 && self.failure.is_none() {
            match self.rest.read(buf) {
                Ok(count) => n = count,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err(e),
                Err(e) => self.failure = Some(self.reason(e)?),
            }
        }
        if self.failure.is_some() {
            let missing = self.size.unwrap_or(0).saturating_sub(self.count);
            n = usize::try_from(missing)
                .unwrap_or(usize::MAX)
                .min(buf.len());
            buf[..n].fill(0);
        }
        self.count += n as u64;
        Ok(n)
    }
}

/// A file that grows while it is read is cut off at the size it had. Some files
/// that are no real ones, like those in `/proc`, claim to be empty.
pub fn limit(size: u64) -> u64 {
    if size == 0 { u64::MAX } else { size }
}
