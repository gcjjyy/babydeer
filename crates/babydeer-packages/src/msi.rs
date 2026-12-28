//! MSI, packages of the Windows Installer, and other [compound files](crate::compound).
//!
//! Sources: Microsoft's description of the tables
//! (<https://learn.microsoft.com/windows/win32/msi/database-tables>), and for the way they are
//! stored the crate `msi` (<https://github.com/mdsteele/rust-msi>).
//!
//! # Layout
//!
//! A package is a database. Each table is a stream, and cabinets with the files are streams, too,
//! or files next to the package. The names of streams are packed, see [`decode_name`]. How
//! tables are stored is described in [`tables`].
//!
//! These tables tell where files belong:
//!
//! * `File`: key, component, name, size, attributes, and a sequence number
//! * `Component`: key and directory
//! * `Directory`: key, key of the parent, name
//! * `Media`: last sequence number and cabinet. A cabinet with `#` in front is a stream. Files
//!   are in the first medium whose last number is not smaller than theirs.
//!
//! Names have two forms, `SHORT~1.TXT|Long name.txt`. Those of directories can also have two
//! parts, `target:source`, where a dot stands for the parent directory. In the cabinet, files
//! are called by their keys.
//!
//! Merge modules (MSM) have a single cabinet called `MergeModule.CABinet`. Patches (MSP) hold
//! changes for tables and files, which are of no use without the package they are made for, so
//! only their streams are shown.

mod reader;
mod tables;

use babydeer_core::{
    Ctx, Result,
    format::{Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe},
    reader::ArchiveReader,
};

use crate::compound::MAGIC;

/// Installer packages, and all other compound files.
#[derive(Debug)]
pub(crate) struct Msi;

static FORMATS: [FormatInfo; 2] = [
    FormatInfo {
        id: "msi",
        name: "Windows Installer package",
        extensions: &["msi", "msm", "msp"],
        mime_types: &["application/x-msi"],
        write: None,
    },
    FormatInfo {
        id: "compound",
        name: "Compound file",
        extensions: &["cfb"],
        mime_types: &["application/x-ole-storage"],
        write: None,
    },
];

/// The class of the root begins with one of these in packages, patches and transforms.
const CLASSES: [u32; 3] = [0x000c_1082, 0x000c_1084, 0x000c_1086];

fn is_package(class: [u8; 16]) -> bool {
    let [a, b, c, d, rest @ ..] = class;
    let is_known = CLASSES.contains(&u32::from_le_bytes([a, b, c, d]));
    is_known && rest == [0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46]
}

impl FormatHandler for Msi {
    fn formats(&self) -> &'static [FormatInfo] {
        &FORMATS
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        if !probe.starts_with(MAGIC) {
            return None;
        }
        // What it is has to be found out from the directory, which can be anywhere.
        let is_named = probe.has_extension(FORMATS[0].extensions);
        let class = crate::compound::class(probe.source);
        let format = match class.map_or(is_named, is_package) {
            true => &FORMATS[0],
            false => &FORMATS[1],
        };
        Some((format, Confidence::CERTAIN))
    }

    fn open(
        &self,
        format: &'static FormatInfo,
        input: Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        reader::open(format, &input, options, ctx)
    }
}

/// Names of streams have at most 31 characters. To get more into them, two characters that are
/// letters, digits, dots or underscores are packed into one. `None` is returned for names
/// that are not packed, and otherwise the name and whether it is that of a table.
fn decode_name(name: &[u16]) -> Option<(String, bool)> {
    const TABLE: u16 = 0x4840;
    let is_table = name.first() == Some(&TABLE);
    let name = &name[usize::from(is_table)..];
    let is_packed = |unit: &u16| (0x3800..0x4840).contains(unit);
    if !is_table && !name.iter().any(is_packed) {
        return None;
    }
    let letter = |number: u16| {
        const LETTERS: &[u8; 64] =
            b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz._";
        u16::from(LETTERS[usize::from(number & 63)])
    };
    let mut units = Vec::with_capacity(2 * name.len());
    for &unit in name {
        match unit {
            0x3800..0x4800 => units.extend([letter(unit - 0x3800), letter((unit - 0x3800) >> 6)]),
            0x4800..0x4840 => units.push(letter(unit - 0x4800)),
            _ => units.push(unit),
        }
    }
    Some((String::from_utf16_lossy(&units), is_table))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_names() {
        let decode = |name: &[u16]| decode_name(name);
        let columns = [0x4840, 0x3b3f, 0x43f2, 0x4438, 0x45b1];
        assert_eq!(decode(&columns), Some(("_Columns".to_owned(), true)));
        assert_eq!(
            decode(&[0x4801, b'-'.into()]),
            Some(("1-".to_owned(), false))
        );
        assert_eq!(decode(&[5, b'S'.into()]), None);
    }
}
