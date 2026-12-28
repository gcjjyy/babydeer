//! Compressed streams: recognising, unpacking and packing them.
//!
//! The formats of this crate know nothing about the methods. They ask [`Codec::detect`]
//! what a file is packed with, read its content through [`Unpacked`] and write through
//! [`Codec::encoder`].

mod brotli;
mod compress;
mod gzip;
mod lzip;
mod lzma;
mod read_ahead;
mod sizes;
mod unpacked;
mod window;

use std::{
    error::Error as _,
    fmt,
    io::{self, BufReader, Read, Write},
    sync::Arc,
};

use babydeer_codecs::{bzip2, lz4, pbzx, xz, zstd};
use babydeer_core::{
    Ctx, Error, ErrorCode, Limits, Result,
    output::Output,
    source::{SharedSource, SourceExt},
};

pub(crate) use gzip::Header as GzipHeader;
use unpacked::Watched;
pub(crate) use unpacked::{Unpacked, is_about_data, is_damage};
pub(crate) use window::Window;

/// A way to compress a stream of bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Codec {
    Gzip,
    Bzip2,
    Xz,
    Zstd,
    Lz4,
    Lzip,
    Lzma,
    Brotli,
    Compress,
    /// Only for reading, and not one of [`Codec::ALL`].
    Pbzx,
}

/// How to unpack.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Decoding {
    pub limits: Limits,
    pub threads: usize,
    /// After an error, go on with the next part that is intact.
    pub lenient: bool,
}

/// Settings that not every method knows.
#[derive(Debug, Clone, Default)]
pub(crate) struct Encoding<'a> {
    /// On the common scale from 0 to 9.
    pub level: u8,
    /// Size of the content.
    pub size: Option<u64>,
    /// Name of the content.
    pub name: Option<&'a str>,
    /// When the content was changed, in seconds since 1970.
    pub modified: Option<u32>,
    pub dictionary: Option<u32>,
}

/// Compresses what is written to it.
pub(crate) trait Encode: Write + Send {
    /// Write what is left and return the output.
    fn finish(self: Box<Self>) -> Result<Output>;
}

impl Codec {
    /// Those that can also be written.
    pub const ALL: [Codec; 9] = [
        Codec::Gzip,
        Codec::Bzip2,
        Codec::Xz,
        Codec::Zstd,
        Codec::Lz4,
        Codec::Lzip,
        Codec::Lzma,
        Codec::Brotli,
        Codec::Compress,
    ];

    /// Recognise a stream by its beginning. Nothing can be said about Brotli this way, and
    /// [`Codec::Lzma`] is only an educated guess.
    pub fn detect(head: &[u8]) -> Option<Codec> {
        if GzipHeader::of(head).is_some() {
            return Some(Codec::Gzip);
        }
        if head.starts_with(xz::MAGIC) {
            return Some(Codec::Xz);
        }
        if head.starts_with(pbzx::MAGIC) {
            return Some(Codec::Pbzx);
        }
        if let [b'B', b'Z', b'h', b'1'..=b'9', mark @ ..] = head
            && (mark.starts_with(b"1AY&SY") || mark.starts_with(b"\x17\x72\x45\x38\x50\x90"))
        {
            return Some(Codec::Bzip2);
        }
        if lzip::is_header(head) {
            return Some(Codec::Lzip);
        }
        if compress::is_header(head) {
            return Some(Codec::Compress);
        }
        match *behind_skippable_frames(head) {
            [0x28, 0xb5, 0x2f, 0xfd, ..] => return Some(Codec::Zstd),
            [a, b, c, d, ..] if [lz4::MAGIC, lz4::LEGACY_MAGIC].contains(&[a, b, c, d]) => {
                return Some(Codec::Lz4);
            }
            _ => {}
        }
        lzma::Header::of(head).map(|_| Codec::Lzma)
    }

