//! WIM, the images that Windows is installed from, also split (SWM) and as ESD files.
//!
//! Sources: "Windows Imaging File Format" by Microsoft (2007) for the older version, and what the
//! authors of wimlib (<https://wimlib.net>) found out about the newer one.
//!
//! # Layout
//!
//! All numbers are little-endian. The file consists of *resources* in any order. These are the
//! contents of files, and for each image a list of its folders and files. A resource is
//! described by 24 bytes: its length in the file (7 bytes), a byte with flags, its position
//! and its unpacked size (u64 each). The flags are 2 for the files of an image, 4 for compressed
//! data, and 10 for solid data (all in hexadecimal).
//!
//! | Header, 208 bytes | |
//! |---|---|
//! | 0 | `MSWIM\0\0\0` |
//! | 8 u32, u32 | length of the header, version: 10D00, or E00 with solid data |
//! | 16 u32 | flags: 20000 or 200000 XPRESS, 40000 LZX, 80000 LZMS |
//! | 20 u32 | length of the chunks of compressed resources |
//! | 24 | GUID, the same for all parts of a set |
//! | 40 u16, u16 | number of this part, beginning with 1, and of all parts |
//! | 44 u32 | number of images |
//! | 48, 72 | descriptions of the resources with the table and with the XML text |
//!
//! The **table** has 50 bytes for every resource: its description, u16 number of the part, u32
//! number of uses, and the SHA-1 of the unpacked data, by which files refer to it. Resources
//! with files of images are in the order of the images.
//!
//! **Compressed** resources begin with a table of the positions of all chunks but the first,
//! counted from the end of the table, as u32, or u64 if the resource has 4 GiB or more. Each
//! chunk is packed independently. One that did not become smaller is stored as it is.
//!
//! **Solid** resources hold many files. They have entries in the table with the size 4 GiB. The
//! entries around them describe files: their position is that in all solid resources of the
//! same group together, unpacked. A solid resource begins with u64 unpacked size, u32 length
//! of chunks, and u32 method (1 XPRESS, 2 LZX, 3 LZMS), followed by the packed length of every
//! chunk as u32. The chunks usually have 64 MiB.
//!
//! **Files of an image** come after a list of permissions, which begins with its length. Each
//! has a record, and the records of a folder follow each other:
//!
//! | Record | |
//! |---|---|
//! | 0 u64 | length; 8 or less at the end of the folder |
//! | 8 u32 | attributes as in Windows |
//! | 16 u64 | position of the first record in this folder |
//! | 40 u64 × 3 | times of creation, last access and last change |
//! | 64 | SHA-1 of the content |
//! | 88 | u32 kind of a link; otherwise u64 number that all names of the same file share |
//! | 96 u16 | number of streams that follow |
//! | 98 u16, u16 | lengths of the short and of the long name, which comes first, in UTF-16 |
//!
//! wimlib can add owner, group and mode of Unix (u32 each) behind the names, after the number
//! 337DD873 and their length.
//!
//! A stream has u64 length, u64 0, the SHA-1 of the data, u16 length of its name, and the name.
//! All of them begin at multiples of 8. If a file has other streams than its content, that
//! can also be one of the streams, without a name. Links have their target in the first of them.
//!
//! **Split images** are called `name.swm`, `name2.swm` and so on. The first part has the images,
//! and each part has a table of its own resources.
//!
//! wimlib can also write images that are read without seeking. They begin with `WLPWM\0\0\0`, and
//! only the second header at the end is complete. In front of every chunk is its packed length
//! (u32), and the table of the chunks comes last.

mod image;
mod names;
mod reader;
mod resource;
mod table;

use babydeer_core::{
    Ctx, Result,
    format::{Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe},
    reader::ArchiveReader,
};

/// Images for installing Windows.
#[derive(Debug)]
pub(crate) struct Wim;

static FORMATS: [FormatInfo; 1] = [FormatInfo {
    id: "wim",
    name: "Windows image",
    extensions: &["wim", "esd", "swm"],
    mime_types: &["application/x-ms-wim"],
    write: None,
}];

impl FormatHandler for Wim {
    fn formats(&self) -> &'static [FormatInfo] {
        &FORMATS
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        let is_wim = table::MAGICS
            .iter()
            .any(|magic| probe.starts_with(&magic[..]));
        is_wim.then_some((&FORMATS[0], Confidence::CERTAIN))
    }

    fn open(
        &self,
        _format: &'static FormatInfo,
        input: Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        reader::open(&input, options, ctx)
    }
}
