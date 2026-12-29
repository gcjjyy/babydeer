//! WinZip method 94 (packMP3 1.0, MPEG-1 Layer III).
//!
//! Adapted in safe Rust from WZ-MP3 (MIT-0)
//! <https://github.com/johnsonjh/infozip-av/tree/dbaf78b0ab418e5174264764c49ed044733cb1de/unzip60/wzmp3-src>.
//! See THIRD-PARTY-NOTICES.md. Uses sparse, budgeted probability models,
//! restores MPEG CRCs and fills the bit reservoir in the output buffer.

mod frame;
mod model;
mod side;
mod spectrum;
mod tables;

use babydeer_core::{Ctx, Error, Limits, Result};
use frame::{Frame, Tail};
use model::{Model, Range};
use spectrum::{Position, Spectrum};
use std::{
    collections::VecDeque,
    io::{Cursor, Read},
};

fn bad() -> Error {
    Error::corrupt("invalid WinZip MP3 stream")
}
fn memory() -> Error {
    Error::limit("not enough memory to decode WinZip MP3")
}

pub(super) fn open(input: impl Read, size: u64, ctx: &Ctx) -> Result<Cursor<Vec<u8>>> {
    let (bytes, limits) = crate::methods::media_input(input, size, ctx)?;
    let len = usize::try_from(size).map_err(|_| memory())?;
    decode(&bytes, len, ctx, limits).map(Cursor::new)
}

struct Header<'a> {
    rate_index: usize,
    rate: usize,
    mode: usize,
    channels: usize,
    bitrate: usize,
    flags: u8,
    attr: u8,
    extra: u8,
    frames: usize,
    repairs: &'a [u8],
    record: usize,
}

impl<'a> Header<'a> {
    fn parse(bytes: &'a [u8], size: usize) -> Result<(Self, &'a [u8])> {
        let &[
            b'M',
            b'S',
            10,
            profile,
            flags,
            attr,
            extra,
            a,
            b,
            c,
            d,
            ref payload @ ..,
        ] = bytes
        else {
            return Err(bad());
        };
        let rate_index = usize::from(profile >> 6);
        let rate = *[44100, 48000, 32000].get(rate_index).ok_or_else(bad)?;
        let mode = usize::from((profile >> 4) & 3);
        let channels = if mode == 3 { 1 } else { 2 };
        let bitrate = usize::from(profile & 15);
        let frames = usize::try_from(u32::from_be_bytes([a, b, c, d])).map_err(|_| bad())?;
        // Even 32 kbps at 48 kHz takes 96 bytes per frame.
        if frames == 0 || frames > size / 96 || bitrate == 15 || extra & 31 != 0 {
            return Err(bad());
        }
        let record = 2 + channels * 8;
        let (repairs, payload) = if extra & 32 != 0 {
            let (&count, rest) = payload.split_first().ok_or_else(bad)?;
            if usize::from(count) > frames {
                return Err(bad());
            }
            rest.split_at_checked(usize::from(count) * record)
                .ok_or_else(bad)?
        } else {
            (&[][..], payload)
        };
        Ok((
            Self {
                rate_index,
                rate,
                mode,
                channels,
                bitrate,
                flags,
                attr,
                extra,
                frames,
                repairs,
                record,
            },
            payload,
        ))
    }
}

fn push<T>(out: &mut Vec<T>, value: T, limit: usize) -> Result<()> {
    if out.len() >= limit {
        return Err(bad());
    }
    if out.len() == out.capacity() {
        out.try_reserve_exact(
            (limit - out.len()).min(out.len().max(4096 / std::mem::size_of::<T>())),
        )
        .map_err(|_| memory())?;
    }
    out.push(value);
    Ok(())
}

#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    len: usize,
}

impl Bits {
    fn put(&mut self, value: usize, n: usize) -> Result<()> {
        if n >= usize::BITS as usize || value >> n != 0 || self.len + n > 2048 * 8 {
            return Err(bad());
        }
        for i in (0..n).rev() {
            if self.len % 8 == 0 {
                self.bytes.push(0);
            }
            *self.bytes.last_mut().ok_or_else(bad)? |=
                (((value >> i) & 1) as u8) << (7 - self.len % 8);
            self.len += 1;
        }
        Ok(())
    }
}

