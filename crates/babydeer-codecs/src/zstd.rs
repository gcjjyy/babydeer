//! Zstandard, by means of the reference library.
//!
//! This is the only C code in the program. Unlike the implementations in Rust it has
//! been fuzzed for many years, and it unpacks three times as fast as the safe one.

use std::{
    fmt,
    io::{self, BufRead, Read, Write},
};

use babydeer_core::{Error, Limits};
use zstd::zstd_safe::{
    self, DCtx, DParameter, InBuffer, OutBuffer, zstd_sys::ZSTD_ErrorCode as Code,
};

/// The largest window the library supports, as a power of two.
const MAX_WINDOW_LOG: u32 = if cfg!(target_pointer_width = "64") {
    31
} else {
    30
};

/// Decodes all frames of a stream one after the other and verifies their checksums.
pub struct Decoder<R> {
    source: R,
    context: DCtx<'static>,
    /// Between two frames, so that the stream may end here.
    complete: bool,
    limits: Limits,
}

impl<R> fmt::Debug for Decoder<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Decoder")
    }
}

impl<R: BufRead> Decoder<R> {
    /// Frames that need more memory than [`Limits::max_decoder_memory`] are refused.
    pub fn new(source: R, limits: &Limits) -> io::Result<Self> {
        let out_of_memory = || Error::limit("not enough memory to unpack Zstandard data");
        let mut context = DCtx::try_create().ok_or_else(out_of_memory)?;
        let window_log = match limits.max_decoder_memory {
            Some(max) => max.max(1).ilog2().clamp(10, MAX_WINDOW_LOG),
            None => MAX_WINDOW_LOG,
        };
        context
            .set_parameter(DParameter::WindowLogMax(window_log))
            .map_err(|code| describe(code, limits))?;
        Ok(Decoder {
            source,
            context,
            complete: false,
            limits: *limits,
        })
    }

    /// The source. When everything was read, it is right behind the last frame.
    pub fn into_inner(self) -> R {
        self.source
    }
}

impl<R: BufRead> Read for Decoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            let input = self.source.fill_buf()?;
            let at_end = input.is_empty();
            if at_end && self.complete {
                return Ok(0);
            }
            let mut from = InBuffer::around(input);
            let mut to = OutBuffer::around(&mut *buf);
            let wanted = self
                .context
                .decompress_stream(&mut to, &mut from)
                .map_err(|code| describe(code, &self.limits))?;
            let (consumed, written) = (from.pos(), to.pos());
            self.source.consume(consumed);
            self.complete = wanted == 0;
            if written > 0 {
                return Ok(written);
            }
            if at_end && !self.complete {
                return Err(Error::truncated("the Zstandard data ends too early").into());
            }
        }
    }
}

fn describe(code: usize, limits: &Limits) -> Error {
    let is = |kind| zstd_safe::is_error_kind(code, kind);
    let name = zstd_safe::get_error_name(code);
    if is(Code::ZSTD_error_checksum_wrong) {
        Error::checksum("the Zstandard checksum does not match")
    } else if is(Code::ZSTD_error_frameParameter_windowTooLarge) {
        match limits.max_decoder_memory {
            Some(max) if max < 1 << MAX_WINDOW_LOG => Error::limit(format!(
                "unpacking needs more memory than the limit of {} MiB",
                max >> 20
            )),
            _ => Error::unsupported_method("the Zstandard window is too large"),
        }
    } else if is(Code::ZSTD_error_memory_allocation) {
        Error::limit("not enough memory to unpack Zstandard data")
    } else if is(Code::ZSTD_error_version_unsupported)
        || is(Code::ZSTD_error_frameParameter_unsupported)
        || is(Code::ZSTD_error_dictionary_wrong)
    {
        Error::unsupported_method(format!("Zstandard data: {name}"))
    } else {
        Error::corrupt(format!("damaged Zstandard data: {name}"))
    }
}

/// Data below this size is compressed by the calling thread.
const SMALL: u64 = 1 << 20;

/// Encodes one frame with a checksum.
///
/// The output does not depend on the number of threads.
pub struct Encoder<W: Write>(zstd::stream::write::Encoder<'static, W>);

impl<W: Write> fmt::Debug for Encoder<W> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Encoder")
    }
}