    /// For messages.
    fn name(self) -> &'static str {
        match self {
            Codec::Gzip => "gzip",
            Codec::Bzip2 => "bzip2",
            Codec::Xz => "xz",
            Codec::Zstd => "Zstandard",
            Codec::Lz4 => "LZ4",
            Codec::Lzip => "lzip",
            Codec::Lzma => "LZMA",
            Codec::Brotli => "Brotli",
            Codec::Compress => "LZW",
            Codec::Pbzx => "pbzx",
        }
    }

    /// The method of the entries in such a stream.
    pub fn method(self) -> &'static str {
        match self {
            Codec::Gzip => "Deflate",
            Codec::Bzip2 => "BZip2",
            Codec::Xz | Codec::Pbzx => "LZMA2",
            Codec::Zstd => "Zstandard",
            Codec::Lz4 => "LZ4",
            Codec::Lzip | Codec::Lzma => "LZMA",
            Codec::Brotli => "Brotli",
            Codec::Compress => "LZW",
        }
    }

    /// The first `len` bytes of the content, or fewer if there are not so many. `None`
    /// if they cannot be unpacked.
    pub fn peek(self, source: &SharedSource, len: usize) -> Option<Vec<u8>> {
        let decoding = Decoding {
            limits: Limits {
                // Enough for the usual settings, and quick to set up.
                max_decoder_memory: Some(256 << 20),
                ..Limits::default()
            },
            threads: 1,
            lenient: false,
        };
        let watched = Arc::new(Watched::new(Arc::clone(source)));
        let mut data = Vec::new();
        let decoder = self.decoder(&watched, &decoding);
        let result = decoder.take(len as u64).read_to_end(&mut data);
        (result.is_ok() || !data.is_empty()).then_some(data)
    }

    /// The size of the content, if it can be found out without unpacking.
    pub fn unpacked_size(self, source: &SharedSource) -> Option<u64> {
        match self {
            Codec::Xz => xz::Index::read(source).map(|index| index.unpacked_size()),
            Codec::Pbzx => pbzx::unpacked_size(source),
            Codec::Zstd => sizes::zstd(source),
            Codec::Lz4 => sizes::lz4(source),
            Codec::Lzip => lzip::unpacked_size(source),
            Codec::Lzma => lzma::Header::of(&source.read_up_to_at(0, 16).ok()?)?.size,
            // The size at the end of gzip data is that of the last member, modulo 2^32.
            Codec::Gzip | Codec::Bzip2 | Codec::Brotli | Codec::Compress => None,
        }
    }

    /// The content comes with an error of the type [`HasRest`] at its end if the file goes on
    /// behind the stream. If unpacking cannot even begin, the first attempt to read says why.
    fn decoder(self, source: &Arc<Watched>, decoding: &Decoding) -> Box<dyn Read + Send> {
        match self.begin(source, decoding) {
            Ok(decoder) => Box::new(decoder),
            Err(e) => Box::new(Failed(Some(e))),
        }
    }

    fn begin(self, source: &Arc<Watched>, decoding: &Decoding) -> Result<Checked> {
        let Decoding {
            limits,
            threads,
            lenient,
        } = *decoding;
        let shared: SharedSource = Arc::clone(source) as _;
        let cursor = shared.cursor();
        let mut can_go_on = false;
        let decoder: Box<dyn Decode> = match self {
            Codec::Gzip => {
                can_go_on = lenient;
                gzip::decoder(cursor, threads, lenient)?
            }
            Codec::Bzip2 => {
                can_go_on = lenient;
                Box::new(bzip2::Decoder::new(cursor, threads).lenient(lenient))
            }
            Codec::Xz => {
                // Blocks that are unpacked on their own can also be left out.
                let index = (threads > 1 || lenient)
                    .then(|| xz::Index::read(source.inner()))
                    .flatten();
                let decoder = xz::Decoder::new(shared, index, threads, &limits);
                can_go_on = decoder.is_divided();
                Box::new(Strict(decoder))
            }
            Codec::Zstd => {
                let buffered = BufReader::with_capacity(256 << 10, cursor);
                Box::new(Strict(zstd::Decoder::new(buffered, &limits)?))
            }
            Codec::Lz4 => {
                can_go_on = lenient;
                let buffered = BufReader::with_capacity(256 << 10, cursor);
                Box::new(lz4::Decoder::new(buffered).lenient(lenient))
            }
            Codec::Lzip => {
                can_go_on = lenient;
                let members = (threads > 1 || lenient)
                    .then(|| lzip::members(source.inner()))
                    .flatten();
                lzip::decoder(shared, members, threads, limits, lenient)
            }
            Codec::Lzma => {
                let buffered = BufReader::with_capacity(256 << 10, cursor);
                Box::new(lzma::Decoder::new(buffered, &limits).map_err(|e| describe(e, self))?)
            }
            Codec::Brotli => Box::new(Strict(brotli::Decoder::new(cursor, &limits)?)),
            Codec::Compress => Box::new(Strict(compress::Decoder::new(cursor))),
            Codec::Pbzx => Box::new(Strict(pbzx::Decoder::new(shared, threads, &limits)?)),
        };
        Ok(Checked {
            inner: decoder,
            codec: self,
            can_go_on,
            is_over: false,
        })
    }

    /// Packs into `output`, with the threads of `ctx`.
    pub fn encoder(
        self,
        output: Output,
        encoding: &Encoding<'_>,
        ctx: &Ctx,
    ) -> Result<Box<dyn Encode>> {
        let Encoding {
            level,
            size,
            name,
            modified,
            dictionary,
        } = *encoding;
        Ok(match self {
            Codec::Gzip => Box::new(gzip::Encoder::new(
                output,
                level,
                name,
                modified,
                ctx.threads(),
            )?),
            Codec::Bzip2 => {
                // Smaller blocks save memory, but hardly any time.
                let blocks = if level >= 5 { 9 } else { 2 * level + 1 };
                Box::new(bzip2::Encoder::new(output, blocks, ctx.threads()))
            }
            Codec::Xz => Box::new(xz::Encoder::new(output, level, dictionary, ctx)?),
            Codec::Zstd => Box::new(zstd::Encoder::new(output, level, size, ctx.threads())?),
            Codec::Lz4 => Box::new(lz4::Encoder::new(output, size, ctx.threads())?),
            Codec::Lzip => Box::new(lzip::Encoder::new(output, level, dictionary, ctx)?),
            Codec::Lzma => Box::new(lzma::Encoder::new(output, level, dictionary, size)?),
            Codec::Brotli => Box::new(brotli::encoder(output, level, size)),
            Codec::Compress => Box::new(compress::Encoder::new(output)),
            Codec::Pbzx => return Err(Error::unsupported_operation("pbzx can only be read")),
        })
    }
}

