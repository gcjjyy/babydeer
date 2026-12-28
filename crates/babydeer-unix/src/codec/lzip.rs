//! lzip ([format](https://www.nongnu.org/lzip/manual/lzip_manual.html#File-format)).
//!
//! ```text
//! "LZIP" 01 | size of the dictionary (1) | LZMA data with an end mark |
//! CRC-32 of the content | size of the content (8) | size of the member (8)
//! ```
//!
//! A file may consist of several such members, whose contents belong together. The
//! programs plzip and tarlz make many of them. As each one says at its end how long it is,
//! they can be found from the back and unpacked on several threads.

use std::{
    io::{self, Read, Write},
    sync::Arc,
};

use babydeer_codecs::{
    PADDING_LEN, is_padding,
    parts::{Packer, PartReader, threads_for},
    xz,
};
use babydeer_core::{
    Ctx, Error, Limits, Result,
    output::Output,
    source::{SharedSource, SourceExt},
};
use lzma_rust2::{LzmaOptions, LzmaReader, LzmaWriter};

use super::{Decode, Encode, Strict, window::Window};

const MAGIC: &[u8] = b"LZIP\x01";
const HEADER_LEN: usize = 6;
const TRAILER_LEN: usize = 20;

/// The parameters of LZMA are always the same.
const LITERAL_CONTEXT: u32 = 3;
const LITERAL_POSITION: u32 = 0;
const POSITION: u32 = 2;

const MIN_DICTIONARY: u32 = 4 << 10;
const MAX_DICTIONARY: u32 = 512 << 20;

/// Larger members are not kept in memory as a whole.
const MAX_MEMBER_LEN: u64 = 512 << 20;

/// With more members than this it does not pay to look at each of them beforehand.
const MAX_MEMBERS: usize = 1 << 20;

/// The size of the dictionary: a power of two, less up to seven sixteenths of it.
fn dictionary_of(code: u8) -> Option<u32> {
    let power = u32::from(code & 0x1f);
    if !(12..=29).contains(&power) {
        return None;
    }
    let size = (1 << power) - (1 << (power - 4)) * u32::from(code >> 5);
    (size >= 4096).then_some(size)
}

/// The smallest dictionary that has at least this size, with its code.
fn dictionary_for(len: u64) -> (u8, u32) {
    let codes = (12..=29u8).flat_map(|power| (0..8u8).rev().map(move |less| less << 5 | power));
    let mut sizes = codes.filter_map(|code| Some((code, dictionary_of(code)?)));
    sizes
        .find(|(_, size)| u64::from(*size) >= len)
        .unwrap_or((29, MAX_DICTIONARY))
}

/// The size of the dictionary, if this is the beginning of a member.
fn header(data: &[u8]) -> Option<u32> {
    dictionary_of(*data.strip_prefix(MAGIC)?.first()?)
}

pub(super) fn is_header(data: &[u8]) -> bool {
    header(data).is_some()
}

/// What comes behind the data of a member.
struct Trailer {
    checksum: u32,
    size: u64,
    member_len: u64,
}

impl Trailer {
    fn parse(data: &[u8]) -> Option<Trailer> {
        let (checksum, rest) = data.split_first_chunk()?;
        let (size, rest) = rest.split_first_chunk()?;
        Some(Trailer {
            checksum: u32::from_le_bytes(*checksum),
            size: u64::from_le_bytes(*size),
            member_len: u64::from_le_bytes(*rest.first_chunk()?),
        })
    }
}

/// Where a member is, and how large its content is.
#[derive(Debug, Clone, Copy)]
pub(super) struct Member {
    at: u64,
    len: u64,
    size: u64,
    dictionary: u32,
}

