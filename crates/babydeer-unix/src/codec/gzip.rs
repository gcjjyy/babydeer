//! gzip ([RFC 1952](https://www.rfc-editor.org/rfc/rfc1952)).
//!
//! ```text
//! 1F 8B 08 | flags | time (4) | hint | system | [extra] [name 00] [comment 00] [CRC-16]
//! Deflate data
//! CRC-32 | size modulo 2^32
//! ```
//!
//! A file may consist of several such members, whose contents belong together. The
//! program bgzip makes many small ones and states the length of each in an extra field,
//! so they can be unpacked on several threads. What follows the last member is ignored,
//! as `gzip` does: tapes and some downloads are filled up with something else.

use std::io::{self, Read, Write};

use babydeer_codecs::{PADDING_LEN, deflate::DeflateWriter, is_padding, parts::PartReader};
use babydeer_core::{Error, Result, output::Output};
use flate2::{Decompress, FlushDecompress, Status};

use super::{Decode, Encode, window::Window};

pub(super) const MAGIC: &[u8] = b"\x1f\x8b\x08";

const HAS_CRC: u8 = 2;
const HAS_EXTRA: u8 = 4;
const HAS_NAME: u8 = 8;
const HAS_COMMENT: u8 = 16;
const RESERVED: u8 = 0xe0;

/// Names and comments beyond this length are taken for damage.
const MAX_HEADER_LEN: usize = 256 << 10;

/// Behind damage only a header that fits into this is recognised. Looking for the end of a
/// name at every place where one could begin takes very long if there is none.
const SEARCHED_LEN: usize = 1 << 10;

/// What the header of a member says.
#[derive(Debug, Default)]
pub(crate) struct Header {
    pub name: Vec<u8>,
    pub comment: Vec<u8>,
    /// Seconds since 1970, 0 if unknown.
    pub modified: u32,
    len: usize,
    /// Length of the whole member, if bgzip made it.
    member_len: Option<usize>,
}

/// Why there is no header.
#[derive(Debug, PartialEq, Eq)]
enum Missing {
    /// The data ends within it.
    More,
    /// This is something else.
    Header,
}

impl Header {
    /// The header at the beginning of a file.
    pub fn of(data: &[u8]) -> Option<Header> {
        Self::parse(data).ok()
    }

    fn parse(data: &[u8]) -> std::result::Result<Header, Missing> {
        let common = data.len().min(MAGIC.len());
        if data[..common] != MAGIC[..common] {
            return Err(Missing::Header);
        }
        let &[_, _, _, flags, t0, t1, t2, t3, _, _, ..] = data else {
            return Err(Missing::More);
        };
        if flags & RESERVED != 0 {
            return Err(Missing::Header);
        }
        let mut header = Header {
            modified: u32::from_le_bytes([t0, t1, t2, t3]),
            len: 10,
            ..Header::default()
        };
        if flags & HAS_EXTRA != 0 {
            let len = data.get(10..12).ok_or(Missing::More)?;
            let len = usize::from(u16::from_le_bytes([len[0], len[1]]));
            let extra = data.get(12..12 + len).ok_or(Missing::More)?;
            header.member_len = bgzip_len(extra);
            header.len = 12 + len;
        }
        if flags & HAS_NAME != 0 {
            header.name = header.text(data)?;
        }
        if flags & HAS_COMMENT != 0 {
            header.comment = header.text(data)?;
        }
        if flags & HAS_CRC != 0 {
            header.len += 2;
        }
        if data.len() < header.len {
            return Err(Missing::More);
        }
        Ok(header)
    }

    /// The text at the end of what has been parsed so far.
    fn text(&mut self, data: &[u8]) -> std::result::Result<Vec<u8>, Missing> {
        let rest = data.get(self.len..).ok_or(Missing::More)?;
        let len = rest.iter().position(|byte| *byte == 0);
        let len = len.ok_or(Missing::More)?;
        self.len += len + 1;
        Ok(rest[..len].to_vec())
    }
}

