//! Finding the archive in a self-extracting program.

use std::sync::Arc;

use super::{Archive, Engine, is_conclusive};
use crate::{
    ctx::Ctx,
    error::Result,
    format::{Confidence, FormatHandler, Input, OpenOptions},
    source::{SharedSource, SourceExt},
};

/// How far to look for an archive embedded in a program.
const SCAN_LEN: u64 = 8 << 20;
/// A hostile program may be full of things that look like the beginning of an
/// archive. Give up after looking closely at so many of them, or after so many
/// could not be opened.
const PROBES: usize = 1000;
const ATTEMPTS: usize = 32;

impl Engine {
    /// Look for an archive appended to a program (self-extracting archives).
    pub(super) fn open_embedded(
        &self,
        input: &Input,
        options: &OpenOptions,
        ctx: &Ctx,
    ) -> Result<Option<Archive>> {
        let Some(end) = program_end(&input.source) else {
            return Ok(None);
        };
        let signatures = Signatures::of(&self.handlers);
        let (mut probes, mut attempts) = (0, 0);
        // The archive usually follows the program. Programs that do not say
        // where they end, or have it among their resources, come second.
        let first_part = SCAN_LEN.min(end - 1);
        for (start, len) in [(end, SCAN_LEN), (1, first_part)] {
            let data = input.source.read_up_to_at(start, len as usize)?;
            for offset in signatures.find(&data, start) {
                ctx.check_cancelled()?;
                probes += 1;
                if probes > PROBES || attempts >= ATTEMPTS {
                    return Ok(None);
                }
                let inner = Input {
                    source: input.source.slice(offset, input.source.size() - offset)?,
                    ..input.clone()
                };
                let mut candidates = self.identify(&inner)?;
                candidates.retain(|c| c.confidence >= Confidence::STRONG);
                for candidate in candidates {
                    match self.open_as(&candidate, inner.clone(), options, ctx) {
                        Ok(mut archive) => {
                            archive.sfx_offset = offset;
                            return Ok(Some(archive));
                        }
                        Err(e) if is_conclusive(&e) => return Err(e),
                        Err(_) => attempts += 1,
                    }
                }
            }
        }
        Ok(None)
    }
}

/// What archives in a program are recognised by.
struct Signatures {
    /// Each with the number of bytes that come before it in the archive.
    list: Vec<(u64, &'static [u8])>,
    /// The bytes they begin with, which rule out most places at once.
    first_bytes: [bool; 256],
}

impl Signatures {
    fn of(handlers: &[Arc<dyn FormatHandler>]) -> Signatures {
        let mut signatures = Signatures {
            list: Vec::new(),
            first_bytes: [false; 256],
        };
        for handler in handlers {
            let before = handler.embedded_magic_offset() as u64;
            for magic in handler.embedded_magic() {
                if let Some(first) = magic.first() {
                    signatures.first_bytes[usize::from(*first)] = true;
                    signatures.list.push((before, magic));
                }
            }
        }
        signatures
    }

