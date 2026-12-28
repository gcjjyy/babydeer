//! ARJ archives, made by ARJ and ARJZ.
//!
//! An archive is a sequence of headers (see [`header`]): a main header with facts about
//! the archive, one for each member with its packed data behind it, and an empty one
//! at the end. There is no directory, but the headers give the size of the data, so
//! that listing an archive means to jump from one to the next.
//!
//! **Methods.** 0 is stored data. 1 to 3 are the method `-lh5-` of LHA with a larger
//! window; they differ in the effort of the packer only. 4 is a simple code of its own.
//! Every member is packed for itself and has a CRC-32 of its content. See
//! [`babydeer_codecs::lzh`].
//!
//! **Encryption** comes after packing, see [`crypt`]. Nothing in the archive tells
//! whether a password is right, except that the content has the wrong checksum.
//!
//! **Volumes.** Each volume is a complete archive with a main header and an end. A flag
//! in the main header tells that there is another one, see [`volumes`]. A file that
//! does not fit into a volume has a header in the next one, too, with the position in
//! the file where it goes on. The parts are packed and encrypted independently of each
//! other.
//!
//! **Chapters** are earlier states of an archive. Files have the numbers of the first
//! and the last chapter they belong to, and the main header has the number of the
//! current one. As ARJ does, only the files of the current state are listed.
//!
//! What ARJ calls a security envelope (a kind of signature) and the data for repairing
//! archives that may follow the end are not used.
//!
//! The format is described in the "ARJ technical information" that comes with ARJ, see
//! <http://www.arjsoftware.com>. Extended headers, which it does not explain, were
//! found out with archives made by ARJ 3.10.

mod crypt;
mod header;
mod reader;
mod volumes;

use std::path::{Path, PathBuf};

use babydeer_core::{
    ctx::Ctx,
    error::{Error, Result},
    format::{Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe},
    reader::ArchiveReader,
};

use self::reader::ArjReader;
use crate::peek::Peeker;

pub(crate) static FORMAT: FormatInfo = FormatInfo {
    id: "arj",
    name: "ARJ",
    extensions: &["arj"],
    mime_types: &["application/x-arj", "application/arj"],
    write: None,
};

#[derive(Debug)]
pub(crate) struct Arj;

impl FormatHandler for Arj {
    fn formats(&self) -> &'static [FormatInfo] {
        std::slice::from_ref(&FORMAT)
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        let has_extension = probe.has_extension(FORMAT.extensions);
        let confidence = if probe.starts_with(&header::MAGIC) {
            match header::read(&mut Peeker::new(probe.source.clone()), 0) {
                Ok(Some(header)) if header.is_main() => Confidence::CERTAIN,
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
        let reader = ArjReader::open(input, options, ctx)?;
        Ok(Box::new(reader))
    }

    fn embedded_magic(&self) -> &'static [&'static [u8]] {
        &[&header::MAGIC]
    }

    fn first_volume(&self, path: &Path) -> Option<PathBuf> {
        volumes::first(path)
    }
}

fn not_an_archive() -> Error {
    Error::unsupported_format("there is no main header of an ARJ archive")
}
