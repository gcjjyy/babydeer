//! Unpacking single blocks.

use std::io::Read;

use babydeer_codecs::{lzo, zstd};
use babydeer_core::{Error, Limits, Result};
use flate2::{Decompress, FlushDecompress, Status};
use lzma_rust2::{LzmaReader, XzReader};

use crate::fields::Fields;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Compression {
    Zlib,
    Lzma,
    Lzo,
    Xz,
    Lz4,
    Zstd,
}

impl Compression {
    pub fn new(number: u16) -> Option<Self> {
        Some(match number {
            1 => Compression::Zlib,
            2 => Compression::Lzma,
            3 => Compression::Lzo,
            4 => Compression::Xz,
            5 => Compression::Lz4,
            6 => Compression::Zstd,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Compression::Zlib => "Deflate",
            Compression::Lzma => "LZMA",
            Compression::Lzo => "LZO",
            Compression::Xz => "XZ",
            Compression::Lz4 => "LZ4",
            Compression::Zstd => "Zstandard",
        }
    }

    /// Unpack a block that has at most `max` bytes.
    pub fn unpack(self, data: &[u8], max: usize, limits: &Limits) -> Result<Vec<u8>> {
        let corrupt = |_| Error::corrupt(format!("the {} data is damaged", self.name()));
        let mut out = Vec::new();
        match self {
            Compression::Zlib => {
                out.reserve_exact(max);
                let status = Decompress::new(true)
                    .decompress_vec(data, &mut out, FlushDecompress::Finish)
                    .map_err(|e| Error::corrupt(format!("the Deflate data is damaged: {e}")))?;
                if status != Status::StreamEnd {
                    return Err(Error::corrupt("a block has not the size it should have"));
                }
            }
            Compression::Lzma => {
                let size = usize::try_from(data.u64_le(5)).unwrap_or(usize::MAX);
                if size > max {
                    return Err(Error::corrupt("a block has not the size it should have"));
                }
                // Everything fits into the block, whatever the header says.
                let dictionary = data.u32_le(1).min(max as u32).max(4096);
                let packed = data.get(13..).unwrap_or_default();
                let reader =
                    LzmaReader::new_with_props(packed, size as u64, data.byte(0), dictionary, None);
                // An end mark may follow, which nobody needs.
                out.resize(size, 0);
                let mut reader = reader.map_err(corrupt)?;
                reader.set_relaxed_end_condition(true);
                reader.read_exact(&mut out).map_err(corrupt)?;
            }
            Compression::Lzo => {
                out.resize(max, 0);
                let len = lzo::decompress(data, &mut out)?;
                out.truncate(len);
            }
            Compression::Xz => {
                let memory = limits.max_decoder_memory.unwrap_or(u64::MAX) >> 10;
                let memory = u32::try_from(memory).unwrap_or(u32::MAX);
                let reader = XzReader::new_mem_limit(data, false, memory);
                read_all(reader, max, &mut out).map_err(corrupt)?;
            }
            Compression::Lz4 => {
                out.resize(max, 0);
                let len = lz4_flex::block::decompress_into(data, &mut out);
                let len = len.map_err(|_| Error::corrupt("the LZ4 data is damaged"))?;
                out.truncate(len);
            }
            Compression::Zstd => read_all(zstd::Decoder::new(data, limits)?, max, &mut out)?,
        }
        Ok(out)
    }
}

fn read_all(reader: impl Read, max: usize, out: &mut Vec<u8>) -> std::io::Result<()> {
    out.reserve_exact(max + 1);
    reader.take(max as u64 + 1).read_to_end(out)?;
    match out.len() > max {
        true => Err(Error::corrupt("a block is larger than it should be").into()),
        false => Ok(()),
    }
}
