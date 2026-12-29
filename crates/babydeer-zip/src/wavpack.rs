//! WavPack (ZIPX method 97) expands to the entire original RIFF/WAVE file.
//!
//! WavPack 4 & 5 file format: <https://www.wavpack.com/WavPack5FileFormat.pdf>.
//! Lossless compression algorithms ported from David Bryant's WavPack 5.9.0,
//! <https://github.com/dbry/WavPack/tree/5803634a030e2a11dba602ba057b89cc34486c67>,
//! BSD-3-Clause, see THIRD-PARTY-NOTICES.md.

mod block;
mod predict;
mod samples;
mod words;

use std::io::{self, Cursor, Read};

use babydeer_core::{Ctx, Error, Result};
use md5::{Digest, Md5};

use crate::records::Fields;

// Includes the ZIP reader's 32 KiB buffer, a 16 KiB read buffer, predictor
// state and channel descriptors.
const WORKSPACE: u64 = 64 * 1024;

fn damaged() -> Error {
    Error::corrupt("the WavPack data is damaged")
}

/// Preserve the original WAV wrapper, including any unknown chunks. The WAV
/// format, sample count and ZIP length must agree before we decode samples.
#[derive(Clone, Copy)]
struct Wave {
    channels: u32,
    width: u32,
    float: bool,
    rate: u32,
    frames: u64,
}

impl Wave {
    fn parse(header: &[u8], size: u64, ctx: &Ctx) -> Result<Self> {
        let mut f = Fields(header);
        if f.bytes(4) != Some(b"RIFF") {
            return Err(Error::unsupported_method(
                "WavPack needs a RIFF/WAVE header",
            ));
        }
        let riff_size = u64::from(f.u32().ok_or_else(damaged)?) + 8;
        if riff_size > size || f.bytes(4) != Some(b"WAVE") {
            return Err(damaged());
        }
        let mut format = None;
        let mut last_check = header.len();
        loop {
            if last_check - f.0.len() >= 65536 {
                ctx.check_cancelled()?;
                last_check = f.0.len();
            }
            let id = f.array::<4>().ok_or_else(damaged)?;
            let len = f.u32().ok_or_else(damaged)?;
            if &id == b"data" {
                let mut wave: Wave = format.ok_or_else(damaged)?;
                let stride = wave.channels * wave.width;
                if !f.0.is_empty()
                    || !len.is_multiple_of(stride)
                    || u64::from(len) + header.len() as u64 > riff_size
                {
                    return Err(damaged());
                }
                wave.frames = u64::from(len / stride);
                return Ok(wave);
            }
            let body = f.bytes(len as usize).ok_or_else(damaged)?;
            f.bytes((len & 1) as usize).ok_or_else(damaged)?;
            if &id == b"fmt " {
                if format.is_some() {
                    return Err(damaged());
                }
                format = Some(Self::format(Fields(body))?);
            }
        }
    }

    fn format(mut f: Fields<'_>) -> Result<Self> {
        let mut kind = f.u16().ok_or_else(damaged)?;
        let channels = u32::from(f.u16().ok_or_else(damaged)?);
        let rate = f.u32().ok_or_else(damaged)?;
        f.u32().ok_or_else(damaged)?; // Average bytes per second
        let align = u32::from(f.u16().ok_or_else(damaged)?);
        let bits = u32::from(f.u16().ok_or_else(damaged)?);
        if kind == 0xfffe {
            f.bytes(8).ok_or_else(damaged)?;
            kind = f.u16().ok_or_else(damaged)?;
        }
        if !matches!(kind, 1 | 3) || !(1..=16).contains(&channels) {
            return Err(Error::unsupported_method(
                "WavPack needs PCM or float WAV with up to 16 channels",
            ));
        }
        let width = align / channels;
        if !align.is_multiple_of(channels)
            || !(1..=4).contains(&width)
            || bits == 0
            || bits > width * 8
            || rate == 0
        {
            return Err(damaged());
        }
        Ok(Self {
            channels,
            width,
            float: kind == 3,
            rate,
            frames: 0,
        })
    }

