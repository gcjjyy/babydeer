//! LZ4 frames, packed on several threads.
//!
//! The library `lz4_flex` packs and unpacks single blocks. This module knows what is
//! around them, as described in the
//! [specification](https://github.com/lz4/lz4/blob/dev/doc/lz4_Frame_format.md). Numbers
//! are little-endian, checksums are XXH32:
//!
//! ```text
//! frame      04 22 4D 18 | flags | size of blocks | size (0 or 8) | dictionary (0 or 4) |
//!            checksum of the header (1) | blocks | 00 00 00 00 | checksum (0 or 4)
//! block      length (4), highest bit: not compressed | data | checksum (0 or 4)
//! legacy     02 21 4C 18 | blocks of 8 MB, each with its length (4) in front
//! skippable  5? 2A 4D 18 | length (4) | anything
//! ```
//!
//! A legacy frame has no end of its own: it is over at the end of the file or where the
//! length of a block is so large that it can only be the beginning of another frame.
//! Blocks of other frames may refer to the 64 KB before them, if the flags say so.

use std::{
    fmt,
    hash::Hasher,
    io::{self, Read, Write},
};

use babydeer_core::{Error, Result};
use lz4_flex::block::{compress_into, decompress_into_with_dict, get_maximum_output_size};
use twox_hash::XxHash32;

use crate::{PADDING_LEN, is_padding, parts::Packer};

pub const MAGIC: [u8; 4] = [0x04, 0x22, 0x4d, 0x18];
pub const LEGACY_MAGIC: [u8; 4] = [0x02, 0x21, 0x4c, 0x18];

/// Flags in the header of a frame.
const VERSION: u8 = 0x40;
const VERSION_MASK: u8 = 0xc0;
const IS_INDEPENDENT: u8 = 0x20;
const HAS_BLOCK_CHECKSUMS: u8 = 0x10;
const HAS_SIZE: u8 = 0x08;
const HAS_CHECKSUM: u8 = 0x04;
const RESERVED: u8 = 0x02;
const HAS_DICTIONARY: u8 = 0x01;

/// Marks the length of a block that is not compressed.
const IS_STORED: u32 = 1 << 31;

/// How far blocks can refer back.
const HISTORY: usize = 64 << 10;

const LEGACY_BLOCK_LEN: usize = 8 << 20;
/// The longest a legacy block can get if nothing in it can be compressed.
const MAX_LEGACY_LEN: usize = LEGACY_BLOCK_LEN + LEGACY_BLOCK_LEN / 255 + 16;

fn checksum_of(data: &[u8]) -> u32 {
    XxHash32::oneshot(0, data)
}

/// What the header of a frame says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    /// Size of the content of the frame.
    pub size: Option<u64>,
    pub has_block_checksums: bool,
    pub has_checksum: bool,
    /// Length of the header, with the magic number.
    pub len: usize,
    block_len: usize,
    is_linked: bool,
}

impl Header {
    /// Longest possible header.
    pub const MAX_LEN: usize = 19;

