//! Compressing and encrypting the content of new entries.

use std::{
    io::{self, BufWriter, Write},
    num::NonZeroU64,
    sync::Arc,
};

use babydeer_codecs::{
    deflate::{Compressors, DeflateWriter, PIECE_LEN},
    incompressible::looks_incompressible,
    winzip_aes::{self, KeySize},
    zipcrypto, zstd,
};
use babydeer_core::{Ctx, Error, Result, writer::CreateOptions};
use bzip2::write::BzEncoder;
use lzma_rust2::{
    CheckType, DICT_SIZE_MIN, LzmaOptions, LzmaWriter, XzOptions, XzWriter, XzWriterMt,
};
use ppmd_rust::{Ppmd8Encoder, RestoreMethod};
use zeroize::Zeroizing;

use crate::methods::method;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scheme {
    Aes(KeySize),
    ZipCrypto,
}

/// What the user has chosen for all new entries.
pub(crate) struct Packer {
    pub method: u16,
    /// From 1 to 9.
    level: u8,
    /// With the bytes of the password.
    pub lock: Option<(Scheme, Zeroizing<Vec<u8>>)>,
    /// Do not try to compress what looks incompressible. The content decides, not the
    /// name: some pictures and documents become a good deal smaller.
    pub selective: bool,
    deflate: Arc<Compressors>,
    zopfli: Option<Ctx>,
}

/// The content of an entry as it is stored.
pub(crate) struct Packed {
    pub method: u16,
    pub crc: u32,
    pub size: u64,
    pub data: Vec<u8>,
    pub locked: Option<Scheme>,
}

impl Packer {
    pub fn new(
        method: u16,
        lock: Option<(Scheme, Zeroizing<Vec<u8>>)>,
        options: &CreateOptions,
        ctx: &Ctx,
    ) -> Self {
        let level = options.level;
        let selective = options.store_incompressible && level <= 6;
        let deflate = if selective {
            Compressors::new(level)
        } else {
            Compressors::thorough(level)
        };
        Packer {
            method: if level == 0 { method::STORE } else { method },
            level,
            lock,
            selective,
            deflate: Arc::new(deflate),
            zopfli: options
                .method
                .as_deref()
                .filter(|s| s.eq_ignore_ascii_case("zopfli"))
                .map(|_| ctx.clone()),
        }
    }

    /// Compress a whole file unless that makes it larger, then encrypt it.
    pub fn pack(&self, method: u16, content: Vec<u8>) -> Result<Packed> {
        let crc = crc32fast::hash(&content);
        let size = content.len() as u64;
        let packed = self.compress(method, &content)?;
        let (method, data) = match packed {
            Some(packed) if packed.len() < content.len() => (method, packed),
            _ => (method::STORE, content),
        };
        let Some((scheme, password)) = self.lock.as_ref().filter(|_| size > 0) else {
            return Ok(Packed {
                method,
                crc,
                size,
                data,
                locked: None,
            });
        };
        let out = Vec::with_capacity(data.len() + 64);
        let mut cipher = Cipher::new(out, *scheme, password, (crc >> 24) as u8)?;
        cipher.write_all(&data)?;
        Ok(Packed {
            method,
            crc,
            size,
            data: cipher.finish()?,
            locked: Some(*scheme),
        })
    }

    /// `None` if it is not worth it.
    fn compress(&self, method: u16, content: &[u8]) -> Result<Option<Vec<u8>>> {
        if method == method::STORE || content.is_empty() {
            return Ok(None);
        }
        if method == method::DEFLATE && self.zopfli.is_none() {
            // Cut into the same pieces as large files, as each is tested on its own.
            let count = content.len().div_ceil(PIECE_LEN);
            let mut out = Vec::new();
            for (n, piece) in content.chunks(PIECE_LEN).enumerate() {
                let before = &content[..n * PIECE_LEN];
                let packed = self.deflate.piece(before, piece, n + 1 == count)?;
                if count == 1 {
                    return Ok(Some(packed));
                }
                out.extend(packed);
            }
            return Ok(Some(out));
        }
        if self.selective && looks_incompressible(content) {
            return Ok(None);
        }
        let out = Vec::with_capacity(content.len() / 2);
        let size = content.len() as u64;
        let mut encoder = self.encoder(method, Some(size), 1, out)?;
        encoder.write_all(content)?;
        Ok(Some(encoder.finish()?))
    }

