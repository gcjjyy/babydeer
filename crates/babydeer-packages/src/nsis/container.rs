//! Where the data of an installer is, and how it is packed.

use std::io::{BufReader, Read};

use babydeer_codecs::dlz::{self, DlzDecoder};
use babydeer_core::{
    Ctx, Error, Result,
    engine::program_end,
    reader::Decoded,
    source::{SharedSource, SourceExt},
};
use flate2::bufread::DeflateDecoder;
use lzma_rust2::{LzmaReader, filter::bcj::BcjReader};

use crate::fields::Fields;

pub(super) const MAGIC: &[u8] = b"\xef\xbe\xad\xdeNullsoftInst";
const FIRST_HEADER_LEN: usize = 28;
/// Only these flags exist.
const FLAGS: u32 = 15;
const NO_CHECKSUM: u32 = 4;
/// The checksum does not cover what is before this position.
pub(super) const CHECKSUM_START: u64 = 512;
/// Installers begin at a multiple of this.
const STEP: usize = 512;

/// The highest bit of the length of an item says that it is packed.
const PACKED: u32 = 1 << 31;

const BUFFER: usize = 64 << 10;

/// What the data of an installer begins with.
#[derive(Debug, Clone, Copy)]
pub(super) struct FirstHeader {
    /// Where it is in the file.
    pub at: u64,
    flags: u32,
    script_len: u32,
    len: u32,
}

impl FirstHeader {
    pub fn parse(data: &[u8], at: u64) -> Option<Self> {
        let mut fields = Fields(data);
        let flags = fields.u32()?;
        let is_magic = fields.bytes(MAGIC.len())? == MAGIC;
        (is_magic && flags & !FLAGS == 0).then_some(FirstHeader {
            at,
            flags,
            script_len: fields.u32()?,
            len: fields.u32()?,
        })
    }

