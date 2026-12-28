//! Decrypting and unpacking the content of members.

use std::io::{self, BufRead, BufReader, Read};

use babydeer_codecs::{
    dlz::{self, DlzDecoder},
    zipcrypto::Keys,
};
use babydeer_core::{Ctx, Error, Result, reader::VerifyingReader, source::SourceCursor};
use flate2::{Decompress, FlushDecompress, Status};

use crate::{
    layout::{Body, METHOD_BZIP2, METHOD_DEFLATE, METHOD_OBFUSCATED, METHOD_STORE},
    obfuscated::ObfuscatedDecoder,
};

/// Read this much at a time, so that cancelling takes effect on slow drives.
const STEP: usize = 256 << 10;

/// Input buffer of the decoders.
const BUFFER: usize = 64 << 10;

/// Names of the methods for people.
pub fn method_name(method: u8) -> String {
    match method {
        METHOD_STORE => "Store".into(),
        METHOD_BZIP2 => "BZip2".into(),
        METHOD_DEFLATE => "Deflate".into(),
        METHOD_OBFUSCATED => "Obfuscated Deflate".into(),
        other => format!("Unknown ({other})"),
    }
}

/// The packed data of a member without its encryption.
pub struct PackedReader<'a> {
    pub data: SourceCursor,
    pub keys: Option<Keys>,
    pub ctx: &'a Ctx,
}

impl Read for PackedReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.ctx.check_cancelled()?;
        let len = buf.len().min(STEP);
        let n = self.data.read(&mut buf[..len])?;
        if let Some(keys) = &mut self.keys {
            keys.decrypt(&mut buf[..n]);
        }
        Ok(n)
    }
}

/// Unpack and verify the content described by `body`.
pub fn unpack<'a>(packed: PackedReader<'a>, body: &Body) -> Result<Box<dyn Read + 'a>> {
    fn verified<'a>(reader: impl Read + 'a, body: &Body) -> Box<dyn Read + 'a> {
        let (size, crc) = (Some(body.unpacked), Some(body.crc));
        Box::new(VerifyingReader::new(reader, size, crc))
    }
    Ok(match body.method {
        METHOD_STORE => verified(packed, body),
        METHOD_DEFLATE => verified(Inflater::new(packed), body),
        METHOD_BZIP2 => {
            let limits = packed.ctx.limits();
            limits.check_decoder_memory(dlz::DECODER_MEMORY)?;
            verified(DlzDecoder::new(packed), body)
        }
        METHOD_OBFUSCATED => verified(ObfuscatedDecoder::new(packed, body.unpacked), body),
        other => {
            return Err(Error::unsupported_method(format!(
                "compression method {other} is unknown"
            )));
        }
    })
}

/// Unpacks raw deflate data. Unlike the readers of `flate2` it tells damaged
/// data from other errors.
struct Inflater<R> {
    input: BufReader<R>,
    state: Decompress,
    finished: bool,
}

impl<R: Read> Inflater<R> {
    fn new(input: R) -> Self {
        Inflater {
            input: BufReader::with_capacity(BUFFER, input),
            state: Decompress::new(false),
            finished: false,
        }
    }
}

impl<R: Read> Read for Inflater<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.finished || buf.is_empty() {
            return Ok(0);
        }
        loop {
            let input = self.input.fill_buf()?;
            let at_end = input.is_empty();
            let before = (self.state.total_in(), self.state.total_out());
            let status = self
                .state
                .decompress(input, buf, FlushDecompress::None)
                .map_err(|_| Error::corrupt("the deflate data is damaged"))?;
            let used = (self.state.total_in() - before.0) as usize;
            let written = (self.state.total_out() - before.1) as usize;
            self.input.consume(used);
            if status == Status::StreamEnd {
                self.finished = true;
                return Ok(written);
            }
            if written > 0 {
                return Ok(written);
            }
            if at_end {
                return Err(Error::truncated("the deflate data breaks off").into());
            }
            if used == 0 {
                return Err(Error::corrupt("the deflate data is damaged").into());
            }
        }
    }
}
