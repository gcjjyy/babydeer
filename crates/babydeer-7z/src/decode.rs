//! Unpacking folders: one reader for each coder, each reading from those before it.

use std::{
    io::{self, BufReader, Read},
    ops::Range,
    sync::Arc,
};

use babydeer_codecs::{
    lzma2::{self, Effort},
    zstd,
};
use babydeer_core::{
    Ctx, Error, ErrorCode, Password, Result,
    reader::{Decoded, classify},
    source::{SharedSource, SourceExt},
};
use flate2::bufread::DeflateDecoder;
use lzma_rust2::{
    Lzma2Reader, LzmaReader,
    filter::{bcj::BcjReader, bcj2::Bcj2Reader, delta::DeltaReader},
};

use crate::{
    FULL,
    crypto::{Decrypted, Keys, Params, read_full},
    frames::{Codec, FramesReader},
    header::{Coder, Folder, Origin, START_LEN, Streams},
    methods,
};

pub type Stage = Box<dyn Read + Send>;

pub const BUFFER: usize = 128 << 10;
/// Decoders accept neither smaller nor larger dictionaries.
const MIN_DICTIONARY: u32 = 4096;
const MAX_DICTIONARY: u32 = !15;

/// What is needed to decrypt.
#[derive(Clone, Copy)]
pub struct Secret<'a> {
    pub password: &'a Password,
    pub keys: &'a Keys,
    pub ctx: &'a Ctx,
}

/// Memory for unpacking a folder. All of its coders work at the same time. Fails if
/// one of them is unknown, so that nobody is asked for a password in vain.
pub fn memory(streams: &Streams, folder: &Folder) -> Result<u64> {
    let coders = folder.shape.coders.iter().zip(streams.coder_sizes(folder));
    let mut sum = 0_u64;
    for (coder, &size) in coders {
        if !methods::is_supported(coder.method) {
            return Err(methods::unsupported(coder.method));
        }
        sum = sum.saturating_add(coder.memory(size)?);
    }
    Ok(sum)
}

/// Where a folder is.
#[derive(Clone, Copy)]
pub struct Place<'a> {
    /// Begins with the signature of the archive.
    pub source: &'a SharedSource,
    pub streams: &'a Streams,
    pub folder: &'a Folder,
}

/// What to do for the content of a folder.
#[derive(Clone)]
pub struct Request<'a> {
    pub secret: Option<Secret<'a>>,
    /// The part that is needed. What lies before it may be returned as zeros.
    pub wanted: Range<u64>,
    pub effort: Effort,
}

impl<'a> Request<'a> {
    /// Everything, on a single thread.
    pub fn plain(secret: Option<Secret<'a>>) -> Self {
        Request {
            secret,
            wanted: 0..u64::MAX,
            effort: Effort::SINGLE,
        }
    }
}

/// The content of a folder.
///
/// The caller checks the [`memory`], except for that of Zstandard, which only the
/// data itself tells.
pub fn open(place: Place<'_>, request: Request<'_>, ctx: &Ctx) -> Result<Decoded<Stage>> {
    let opener = Opener {
        place,
        request,
        ctx,
    };
    let output = opener.coder(place.folder.shape.last);
    output.map(Decoded).map_err(classify)
}

struct Opener<'a> {
    place: Place<'a>,
    request: Request<'a>,
    ctx: &'a Ctx,
}