    fn verify(&self, block: &block::Block<'_>, index: u64) -> Result<()> {
        const RATES: [u32; 15] = [
            6000, 8000, 9600, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000, 64000, 88200,
            96000, 192000,
        ];
        let rate = RATES
            .get(((block.audio.flags >> 23) & 15) as usize)
            .copied()
            .or(block.rate);
        if block.index != index
            || index + u64::from(block.audio.frames) > self.frames
            || block.total.is_some_and(|n| n != self.frames)
            || block
                .channels
                .is_some_and(|n| u32::from(n) != self.channels)
            || rate.is_some_and(|n| n != self.rate)
            || block.audio.width() != self.width
            || (block.audio.flags & samples::FLOAT != 0) != self.float
        {
            return Err(damaged());
        }
        Ok(())
    }
}

pub(crate) struct Decoder<R> {
    input: R,
    ctx: Ctx,
    left: u64,
    output: Cursor<Vec<u8>>,
    wave: Option<Wave>,
    frames: u64,
    pending_pad: bool,
    digest: Md5,
    md5: Option<[u8; 16]>,
    finished: bool,
}

impl<R: Read> Decoder<R> {
    pub fn new(input: R, size: u64, ctx: &Ctx) -> Result<Self> {
        ctx.check_cancelled()?;
        ctx.limits().check_decoder_memory(WORKSPACE)?;
        Ok(Self {
            input,
            ctx: ctx.clone(),
            left: size,
            output: Cursor::default(),
            wave: None,
            frames: 0,
            pending_pad: false,
            digest: Md5::new(),
            md5: None,
            finished: false,
        })
    }

    fn finish(&self) -> Result<()> {
        if self.left != 0 || self.wave.is_none_or(|wave| wave.frames != self.frames) {
            return Err(Error::truncated("the WavPack stream ends too early"));
        }
        if let Some(expected) = self.md5 {
            let actual: [u8; 16] = self.digest.clone().finalize().into();
            if actual != expected {
                return Err(Error::checksum("the WavPack audio MD5 is wrong"));
            }
        }
        Ok(())
    }

    fn copy_wrapper(&self, output: &mut Vec<u8>, wrapper: &[u8], packed: usize) -> Result<()> {
        let size = output.len() as u64 + wrapper.len() as u64;
        if size > self.left || size > isize::MAX as u64 / 2 {
            return Err(damaged());
        }
        self.ctx
            .limits()
            .check_decoder_memory(WORKSPACE + packed as u64 + 2 * size)?;
        for chunk in wrapper.chunks(65536) {
            self.ctx.check_cancelled()?;
            output.extend_from_slice(chunk);
        }
        Ok(())
    }

