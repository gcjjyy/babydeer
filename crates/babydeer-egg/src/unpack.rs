//! From blocks back to the content of files.

use std::{
    cell::RefCell,
    io::{self, BufReader, Cursor, Read},
    rc::Rc,
    slice,
};

use babydeer_codecs::azo::{self, AzoDecoder};
use babydeer_core::{
    Ctx, Error, ErrorCode, Limits,
    reader::VerifyingReader,
    source::{SharedSource, SourceExt},
};
use bzip2::bufread::BzDecoder;
use flate2::bufread::DeflateDecoder;
use lzma_rust2::LzmaReader;

use crate::{record::Method, scan::Block};

/// Most data to read at once, so that cancelling does not take long.
const STEP: usize = 256 << 10;

/// What precedes LZMA data: the version of the LZMA SDK (4.65, written as 4 and
/// hexadecimal 41), the length of the properties, and the properties.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LzmaHeader {
    /// `(pb * 5 + lp) * 9 + lc`
    pub properties: u8,
    pub dictionary: u32,
}

impl LzmaHeader {
    pub const LEN: usize = 9;
    /// The part that is always the same.
    pub const START: [u8; 4] = [4, 0x41, 5, 0];

    fn parse(bytes: &[u8; Self::LEN]) -> Option<Self> {
        let [_, _, 5, 0, properties, dictionary @ ..] = *bytes else {
            return None;
        };
        (properties < 9 * 5 * 5).then_some(LzmaHeader {
            properties,
            dictionary: u32::from_le_bytes(dictionary),
        })
    }

    pub fn to_bytes(self) -> [u8; Self::LEN] {
        let [a, b, c, d] = Self::START;
        let [e, f, g, h] = self.dictionary.to_le_bytes();
        [a, b, c, d, self.properties, e, f, g, h]
    }
}

/// Reads the packed data of blocks, one after the other.
pub struct PackedData<'a> {
    source: &'a SharedSource,
    blocks: slice::Iter<'a, Block>,
    /// Bytes to leave out at the beginning of every block.
    skip: u64,
    position: u64,
    remaining: u64,
    ctx: &'a Ctx,
}

impl<'a> PackedData<'a> {
    pub fn new(source: &'a SharedSource, blocks: &'a [Block], skip: usize, ctx: &'a Ctx) -> Self {
        PackedData {
            source,
            blocks: blocks.iter(),
            skip: skip as u64,
            position: 0,
            remaining: 0,
            ctx,
        }
    }
}

impl Read for PackedData<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.ctx.check_cancelled()?;
        while self.remaining == 0 {
            let Some(block) = self.blocks.next() else {
                return Ok(0);
            };
            self.position = block.offset + self.skip;
            self.remaining = u64::from(block.packed).saturating_sub(self.skip);
        }
        let limit = usize::try_from(self.remaining).unwrap_or(usize::MAX);
        let limit = limit.min(buf.len()).min(STEP);
        let n = self.source.read_at(self.position, &mut buf[..limit])?;
        if n == 0 && limit > 0 {
            return Err(Error::truncated("the archive ends before the data does").into());
        }
        self.position += n as u64;
        self.remaining -= n as u64;
        Ok(n)
    }
}

/// The packed data of the current block, after decryption.
struct BlockData<'a> {
    data: Box<dyn Read + 'a>,
    remaining: u64,
    /// Why reading failed. Some decoders do not pass on what they are told.
    failure: Option<Error>,
}

impl Read for BlockData<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let limit = usize::try_from(self.remaining).unwrap_or(usize::MAX);
        let limit = limit.min(buf.len());
        if limit == 0 {
            return Ok(0);
        }
        match self.data.read(&mut buf[..limit]) {
            Ok(n) => {
                self.remaining -= n as u64;
                Ok(n)
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => Err(e),
            Err(e) => {
                let error = Error::from(e);
                self.failure = Some(error.clone());
                Err(error.into())
            }
        }
    }
}

/// Lets a decoder read from what [`Content`] keeps.
struct Shared<'a>(Rc<RefCell<BlockData<'a>>>);

impl Read for Shared<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.borrow_mut().read(buf)
    }
}

/// The unpacked content of consecutive blocks. Verifies the size and the checksum
/// of each.
pub struct Content<'a> {
    blocks: slice::Iter<'a, Block>,
    packed: Rc<RefCell<BlockData<'a>>>,
    current: Option<(u8, Box<dyn Read + 'a>)>,
    /// Where to find the headers of LZMA blocks if the packed data lacks them.
    headers: Option<&'a SharedSource>,
    limits: &'a Limits,
}

