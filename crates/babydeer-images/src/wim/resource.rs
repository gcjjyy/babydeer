//! Unpacking resources.

use std::{
    io::{self, Read},
    sync::Arc,
};

use babydeer_codecs::{lzms, lzx, xpress};
use babydeer_core::{
    Ctx, Error, Result,
    parallel::OrderedPool,
    source::{SharedSource, SourceExt},
};

use super::table::Group;
use crate::fields::Fields;

/// Resources below this size are read from the disk at once.
const SMALL: u64 = 1 << 20;

/// How much is unpacked by a thread at a time, if there are several.
const JOB_LEN: usize = 2 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Method {
    Store,
    Xpress,
    Lzx,
    Lzms,
}

impl Method {
    pub fn name(self) -> &'static str {
        match self {
            Method::Store => "Store",
            Method::Xpress => "XPRESS",
            Method::Lzx => "LZX",
            Method::Lzms => "LZMS",
        }
    }
}

/// Unpacks chunks of up to `chunk_len` bytes.
enum Decoder {
    Store,
    Xpress(Box<xpress::ChunkDecoder>),
    Lzx(Box<lzx::ChunkDecoder>),
    Lzms(Box<lzms::ChunkDecoder>),
}

impl Decoder {
    fn new(method: Method, chunk_len: u32) -> Result<Self> {
        if method != Method::Store && !chunk_len.is_power_of_two() {
            return Err(Error::corrupt("the length of the chunks is impossible"));
        }
        Ok(match method {
            Method::Store => Decoder::Store,
            Method::Xpress => Decoder::Xpress(Box::default()),
            Method::Lzx => {
                let decoder = lzx::ChunkDecoder::new(chunk_len.trailing_zeros())?;
                Decoder::Lzx(Box::new(decoder))
            }
            Method::Lzms => Decoder::Lzms(Box::default()),
        })
    }

    /// Unpack a chunk of `size` bytes. With LZMS, `out` may be shorter to get only the
    /// beginning, whose last [`lzms::MARGIN`] bytes may be wrong.
    fn unpack(&mut self, packed: &[u8], size: usize, out: &mut [u8]) -> Result<()> {
        if packed.len() == size {
            let len = out.len();
            out.copy_from_slice(packed.get(..len).unwrap_or_default());
            return Ok(());
        }
        if packed.is_empty() || packed.len() > size {
            return Err(Error::corrupt("a chunk of the image has a wrong length"));
        }
        match self {
            Decoder::Store => Err(Error::corrupt("data of the image is incomplete")),
            Decoder::Xpress(decoder) => decoder.unpack(packed, out),
            Decoder::Lzx(decoder) => decoder.unpack(packed, out),
            Decoder::Lzms(decoder) => decoder.unpack(packed, size, out),
        }
    }
}

/// Data that is packed on its own.
#[derive(Clone)]
pub(super) struct Resource {
    pub source: SharedSource,
    pub at: u64,
    pub len: u64,
    pub size: u64,
    pub method: Method,
    pub chunk_len: u32,
    pub is_pipable: bool,
}

impl std::fmt::Debug for Resource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} bytes at {}", self.len, self.at)
    }
}

impl Resource {
    pub fn open(&self, ctx: &Ctx) -> Result<Box<dyn Read>> {
        let mut data = self.source.slice(self.at, self.len)?;
        if self.method == Method::Store {
            if self.len != self.size {
                return Err(Error::corrupt(
                    "stored data has another size than it should",
                ));
            }
            return Ok(Box::new(data.cursor()));
        }
        if self.size == 0 {
            return Ok(Box::new(io::empty()));
        }
        if self.len <= SMALL {
            // One access to the disk instead of three.
            data = Arc::new(data.read_vec_at(0, self.len as usize)?);
        }
        let chunks = Arc::new(Chunks::new(data, self)?);
        ctx.limits().check_decoder_memory(2 * chunks.chunk_len)?;
        let per_job = (JOB_LEN as u64 / chunks.chunk_len).max(1);
        let jobs = self.size.div_ceil(chunks.chunk_len).div_ceil(per_job);
        let threads = ctx
            .threads()
            .min(usize::try_from(jobs).unwrap_or(usize::MAX));
        let memory = 2 * per_job * chunks.chunk_len * 3 * threads as u64;
        if threads < 2 || ctx.limits().check_decoder_memory(memory).is_err() {
            return Ok(Box::new(Sequential {
                decoder: chunks.decoder()?,
                chunks,
                next: 0,
                out: Vec::new(),
                taken: 0,
            }));
        }
        let shared = Arc::clone(&chunks);
        let pool = OrderedPool::new(threads, move |first: u64| {
            let mut decoder = shared.decoder()?;
            let mut out = Vec::new();
            for index in first..shared.count.min(first + per_job) {
                shared.unpack(&mut decoder, index, &mut out)?;
            }
            Ok(out)
        });
        Ok(Box::new(Parallel {
            pool,
            jobs: (0..jobs)
                .map(|job| job * per_job)
                .collect::<Vec<_>>()
                .into_iter(),
            out: Vec::new(),
            taken: 0,
        }))
    }

