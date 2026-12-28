//! The format of the program `lzma`, which `xz` took the place of
//! ([description](https://github.com/tukaani-project/xz/blob/master/doc/lzma-file-format.txt)).
//!
//! ```text
//! parameters of LZMA (1) | size of the dictionary (4) | size, or FF.. if unknown (8) | data
//! ```
//!
//! It has neither a magic number nor a checksum. The first byte of the data is always
//! zero, though, and the sizes are of a kind that is rare in other files.

use std::io::{self, Read, Write};

use babydeer_codecs::{PADDING_LEN, is_padding, xz};
use babydeer_core::{Error, Limits, Result, output::Output};
use lzma_rust2::{LzmaOptions, LzmaReader, LzmaWriter};

use super::{Decode, Encode};

/// Files are not larger than this. The program `xz` goes by the same limit.
const MAX_SIZE: u64 = 1 << 38;

/// What the header says about the size of the content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Header {
    pub size: Option<u64>,
}

impl Header {
    /// Whether this looks like the beginning of a file, and what it says.
    pub fn of(data: &[u8]) -> Option<Header> {
        let (&parameters, rest) = data.split_first()?;
        let (dictionary, rest) = rest.split_first_chunk()?;
        let (size, rest) = rest.split_first_chunk()?;
        let (dictionary, size) = (u32::from_le_bytes(*dictionary), u64::from_le_bytes(*size));
        let (literal_context, literal_position) = (parameters % 9, parameters / 9 % 5);
        // The encoders of this format have no other settings than these.
        let is_plausible = parameters < 225
            && literal_context + literal_position <= 4
            && dictionary >= 4096
            && (dictionary == u32::MAX || xz::dictionary_size(dictionary) == dictionary)
            && (size == u64::MAX || size < MAX_SIZE)
            && rest.first().is_none_or(|byte| *byte == 0);
        is_plausible.then_some(Header {
            size: (size != u64::MAX).then_some(size),
        })
    }
}

/// Errors of the library are passed on as they are.
pub(super) struct Decoder<R> {
    /// Gone at the end.
    reader: Option<LzmaReader<R>>,
    has_rest: bool,
}

impl<R: Read> Decoder<R> {
    pub fn new(source: R, limits: &Limits) -> io::Result<Self> {
        let max_memory = match limits.max_decoder_memory {
            Some(max) => u32::try_from(max >> 10).unwrap_or(u32::MAX),
            None => u32::MAX,
        };
        let mut reader = LzmaReader::new_mem_limit(source, max_memory, None)?;
        // As there is no checksum, it helps to look at the state in which the data ends.
        reader.set_relaxed_end_condition(false);
        reader.set_defer_errors(true);
        Ok(Decoder {
            reader: Some(reader),
            has_rest: false,
        })
    }
}

impl<R: Read> Read for Decoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let Some(reader) = &mut self.reader else {
            return Ok(0);
        };
        let n = reader.read(buf)?;
        if n == 0
            && !buf.is_empty()
            && let Some(reader) = self.reader.take()
        {
            let (source, mut rest) = reader.into_parts();
            source.take(PADDING_LEN as u64).read_to_end(&mut rest)?;
            self.has_rest = !is_padding(&rest);
        }
        Ok(n)
    }
}

impl<R: Read + Send> Decode for Decoder<R> {
    fn has_rest(&self) -> bool {
        self.has_rest
    }
}

/// The library always gets its input in portions of this size, because its output depends
/// on them.
const PORTION: usize = 64 << 10;

pub(super) struct Encoder {
    writer: LzmaWriter<Output>,
    portion: Vec<u8>,
}

impl Encoder {
    /// `size` is stored in the header and has to be right if it is given.
    pub fn new(
        output: Output,
        level: u8,
        dictionary: Option<u32>,
        size: Option<u64>,
    ) -> Result<Self> {
        // The library cannot do more than 512 MiB, when only powers of two are possible.
        if dictionary.is_some_and(|size| !(4 << 10..=512 << 20).contains(&size)) {
            return Err(Error::invalid_argument(
                "the dictionary of LZMA can have from 4K to 512M",
            ));
        }
        let mut options = LzmaOptions::with_preset(xz::preset(level));
        let wanted = u64::from(dictionary.unwrap_or(options.dict_size));
        // Small files shall not need much memory to be unpacked.
        let needed = wanted.min(size.unwrap_or(u64::MAX));
        options.dict_size = dictionary_size(u32::try_from(needed).unwrap_or(u32::MAX));
        Ok(Encoder {
            writer: LzmaWriter::new_use_header(output, &options, size)?,
            portion: Vec::with_capacity(PORTION),
        })
    }
}

/// The smallest usual size of a dictionary not below `len`. Programs that go by the header
/// to recognise the format, such as bsdtar, only accept powers of two.
fn dictionary_size(len: u32) -> u32 {
    len.clamp(4 << 10, 512 << 20).next_power_of_two()
}

impl Write for Encoder {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = buf.len().min(PORTION - self.portion.len());
        self.portion.extend_from_slice(&buf[..n]);
        if self.portion.len() == PORTION {
            self.writer.write_all(&self.portion)?;
            self.portion.clear();
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Encode for Encoder {
    fn finish(mut self: Box<Self>) -> Result<Output> {
        self.writer.write_all(&self.portion)?;
        Ok(self.writer.finish()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictionaries_have_usual_sizes() {
        for (len, size) in [(0, 4096), (5000, 8192), (3 << 20, 4 << 20)] {
            assert_eq!(dictionary_size(len), size);
        }
    }

    #[test]
    fn headers_are_recognised_by_their_values() {
        // Made by xz 5.8.3 with --format=lzma, and by the LZMA SDK.
        let xz = b"\x5d\0\0\x80\0\xff\xff\xff\xff\xff\xff\xff\xff\0\x34";
        assert_eq!(Header::of(xz), Some(Header { size: None }));
        let sdk = b"\x5d\0\0\0\x01\x06\0\0\0\0\0\0\0\0\x34";
        assert_eq!(Header::of(sdk), Some(Header { size: Some(6) }));
        let others: &[&[u8]] = &[
            b"",
            b"\x5d\0\0\x80\0\xff\xff",
            &[0; 64],
            // An icon and a font.
            b"\0\0\x01\0\x01\0\x10\x10\0\0\x01\0\x18\0\x68\x03",
            b"\0\x01\0\0\0\x0c\0\x80\0\x03\0\x40\x47\x53\x55\x42",
            b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n1 0 obj",
        ];
        for data in others {
            assert_eq!(Header::of(data), None, "{data:x?}");
        }
    }
}
