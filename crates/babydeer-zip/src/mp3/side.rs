//! Decode MPEG side information, field by field across all the frames.
//! Adapted from wzmp3_decode and wzmp3_regions (MIT-0, see mod.rs).
//! [WZ-MP3 source](https://github.com/johnsonjh/infozip-av/tree/dbaf78b0ab418e5174264764c49ed044733cb1de/unzip60/wzmp3-src)

use super::{
    Header, bad,
    model::{Binary, Model, Range},
    push,
};
use babydeer_core::Result;

const EDGES: [[usize; 23]; 3] = [
    [
        0, 4, 8, 12, 16, 20, 24, 30, 36, 44, 52, 62, 74, 90, 110, 134, 162, 196, 238, 288, 342,
        418, 576,
    ],
    [
        0, 4, 8, 12, 16, 20, 24, 30, 36, 42, 50, 60, 72, 88, 106, 128, 156, 190, 230, 276, 330,
        384, 576,
    ],
    [
        0, 4, 8, 12, 16, 20, 24, 30, 36, 44, 54, 66, 82, 102, 126, 156, 194, 240, 296, 364, 448,
        550, 576,
    ],
];

#[derive(Default, Clone, Copy)]
pub(super) struct Granule {
    pub switched: bool,
    pub ty: usize,
    pub gain: usize,
    pub slen: usize,
    pub big: usize,
    pub r0: usize,
    pub r1: usize,
    pub bounds: [usize; 3],
    pub table: [usize; 3],
    pub small: usize,
    pub share: usize,
    pub pre: usize,
    pub coarse: usize,
    pub sub: [usize; 3],
    pub length: usize,
}

pub(super) struct Side {
    pub padding: Vec<u8>,
    pub stereo: Vec<u8>,
    pub channels: [Vec<Granule>; 2],
}

fn runs(r: &mut Range<'_>, model: &mut Model, count: usize) -> Result<Vec<u8>> {
    let mut flags = Vec::new();
    let mut last = 0;
    let mut bit = 0;
    let mut zeros = 0;
    while flags.len() < count {
        last = model.read(r, &[last])?;
        if last == 0 {
            zeros += 1;
            if zeros > 256 {
                return Err(bad());
            }
        } else {
            zeros = 0;
        }
        for _ in 0..last.min(count - flags.len()) {
            push(&mut flags, bit, count)?;
        }
        bit ^= 1;
    }
    Ok(flags)
}

pub(super) fn read(r: &mut Range<'_>, h: &Header) -> Result<Side> {
    // Two granules per frame and channel. Account also for padding, mid/side,
    // window state and a bounded amount of spare capacity while growing.
    let n = h.frames * 2;
    r.charge(n as u64 * h.channels as u64 * (std::mem::size_of::<Granule>() as u64 + 4))?;
    let padding = if h.flags & 128 != 0 {
        runs(r, &mut Model::new(256), h.frames)?
    } else {
        Vec::new()
    };
    let mut windows = [Vec::new(), Vec::new()];
    if h.flags & 16 != 0 {
        let mut sw = Model::new(32);
        let mut ty = Model::new(4);
        let count = if h.extra & 64 == 0 { 1 } else { h.channels };
        for channel in windows.iter_mut().take(count) {
            *channel = runs(r, &mut sw, n)?;
            let mut last = 3;
            for i in 0..n {
                if i % 1024 == 0 {
                    r.checkpoint()?;
                }
                if channel.get(i) != Some(&1) {
                    continue;
                }
                let context = if last == 3 {
                    1
                } else if channel.get(i + 1) == Some(&1) {
                    2
                } else {
                    3
                };
                last = ty.read(r, &[context])?;
                *channel.get_mut(i).ok_or_else(bad)? = 1 + last as u8;
            }
        }
    }
    let mut channels: [Vec<Granule>; 2] = [Vec::new(), Vec::new()];
    let mut gain = Model::new(256);
    let mut value = 0;
    for ch in 0..h.channels {
        let window = windows
            .get(if h.extra & 64 == 0 { 0 } else { ch })
            .ok_or_else(bad)?;
        for i in 0..n {
            let code = window.get(i).copied().unwrap_or_default();
            if ch != 0 {
                value = channels[0].get(i).ok_or_else(bad)?.gain;
            }
            value = (value + gain.read(r, &[])?) & 255;
            let g = Granule {
                gain: value,
                switched: code != 0,
                ty: usize::from(code.saturating_sub(1)),
                ..Granule::default()
            };
            push(channels.get_mut(ch).ok_or_else(bad)?, g, n)?;
        }
    }
    let active = channels.get_mut(..h.channels).ok_or_else(bad)?;
    let mut slen = Model::new(16);
    let mut floor = [0; 2];
    for (channel, base) in active.iter_mut().zip(&mut floor) {
        // Last of the densest 16-value gain windows, excluding the lower edge.
        let mut histogram = [0usize; 256];
        for (i, g) in channel.iter().enumerate() {
            if i % 1024 == 0 {
                r.checkpoint()?;
            }
            *histogram.get_mut(g.gain).ok_or_else(bad)? += 1;
        }
        *base = histogram
            .windows(17)
            .enumerate()
            .max_by_key(|(_, row)| row.iter().skip(1).sum::<usize>())
            .ok_or_else(bad)?
            .0;
        slen.flush();
        let mut prev = 0;
        for g in channel {
            prev = slen.read(r, &[g.gain.saturating_sub(*base).min(15), prev])?;
            g.slen = prev;
        }
    }
    regions(r, h, active, floor)?;
    controls(r, h, active)?;
    let mut stereo = Vec::new();
    if h.flags & 64 != 0 {
        let mut m = Binary::default();
        let mut history = 0;
        for _ in 0..h.frames {
            push(&mut stereo, m.next(r, &mut history)? as u8, h.frames)?;
        }
    }
    Ok(Side {
        padding,
        stereo,
        channels,
    })
}