    /// Compress a file of this size, if it is known, on several threads.
    pub fn encoder<W: Write>(
        &self,
        method: u16,
        size: Option<u64>,
        threads: usize,
        out: W,
    ) -> Result<Encoder<W>> {
        if method == method::DEFLATE {
            if let Some(ctx) = &self.zopfli {
                let options = zopfli::Options {
                    iteration_count: NonZeroU64::new(u64::from(self.level) * 2)
                        .unwrap_or(NonZeroU64::MIN),
                    ..Default::default()
                };
                let writer = zopfli::DeflateEncoder::new(options, zopfli::BlockType::Dynamic, out);
                return Ok(Encoder::Zopfli(Box::new(writer), ctx.clone()));
            }
            let compressors = Arc::clone(&self.deflate);
            let writer = DeflateWriter::with(out, compressors, threads);
            return Ok(Encoder::Deflate(writer));
        }
        Encoder::new(method, self.level, size, threads, out)
    }
}

/// Encrypts what is written to it.
pub(crate) enum Cipher<W: Write> {
    None(W),
    Aes(Box<winzip_aes::EncryptWriter<W>>),
    ZipCrypto(zipcrypto::EncryptWriter<W>),
}

impl<W: Write> Cipher<W> {
    /// Write the header of the encrypted data. For ZipCrypto it ends with `check`, by
    /// which wrong passwords are told.
    pub fn new(mut out: W, scheme: Scheme, password: &[u8], check: u8) -> Result<Self> {
        Ok(match scheme {
            Scheme::Aes(size) => {
                let writer = winzip_aes::EncryptWriter::new(out, password, size, winzip_aes::aes)?;
                Cipher::Aes(Box::new(writer))
            }
            Scheme::ZipCrypto => {
                let (keys, header) = zipcrypto::Keys::create(password, check)?;
                out.write_all(&header)?;
                Cipher::ZipCrypto(zipcrypto::EncryptWriter::new(out, keys))
            }
        })
    }

    pub fn finish(self) -> Result<W> {
        Ok(match self {
            Cipher::None(out) => out,
            Cipher::Aes(writer) => writer.finish()?,
            Cipher::ZipCrypto(writer) => writer.into_inner(),
        })
    }
}

impl<W: Write> Write for Cipher<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Cipher::None(w) => w.write(buf),
            Cipher::Aes(w) => w.write(buf),
            Cipher::ZipCrypto(w) => w.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Cipher::None(w) => w.flush(),
            Cipher::Aes(w) => w.flush(),
            Cipher::ZipCrypto(w) => w.flush(),
        }
    }
}

/// Compresses what is written to it. The result does not depend on the number of
/// threads.
pub(crate) enum Encoder<W: Write> {
    Store(W),
    Deflate(DeflateWriter<W>),
    Zopfli(Box<zopfli::DeflateEncoder<W>>, Ctx),
    Bzip2(BzEncoder<W>),
    Lzma(Box<LzmaWriter<BufWriter<W>>>),
    Xz(Box<XzWriter<W>>),
    XzBlocks(Box<XzWriterMt<W>>),
    Zstd(zstd::Encoder<W>),
    Ppmd(Box<Ppmd8Encoder<BufWriter<W>>>),
}

