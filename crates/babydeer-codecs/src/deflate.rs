//! Deflate on several threads.
//!
//! The input is cut into pieces that are compressed independently of each other,
//! each with the last 32 KiB of the piece before it as a dictionary. All pieces but
//! the last end on a byte boundary, so that the results can simply be joined.
//! [pigz](https://zlib.net/pigz/) made this scheme popular; every decoder reads the
//! result.
//!
//! Pieces that look like photos, videos or archives are not even tried up to level 6
//! (see [`incompressible`](crate::incompressible)), but stored as they are.
//!
//! What comes out depends on the input and the level, never on the number of threads.

use std::{
    io::{self, Write},
    sync::{Arc, Mutex, PoisonError},
};

use babydeer_core::{Error, Result, parallel::OrderedPool};
use flate2::{Compress, Compression, FlushCompress, Status};

use crate::incompressible::looks_incompressible;

/// Length of the pieces. Large enough that restarting costs next to nothing.
pub const PIECE_LEN: usize = 512 << 10;

/// How far back matches can reach.
const WINDOW: usize = 32 << 10;

/// Most data in a stored block.
const STORED_LEN: usize = 0xffff;

/// The zlib level for a level on the common scale from 0 to 9.
pub fn zlib_level(level: u8) -> Compression {
    Compression::new(match level {
        0 => 0,
        1 => 1,
        2 => 3,
        3 => 4,
        4 => 5,
        5 => 6,
        6 => 7,
        7 => 8,
        _ => 9,
    })
}

/// Compresses pieces of a raw Deflate stream. Keep it for the next small file:
/// setting it up is expensive.
pub struct Compressor {
    level: Compression,
    zlib: Compress,
    /// Do not spend time on data that looks incompressible.
    selective: bool,
}

impl std::fmt::Debug for Compressor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Compressor")
    }
}

impl Compressor {
    /// `level` is on the common scale from 0 to 9.
    pub fn new(level: u8) -> Self {
        Self::with(level, level <= 6)
    }

    fn with(level: u8, selective: bool) -> Self {
        let level = zlib_level(level);
        Compressor {
            level,
            zlib: Compress::new(level, false),
            selective,
        }
    }

    /// Append the compressed form of `data` to `out`, or `data` itself where that is
    /// shorter. `before` is what precedes it in the same stream; more than the last
    /// 32 KiB of it make no difference.
    ///
    /// Without `last` the output ends on a byte boundary and another piece has to
    /// follow.
    pub fn piece(
        &mut self,
        before: &[u8],
        data: &[u8],
        last: bool,
        out: &mut Vec<u8>,
    ) -> Result<()> {
        // A short piece may be a copy of what is before it.
        let is_long = before.is_empty() || data.len() > 2 * WINDOW;
        if self.selective && is_long && looks_incompressible(data) {
            store(data, last, out);
            return Ok(());
        }
        if before.is_empty() {
            self.zlib.reset();
        } else {
            // A dictionary makes the library look one byte too far. After a reset
            // earlier data is still there, and would have an influence on the result.
            self.zlib = Compress::new(self.level, false);
            let window = &before[before.len().saturating_sub(WINDOW)..];
            self.zlib.set_dictionary(window).map_err(failed)?;
        }
        let flush = if last {
            FlushCompress::Finish
        } else {
            FlushCompress::Sync
        };
        let start = out.len();
        out.reserve(data.len() / 2 + 1024);
        loop {
            let rest = &data[self.zlib.total_in() as usize..];
            let status = self.zlib.compress_vec(rest, out, flush).map_err(failed)?;
            // Output that fills the space exactly may not be all there is.
            let complete =
                self.zlib.total_in() as usize == data.len() && out.len() < out.capacity();
            if status == Status::StreamEnd || (!last && complete) {
                break;
            }
            out.reserve(data.len() / 4 + 1024);
        }
        let blocks = data.len().div_ceil(STORED_LEN).max(1);
        if out.len() - start > data.len() + 5 * blocks {
            out.truncate(start);
            store(data, last, out);
        }
        Ok(())
    }
}

/// Append `data`, which is not empty, in stored blocks.
fn store(data: &[u8], last: bool, out: &mut Vec<u8>) {
    let mut chunks = data.chunks(STORED_LEN).peekable();
    while let Some(chunk) = chunks.next() {
        let len = chunk.len() as u16;
        out.push((last && chunks.peek().is_none()).into());
        out.extend(len.to_le_bytes());
        out.extend((!len).to_le_bytes());
        out.extend(chunk);
    }
}

fn failed(error: flate2::CompressError) -> Error {
    Error::internal(format!("Deflate failed: {error}"))
}