/// Find all members, beginning with the last one. `None` if there is anything else in the
/// file; then it has to be read from the front.
pub(super) fn members(source: &SharedSource) -> Option<Vec<Member>> {
    let mut members = Vec::new();
    let mut end = source.size();
    while end > 0 {
        let trailer_at = end.checked_sub(TRAILER_LEN as u64)?;
        let trailer = Trailer::parse(&source.read_vec_at(trailer_at, TRAILER_LEN).ok()?)?;
        let len = trailer.member_len;
        let at = end.checked_sub(len)?;
        if len < (HEADER_LEN + TRAILER_LEN) as u64 || members.len() == MAX_MEMBERS {
            return None;
        }
        members.push(Member {
            at,
            len,
            size: trailer.size,
            dictionary: header(&source.read_vec_at(at, HEADER_LEN).ok()?)?,
        });
        end = at;
    }
    members.reverse();
    Some(members)
}

/// Size of the content of all members.
pub(super) fn unpacked_size(source: &SharedSource) -> Option<u64> {
    members(source)?
        .iter()
        .try_fold(0u64, |sum, member| sum.checked_add(member.size))
}

/// Unpack all members, up to `threads` of them at a time if they are known. After an error,
/// `lenient` decoders go on with the next member.
pub(super) fn decoder(
    source: SharedSource,
    members: Option<Vec<Member>>,
    threads: usize,
    limits: Limits,
    lenient: bool,
) -> Box<dyn Decode> {
    let members = members.unwrap_or_default();
    let largest = members.iter().map(|member| member.size.max(member.len));
    let largest = largest.max().unwrap_or(0);
    if members.len() > 1 && largest <= MAX_MEMBER_LEN {
        let dictionary = members.iter().map(|member| member.dictionary).max();
        let memory = largest + u64::from(dictionary.unwrap_or(0));
        let threads = threads_for(memory, threads.min(members.len()));
        let unpack = move |member: Member| unpack(&source, &member, limits);
        return Box::new(Strict(PartReader::new(
            members.into_iter(),
            threads,
            unpack,
        )));
    }
    let window = Window::new(source.cursor());
    Box::new(Decoder::new(window, limits, lenient))
}

fn unpack(source: &SharedSource, member: &Member, limits: Limits) -> Result<Vec<u8>> {
    let len = usize::try_from(member.len)
        .map_err(|_| Error::limit("a member of the lzip data is too large"))?;
    let packed = source.read_vec_at(member.at, len)?;
    let mut out = Vec::new();
    // Nothing gets smaller than this, so larger sizes are wrong.
    if member.size / 8000 <= member.len {
        out.reserve_exact(member.size as usize);
    }
    Decoder::new(Window::new(&packed[..]), limits, false)
        .take(member.size.saturating_add(1))
        .read_to_end(&mut out)?;
    if out.len() as u64 != member.size {
        return Err(wrong_size());
    }
    Ok(out)
}

fn wrong_size() -> Error {
    Error::corrupt("a member of the lzip data has not the size that it states")
}

fn truncated() -> Error {
    Error::truncated("the lzip data ends too early")
}

/// Unpacks one member after the other. Errors of the library are passed on as they are.
struct Decoder<R> {
    place: Place<R>,
    limits: Limits,
    lenient: bool,
    has_rest: bool,
}

enum Place<R> {
    /// Before the first member.
    Start(Window<R>),
    /// Behind a member; there may be another one.
    Between(Window<R>),
    Data(Box<Open<R>>),
    End,
}

/// The member that is being unpacked.
struct Open<R> {
    data: LzmaReader<Window<R>>,
    /// Where it begins.
    start: u64,
    checksum: crc32fast::Hasher,
    size: u64,
}

impl<R: Read> Open<R> {
    /// The input, right behind what has been used.
    fn into_window(self) -> Window<R> {
        let (mut window, unused) = self.data.into_parts();
        window.restore(&unused);
        window
    }
}

impl<R: Read> Decoder<R> {
    fn new(input: Window<R>, limits: Limits, lenient: bool) -> Self {
        Decoder {
            place: Place::Start(input),
            limits,
            lenient,
            has_rest: false,
        }
    }

