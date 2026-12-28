//! Metadata blocks, and what is stored in them.

use std::{collections::HashMap, sync::Arc};

use babydeer_core::{
    Ctx, Error, Result,
    source::{SharedSource, SourceExt},
};

use super::compression::Compression;
use crate::fields::Fields;

/// Unpacked size of a metadata block.
const BLOCK_LEN: usize = 8192;
const NOT_COMPRESSED: u16 = 0x8000;

/// A block and the position of the one that follows.
type Block = (Arc<Vec<u8>>, u64);

/// Metadata blocks by their position. All are kept, as folders and inodes refer to each other
/// in any order.
pub(super) struct Metadata<'a> {
    pub source: &'a SharedSource,
    pub compression: Compression,
    pub ctx: &'a Ctx,
    blocks: HashMap<u64, Block>,
    /// What was made of them so far.
    memory: u64,
}

impl<'a> Metadata<'a> {
    pub fn new(source: &'a SharedSource, compression: Compression, ctx: &'a Ctx) -> Self {
        Metadata {
            source,
            compression,
            ctx,
            blocks: HashMap::new(),
            memory: 0,
        }
    }

    /// Note that a list takes up `len` more bytes. A few bytes of an image can stand
    /// for a lot of metadata.
    pub fn take_memory(&mut self, len: usize) -> Result<()> {
        self.memory = self.memory.saturating_add(len as u64);
        self.ctx.limits().check_decoder_memory(self.memory)
    }

    fn block(&mut self, at: u64) -> Result<Block> {
        if let Some((data, next)) = self.blocks.get(&at) {
            return Ok((Arc::clone(data), *next));
        }
        self.ctx.check_cancelled()?;
        let header = self.source.read_vec_at(at, 2)?.u16_le(0);
        let len = usize::from(header & !NOT_COMPRESSED);
        let packed = self.source.read_vec_at(at + 2, len)?;
        let data = match header & NOT_COMPRESSED {
            0 => self
                .compression
                .unpack(&packed, BLOCK_LEN, self.ctx.limits())?,
            _ => packed,
        };
        if data.is_empty() || data.len() > BLOCK_LEN {
            return Err(Error::corrupt("a block of the file list is damaged"));
        }
        self.take_memory(data.len())?;
        let block = (Arc::new(data), at + 2 + len as u64);
        self.blocks.insert(at, (Arc::clone(&block.0), block.1));
        Ok(block)
    }

    /// Start reading at the given place of the block at `at`.
    pub fn cursor(&mut self, at: u64, place: u16) -> Result<Cursor<'_, 'a>> {
        let block = self.block(at)?;
        if usize::from(place) > block.0.len() {
            return Err(Error::corrupt("the file list refers to a wrong place"));
        }
        Ok(Cursor {
            metadata: self,
            block,
            place: place.into(),
        })
    }

    /// A table of `count` records of `size` bytes each.
    pub fn table(&mut self, at: u64, count: usize, size: usize) -> Result<Vec<u8>> {
        let len = count.saturating_mul(size);
        let blocks = len.div_ceil(BLOCK_LEN);
        let positions = self.source.read_vec_at(at, blocks * 8)?;
        self.take_memory(len)?;
        let mut table = Vec::with_capacity(len);
        for position in positions.as_chunks::<8>().0 {
            let (block, _) = self.block(u64::from_le_bytes(*position))?;
            table.extend(&block[..]);
        }
        if table.len() < len {
            return Err(Error::corrupt("a table of the image is incomplete"));
        }
        table.truncate(len);
        Ok(table)
    }
}

/// Reads records, which may go on in the next block.
pub(super) struct Cursor<'m, 'a> {
    metadata: &'m mut Metadata<'a>,
    block: Block,
    place: usize,
}

impl Cursor<'_, '_> {
    /// See [`Metadata::take_memory`].
    pub fn take_memory(&mut self, len: usize) -> Result<()> {
        self.metadata.take_memory(len)
    }

    /// The next `len` bytes, which are not more than 64 KiB.
    pub fn bytes(&mut self, len: usize) -> Result<Vec<u8>> {
        let mut bytes = Vec::with_capacity(len.min(1 << 16));
        self.append(len, &mut bytes)?;
        Ok(bytes)
    }

    fn append(&mut self, len: usize, bytes: &mut Vec<u8>) -> Result<()> {
        let mut left = len;
        while left > 0 {
            if self.place == self.block.0.len() {
                self.block = self.metadata.block(self.block.1)?;
                self.place = 0;
            }
            let rest = &self.block.0[self.place..];
            let part = &rest[..left.min(rest.len())];
            bytes.extend(part);
            self.place += part.len();
            left -= part.len();
        }
        Ok(())
    }

    /// `count` numbers.
    pub fn numbers(&mut self, count: usize) -> Result<Vec<u32>> {
        self.metadata.take_memory(count.saturating_mul(4))?;
        let mut numbers = Vec::new();
        let mut left = count;
        while left > 0 {
            let part = left.min(BLOCK_LEN / 4);
            let bytes = self.bytes(part * 4)?;
            let bytes = bytes.as_chunks::<4>().0.iter();
            numbers.extend(bytes.map(|number| u32::from_le_bytes(*number)));
            left -= part;
        }
        Ok(numbers)
    }
}
