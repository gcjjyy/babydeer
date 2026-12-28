//! Files that the file system has compressed ("decmpfs"), as macOS does with the files
//! of the system and its applications.
//!
//! Such a file looks empty. Its attribute `com.apple.decmpfs` begins with a header
//! (little-endian, unlike most of what surrounds it):
//!
//! ```text
//! 0 "fpmc"   4 u32 kind   8 u64 length of the file   16 the data, if it is small
//! ```
//!
//! Otherwise the data is in the resource fork, in blocks of 64 KiB before compression.
//! With kind 4 the blocks are in a resource, whose head has big-endian numbers:
//!
//! ```text
//! 0 u32 position of the resource, there: u32 length, then the table
//! table: u32 number of blocks, for each u32 position in the table's own terms, u32 length
//! ```
//!
//! With the later kinds the fork begins with `u32` positions of the blocks, one more
//! than there are, so that the last one is the end of the last block. A block may be
//! followed by remains of older data.
//!
//! A block that does not shrink is stored behind one byte that cannot begin compressed
//! data. Apple only documents the header, in the file `bsd/sys/decmpfs.h` of
//! [xnu](https://github.com/apple-oss-distributions/xnu); the kinds are known from other
//! readers such as [libarchive](https://github.com/libarchive/libarchive) and
//! [apfs-fuse](https://github.com/sgan81/apfs-fuse).

use std::sync::Arc;

use babydeer_codecs::{lzbitmap, lzfse};
use babydeer_core::{
    Error, Result,
    mapped::Blocks,
    source::{SharedSource, SourceExt},
};

use crate::{fields::Fields, inflate};

pub(crate) const ATTRIBUTE: &str = "com.apple.decmpfs";
pub(crate) const HEADER_LEN: usize = 16;

const BLOCK_LEN: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Method {
    /// Kind 1, the only one without a marker byte.
    Plain,
    Stored,
    Zlib,
    Lzvn,
    Lzfse,
    Lzbitmap,
}

/// What the attribute says about a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Header {
    kind: u32,
    pub size: u64,
}

impl Header {
    pub fn read(attribute: &[u8]) -> Result<Self> {
        if attribute.len() < HEADER_LEN || !attribute.starts_with(b"fpmc") {
            let error = "the description of a compressed file is damaged";
            return Err(Error::corrupt(error));
        }
        Ok(Header {
            kind: attribute.u32_le(4),
            size: attribute.u64_le(8),
        })
    }

    fn method(self) -> Option<Method> {
        Some(match self.kind {
            1 => Method::Plain,
            3 | 4 => Method::Zlib,
            7 | 8 => Method::Lzvn,
            9 | 10 => Method::Stored,
            11 | 12 => Method::Lzfse,
            13 | 14 => Method::Lzbitmap,
            _ => return None,
        })
    }

    pub fn is_in_resource_fork(self) -> bool {
        matches!(self.kind, 4 | 8 | 10 | 12 | 14)
    }