impl<W: Write> Encoder<W> {
    /// `level` is on the common scale from 1 to 9. `size` is stored in the frame and
    /// has to be right if it is given.
    pub fn new(output: W, level: u8, size: Option<u64>, threads: usize) -> io::Result<Self> {
        let level = match level {
            0 | 1 => 1,
            2 => 2,
            3 => 3,
            4 => 5,
            5 => 7,
            6 => 10,
            7 => 13,
            8 => 16,
            _ => 19,
        };
        let mut encoder = zstd::stream::write::Encoder::new(output, level)?;
        encoder.include_checksum(true)?;
        encoder.set_pledged_src_size(size)?;
        if size.is_none_or(|size| size >= SMALL) {
            // Working without helpers gives another result than working with one or
            // more, so there is always at least one.
            encoder.multithread(u32::try_from(threads).unwrap_or(1).clamp(1, 64))?;
        }
        Ok(Encoder(encoder))
    }

    /// Write the end of the frame and return the output.
    pub fn finish(self) -> io::Result<W> {
        self.0.finish()
    }
}

impl<W: Write> Write for Encoder<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

#[cfg(test)]
mod tests {
    use babydeer_core::ErrorCode;

    use super::*;

    fn sample(len: usize) -> Vec<u8> {
        (0..len as u32)
            .map(|i| (i.wrapping_mul(i) >> 11) as u8 & 0x1f)
            .collect()
    }

    fn encode(data: &[u8], size: Option<u64>, threads: usize) -> Vec<u8> {
        let mut encoder = Encoder::new(Vec::new(), 3, size, threads).unwrap();
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }

    fn decode(data: &[u8]) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        Decoder::new(data, &Limits::default())?.read_to_end(&mut out)?;
        Ok(out)
    }

    #[test]
    fn everything_comes_back_whatever_the_number_of_threads() {
        for len in [0, 1, 5000, 3 << 20] {
            let data = sample(len);
            let packed = encode(&data, Some(len as u64), 1);
            assert!(decode(&packed).unwrap() == data);
            assert!(encode(&data, Some(len as u64), 3) == packed);
            assert!(decode(&encode(&data, None, 2)).unwrap() == data);
        }
    }

    #[test]
    fn frames_follow_each_other_and_skippable_ones_are_skipped() {
        let mut stream = vec![0x53, 0x2a, 0x4d, 0x18, 3, 0, 0, 0, 1, 2, 3];
        stream.extend(encode(b"first ", None, 1));
        stream.extend([0x50, 0x2a, 0x4d, 0x18, 0, 0, 0, 0]);
        stream.extend(encode(b"second", None, 1));
        assert_eq!(decode(&stream).unwrap(), b"first second");
    }

    #[test]
    fn small_portions_on_both_sides_make_no_difference() {
        let data = sample(300_000);
        let packed = encode(&data, None, 1);
        let source = io::BufReader::with_capacity(7, &packed[..]);
        let mut decoder = Decoder::new(source, &Limits::default()).unwrap();
        let mut out = Vec::new();
        let mut buf = [0; 777];
        while let n @ 1.. = decoder.read(&mut buf).unwrap() {
            out.extend_from_slice(&buf[..n]);
        }
        assert!(out == data);
        assert_eq!(decoder.read(&mut buf).unwrap(), 0);
    }

    #[test]
    fn damage_is_classified() {
        let packed = encode(&sample(9000), None, 1);
        let code = |data: &[u8]| decode(data).unwrap_err().code();
        for cut in [0, 3, 5, packed.len() / 2, packed.len() - 1] {
            assert_eq!(code(&packed[..cut]), ErrorCode::Truncated, "cut at {cut}");
        }
        let mut bad = packed.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert_eq!(code(&bad), ErrorCode::ChecksumMismatch);
        assert_eq!(code(b"no Zstandard data"), ErrorCode::Corrupt);
        let mut garbage = packed;
        garbage.extend(b"tail");
        assert_eq!(code(&garbage), ErrorCode::Corrupt);
    }

    #[test]
    fn huge_windows_are_refused_before_memory_is_allocated() {
        // A frame header that asks for a window of 2 GiB.
        let header = [0x28, 0xb5, 0x2f, 0xfd, 0x00, 21 << 3, 0x01, 0x00, 0x00];
        let limits = Limits {
            max_decoder_memory: Some(64 << 20),
            ..Limits::default()
        };
        let error = Decoder::new(&header[..], &limits)
            .unwrap()
            .read(&mut [0; 8])
            .unwrap_err();
        assert_eq!(Error::from(error).code(), ErrorCode::LimitExceeded);
    }

    #[test]
    fn errors_of_the_source_keep_their_meaning() {
        struct Cancelled;
        impl Read for Cancelled {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(Error::cancelled().into())
            }
        }
        let packed = encode(&sample(200_000), None, 1);
        let source = io::BufReader::new((&packed[..packed.len() / 2]).chain(Cancelled));
        let error = Decoder::new(source, &Limits::default())
            .unwrap()
            .read_to_end(&mut Vec::new())
            .unwrap_err();
        assert!(Error::from(error).is_cancelled());
    }
}
