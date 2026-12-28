//! UDIF, the usual kind of `.dmg` files: a disk in compressed pieces.
//!
//! The end of the file tells where everything is. All numbers are big-endian.
//!
//! ```text
//! last 512 bytes:   0 "koly"   4 u32 version (4)   8 u32 length (512)
//!       24 u64 position and 32 u64 length of the packed data
//!       40 u64 position and 48 u64 length of a resource fork, in old images
//!       60 u32 number of files the image is split into
//!       80 u32 kind (2: CRC-32) and 88 u32 value of the checksum of the packed data
//!      216 u64 position and 224 u64 length of a property list
//!      492 u64 number of sectors of the disk
//! ```
//!
//! The property list (XML) or the resource fork has a table `blkx` for each partition:
//!
//! ```text
//!   0 "mish"   8 u64 first sector   16 u64 number of sectors
//!  24 u64 what to add to the positions of the pieces   200 u32 number of pieces, then
//!     0 u32 kind   8 u64 first sector, from that of the table   16 u64 number of sectors
//!    24 u64 position in the packed data   32 u64 packed length
//! ```
//!
//! The kinds are listed at [`Kind`]. Sectors have 512 bytes. Every piece is packed on its
//! own, usually 512 KiB or 1 MiB.
//!
//! The facts are from the documentation of
//! [libmodi](https://github.com/libyal/libmodi/blob/main/documentation/Mac%20OS%20disk%20image%20types.asciidoc),
//! in which the positions 200 and 204 are wrong.

use std::{io::Read, sync::Arc};

use babydeer_codecs::{adc, bzip2, lzfse, xz};
use babydeer_core::{
    Ctx, Error, Limits, Result,
    mapped::{Blocks, Extents, Piece},
    source::{ConcatSource, SharedSource, SourceExt},
};
use base64::Engine as _;
use quick_xml::{Reader, events::Event};

use crate::{fields::Fields, inflate};

const TRAILER_LEN: u64 = 512;
const SECTOR: u64 = 512;

/// Property lists have a few hundred KB even for very large images.
const MAX_LIST_LEN: u64 = 256 << 20;

/// How a piece of the disk is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Zeros,
    Stored,
    Adc,
    Zlib,
    Bzip2,
    Lzfse,
    Xz,
}

impl Kind {
    fn new(number: u32) -> Result<Self> {
        Ok(match number {
            // The second one stands for space that is not in use.
            0 | 2 => Kind::Zeros,
            1 => Kind::Stored,
            0x8000_0004 => Kind::Adc,
            0x8000_0005 => Kind::Zlib,
            0x8000_0006 => Kind::Bzip2,
            0x8000_0007 => Kind::Lzfse,
            0x8000_0008 => Kind::Xz,
            _ => {
                let error = format!("a disk image with the compression {number:#x}");
                return Err(Error::unsupported_method(error));
            }
        })
    }

    fn name(self) -> Option<&'static str> {
        Some(match self {
            Kind::Zeros | Kind::Stored => return None,
            Kind::Adc => "ADC",
            Kind::Zlib => "zlib",
            Kind::Bzip2 => "bzip2",
            Kind::Lzfse => "LZFSE",
            Kind::Xz => "LZMA",
        })
    }
}

struct Chunk {
    kind: Kind,
    /// Place on the disk.
    start: u64,
    len: u64,
    /// Place in the file.
    at: u64,
    packed_len: u64,
}

/// An unpacked image.
pub(super) struct Udif {
    pub disk: SharedSource,
    /// The method.
    pub variant: Option<&'static str>,
    pub checksum: Option<Checksum>,
}

/// Protects the packed data. Some of the methods have no checksums of their own.
#[derive(Clone)]
pub(super) struct Checksum {
    data: SharedSource,
    crc: u32,
}

impl Checksum {
    pub fn verify(&self, ctx: &Ctx) -> Result<()> {
        let mut data = self.data.cursor();
        let mut buffer = vec![0; 256 << 10];
        let mut hasher = crc32fast::Hasher::new();
        loop {
            ctx.check_cancelled()?;
            match data.read(&mut buffer)? {
                0 => break,
                n => hasher.update(&buffer[..n]),
            }
        }
        match hasher.finalize() == self.crc {
            true => Ok(()),
            false => Err(Error::checksum("the checksum of the disk image is wrong")),
        }
    }
}