    /// All of the data, for the tables of the image itself.
    pub fn read(&self, ctx: &Ctx) -> Result<Vec<u8>> {
        ctx.limits().check_decoder_memory(self.size)?;
        // A lot of data can only come out of a lot of data.
        const MOST: u64 = 1 << 16;
        if self.size / MOST > self.len {
            return Err(Error::corrupt(
                "a table of the image has an impossible size",
            ));
        }
        let mut data = Vec::new();
        self.open(ctx)?.take(self.size).read_to_end(&mut data)?;
        if data.len() as u64 != self.size {
            return Err(Error::truncated("a table of the image is incomplete"));
        }
        Ok(data)
    }
}

/// The chunks of a compressed resource.
struct Chunks {
    data: SharedSource,
    method: Method,
    chunk_len: u64,
    size: u64,
    count: u64,
    /// Where the chunks begin. The last number is the end of the last one.
    starts: Vec<u64>,
    /// What stands in front of every chunk.
    gap: u64,
}

impl Chunks {
    fn new(data: SharedSource, resource: &Resource) -> Result<Self> {
        let chunk_len = u64::from(resource.chunk_len);
        if chunk_len == 0 {
            return Err(Error::corrupt("the length of the chunks is impossible"));
        }
        let count = resource.size.div_ceil(chunk_len);
        let width = if resource.size > u32::MAX.into() {
            8
        } else {
            4
        };
        let short = || Error::truncated("compressed data of the image is incomplete");
        let table_len = (count - 1) * width;
        let rest = data.size().checked_sub(table_len).ok_or_else(short)?;
        let (table_at, first, gap) = match resource.is_pipable {
            true => (rest, 0, 4),
            false => (0, table_len, 0),
        };
        let len = usize::try_from(table_len).map_err(|_| short())?;
        let table = data.read_vec_at(table_at, len)?;
        let mut starts = Vec::with_capacity(len / width as usize + 2);
        starts.push(first);
        for (index, entry) in table.chunks_exact(width as usize).enumerate() {
            let gaps = gap * (index as u64 + 1);
            starts.push(entry.u64_le(0).saturating_add(first + gaps));
        }
        starts.push(first + rest);
        Ok(Chunks {
            data,
            method: resource.method,
            chunk_len,
            size: resource.size,
            count,
            starts,
            gap,
        })
    }

    fn decoder(&self) -> Result<Decoder> {
        Decoder::new(self.method, self.chunk_len as u32)
    }

    /// Unpack a chunk to the end of `out`.
    fn unpack(&self, decoder: &mut Decoder, index: u64, out: &mut Vec<u8>) -> Result<()> {
        let wrong = || Error::corrupt("a chunk of the image has a wrong length");
        let Some(&[start, end]) = self
            .starts
            .get(index as usize..)
            .and_then(<[u64]>::first_chunk)
        else {
            return Err(wrong());
        };
        let size = self.chunk_len.min(self.size - index * self.chunk_len);
        let start = start + self.gap;
        let len = end.checked_sub(start).filter(|len| *len <= size);
        let len = len.ok_or_else(wrong)?;
        let packed = self.data.read_vec_at(start, len as usize)?;
        let at = out.len();
        out.resize(at + size as usize, 0);
        decoder.unpack(&packed, size as usize, &mut out[at..])
    }
}