impl Opener<'_> {
    /// Data that can be read from anywhere, which is what the file contains and what
    /// is encrypted there.
    fn source(&self, origin: Origin) -> Result<Option<SharedSource>> {
        // A part of what a damaged archive announces may be missing.
        let part = |source: &SharedSource, start: u64, len: u64| {
            let available = source.size().saturating_sub(start);
            source.slice(start.min(source.size()), len.min(available))
        };
        let index = match origin {
            Origin::Coder(index) => index,
            Origin::Packed(number) => {
                let (start, len) = self.place.streams.packed_stream(self.place.folder, number);
                let start = start.saturating_add(START_LEN as u64);
                return part(self.place.source, start, len).map(Some);
            }
        };
        let shape = &self.place.folder.shape;
        let coder = &shape.coders[index];
        let (methods::AES, [origin]) = (coder.method, &shape.inputs[coder.inputs.clone()]) else {
            return Ok(None);
        };
        let Some(input) = self.source(*origin)? else {
            return Ok(None);
        };
        let params = Params::parse(&coder.properties)?;
        let Some(secret) = self.request.secret else {
            return Err(Error::new(
                ErrorCode::PasswordRequired,
                "a password is required",
            ));
        };
        let key = secret.keys.get(secret.password, &params, secret.ctx)?;
        let decrypted: SharedSource = Arc::new(Decrypted::new(input, key, &params));
        // Without what was added to fill up the last block.
        let size = self.place.streams.coder_size(self.place.folder, index);
        part(&decrypted, 0, size).map(Some)
    }

    fn input(&self, origin: Origin) -> Result<Stage> {
        match (self.source(origin)?, origin) {
            (Some(source), _) => Ok(Box::new(source.cursor())),
            (None, Origin::Coder(index)) => self.coder(index),
            (None, Origin::Packed(_)) => Err(Error::internal("packed data is not in the file")),
        }
    }

    fn coder(&self, index: usize) -> Result<Stage> {
        let shape = &self.place.folder.shape;
        let coder = &shape.coders[index];
        let size = self.place.streams.coder_size(self.place.folder, index);
        let origins = &shape.inputs[coder.inputs.clone()];
        let output: Stage = match *origins {
            [origin] if coder.method == methods::LZMA2 => self.lzma2(index, size, origin)?,
            [origin] if FULL && coder.method == methods::BROTLI => {
                self.frames(Codec::Brotli, origin)?
            }
            [origin] if FULL && coder.method == methods::LZ4 => self.frames(Codec::Lz4, origin)?,
            // It was looked for in `source`.
            [_] if coder.method == methods::AES => return Err(unusual_order()),
            [origin] => self.single(coder, size, origin)?,
            [_, _, _, _] if coder.method == methods::BCJ2 => {
                let inputs = origins.iter().map(|&origin| {
                    let input = self.input(origin)?;
                    Ok(BufReader::with_capacity(BUFFER, input))
                });
                Box::new(Bcj2Reader::new(inputs.collect::<Result<_>>()?, size))
            }
            _ => {
                return Err(Error::unsupported_method(
                    "a method is used with an unusual number of streams",
                ));
            }
        };
        // Some methods do not know where to stop, and encryption adds bytes.
        Ok(Box::new(output.take(size)))
    }

    fn lzma2(&self, index: usize, size: u64, origin: Origin) -> Result<Stage> {
        let shape = &self.place.folder.shape;
        let dictionary = window(shape.coders[index].lzma2()?, size);
        let Some(packed) = self.source(origin)? else {
            let input = BufReader::with_capacity(BUFFER, self.input(origin)?);
            return Ok(Box::new(Lzma2Reader::new(input, dictionary, None)));
        };
        let mut wanted = 0..size;
        // Positions are those in the folder if nothing but a filter follows, but a
        // filter depends on what comes before.
        if shape.packed == 1 {
            wanted.end = self.request.wanted.end.min(size);
            if index == shape.last {
                wanted.start = self.request.wanted.start.min(wanted.end);
            }
        }
        let effort = self.request.effort;
        let decoder = lzma2::Decoder::new(packed, dictionary, wanted, effort, self.ctx);
        Ok(Box::new(decoder))
    }

    fn frames(&self, codec: Codec, origin: Origin) -> Result<Stage> {
        let packed = self.source(origin)?.ok_or_else(unusual_order)?;
        Ok(Box::new(FramesReader::new(packed, codec, self.ctx)))
    }

    /// A coder that reads one stream.
    fn single(&self, coder: &Coder, size: u64, origin: Origin) -> Result<Stage> {
        let input = self.input(origin)?;
        let buffered = |input| BufReader::with_capacity(BUFFER, input);
        let branch_filter = |new: fn(Stage, usize) -> BcjReader<Stage>, input| -> Result<Stage> {
            Ok(Box::new(new(input, coder.start_address()? as usize)))
        };
        Ok(match coder.method {
            methods::COPY => input,
            methods::LZMA => {
                let (props, dictionary) = coder.lzma()?;
                let dictionary = window(dictionary, size);
                Box::new(LzmaReader::new_with_props(
                    input, size, props, dictionary, None,
                )?)
            }
            methods::PPMD => {
                let (order, memory) = coder.ppmd()?;
                let reader = ppmd_rust::Ppmd7Decoder::new(buffered(input), order.into(), memory);
                Box::new(reader.map_err(|e| match e {
                    ppmd_rust::Error::IoError(e) => e.into(),
                    e => Error::corrupt(e.to_string()),
                })?)
            }
            methods::BZIP2 => bzip2_reader(input),
            methods::DEFLATE => Box::new(DeflateDecoder::new(buffered(input))),
            methods::DEFLATE64 if FULL => {
                Box::new(deflate64::Deflate64Decoder::with_buffer(buffered(input)))
            }
            methods::ZSTD if FULL => {
                Box::new(zstd::Decoder::new(buffered(input), self.ctx.limits())?)
            }
            methods::DELTA => Box::new(DeltaReader::new(input, coder.delta()?)),
            methods::SWAP2 => Box::new(SwapReader::new(input, 2)),
            methods::SWAP4 => Box::new(SwapReader::new(input, 4)),
            methods::BCJ_X86 | methods::OLD_BCJ_X86 => branch_filter(BcjReader::new_x86, input)?,
            methods::PPC | methods::OLD_PPC => branch_filter(BcjReader::new_ppc, input)?,
            methods::IA64 | methods::OLD_IA64 => branch_filter(BcjReader::new_ia64, input)?,
            methods::ARM | methods::OLD_ARM => branch_filter(BcjReader::new_arm, input)?,
            methods::ARM_THUMB | methods::OLD_ARM_THUMB => {
                branch_filter(BcjReader::new_arm_thumb, input)?
            }
            methods::SPARC | methods::OLD_SPARC => branch_filter(BcjReader::new_sparc, input)?,
            methods::ARM64 => branch_filter(BcjReader::new_arm64, input)?,
            methods::RISCV => branch_filter(BcjReader::new_riscv, input)?,
            other => return Err(methods::unsupported(other)),
        })
    }
}