    /// Look behind the program, or for programs with wrong headers of their own in `head`,
    /// the beginning of the file.
    pub fn find(source: &SharedSource, head: &[u8]) -> Option<Self> {
        let end = program_end(source)?.next_multiple_of(STEP as u64);
        let behind = source.read_up_to_at(end, FIRST_HEADER_LEN).ok();
        let behind = behind.and_then(|data| FirstHeader::parse(&data, end));
        behind.or_else(|| {
            let steps = (0..head.len()).step_by(STEP);
            let mut found = steps.map(|at| FirstHeader::parse(&head[at..], at as u64));
            found.find_map(|header| header)
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Method {
    Store,
    Deflate,
    Bzip2,
    /// With a byte in front that says whether the filter for programs was used.
    Lzma {
        has_filter: bool,
    },
}

impl Method {
    /// Recognise the method by the first bytes of packed data.
    fn of(data: &[u8]) -> Method {
        let is_lzma =
            |data: &[u8]| matches!(data, [0x5d, 0, 0, _, _, 0, first, ..] if first & 0x80 == 0);
        match data {
            [0 | 1, rest @ ..] if is_lzma(rest) => Method::Lzma { has_filter: true },
            data if is_lzma(data) => Method::Lzma { has_filter: false },
            [0x31, ..=0x0d, ..] => Method::Bzip2,
            _ => Method::Deflate,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Method::Store => "Store",
            Method::Deflate => "Deflate",
            Method::Bzip2 => "BZip2",
            Method::Lzma { .. } => "LZMA",
        }
    }

    /// Whether `number` is what comes first in the unpacked data.
    fn begins_with(self, number: u32, data: &SharedSource, ctx: &Ctx) -> bool {
        let mut bytes = [0; 4];
        let result = self.decoder(data.cursor(), ctx);
        let result = result.and_then(|mut reader| Ok(reader.read_exact(&mut bytes)?));
        result.is_ok() && u32::from_le_bytes(bytes) == number
    }

    fn decoder<'a>(self, input: impl Read + 'a, ctx: &Ctx) -> Result<Box<dyn Read + 'a>> {
        let mut input = BufReader::with_capacity(BUFFER, input);
        let has_filter = match self {
            Method::Store => return Ok(Box::new(input)),
            Method::Deflate => return Ok(Box::new(DeflateDecoder::new(input))),
            Method::Bzip2 => {
                ctx.limits().check_decoder_memory(dlz::DECODER_MEMORY)?;
                return Ok(Box::new(DlzDecoder::nsis(input)));
            }
            Method::Lzma { has_filter } => has_filter,
        };
        let mut filter = [0];
        if has_filter {
            input.read_exact(&mut filter)?;
        }
        let mut head = [0; 5];
        input.read_exact(&mut head)?;
        let [parameters, dictionary @ ..] = head;
        let dictionary = u32::from_le_bytes(dictionary);
        ctx.limits().check_decoder_memory(dictionary.into())?;
        // The end is marked in the data.
        let reader = LzmaReader::new_with_props(input, u64::MAX, parameters, dictionary, None);
        let reader = Decoded(reader.map_err(|e| Error::corrupt(e.to_string()))?);
        Ok(match filter {
            [0] => Box::new(reader),
            _ => Box::new(BcjReader::new_x86(reader, 0)),
        })
    }
}

/// The items of an installer.
pub(super) struct Container {
    source: SharedSource,
    /// Everything between the first header and the checksum.
    data: SharedSource,
    first: FirstHeader,
    pub method: Method,
    pub is_solid: bool,
    /// Where the items behind the script begin, from which their positions are counted. In
    /// solid installers this is in the unpacked stream.
    items: u64,
    /// The file ends too early.
    pub is_cut: bool,
}

impl Container {
    /// Also returns the script.
    pub fn open(source: &SharedSource, ctx: &Ctx) -> Result<(Container, Vec<u8>)> {
        let head = source.read_up_to_at(0, babydeer_core::format::PROBE_HEAD_LEN)?;
        let first = FirstHeader::parse(&head, 0).or_else(|| FirstHeader::find(source, &head));
        let first = first.ok_or_else(|| Error::corrupt("this is not an NSIS installer"))?;

        let start = first.at + FIRST_HEADER_LEN as u64;
        let behind = if first.flags & NO_CHECKSUM == 0 { 4 } else { 0 };
        let len = u64::from(first.len).checked_sub(FIRST_HEADER_LEN as u64 + behind);
        let len = len.ok_or_else(|| Error::corrupt("the header of the installer is damaged"))?;
        let there = source.size().saturating_sub(start);
        let data = source.slice(start, len.min(there))?;

        let beginning = data.read_up_to_at(0, 16)?;
        let length = Fields(&beginning).u32().unwrap_or(0);
        let packed = beginning.get(4..).unwrap_or_default();
        // A packed script is shorter than 16 MiB, so that the last byte of its length is 80.
        // That can also be a part of the size of the dictionary for LZMA, or of any solid data.
        let (method, is_solid) = match (Method::of(&beginning), beginning.get(3)) {
            _ if length == first.script_len => (Method::Store, false),
            (method @ Method::Lzma { .. }, _) => (method, true),
            (method, Some(0x80)) if !method.begins_with(first.script_len, &data, ctx) => {
                (Method::of(packed), false)
            }
            (method, _) => (method, true),
        };
        let mut container = Container {
            source: SharedSource::clone(source),
            data,
            first,
            method,
            is_solid,
            items: 4,
            is_cut: there < len + behind,
        };
        let script_len = u64::from(first.script_len);
        ctx.limits().check_decoder_memory(script_len)?;
        let mut script = Vec::new();
        if is_solid {
            let mut stream = container.stream(ctx)?;
            if stream.item_len()? != script_len {
                let message = "the script of the installer is not where it should be";
                return Err(Error::corrupt(message));
            }
            stream
                .reader
                .by_ref()
                .take(script_len)
                .read_to_end(&mut script)?;
        } else {
            let mut reader = container.item(0, 0, ctx)?.reader;
            reader.by_ref().take(script_len).read_to_end(&mut script)?;
        }
        if script.len() as u64 != script_len {
            return Err(Error::truncated(
                "the script of the installer is incomplete",
            ));
        }
        container.items = 4 + match is_solid {
            true => script_len,
            false => u64::from(length & !PACKED),
        };
        Ok((container, script))
    }

    /// Length of the packed data.
    pub fn len(&self) -> u64 {
        self.data.size()
    }

    /// What is in front of the installer, if it is there.
    pub fn program(&self, ctx: &Ctx) -> Result<Vec<u8>> {
        if self.first.at == 0 {
            let message = "the uninstaller consists of parts of a program that is not here";
            return Err(Error::unsupported_method(message));
        }
        ctx.limits().check_decoder_memory(self.first.at)?;
        let len = usize::try_from(self.first.at);
        let len = len.map_err(|_| Error::limit("the program is too large"))?;
        self.source.read_vec_at(0, len)
    }

    /// Unpacked size, if it is known, and packed size of an item.
    pub fn sizes(&self, offset: u32) -> Option<(Option<u64>, u64)> {
        let at = self.items + u64::from(offset);
        let len = Fields(&self.data.read_vec_at(at, 4).ok()?).u32()?;
        let packed = u64::from(len & !PACKED);
        Some(((len & PACKED == 0).then_some(packed), packed))
    }

    /// An item of an installer that is not solid, or the one that comes after `skip` others
    /// behind it.
    pub fn item(&self, offset: u32, skip: usize, ctx: &Ctx) -> Result<Item<'_>> {
        // The script itself comes before all others.
        let start = if self.items == 4 { 0 } else { self.items };
        let mut at = start + u64::from(offset);
        for _ in 0..skip {
            let len = Fields(&self.data.read_vec_at(at, 4)?).u32().unwrap_or(0);
            at += 4 + u64::from(len & !PACKED);
        }
        let len = Fields(&self.data.read_vec_at(at, 4)?).u32().unwrap_or(0);
        let packed_len = u64::from(len & !PACKED);
        if at + 4 + packed_len > self.data.size() {
            return Err(match self.is_cut {
                true => Error::truncated("the installer ends too early"),
                false => Error::corrupt("a file lies outside of the installer"),
            });
        }
        let input = Tracked {
            position: self.first.at + at,
            inner: self.data.cursor_at(at + 4, packed_len),
            ctx: ctx.clone(),
        };
        let is_packed = len & PACKED != 0;
        let method = if is_packed {
            self.method
        } else {
            Method::Store
        };
        Ok(Item {
            reader: method.decoder(input, ctx)?,
            size: (!is_packed).then_some(packed_len),
        })
    }

    /// All items of a solid installer, beginning with the script.
    pub fn stream(&self, ctx: &Ctx) -> Result<Stream<'_>> {
        let input = Tracked {
            position: self.first.at,
            inner: self.data.cursor(),
            ctx: ctx.clone(),
        };
        Ok(Stream {
            reader: self.method.decoder(input, ctx)?,
            at: 0,
            items: self.items,
        })
    }