impl<'a> Content<'a> {
    /// `packed` has the data of all blocks.
    pub fn new(blocks: &'a [Block], packed: Box<dyn Read + 'a>, limits: &'a Limits) -> Self {
        Content {
            blocks: blocks.iter(),
            packed: Rc::new(RefCell::new(BlockData {
                data: packed,
                remaining: 0,
                failure: None,
            })),
            current: None,
            headers: None,
            limits,
        }
    }

    /// The headers of the blocks, which must all be packed with LZMA, are not in
    /// the packed data but in `source`.
    pub fn with_headers(self, source: &'a SharedSource) -> Self {
        Content {
            headers: Some(source),
            ..self
        }
    }

    /// Read the current block to its end, which verifies it.
    pub fn finish_block(&mut self) -> io::Result<()> {
        let mut buf = vec![0; 64 << 10];
        while self.current.is_some() {
            self.read_block(&mut buf)?;
        }
        Ok(())
    }

    /// Returns 0 at the end of the block.
    fn read_block(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let Some((method, block)) = &mut self.current else {
            return Ok(0);
        };
        let method = *method;
        let n = block.read(buf).map_err(|e| self.explain(method, e))?;
        if n == 0 && !buf.is_empty() {
            self.current = None;
            // A decoder may have stopped in front of the last bytes.
            io::copy(&mut *self.packed.borrow_mut(), &mut io::sink())?;
        }
        Ok(n)
    }

    fn open_block(&mut self, block: &Block) -> io::Result<()> {
        let header = match self.headers {
            Some(source) => source.read_vec_at(block.offset, LzmaHeader::LEN)?,
            None => Vec::new(),
        };
        let remaining = u64::from(block.packed).saturating_sub(header.len() as u64);
        self.packed.borrow_mut().remaining = remaining;
        let packed = Cursor::new(header).chain(Shared(Rc::clone(&self.packed)));
        let decoder =
            decoder(block, packed, self.limits).map_err(|e| self.explain(block.method, e))?;
        let verified = VerifyingReader::new(decoder, Some(block.size.into()), Some(block.crc));
        self.current = Some((block.method, Box::new(verified)));
        Ok(())
    }

    /// The reason why a decoder failed.
    fn explain(&self, method: u8, error: io::Error) -> io::Error {
        let ours = error.get_ref().is_some_and(|e| e.is::<Error>());
        if let Some(failure) = self.packed.borrow_mut().failure.take() {
            return failure.into();
        }
        if ours || error.kind() == io::ErrorKind::Interrupted {
            return error;
        }
        let name = Method::from_id(method).map_or("packed", Method::name);
        match error.kind() {
            io::ErrorKind::UnexpectedEof => Error::new(
                ErrorCode::Truncated,
                format!("the {name} data ends too early"),
            ),
            _ => Error::corrupt(format!("the {name} data is damaged")),
        }
        .into()
    }
}

impl Read for Content<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            let n = self.read_block(buf)?;
            if n > 0 {
                return Ok(n);
            }
            match self.blocks.next() {
                Some(block) => self.open_block(block)?,
                None => {
                    // The authentication code is compared at the end of the data.
                    self.packed.borrow_mut().data.read(&mut [0])?;
                    return Ok(0);
                }
            }
        }
    }
}

/// `packed` holds exactly the data of the block.
fn decoder<'a>(
    block: &Block,
    packed: impl Read + 'a,
    limits: &Limits,
) -> io::Result<Box<dyn Read + 'a>> {
    let Some(method) = Method::from_id(block.method) else {
        let message = format!("compression method {} is not supported", block.method);
        return Err(Error::unsupported_method(message).into());
    };
    let buffer = (block.packed as usize).clamp(1 << 10, 64 << 10);
    Ok(match method {
        Method::Store => Box::new(packed),
        Method::Deflate => {
            let input = BufReader::with_capacity(buffer, packed);
            Box::new(DeflateDecoder::new(input))
        }
        Method::Bzip2 => Box::new(BzDecoder::new(BufReader::with_capacity(buffer, packed))),
        Method::Azo => {
            limits.check_decoder_memory(azo::memory_needed(block.size.into()))?;
            Box::new(AzoDecoder::new(packed))
        }
        Method::Lzma => {
            let mut packed = packed;
            let mut header = [0; LzmaHeader::LEN];
            packed.read_exact(&mut header)?;
            let header = LzmaHeader::parse(&header)
                .ok_or_else(|| Error::corrupt("the LZMA data does not begin with its header"))?;
            // ALZip always claims 16 MiB. More than the size makes no difference.
            let dictionary = header.dictionary.min(block.size.max(4096));
            let literals = header.properties % 9 + header.properties / 9 % 5;
            limits.check_decoder_memory(u64::from(dictionary) + (0x600 << literals))?;
            let size = block.size.into();
            let properties = header.properties;
            Box::new(LzmaReader::new_with_props(
                packed, size, properties, dictionary, None,
            )?)
        }
    })
}
