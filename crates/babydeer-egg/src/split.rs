//! Writing records and data, into several volumes if the user wants it.
//!
//! Packed data is cut wherever a volume has the size the user chose. Records are never
//! cut: if one does not fit, the volume ends a little early. ALZip fills the rest with
//! a DUMMY record, but Bandizip does not know these and leaves out files without a word.

use std::{
    io::{self, Seek, SeekFrom, Write},
    path::PathBuf,
};

use babydeer_core::{Error, Result, output::Output};

use crate::record::{VERSION, magic, record};

/// Length of the prefix of a volume.
const PREFIX_LEN: u64 = 33;

/// The special record in the prefix.
#[derive(Debug, Clone, Copy)]
enum Kind {
    Plain,
    Solid,
    Split {
        previous: u32,
        next: u32,
    },
    /// The user wanted volumes, but one is enough.
    Unsplit,
}

fn prefix(id: u32, kind: Kind) -> Vec<u8> {
    let mut prefix = Vec::with_capacity(PREFIX_LEN as usize);
    prefix.extend(magic::ARCHIVE.to_le_bytes());
    prefix.extend(VERSION.to_le_bytes());
    prefix.extend(id.to_le_bytes());
    prefix.extend([0; 4]);
    prefix.extend(match kind {
        Kind::Plain => Vec::new(),
        Kind::Solid => record(magic::SOLID, &[]),
        Kind::Split { previous, next } => {
            let numbers = [previous.to_le_bytes(), next.to_le_bytes()];
            record(magic::SPLIT, numbers.as_flattened())
        }
        Kind::Unsplit => record(magic::SKIP, &[0; 8]),
    });
    prefix.extend(magic::END.to_le_bytes());
    prefix
}

/// The numbers by which volumes refer to each other, all different and not zero.
/// ALZip takes random ones. These depend on the content, so that the same files
/// always give the same archive, while volumes of different archives can still be
/// told apart.
fn numbers(checksum: u32, count: usize) -> Vec<u32> {
    // Multiples of an odd number do not repeat.
    let number = |index: u32| checksum.wrapping_add(index.wrapping_mul(0x9e37_79b1));
    (0..).map(number).filter(|&n| n != 0).take(count).collect()
}

#[derive(Debug)]
pub struct VolumeWriter {
    output: Output,
    solid: bool,
    /// Where the volumes begin.
    starts: Vec<u64>,
    /// Of the size of the volumes and all records.
    checksum: crc32fast::Hasher,
}

impl VolumeWriter {
    /// A solid archive cannot be split.
    pub fn new(mut output: Output, solid: bool) -> Result<Self> {
        output.set_auto_split(false);
        let mut writer = VolumeWriter {
            output,
            solid,
            starts: Vec::new(),
            checksum: crc32fast::Hasher::new(),
        };
        let size = writer.output.volume_size().unwrap_or(0);
        writer.checksum.update(&size.to_le_bytes());
        writer.begin_volume()?;
        Ok(writer)
    }

    /// The real prefix can only be written at the end.
    fn begin_volume(&mut self) -> Result<()> {
        self.starts.push(self.output.position());
        let kind = match (self.output.volume_size(), self.solid) {
            (Some(_), _) => Kind::Unsplit,
            (None, true) => Kind::Solid,
            (None, false) => Kind::Plain,
        };
        Ok(self.output.write_all(&prefix(0, kind))?)
    }

    fn next_volume(&mut self) -> Result<()> {
        self.output.next_volume()?;
        self.begin_volume()
    }

    /// Write a record and return its position.
    pub fn record(&mut self, record: &[u8]) -> Result<u64> {
        let len = record.len() as u64;
        if self.output.volume_remaining().is_some_and(|r| r < len) {
            let size = self.output.volume_size().unwrap_or(u64::MAX);
            if size.saturating_sub(PREFIX_LEN) < len {
                return Err(Error::invalid_argument(
                    "a name or comment is too long for volumes of this size",
                ));
            }
            self.next_volume()?;
        }
        let position = self.output.position();
        self.output.write_all(record)?;
        self.checksum.update(record);
        Ok(position)
    }

    /// Correct what has been written before; not across the border of a record.
    pub fn patch(&mut self, position: u64, bytes: &[u8]) -> Result<()> {
        self.output.seek(SeekFrom::Start(position))?;
        self.output.write_all(bytes)?;
        self.output.seek(SeekFrom::End(0))?;
        self.checksum.update(bytes);
        Ok(())
    }

    /// Returns the files and their total size.
    pub fn finish(mut self) -> Result<(Vec<PathBuf>, u64)> {
        let ids = numbers(self.checksum.clone().finalize(), self.starts.len());
        for (index, (&start, &id)) in self.starts.iter().zip(&ids).enumerate() {
            let kind = match (self.output.volume_size(), ids.len()) {
                (None, _) if self.solid => Kind::Solid,
                (None, _) => Kind::Plain,
                (Some(_), 1) => Kind::Unsplit,
                (Some(_), _) => Kind::Split {
                    previous: index.checked_sub(1).map_or(0, |i| ids[i]),
                    next: ids.get(index + 1).copied().unwrap_or(0),
                },
            };
            self.output.seek(SeekFrom::Start(start))?;
            self.output.write_all(&prefix(id, kind))?;
        }
        let size = self.output.len();
        Ok((self.output.commit()?, size))
    }
}

/// Packed data, which may be cut anywhere.
impl Write for VolumeWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        if self.output.volume_remaining() == Some(0) {
            self.next_volume()?;
        }
        let room = self.output.volume_remaining().unwrap_or(u64::MAX);
        let len = usize::try_from(room).unwrap_or(usize::MAX).min(data.len());
        self.output.write(&data[..len])
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}