    /// The places in the file where an archive may begin, going by `data`, which is
    /// at `start`. Not the beginning of the file, where the program is.
    fn find<'a>(&'a self, data: &'a [u8], start: u64) -> impl Iterator<Item = u64> + 'a {
        let spots = data.iter().enumerate();
        let spots = spots.filter(|(_, byte)| self.first_bytes[usize::from(**byte)]);
        let offsets = spots.flat_map(move |(at, _)| {
            let list = self.list.iter();
            let found = list.filter(move |(_, magic)| data[at..].starts_with(magic));
            found.filter_map(move |(before, _)| (start + at as u64).checked_sub(*before))
        });
        offsets.filter(|offset| *offset > 0)
    }
}

/// Where a program ends according to its headers, or 1 if it does not say.
/// `None` if the file is not a program. An archive or something else may follow.
pub fn program_end(source: &SharedSource) -> Option<u64> {
    let head = source.read_up_to_at(0, 4).ok()?;
    let end = match head.as_slice() {
        [b'M', b'Z', ..] => windows_program_end(source),
        b"\x7fELF" => elf_program_end(source),
        // Mach-O, universal Mach-O and scripts
        [0xcf, 0xfa, 0xed, 0xfe] | [0xca, 0xfe, 0xba, 0xbe] | [b'#', b'!', ..] => None,
        _ => return None,
    };
    let plausible = 1..source.size();
    Some(end.filter(|end| plausible.contains(end)).unwrap_or(1))
}

/// The end of the last section of a PE file.
fn windows_program_end(source: &SharedSource) -> Option<u64> {
    let start = little_endian(&source.read_vec_at(0x3c, 4).ok()?);
    let header = source.read_vec_at(start, 24).ok()?;
    if !header.starts_with(b"PE\0\0") {
        return None;
    }
    let sections = little_endian(&header[6..8]) as usize;
    let table = start + 24 + little_endian(&header[20..22]);
    let table = source.read_vec_at(table, sections * 40).ok()?;
    let ends = table
        .as_chunks::<40>()
        .0
        .iter()
        .map(|section| little_endian(&section[16..20]) + little_endian(&section[20..24]));
    ends.max()
}

/// The end of the section table of an ELF file, which linkers put last.
fn elf_program_end(source: &SharedSource) -> Option<u64> {
    let header = source.read_vec_at(0, 64).ok()?;
    let big_endian = header[5] == 2;
    let number = |at: usize, len: usize| {
        let mut bytes = header[at..at + len].to_vec();
        if big_endian {
            bytes.reverse();
        }
        little_endian(&bytes)
    };
    let (table, size, count) = if header[4] == 2 {
        (number(0x28, 8), number(0x3a, 2), number(0x3c, 2))
    } else {
        (number(0x20, 4), number(0x2e, 2), number(0x30, 2))
    };
    table.checked_add(size * count)
}

fn little_endian(bytes: &[u8]) -> u64 {
    let bytes = bytes.iter().rev();
    bytes.fold(0, |number, byte| number << 8 | u64::from(*byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Arc;

    #[test]
    fn the_end_of_a_program_comes_from_its_headers() {
        let end = |data: Vec<u8>| program_end(&(Arc::new(data) as SharedSource));
        // Two sections, the second one at 0x400..0x600.
        let mut pe = vec![0; 0x800];
        pe[..2].copy_from_slice(b"MZ");
        pe[0x3c] = 0x80;
        pe[0x80..0x84].copy_from_slice(b"PE\0\0");
        pe[0x86] = 2;
        pe[0x94] = 0xf0;
        for (n, start) in [2u8, 4].into_iter().enumerate() {
            let section = 0x98 + 0xf0 + n * 40;
            pe[section + 17] = 2;
            pe[section + 21] = start;
        }
        assert_eq!(end(pe.clone()), Some(0x600));
        pe.truncate(0x600);
        assert_eq!(end(pe.clone()), Some(1), "nothing follows");
        pe.truncate(0x90);
        assert_eq!(end(pe), Some(1), "cut off");

        for (class, order, table, size, count) in [
            (2, 1, 0x28, 0x3a, 0x3c),
            (1, 1, 0x20, 0x2e, 0x30),
            (1, 2, 0x20 + 2, 0x2e + 1, 0x30 + 1),
        ] {
            let mut elf = vec![0; 0x900];
            elf[..6].copy_from_slice(&[0x7f, b'E', b'L', b'F', class, order]);
            elf[table + usize::from(order == 1)] = 5;
            elf[size] = 64;
            elf[count] = 4;
            assert_eq!(end(elf), Some(0x600), "class {class}, order {order}");
        }
        assert_eq!(end(b"#!/bin/sh\nexit\n".to_vec()), Some(1));
        assert_eq!(end(b"text".to_vec()), None);
        assert_eq!(end(Vec::new()), None);
    }
}