/// A set of compressors that worker threads borrow from.
#[derive(Debug)]
pub struct Compressors {
    level: u8,
    selective: bool,
    idle: Mutex<Vec<Compressor>>,
}

impl Compressors {
    pub fn new(level: u8) -> Self {
        Compressors {
            level,
            selective: level <= 6,
            idle: Mutex::default(),
        }
    }

    /// Do not leave out anything, however incompressible it looks.
    pub fn thorough(level: u8) -> Self {
        Compressors {
            selective: false,
            ..Self::new(level)
        }
    }

    /// See [`Compressor::piece`].
    pub fn piece(&self, before: &[u8], data: &[u8], last: bool) -> Result<Vec<u8>> {
        let idle = || self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        let compressor = idle().pop();
        let mut compressor =
            compressor.unwrap_or_else(|| Compressor::with(self.level, self.selective));
        let mut out = Vec::new();
        compressor.piece(before, data, last, &mut out)?;
        idle().push(compressor);
        Ok(out)
    }
}

struct Job {
    before: Arc<Vec<u8>>,
    data: Arc<Vec<u8>>,
    last: bool,
}

/// Writes raw Deflate data to `output`, compressing on up to `threads` threads.
/// Nothing is complete before [`finish`](DeflateWriter::finish).
pub struct DeflateWriter<W> {
    output: W,
    compressors: Arc<Compressors>,
    threads: usize,
    /// Started with the second piece; most files have only one.
    pool: Option<OrderedPool<Job, Vec<u8>>>,
    before: Arc<Vec<u8>>,
    current: Vec<u8>,
}

impl<W> std::fmt::Debug for DeflateWriter<W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeflateWriter")
            .field("threads", &self.threads)
            .finish_non_exhaustive()
    }
}

impl<W: Write> DeflateWriter<W> {
    /// `level` is on the common scale from 0 to 9.
    pub fn new(output: W, level: u8, threads: usize) -> Self {
        Self::with(output, Arc::new(Compressors::new(level)), threads)
    }

    /// Use compressors that are there already.
    pub fn with(output: W, compressors: Arc<Compressors>, threads: usize) -> Self {
        DeflateWriter {
            output,
            compressors,
            threads,
            pool: None,
            before: Arc::default(),
            current: Vec::new(),
        }
    }

    /// Compress what is left and return the output.
    pub fn finish(mut self) -> Result<W> {
        self.next_piece(true)?;
        while let Some(piece) = self.pool.as_mut().and_then(OrderedPool::next) {
            self.output.write_all(&piece?)?;
        }
        Ok(self.output)
    }

    fn next_piece(&mut self, last: bool) -> Result<()> {
        let data = Arc::new(std::mem::take(&mut self.current));
        let before = std::mem::replace(&mut self.before, Arc::clone(&data));
        if self.threads <= 1 || (last && self.pool.is_none()) {
            let piece = self.compressors.piece(&before, &data, last)?;
            self.output.write_all(&piece)?;
            return Ok(());
        }
        let pool = self.pool.get_or_insert_with(|| {
            let compressors = Arc::clone(&self.compressors);
            OrderedPool::new(self.threads, move |job: Job| {
                compressors.piece(&job.before, &job.data, job.last)
            })
        });
        while pool.is_full() {
            let Some(piece) = pool.next() else { break };
            self.output.write_all(&piece?)?;
        }
        pool.submit(Job { before, data, last });
        while let Some(piece) = pool.try_next() {
            self.output.write_all(&piece?)?;
        }
        Ok(())
    }
}

