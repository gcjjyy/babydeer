//! ZPAQ, the format of the zpaq archiver and backup program.
//!
//! The modules:
//! * [`block`], blocks and segments, the outer structure of all files
//! * [`index`], what the blocks mean: streaming and journaling archives
//! * [`crypt`], encryption
//! * [`coder`], [`model`], [`vm`], from compressed to decoded bytes
//! * [`post`], from decoded bytes to the original data
//! * [`method`], [`compile`], the programs that zpaq puts into its blocks
//! * [`store`], [`reader`], access to the files
//!
//! The format was designed by Matt Mahoney. An archive contains programs for
//! everything a decoder does, so newer compression methods never need a newer
//! decoder.

mod block;
mod coder;
mod compile;
mod crypt;
mod fragment;
mod index;
mod lz;
mod method;
mod model;
mod post;
mod reader;
mod sort;
mod store;
mod vm;
mod writer;

use std::path::{Path, PathBuf};

use babydeer_core::{
    Ctx, Result,
    format::{
        CipherInfo, Confidence, FormatHandler, FormatInfo, Input, MethodInfo, OpenOptions, Probe,
        WriteCaps,
    },
    output::Output,
    reader::ArchiveReader,
    writer::{ArchiveWriter, CreateOptions},
};

static FORMAT: FormatInfo = FormatInfo {
    id: "zpaq",
    name: "ZPAQ",
    extensions: &["zpaq"],
    mime_types: &["application/x-zpaq"],
    write: Some(WriteCaps {
        methods: &[MethodInfo {
            id: "zpaq",
            name: "ZPAQ",
            levels: true,
        }],
        encryption: &[CipherInfo::AES_256],
        encrypt_names: true,
        volumes: true,
        edit: true,
        ..WriteCaps::NONE
    }),
};

#[derive(Debug)]
pub struct Zpaq;

impl FormatHandler for Zpaq {
    fn formats(&self) -> &'static [FormatInfo] {
        std::slice::from_ref(&FORMAT)
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        let confidence = if probe.starts_with(&block::MARK) {
            Confidence::CERTAIN
        } else if probe.starts_with(&block::MAGIC) && matches!(probe.head, [_, _, _, 1 | 2, 1, ..])
        {
            Confidence::STRONG
        } else if probe.has_extension(FORMAT.extensions) {
            // Encrypted archives look like random data.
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
        Ok(Box::new(reader::open(input, options, ctx)?))
    }

    fn create(
        &self,
        _format: &'static FormatInfo,
        output: Output,
        options: &CreateOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveWriter>> {
        Ok(Box::new(writer::ZpaqWriter::new(output, options, ctx)?))
    }

    fn embedded_magic(&self) -> &'static [&'static [u8]] {
        &[&block::MARK]
    }

    fn first_volume(&self, path: &Path) -> Option<PathBuf> {
        reader::first_part(path)
    }
}