    /// Read the header at the beginning of `data`, which includes the magic number.
    pub fn parse(data: &[u8]) -> Result<Header> {
        let rest = data.strip_prefix(&MAGIC);
        let rest = rest.ok_or_else(|| Error::corrupt("this is not an LZ4 frame"))?;
        let &[flags, blocks, ..] = rest else {
            return Err(truncated());
        };
        if flags & VERSION_MASK != VERSION || flags & RESERVED != 0 || blocks & 0x8f != 0 {
            return Err(Error::unsupported_method(
                "the LZ4 frame needs a newer program",
            ));
        }
        let mut len = 2;
        let mut size = None;
        if flags & HAS_SIZE != 0 {
            let bytes = rest[len..].first_chunk().ok_or_else(truncated)?;
            size = Some(u64::from_le_bytes(*bytes));
            len += 8;
        }
        if flags & HAS_DICTIONARY != 0 {
            len += 4;
        }
        let (content, checksum) = rest.split_at_checked(len).ok_or_else(truncated)?;
        let checksum = checksum.first().ok_or_else(truncated)?;
        if *checksum != (checksum_of(content) >> 8) as u8 {
            return Err(Error::checksum("the header of the LZ4 frame is damaged"));
        }
        if flags & HAS_DICTIONARY != 0 {
            return Err(Error::unsupported_method(
                "the LZ4 frame can only be unpacked with a dictionary that is not in it",
            ));
        }
        let block_len = match blocks >> 4 {
            code @ 4..=7 => 1 << (2 * code + 8),
            _ => return Err(Error::corrupt("the LZ4 blocks have no valid size")),
        };
        Ok(Header {
            size,
            has_block_checksums: flags & HAS_BLOCK_CHECKSUMS != 0,
            has_checksum: flags & HAS_CHECKSUM != 0,
            len: MAGIC.len() + len + 1,
            block_len,
            is_linked: flags & IS_INDEPENDENT == 0,
        })
    }
}

/// Unpacks all frames of a stream one after the other and verifies their checksums.
///
/// If anything else follows, this is the end, and [`has_rest`](Decoder::has_rest) tells
/// about it.
pub struct Decoder<R> {
    source: R,
    place: Place,
    /// The beginning of the next frame, if it was read already.
    next: Option<[u8; 4]>,
    packed: Vec<u8>,
    /// Unpacked data. The part in front of `given` is only kept because later blocks may
    /// refer to it.
    data: Vec<u8>,
    given: usize,
    end: usize,
    lenient: bool,
    has_rest: bool,
}

enum Place {
    /// Before the first frame.
    Start,
    /// Behind a frame; there may be another one.
    Between,
    Frame(Frame),
    End,
}

struct Frame {
    header: Header,
    is_legacy: bool,
    checksum: XxHash32,
    size: u64,
    /// Something is missing, so the checksum and the size cannot be right.
    is_damaged: bool,
}

impl<R> fmt::Debug for Decoder<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Decoder")
            .field("lenient", &self.lenient)
            .finish_non_exhaustive()
    }
}

fn truncated() -> Error {
    Error::truncated("the LZ4 data ends too early")
}

impl<R: Read> Decoder<R> {
    pub fn new(source: R) -> Self {
        Decoder {
            source,
            place: Place::Start,
            next: None,
            packed: Vec::new(),
            data: Vec::new(),
            given: 0,
            end: 0,
            lenient: false,
            has_rest: false,
        }
    }

    /// After an error in a block, go on with the next one that does not depend on it.
    #[must_use]
    pub fn lenient(self, lenient: bool) -> Self {
        Decoder { lenient, ..self }
    }

    /// Whether the input goes on behind the end, and not only with a few zeros. This is
    /// known once the end has been reached.
    pub fn has_rest(&self) -> bool {
        self.has_rest
    }