/// Zstandard and LZ4 allow frames with arbitrary data anywhere, which decoders skip.
/// pzstd puts one in front of every frame.
fn behind_skippable_frames(mut data: &[u8]) -> &[u8] {
    while let [0x50..=0x5f, 0x2a, 0x4d, 0x18, a, b, c, d, rest @ ..] = data {
        let len = u32::from_le_bytes([*a, *b, *c, *d]) as usize;
        data = rest.get(len..).unwrap_or_default();
    }
    data
}

impl Encode for bzip2::Encoder<Output> {
    fn finish(self: Box<Self>) -> Result<Output> {
        (*self).finish()
    }
}

impl Encode for xz::Encoder<Output> {
    fn finish(self: Box<Self>) -> Result<Output> {
        (*self).finish()
    }
}

impl Encode for lz4::Encoder<Output> {
    fn finish(self: Box<Self>) -> Result<Output> {
        (*self).finish()
    }
}

impl Encode for zstd::Encoder<Output> {
    fn finish(self: Box<Self>) -> Result<Output> {
        Ok((*self).finish()?)
    }
}

/// No compression.
impl Encode for Output {
    fn finish(self: Box<Self>) -> Result<Output> {
        Ok(*self)
    }
}

/// A decoder that may come to the end of its data before that of the file.
trait Decode: Read + Send {
    /// Whether anything else than a few zeros follows. This is known at the end.
    fn has_rest(&self) -> bool;
}

impl<R: Read + Send> Decode for bzip2::Decoder<R> {
    fn has_rest(&self) -> bool {
        self.has_rest()
    }
}

impl<R: Read + Send> Decode for lz4::Decoder<R> {
    fn has_rest(&self) -> bool {
        self.has_rest()
    }
}

/// For decoders that take what follows for damage, and for methods without an end mark.
struct Strict<D>(D);

impl<D: Read> Read for Strict<D> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl<D: Read + Send> Decode for Strict<D> {
    fn has_rest(&self) -> bool {
        false
    }
}

/// Stands at the end of the content for the fact that the file goes on.
#[derive(Debug)]
struct HasRest;

