//! Compression methods and their decoders.

use std::{
    borrow::Cow,
    io::{self, BufReader, Read},
};

use babydeer_codecs::{
    pkzip::{implode, reduce, shrink},
    winzip_aes::KeySize,
    zstd,
};
use babydeer_core::{Error, ErrorCode, Limits, Result};
use bzip2::bufread::MultiBzDecoder;
use deflate64::Deflate64Decoder;
use flate2::bufread::DeflateDecoder;
use lzma_rust2::{LzmaReader, XzReader};
use ppmd_rust::{Ppmd8Decoder, RestoreMethod};

use crate::{
    FULL,
    records::{Fields, Header, extra, find_extra, flag},
};

/// Numbers of the methods.
pub(crate) mod method {
    pub const STORE: u16 = 0;
    pub const SHRINK: u16 = 1;
    /// With compression factor 1. The next three have the factors up to 4.
    pub const REDUCE: u16 = 2;
    pub const IMPLODE: u16 = 6;
    pub const DEFLATE: u16 = 8;
    pub const DEFLATE64: u16 = 9;
    pub const BZIP2: u16 = 12;
    pub const LZMA: u16 = 14;
    /// Used for Zstandard before it got its final number.
    pub const OLD_ZSTD: u16 = 20;
    pub const ZSTD: u16 = 93;
    pub const MP3: u16 = 94;
    pub const XZ: u16 = 95;
    pub const JPEG: u16 = 96;
    pub const WAVPACK: u16 = 97;
    pub const PPMD: u16 = 98;
    /// Encrypted by WinZip's scheme; the real method is in an extra field.
    pub const AES: u16 = 99;
}

pub(crate) fn is_known(id: u16) -> bool {
    matches!(id, 0..=10 | 12 | 14 | 16 | 18..=20 | 92..=99)
}

pub(crate) fn name(id: u16) -> Cow<'static, str> {
    Cow::Borrowed(match id {
        method::STORE => "Store",
        method::SHRINK => "Shrink",
        method::REDUCE..method::IMPLODE => return format!("Reduce {}", id - 1).into(),
        method::IMPLODE => "Implode",
        method::DEFLATE => "Deflate",
        method::DEFLATE64 => "Deflate64",
        10 => "PKWARE Implode",
        method::BZIP2 => "BZip2",
        method::LZMA => "LZMA",
        method::ZSTD | method::OLD_ZSTD => "Zstandard",
        method::MP3 => "MP3 (packMP3)",
        method::XZ => "XZ",
        method::JPEG => "JPEG (WinZip)",
        method::WAVPACK => "WavPack",
        method::PPMD => "PPMd",
        _ => return format!("method {id}").into(),
    })
}

/// Method and encryption for people, for example `AES-256 Deflate`.
pub(crate) fn describe(header: &Header, aes: Option<AesInfo>) -> String {
    let id = aes.map_or(header.method, |aes| aes.method);
    let name = name(id);
    match (header.is_encrypted(), aes) {
        (false, _) => name.into_owned(),
        (true, Some(aes)) => format!("AES-{} {name}", aes.key_size.key_len() * 8),
        (true, None) if header.has(flag::STRONG) => format!("PKWARE encryption {name}"),
        (true, None) => format!("ZipCrypto {name}"),
    }
}

/// The extra field of an entry encrypted by WinZip's scheme:
/// `version (2) | "AE" | key size: 1, 2 or 3 | method (2)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AesInfo {
    /// In the second version of the scheme the CRC is left out, because it tells
    /// something about short files.
    pub has_crc: bool,
    pub key_size: KeySize,
    pub method: u16,
}

impl AesInfo {
    pub fn of(header: &Header, area: &[u8]) -> Option<Self> {
        if header.method != method::AES || !header.is_encrypted() {
            return None;
        }
        let mut f = Fields(find_extra(area, extra::AES)?);
        let version = f.u16()?;
        let vendor = f.array()?;
        let key_size = match f.u8()? {
            1 => KeySize::Bits128,
            2 => KeySize::Bits192,
            3 => KeySize::Bits256,
            _ => return None,
        };
        (vendor == *b"AE").then_some(AesInfo {
            has_crc: version == 1,
            key_size,
            method: f.u16()?,
        })
    }

    pub fn to_field(self) -> [u8; 7] {
        let version = if self.has_crc { 1 } else { 2 };
        let strength = match self.key_size {
            KeySize::Bits128 => 1,
            KeySize::Bits192 => 2,
            KeySize::Bits256 => 3,
        };
        let [low, high] = self.method.to_le_bytes();
        [version, 0, b'A', b'E', strength, low, high]
    }
}

/// Unpacks the data of an entry.
pub(crate) enum Decoder<'a, R: Read> {
    Store(R),
    Deflate(DeflateDecoder<BufReader<R>>),
    Other(Box<dyn Read + 'a>),
}