    /// Read as much as there is, and return how much it was.
    fn read_up_to(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut len = 0;
        while len < buf.len() {
            match self.source.read(&mut buf[len..]) {
                Ok(0) => break,
                Ok(n) => len += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(len)
    }

    fn read_array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut bytes = [0; N];
        match self.read_up_to(&mut bytes)? {
            n if n == N => Ok(bytes),
            _ => Err(truncated()),
        }
    }

    /// Go on, until there is data or the end. An error ends the data, unless it left a
    /// place to go on from.
    fn advance(&mut self) -> Result<()> {
        match std::mem::replace(&mut self.place, Place::End) {
            Place::End => Ok(()),
            Place::Start => self.start(true),
            Place::Between => self.start(false),
            Place::Frame(frame) => self.next_block(frame),
        }
    }

    fn start(&mut self, is_first: bool) -> Result<()> {
        let magic = match self.next.take() {
            Some(magic) => magic,
            None => {
                let mut bytes = [0; 4];
                match self.read_up_to(&mut bytes)? {
                    4 => bytes,
                    _ if is_first => return Err(truncated()),
                    len => return self.finish(&bytes[..len]),
                }
            }
        };
        let header = match magic {
            MAGIC => self.read_header()?,
            LEGACY_MAGIC => Header {
                size: None,
                has_block_checksums: false,
                has_checksum: false,
                len: LEGACY_MAGIC.len(),
                block_len: LEGACY_BLOCK_LEN,
                is_linked: false,
            },
            [0x50..=0x5f, 0x2a, 0x4d, 0x18] => {
                let len = u64::from(u32::from_le_bytes(self.read_array()?));
                let skipped = io::copy(&mut self.source.by_ref().take(len), &mut io::sink())?;
                if skipped < len {
                    return Err(truncated());
                }
                self.place = match is_first {
                    true => Place::Start,
                    false => Place::Between,
                };
                return Ok(());
            }
            _ if is_first => return Err(Error::corrupt("this is not LZ4 data")),
            _ => return self.finish(&magic),
        };
        // Frames never refer to earlier ones.
        (self.given, self.end) = (0, 0);
        self.place = Place::Frame(Frame {
            header,
            is_legacy: magic == LEGACY_MAGIC,
            checksum: XxHash32::with_seed(0),
            size: 0,
            is_damaged: false,
        });
        Ok(())
    }

    /// All frames are over. Instead of another one, there is what begins with `rest`.
    fn finish(&mut self, rest: &[u8]) -> Result<()> {
        let mut rest = rest.to_vec();
        let mut more = self.source.by_ref().take(PADDING_LEN as u64);
        more.read_to_end(&mut rest)?;
        self.has_rest = !is_padding(&rest);
        Ok(())
    }

    /// Read what follows the magic number.
    fn read_header(&mut self) -> Result<Header> {
        let mut header = MAGIC.to_vec();
        let start: [u8; 2] = self.read_array()?;
        header.extend(start);
        let mut len = 1;
        for (flag, extra) in [(HAS_SIZE, 8), (HAS_DICTIONARY, 4)] {
            if start[0] & flag != 0 {
                len += extra;
            }
        }
        for _ in 0..len {
            header.extend(self.read_array::<1>()?);
        }
        Header::parse(&header)
    }

    fn next_block(&mut self, mut frame: Frame) -> Result<()> {
        let mut bytes = [0; 4];
        match self.read_up_to(&mut bytes)? {
            4 => {}
            0 if frame.is_legacy => return Ok(()),
            _ => return Err(truncated()),
        }
        let len = u32::from_le_bytes(bytes);
        let (is_stored, len, max) = match frame.is_legacy {
            true => (false, len as usize, MAX_LEGACY_LEN),
            false => {
                let is_stored = len & IS_STORED != 0;
                (
                    is_stored,
                    (len & !IS_STORED) as usize,
                    frame.header.block_len,
                )
            }
        };
        if frame.is_legacy && len > max {
            self.next = Some(bytes);
            self.place = Place::Between;
            return Ok(());
        }
        if len == 0 {
            // Legacy frames may be filled up with zeros.
            return match frame.is_legacy {
                true => Ok(()),
                false => self.finish_frame(frame),
            };
        }
        if len > max {
            return Err(Error::corrupt(
                "a block of the LZ4 data is longer than the frame allows",
            ));
        }
        let mut packed = std::mem::take(&mut self.packed);
        packed.resize(len, 0);
        if self.read_up_to(&mut packed)? < len {
            return Err(truncated());
        }
        let checksum = match frame.header.has_block_checksums {
            true => Some(u32::from_le_bytes(self.read_array()?)),
            false => None,
        };
        // What refers to missing data is worthless.
        if frame.is_damaged && frame.header.is_linked {
            (self.packed, self.place) = (packed, Place::Frame(frame));
            return Ok(());
        }
        let result = if checksum.is_some_and(|checksum| checksum != checksum_of(&packed)) {
            Err(Error::checksum(
                "the checksum of a block of the LZ4 data is wrong",
            ))
        } else {
            self.unpack(&packed, is_stored, &frame.header)
        };
        self.packed = packed;
        if result.is_ok() {
            let data = &self.data[self.given..self.end];
            if frame.header.has_checksum {
                frame.checksum.write(data);
            }
            frame.size += data.len() as u64;
        } else {
            frame.is_damaged = true;
        }
        if result.is_ok() || self.lenient {
            self.place = Place::Frame(frame);
        }
        result
    }

    /// Unpack a block behind the data that is there already.
    fn unpack(&mut self, packed: &[u8], is_stored: bool, header: &Header) -> Result<()> {
        // With room for some history, it does not have to be moved for every small block.
        let size = match header.is_linked {
            true => header.block_len + 2 * HISTORY,
            false => header.block_len,
        };
        if self.data.len() < size {
            self.data.resize(size, 0);
        }
        if !header.is_linked {
            self.end = 0;
        } else if self.end + header.block_len > self.data.len() {
            let start = self.end.saturating_sub(HISTORY);
            self.data.copy_within(start..self.end, 0);
            self.end -= start;
        }
        self.given = self.end;
        let (before, after) = self.data.split_at_mut(self.end);
        let history = &before[before.len().saturating_sub(HISTORY)..];
        let out = &mut after[..header.block_len];
        let len = if is_stored {
            out[..packed.len()].copy_from_slice(packed);
            packed.len()
        } else {
            decompress_into_with_dict(packed, out, history)
                .map_err(|e| Error::corrupt(format!("a block of the LZ4 data is damaged: {e}")))?
        };
        self.end += len;
        Ok(())
    }

    fn finish_frame(&mut self, frame: Frame) -> Result<()> {
        let checksum = match frame.header.has_checksum {
            true => Some(u32::from_le_bytes(self.read_array()?)),
            false => None,
        };
        let mut result = Ok(());
        if !frame.is_damaged {
            if checksum.is_some_and(|checksum| checksum != frame.checksum.finish_32()) {
                result = Err(Error::checksum("the checksum of the LZ4 data is wrong"));
            } else if frame.header.size.is_some_and(|size| size != frame.size) {
                result = Err(Error::corrupt(
                    "the LZ4 data has not the size that its header states",
                ));
            }
        }
        if result.is_ok() || self.lenient {
            self.place = Place::Between;
        }
        result
    }
}

impl<R: Read> Read for Decoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.given == self.end {
            if matches!(self.place, Place::End) {
                return Ok(0);
            }
            self.advance()?;
        }
        let n = buf.len().min(self.end - self.given);
        buf[..n].copy_from_slice(&self.data[self.given..][..n]);
        self.given += n;
        Ok(n)
    }
}