    /// A group contains all the channels for a single time interval. Most
    /// groups need just one block, which can be decoded directly into output.
    fn next_group(&mut self) -> Result<Option<Vec<u8>>> {
        let mut output = Vec::new();
        let mut channels = 0;
        let mut frames = 0;
        let mut streams = Vec::new();
        let mut held = 0;
        loop {
            let Some(bytes) = block::read(&mut self.input, &self.ctx, held + output.capacity())?
            else {
                if channels != 0 {
                    return Err(damaged());
                }
                if self.pending_pad && self.left == 1 {
                    self.pending_pad = false;
                    return Ok(Some(vec![0]));
                }
                self.finish()?;
                return Ok(None);
            };
            let b = block::Block::parse(&bytes, &self.ctx)?;
            if let Some(hash) = b.md5
                && self.md5.replace(hash).is_some()
            {
                return Err(damaged());
            }
            if !b.header.is_empty() {
                if self.wave.is_some() {
                    return Err(damaged());
                }
                self.copy_wrapper(&mut output, b.header, bytes.capacity())?;
            }
            if self.wave.is_none() {
                // Large headers can span multiple blocks, even through the
                // middle of a RIFF chunk. Parse once, just before the audio.
                if b.audio.frames == 0 && b.trailer.is_empty() {
                    continue;
                }
                self.wave = Some(Wave::parse(&output, self.left, &self.ctx)?);
            }
            if b.audio.frames != 0 {
                let wave = self.wave.ok_or_else(damaged)?;
                wave.verify(&b, self.frames)?;
                let first = b.audio.flags & block::FIRST != 0;
                let last = b.audio.flags & block::LAST != 0;
                if first != (channels == 0) || (!first && frames != b.audio.frames) {
                    return Err(damaged());
                }
                frames = b.audio.frames;
                channels += b.audio.channels();
                if channels > wave.channels || last != (channels == wave.channels) {
                    return Err(damaged());
                }
                let group_bytes = u64::from(wave.channels * wave.width * frames);
                if group_bytes + output.len() as u64 > self.left {
                    return Err(damaged());
                }
                // Allow doubling capacity and temporarily keeping the planar
                // data alongside its interleaved copy.
                self.ctx.limits().check_decoder_memory(
                    WORKSPACE
                        + bytes.capacity() as u64
                        + 4 * (group_bytes + output.capacity() as u64),
                )?;
                let start = output.len();
                if first && last {
                    b.audio.decode(&mut output, &self.ctx)?;
                } else {
                    let mut pcm = Vec::new();
                    b.audio.decode(&mut pcm, &self.ctx)?;
                    held += pcm.capacity();
                    streams.push((pcm, (b.audio.channels() * wave.width) as usize));
                    if !last {
                        if !b.trailer.is_empty() {
                            return Err(damaged());
                        }
                        continue;
                    }
                    let mut parts: Vec<_> = streams
                        .iter()
                        .map(|(pcm, stride)| pcm.chunks_exact(*stride))
                        .collect();
                    for i in 0..frames {
                        if i.is_multiple_of(2048) {
                            self.ctx.check_cancelled()?;
                        }
                        for ch in &mut parts {
                            output.extend_from_slice(ch.next().ok_or_else(damaged)?);
                        }
                    }
                }
                for chunk in output.get(start..).ok_or_else(damaged)?.chunks(65536) {
                    self.ctx.check_cancelled()?;
                    self.digest.update(chunk);
                }
                self.frames += u64::from(frames);
                self.pending_pad = self.frames == wave.frames
                    && !(self.frames * u64::from(wave.channels * wave.width)).is_multiple_of(2);
            } else if channels != 0 {
                return Err(damaged());
            }
            if !b.trailer.is_empty() {
                if self.wave.is_none_or(|wave| wave.frames != self.frames) {
                    return Err(damaged());
                }
                // RIFF aligns chunks on even offsets. WavPack 4 keeps the
                // pad byte in the trailer, while 5 normally omits it.
                if self.pending_pad
                    && !b.trailer.starts_with(&[0])
                    && output.len() as u64 + (b.trailer.len() as u64) < self.left
                {
                    self.copy_wrapper(&mut output, &[0], bytes.capacity() + held)?;
                }
                self.pending_pad = false;
                self.copy_wrapper(&mut output, b.trailer, bytes.capacity() + held)?;
            }
            return Ok(Some(output));
        }
    }
}

impl<R: Read> Read for Decoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.finished {
            return Ok(0);
        }
        loop {
            self.ctx.check_cancelled()?;
            let len = buf.len().min(256 * 1024);
            let n = self.output.read(&mut buf[..len])?;
            if n != 0 {
                return Ok(n);
            }
            self.output = Cursor::default();
            let Some(data) = self.next_group()? else {
                self.finished = true;
                return Ok(0);
            };
            self.left = self
                .left
                .checked_sub(data.len() as u64)
                .ok_or_else(damaged)?;
            self.output = Cursor::new(data);
        }
    }
}

#[cfg(test)]
mod tests;