    /// Name of the method for people.
    pub fn method_name(self) -> Option<&'static str> {
        Some(match self.method()? {
            Method::Plain | Method::Stored => "Store",
            Method::Zlib => "Deflate",
            Method::Lzvn => "LZVN",
            Method::Lzfse => "LZFSE",
            Method::Lzbitmap => "LZBITMAP",
        })
    }

    /// The unpacked file. `stored` is the resource fork, or else what follows the header
    /// in the attribute.
    pub fn open(self, stored: SharedSource) -> Result<SharedSource> {
        let method = self.method().ok_or_else(|| match self.kind {
            0x8000_0001 | 0x8000_0002 => {
                Error::unsupported_method("the content of the file is only in the cloud")
            }
            kind => Error::unsupported_method(format!("file system compression {kind:#x}")),
        })?;
        if self.size == 0 {
            return Ok(Arc::new(Vec::new()));
        }
        if !self.is_in_resource_fork() {
            let len = usize::try_from(self.size)
                .ok()
                .filter(|&len| len <= BLOCK_LEN);
            let len = len.ok_or_else(|| damaged("it is longer than possible"))?;
            let packed = stored.read_up_to_at(0, MAX_PACKED_LEN)?;
            return Ok(Arc::new(unpack(method, &packed, len)?));
        }
        // The table is read piece by piece: the length of the file, and with it that of
        // the table, may be made up.
        let table = match self.kind {
            4 => Table::of_resource(&stored, self.size.div_ceil(BLOCK_LEN as u64))?,
            _ => Table::Ends,
        };
        let size = self.size;
        Ok(Arc::new(Blocks::new(size, BLOCK_LEN, move |index| {
            let (at, packed_len) = table.find(&stored, index as u64)?;
            if packed_len as usize > MAX_PACKED_LEN {
                return Err(damaged("a block is longer than possible"));
            }
            let packed = stored.read_vec_at(at, packed_len as usize)?;
            let left = size - index as u64 * BLOCK_LEN as u64;
            unpack(method, &packed, left.min(BLOCK_LEN as u64) as usize)
        })))
    }
}

/// Where the blocks are in the resource fork.
#[derive(Clone, Copy)]
enum Table {
    /// Kind 4: positions and lengths, in the resource that begins here.
    Resource { start: u64 },
    /// The later kinds.
    Ends,
}

impl Table {
    fn of_resource(fork: &SharedSource, blocks: u64) -> Result<Self> {
        let start = u64::from(fork.read_vec_at(0, 4)?.u32_be(0)) + 4;
        let count = fork.read_vec_at(start, 4)?.u32_le(0);
        match u64::from(count) == blocks {
            true => Ok(Table::Resource { start }),
            false => Err(damaged("the number of blocks is wrong")),
        }
    }

    /// Position and length of a block.
    fn find(self, fork: &SharedSource, index: u64) -> Result<(u64, u32)> {
        match self {
            Table::Resource { start } => {
                let entry = fork.read_vec_at(start + 4 + 8 * index, 8)?;
                Ok((start + u64::from(entry.u32_le(0)), entry.u32_le(4)))
            }
            Table::Ends => {
                let entry = fork.read_vec_at(4 * index, 8)?;
                let (at, end) = (entry.u32_le(0), entry.u32_le(4));
                let len = end.checked_sub(at);
                let len = len.ok_or_else(|| damaged("its blocks are not in order"))?;
                Ok((at.into(), len))
            }
        }
    }
}

/// Remains of older data can make a block longer than the data it holds.
const MAX_PACKED_LEN: usize = 2 * BLOCK_LEN;

fn unpack(method: Method, packed: &[u8], len: usize) -> Result<Vec<u8>> {
    let first = packed.first().ok_or_else(|| damaged("a block is empty"))?;
    let is_stored = match method {
        Method::Plain | Method::Stored => true,
        Method::Zlib | Method::Lzbitmap => first & 0x0f == 0x0f,
        Method::Lzvn => *first == 0x06,
        Method::Lzfse => *first == 0xff,
    };
    if is_stored {
        let data = if method == Method::Plain {
            packed
        } else {
            &packed[1..]
        };
        let data = data
            .get(..len)
            .ok_or_else(|| damaged("a block is too short"))?;
        return Ok(data.to_vec());
    }
    let data = match method {
        Method::Lzvn => lzfse::decompress_lzvn(packed, len)?,
        Method::Lzfse => lzfse::decompress(packed, len)?,
        Method::Lzbitmap => lzbitmap::decompress(packed, len)?,
        _ => inflate::zlib(packed, len)?,
    };
    if data.len() != len {
        return Err(damaged("a block has the wrong length"));
    }
    Ok(data)
}

/// For files that are marked as compressed, but have no attribute that says how.
pub(crate) fn missing() -> Error {
    damaged("its description is missing")
}

fn damaged(why: &str) -> Error {
    Error::corrupt(format!("the compressed file is damaged: {why}"))
}