/// Writes one frame with independent blocks, packing several of them at a time. Nothing
/// is complete before [`finish`](Encoder::finish).
///
/// The output does not depend on the number of threads. Each block has a checksum, which
/// tells the intact ones apart if the data gets damaged.
pub struct Encoder<W> {
    output: W,
    packer: Packer<Vec<u8>, Vec<u8>>,
    block: Vec<u8>,
    block_len: usize,
    checksum: XxHash32,
}

impl<W> fmt::Debug for Encoder<W> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Encoder")
            .field("block_len", &self.block_len)
            .finish_non_exhaustive()
    }
}

impl<W: Write> Encoder<W> {
    /// `size` is stored in the header and has to be right if it is given.
    pub fn new(mut output: W, size: Option<u64>, threads: usize) -> Result<Self> {
        // Blocks of 64 KB, 256 KB, 1 MB or 4 MB. Whoever unpacks the data needs a buffer of
        // this size.
        let code = (4..7u8).find(|code| size.is_some_and(|size| size <= 1 << (2 * code + 8)));
        let code = code.unwrap_or(7);
        let flags = VERSION | IS_INDEPENDENT | HAS_BLOCK_CHECKSUMS | HAS_CHECKSUM;
        let mut header = vec![flags, code << 4];
        if let Some(size) = size {
            header[0] |= HAS_SIZE;
            header.extend(size.to_le_bytes());
        }
        header.push((checksum_of(&header) >> 8) as u8);
        output.write_all(&MAGIC)?;
        output.write_all(&header)?;
        Ok(Encoder {
            output,
            packer: Packer::new(threads, pack),
            block: Vec::new(),
            block_len: 1 << (2 * code + 8),
            checksum: XxHash32::with_seed(0),
        })
    }