/// The length of the member according to the extra field of bgzip.
fn bgzip_len(mut extra: &[u8]) -> Option<usize> {
    while let &[a, b, len_low, len_high, ref rest @ ..] = extra {
        let len = usize::from(u16::from_le_bytes([len_low, len_high]));
        if let (b"BC", &[low, high, ..]) = (&[a, b], rest)
            && len == 2
        {
            return Some(usize::from(u16::from_le_bytes([low, high])) + 1);
        }
        extra = rest.get(len..)?;
    }
    None
}

/// Unpack all members. After an error, `lenient` decoders go on with the next member.
pub(super) fn decoder<R: Read + Send + 'static>(
    source: R,
    threads: usize,
    lenient: bool,
) -> io::Result<Box<dyn Decode>> {
    let mut window = Window::new(source);
    let first = Header::parse(window.peek(1 << 10)?);
    let is_divided = first.is_ok_and(|header| header.member_len.is_some());
    // Also with a single thread, so that a file is the same for any number of them.
    if is_divided && !lenient {
        let members = PartReader::new(Members(window), threads, unpack_group);
        return Ok(Box::new(Divided::Members(Box::new(members))));
    }
    Ok(Box::new(Decoder::new(window, lenient)))
}

/// Unpacks one member after the other.
struct Decoder<R> {
    input: Window<R>,
    place: Place,
    inflate: Decompress,
    checksum: crc32fast::Hasher,
    size: u32,
    lenient: bool,
    has_rest: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// Before the first member.
    Start,
    /// Behind a member; there may be another one.
    Between,
    Data,
    /// Behind the data of a member, before its checksum.
    Trailer,
    End,
}

impl<R: Read> Decoder<R> {
    fn new(input: Window<R>, lenient: bool) -> Self {
        Decoder {
            input,
            place: Place::Start,
            inflate: Decompress::new(false),
            checksum: crc32fast::Hasher::new(),
            size: 0,
            lenient,
            has_rest: false,
        }
    }

    fn start(&mut self) -> Result<()> {
        // Unless there is a place to go on from, an error ends the data.
        let is_first = std::mem::replace(&mut self.place, Place::End) == Place::Start;
        let mut len = 1 << 10;
        let header = loop {
            let data = self.input.peek(len)?;
            match Header::parse(data) {
                Ok(header) => break header,
                Err(Missing::More) if data.len() >= MAX_HEADER_LEN => {
                    return Err(Error::corrupt("the header of the gzip data has no end"));
                }
                Err(Missing::More) if data.len() >= len => len *= 4,
                // One or two bytes that look like a header are no proof of a member.
                Err(_) if !is_first && data.len() < MAGIC.len() => return self.finish(),
                Err(Missing::More) => return Err(truncated()),
                Err(Missing::Header) if !is_first => return self.finish(),
                Err(Missing::Header) => return Err(Error::corrupt("this is not gzip data")),
            }
        };
        self.input.consume(header.len);
        self.inflate.reset(false);
        self.checksum = crc32fast::Hasher::new();
        self.size = 0;
        self.place = Place::Data;
        Ok(())
    }

    /// What is here is no member.
    fn finish(&mut self) -> Result<()> {
        self.has_rest = !is_padding(self.input.peek(PADDING_LEN)?);
        if self.has_rest && self.lenient && self.search()? {
            self.place = Place::Between;
            return Err(Error::corrupt("a header of the gzip data is damaged"));
        }
        Ok(())
    }

    /// Unpack a little. Nothing may come out although there is more.
    fn inflate(&mut self, buf: &mut [u8]) -> Result<usize> {
        let input = self.input.more()?;
        let is_at_end = input.is_empty();
        let before = (self.inflate.total_in(), self.inflate.total_out());
        let status = self
            .inflate
            .decompress(input, buf, FlushDecompress::None)
            .map_err(|_| Error::corrupt("the gzip data is damaged"))?;
        let taken = (self.inflate.total_in() - before.0) as usize;
        let given = (self.inflate.total_out() - before.1) as usize;
        self.input.consume(taken);
        self.checksum.update(&buf[..given]);
        self.size = self.size.wrapping_add(given as u32);
        if status == Status::StreamEnd {
            self.place = Place::Trailer;
        } else if is_at_end && given == 0 {
            return Err(truncated());
        }
        Ok(given)
    }

