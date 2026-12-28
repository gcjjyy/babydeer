//! Sources whose content is scattered over another one or stored in blocks.
//!
//! Images of discs and disks are layers of such mappings: a compressed image
//! ([`Blocks`]) holds a file system whose files consist of fragments ([`Extents`]).
//! Because every layer is a [`Source`] again, they can be stacked in any order and
//! read from several threads at once.

use std::{
    collections::VecDeque,
    fmt, io,
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

use crate::{
    error::{Error, Result},
    source::{SharedSource, Source},
};

/// Where a stretch of a file comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Piece {
    /// `len` bytes of the underlying source, starting at `at`.
    Data { at: u64, len: u64 },
    /// Zeros that are not stored anywhere.
    Zeros { len: u64 },
}

impl Piece {
    pub fn len(self) -> u64 {
        match self {
            Piece::Data { len, .. } | Piece::Zeros { len } => len,
        }
    }

    pub fn is_empty(self) -> bool {
        self.len() == 0
    }
}

/// A file made of pieces of another source, in the order of the file.
///
/// Pieces may point beyond the end of the source, as they do in damaged images:
/// everything before remains readable, and reading there is an error.
#[derive(Clone)]
pub struct Extents {
    source: SharedSource,
    pieces: Arc<[Piece]>,
    /// Where each piece ends in the file.
    ends: Arc<[u64]>,
}

impl fmt::Debug for Extents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Extents")
            .field("size", &self.size())
            .field("pieces", &self.pieces.len())
            .finish_non_exhaustive()
    }
}

impl Extents {
    /// Fails when the lengths add up to more than a file can have.
    pub fn new(source: SharedSource, pieces: impl IntoIterator<Item = Piece>) -> Result<Self> {
        let mut joined: Vec<Piece> = Vec::new();
        let mut ends = Vec::new();
        let mut size = 0u64;
        for piece in pieces.into_iter().filter(|p| !p.is_empty()) {
            size = size
                .checked_add(piece.len())
                .ok_or_else(|| Error::corrupt("a file is impossibly large"))?;
            match (joined.last_mut(), piece) {
                (Some(Piece::Zeros { len }), Piece::Zeros { len: more }) => *len += more,
                (
                    Some(Piece::Data { at, len }),
                    Piece::Data {
                        at: next,
                        len: more,
                    },
                ) if at.checked_add(*len) == Some(next) => {
                    *len += more;
                }
                _ => {
                    joined.push(piece);
                    ends.push(size);
                    continue;
                }
            }
            if let Some(end) = ends.last_mut() {
                *end = size;
            }
        }
        Ok(Extents {
            source,
            pieces: joined.into(),
            ends: ends.into(),
        })
    }

    /// The pieces, where neighbours that belong together have been joined.
    pub fn pieces(&self) -> &[Piece] {
        &self.pieces
    }
}

impl Source for Extents {
    fn size(&self) -> u64 {
        self.ends.last().copied().unwrap_or(0)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let index = self.ends.partition_point(|&end| end <= offset);
        let (Some(piece), Some(end)) = (self.pieces.get(index), self.ends.get(index)) else {
            return Ok(0);
        };
        let left = end - offset;
        let n = usize::try_from(left).unwrap_or(usize::MAX).min(buf.len());
        let buf = &mut buf[..n];
        match *piece {
            Piece::Zeros { .. } => {
                buf.fill(0);
                Ok(n)
            }
            Piece::Data { at, len } => {
                let outside = || Error::truncated("file data lies outside of the image");
                let from = at.checked_add(len - left).ok_or_else(outside)?;
                match self.source.read_at(from, buf)? {
                    0 if n > 0 => Err(outside().into()),
                    n => Ok(n),
                }
            }
        }
    }
}

/// How much unpacked data [`Blocks`] keeps.
const CACHE_LEN: usize = 32 << 20;

/// At least this many blocks are kept, however large they are, so that several
/// threads do not take each other's block away all the time.
const MIN_CACHED: usize = 4;

type Block = Arc<OnceLock<Result<Vec<u8>>>>;
type Decode = dyn Fn(usize) -> Result<Vec<u8>> + Send + Sync;

/// A source stored in blocks that can only be unpacked as a whole.
///
/// The blocks used last are kept in memory. Threads that need the same block at the
/// same time wait for one of them to unpack it.
pub struct Blocks {
    size: u64,
    lengths: Lengths,
    decode: Box<Decode>,
    /// The block used last comes first.
    cache: Mutex<VecDeque<(usize, Block)>>,
    max_cached: usize,
}