fn regions(
    r: &mut Range<'_>,
    h: &Header,
    channels: &mut [Vec<Granule>],
    floor: [usize; 2],
) -> Result<()> {
    let edges = EDGES.get(h.rate_index).ok_or_else(bad)?;
    let mut big = Model::new(289);
    let mut first = Model::new(16);
    let mut second = Model::new(8);
    let [mut a, mut b, mut c] = std::array::from_fn(|_| Model::new(32));
    let mut small = Binary::default();
    for (channel, base) in channels.iter_mut().zip(floor) {
        first.flush();
        second.flush();
        big.flush();
        let (mut prev, mut size, mut history) = (0, 0, 0);
        for g in channel {
            g.big = big.read(r, &[usize::from(g.ty == 2)])?;
            let n = g.big * 2;
            if g.switched {
                g.bounds = [36.min(n), n, n];
                size = 0;
            } else {
                let band = edges
                    .partition_point(|&x| x <= n)
                    .checked_sub(1)
                    .ok_or_else(bad)?;
                if band >= 22 {
                    return Err(bad());
                }
                g.r0 = first.read(r, &[size, band])?;
                g.r1 = second.read(r, &[g.r0, band])?;
                size = g.r0 + 1;
                g.bounds = [
                    n.min(*edges.get(size).ok_or_else(bad)?),
                    n.min(*edges.get(size + g.r1 + 1).ok_or_else(bad)?),
                    n,
                ];
            }
            prev = a.read(r, &[g.gain.saturating_sub(base).min(15), prev])?;
            let next = b.read(r, &[prev, size])?;
            g.table = [
                prev,
                next,
                if g.switched {
                    0
                } else {
                    c.read(r, &[prev, next])?
                },
            ];
            g.small = small.next(r, &mut history)?;
        }
    }
    Ok(())
}

fn controls(r: &mut Range<'_>, h: &Header, channels: &mut [Vec<Granule>]) -> Result<()> {
    if h.flags & 4 != 0 {
        let mut share = Model::new(16);
        for channel in channels.iter_mut() {
            share.flush();
            let mut prev = 0;
            for pair in channel.as_chunks_mut::<2>().0 {
                let [a, b] = pair;
                prev = share.read(r, &[prev, a.slen, b.slen])?;
                a.share = prev;
            }
        }
    }
    for flag in [2, 1] {
        if h.flags & flag == 0 {
            continue;
        }
        let mut m = Binary::default();
        for channel in channels.iter_mut() {
            m.flush();
            let mut history = 0;
            for g in channel {
                let value = m.next(r, &mut history)?;
                if flag == 2 {
                    g.pre = value;
                } else {
                    g.coarse = value;
                }
            }
        }
    }
    if h.flags & 8 != 0 {
        let mut sub = Model::new(8);
        let mut prev = 0;
        for (i, g) in channels.iter_mut().flatten().enumerate() {
            if i % 1024 == 0 {
                r.checkpoint()?;
            }
            if g.switched {
                for x in &mut g.sub {
                    prev = sub.read(r, &[prev])?;
                    *x = prev;
                }
            }
        }
    }
    Ok(())
}
