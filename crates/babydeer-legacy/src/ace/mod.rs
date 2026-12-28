//! ACE archives, made by ACE and WinACE.
//!
//! An archive begins with a main header, which is recognised by the text `**ACE**` at
//! offset 7. Then there is a header for each file or folder with the packed data behind
//! it, and there may be data for repairs, which is not used here. There is neither a
//! directory nor a mark for the end. See [`header`].
//!
//! **Methods.** ACE 1.0 has stored files and one method, ACE 2.0 another one with
//! special modes for programs, tables, sound and pictures. See
//! [`babydeer_codecs::ace`].
//!
//! **Solid archives.** Most archives are: the files are packed as if they were one, so
//! that each may refer to those before it. All of these have to be unpacked first.
//!
//! **Encryption** comes after packing, see [`crypt`].
//!
//! **Volumes** have names as described in [`volumes`]. Each has a main header with its
//! number. A file that does not fit has a header in each volume, but is packed and
//! encrypted as a whole. Only the header in its last volume has the right checksum.
//! Nothing tells which volume is the last.
//!
//! **Names** have the code page of the system where the archive was made, which is not
//! recorded. They may contain anything: a program of the inventors of ACE, used by other
//! archivers for years, let them name files anywhere on the disk (CVE-2018-20250).
//!
//! The format is described in "Technical information of the archiver ACE v1.2" by Marcel
//! Lemke. ACE 2.0 is only known from acefile, <https://github.com/droe/acefile>, of which
//! large parts have been ported.

mod crypt;
mod header;
mod pi;
mod reader;
mod volumes;

use std::path::{Path, PathBuf};

use babydeer_core::{
    ctx::Ctx,
    error::{Error, Result},
    format::{Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe},
    reader::ArchiveReader,
};

use self::{header::Content, reader::AceReader};
use crate::peek::Peeker;

pub(crate) static FORMAT: FormatInfo = FormatInfo {
    id: "ace",
    name: "ACE",
    extensions: &["ace"],
    mime_types: &["application/x-ace-compressed", "application/x-ace"],
    write: None,
};

#[derive(Debug)]
pub(crate) struct Ace;

impl FormatHandler for Ace {
    fn formats(&self) -> &'static [FormatInfo] {
        std::slice::from_ref(&FORMAT)
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        let has_magic = probe.has_at(header::MAGIC_OFFSET, &header::MAGIC);
        let has_extension = probe.has_extension(FORMAT.extensions);
        let confidence = if has_magic {
            match header::read(&mut Peeker::new(probe.source.clone()), 0) {
                Ok(header) if matches!(header.content, Content::Main(_)) => Confidence::CERTAIN,
                // Perhaps something can be rescued.
                _ if has_extension => Confidence::STRONG,
                _ => return None,
            }
        } else if has_extension {
            Confidence::NAME_ONLY
        } else {
            return None;
        };
        Some((&FORMAT, confidence))
    }

    fn open(
        &self,
        _format: &'static FormatInfo,
        input: Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        let reader = AceReader::open(input, options, ctx)?;
        Ok(Box::new(reader))
    }

    fn embedded_magic(&self) -> &'static [&'static [u8]] {
        &[&header::MAGIC]
    }

    fn embedded_magic_offset(&self) -> usize {
        header::MAGIC_OFFSET
    }

    fn first_volume(&self, path: &Path) -> Option<PathBuf> {
        volumes::first(path)
    }
}

fn not_an_archive() -> Error {
    Error::unsupported_format("there is no main header of an ACE archive")
}