impl fmt::Debug for Blocks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Blocks")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

/// Where the blocks begin and end in the content.
enum Lengths {
    Equal(u64),
    /// The end of each block.
    Ends(Vec<u64>),
}

impl Lengths {
    /// Number of the block that `offset` is in, and how far it is from its beginning.
    fn find(&self, offset: u64) -> Option<(usize, u64)> {
        match self {
            Lengths::Equal(len) => {
                let index = usize::try_from(offset / len).ok()?;
                Some((index, offset % len))
            }
            Lengths::Ends(ends) => {
                let index = ends.partition_point(|&end| end <= offset);
                let start = index.checked_sub(1).map_or(0, |before| ends[before]);
                Some((index, offset - start))
            }
        }
    }
}

impl Blocks {
    /// `size` bytes in blocks of `block_len`, of which the last may be shorter.
    /// `decode` returns the content of the block with the given number; a block that
    /// is shorter than it should be is an error when the missing part is read.
    ///
    /// Check `block_len` against [`Limits`](crate::Limits) before.
    pub fn new(
        size: u64,
        block_len: usize,
        decode: impl Fn(usize) -> Result<Vec<u8>> + Send + Sync + 'static,
    ) -> Self {
        let block_len = block_len.max(1);
        Self::with_lengths(size, Lengths::Equal(block_len as u64), block_len, decode)
    }

    /// Blocks of different length. `ends` holds the position behind each of them in the
    /// unpacked content, in ascending order.
    ///
    /// Check the longest one against [`Limits`](crate::Limits) before.
    pub fn with_ends(
        ends: Vec<u64>,
        decode: impl Fn(usize) -> Result<Vec<u8>> + Send + Sync + 'static,
    ) -> Self {
        let mut start = 0;
        let lens = ends.iter().map(|&end| {
            let len = end.saturating_sub(start);
            start = end;
            len
        });
        let longest = lens.max().unwrap_or(0).max(1);
        let longest = usize::try_from(longest).unwrap_or(usize::MAX);
        let size = ends.last().copied().unwrap_or(0);
        Self::with_lengths(size, Lengths::Ends(ends), longest, decode)
    }

    fn with_lengths(
        size: u64,
        lengths: Lengths,
        block_len: usize,
        decode: impl Fn(usize) -> Result<Vec<u8>> + Send + Sync + 'static,
    ) -> Self {
        Blocks {
            size,
            lengths,
            decode: Box::new(decode),
            cache: Mutex::default(),
            max_cached: (CACHE_LEN / block_len).clamp(MIN_CACHED, 256),
        }
    }

    fn block(&self, index: usize) -> Block {
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        let found = cache.iter().position(|(i, _)| *i == index);
        let entry = match found.and_then(|at| cache.remove(at)) {
            Some(entry) => entry,
            None => {
                cache.truncate(self.max_cached - 1);
                (index, Block::default())
            }
        };
        let block = Arc::clone(&entry.1);
        cache.push_front(entry);
        block
    }
}

impl Source for Blocks {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.size.saturating_sub(offset);
        let wanted = usize::try_from(left).unwrap_or(usize::MAX).min(buf.len());
        if wanted == 0 {
            return Ok(0);
        }
        let too_large = || Error::corrupt("an image is impossibly large");
        let (index, start) = self.lengths.find(offset).ok_or_else(too_large)?;
        let start = usize::try_from(start).map_err(|_| too_large())?;
        let block = self.block(index);
        let content = block
            .get_or_init(|| (self.decode)(index))
            .as_ref()
            .map_err(Clone::clone)?;
        let data = content.get(start..).unwrap_or_default();
        if data.is_empty() {
            return Err(Error::corrupt("a block is shorter than it should be").into());
        }
        let n = wanted.min(data.len());
        buf[..n].copy_from_slice(&data[..n]);
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::{error::ErrorCode, source::SourceExt};

    fn alphabet() -> SharedSource {
        Arc::new(b"abcdefghijklmnopqrstuvwxyz".to_vec())
    }

    fn content(source: impl Source + 'static) -> Result<Vec<u8>> {
        let source: SharedSource = Arc::new(source);
        source.read_vec_at(0, source.size() as usize)
    }