fn metadata(r: &mut Range<'_>, h: &Header, size: usize) -> Result<[Vec<u8>; 2]> {
    let mut model = Model::new(257);
    let mut tags = [Vec::new(), Vec::new()];
    let mut left = size - h.frames * 96;
    for (tag, flag) in tags.iter_mut().zip([2, 1]) {
        if h.attr & flag == 0 {
            continue;
        }
        loop {
            let value = model.read(r, &[])?;
            if value == 256 {
                break;
            }
            push(tag, value as u8, left.min(16 << 20))?;
        }
        left -= tag.len();
        tag.shrink_to_fit();
    }
    Ok(tags)
}

fn decode(bytes: &[u8], size: usize, ctx: &Ctx, limits: Limits) -> Result<Vec<u8>> {
    let (h, payload) = Header::parse(bytes, size)?;
    let mut r = Range::new(payload, ctx, limits)?;
    // Fixed-size predictors, context maps, one frame and spare space for
    // tag buffers. Variable sizes and all probability rows are charged below.
    r.charge(160 << 10)?;
    let [mut out, suffix] = metadata(&mut r, &h, size)?;
    r.charge(suffix.capacity() as u64)?;
    let side = side::read(&mut r, &h)?;
    let mut spectrum = Spectrum::new(h.mode < 2, h.channels);
    let mut tail = Tail::new();
    let mut pending = VecDeque::<std::ops::Range<usize>>::new();
    for number in 0..h.frames {
        r.checkpoint()?;
        let mut frame = Frame {
            number,
            pad: usize::from(side.padding.get(number).copied().unwrap_or_default()),
            ms: usize::from(side.stereo.get(number).copied().unwrap_or_default()),
            ..Frame::default()
        };
        let mut data = Bits::default();
        for (gr, row) in frame.granules.iter_mut().enumerate() {
            for (g, channel) in row.iter_mut().zip(&side.channels).take(h.channels) {
                *g = *channel.get(2 * number + gr).ok_or_else(bad)?;
                g.share = channel.get(2 * number).ok_or_else(bad)?.share;
            }
            let types = row.map(|g| g.ty);
            for (channel, g) in row.iter_mut().enumerate().take(h.channels) {
                let pos = Position {
                    channel,
                    second: gr == 1,
                    types,
                    ms: frame.ms,
                };
                spectrum.write(&mut r, g, pos, &mut data)?;
            }
        }
        let (header, body) = tail.finish(&mut r, &h, &frame, &mut data)?;
        let end = out
            .len()
            .checked_add(header.bytes.len() + body)
            .ok_or_else(bad)?;
        if end > size - suffix.len() {
            return Err(bad());
        }
        if out.capacity() < end {
            out.try_reserve_exact((size - out.len()).min(out.len().max(32768)))
                .map_err(|_| memory())?;
        }
        out.extend_from_slice(&header.bytes);
        // Earlier frames may have left up to 511 bytes for later samples.
        // Only fill body ranges, skipping the intervening MPEG headers.
        pending.push_back(out.len()..end);
        out.resize(end, 0);
        let mut src = data.bytes.as_slice();
        while !src.is_empty() {
            let range = pending.front_mut().ok_or_else(bad)?;
            let n = src.len().min(range.len());
            let (first, rest) = src.split_at_checked(n).ok_or_else(bad)?;
            out.get_mut(range.start..range.start + n)
                .ok_or_else(bad)?
                .copy_from_slice(first);
            range.start += n;
            if range.start == range.end {
                pending.pop_front();
            }
            src = rest;
        }
    }
    r.finish()?;
    if !pending.is_empty() || out.len() != size - suffix.len() {
        return Err(bad());
    }
    out.try_reserve_exact(suffix.len()).map_err(|_| memory())?;
    for chunk in suffix.chunks(64 << 10) {
        r.checkpoint()?;
        out.extend_from_slice(chunk);
    }
    Ok(out)
}