    fn start(&mut self, mut input: Window<R>, is_first: bool) -> Result<Place<R>> {
        let head = input.peek(HEADER_LEN)?;
        let Some(dictionary) = header(head) else {
            let alike = head.iter().zip(MAGIC).filter(|(a, b)| a == b).count();
            let error = match head {
                // Two equal letters are hardly a coincidence.
                [b'L', b'Z', b'I', b'P', version, ..] if *version != 1 => {
                    Error::unsupported_method("the lzip data needs a newer program")
                }
                _ if alike >= 2 && head.len() < HEADER_LEN => truncated(),
                _ if is_first && MAGIC.starts_with(head) => truncated(),
                _ if is_first && alike < 2 => Error::corrupt("this is not lzip data"),
                _ => Error::corrupt("a header of the lzip data is damaged"),
            };
            if is_first || alike >= 2 {
                if self.lenient {
                    self.recover(input)?;
                }
                return Err(error);
            }
            self.has_rest = !is_padding(input.peek(PADDING_LEN)?);
            if self.has_rest && self.lenient {
                self.recover(input)?;
                if let Place::Between(_) = self.place {
                    return Err(error);
                }
            }
            return Ok(Place::End);
        };
        self.limits.check_decoder_memory(dictionary.into())?;
        let start = input.taken();
        input.consume(HEADER_LEN);
        // The end mark tells how much there is.
        let mut data = LzmaReader::new(
            input,
            u64::MAX,
            LITERAL_CONTEXT,
            LITERAL_POSITION,
            POSITION,
            dictionary,
            None,
        )?;
        data.set_defer_errors(true);
        Ok(Place::Data(Box::new(Open {
            data,
            start,
            checksum: crc32fast::Hasher::new(),
            size: 0,
        })))
    }

    /// Compare what the member says about its content.
    fn finish(&mut self, member: Open<R>) -> Result<()> {
        let (start, size) = (member.start, member.size);
        let checksum = member.checksum.clone().finalize();
        let mut input = member.into_window();
        let trailer = input.peek(TRAILER_LEN)?;
        let trailer = Trailer::parse(trailer).ok_or_else(truncated)?;
        input.consume(TRAILER_LEN);
        let member_len = input.taken() - start;
        self.place = Place::Between(input);
        if trailer.checksum != checksum {
            return Err(Error::checksum("the checksum of the lzip data is wrong"));
        }
        if (trailer.size, trailer.member_len) != (size, member_len) {
            return Err(wrong_size());
        }
        Ok(())
    }

    /// Search for the next member behind damaged data.
    fn recover(&mut self, mut input: Window<R>) -> io::Result<()> {
        if input.search(HEADER_LEN, is_header)? {
            self.place = Place::Between(input);
        }
        Ok(())
    }
}

impl<R: Read + Send> Decode for Decoder<R> {
    fn has_rest(&self) -> bool {
        self.has_rest
    }
}

impl<R: Read> Read for Decoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while !buf.is_empty() {
            // Unless there is a place to go on from, an error ends the data.
            match std::mem::replace(&mut self.place, Place::End) {
                Place::End => break,
                Place::Start(input) => self.place = self.start(input, true)?,
                Place::Between(input) => self.place = self.start(input, false)?,
                Place::Data(mut member) => match member.data.read(buf) {
                    Ok(0) => {
                        let result = self.finish(*member);
                        if result.is_err() && !self.lenient {
                            self.place = Place::End;
                        }
                        result?;
                    }
                    Ok(n) => {
                        member.checksum.update(&buf[..n]);
                        member.size += n as u64;
                        self.place = Place::Data(member);
                        return Ok(n);
                    }
                    Err(e) => {
                        if self.lenient {
                            self.recover(member.into_window())?;
                        }
                        return Err(e);
                    }
                },
            }
        }
        Ok(0)
    }
}

/// How much is packed between two looks at whether the user has cancelled. The library
/// always gets its input in the same portions, because its output depends on them.
const PORTION: usize = 64 << 10;

/// Memory for packing with several threads.
const BUDGET: u64 = 3 << 30;

/// Writes members of a fixed size, packing several of them at a time. The output does not
/// depend on the number of threads.
pub(super) struct Encoder {
    output: Output,
    packer: Packer<Vec<u8>, Vec<u8>>,
    waiting: Vec<u8>,
    member_len: usize,
    is_empty: bool,
}

