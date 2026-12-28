//! LZH archives of LHarc, LHA, and all the programs that use the same layout: LArc
//! (`.lzs`), PMarc (`.pma`), LHice (`.ice`) and others.
//!
//! An archive is a sequence of members, each consisting of a header (see [`header`])
//! and packed data, followed by a zero byte. There is no common header and no
//! directory, but the headers give the size of the data, so that listing an archive
//! means to jump from one to the next.
//!
//! Members are packed one by one, with one of the methods described in
//! [`babydeer_codecs::lzh`]. Neither encryption nor comments for the whole archive nor
//! multiple volumes exist.
//!
//! Members can be:
//! * files, with a CRC-16 of their content,
//! * directories, with the method `-lhd-`,
//! * symbolic links: also `-lhd-`, but the Unix mode tells the difference, and the
//!   name continues with a vertical bar and the target.
//!
//! Self-extracting archives have a program in front of the first header. For the
//! programs of DOS and Windows the engine takes care of finding it; others are
//! handled here.
//!
//! The extension `.ice` was also used by a second program, see [`ice`].

mod compose;
mod header;
mod ice;
mod macbinary;
mod names;
mod reader;
mod writer;

use babydeer_core::{
    ctx::Ctx,
    error::{Error, Result},
    format::{Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe},
    output::Output,
    reader::ArchiveReader,
    source::SourceExt,
    writer::{ArchiveWriter, CreateOptions},
};

use self::{reader::LzhReader, writer::LzhWriter};
use crate::{peek::Peeker, scan::Budget};

pub(crate) static FORMAT: FormatInfo = FormatInfo {
    id: "lzh",
    name: "LZH",
    extensions: &["lzh", "lha", "lzs", "pma", "ice"],
    mime_types: &["application/x-lzh-compressed", "application/x-lha"],
    write: Some(writer::CAPS),
};

/// How far into a program an archive may start. The largest one known, made for
/// OpenVMS, has less than half of that.
const MAX_PROGRAM_LEN: u64 = 512 * 1024;

#[derive(Debug)]
pub(crate) struct Lzh;

/// Whether this is a program for one of the smaller systems. Those of DOS and
/// Windows are left to the engine unless they lack a signature.
fn is_program(head: &[u8], name: &str) -> bool {
    head.starts_with(&[0x00, 0x00, 0x03, 0xf3]) // Amiga
        || head.starts_with(&[0x60, 0x1a]) // Atari
        || head.starts_with(b"HU\0\0") // Human68k
        || head.get(2..7) == Some(b"-pms-") // CP/M, made by PMarc
        || name.ends_with(".com") && !head.starts_with(b"MZ")
}

/// Find the archive inside of a program.
///
/// Some programs carry a small archive with instructions for their use in front of
/// the real one, so the last one counts.
fn find_embedded(input: &Input, ctx: &Ctx) -> Result<Option<u64>> {
    let mut file = Peeker::new(input.source.clone());
    let end = input.source.size().min(MAX_PROGRAM_LEN);
    let mut budget = Budget::new(end);
    let mut found = None;
    let mut from = 1;
    while let Some(start) = header::find(&mut file, from..end, true, &mut budget, ctx)? {
        found = Some(start);
        from = start;
        while let Ok(Some(header)) = header::read(&mut file, from) {
            ctx.check_cancelled()?;
            from = header.data.saturating_add(header.packed_size);
        }
    }
    Ok(found)
}

impl FormatHandler for Lzh {
    fn formats(&self) -> &'static [FormatInfo] {
        std::slice::from_ref(&FORMAT)
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        let has_extension = probe.has_extension(FORMAT.extensions);
        let confidence = if header::has_signature(probe.head) {
            let mut file = Peeker::new(probe.source.clone());
            match header::read(&mut file, 0) {
                Ok(_) => Confidence::CERTAIN,
                // Perhaps something can be rescued.
                Err(_) if has_extension => Confidence::STRONG,
                Err(_) => Confidence::WEAK,
            }
        } else if is_program(probe.head, probe.name) {
            let len = probe.head.len() as u64;
            let mut file = Peeker::new(probe.source.clone());
            let mut budget = Budget::new(len);
            let ctx = Ctx::default();
            match header::find(&mut file, 1..len, true, &mut budget, &ctx) {
                Ok(Some(_)) => Confidence::STRONG,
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
        let head = input.source.read_up_to_at(0, 32)?;
        let name = input.name.to_lowercase();
        let mut start = 0;
        if !header::has_signature(&head) {
            if is_program(&head, &name) {
                start = find_embedded(&input, ctx)?.ok_or_else(|| {
                    Error::unsupported_format("the program contains no LZH archive")
                })?;
            } else if name.ends_with(".ice")
                && let Some(reader) = ice::open(&input, ctx)?
            {
                return Ok(Box::new(reader));
            }
        }
        let reader = LzhReader::open(input.source, start, options, ctx)?;
        Ok(Box::new(reader))
    }

    fn create(
        &self,
        _format: &'static FormatInfo,
        output: Output,
        options: &CreateOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveWriter>> {
        Ok(Box::new(LzhWriter::new(output, options, ctx)?))
    }

    /// Behind the size and checksum of the header.
    fn embedded_magic(&self) -> &'static [&'static [u8]] {
        &[b"-lh", b"-lz", b"-pm"]
    }

    fn embedded_magic_offset(&self) -> usize {
        2
    }
}
