//! Brotli ([RFC 7932](https://www.rfc-editor.org/rfc/rfc7932)).
//!
//! The format has neither a magic number nor a checksum, so only the name of a file tells
//! that it is packed this way.

use std::io::{self, Read};

use babydeer_core::{Error, Limits, Result, output::Output};
use brotli::{CompressorWriter, Decompressor, enc::BrotliEncoderParams};

use super::{Encode, window::Window};

const BUFFER_LEN: usize = 64 << 10;

/// With this first byte, which the RFC does not allow, the size of the window follows. It
/// may be much larger than the usual 16 MB.
const LARGE_WINDOW: u8 = 0x11;

pub(super) struct Decoder<R: Read>(Decompressor<Ending<R>>);

/// Remembers whether everything has been read.
struct Ending<R> {
    source: Window<R>,
    is_over: bool,
}

impl<R: Read> Read for Ending<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.source.read(buf)?;
        self.is_over = n == 0;
        Ok(n)
    }
}

impl<R: Read> Decoder<R> {
    pub fn new(source: R, limits: &Limits) -> Result<Self> {
        let mut source = Window::new(source);
        if let &[LARGE_WINDOW, bits, ..] = source.peek(2)? {
            limits.check_decoder_memory(1 << (bits & 0x3f))?;
        }
        let source = Ending {
            source,
            is_over: false,
        };
        Ok(Decoder(Decompressor::new(source, BUFFER_LEN)))
    }
}

impl<R: Read> Read for Decoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let result = match self.0.read(buf) {
            // Only those who ask again are told that there is something behind the end. As
            // there is no checksum, this can be the only sign of damage.
            Ok(0) => self.0.read(buf),
            result => result,
        };
        result.map_err(|e| {
            // The library makes no difference between this and damage.
            if e.kind() == io::ErrorKind::InvalidData && self.0.get_ref().is_over {
                return Error::truncated("the Brotli data ends too early").into();
            }
            e
        })
    }
}

/// Start packing into `output`. `level` is on the common scale from 0 to 9. `size` is that
/// of the content, if it is known.
pub(super) fn encoder(output: Output, level: u8, size: Option<u64>) -> CompressorWriter<Output> {
    let quality = match level {
        0..=2 => level,
        3..=6 => level + 1,
        7 => 9,
        8 => 10,
        _ => 11,
    };
    let params = BrotliEncoderParams {
        quality: quality.into(),
        lgwin: window_bits(size),
        // Decides which tables are used. Otherwise the first portion would, and results be
        // much larger than necessary.
        size_hint: usize::try_from(size.unwrap_or(1 << 30)).unwrap_or(usize::MAX),
        ..BrotliEncoderParams::default()
    };
    CompressorWriter::with_params(output, BUFFER_LEN, &params)
}

/// The window in which everything is in reach, up to the largest one of the standard. Small
/// files do not need much memory to be unpacked that way.
fn window_bits(size: Option<u64>) -> i32 {
    let is_large_enough = |bits: &i32| size.is_some_and(|size| size <= (1 << bits) - 16);
    (10..24).find(is_large_enough).unwrap_or(24)
}

impl Encode for CompressorWriter<Output> {
    fn finish(self: Box<Self>) -> Result<Output> {
        Ok((*self).finish()?)
    }
}

#[cfg(test)]
mod tests {
    use babydeer_core::ErrorCode;

    use super::*;

    /// Made by brotli 1.1.0 from "hello\n".
    const HELLO: &[u8] = b"\x8f\x02\x80\x68\x65\x6c\x6c\x6f\x0a\x03";

    fn unpack(data: &'static [u8], limits: &Limits) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        Decoder::new(data, limits)?.read_to_end(&mut out)?;
        Ok(out)
    }

    #[test]
    fn missing_and_damaged_data_are_told_apart() {
        let limits = Limits::default();
        assert_eq!(unpack(HELLO, &limits).unwrap(), b"hello\n");
        for cut in 0..HELLO.len() {
            let error = unpack(&HELLO[..cut], &limits).unwrap_err();
            assert_eq!(error.code(), ErrorCode::Truncated, "cut at {cut}");
        }
        assert!(unpack(b"\xff\xff\xff\xff\xff\xff", &limits).is_err());
    }

    #[test]
    fn windows_fit_the_content() {
        for (size, bits) in [
            (Some(0), 10),
            (Some(1008), 10),
            (Some(1009), 11),
            (Some(1 << 20), 21),
            (Some(1 << 40), 24),
            (None, 24),
        ] {
            assert_eq!(window_bits(size), bits, "{size:?}");
        }
    }

    #[test]
    fn large_windows_count_as_memory() {
        let limits = Limits {
            max_decoder_memory: Some(64 << 20),
            ..Limits::default()
        };
        let error = unpack(b"\x11\x1e\0\0\0\0", &limits).unwrap_err();
        assert_eq!(error.code(), ErrorCode::LimitExceeded);
    }
}