impl Encoder {
    pub fn new(output: Output, level: u8, dictionary: Option<u32>, ctx: &Ctx) -> Result<Self> {
        let mut options = LzmaOptions::with_preset(xz::preset(level));
        if let Some(size) = dictionary {
            if !(MIN_DICTIONARY..=MAX_DICTIONARY).contains(&size) {
                return Err(Error::invalid_argument(
                    "the dictionary of lzip can have from 4K to 512M",
                ));
            }
            options.dict_size = size;
        }
        let dictionary = u64::from(options.dict_size);
        // The program plzip takes twice the dictionary, too. For large ones that would
        // leave most threads without work.
        let member_len = (2 * dictionary).min(dictionary.max(128 << 20)).max(1 << 20);
        let memory = (u64::from(options.get_memory_usage()) << 10) + 3 * member_len;
        let threads = (BUDGET / memory).max(1).min(ctx.threads() as u64);
        let (options, ctx) = (Arc::new(options), ctx.clone());
        let pack = move |content: Vec<u8>| pack(&content, &options, &ctx);
        Ok(Encoder {
            output,
            packer: Packer::new(threads as usize, pack),
            waiting: Vec::new(),
            member_len: member_len as usize,
            is_empty: true,
        })
    }

    fn submit(&mut self) -> Result<()> {
        let (content, output) = (std::mem::take(&mut self.waiting), &mut self.output);
        self.is_empty = false;
        self.packer
            .push(content, |packed| Ok(output.write_all(&packed)?))
    }
}

/// Pack a member.
fn pack(content: &[u8], options: &LzmaOptions, ctx: &Ctx) -> Result<Vec<u8>> {
    // Small files shall not need much memory to be unpacked.
    let (code, dictionary) = dictionary_for(u64::from(options.dict_size).min(content.len() as u64));
    let mut options = options.clone();
    options.dict_size = dictionary;
    let mut packed = MAGIC.to_vec();
    packed.push(code);
    let mut writer = LzmaWriter::new_no_header(packed, &options, true)?;
    for portion in content.chunks(PORTION) {
        ctx.check_cancelled()?;
        writer.write_all(portion)?;
    }
    let mut packed = writer.finish()?;
    packed.extend(crc32fast::hash(content).to_le_bytes());
    packed.extend((content.len() as u64).to_le_bytes());
    let len = packed.len() as u64 + 8;
    packed.extend(len.to_le_bytes());
    Ok(packed)
}

