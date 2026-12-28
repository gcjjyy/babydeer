//! MacBinary, a way to keep both parts of a Macintosh file in one stream.
//!
//! MacLHA packs files like this: a header of 128 bytes, the data fork, which is
//! what other systems consider the content of the file, and the resource fork. The
//! whole is padded to a multiple of 128 bytes. Nothing in the archive tells
//! whether a file was wrapped, so the header has to be checked thoroughly.
//!
//! ```text
//! offset
//!   0  u8 zero
//!   1  u8 length of the name, name in 63 bytes padded with zeros
//!  65  type, creator and other things of use to the Finder
//!  74  u8 zero
//!  82  u8 zero
//!  83  u32 length of the data fork (all numbers are big-endian)
//!  87  u32 length of the resource fork
//!  91  u32 time of creation, u32 time of modification
//!  99  zeros
//! ```
//!
//! The conditions are those of Lhasa (ISC, <https://github.com/fragglet/lhasa>).

use std::io::{self, Read};

pub(super) const HEADER_LEN: usize = 128;

/// Lengths of the two parts of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Forks {
    pub data: u64,
    pub resource: u64,
}

/// Recognize a file that was wrapped when it was packed under this name.
pub(super) fn parse(header: &[u8; HEADER_LEN], name: &[u8], size: u64) -> Option<Forks> {
    let is_zero = |bytes: &[u8]| bytes.iter().all(|&b| b == 0);
    let (own_name, padding) = header[2..65].split_at_checked(header[1].into())?;
    if header[0] != 0
        || own_name != name
        || !is_zero(padding)
        || header[74] != 0
        || header[82] != 0
        || !is_zero(&header[99..])
    {
        return None;
    }
    let number = |at: usize| {
        let bytes = header[at..].first_chunk::<4>()?;
        Some(u64::from(u32::from_be_bytes(*bytes)))
    };
    let forks = Forks {
        data: number(83)?,
        resource: number(87)?,
    };
    let len = HEADER_LEN as u64 + forks.data + forks.resource;
    (len.next_multiple_of(HEADER_LEN as u64) == size).then_some(forks)
}

/// Yields the data fork only.
pub(super) struct DataForkReader<R> {
    inner: R,
    header_left: usize,
    data_left: u64,
}

impl<R: Read> DataForkReader<R> {
    pub fn new(inner: R, len: u64) -> Self {
        DataForkReader {
            inner,
            header_left: HEADER_LEN,
            data_left: len,
        }
    }
}

impl<R: Read> Read for DataForkReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut unused = [0; 4096];
        while self.header_left > 0 {
            match self.inner.read(&mut unused[..self.header_left])? {
                0 => return Ok(0),
                n => self.header_left -= n,
            }
        }
        if buf.is_empty() {
            return Ok(0);
        }
        if self.data_left == 0 {
            // The checksum covers everything and is verified at the very end.
            while self.inner.read(&mut unused)? > 0 {}
            return Ok(0);
        }
        let want = usize::try_from(self.data_left).map_or(buf.len(), |left| left.min(buf.len()));
        let n = self.inner.read(&mut buf[..want])?;
        self.data_left -= n as u64;
        Ok(n)
    }
}