/// The last sector, if it is that of an image.
pub(super) fn trailer(file: &SharedSource) -> Result<Option<Vec<u8>>> {
    let at = file.size().saturating_sub(TRAILER_LEN);
    let trailer = file.read_up_to_at(at, TRAILER_LEN as usize)?;
    let is_trailer = trailer.starts_with(b"koly\0\0\0\x04\0\0\x02\0");
    Ok(is_trailer.then_some(trailer))
}

pub(super) fn open(file: &SharedSource, trailer: &[u8], ctx: &Ctx) -> Result<Udif> {
    const CRC_32: u32 = 2;
    let parts = trailer.u32_be(60);
    if parts > 1 {
        let error = format!("a disk image that is split into {parts} files (.dmgpart)");
        return Err(Error::unsupported_format(error));
    }
    let (data_at, data_len) = (trailer.u64_be(24), trailer.u64_be(32));
    let outside = || Error::truncated("a part of the disk image is missing");
    let data = file.slice(data_at, data_len).map_err(|_| outside())?;

    let part = |at: usize| -> Result<Option<Vec<u8>>> {
        let (start, len) = (trailer.u64_be(at), trailer.u64_be(at + 8));
        if len > MAX_LIST_LEN {
            return Err(Error::corrupt("the tables of the disk image are too large"));
        }
        ctx.limits().check_decoder_memory(len)?;
        match len {
            0 => Ok(None),
            len => file.read_vec_at(start, len as usize).map(Some),
        }
    };
    let tables = match (part(216)?, part(40)?) {
        (Some(list), _) => tables_of_list(&list)?,
        (None, Some(fork)) => tables_of_fork(&fork)?,
        (None, None) => return Err(Error::corrupt("the disk image has no tables")),
    };

    let mut chunks = Vec::new();
    for table in &tables {
        read_table(table, data_at, &mut chunks)?;
        ctx.limits()
            .check_decoder_memory((chunks.len() * size_of::<Chunk>()) as u64)?;
    }
    chunks.sort_by_key(|chunk| chunk.start);
    let variant = chunks.iter().map(|chunk| chunk.kind).max();
    let sectors = trailer.u64_be(492);
    let disk = disk(file, chunks, sectors.saturating_mul(SECTOR), ctx)?;
    let has_checksum = trailer.u32_be(80) == CRC_32 && data_len > 0;
    Ok(Udif {
        disk,
        variant: variant.and_then(Kind::name),
        checksum: has_checksum.then(|| Checksum {
            data,
            crc: trailer.u32_be(88),
        }),
    })
}

fn read_table(table: &[u8], data_at: u64, chunks: &mut Vec<Chunk>) -> Result<()> {
    const CHUNKS_AT: usize = 204;
    const CHUNK_LEN: usize = 40;
    const COMMENT: u32 = 0x7fff_fffe;
    const END: u32 = 0xffff_ffff;
    let broken = || Error::corrupt("a table of the disk image is damaged");
    let count = table.u32_be(200) as usize;
    let records = table.get(CHUNKS_AT..).unwrap_or_default();
    let records = records.as_chunks::<CHUNK_LEN>().0;
    if !table.starts_with(b"mish") || records.len() < count {
        return Err(broken());
    }
    let (first, base) = (table.u64_be(8), table.u64_be(24));
    for record in &records[..count] {
        let number = record.u32_be(0);
        let sectors = record.u64_be(16);
        if matches!(number, COMMENT | END) || sectors == 0 {
            continue;
        }
        let kind = Kind::new(number)?;
        let place = || {
            let start = first.checked_add(record.u64_be(8))?.checked_mul(SECTOR)?;
            let len = sectors.checked_mul(SECTOR)?;
            start.checked_add(len)?;
            let at = data_at.checked_add(base)?.checked_add(record.u64_be(24))?;
            at.checked_add(record.u64_be(32))?;
            Some((start, len, at))
        };
        let (start, len, at) = place().ok_or_else(broken)?;
        chunks.push(Chunk {
            kind,
            start,
            len,
            at,
            packed_len: record.u64_be(32),
        });
    }
    Ok(())
}