/// Copy what is left of `out`.
fn copy(out: &[u8], taken: &mut usize, buf: &mut [u8]) -> usize {
    let left = &out[*taken..];
    let len = left.len().min(buf.len());
    buf[..len].copy_from_slice(&left[..len]);
    *taken += len;
    len
}

/// Unpacks one chunk after the other.
struct Sequential {
    chunks: Arc<Chunks>,
    decoder: Decoder,
    next: u64,
    out: Vec<u8>,
    taken: usize,
}

impl Read for Sequential {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.taken == self.out.len() && self.next < self.chunks.count && !buf.is_empty() {
            (self.taken, self.next) = (0, self.next + 1);
            self.out.clear();
            let result = self
                .chunks
                .unpack(&mut self.decoder, self.next - 1, &mut self.out);
            if let Err(e) = result {
                self.out.clear();
                self.next = self.chunks.count;
                return Err(e.into());
            }
        }
        Ok(copy(&self.out, &mut self.taken, buf))
    }
}

/// Unpacks several chunks at a time.
struct Parallel {
    pool: OrderedPool<u64, Vec<u8>>,
    jobs: std::vec::IntoIter<u64>,
    out: Vec<u8>,
    taken: usize,
}

impl Read for Parallel {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.taken == self.out.len() && !buf.is_empty() {
            while !self.pool.is_full()
                && let Some(job) = self.jobs.next()
            {
                self.pool.submit(job);
            }
            self.taken = 0;
            self.out = Vec::new();
            match self.pool.next() {
                Some(Ok(out)) => self.out = out,
                Some(Err(e)) => {
                    self.jobs = Vec::new().into_iter();
                    while self.pool.next().is_some() {}
                    return Err(e.into());
                }
                None => {}
            }
        }
        Ok(copy(&self.out, &mut self.taken, buf))
    }
}

/// Data of many files that is packed together.
#[derive(Clone)]
pub(super) struct SolidResource {
    source: SharedSource,
    pub size: u64,
    method: Method,
    chunk_len: u32,
    /// Where the packed chunks begin. The last number is the end of the last one.
    starts: Vec<u64>,
}

impl std::fmt::Debug for SolidResource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} bytes in {} chunks", self.size, self.starts.len() - 1)
    }
}

impl SolidResource {
    pub fn read(source: &SharedSource, at: u64, len: u64, ctx: &Ctx) -> Result<Self> {
        const HEAD_LEN: usize = 16;
        let head = source.read_vec_at(at, HEAD_LEN)?;
        let size = head.u64_le(0);
        let chunk_len = head.u32_le(8);
        let method = match head.u32_le(12) {
            0 => Method::Store,
            1 => Method::Xpress,
            2 => Method::Lzx,
            3 => Method::Lzms,
            other => {
                let message = format!("solid images with the method {other} are not supported");
                return Err(Error::unsupported_method(message));
            }
        };
        let corrupt = || Error::corrupt("the description of a solid resource is damaged");
        if chunk_len == 0 || chunk_len as usize > lzms::MAX_CHUNK_LEN {
            return Err(corrupt());
        }
        let count = size.div_ceil(chunk_len.into());
        if count > len / 4 {
            return Err(corrupt());
        }
        ctx.limits().check_decoder_memory(8 * count)?;
        let table = source.read_vec_at(at + HEAD_LEN as u64, 4 * count as usize)?;
        let mut start = at + (HEAD_LEN + table.len()) as u64;
        let mut starts = vec![start];
        for len in table.as_chunks::<4>().0 {
            start += u64::from(u32::from_le_bytes(*len));
            starts.push(start);
        }
        Ok(SolidResource {
            source: Arc::clone(source),
            size,
            method,
            chunk_len,
            starts,
        })
    }

    pub fn method(&self) -> Method {
        self.method
    }

    fn chunk_of(&self, at: u64) -> u64 {
        at / u64::from(self.chunk_len)
    }

    /// Where a chunk is in the file.
    fn position(&self, chunk: u64) -> u64 {
        self.starts.get(chunk as usize).copied().unwrap_or(0)
    }

    fn size_of(&self, chunk: u64) -> usize {
        let chunk_len = u64::from(self.chunk_len);
        self.size.saturating_sub(chunk * chunk_len).min(chunk_len) as usize
    }

