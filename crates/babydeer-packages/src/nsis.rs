//! Installers made with NSIS, the Nullsoft Scriptable Install System.
//!
//! Sources: the program that is part of every installer, `Source/exehead` of NSIS
//! (<https://nsis.sourceforge.io>, zlib licence), and for the changes made by the
//! Unicode edition of Jim Park and by older versions the crate
//! [`nsis`](https://crates.io/crates/nsis) (Apache-2.0).
//!
//! # Layout
//!
//! An installer is a program for Windows with the data behind its last section, at a
//! multiple of 512. All numbers are little-endian.
//!
//! | First header | |
//! |---|---|
//! | 0 u32 | flags: 1 uninstaller, 2 silent, 4 without checksum, 8 checksum required |
//! | 4 | EF BE AD DE, `NullsoftInst` |
//! | 20 u32 | unpacked length of the header with the script |
//! | 24 u32 | length of everything from here on, including the checksum |
//! | 28 | data |
//!
//! The last four bytes are the CRC-32 of the file from byte 512 up to there. A signature
//! may follow.
//!
//! The data consists of *items*, of which the script is the first one. Each begins with its
//! length (u32). There are two kinds of installers:
//!
//! * Every item is packed by itself. The highest bit of the length is set if it is packed.
//! * Solid: all items together, with their lengths, are one packed stream. The size of a file
//!   is only known when the stream has been unpacked up to there.
//!
//! Nothing says which method was used, but the data tells:
//!
//! | Beginning | Method |
//! |---|---|
//! | the length of the header | not packed |
//! | `5D 00 00`, u16, `00` | LZMA: a byte with the parameters, u32 size of the dictionary, stream |
//! | `00` or `01`, then as above | LZMA, for `01` with the filter for x86 programs |
//! | `31`, a byte below `0E` | bzip2 [without its headers](babydeer_codecs::dlz) |
//! | anything else | Deflate |
//!
//! | Script | |
//! |---|---|
//! | 0 u32 | flags |
//! | 4 | eight times position and number of records (u32 each, in 64-bit programs u64 and u32): pages, sections, instructions, strings, language tables, colours, font, data |
//!
//! | Instruction | |
//! |---|---|
//! | 0 u32 | what to do |
//! | 4 u32 × 6 | parameters |
//!
//! These are of interest:
//!
//! | | | Parameters |
//! |---|---|---|
//! | 11 | create a folder | name; not 0: files go there from now on |
//! | 20 | unpack a file | flags, name, position of the item, time as in Windows (lower half first) |
//! | 25 | set a variable | variable, value, two numbers that cut out a part |
//! | 62 | write the uninstaller | name, position of the item with its icons, their length |
//!
//! Names are numbers of the character in the block of strings where they begin, and end
//! with a zero. Installers for Unicode have UTF-16, which shows in the first string, an empty
//! one. Special characters stand for what is only known when the installer runs:
//!
//! | | NSIS 3 | NSIS 2 | Jim Park |
//! |---|---|---|---|
//! | text in the language of the user | 1 | FF | E003 |
//! | folder of Windows | 2 | FE | E002 |
//! | variable | 3 | FD | E001 |
//! | the next character is none of these | 4 | FC | E000 |
//!
//! The first three are followed by a number, in two bytes or one character of UTF-16, of
//! which the lower seven bits of each byte count. For folders of Windows the bytes are two
//! CSIDL numbers.
//!
//! The uninstaller is a copy of the program in front with other icons and data of its own. The
//! first item has the icons, each with its length and position (u32 each), up to a zero. The
//! next one has the data.
//!
//! # What is shown
//!
//! The folder the user chooses, `$INSTDIR`, is the top. Others keep the name that they have
//! in the script, such as `$PLUGINSDIR` for the helpers of the installer itself. The script is
//! only followed from the first instruction to the last, without its conditions. That
//! gives the right folder nearly always, but there can be several files with the same name,
//! for different versions of Windows.

mod container;
mod reader;
mod script;

use babydeer_core::{
    Ctx, Result,
    format::{Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe},
    reader::ArchiveReader,
};

/// Installers of NSIS.
#[derive(Debug)]
pub(crate) struct Nsis;

static FORMATS: [FormatInfo; 1] = [FormatInfo {
    id: "nsis",
    name: "NSIS installer",
    // Most programs are something else.
    extensions: &[],
    mime_types: &[],
    write: None,
}];

impl FormatHandler for Nsis {
    fn formats(&self) -> &'static [FormatInfo] {
        &FORMATS
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        let is_program = probe.starts_with(b"MZ");
        let found = match is_program {
            true => container::FirstHeader::find(probe.source, probe.head),
            false => container::FirstHeader::parse(probe.head, 0),
        };
        found.map(|_| (&FORMATS[0], Confidence::CERTAIN))
    }

    fn open(
        &self,
        _format: &'static FormatInfo,
        input: Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        Ok(Box::new(reader::NsisReader::open(
            &input.source,
            options,
            ctx,
        )?))
    }

    fn embedded_magic(&self) -> &'static [&'static [u8]] {
        &[container::MAGIC]
    }

    fn embedded_magic_offset(&self) -> usize {
        4
    }
}
