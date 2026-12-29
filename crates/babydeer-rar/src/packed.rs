//! The data of a file as it lies in the volumes: put together, decrypted and
//! compared with its checksums.

use std::{
    io::{self, Read},
    path::PathBuf,
    sync::Arc,
};

use babydeer_core::{Error, Result, source::SharedSource};

use crate::{
    archive::{Check, Member, Part, ShortCheck, Volume},
    blake2sp::Blake2sp,
    crypto::{DecryptReader, Keys5},
};

/// Computes the checksums that are known for some data.
pub(crate) struct Verifier {
    expected: Check,
    /// Only there if the checksums depend on them.
    keys: Option<Arc<Keys5>>,
    rolling: u16,
    crc: Option<crc32fast::Hasher>,
    blake2sp: Option<Box<Blake2sp>>,
}

impl Verifier {
    pub fn new(expected: &Check, keys: Option<Arc<Keys5>>) -> Self {
        let needs_crc =
            expected.crc32.is_some() || matches!(expected.short, Some(ShortCheck::Crc(_)));
        Verifier {
            expected: expected.clone(),
            keys: keys.filter(|_| expected.keyed),
            rolling: 0,
            crc: needs_crc.then(crc32fast::Hasher::new),
            blake2sp: expected
                .blake2sp
                .is_some()
                .then(|| Box::new(Blake2sp::new())),
        }
    }

    /// Whether there is anything to compare the data with.
    pub fn is_decisive(&self) -> bool {
        self.expected.short.is_some() || self.crc.is_some() || self.blake2sp.is_some()
    }

    pub fn update(&mut self, data: &[u8]) {
        if matches!(self.expected.short, Some(ShortCheck::Rolling(_))) {
            for &byte in data {
                self.rolling = self.rolling.wrapping_add(u16::from(byte)).rotate_left(1);
            }
        }
        if let Some(crc) = &mut self.crc {
            crc.update(data);
        }
        if let Some(blake2sp) = &mut self.blake2sp {
            blake2sp.update(data);
        }
    }

    pub fn finish(self) -> Result<()> {
        if matches!(self.expected.short, Some(ShortCheck::Rolling(sum)) if sum != self.rolling) {
            return Err(Error::checksum("wrong RAR 1.3 checksum"));
        }
        if let Some(crc) = self.crc {
            let plain = crc.finalize();
            let actual = self.keys.as_ref().map_or(plain, |k| k.keyed_crc32(plain));
            let Check { crc32, short, .. } = self.expected;
            if crc32.is_some_and(|expected| expected != actual) {
                return Err(Error::checksum("the CRC-32 of the data is wrong"));
            }
            if matches!(short, Some(ShortCheck::Crc(value)) if value != actual as u16) {
                return Err(Error::checksum("the CRC of the data is wrong"));
            }
        }
        if let Some(blake2sp) = self.blake2sp {
            let plain = blake2sp.finish();
            let actual = self.keys.as_ref().map_or(plain, |k| k.keyed_digest(&plain));
            if self.expected.blake2sp.is_some_and(|e| *e != actual) {
                return Err(Error::checksum("the BLAKE2sp digest of the data is wrong"));
            }
        }
        Ok(())
    }
}

struct Piece {
    source: SharedSource,
    path: Option<PathBuf>,
    part: Part,
}

/// Reads the parts of a file one after the other.
pub(crate) struct PackedReader {
    pieces: std::vec::IntoIter<Piece>,
    current: Option<(Piece, Verifier)>,
    keys: Option<Arc<Keys5>>,
    /// Why there is no more data after the last part.
    cut: Option<Error>,
    /// A volume holds other data than it did when the archive was made. The
    /// data is passed on nevertheless, much of it may still be right.
    damage: Option<Error>,
}

impl PackedReader {
    pub fn new(volumes: &[Volume], member: &Member, keys: Option<Arc<Keys5>>) -> Self {
        let pieces: Vec<Piece> = member
            .parts
            .iter()
            .filter_map(|part| {
                let volume = volumes.get(part.volume)?;
                Some(Piece {
                    source: Arc::clone(&volume.source),
                    path: volume.path.clone(),
                    part: part.clone(),
                })
            })
            .collect();
        PackedReader {
            pieces: pieces.into_iter(),
            current: None,
            keys,
            cut: member.cut.clone(),
            damage: None,
        }
    }

    fn finish_part(&mut self) {
        if let Some((piece, verifier)) = self.current.take()
            && let Err(error) = verifier.finish()
        {
            let error = Error::new(error.code(), "a part of the file is damaged");
            let error = match piece.path {
                Some(path) => error.with_path(path),
                None => error,
            };
            self.damage.get_or_insert(error);
        }
    }
}

impl Read for PackedReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            let Some((piece, verifier)) = &mut self.current else {
                let Some(piece) = self.pieces.next() else {
                    return self.cut.clone().map_or(Ok(0), |cut| Err(cut.into()));
                };
                let verifier = Verifier::new(&piece.part.check, self.keys.clone());
                self.current = Some((piece, verifier));
                continue;
            };
            let range = &mut piece.part.range;
            let left = range.end.saturating_sub(range.start);
            if left == 0 {
                self.finish_part();
                continue;
            }
            let want = usize::try_from(left).unwrap_or(usize::MAX).min(buf.len());
            let n = piece.source.read_at(range.start, &mut buf[..want])?;
            if n == 0 {
                return Err(Error::truncated("a volume has become shorter").into());
            }
            range.start += n as u64;
            verifier.update(&buf[..n]);
            return Ok(n);
        }
    }
}

/// The packed data of a file without encryption.
pub(crate) enum Packed {
    Plain(Box<PackedReader>),
    Encrypted(Box<DecryptReader<PackedReader>>),
}

impl Packed {
    /// The first volume found to be damaged so far.
    pub fn damage(&self) -> Option<&Error> {
        let reader = match self {
            Packed::Plain(reader) => reader,
            Packed::Encrypted(reader) => reader.get_ref(),
        };
        reader.damage.as_ref()
    }
}

impl Read for Packed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Packed::Plain(reader) => reader.read(buf),
            Packed::Encrypted(reader) => reader.read(buf),
        }
    }
}