impl Write for Encoder {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = buf.len().min(self.member_len - self.waiting.len());
        self.waiting.extend_from_slice(&buf[..n]);
        if self.waiting.len() == self.member_len {
            self.submit()?;
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Encode for Encoder {
    fn finish(mut self: Box<Self>) -> Result<Output> {
        // Without content there still has to be a member.
        if self.is_empty || !self.waiting.is_empty() {
            self.submit()?;
        }
        let output = &mut self.output;
        self.packer
            .finish(|packed| Ok(output.write_all(&packed)?))?;
        Ok(self.output)
    }
}

#[cfg(test)]
mod tests {
    use babydeer_core::{ErrorCode, testing::Rng};

    use super::*;

    fn pack_with(content: &[u8], dictionary: u32) -> Vec<u8> {
        let mut options = LzmaOptions::with_preset(1);
        options.dict_size = dictionary;
        pack(content, &options, &Ctx::default()).unwrap()
    }

    /// Read what there is, and count the errors.
    fn read(data: &[u8], threads: usize, lenient: bool) -> (Vec<u8>, Vec<ErrorCode>) {
        let source: SharedSource = Arc::new(data.to_vec());
        let members = members(&source).filter(|_| threads > 1);
        let mut decoder = decoder(source, members, threads, Limits::default(), lenient);
        let (mut out, mut errors) = (Vec::new(), Vec::new());
        while let Err(e) = decoder.read_to_end(&mut out) {
            errors.push(Error::from(e).code());
            if !lenient {
                break;
            }
        }
        (out, errors)
    }

    #[test]
    fn sizes_of_dictionaries_have_a_code() {
        // An example of the specification.
        assert_eq!(dictionary_of(0xd3), Some(320 << 10));
        assert_eq!(dictionary_of(0x0c), Some(4096));
        assert_eq!(dictionary_of(0x1d), Some(MAX_DICTIONARY));
        for bad in [0, 0x0b, 0x2c, 0x1e, 0xff] {
            assert_eq!(dictionary_of(bad), None, "{bad:x}");
        }
        for (len, size) in [
            (0, 4096),
            (4096, 4096),
            (4097, 4608),
            (320 << 10, 320 << 10),
            (8 << 20, 8 << 20),
            ((8 << 20) + 1, 9 << 20),
            (1 << 40, MAX_DICTIONARY),
        ] {
            let (code, found) = dictionary_for(len);
            assert_eq!((found, dictionary_of(code)), (size, Some(size)), "{len}");
        }
    }

    #[test]
    fn members_of_the_reference_program() {
        // Made by plzip 1.11 from this text.
        let packed = include_bytes!("../../tests/fixtures/hello.lz");
        for threads in [1, 4] {
            assert_eq!(read(packed, threads, false), (b"hello\n".to_vec(), vec![]));
        }
        assert_eq!(pack_with(b"hello\n", 8 << 20)[..6], *b"LZIP\x01\x0c");
        let source: SharedSource = Arc::new(packed.to_vec());
        assert_eq!(unpacked_size(&source), Some(6));
        for cut in 0..packed.len() {
            let (_, errors) = read(&packed[..cut], 1, false);
            assert_eq!(errors, [ErrorCode::Truncated], "cut at {cut}");
        }
    }

    #[test]
    fn members_belong_together() {
        let content = Rng(1).text(300_000);
        let mut packed = Vec::new();
        for part in content.chunks(100_000) {
            packed.extend(pack_with(part, 65536));
        }
        for threads in [1, 3] {
            assert!(read(&packed, threads, false) == (content.clone(), vec![]));
        }
        packed.extend(b"something else");
        assert!(read(&packed, 3, false) == (content, vec![]));
        // A damaged header is not something else.
        packed.extend(b"LZ1P\x01\x0c");
        let source: SharedSource = Arc::new(packed.clone());
        assert!(members(&source).is_none());
        let bad = [pack_with(b"a", 4096), b"LZ1P\x01\x0c....".to_vec()].concat();
        assert_eq!(read(&bad, 1, false).1, [ErrorCode::Corrupt]);
    }

    #[test]
    fn damage_costs_one_member() {
        let content = Rng(2).text(300_000);
        let parts: Vec<_> = content
            .chunks(100_000)
            .map(|part| pack_with(part, 65536))
            .collect();
        let mut packed = parts.concat();
        packed[parts[0].len() + 5000] ^= 0x10;
        for threads in [1, 3] {
            let (_, errors) = read(&packed, threads, false);
            assert_eq!(errors.len(), 1);
            let (found, errors) = read(&packed, threads, true);
            assert_eq!(errors.len(), 1, "{errors:?}");
            assert!(found.starts_with(&content[..100_000]));
            assert!(found.ends_with(&content[200_000..]));
        }
        // The checksum, the size of the content and that of the member.
        for (at, code) in [
            (20, ErrorCode::ChecksumMismatch),
            (16, ErrorCode::Corrupt),
            (8, ErrorCode::Corrupt),
        ] {
            let mut bad = parts[0].clone();
            let at = bad.len() - at;
            bad[at] ^= 1;
            assert_eq!(read(&bad, 1, false).1, [code]);
        }
    }

    #[test]
    fn large_dictionaries_are_refused() {
        let packed = pack_with(b"hello", 4096);
        let mut large = packed.clone();
        large[5] = 29;
        let limits = Limits {
            max_decoder_memory: Some(256 << 20),
            ..Limits::default()
        };
        let mut decoder = Decoder::new(Window::new(&large[..]), limits, false);
        let error = decoder.read_to_end(&mut Vec::new()).unwrap_err();
        assert_eq!(Error::from(error).code(), ErrorCode::LimitExceeded);
    }
}
