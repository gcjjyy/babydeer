//! CAB, the cabinets that Windows and its programs are installed from.
//!
//! Source: Microsoft's Cabinet SDK
//! (<https://learn.microsoft.com/previous-versions/bb417343(v=msdn.10)>).
//!
//! # Layout
//!
//! All numbers are little-endian, all positions count from the signature.
//!
//! | Header | |
//! |---|---|
//! | 0 | `MSCF`, u32 0 |
//! | 8 u32 | size of the cabinet; signatures may follow behind |
//! | 16 u32 | position of the list of files |
//! | 24 u8, u8 | version, 3 and 1 |
//! | 26 u16, u16 | number of folders, number of files |
//! | 30 u16 | 1: there is a previous cabinet, 2: there is a next one, 4: with reserve |
//! | 32 u16, u16 | number of the set, number of this cabinet in it, beginning with 0 |
//! | (4) | u16 length of a reserve that follows; u8, u8 those of every folder and data record |
//! | (1) | name of the previous cabinet and of its disk, both ending with a zero |
//! | (2) | the same for the next cabinet |
//!
//! The *folders* come next. They have nothing to do with directories: each is a
//! stream of compressed data for any number of files.
//!
//! | Folder | |
//! |---|---|
//! | 0 u32 | position of its first data record; the others follow directly |
//! | 4 u16 | number of data records |
//! | 6 u16 | method: 0 none, 1 MSZIP, 2 Quantum, 3 LZX; bits 8 to 12 are those of the window |
//!
//! | File | |
//! |---|---|
//! | 0 u32, u32 | size, position in the unpacked folder |
//! | 8 u16 | number of the folder; FFFD: the first one, which began in an earlier cabinet; FFFE: the last one, which goes on in the next cabinet; FFFF: both |
//! | 10 u16, u16 | date and time as in DOS |
//! | 14 u16 | attributes as in DOS; 80: the name is UTF-8 |
//! | 16 | name with a zero at the end and backslashes between directories |
//!
//! | Data record | |
//! |---|---|
//! | 0 u32 | checksum, or 0 |
//! | 4 u16 | length of the packed data |
//! | 6 u16 | length of the unpacked data, 32768 except for the last record of a folder; 0: the rest of the record is the first one of the next cabinet |
//! | 8 | reserve, packed data |
//!
//! The checksum combines all 32-bit words of the data, then those from the length onwards up
//! to the data, with exclusive or. Up to three bytes that are left over count as a
//! number with the first byte highest.
//!
//! **MSZIP** records are `CK` and a complete Deflate stream, which can refer to the 32 KiB
//! unpacked before. The other methods are described in [`babydeer_codecs::lzx`] and
//! [`babydeer_codecs::quantum`].
//!
//! A file that is in several cabinets of a set is listed in each of them.

mod folder;
mod header;
mod reader;
mod set;
mod writer;

use babydeer_core::{
    Ctx, Result,
    format::{Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe},
    output::Output,
    reader::ArchiveReader,
    writer::{ArchiveWriter, CreateOptions},
};

pub(crate) use set::{Found, Neighbours, Set};

const MAGIC: &[u8] = b"MSCF\0\0\0\0";

/// Cabinets of Microsoft.
#[derive(Debug)]
pub(crate) struct Cab;

static FORMATS: [FormatInfo; 1] = [FormatInfo {
    id: "cab",
    name: "Cabinet",
    extensions: &["cab", "msu"],
    mime_types: &["application/vnd.ms-cab-compressed"],
    write: Some(writer::CAPS),
}];

impl FormatHandler for Cab {
    fn formats(&self) -> &'static [FormatInfo] {
        &FORMATS
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        let header = header::Header::new(probe.head)?;
        let confidence = match header.is_plausible() {
            true => Confidence::CERTAIN,
            false => Confidence::WEAK,
        };
        Some((&FORMATS[0], confidence))
    }

    fn open(
        &self,
        _format: &'static FormatInfo,
        input: Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        Ok(Box::new(reader::CabReader::open(&input, options, ctx)?))
    }

    fn create(
        &self,
        _format: &'static FormatInfo,
        output: Output,
        options: &CreateOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveWriter>> {
        Ok(Box::new(writer::CabWriter::new(output, options, ctx)?))
    }

    fn embedded_magic(&self) -> &'static [&'static [u8]] {
        &[MAGIC]
    }
}
