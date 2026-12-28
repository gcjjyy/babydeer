//! Packed data that has to wait for its header.
//!
//! The header of a member contains its checksum and packed size, and the cipher
//! depends on the checksum from the first byte on. So nothing can be written
//! before all of a file has been compressed.

use std::{
    fmt,
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};

use babydeer_codecs::{
    random_bytes,
    winzip_aes::{BlockEncrypt, aes},
};
use babydeer_core::{Result, error::ResultExt};
use zeroize::Zeroizing;

/// More data than this moves to a temporary file.
pub const IN_MEMORY: u64 = 16 << 20;

const COPY_BUFFER: usize = 256 << 10;

#[derive(Debug, Default)]
pub struct Held {
    pieces: Vec<Vec<u8>>,
    file: Option<Sealed>,
    len: u64,
}

impl Held {
    pub fn len(&self) -> u64 {
        self.len
    }

    /// Append data. If it becomes too much, it moves to a file in `folder`.
    pub fn push(&mut self, mut piece: Vec<u8>, folder: &Path) -> Result<()> {
        // The buffer is as large as the data was before it was compressed. Thousands of
        // pieces that are nearly empty would take a lot of memory.
        piece.shrink_to_fit();
        self.len += piece.len() as u64;
        self.pieces.push(piece);
        if self.file.is_none() && self.len > IN_MEMORY {
            self.file = Some(Sealed::create(folder)?);
        }
        if let Some(file) = &mut self.file {
            for piece in self.pieces.drain(..) {
                file.append(piece).at_path(folder)?;
            }
        }
        Ok(())
    }

    /// Take everything out again, in the same order.
    pub fn drain(&mut self, mut consume: impl FnMut(&mut [u8]) -> Result<()>) -> Result<()> {
        self.len = 0;
        if let Some(mut file) = self.file.take() {
            file.for_each(&mut consume)?;
        }
        self.pieces
            .drain(..)
            .try_for_each(|mut piece| consume(&mut piece))
    }
}

/// A temporary file that nobody else can read, not even after it has been
/// deleted: it is encrypted with a key that is never stored. The user may be
/// about to hide this very data behind a password.
struct Sealed {
    file: File,
    len: u64,
    cipher: Box<dyn BlockEncrypt>,
}

impl fmt::Debug for Sealed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Sealed({} bytes)", self.len)
    }
}

impl Sealed {
    fn create(folder: &Path) -> Result<Self> {
        let mut key = Zeroizing::new([0; 16]);
        random_bytes(&mut *key)?;
        Ok(Sealed {
            file: tempfile::tempfile_in(folder).at_path(folder)?,
            len: 0,
            cipher: aes(&*key),
        })
    }

    fn append(&mut self, mut data: Vec<u8>) -> std::io::Result<()> {
        self.mask(self.len, &mut data);
        self.len += data.len() as u64;
        self.file.write_all(&data)
    }

    fn for_each(&mut self, consume: &mut impl FnMut(&mut [u8]) -> Result<()>) -> Result<()> {
        self.file.seek(SeekFrom::Start(0))?;
        let mut buf = vec![0; COPY_BUFFER];
        let mut position = 0;
        while position < self.len {
            let left = usize::try_from(self.len - position).unwrap_or(usize::MAX);
            let len = left.min(COPY_BUFFER);
            let data = &mut buf[..len];
            self.file.read_exact(data)?;
            self.mask(position, data);
            consume(data)?;
            position += len as u64;
        }
        Ok(())
    }

    /// Encrypt or decrypt data at this position of the file (counter mode).
    fn mask(&self, mut position: u64, mut data: &mut [u8]) {
        let mut stream = [[0; 16]; 64];
        while !data.is_empty() {
            for (number, block) in (position / 16..).zip(&mut stream) {
                *block = u128::from(number).to_le_bytes();
            }
            self.cipher.encrypt_blocks(&mut stream);
            let stream = &stream.as_flattened()[(position % 16) as usize..];
            let len = stream.len().min(data.len());
            let (now, later) = data.split_at_mut(len);
            now.iter_mut().zip(stream).for_each(|(a, b)| *a ^= b);
            position += len as u64;
            data = later;
        }
    }
}

#[cfg(test)]
mod tests {
    use babydeer_core::testing::Rng;

    use super::*;

    #[test]
    fn small_pieces_take_little_memory() {
        let folder = tempfile::tempdir().unwrap();
        let mut held = Held::default();
        for _ in 0..100 {
            let mut piece = Vec::with_capacity(1 << 20);
            piece.push(1);
            held.push(piece, folder.path()).unwrap();
        }
        let memory: usize = held.pieces.iter().map(Vec::capacity).sum();
        assert!(memory < 10_000, "{memory}");
    }

    #[test]
    fn data_comes_back_in_order_and_is_never_written_openly() {
        let folder = tempfile::tempdir().unwrap();
        let mut rng = Rng(1);
        let mut held = Held::default();
        let mut all = Vec::new();
        while all.len() as u64 <= IN_MEMORY + (1 << 20) {
            assert_eq!(held.len(), all.len() as u64);
            assert_eq!(held.file.is_some(), held.len() > IN_MEMORY);
            let len = 1 + rng.below(3 << 20);
            let piece = vec![rng.next_u64() as u8; len];
            all.extend_from_slice(&piece);
            held.push(piece, folder.path()).unwrap();
        }
        let file = &mut held.file.as_mut().unwrap().file;
        file.seek(SeekFrom::Start(0)).unwrap();
        let mut stored = Vec::new();
        file.read_to_end(&mut stored).unwrap();
        assert_eq!(stored.len(), all.len());
        let same = stored.iter().zip(&all).filter(|(a, b)| a == b).count();
        assert!(same < stored.len() / 200, "{same}");

        let mut out = Vec::new();
        held.drain(|data| {
            out.extend_from_slice(data);
            Ok(())
        })
        .unwrap();
        assert!(out == all);
        assert_eq!(held.len(), 0);
    }
}