    fn submit(&mut self) -> Result<()> {
        let block = std::mem::take(&mut self.block);
        let output = &mut self.output;
        self.packer
            .push(block, |packed| Ok(output.write_all(&packed)?))
    }

    /// Pack what is left and return the output.
    pub fn finish(mut self) -> Result<W> {
        if !self.block.is_empty() {
            self.submit()?;
        }
        let output = &mut self.output;
        self.packer
            .finish(|packed| Ok(output.write_all(&packed)?))?;
        self.output.write_all(&[0; 4])?;
        self.output
            .write_all(&self.checksum.finish_32().to_le_bytes())?;
        Ok(self.output)
    }
}

impl<W: Write> Write for Encoder<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = buf.len().min(self.block_len - self.block.len());
        self.block.extend_from_slice(&buf[..n]);
        self.checksum.write(&buf[..n]);
        if self.block.len() == self.block_len {
            self.submit()?;
        }
        Ok(n)
    }

    /// Does nothing: flushing would make the output depend on when it happens.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A block with its length in front and its checksum behind.
fn pack(block: Vec<u8>) -> Result<Vec<u8>> {
    let mut packed = vec![0; 4 + get_maximum_output_size(block.len())];
    let len = compress_into(&block, &mut packed[4..])
        .map_err(|e| Error::internal(format!("unexpected result of the LZ4 library: {e}")))?;
    let header = if len < block.len() {
        packed.truncate(4 + len);
        len as u32
    } else {
        packed.truncate(4);
        packed.extend_from_slice(&block);
        block.len() as u32 | IS_STORED
    };
    let checksum = checksum_of(&packed[4..]);
    packed.extend(checksum.to_le_bytes());
    packed[..4].copy_from_slice(&header.to_le_bytes());
    Ok(packed)
}

#[cfg(test)]
mod tests {
    use babydeer_core::{ErrorCode, testing::Rng};

    use super::*;

    fn encode(data: &[u8], size: Option<u64>, threads: usize) -> Vec<u8> {
        let mut encoder = Encoder::new(Vec::new(), size, threads).unwrap();
        for part in data.chunks(70_001 + threads) {
            encoder.write_all(part).unwrap();
        }
        encoder.finish().unwrap()
    }

