//! WavPack block and metadata lengths. Source:
//! <https://www.wavpack.com/WavPack5FileFormat.pdf>.
//! Checksum from open_utils.c, David Bryant's [WavPack 5.9.0](https://github.com/dbry/WavPack/tree/5803634a030e2a11dba602ba057b89cc34486c67/src),
//! BSD-3-Clause.

use std::io::Read;

use babydeer_core::{Ctx, Error, Result};

use super::{Fields, WORKSPACE, damaged, samples::Audio};

const HEADER: usize = 32;
const CHECKSUM: u32 = 1 << 28;
pub(super) const FIRST: u32 = 1 << 11;
pub(super) const LAST: u32 = 1 << 12;
const MAX_BLOCK: usize = 2 << 20;

/// A block carries one or two channels, or contains metadata alone.
pub(super) struct Block<'a> {
    pub audio: Audio<'a>,
    pub total: Option<u64>,
    pub index: u64,
    pub header: &'a [u8],
    pub trailer: &'a [u8],
    pub md5: Option<[u8; 16]>,
    pub channels: Option<u16>,
    pub rate: Option<u32>,
}

pub(super) fn read(input: &mut dyn Read, ctx: &Ctx, held: usize) -> Result<Option<Vec<u8>>> {
    ctx.check_cancelled()?;
    let mut header = [0; HEADER];
    if input.read(&mut header[..1])? == 0 {
        return Ok(None);
    }
    input.read_exact(&mut header[1..])?;
    let mut fields = Fields(&header);
    if fields.bytes(4) != Some(b"wvpk") {
        return Err(damaged());
    }
    let len = fields.u32().ok_or_else(damaged)?;
    let len = usize::try_from(len)
        .ok()
        .and_then(|n| n.checked_add(8))
        .ok_or_else(damaged)?;
    if !(HEADER..=MAX_BLOCK).contains(&len) || len % 2 != 0 {
        return Err(damaged());
    }
    ctx.limits()
        .check_decoder_memory(held as u64 + 2 * len as u64 + WORKSPACE)?;
    // Grow with the bytes actually read. Even a truncated block can have
    // a plausible length and occur many times in an archive.
    let mut bytes = header.to_vec();
    let mut buf = [0; 16384];
    while bytes.len() < len {
        ctx.check_cancelled()?;
        let n = buf.len().min(len - bytes.len());
        input.read_exact(&mut buf[..n])?;
        bytes.extend_from_slice(&buf[..n]);
    }
    Ok(Some(bytes))
}

