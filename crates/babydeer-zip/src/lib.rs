//! ZIP, ZIPX and the many formats that are ZIP archives with another name.
//!
//! | module | |
//! |---|---|
//! | `records` | the layout of the format, byte by byte |
//! | `volumes` | archives that consist of several files |
//! | `directory` | finding and reading the list of files |
//! | `salvage` | what to do without it |
//! | `entries` | names, times and attributes of files |
//! | `methods`, `pack` | compression and encryption |
//! | `reader`, `writer` | everything put together |

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use babydeer_core::{
    Ctx, Error, Result,
    format::{
        Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe, numbered_volume_name,
        program_volume_name,
    },
    output::{Output, VolumeNaming},
    reader::ArchiveReader,
    writer::{ArchiveWriter, CreateOptions},
};

mod directory;
mod entries;
mod formats;
#[cfg(feature = "full")]
mod jpeg;
mod methods;
#[cfg(feature = "full")]
mod mp3;
mod pack;
mod reader;
mod records;
mod salvage;
mod volumes;
#[cfg(feature = "full")]
mod wavpack;
mod writer;

/// Whether this crate can do more than read what Baby Deer writes, see `Cargo.toml`. It is a
/// constant, so that everything is compiled at any rate; the compiler drops what a
/// condition rules out.
const FULL: bool = cfg!(feature = "full");

/// What raw entries are marked with. All formats of this crate can exchange them.
const FAMILY: &str = "zip";

/// All formats implemented by this crate.
pub fn handlers() -> Vec<Arc<dyn FormatHandler>> {
    vec![Arc::new(Zip)]
}

struct Zip;

impl FormatHandler for Zip {
    fn formats(&self) -> &'static [FormatInfo] {
        formats::FORMATS
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        formats::probe(probe)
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

    fn create(
        &self,
        format: &'static FormatInfo,
        output: Output,
        options: &CreateOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveWriter>> {
        if !FULL {
            return Err(Error::unsupported_operation("this program only extracts"));
        }
        Ok(Box::new(writer::ZipWriter::new(
            format, output, options, ctx,
        )?))
    }

    fn embedded_magic(&self) -> &'static [&'static [u8]] {
        &[&records::LOCAL]
    }

    fn first_volume(&self, path: &Path) -> Option<PathBuf> {
        volumes::first_volume(path)
    }

    fn volume_name(&self, path: &Path, index: u32, count: u32) -> PathBuf {
        volumes::volume_name(path, index, count)
    }

    fn volume_naming(&self, options: &CreateOptions) -> Option<VolumeNaming> {
        if options.stub.is_some() {
            return Some(Arc::new(|path, index, _| program_volume_name(path, index)));
        }
        // Whoever creates the archive is told about a wrong value.
        let is_cut = volumes::is_cut(options).unwrap_or_default();
        is_cut.then(|| -> VolumeNaming {
            Arc::new(|path, index, _| numbered_volume_name(path, index))
        })
    }
}
