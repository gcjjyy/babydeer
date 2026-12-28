//! The 7z format.
//!
//! An archive consists of 32 bytes that point to its end, of packed data, and of a
//! table of contents at the end:
//!
//! ```text
//! signature and position of the header | packed streams... | header
//! ```
//!
//! The header describes *folders*, which are units of packed data and have nothing to
//! do with directories: which packed streams belong to a folder, which coders turn
//! them into its content, and into which files that content is divided. A folder with
//! several files is a solid block. See [`header`] for the layout.
//!
//! Integers are little-endian. Names are Unicode.

use std::sync::Arc;

use babydeer_core::{
    Ctx, Error, Result,
    format::{
        CipherInfo, Confidence, ExtraInfo, FormatHandler, FormatInfo, Input, MethodInfo,
        OpenOptions, Probe, WriteCaps, program_volume_name,
    },
    output::{Output, VolumeNaming},
    reader::ArchiveReader,
    writer::{ArchiveWriter, CreateOptions},
};

mod crypto;
mod decode;
mod encode;
mod frames;
mod header;
mod links;
mod methods;
mod raw;
mod reader;
mod sample;
mod vault;
mod writer;

use header::{SIGNATURE, START_LEN, Start, StartState};

/// Whether this crate can do more than read what Baby Deer writes, see `Cargo.toml`. It is a
/// constant, so that everything is compiled at any rate; the compiler drops what a
/// condition rules out.
const FULL: bool = cfg!(feature = "full");

const fn method(id: &'static str, name: &'static str) -> MethodInfo {
    MethodInfo {
        id,
        name,
        levels: true,
    }
}

const CAPS: WriteCaps = WriteCaps {
    methods: &[
        method("lzma2", "LZMA2"),
        method("lzma", "LZMA"),
        method("ppmd", "PPMd"),
        method("bzip2", "BZip2"),
        method("deflate", "Deflate"),
        MethodInfo {
            id: "store",
            name: "Store",
            levels: false,
        },
    ],
    encryption: &[CipherInfo::AES_256],
    encrypt_names: true,
    solid: true,
    volumes: true,
    symlinks: true,
    edit: true,
    extra: &[
        ExtraInfo {
            key: "solid",
            values: "off|64m|all",
            description: "How much is packed together: \"off\", a size like \"64m\", or \"all\". \
                          Larger blocks are smaller, but slower to open single files",
        },
        ExtraInfo {
            key: "dictionary",
            values: "64k-1g",
            description: "How far back LZMA looks for repetitions, or the memory for PPMd, from \
                          \"64k\" to \"1g\". Packing with LZMA needs about eleven times as much \
                          memory for each thread, unpacking as much",
        },
    ],
    ..WriteCaps::NONE
};

static FORMATS: [FormatInfo; 1] = [FormatInfo {
    id: "7z",
    name: "7z",
    extensions: &["7z", "cb7"],
    mime_types: &["application/x-7z-compressed"],
    write: Some(CAPS),
}];

/// All formats implemented by this crate.
pub fn handlers() -> Vec<Arc<dyn FormatHandler>> {
    vec![Arc::new(SevenZ)]
}

/// Reads and writes 7z archives.
#[derive(Debug)]
pub struct SevenZ;

impl FormatHandler for SevenZ {
    fn formats(&self) -> &'static [FormatInfo] {
        &FORMATS
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        if !probe.starts_with(&SIGNATURE) {
            return None;
        }
        let start = probe.head.first_chunk::<START_LEN>().map(Start::parse);
        let confidence = match start {
            Some(Ok(StartState::Good(_))) => Confidence::CERTAIN,
            _ => Confidence::STRONG,
        };
        Some((&FORMATS[0], confidence))
    }

    fn volume_naming(&self, options: &CreateOptions) -> Option<VolumeNaming> {
        let is_program = options.stub.is_some();
        is_program.then(|| -> VolumeNaming {
            Arc::new(|path, index, _| program_volume_name(path, index))
        })
    }

    fn embedded_magic(&self) -> &'static [&'static [u8]] {
        &[&SIGNATURE]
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
        if !FULL {
            return Err(Error::unsupported_operation("this program only extracts"));
        }
        Ok(Box::new(writer::SevenZWriter::new(output, options, ctx)?))
    }
}
