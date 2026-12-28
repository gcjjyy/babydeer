//! The checksums that occur in XAR archives.

use std::io::{self, Read};

use babydeer_core::Error;
use md5::Md5;
use sha1::Sha1;
use sha2::{Digest as _, Sha256, Sha512};

#[derive(Clone, Debug)]
pub(super) enum Digest {
    Md5(Md5),
    Sha1(Sha1),
    Sha256(Sha256),
    Sha512(Sha512),
}

impl Digest {
    /// `None` if nobody knows the name.
    pub fn new(name: &str) -> Option<Self> {
        Some(match name.to_ascii_lowercase().as_str() {
            "md5" => Digest::Md5(Md5::new()),
            "sha1" => Digest::Sha1(Sha1::new()),
            "sha256" => Digest::Sha256(Sha256::new()),
            "sha512" => Digest::Sha512(Sha512::new()),
            _ => return None,
        })
    }

    pub fn update(&mut self, data: &[u8]) {
        match self {
            Digest::Md5(state) => state.update(data),
            Digest::Sha1(state) => state.update(data),
            Digest::Sha256(state) => state.update(data),
            Digest::Sha512(state) => state.update(data),
        }
    }

    pub fn finish(self) -> Vec<u8> {
        match self {
            Digest::Md5(state) => state.finalize().to_vec(),
            Digest::Sha1(state) => state.finalize().to_vec(),
            Digest::Sha256(state) => state.finalize().to_vec(),
            Digest::Sha512(state) => state.finalize().to_vec(),
        }
    }
}

/// Fails at the end of the data if it is not what it should be.
pub(super) struct DigestReader<R> {
    inner: R,
    /// `None` after the end.
    state: Option<Digest>,
    expected: Vec<u8>,
}

impl<R> DigestReader<R> {
    pub fn new(inner: R, digest: Digest, expected: Vec<u8>) -> Self {
        DigestReader {
            inner,
            state: Some(digest),
            expected,
        }
    }
}

impl<R: Read> Read for DigestReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 {
            if let Some(state) = &mut self.state {
                state.update(&buf[..n]);
            }
        } else if !buf.is_empty()
            && let Some(state) = self.state.take()
            && state.finish() != self.expected
        {
            return Err(Error::checksum("the checksum of the file is wrong").into());
        }
        Ok(n)
    }
}
