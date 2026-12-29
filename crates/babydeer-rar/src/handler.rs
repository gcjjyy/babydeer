//! The entry point for the engine.

use std::path::{Path, PathBuf};

use babydeer_core::{
    Ctx, Result,
    format::{Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe},
    reader::ArchiveReader,
};

use crate::{MAGIC, reader, volume};

static FORMATS: [FormatInfo; 1] = [FormatInfo {
    id: "rar",
    name: "RAR",
    extensions: &["rar", "cbr"],
    mime_types: &["application/vnd.rar", "application/x-rar-compressed"],
    write: None,
}];

pub(crate) struct RarHandler;

impl FormatHandler for RarHandler {
    fn formats(&self) -> &'static [FormatInfo] {
        &FORMATS
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        let confidence = match probe.head.strip_prefix(MAGIC) {
            // The type of the main header, or the end of the longer signature.
            Some([0, _, _, 0x73, ..] | [1, 0, ..]) => Confidence::CERTAIN,
            Some([0 | 1, ..]) => Confidence::STRONG,
            // Not supported, but it helps to know what it is.
            Some([_, ..]) => Confidence::WEAK,
            _ if probe.starts_with(crate::early::MAGIC) => Confidence::WEAK,
            _ => return None,
        };
        Some((&FORMATS[0], confidence))
    }

    fn open(
        &self,
        format: &'static FormatInfo,
        input: Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        Ok(Box::new(reader::open(format, input, options, ctx)?))
    }

    fn embedded_magic(&self) -> &'static [&'static [u8]] {
        &[b"Rar!\x1a\x07\x00", b"Rar!\x1a\x07\x01\x00"]
    }

    fn first_volume(&self, path: &Path) -> Option<PathBuf> {
        // Without the first one, a later volume can still have complete files.
        volume::first_name(path).filter(|first| first.is_file())
    }
}