    /// The first `len` bytes of a chunk, or a few more.
    fn unpack(&self, chunk: u64, len: usize, out: &mut Vec<u8>, ctx: &Ctx) -> Result<()> {
        let Some(&[start, end]) = self
            .starts
            .get(chunk as usize..)
            .and_then(<[u64]>::first_chunk)
        else {
            return Err(Error::corrupt("a file is outside of its solid resource"));
        };
        let size = self.size_of(chunk);
        let packed_len = usize::try_from(end - start).unwrap_or(usize::MAX);
        if packed_len > size {
            return Err(Error::corrupt("a chunk of the image has a wrong length"));
        }
        let len = match self.method {
            Method::Lzms => size.min(len.saturating_add(lzms::MARGIN)),
            _ => size,
        };
        ctx.limits()
            .check_decoder_memory((packed_len + len) as u64)?;
        ctx.check_cancelled()?;
        let packed = self.source.read_vec_at(start, packed_len)?;
        out.resize(len, 0);
        let mut decoder = Decoder::new(self.method, self.chunk_len)?;
        decoder.unpack(&packed, size, out)
    }
}

/// Which chunk of a group something is in: number of the resource and of the chunk in it.
pub(super) type ChunkId = (usize, u64);

impl Group {
    pub fn chunk(&self, at: u64) -> ChunkId {
        let after = self.resources.partition_point(|(start, _)| *start <= at);
        let number = after.saturating_sub(1);
        let resource = self.resources.get(number);
        let chunk = resource.map_or(0, |(start, resource)| resource.chunk_of(at - start));
        (number, chunk)
    }

    /// Where the chunk is in the file, to read everything in this order.
    pub fn position(&self, (number, chunk): ChunkId) -> u64 {
        let resource = self.resources.get(number);
        resource.map_or(0, |(_, resource)| resource.position(chunk))
    }
}

/// The chunk of solid data that was unpacked last. It is needed for many files.
#[derive(Default)]
pub(super) struct SolidCache {
    /// Number of the group and the chunk in it.
    id: Option<(usize, ChunkId)>,
    /// How much of the data is right.
    len: usize,
    data: Vec<u8>,
    failure: Option<Error>,
}

/// The content of a file in a group of solid resources.
pub(super) struct SolidReader<'a> {
    pub cache: &'a mut SolidCache,
    /// Number of the group, and the group.
    pub group: (usize, &'a Group),
    pub at: u64,
    pub end: u64,
    /// Where the next file begins. If it is in the same chunk as the end of this one, the chunk
    /// is needed as a whole, and otherwise only the first part.
    pub next: Option<u64>,
    pub ctx: &'a Ctx,
}

impl Read for SolidReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.at >= self.end || buf.is_empty() {
            return Ok(0);
        }
        let (number, group) = self.group;
        let id = group.chunk(self.at);
        let Some((start, resource)) = group.resources.get(id.0) else {
            return Err(Error::corrupt("a file is outside of its solid resource").into());
        };
        let chunk_start = start + id.1 * u64::from(resource.chunk_len);
        let size = resource.size_of(id.1) as u64;
        // The bytes of the chunk that belong to the file.
        let from = self.at - chunk_start;
        let to = size.min(self.end - chunk_start);
        if from >= to {
            return Err(Error::corrupt("a file is outside of its solid resource").into());
        }
        let cache = &mut *self.cache;
        if cache.id != Some((number, id)) || (cache.len as u64) < to && cache.failure.is_none() {
            let is_needed_later = self.next.is_some_and(|next| group.chunk(next) == id);
            let wanted = match is_needed_later || to > size / 2 {
                true => size,
                false => to,
            };
            cache.id = Some((number, id));
            let result = resource.unpack(id.1, wanted as usize, &mut cache.data, self.ctx);
            cache.len = wanted as usize;
            cache.failure = result.err();
        }
        if let Some(error) = &cache.failure {
            let error = error.clone();
            if error.is_fatal() || error.code() == babydeer_core::ErrorCode::LimitExceeded {
                // The next one may be luckier.
                *cache = SolidCache::default();
            }
            return Err(error.into());
        }
        let data = cache
            .data
            .get(from as usize..to as usize)
            .unwrap_or_default();
        let len = data.len().min(buf.len());
        buf[..len].copy_from_slice(&data[..len]);
        self.at += len as u64;
        Ok(len)
    }
}