    fn check(&mut self) -> Result<()> {
        let trailer = self.input.peek(8)?;
        let &[c0, c1, c2, c3, s0, s1, s2, s3, ..] = trailer else {
            return Err(truncated());
        };
        let checksum = std::mem::take(&mut self.checksum).finalize();
        let is_right = checksum == u32::from_le_bytes([c0, c1, c2, c3])
            && self.size == u32::from_le_bytes([s0, s1, s2, s3]);
        self.input.consume(8);
        self.place = Place::Between;
        if !is_right {
            return Err(Error::checksum("the checksum of the gzip data is wrong"));
        }
        Ok(())
    }

    /// Search for the next member behind damaged data.
    fn recover(&mut self) -> Result<()> {
        if self.place != Place::Between {
            self.place = match self.search()? {
                true => Place::Between,
                false => Place::End,
            };
        }
        Ok(())
    }

    /// Only a whole header counts. Any other would be found at the same place again.
    fn search(&mut self) -> Result<bool> {
        let is_header = |data: &[u8]| Header::of(&data[..data.len().min(SEARCHED_LEN)]).is_some();
        Ok(self.input.search(SEARCHED_LEN, is_header)?)
    }
}

fn truncated() -> Error {
    Error::truncated("the gzip data ends too early")
}

impl<R: Read> Read for Decoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while !buf.is_empty() {
            let result = match self.place {
                Place::End => break,
                Place::Start | Place::Between => self.start().map(|()| 0),
                Place::Data => self.inflate(buf),
                Place::Trailer => self.check().map(|()| 0),
            };
            match result {
                Ok(0) => {}
                Ok(n) => return Ok(n),
                Err(e) => {
                    if self.lenient {
                        self.recover()?;
                    }
                    return Err(e.into());
                }
            }
        }
        Ok(0)
    }
}

/// Cuts the output of bgzip into groups of members.
struct Members<R>(Window<R>);

/// Several members, one after the other.
#[derive(Default)]
struct Group {
    data: Vec<u8>,
    /// Length of each member.
    lens: Vec<usize>,
}

/// Packed size of a group.
const GROUP_LEN: usize = 1 << 20;

/// The content of a member that bgzip makes is not longer than this.
const MAX_BLOCK_LEN: usize = 64 << 10;

impl<R: Read> Iterator for Members<R> {
    type Item = io::Result<Group>;

    /// Ends with the last member that states its length.
    fn next(&mut self) -> Option<Self::Item> {
        let mut group = Group::default();
        while group.data.len() < GROUP_LEN {
            let data = match self.0.peek(64 << 10) {
                Ok(data) => data,
                Err(e) => return Some(Err(e)),
            };
            let len = Header::of(data).and_then(|header| header.member_len);
            let Some(member) = len.and_then(|len| data.get(..len)) else {
                break;
            };
            let len = member.len();
            group.data.extend_from_slice(member);
            group.lens.push(len);
            self.0.consume(len);
        }
        (!group.lens.is_empty()).then_some(Ok(group))
    }
}

fn unpack_group(group: io::Result<Group>) -> Result<Vec<u8>> {
    let Group { data, lens } = group?;
    let mut out = Vec::with_capacity(4 * data.len());
    let mut rest = &data[..];
    for len in lens {
        let (member, others) = rest.split_at_checked(len).unwrap_or((rest, &[]));
        rest = others;
        // Without a limit, a small file would need any amount of memory. And if the stated
        // lengths were wrong, other programs would find something else.
        let mut decoder = Decoder::new(Window::new(member), false);
        let mut content = (&mut decoder).take(MAX_BLOCK_LEN as u64 + 1);
        let len = content.read_to_end(&mut out)?;
        if len > MAX_BLOCK_LEN || !decoder.input.buffered().is_empty() {
            return Err(Error::corrupt(
                "a block of the gzip data has not the size that its header states",
            ));
        }
    }
    Ok(out)
}