impl<W: Write> Encoder<W> {
    /// `level` is on the common scale from 1 to 9.
    fn new(method: u16, level: u8, size: Option<u64>, threads: usize, mut out: W) -> Result<Self> {
        Ok(match method {
            method::STORE => Encoder::Store(out),
            method::BZIP2 => {
                let level = bzip2::Compression::new(level.clamp(1, 9).into());
                Encoder::Bzip2(BzEncoder::new(out, level))
            }
            method::LZMA => {
                let options = lzma_options(level, size);
                // The version of the LZMA SDK that wrote the data, which nobody looks
                // at, and the length of the properties.
                let mut head = vec![9, 20, 5, 0, options.get_props()];
                head.extend(options.dict_size.to_le_bytes());
                out.write_all(&head)?;
                let out = BufWriter::new(out);
                let writer = LzmaWriter::new(out, &options, false, true, None)?;
                Encoder::Lzma(Box::new(writer))
            }
            method::XZ => {
                let mut options = XzOptions::with_preset(level.into());
                options.lzma_options = lzma_options(level, size);
                // There is another CRC-32 around it, and some programs know no other.
                options.set_check_sum_type(CheckType::Crc32);
                // Blocks are compressed independently of each other.
                let block = (u64::from(options.lzma_options.dict_size) * 3).max(1 << 20);
                if size.is_some_and(|size| size <= block) {
                    Encoder::Xz(Box::new(XzWriter::new(out, options)?))
                } else {
                    let memory = u64::from(options.lzma_options.get_memory_usage()) << 10;
                    let affordable = (2 << 30) / (memory + 2 * block);
                    let threads = (threads as u64).min(affordable).max(1);
                    options.set_block_size(NonZeroU64::new(block));
                    let writer = XzWriterMt::new(out, options, threads as u32)?;
                    Encoder::XzBlocks(Box::new(writer))
                }
            }
            method::ZSTD => Encoder::Zstd(zstd::Encoder::new(out, level, size, threads)?),
            method::PPMD => {
                let level = u32::from(level.clamp(1, 9));
                let order = 3 + level;
                // Small files cannot fill the memory, which has to be available for
                // unpacking as well.
                let enough = size.map_or(u64::MAX, |size| size.div_ceil(1 << 20) * 16);
                let mebibytes = (1 << (level - 1)).min(enough) as u32;
                let head = (order - 1) | (mebibytes - 1) << 4;
                out.write_all(&(head as u16).to_le_bytes())?;
                let out = BufWriter::new(out);
                let writer = Ppmd8Encoder::new(out, order, mebibytes << 20, RestoreMethod::Restart)
                    .map_err(|e| Error::internal("PPMd refused its settings").with_source(e))?;
                Encoder::Ppmd(Box::new(writer))
            }
            _ => return Err(Error::internal("no encoder for this method")),
        })
    }

    pub fn finish(self) -> Result<W> {
        let unbuffered = |out: BufWriter<W>| out.into_inner().map_err(|e| e.into_error());
        Ok(match self {
            Encoder::Store(out) => out,
            Encoder::Deflate(encoder) => encoder.finish()?,
            Encoder::Zopfli(encoder, _) => encoder.finish()?,
            Encoder::Bzip2(encoder) => encoder.finish()?,
            Encoder::Lzma(encoder) => unbuffered(encoder.finish()?)?,
            Encoder::Xz(encoder) => encoder.finish()?,
            Encoder::XzBlocks(encoder) => encoder.finish()?,
            Encoder::Zstd(encoder) => encoder.finish()?,
            // 7-Zip insists on a mark at the end, others ignore it.
            Encoder::Ppmd(encoder) => unbuffered(encoder.finish(true)?)?,
        })
    }
}

/// Settings for a file of this size. A dictionary that is larger than the file would
/// only cost memory, also when it is unpacked.
fn lzma_options(level: u8, size: Option<u64>) -> LzmaOptions {
    let mut options = LzmaOptions::with_preset(level.into());
    if let Some(size) = size {
        let useful = size.clamp(DICT_SIZE_MIN.into(), u32::MAX.into());
        options.dict_size = options.dict_size.min(useful as u32);
    }
    options
}

impl<W: Write> Write for Encoder<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Encoder::Store(w) => w.write(buf),
            Encoder::Deflate(w) => w.write(buf),
            Encoder::Zopfli(w, ctx) => {
                // Zopfli compresses each write as a block. Bound its working
                // memory and give cancellation a chance between slow blocks.
                ctx.check_cancelled()?;
                w.write(buf.get(..128 << 10).unwrap_or(buf))
            }
            Encoder::Bzip2(w) => w.write(buf),
            Encoder::Lzma(w) => w.write(buf),
            Encoder::Xz(w) => w.write(buf),
            Encoder::XzBlocks(w) => w.write(buf),
            Encoder::Zstd(w) => w.write(buf),
            Encoder::Ppmd(w) => w.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        // Flushing would only make the data larger.
        Ok(())
    }
}