/// Put the pieces together. What is unpacked is thought of as standing behind the file, so
/// that the disk consists of pieces of a single source.
fn disk(file: &SharedSource, chunks: Vec<Chunk>, len: u64, ctx: &Ctx) -> Result<SharedSource> {
    const MAX_CHUNK_LEN: u64 = 64 << 20;
    let mut pieces = Vec::with_capacity(chunks.len());
    let mut packed = Vec::new();
    let mut ends = Vec::new();
    let mut end = 0;
    let mut unpacked_len = 0u64;
    for chunk in chunks {
        let gap = chunk.start.checked_sub(end);
        let gap = gap.ok_or_else(|| Error::corrupt("two parts of the disk image overlap"))?;
        pieces.push(Piece::Zeros { len: gap });
        end = chunk.start + chunk.len;
        match chunk.kind {
            Kind::Zeros => pieces.push(Piece::Zeros { len: chunk.len }),
            Kind::Stored => {
                let stored = chunk.packed_len.min(chunk.len);
                if chunk.at + stored > file.size() {
                    return Err(Error::truncated("a part of the disk image is missing"));
                }
                pieces.push(Piece::Data {
                    at: chunk.at,
                    len: stored,
                });
                pieces.push(Piece::Zeros {
                    len: chunk.len - stored,
                });
            }
            _ => {
                if chunk.len > MAX_CHUNK_LEN || chunk.packed_len > 2 * MAX_CHUNK_LEN {
                    let error = "a part of the disk image is impossibly large";
                    return Err(Error::corrupt(error));
                }
                // It may be at the place where the program is that needs it, too.
                ctx.limits()
                    .check_decoder_memory(chunk.len + chunk.packed_len)?;
                pieces.push(Piece::Data {
                    at: file.size().saturating_add(unpacked_len),
                    len: chunk.len,
                });
                unpacked_len = unpacked_len.saturating_add(chunk.len);
                ends.push(unpacked_len);
                packed.push(chunk);
            }
        }
    }
    pieces.push(Piece::Zeros {
        len: len.saturating_sub(end),
    });
    let (source, limits) = (Arc::clone(file), *ctx.limits());
    let unpacked = Blocks::with_ends(ends, move |index| {
        let chunk = packed
            .get(index)
            .ok_or_else(|| Error::internal("there is no such part of a disk image"))?;
        unpack(&source, chunk, &limits)
    });
    let both = ConcatSource::new(vec![Arc::clone(file), Arc::new(unpacked)]);
    Ok(Arc::new(Extents::new(Arc::new(both), pieces)?))
}

fn unpack(file: &SharedSource, chunk: &Chunk, limits: &Limits) -> Result<Vec<u8>> {
    let packed = file.read_vec_at(chunk.at, chunk.packed_len as usize)?;
    let len = chunk.len as usize;
    // One byte more shows that there is too much.
    let read = |decoder: &mut dyn Read| -> Result<Vec<u8>> {
        let mut data = Vec::with_capacity(len + 1);
        decoder.take(chunk.len + 1).read_to_end(&mut data)?;
        Ok(data)
    };
    let damaged = |error: Error| {
        let message = "a part of the disk image cannot be unpacked";
        match error.is_fatal() {
            true => error,
            false => Error::corrupt(message).with_source(error),
        }
    };
    let data = match chunk.kind {
        Kind::Adc => adc::decompress(&packed, len)?,
        Kind::Lzfse => lzfse::decompress(&packed, len)?,
        Kind::Zlib => inflate::zlib(&packed, len)?,
        Kind::Bzip2 => read(&mut bzip2::Decoder::new(&packed[..], 1)).map_err(damaged)?,
        Kind::Xz => {
            let mut decoder = xz::Decoder::new(Arc::new(packed), None, 1, limits);
            read(&mut decoder).map_err(damaged)?
        }
        Kind::Zeros | Kind::Stored => return Err(Error::internal("this part is not packed")),
    };
    match data.len() == len {
        true => Ok(data),
        false => Err(Error::corrupt(
            "a part of the disk image has the wrong length",
        )),
    }
}