    #[test]
    fn extents_read_like_one_file() {
        let file = Extents::new(
            alphabet(),
            [
                Piece::Data { at: 10, len: 2 },
                Piece::Data { at: 12, len: 3 },
                Piece::Data { at: 3, len: 0 },
                Piece::Zeros { len: 2 },
                Piece::Zeros { len: 1 },
                Piece::Data { at: 0, len: 3 },
            ],
        )
        .unwrap();
        assert_eq!(file.pieces().len(), 3, "neighbours are joined");
        assert_eq!(content(file.clone()).unwrap(), b"klmno\0\0\0abc");
        let shared: SharedSource = Arc::new(file);
        assert_eq!(shared.read_vec_at(4, 5).unwrap(), b"o\0\0\0a");
        assert_eq!(shared.read_at(11, &mut [0; 4]).unwrap(), 0);
        assert_eq!(shared.read_at(u64::MAX, &mut [0; 4]).unwrap(), 0);
    }

    #[test]
    fn extents_outside_of_the_image_fail_only_where_they_are_read() {
        for at in [24, 30, u64::MAX - 1] {
            let pieces = [Piece::Data { at: 0, len: 4 }, Piece::Data { at, len: 4 }];
            let file: SharedSource = Arc::new(Extents::new(alphabet(), pieces).unwrap());
            assert_eq!(file.read_vec_at(0, 4).unwrap(), b"abcd");
            let error = file.read_vec_at(0, 8).unwrap_err();
            assert_eq!(error.code(), ErrorCode::Truncated);
        }
        let pieces = [
            Piece::Zeros { len: u64::MAX },
            Piece::Data { at: 0, len: 1 },
        ];
        let error = Extents::new(alphabet(), pieces).unwrap_err();
        assert_eq!(error.code(), ErrorCode::Corrupt);
    }

    #[test]
    fn blocks_are_unpacked_once_while_they_are_in_use() {
        let unpacked = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&unpacked);
        let blocks = Arc::new(Blocks::new(2500, 1000, move |index| {
            counter.fetch_add(1, Ordering::Relaxed);
            std::thread::sleep(std::time::Duration::from_millis(5));
            Ok(vec![index as u8; if index == 2 { 500 } else { 1000 }])
        }));
        let expected: Vec<u8> = (0..2500).map(|i| (i / 1000) as u8).collect();
        std::thread::scope(|scope| {
            for _ in 0..4 {
                let source: SharedSource = blocks.clone();
                let expected = &expected;
                scope.spawn(move || {
                    for offset in [0, 700, 1999] {
                        let data = source.read_vec_at(offset, 501).unwrap();
                        assert_eq!(data, expected[offset as usize..][..501]);
                    }
                });
            }
        });
        assert_eq!(unpacked.load(Ordering::Relaxed), 3);
        assert_eq!(blocks.read_at(2500, &mut [0; 1]).unwrap(), 0);
    }

    #[test]
    fn only_so_many_blocks_are_kept() {
        let blocks = Blocks::new(1 << 40, 1 << 30, |_| Ok(vec![7; 10]));
        for index in 0..100 {
            blocks.read_at(index << 30, &mut [0; 1]).unwrap();
        }
        assert_eq!(blocks.cache.lock().unwrap().len(), MIN_CACHED);
    }

    #[test]
    fn blocks_may_differ_in_length() {
        let blocks: SharedSource = Arc::new(Blocks::with_ends(vec![3, 3, 8, 9], |index| {
            Ok(vec![index as u8; [3, 0, 5, 1][index]])
        }));
        assert_eq!(
            blocks.read_vec_at(0, 9).unwrap(),
            [0, 0, 0, 2, 2, 2, 2, 2, 3]
        );
        assert_eq!(blocks.read_vec_at(7, 2).unwrap(), [2, 3]);
        assert_eq!(blocks.read_at(9, &mut [0; 1]).unwrap(), 0);
        assert_eq!(Blocks::with_ends(Vec::new(), |_| Ok(Vec::new())).size(), 0);
    }

    #[test]
    fn damaged_blocks_leave_the_others_readable() {
        let blocks: SharedSource = Arc::new(Blocks::new(300, 100, |index| match index {
            0 => Ok(vec![1; 100]),
            1 => Err(Error::checksum("block 1 is damaged")),
            _ => Ok(vec![3; 40]),
        }));
        let code = |offset| blocks.read_vec_at(offset, 60).unwrap_err().code();
        assert_eq!(blocks.read_vec_at(40, 60).unwrap(), [1; 60]);
        assert_eq!(code(100), ErrorCode::ChecksumMismatch);
        assert_eq!(code(130), ErrorCode::ChecksumMismatch);
        assert_eq!(blocks.read_vec_at(200, 40).unwrap(), [3; 40]);
        assert_eq!(code(200), ErrorCode::Corrupt);
    }
}
