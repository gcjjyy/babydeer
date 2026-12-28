//! Reading the headers of a volume, whether encrypted or not.

use std::path::Path;

use babydeer_core::{
    Ctx, Error, ErrorCode, Password, Result,
    format::OpenOptions,
    source::{SharedSource, SourceExt},
};
use zeroize::Zeroizing;

use crate::{
    archive::Builder,
    crypto::{BLOCK, Cbc, KeyStore},
    volume::{Naming, first_name},
};

/// Everything needed while the headers are read.
pub(crate) struct Scan<'a> {
    pub ctx: &'a Ctx,
    pub options: &'a OpenOptions,
    pub keys: &'a KeyStore,
    /// The file the user opened, to be shown when asking for a password.
    pub path: Option<&'a Path>,
    /// How to find the next volume.
    pub naming: Naming,
    pub out: Builder,
}

impl Scan<'_> {
    pub fn unlock<T>(&self, verify: impl FnMut(&Password) -> Result<Option<T>>) -> Result<T> {
        self.options.passwords.unlock(self.path, None, verify)
    }

    /// Compare the number a volume has with the expected one, both counted from
    /// zero.
    pub fn check_number(&mut self, expected: usize, number: u64) -> Result<()> {
        if number == expected as u64 {
            return Ok(());
        }
        if expected == 0 {
            return self.no_first_volume();
        }
        self.out.problem(Error::corrupt(format!(
            "this file is volume {} instead of volume {}",
            number.saturating_add(1),
            expected + 1
        )))
    }

    /// Whether the file that is opened as the first volume has the name of one.
    /// Old volumes do not know their number.
    pub fn check_name(&mut self) -> Result<()> {
        match self.path.and_then(first_name) {
            Some(_) => self.no_first_volume(),
            None => Ok(()),
        }
    }

    fn no_first_volume(&mut self) -> Result<()> {
        let error = Error::new(
            ErrorCode::MissingVolume,
            "the first volume of this archive is missing",
        );
        let first = self.path.and_then(first_name);
        self.out.problem(match first {
            Some(first) => error.with_path(first),
            None => error,
        })
    }
}

/// What follows a volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum End {
    /// This was the last one.
    Last,
    /// Another one is needed.
    More,
    /// Old volumes do not tell.
    Perhaps,
}

/// Random access to the headers of a volume with few system calls, even if most
/// files are tiny.
pub(crate) struct HeaderSource {
    source: SharedSource,
    buffer: Vec<u8>,
    start: u64,
    /// There are places that cannot be read, so do not go there without need.
    is_worn: bool,
}

impl HeaderSource {
    /// Read at a new place; usually only one header is there.
    const SHORT: usize = 1 << 12;
    /// Read when one header follows closely after the other.
    const LONG: usize = 1 << 16;

    pub fn new(source: &SharedSource) -> Self {
        HeaderSource {
            source: source.clone(),
            buffer: Vec::new(),
            start: 0,
            is_worn: false,
        }
    }

    pub fn size(&self) -> u64 {
        self.source.size()
    }

    /// Up to `len` bytes at `offset`, fewer only at the end of the volume.
    pub fn peek(&mut self, offset: u64, len: usize) -> Result<&[u8]> {
        let end = self.start + self.buffer.len() as u64;
        let available = usize::try_from(self.size().saturating_sub(offset)).unwrap_or(usize::MAX);
        let len = len.min(available);
        if offset < self.start || offset.saturating_add(len as u64) > end {
            let nearby = (self.start..=end).contains(&offset);
            let ahead = if nearby { Self::LONG } else { Self::SHORT };
            let wanted = if self.is_worn { len } else { len.max(ahead) };
            self.buffer = match self.source.read_up_to_at(offset, wanted) {
                // The bad place may be in the data of a file behind the header.
                Err(_) if wanted > len => {
                    self.is_worn = true;
                    self.source.read_up_to_at(offset, len)?
                }
                data => data?,
            };
            self.start = offset;
        }
        let from = (offset - self.start) as usize;
        Ok(self.buffer.get(from..from + len).unwrap_or_default())
    }

    /// Up to `len` bytes to search for a header in, with zeros in place of what
    /// cannot be read.
    pub fn search(&mut self, offset: u64, len: usize) -> Vec<u8> {
        /// The least that is read from a disk at once.
        const PAGE: usize = 1 << 12;
        if let Ok(data) = self.peek(offset, len) {
            return data.to_vec();
        }
        let available = usize::try_from(self.size().saturating_sub(offset)).unwrap_or(usize::MAX);
        let mut data = vec![0; len.min(available)];
        let mut at = offset;
        let mut rest = data.as_mut_slice();
        while !rest.is_empty() {
            let until_next = PAGE - (at % PAGE as u64) as usize;
            let (page, others) = rest.split_at_mut(until_next.min(rest.len()));
            self.source.read_exact_at(at, page).ok();
            at += page.len() as u64;
            rest = others;
        }
        data
    }

    /// Exactly `len` bytes at `offset`.
    pub fn read(&mut self, offset: u64, len: usize) -> Result<&[u8]> {
        let data = self.peek(offset, len)?;
        if data.len() < len {
            return Err(Error::truncated("the archive ends within a header"));
        }
        Ok(data)
    }

    /// Decrypt a header that is padded to a whole number of cipher blocks.
    /// `len_of` tells its length from the first block.
    pub fn decrypt(
        &mut self,
        offset: u64,
        mut cbc: Cbc,
        len_of: impl FnOnce(&[u8; BLOCK]) -> Result<usize>,
    ) -> Result<(Zeroizing<Vec<u8>>, u64)> {
        let mut first = [0; BLOCK];
        first.copy_from_slice(self.read(offset, BLOCK)?);
        cbc.decrypt(std::slice::from_mut(&mut first));
        let len = len_of(&first)?;
        let padded = len.max(1).next_multiple_of(BLOCK);
        let mut header = Zeroizing::new(self.read(offset, padded)?.to_vec());
        let (blocks, _) = header.as_chunks_mut::<BLOCK>();
        if let Some((head, tail)) = blocks.split_first_mut() {
            *head = first;
            cbc.decrypt(tail);
        }
        header.truncate(len);
        Ok((header, offset + padded as u64))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn headers_are_read_at_any_place() {
        let data: Vec<u8> = (0..200_000u32).map(|i| (i / 7) as u8).collect();
        let source: SharedSource = Arc::new(data.clone());
        let mut headers = HeaderSource::new(&source);
        for offset in [0, 5, 4090, 4096, 4097, 70_000, 69_999, 3, 199_990] {
            let expected = &data[offset..offset + 10];
            assert_eq!(headers.read(offset as u64, 10).unwrap(), expected);
        }
        assert_eq!(headers.peek(199_998, 10).unwrap().len(), 2);
        assert!(headers.read(199_998, 10).is_err());
        assert!(headers.peek(u64::MAX, 10).unwrap().is_empty());
    }
}
