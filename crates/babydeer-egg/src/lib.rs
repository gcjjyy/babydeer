//! EGG, the current archive format of ALZip.
//!
//! The format is described in `docs/formats/egg.md`. In short, an archive is a
//! sequence of tagged records without a directory. A FILE record begins the
//! description of an entry, BLOCK records precede pieces of its packed data, and
//! END records close both. ENCRYPT holds everything a cipher needs besides the
//! password. In a solid archive the blocks of all files come after all
//! descriptions.
//!
//! Reading: `scan` goes through the records of the volumes that `volumes` has
//! joined, and `reader` makes entries of them. Their content passes through
//! `crypt` and `unpack`.
//!
//! Writing: `writer` lets other threads `pack` the content, and `split` places
//! records and data in volumes. AZO, one of the methods, can only be unpacked, as
//! packing it is patented.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use babydeer_core::{
    Ctx, Result,
    format::{
        CipherInfo, Confidence, ExtraInfo, FormatHandler, FormatInfo, Input, MethodInfo,
        OpenOptions, Probe, WriteCaps,
    },
    output::Output,
    reader::ArchiveReader,
    writer::{ArchiveWriter, CreateOptions},
};

use crate::record::magic;

mod crypt;
mod header;
mod input;
mod pack;
mod reader;
mod record;
mod scan;
mod settings;
mod split;
#[cfg(test)]
mod tests;
mod unpack;
mod volumes;
mod writer;

static FORMATS: &[FormatInfo] = &[FormatInfo {
    id: "egg",
    name: "EGG",
    extensions: &["egg"],
    mime_types: &["application/x-egg"],
    write: Some(WriteCaps {
        methods: &[
            method("lzma", "LZMA", true),
            method("deflate", "Deflate", true),
            method("bzip2", "BZip2", true),
            method("store", "Store", false),
        ],
        encryption: &[
            CipherInfo::AES_256,
            CipherInfo::AES_128,
            CipherInfo::LEA_256,
            CipherInfo::LEA_128,
            CipherInfo::ZIP_CRYPTO,
        ],
        solid: true,
        volumes: true,
        comment: true,
        edit: true,
        extra: &[
            ExtraInfo {
                key: "dictionary",
                values: "64k-256m",
                description: "size of the LZMA dictionary, from 64K to 256M; ALZip always \
                              uses 16M, the default",
            },
            ExtraInfo {
                key: "posix",
                values: "yes",
                description: "yes to store the permissions and the owner of Unix files as \
                              well; Bandizip cannot open such archives",
            },
        ],
        ..WriteCaps::NONE
    }),
}];

const fn method(id: &'static str, name: &'static str, levels: bool) -> MethodInfo {
    MethodInfo { id, name, levels }
}

#[derive(Debug)]
struct Egg;

impl FormatHandler for Egg {
    fn formats(&self) -> &'static [FormatInfo] {
        FORMATS
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        let number = |at: usize| {
            let bytes = probe.head.get(at..)?.first_chunk()?;
            Some(u32::from_le_bytes(*bytes))
        };
        if number(0) != Some(magic::ARCHIVE) {
            // Packages of Python programs have the same extension.
            let named = probe.has_extension(&["egg"]) && !probe.starts_with(b"PK");
            return named.then_some((&FORMATS[0], Confidence::NAME_ONLY));
        }
        let valid = number(6) != Some(0)
            && number(10) == Some(0)
            && number(14).is_some_and(magic::is_known);
        let confidence = if valid {
            Confidence::CERTAIN
        } else {
            Confidence::WEAK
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
        Ok(Box::new(reader::open(&input, options, ctx)?))
    }

    fn create(
        &self,
        _format: &'static FormatInfo,
        output: Output,
        options: &CreateOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveWriter>> {
        Ok(Box::new(writer::Writer::new(output, options, ctx)?))
    }

    fn embedded_magic(&self) -> &'static [&'static [u8]] {
        &[b"EGGA"]
    }

    fn first_volume(&self, path: &Path) -> Option<PathBuf> {
        volumes::first_of(path)
    }

    fn volume_name(&self, path: &Path, index: u32, _count: u32) -> PathBuf {
        volumes::new_name(path, index)
    }
}

/// All formats implemented by this crate.
pub fn handlers() -> Vec<Arc<dyn FormatHandler>> {
    vec![Arc::new(Egg)]
}