/// First the members made by bgzip on several threads, then whatever follows.
enum Divided<R: Read> {
    Members(Box<PartReader<Members<R>, io::Result<Group>>>),
    Rest(Box<Decoder<R>>),
    Nothing,
}

impl<R: Read + Send> Read for Divided<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Divided::Members(members) = self {
            let n = members.read(buf)?;
            if n > 0 || buf.is_empty() {
                return Ok(n);
            }
        }
        *self = match std::mem::replace(self, Divided::Nothing) {
            Divided::Members(members) => {
                let mut rest = Decoder::new(members.into_parts().0, false);
                rest.place = Place::Between;
                Divided::Rest(Box::new(rest))
            }
            other => other,
        };
        match self {
            Divided::Rest(rest) => rest.read(buf),
            _ => Ok(0),
        }
    }
}

impl<R: Read + Send> Decode for Decoder<R> {
    fn has_rest(&self) -> bool {
        self.has_rest
    }
}

impl<R: Read + Send> Decode for Divided<R> {
    fn has_rest(&self) -> bool {
        matches!(self, Divided::Rest(rest) if rest.has_rest)
    }
}

/// Writes a single member.
pub(super) struct Encoder {
    data: DeflateWriter<Output>,
    checksum: crc32fast::Hasher,
    size: u32,
}

/// The number of Unix. It is the same everywhere, so that the output is, too.
const UNIX: u8 = 3;

impl Encoder {
    /// `name` and `modified` are stored in the header, if they are known.
    pub fn new(
        mut output: Output,
        level: u8,
        name: Option<&str>,
        modified: Option<u32>,
        threads: usize,
    ) -> Result<Self> {
        let mut header = MAGIC.to_vec();
        let name = name.filter(|name| !name.contains('\0'));
        header.push(if name.is_some() { HAS_NAME } else { 0 });
        header.extend(modified.unwrap_or(0).to_le_bytes());
        header.push(match level {
            9 => 2,
            0 | 1 => 4,
            _ => 0,
        });
        header.push(UNIX);
        if let Some(name) = name {
            header.extend(name.as_bytes());
            header.push(0);
        }
        output.write_all(&header)?;
        Ok(Encoder {
            data: DeflateWriter::new(output, level, threads),
            checksum: crc32fast::Hasher::new(),
            size: 0,
        })
    }
}

impl Write for Encoder {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.data.write(buf)?;
        self.checksum.update(&buf[..n]);
        self.size = self.size.wrapping_add(n as u32);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Encode for Encoder {
    fn finish(self: Box<Self>) -> Result<Output> {
        let mut output = self.data.finish()?;
        output.write_all(&self.checksum.finalize().to_le_bytes())?;
        output.write_all(&self.size.to_le_bytes())?;
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(content: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(content).unwrap();
        encoder.finish().unwrap()
    }

    /// The beginning of a member with a name that does not end.
    fn beginning(len: usize) -> Vec<u8> {
        let mut data = [MAGIC, &[HAS_NAME, 0, 0, 0, 0, 0, UNIX]].concat();
        data.resize(len, b'n');
        data
    }

    #[test]
    fn damaged_headers_are_passed_only_once() {
        let (first, last) = (member(b"first"), member(b"last"));
        for between in [&b""[..], b"damage"] {
            for (len, end, expected) in [
                (12, &b""[..], &b"first"[..]),
                (5000, b"", b"first"),
                (MAX_HEADER_LEN + 1, b"", b"first"),
                (MAX_HEADER_LEN + 1, &last, b"firstlast"),
            ] {
                let data = [&first[..], between, &beginning(len), end].concat();
                let mut decoder = decoder(io::Cursor::new(data), 1, true).unwrap();
                let mut content = Vec::new();
                let mut errors = 0;
                while errors < 9 && decoder.read_to_end(&mut content).is_err() {
                    errors += 1;
                }
                assert!(errors < 9, "it goes on for ever");
                assert_eq!(content, expected, "{len} bytes behind {between:?}");
            }
        }
    }
}