impl<'a, R: Read + 'a> Decoder<'a, R> {
    /// A decoder for `input`, which must end with the packed data. `size` is needed
    /// by methods that do not mark the end of the data.
    pub fn new(
        id: u16,
        flags: u16,
        mut input: R,
        size: Option<u64>,
        limits: &Limits,
    ) -> Result<Self> {
        const BUFFER: usize = 32 << 10;
        let size = || {
            size.ok_or_else(|| {
                Error::unsupported_method(format!(
                    "{} data of unknown size cannot be unpacked",
                    name(id)
                ))
            })
        };
        let buffered = |input| BufReader::with_capacity(BUFFER, input);
        let unsupported = || {
            Error::unsupported_method(format!(
                "files compressed with {} cannot be unpacked",
                name(id)
            ))
        };
        let other: Box<dyn Read + 'a> = match id {
            method::STORE => return Ok(Decoder::Store(input)),
            method::DEFLATE => {
                return Ok(Decoder::Deflate(DeflateDecoder::new(buffered(input))));
            }
            _ if !FULL => return Err(unsupported()),
            method::DEFLATE64 => {
                let decoder = Deflate64Decoder::with_buffer(buffered(input));
                Box::new(decoder)
            }
            method::BZIP2 => Box::new(MultiBzDecoder::new(buffered(input))),
            method::ZSTD | method::OLD_ZSTD => {
                Box::new(zstd::Decoder::new(buffered(input), limits)?)
            }
            method::XZ => {
                let limit = limits.max_decoder_memory.unwrap_or(u64::MAX) >> 10;
                let limit = u32::try_from(limit).unwrap_or(u32::MAX);
                Box::new(XzReader::new_mem_limit(input, true, limit))
            }
            method::LZMA => {
                // Version of the SDK (2), length of the properties (2), properties.
                let mut head = [0; 9];
                input.read_exact(&mut head)?;
                let [_, _, 5, 0, props, dict @ ..] = head else {
                    return Err(Error::corrupt("the LZMA header is damaged"));
                };
                let marked = flags & flag::LZMA_END_MARKER != 0;
                let len = if marked { u64::MAX } else { size()? };
                let mut dictionary = u32::from_le_bytes(dict);
                if let Ok(size) = size() {
                    // More than the size of the file is never used.
                    dictionary = dictionary.min(size.clamp(4096, u32::MAX.into()) as u32);
                }
                let memory = lzma_rust2::lzma_get_memory_usage_by_props(dictionary, props)
                    .map_err(|_| Error::corrupt("the LZMA header is damaged"))?;
                limits.check_decoder_memory(u64::from(memory) << 10)?;
                let reader = LzmaReader::new_with_props(input, len, props, dictionary, None)
                    .map_err(damaged)?;
                Box::new(reader)
            }
            method::PPMD => {
                // Order - 1 (4 bits), memory in MiB - 1 (8), what to do when it is used up.
                let mut head = [0; 2];
                input.read_exact(&mut head)?;
                let head = u16::from_le_bytes(head);
                let order = u32::from(head & 0xf) + 1;
                let memory = (u32::from(head >> 4 & 0xff) + 1) << 20;
                let restore = match head >> 12 {
                    0 => RestoreMethod::Restart,
                    1 => RestoreMethod::CutOff,
                    _ => return Err(Error::unsupported_method("unknown variant of PPMd")),
                };
                limits.check_decoder_memory(memory.into())?;
                let decoder = Ppmd8Decoder::new(buffered(input), order, memory, restore);
                let decoder = decoder.map_err(|e| match e {
                    ppmd_rust::Error::IoError(e) => damaged(e),
                    _ => Error::corrupt("the PPMd header is damaged"),
                })?;
                Box::new(decoder.take(size()?))
            }
            method::SHRINK => Box::new(shrink::Decoder::new(buffered(input), size()?)),
            method::REDUCE..method::IMPLODE => {
                let factor = (id - 1) as u8;
                let decoder = reduce::Decoder::new(buffered(input), factor, size()?);
                Box::new(decoder)
            }
            method::IMPLODE => {
                let large_window = flags & 2 != 0;
                let literal_tree = flags & 4 != 0;
                let decoder =
                    implode::Decoder::new(buffered(input), large_window, literal_tree, size()?);
                Box::new(decoder)
            }
            _ => return Err(unsupported()),
        };
        Ok(Decoder::Other(other))
    }

    /// How many packed bytes were needed, if that is known.
    pub fn consumed(&self) -> Option<u64> {
        match self {
            Decoder::Deflate(decoder) => Some(decoder.total_in()),
            _ => None,
        }
    }
}

impl<R: Read> Read for Decoder<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let result = match self {
            Decoder::Store(d) => return d.read(buf),
            Decoder::Deflate(d) => d.read(buf),
            Decoder::Other(d) => d.read(buf),
        };
        result.map_err(|e| match e.kind() {
            io::ErrorKind::Interrupted => e,
            _ => damaged(e).into(),
        })
    }
}

/// Decoders say "invalid input" and the like, which sounds as if somebody had made a
/// mistake in calling them.
fn damaged(error: io::Error) -> Error {
    let kind = error.kind();
    let error = Error::from(error);
    match (error.code(), kind) {
        (ErrorCode::Io, io::ErrorKind::OutOfMemory) => {
            Error::limit("the entry needs too much memory for unpacking").with_source(error)
        }
        (ErrorCode::Io, io::ErrorKind::InvalidInput | io::ErrorKind::Other)
        | (ErrorCode::Corrupt, _)
            if std::error::Error::source(&error).is_some() =>
        {
            Error::corrupt("the packed data is damaged").with_source(error)
        }
        (ErrorCode::Truncated, _) if std::error::Error::source(&error).is_some() => {
            Error::truncated("the packed data ends too early").with_source(error)
        }
        _ => error,
    }
}