/// Nobody packs or encrypts data twice.
fn unusual_order() -> Error {
    Error::unsupported_method("the methods are combined in an unusual order")
}

/// The dictionary that is really needed. Nothing refers further back than to the
/// beginning.
fn window(dictionary: u32, size: u64) -> u32 {
    let size = u32::try_from(size).unwrap_or(u32::MAX);
    dictionary.min(size).clamp(MIN_DICTIONARY, MAX_DICTIONARY)
}

/// Kept in one place, so that the library can be exchanged.
fn bzip2_reader(input: Stage) -> Stage {
    let input = BufReader::with_capacity(BUFFER, input);
    Box::new(bzip2::bufread::MultiBzDecoder::new(input))
}

/// Reverses the bytes of every group of two or four. An incomplete group at the end
/// stays as it is.
struct SwapReader {
    inner: Stage,
    width: usize,
    buf: Box<[u8]>,
    ready: std::ops::Range<usize>,
}

impl SwapReader {
    fn new(inner: Stage, width: usize) -> Self {
        SwapReader {
            inner,
            width,
            buf: vec![0; BUFFER].into_boxed_slice(),
            ready: 0..0,
        }
    }
}

impl Read for SwapReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.ready.is_empty() {
            let len = read_full(&mut self.inner, &mut self.buf)?;
            for group in self.buf[..len].chunks_exact_mut(self.width) {
                group.reverse();
            }
            self.ready = 0..len;
        }
        let ready = &self.buf[self.ready.clone()];
        let len = ready.len().min(buf.len());
        buf[..len].copy_from_slice(&ready[..len]);
        self.ready.start += len;
        Ok(len)
    }
}