impl fmt::Display for HasRest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the file goes on behind the end of the compressed data")
    }
}

impl std::error::Error for HasRest {}

/// Yields an error, and nothing after it.
struct Failed(Option<Error>);

impl Read for Failed {
    fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        self.0.take().map_or(Ok(0), |e| Err(e.into()))
    }
}

/// Tells what the errors of a decoder library mean. These call damaged data "invalid
/// input" or just "other", which looks like a problem with the disk.
struct Checked {
    inner: Box<dyn Decode>,
    codec: Codec,
    /// Whether there may be something behind an error.
    can_go_on: bool,
    is_over: bool,
}

impl Read for Checked {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.is_over {
            return Ok(0);
        }
        match self.inner.read(buf) {
            Ok(0) if !buf.is_empty() && self.inner.has_rest() => {
                self.is_over = true;
                Err(io::Error::other(HasRest))
            }
            Ok(n) => Ok(n),
            Err(e) => {
                self.is_over = !self.can_go_on && e.kind() != io::ErrorKind::Interrupted;
                Err(describe(e, self.codec))
            }
        }
    }
}

fn describe(error: io::Error, codec: Codec) -> io::Error {
    let ours = error.get_ref().and_then(|e| e.downcast_ref::<Error>());
    // An error from another thread comes with ours around it.
    let wrapped = ours
        .filter(|e| e.code() == ErrorCode::Io)
        .and_then(|e| e.source()?.downcast_ref::<io::Error>());
    let is_known = ours.is_some() && wrapped.is_none();
    let original = wrapped.unwrap_or(&error);
    if is_known
        || original.raw_os_error().is_some()
        || original.kind() == io::ErrorKind::Interrupted
    {
        return error;
    }
    let name = codec.name();
    let described = match original.kind() {
        io::ErrorKind::UnexpectedEof => Error::truncated(format!("the {name} data ends too early")),
        io::ErrorKind::OutOfMemory => {
            Error::limit(format!("unpacking the {name} data needs too much memory"))
        }
        io::ErrorKind::Unsupported => {
            Error::unsupported_method(format!("the {name} data is unusual: {original}"))
        }
        _ if original.to_string().contains("checksum") => {
            Error::checksum(format!("the checksum of the {name} data is wrong"))
        }
        _ => Error::corrupt(format!("the {name} data is damaged: {original}")),
    };
    described.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_are_recognised_by_their_beginning() {
        let cases: &[(&[u8], Option<Codec>)] = &[
            (b"\x1f\x8b\x08\0\0\0\0\0\0\x03", Some(Codec::Gzip)),
            // Reserved flags, or another method.
            (b"\x1f\x8b\x08\xff\0\0\0\0\0\x03", None),
            (b"\x1f\x8b\x07\0\0\0\0\0\0\x03", None),
            (b"BZh91AY&SY", Some(Codec::Bzip2)),
            (b"BZh9\x17\x72\x45\x38\x50\x90", Some(Codec::Bzip2)),
            (b"BZh9 is a text", None),
            (b"\xfd7zXZ\0\0\x04", Some(Codec::Xz)),
            (b"\x28\xb5\x2f\xfd\x04", Some(Codec::Zstd)),
            (
                b"\x50\x2a\x4d\x18\x02\0\0\0\xff\xff\x28\xb5\x2f\xfd",
                Some(Codec::Zstd),
            ),
            (
                b"\x5f\x2a\x4d\x18\x01\0\0\0\xff\x04\x22\x4d\x18",
                Some(Codec::Lz4),
            ),
            (b"\x02\x21\x4c\x18\0\0\0\0", Some(Codec::Lz4)),
            (b"\x50\x2a\x4d\x18\xff\xff\xff\xff", None),
            (b"LZIP\x01\x0c", Some(Codec::Lzip)),
            (b"LZIP\x01\xff", None),
            (b"\x1f\x9d\x90", Some(Codec::Compress)),
            (b"\x1f\x9d\x91", None),
            (
                b"\x5d\0\0\x80\0\xff\xff\xff\xff\xff\xff\xff\xff\0",
                Some(Codec::Lzma),
            ),
            (b"", None),
        ];
        for (head, expected) in cases {
            assert_eq!(Codec::detect(head), *expected, "{head:?}");
        }
    }
}