    /// Whether the installer is as it was made. `true` if there is no way to know.
    pub fn verify(&self, ctx: &Ctx) -> Result<bool> {
        if self.first.flags & NO_CHECKSUM != 0 || self.first.at < CHECKSUM_START {
            return Ok(true);
        }
        let end = self.first.at + u64::from(self.first.len) - 4;
        let mut input = self.source.cursor_at(CHECKSUM_START, end - CHECKSUM_START);
        let mut checksum = crc32fast::Hasher::new();
        let mut buffer = vec![0; 256 << 10];
        loop {
            ctx.check_cancelled()?;
            match input.read(&mut buffer)? {
                0 => break,
                n => checksum.update(&buffer[..n]),
            }
        }
        let expected = Fields(&self.source.read_up_to_at(end, 4)?).u32();
        Ok(expected == Some(checksum.finalize()))
    }
}

/// An item that was packed by itself.
pub(super) struct Item<'a> {
    pub reader: Box<dyn Read + 'a>,
    pub size: Option<u64>,
}

/// The unpacked data of a solid installer.
pub(super) struct Stream<'a> {
    pub reader: Box<dyn Read + 'a>,
    at: u64,
    items: u64,
}

impl Stream<'_> {
    /// Go to an item. `false` if it began before the current place.
    pub fn seek(&mut self, offset: u32) -> Result<bool> {
        let target = self.items + u64::from(offset);
        let Some(distance) = target.checked_sub(self.at) else {
            return Ok(false);
        };
        self.skip(distance)?;
        Ok(true)
    }

    fn skip(&mut self, len: u64) -> Result<()> {
        let skipped = std::io::copy(&mut self.by_ref().take(len), &mut std::io::sink())?;
        match skipped == len {
            true => Ok(()),
            false => Err(Error::truncated("the installer ends too early")),
        }
    }

    /// The length that the next item begins with.
    pub fn item_len(&mut self) -> Result<u64> {
        let mut len = [0; 4];
        self.read_exact(&mut len)?;
        Ok(u32::from_le_bytes(len).into())
    }
}

impl Read for Stream<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.reader.read(buf)?;
        self.at += n as u64;
        Ok(n)
    }
}

/// Packed data on its way to the decoder. Its position is the only measure of progress,
/// as the sizes of the files are not known.
struct Tracked<R> {
    inner: R,
    position: u64,
    ctx: Ctx,
}

impl<R: Read> Read for Tracked<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.ctx.check_cancelled()?;
        let n = self.inner.read(buf)?;
        self.position += n as u64;
        self.ctx.set_input_done(self.position);
        Ok(n)
    }
}