impl<'a> Block<'a> {
    pub fn parse(bytes: &'a [u8], ctx: &Ctx) -> Result<Self> {
        let mut f = Fields(bytes);
        f.bytes(8).ok_or_else(damaged)?;
        let version = f.u16().ok_or_else(damaged)?;
        if !(0x402..=0x410).contains(&version) {
            return Err(Error::unsupported_method("unknown WavPack stream version"));
        }
        let index_high = f.u8().ok_or_else(damaged)?;
        let total_high = f.u8().ok_or_else(damaged)?;
        let total = f.u32().ok_or_else(damaged)?;
        let total = (total != u32::MAX)
            .then_some(u64::from(total) + u64::from(total_high) * u64::from(u32::MAX));
        let index = u64::from(f.u32().ok_or_else(damaged)?) | (u64::from(index_high) << 32);
        let frames = f.u32().ok_or_else(damaged)?;
        let flags = f.u32().ok_or_else(damaged)?;
        let crc = f.u32().ok_or_else(damaged)?;
        if flags & (8 | (1 << 31)) != 0 {
            return Err(Error::unsupported_method("hybrid or DSD WavPack data"));
        }
        if frames > 131072 {
            return Err(damaged());
        }
        let mut audio = Audio {
            flags,
            frames,
            crc,
            terms: &[],
            weights: &[],
            history: &[],
            entropy: &[],
            words: &[],
            integers: None,
            floats: None,
            extra: None,
            reduced: false,
        };
        let mut header = &[][..];
        let mut trailer = &[][..];
        let mut md5 = None;
        let mut channels = None;
        let mut rate = None;
        let mut checksum = false;
        let mut seen = 0u64;
        let mut last_check = bytes.len();
        while !f.0.is_empty() {
            let start = bytes.len() - f.0.len();
            if last_check - f.0.len() >= 65536 {
                ctx.check_cancelled()?;
                last_check = f.0.len();
            }
            let id = f.u8().ok_or_else(damaged)?;
            let mut words = usize::from(f.u8().ok_or_else(damaged)?);
            if id & 128 != 0 {
                words += usize::from(f.u16().ok_or_else(damaged)?) << 8;
            }
            let value = f.bytes(words * 2).ok_or_else(damaged)?;
            let value = if id & 64 != 0 {
                value.split_last().ok_or_else(damaged)?.1
            } else {
                value
            };
            let tag = id & 63;
            if matches!(tag, 2..=13 | 0x21 | 0x22 | 0x26 | 0x27 | 0x2c | 0x2f) {
                let mask = 1u64 << tag;
                if seen & mask != 0 {
                    return Err(damaged());
                }
                seen |= mask;
            }
            match tag {
                0 | 1 => {}
                2 => audio.terms = value,
                3 => audio.weights = value,
                4 => audio.history = value,
                5 => audio.entropy = value,
                8 => audio.floats = Some(value.try_into().map_err(|_| damaged())?),
                9 => audio.integers = Some(value.try_into().map_err(|_| damaged())?),
                10 => audio.words = value,
                12 | 0x2c => {
                    if audio.extra.replace(value).is_some() {
                        return Err(damaged());
                    }
                    audio.reduced = tag == 0x2c;
                }
                13 => {
                    // The extended form counts channels and streams from zero.
                    let count = match value {
                        [count, streams, high, mask @ ..] if (3..=4).contains(&mask.len()) => {
                            let count = u16::from(*count) | (u16::from(high & 15) << 8);
                            let streams = u16::from(*streams) | (u16::from(high >> 4) << 8);
                            if streams > count || count > 2 * streams + 1 {
                                return Err(damaged());
                            }
                            count + 1
                        }
                        [count, mask @ ..] if mask.len() <= 4 => u16::from(*count),
                        _ => return Err(damaged()),
                    };
                    channels = Some(count);
                }
                0x21 => header = value,
                0x22 => trailer = value,
                0x23 | 0x24 | 0x29 => {
                    return Err(Error::unsupported_method("WavPack in a non-WAV format"));
                }
                0x26 => md5 = Some(value.try_into().map_err(|_| damaged())?),
                0x27 => {
                    let [a, b, c, rest @ ..] = value else {
                        return Err(damaged());
                    };
                    let high = match rest {
                        [] => 0,
                        [n] => n & 0x7f,
                        _ => return Err(damaged()),
                    };
                    rate = Some(u32::from_le_bytes([*a, *b, *c, high]));
                }
                0x2f => {
                    if !f.0.is_empty() || id != tag {
                        return Err(damaged());
                    }
                    let mut sum = u32::MAX;
                    for chunk in bytes.get(..start).ok_or_else(damaged)?.chunks(65536) {
                        ctx.check_cancelled()?;
                        for &word in chunk.as_chunks::<2>().0 {
                            sum = sum
                                .wrapping_mul(3)
                                .wrapping_add(u32::from(u16::from_le_bytes(word)));
                        }
                    }
                    let folded = (sum ^ (sum >> 16)) as u16;
                    if value != sum.to_le_bytes() && value != folded.to_le_bytes() {
                        return Err(Error::checksum("the WavPack block checksum is wrong"));
                    }
                    checksum = true;
                }
                0x20..=0x3f => {} // Optional metadata.
                _ => {
                    return Err(Error::unsupported_method(
                        "unknown required WavPack metadata",
                    ));
                }
            }
        }
        if flags & CHECKSUM != 0 && !checksum || (frames == 0) != audio.words.is_empty() {
            return Err(damaged());
        }
        Ok(Self {
            audio,
            total,
            index,
            header,
            trailer,
            md5,
            channels,
            rate,
        })
    }
}