/// The tables in a property list:
///
/// ```text
/// <key>resource-fork</key> <dict> <key>blkx</key> <array>
///   <dict> ... <key>Data</key> <data>base64</data> ... </dict> ...
/// ```
fn tables_of_list(list: &[u8]) -> Result<Vec<Vec<u8>>> {
    let broken = || Error::corrupt("the property list of the disk image is damaged");
    let text = String::from_utf8_lossy(list);
    let mut reader = Reader::from_str(&text);
    let mut tables = Vec::new();
    let mut depth = 0usize;
    // The depth of the array with the tables.
    let mut array = None;
    let mut key = String::new();
    let mut content = String::new();
    loop {
        let event = reader.read_event();
        match event.map_err(|e| broken().with_source(e))? {
            Event::Start(tag) => {
                depth += 1;
                content.clear();
                if tag.name().as_ref() == "array" && key == "blkx" {
                    array = Some(depth);
                }
            }
            Event::Text(text) => content.push_str(&text.xml10_content()),
            Event::End(tag) => {
                match tag.name().as_ref() {
                    "key" => key = content.trim().to_owned(),
                    "data" if array.is_some() && key == "Data" => {
                        content.retain(|c| !c.is_ascii_whitespace());
                        let table = base64::engine::general_purpose::STANDARD.decode(&content);
                        tables.push(table.map_err(|e| broken().with_source(e))?);
                    }
                    "array" if array == Some(depth) => array = None,
                    _ => {}
                }
                content.clear();
                depth = depth.checked_sub(1).ok_or_else(broken)?;
            }
            Event::Eof => break,
            _ => {}
        }
    }
    match depth {
        0 => Ok(tables),
        _ => Err(broken()),
    }
}

/// The tables in a resource fork, as programs of the classic Mac OS knew it:
///
/// ```text
/// 0 u32 position of the data   4 u32 position of the map
/// map   24 u16 position of the list of types, from the map
/// types  0 u16 number less 1, then u32 type, u16 number less 1, u16 position of the
///          list of references, from that of the types
/// reference   4 u8 attributes, u24 position in the data, there: u32 length
/// ```
fn tables_of_fork(fork: &[u8]) -> Result<Vec<Vec<u8>>> {
    const REFERENCE_LEN: usize = 12;
    let (data, map) = (fork.u32_be(0) as usize, fork.u32_be(4) as usize);
    let types = map.saturating_add(fork.u16_be(map.saturating_add(24)).into());
    let count = usize::from(fork.u16_be(types)) + 1;
    let mut tables = Vec::new();
    for index in 0..count {
        let entry = fork.part(types.saturating_add(2 + 8 * index), 8);
        if entry.part(0, 4) != b"blkx" {
            continue;
        }
        let references = types.saturating_add(entry.u16_be(6).into());
        for number in 0..=usize::from(entry.u16_be(4)) {
            let reference = references.saturating_add(REFERENCE_LEN * number);
            let at = fork.u32_be(reference.saturating_add(4)) & 0xff_ffff;
            let at = data.saturating_add(at as usize);
            let len = fork.u32_be(at) as usize;
            tables.push(fork.part(at.saturating_add(4), len).to_vec());
        }
    }
    match tables.is_empty() {
        true => Err(Error::corrupt(
            "the resource fork of the disk image is damaged",
        )),
        false => Ok(tables),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_tables_of_partitions_are_taken_from_a_list() {
        let list = br#"<?xml version="1.0" encoding="UTF-8"?>
            <!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://example.com">
            <plist version="1.0"><dict><key>resource-fork</key><dict>
            <key>blkx</key><array>
              <dict><key>Attributes</key><string>0x0050</string><key>Data</key><data>
                bWlz
                aA==</data><key>ID</key><string>-1</string></dict>
              <dict><key>Data</key><data>YQ==</data></dict>
            </array>
            <key>plst</key><array><dict><key>Data</key><data>AAAA</data></dict></array>
            </dict></dict></plist>"#;
        assert_eq!(tables_of_list(list).unwrap(), [&b"mish"[..], b"a"]);
        assert!(tables_of_list(&list[..300]).is_err());
        assert!(tables_of_list(b"<a></b>").is_err());
    }

    #[test]
    fn tables_in_a_resource_fork() {
        let mut fork = vec![0; 16];
        fork[3] = 16;
        fork.extend(b"\0\0\0\x03one\0\0\0\x05three");
        fork[7] = fork.len() as u8;
        let mut map = vec![0; 28];
        map[25] = 28;
        map.extend(b"\0\x01plst\0\0\0\x20blkx\0\x01\0\x12");
        map.extend(b"\0\0\xff\xff\0\0\0\0\0\0\0\0\0\x01\xff\xff\0\0\0\x07\0\0\0\0");
        fork.extend(map);
        assert_eq!(tables_of_fork(&fork).unwrap(), [&b"one"[..], b"three"]);
        for len in 0..fork.len() {
            let _ = tables_of_fork(&fork[..len]);
        }
    }
}