impl<W: Write> Write for DeflateWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // A full piece waits for more, because the last one is ended differently.
        if self.current.len() == PIECE_LEN && !buf.is_empty() {
            self.next_piece(false)?;
        }
        let n = buf.len().min(PIECE_LEN - self.current.len());
        self.current.extend_from_slice(&buf[..n]);
        Ok(n)
    }

    /// Does nothing: flushing would make the output depend on when it happens.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use flate2::read::DeflateDecoder;

    use super::*;

    /// Text-like data without long repetitions.
    fn sample(len: usize) -> Vec<u8> {
        let mut state = 1u32;
        std::iter::repeat_with(|| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            b"etaoin shrdlu\n"[(state >> 16) as usize % 14]
        })
        .take(len)
        .collect()
    }

    fn deflate(data: &[u8], level: u8, threads: usize) -> Vec<u8> {
        let mut writer = DeflateWriter::new(Vec::new(), level, threads);
        // Odd portions, so that they never coincide with the pieces.
        for part in data.chunks(70_001) {
            writer.write_all(part).unwrap();
        }
        writer.finish().unwrap()
    }

    fn inflate(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut decoder = DeflateDecoder::new(data);
        decoder.read_to_end(&mut out).unwrap();
        assert_eq!(decoder.total_in(), data.len() as u64, "leftover data");
        out
    }

    #[test]
    fn pieces_join_to_one_stream() {
        for len in [0, 1, PIECE_LEN - 1, PIECE_LEN, PIECE_LEN + 1, 2 * PIECE_LEN] {
            let data = sample(len);
            assert!(inflate(&deflate(&data, 5, 3)) == data, "{len} bytes");
        }
    }

    #[test]
    fn output_does_not_depend_on_the_number_of_threads() {
        let data = sample(3 * PIECE_LEN + 77);
        let single = deflate(&data, 3, 1);
        assert!(inflate(&single) == data);
        for threads in [2, 5] {
            assert!(deflate(&data, 3, threads) == single, "{threads} threads");
        }
    }

    #[test]
    fn a_used_compressor_works_like_a_new_one() {
        // What comes before contains "xyzw" and ends with "xyz". A "w" that the first
        // use leaves just behind that must not hide the real one from the search.
        let text = |len: usize| -> Vec<u8> {
            let mut state = 1u64;
            std::iter::repeat_with(|| {
                state = state.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
                (state >> 58) as u8 + b'0'
            })
            .take(len)
            .collect()
        };
        let mut first = text(40_000);
        first[WINDOW] = b'w';
        let mut before = text(WINDOW);
        before[20_000..20_004].copy_from_slice(b"xyzw");
        before[WINDOW - 3..].copy_from_slice(b"xyz");
        let mut data = text(3000);
        data[1000..1004].copy_from_slice(b"xyzw");

        for level in 1..=9 {
            let mut used = Compressor::new(level);
            used.piece(&[], &first, true, &mut Vec::new()).unwrap();
            for (before, last) in [(&before[..], false), (&[], true), (&before, true)] {
                let (mut a, mut b) = (Vec::new(), Vec::new());
                used.piece(before, &data, last, &mut a).unwrap();
                Compressor::new(level)
                    .piece(before, &data, last, &mut b)
                    .unwrap();
                assert!(a == b, "level {level}: {} and {} bytes", a.len(), b.len());
            }
        }
    }

    #[test]
    fn cutting_costs_almost_nothing() {
        let data = sample(3 * PIECE_LEN);
        let mut whole = Vec::new();
        Compressor::new(5)
            .piece(&[], &data, true, &mut whole)
            .unwrap();
        let cut = deflate(&data, 5, 4).len();
        assert!(
            cut < whole.len() + whole.len() / 500,
            "{cut} {}",
            whole.len()
        );
    }

    #[test]
    fn matches_reach_into_the_piece_before() {
        let mut noise = vec![0; WINDOW / 2];
        crate::random_bytes(&mut noise).unwrap();
        let mut compressor = Compressor::new(5);
        let mut out = Vec::new();
        compressor.piece(&noise, &noise, true, &mut out).unwrap();
        assert!(out.len() < 400, "{} bytes for a repetition", out.len());
    }

    #[test]
    fn incompressible_data_hardly_grows() {
        let mut noise = vec![0; 2 * PIECE_LEN + 1000];
        crate::random_bytes(&mut noise).unwrap();
        // Something compressible in the middle, to join both kinds of pieces.
        noise[PIECE_LEN..][..PIECE_LEN].copy_from_slice(&sample(PIECE_LEN));
        for level in [0, 1, 5, 9] {
            let packed = deflate(&noise, level, 2);
            assert!(inflate(&packed) == noise);
            assert!(packed.len() < noise.len() + noise.len() / 1000, "{level}");
        }
        for len in [1, 3, 100, STORED_LEN, STORED_LEN + 1] {
            let packed = deflate(&noise[..len], 1, 1);
            assert!(inflate(&packed) == noise[..len]);
            assert!(packed.len() <= len + 10, "{len}: {}", packed.len());
        }
    }

    #[test]
    fn errors_of_the_output_are_reported() {
        struct Full;
        impl Write for Full {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::StorageFull.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        for threads in [1, 3] {
            let mut writer = DeflateWriter::new(Full, 1, threads);
            let result = writer
                .write_all(&sample(5 * PIECE_LEN))
                .map_err(Error::from)
                .and_then(|()| writer.finish().map(drop));
            assert_eq!(
                result.unwrap_err().code(),
                babydeer_core::ErrorCode::DiskFull
            );
        }
    }
}