    fn decode(data: &[u8]) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        Decoder::new(data).read_to_end(&mut out)?;
        Ok(out)
    }

    fn code(data: &[u8]) -> ErrorCode {
        decode(data).unwrap_err().code()
    }

    /// Everything that can be read, and how many errors there were on the way.
    fn salvage(data: &[u8]) -> (Vec<u8>, usize) {
        let mut decoder = Decoder::new(data).lenient(true);
        let (mut out, mut errors) = (Vec::new(), 0);
        while decoder.read_to_end(&mut out).is_err() {
            errors += 1;
        }
        (out, errors)
    }

    /// See the README there.
    const LINKED: &[u8] = include_bytes!("../tests/fixtures/linked.lz4");
    /// Made by lz4 1.10.0 from this text, with `-B4 -BX --content-size` and with `-l`.
    const TEXT: &[u8] = b"hello hello hello hello hello\n";
    const MODERN: &[u8] =
        b"\x04\x22\x4d\x18\x7c\x40\x1e\x00\x00\x00\x00\x00\x00\x00\x7b\x10\x00\x00\x00\x6f\
        \x68\x65\x6c\x6c\x6f\x20\x06\x00\x00\x50\x65\x6c\x6c\x6f\x0a\x8f\xf1\x2d\x4f\x00\
        \x00\x00\x00\x2d\x82\x03\x39";
    const LEGACY: &[u8] =
        b"\x02\x21\x4c\x18\x10\x00\x00\x00\x6f\x68\x65\x6c\x6c\x6f\x20\x06\x00\x00\x50\x65\
        \x6c\x6c\x6f\x0a";

    #[test]
    fn frames_of_the_reference_program() {
        let header = Header::parse(MODERN).unwrap();
        assert_eq!(header.size, Some(30));
        assert!(header.has_block_checksums && header.has_checksum);
        assert_eq!(decode(MODERN).unwrap(), TEXT);
        assert_eq!(decode(LEGACY).unwrap(), TEXT);
        assert!(Header::parse(LINKED).unwrap().is_linked);
        assert!(decode(LINKED).unwrap() == b"0123456789abcdef".repeat(8000));
        for cut in 1..MODERN.len() {
            assert_eq!(code(&MODERN[..cut]), ErrorCode::Truncated, "cut at {cut}");
        }
    }

    #[test]
    fn every_number_of_threads_gives_the_same() {
        let long = Rng(1).text(9 << 20);
        for len in [0, 1, 65536, 65537, 9 << 20] {
            let data = &long[..len];
            for size in [None, Some(len as u64)] {
                let packed = encode(data, size, 1);
                assert!(encode(data, size, 3) == packed);
                assert!(decode(&packed).unwrap() == data, "{len} bytes");
                assert_eq!(Header::parse(&packed).unwrap().size, size);
            }
        }
        assert!(encode(&long, None, 1).len() < long.len());
        // Data that cannot be compressed takes up just a little more.
        let noise = Rng(2).bytes(100_000);
        let packed = encode(&noise, None, 1);
        assert_eq!(packed.len(), noise.len() + 7 + 8 + 8);
        assert_eq!(decode(&packed).unwrap(), noise);
    }

    #[test]
    fn frames_follow_each_other() {
        let mut data = b"\x52\x2a\x4d\x18\x03\0\0\0abc".to_vec();
        data.extend(encode(b"one ", None, 1));
        data.extend(b"\x50\x2a\x4d\x18\0\0\0\0");
        // A legacy frame with a block of literals ends where the next frame begins.
        data.extend(b"\x02\x21\x4c\x18\x05\0\0\0\x40two \x04\0\0\0\x30and");
        data.extend(encode(b" three", Some(6), 1));
        assert_eq!(decode(&data).unwrap(), b"one two and three");
        // Something else at the end does not matter, nor do zeros.
        for end in [&b"xyz"[..], b"something else", &[0; 100]] {
            let mut data = data.clone();
            data.extend(end);
            assert_eq!(decode(&data).unwrap(), b"one two and three");
        }
        let legacy = b"\x02\x21\x4c\x18\x05\0\0\0\x40two \0\0\0\0\0\0";
        assert_eq!(decode(legacy).unwrap(), b"two ");
    }

    /// A frame whose blocks refer to the ones before.
    fn linked(blocks: &[&[u8]]) -> Vec<u8> {
        let mut frame = MAGIC.to_vec();
        let header = [VERSION | HAS_BLOCK_CHECKSUMS, 4 << 4];
        frame.extend(header);
        frame.push((checksum_of(&header) >> 8) as u8);
        for block in blocks {
            frame.extend((block.len() as u32).to_le_bytes());
            frame.extend(*block);
            frame.extend(checksum_of(block).to_le_bytes());
        }
        frame.extend([0; 4]);
        frame
    }

    #[test]
    fn blocks_may_refer_to_earlier_ones() {
        // Four literals; then four bytes from four back, and a literal; many times.
        let first = b"\x40abcd";
        let next = b"\x00\x04\x00\x10.";
        let mut blocks = vec![&first[..]];
        let mut expected = b"abcd".to_vec();
        for _ in 0..60_000 {
            blocks.push(next);
            let again = expected[expected.len() - 4..].to_vec();
            expected.extend(again);
            expected.push(b'.');
        }
        assert!(decode(&linked(&blocks)).unwrap() == expected);
        // The furthest distance possible, and one that leads nowhere.
        let far = b"\x00\xff\xff\x10.";
        assert_eq!(code(&linked(&[first, far])), ErrorCode::Corrupt);
        blocks.push(far);
        let start = expected.len() - 0xffff;
        let again = expected[start..start + 4].to_vec();
        expected.extend(again);
        expected.push(b'.');
        assert!(decode(&linked(&blocks)).unwrap() == expected);
    }

    #[test]
    fn damage_is_noticed() {
        let data = Rng(3).text(100_000);
        let good = encode(&data, Some(100_000), 1);
        for cut in [0, 3, 6, 14, 15, 18, 1000, good.len() - 5, good.len() - 1] {
            assert_eq!(code(&good[..cut]), ErrorCode::Truncated, "cut at {cut}");
        }
        assert_eq!(code(b"something else"), ErrorCode::Corrupt);
        let changed = |at: usize, byte: u8| {
            let mut bad = good.clone();
            bad[at] ^= byte;
            bad
        };
        // Another version, reserved flags, a wrong size of the content.
        assert_eq!(code(&changed(4, 0x80)), ErrorCode::UnsupportedMethod);
        assert_eq!(code(&changed(5, 0x01)), ErrorCode::UnsupportedMethod);
        assert_eq!(code(&changed(6, 0x01)), ErrorCode::ChecksumMismatch);
        assert_eq!(
            code(&changed(good.len() - 1, 0x01)),
            ErrorCode::ChecksumMismatch
        );
        // A block that is longer than allowed.
        assert_eq!(code(&changed(18, 0x01)), ErrorCode::Corrupt);
        // The frame needs a dictionary.
        let mut frame = MAGIC.to_vec();
        let header = [VERSION | HAS_DICTIONARY, 4 << 4, 1, 2, 3, 4];
        frame.extend(header);
        frame.push((checksum_of(&header) >> 8) as u8);
        assert_eq!(code(&frame), ErrorCode::UnsupportedMethod);
    }

    #[test]
    fn reading_goes_on_behind_damage() {
        let data = Rng(4).text(9 << 20);
        let mut packed = encode(&data, None, 1);
        let end = encode(b"the end", None, 1);
        packed.extend(&end);
        let first = u32::from_le_bytes(*packed[7..].first_chunk().unwrap()) as usize;
        // One wrong byte in the second block.
        packed[7 + 4 + first + 4 + 4 + 1000] ^= 1;
        let (found, errors) = salvage(&packed);
        assert_eq!(errors, 1);
        let mut expected = data[..4 << 20].to_vec();
        expected.extend(&data[8 << 20..]);
        expected.extend(b"the end");
        assert!(found == expected);
        // Without the first block, those that refer to it are left out.
        let mut bad = linked(&[b"\x40abcd", b"\x00\x04\x00\x10.", b"\x00\x04\x00\x10."]);
        bad[12] ^= 1;
        bad.extend(&end);
        assert_eq!(salvage(&bad), (b"the end".to_vec(), 1));
    }

    #[test]
    fn arbitrary_data_does_no_harm() {
        let mut rng = Rng(5);
        let samples = [
            encode(&rng.text(5000), Some(5000), 1),
            linked(&[b"\x40abcd", b"\x00\x04\x00\x10.", b"\x00\x04\x00\x10."]),
        ];
        for sample in samples {
            for _ in 0..3000 {
                let mut bad = sample.clone();
                for _ in 0..1 + rng.below(4) {
                    let at = rng.below(bad.len());
                    bad[at] = rng.below(256) as u8;
                }
                let strict = decode(&bad);
                let (found, errors) = salvage(&bad);
                assert_eq!(strict.is_ok(), errors == 0);
                if let Ok(data) = strict {
                    assert!(data == found);
                }
            }
        }
    }
}
