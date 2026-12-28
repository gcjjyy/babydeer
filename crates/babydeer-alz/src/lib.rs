//! ALZ, the older archive format of ALZip.
//!
//! ESTsoft, who makes ALZip, has never published a description. This one has been
//! gathered from archives made by ALZip and from the behaviour of other programs;
//! `docs/formats/alz.md` tells what is based on what.
//!
//! # Layout
//!
//! All numbers are little-endian. A file is a header, followed by one record per
//! file, followed by an end record. There is no central directory, so listing an
//! archive means walking from record to record.
//!
//! | Volume header | |
//! |---|---|
//! | 4 bytes | `ALZ\x01` |
//! | u16 | version, always 10 |
//! | u16 | number of the volume, beginning with 0 |
//!
//! | Member | |
//! |---|---|
//! | 4 bytes | `BLZ\x01` |
//! | u16 | length of the name in bytes |
//! | u8 | the lower eight Windows attributes: 0x01 read-only, 0x02 hidden, 0x04 system, 0x10 folder, 0x20 archive. Ordinary files have 0x20 or none at all |
//! | u32 | time of the last change in the format of MS-DOS, local time, with the date in the upper half. Odd seconds are rounded down |
//! | u8 | flags in the lower half: 0x01 encrypted, 0x08 see below. The upper half is the width *N* of the size fields in bytes: 0, 1, 2, 4 or 8 |
//! | u8 | 0 |
//! | *the next five only if N is not 0* | |
//! | u8 | method: 0 stored, 1 a variant of bzip2 (see [`babydeer_codecs::dlz`]), 2 Deflate, 3 "obfuscated" Deflate (see `obfuscated.rs`) |
//! | u8 | 0 |
//! | u32 | CRC-32 of the content |
//! | uN | packed size, without the header of the cipher |
//! | uN | size of the content |
//! | *for all* | |
//! | bytes | name, in the code page of the computer that made the archive. Components are separated by `/`, in old archives by `\` |
//! | 12 bytes | header of the cipher, only if encrypted |
//! | bytes | packed data |
//!
//! | End record | |
//! |---|---|
//! | 4 bytes | `CLZ\x01` |
//! | u32 | size of the comment section, normally 0 |
//! | u32 | 0 |
//! | 4 bytes | `CLZ\x02` |
//!
//! Empty files and folders have *N* = 0. There are records only for folders that
//! are empty; others exist because of what is in them. ALZip chooses the smallest
//! possible *N*, but never 1.
//!
//! **Comments**, in front of the end record: `ELZ\x01`, then for each comment a u32
//! with the number of the member or 0xffffffff for the archive, a u16 with the
//! length, and the text. No archive that contains comments is publicly known. They
//! are read but not written, because `unalz` takes them for damage.
//!
//! # Encryption
//!
//! The cipher is that of old ZIP files ([`babydeer_codecs::zipcrypto`]), applied to
//! the packed data. Of the twelve bytes in front of the data, the first ten are
//! random and the last two are the upper half of the checksum. Most programs only
//! compare the last one. With flag 0x08, which ALZip does not use, it is said to
//! come from the time instead. The packed size does not include the twelve bytes.
//!
//! # Volumes
//!
//! `name.alz` is continued in `name.a00`, `name.a01` to `name.a99`, then
//! `name.b00` and so on up to `name.z99`. Every volume has the header above and
//! ends with the 16 bytes of the end record, in which all but the last volume have
//! `CLZ\x03` instead of `CLZ\x02`. What is between them, joined together, is the
//! same as in an archive that is not split. The cuts may be anywhere, even in the
//! middle of a header.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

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

mod content;
mod cutter;
mod held;
mod layout;
mod names;
mod obfuscated;
mod reader;
mod scan;
mod volumes;
mod writer;

const FORMAT_ID: &str = "alz";
const METHOD_ID_STORE: &str = "store";

/// All formats implemented by this crate.
pub fn handlers() -> Vec<Arc<dyn FormatHandler>> {
    vec![Arc::new(Alz)]
}

#[derive(Debug)]
struct Alz;

static FORMATS: [FormatInfo; 1] = [FormatInfo {
    id: FORMAT_ID,
    name: "ALZ",
    extensions: &["alz"],
    mime_types: &["application/x-alz"],
    write: Some(WriteCaps {
        // Many programs cannot read the other two.
        methods: &[
            MethodInfo {
                id: "deflate",
                name: "Deflate",
                levels: true,
            },
            MethodInfo {
                id: METHOD_ID_STORE,
                name: "Store",
                levels: false,
            },
        ],
        // There is no other cipher. This one only keeps out the curious.
        encryption: &[CipherInfo::ZIP_CRYPTO],
        ascii_passwords: true,
        volumes: true,
        edit: true,
        ..WriteCaps::NONE
    }),
}];

impl FormatHandler for Alz {
    fn formats(&self) -> &'static [FormatInfo] {
        &FORMATS
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        let format = &FORMATS[0];
        if !probe.starts_with(&layout::VOLUME) {
            // The beginning may be damaged.
            let has_member = || {
                let mut windows = probe.head.windows(layout::MEMBER.len());
                windows.any(|w| w == layout::MEMBER)
            };
            return (probe.has_extension(format.extensions) && has_member())
                .then_some((format, Confidence::NAME_ONLY));
        }
        let first_record = layout::VOLUME_HEADER_LEN as usize;
        let known = [layout::MEMBER, layout::END, layout::COMMENTS];
        let confidence = if known.iter().any(|s| probe.has_at(first_record, s)) {
            Confidence::CERTAIN
        } else if probe.has_at(4, &layout::VERSION.to_le_bytes()) {
            // Later volumes begin in the middle of something.
            Confidence::STRONG
        } else {
            Confidence::WEAK
        };
        Some((format, confidence))
    }

    fn open(
        &self,
        _format: &'static FormatInfo,
        input: Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        Ok(Box::new(reader::AlzReader::open(input, options, ctx)?))
    }

    fn create(
        &self,
        _format: &'static FormatInfo,
        output: Output,
        options: &CreateOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveWriter>> {
        Ok(Box::new(writer::AlzWriter::create(output, options, ctx)?))
    }

    fn embedded_magic(&self) -> &'static [&'static [u8]] {
        &[b"ALZ\x01\x0a\x00\x00\x00"]
    }

    fn first_volume(&self, path: &Path) -> Option<PathBuf> {
        volumes::first_volume(path)
    }

    fn volume_name(&self, path: &Path, index: u32, _count: u32) -> PathBuf {
        volumes::volume_path(path, index)
    }
}
