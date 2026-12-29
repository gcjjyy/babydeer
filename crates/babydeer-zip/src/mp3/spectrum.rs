//! Restore MPEG scalefactors and Huffman codes without decoding audio to PCM.
//! Adapted from wzmp3_granule, wzmp3_spectral and wzmp3_mpeg (MIT-0, see mod.rs).
//! [WZ-MP3 source](https://github.com/johnsonjh/infozip-av/tree/dbaf78b0ab418e5174264764c49ed044733cb1de/unzip60/wzmp3-src)

use super::{
    Bits, bad,
    model::{Binary, Model, Range},
    side::Granule,
    tables,
};
use babydeer_core::Result;

const WIDTHS: [[usize; 2]; 16] = [
    [0, 0],
    [0, 1],
    [0, 2],
    [0, 3],
    [3, 0],
    [1, 1],
    [1, 2],
    [1, 3],
    [2, 1],
    [2, 2],
    [2, 3],
    [3, 1],
    [3, 2],
    [3, 3],
    [4, 2],
    [4, 3],
];

const MAX: [usize; 32] = [
    0, 1, 2, 2, 0, 3, 3, 5, 5, 5, 7, 7, 7, 15, 0, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15,
    15, 15, 15, 15, 15,
];
const EXTRA: [usize; 32] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4, 6, 8, 10, 13, 4, 5, 6, 7, 8, 9, 11,
    13,
];

fn master(index: usize) -> usize {
    match index {
        16..=23 => 16,
        24..=31 => 24,
        _ => index,
    }
}

#[derive(Default, Copy, Clone)]
struct History {
    magnitude: u8,
    sign: u8,
    width: u8,
}

#[derive(Default, Copy, Clone)]
struct Value {
    magnitude: u8,
    sign: u8,
    extra: u16,
}

struct Band {
    magnitude: Vec<Model>,
    small: [Binary<256>; 2],
    signs: Binary<256>,
}

struct Channel {
    long: [usize; 21],
    short: [usize; 12],
    scales: Vec<Model>,
    lengths: Vec<Model>,
    bands: Vec<Band>,
    last_bound: usize,
    history: [[History; 576]; 2],
    retained: [u8; 576],
    previous: [Value; 576],
}

impl Channel {
    fn new(conditions: usize) -> Self {
        Self {
            long: [0; 21],
            short: [0; 12],
            scales: (0..40).map(|i| Model::new(2 << (i / 10))).collect(),
            lengths: (0..14).map(|n| Model::new(n + 1)).collect(),
            bands: (0..conditions)
                .map(|_| Band {
                    magnitude: MAX.iter().map(|&n| Model::new(n + 1)).collect(),
                    small: Default::default(),
                    signs: Binary::default(),
                })
                .collect(),
            last_bound: 0,
            history: [[History::default(); 576]; 2],
            retained: [0; 576],
            previous: [Value::default(); 576],
        }
    }

    fn factors(
        &mut self,
        r: &mut Range<'_>,
        g: &Granule,
        second: bool,
        w: &mut Bits,
    ) -> Result<()> {
        let &[a, b] = WIDTHS.get(g.slen).ok_or_else(bad)?;
        let short = g.ty == 2;
        let ends: &[usize] = if short { &[6, 12] } else { &[6, 11, 16, 21] };
        let history: &mut [usize] = if short {
            &mut self.short
        } else {
            &mut self.long
        };
        for _ in 0..if short { 3 } else { 1 } {
            let (mut previous, mut start) = (0, 0);
            for (group, &end) in ends.iter().enumerate() {
                let width = if group < ends.len() / 2 { a } else { b };
                let shared = !short && g.share & (8 >> group) != 0;
                let index = group
                    + if short {
                        8
                    } else if shared {
                        4
                    } else {
                        0
                    };
                for slot in history.get_mut(start..end).ok_or_else(bad)? {
                    if second && shared {
                        previous = *slot;
                        continue;
                    }
                    if width == 0 {
                        *slot = 0;
                        previous = 0;
                        continue;
                    }
                    let model = self
                        .scales
                        .get_mut((width - 1) * 10 + index)
                        .ok_or_else(bad)?;
                    previous = model.read(r, &[previous, *slot])?;
                    *slot = previous;
                    w.put(previous, width)?;
                }
                start = end;
            }
        }
        Ok(())
    }

    fn predict(&mut self, ty: usize, values: &[Value]) -> Result<()> {
        let history = self.history.get_mut(ty).ok_or_else(bad)?;
        for (i, (h, &width)) in history.iter_mut().zip(&self.retained).enumerate() {
            let v = values.get(i).ok_or_else(bad)?;
            let left = i
                .checked_sub(1)
                .and_then(|j| values.get(j))
                .map_or(0, |x| x.magnitude);
            let right = values.get(i + 1).map_or(0, |x| x.magnitude);
            // All magnitudes are <= 15 and all widths are <= 13.
            h.magnitude = (3 * v.magnitude + left + right + 2 * h.magnitude + 4) / 7;
            h.sign = ((h.sign << 1) | v.sign) & 15;
            h.width = if v.magnitude == 15 {
                (2 * width + h.width).div_ceil(3)
            } else {
                h.width / 2
            };
        }
        Ok(())
    }
}

pub(super) struct Spectrum {
    joint: bool,
    channels: Vec<Channel>,
    bound: Model,
    damaged: Model,
    remainder: Binary<256>,
    count: Model,
    stuffing: Binary<16>,
    last_count: usize,
    last_bit: usize,
}

pub(super) struct Position {
    pub channel: usize,
    pub second: bool,
    pub types: [usize; 2],
    pub ms: usize,
}

impl Spectrum {
    pub fn new(joint: bool, channels: usize) -> Self {
        Self {
            joint,
            channels: (0..channels)
                .map(|ch| Channel::new(if joint && ch == 1 { 8 } else { 2 }))
                .collect(),
            bound: Model::new(146),
            damaged: Model::new(289),
            remainder: Binary::default(),
            count: Model::new(16),
            stuffing: Binary::default(),
            last_count: 0,
            last_bit: 0,
        }
    }

    pub fn write(
        &mut self,
        r: &mut Range<'_>,
        g: &mut Granule,
        pos: Position,
        w: &mut Bits,
    ) -> Result<()> {
        let start = w.len;
        let ch = self.channels.get_mut(pos.channel).ok_or_else(bad)?;
        ch.factors(r, g, pos.second, w)?;
        let ty = usize::from(g.ty == 2);
        let symbol = self
            .bound
            .read(r, &[if ty == 1 { 145 } else { ch.last_bound }])?;
        let limit = if symbol == 145 {
            let end = g.bounds[2]
                .checked_sub(2 * self.damaged.read(r, &[])?)
                .ok_or_else(bad)?;
            for bound in &mut g.bounds {
                *bound = end.min(*bound);
            }
            end
        } else {
            if ty == 0 {
                ch.last_bound = symbol;
            }
            symbol * 4 + (g.bounds[2] & 2)
        };
        if limit > 576 || limit < g.bounds[2] {
            return Err(bad());
        }
        let flags = if self.joint && pos.channel == 1 {
            ty | (pos.ms << 1) | ((ty ^ usize::from(pos.types[0] == 2)) << 2)
        } else {
            ty
        };
        let band = ch.bands.get_mut(flags).ok_or_else(bad)?;
        let history = ch.history.get(ty).ok_or_else(bad)?;
        let mut values = [Value::default(); 576];
        let (mut pattern, mut average) = (0, 0);
        // The probability models run from high to low frequency. The
        // resulting Huffman codewords must be written in the opposite order.
        for i in (0..limit).rev() {
            let v = values.get_mut(i).ok_or_else(bad)?;
            let prev = history.get(i).ok_or_else(bad)?;
            let context = usize::from(prev.magnitude);
            let region = g.bounds.partition_point(|&x| x <= i);
            // A run using table zero has no MPEG codewords. packMP3 still
            // models its low endpoint with the preceding book and carries
            // the high endpoint forward in the channel predictor.
            let region = if region > 0
                && region < 3
                && g.table.get(region) == Some(&0)
                && g.bounds.get(region - 1) == Some(&i)
            {
                region - 1
            } else {
                region
            };
            let mut extra = 0;
            let value = if region == 3 {
                let m = band.small.get_mut(g.small).ok_or_else(bad)?;
                let bit = m.read(r, pattern * 16 + context)?;
                pattern = ((pattern << 1) | bit) & 15;
                bit
            } else {
                let index = *g.table.get(region).ok_or_else(bad)?;
                if index == 0 {
                    average = 0;
                    if g.bounds.get(region) == Some(&(i + 1)) {
                        *v = *ch.previous.get(i).ok_or_else(bad)?;
                    }
                    continue;
                }
                if matches!(index, 4 | 14) {
                    return Err(bad());
                }
                extra = *EXTRA.get(index).ok_or_else(bad)?;
                let model = band.magnitude.get_mut(master(index)).ok_or_else(bad)?;
                model.read(r, &[average, context])?
            };
            v.magnitude = value as u8;
            average = (2 * value + average).div_ceil(3);
            if value != 0 {
                v.sign = band.signs.read(r, context * 16 + usize::from(prev.sign))? as u8;
            }
            if value == 15 && extra != 0 {
                let lengths = ch.lengths.get_mut(extra).ok_or_else(bad)?;
                let n = lengths.read(r, &[usize::from(prev.width)])?;
                *ch.retained.get_mut(i).ok_or_else(bad)? = n as u8;
                if n != 0 {
                    v.extra = 1;
                    for bit in (0..n - 1).rev() {
                        v.extra = (v.extra << 1) | self.remainder.read(r, 16 * n + bit)? as u16;
                    }
                }
            }
        }
        ch.previous = values;
        ch.predict(ty, &values)?;
        if self.joint && pos.channel == 0 {
            let [left, right] = self.channels.as_mut_slice() else {
                return Err(bad());
            };
            let dest = right
                .history
                .get_mut(usize::from(pos.types[1] == 2))
                .ok_or_else(bad)?;
            for ((h, v), &width) in dest.iter_mut().zip(&values).zip(&left.retained) {
                h.magnitude = v.magnitude;
                h.sign = if v.magnitude != 0 { v.sign } else { 2 };
                h.width = if v.magnitude == 15 { width } else { 0 };
            }
        }

        emit(w, g, values.get(..limit).ok_or_else(bad)?)?;
        let mut count = 0;
        loop {
            self.last_count = self.count.read(r, &[self.last_count])?;
            count += self.last_count;
            if count > 4095 {
                return Err(bad());
            }
            if self.last_count < 15 {
                break;
            }
        }
        for _ in 0..count {
            w.put(self.stuffing.next(r, &mut self.last_bit)?, 1)?;
        }
        g.length = w.len - start;
        if g.length > 4095 {
            return Err(bad());
        }
        Ok(())
    }
}

fn emit(w: &mut Bits, g: &Granule, values: &[Value]) -> Result<()> {
    let mut start = 0;
    for (&end, &table) in g.bounds.iter().zip(&g.table) {
        let slice = values.get(start..end).ok_or_else(bad)?;
        start = end;
        if slice.is_empty() || table == 0 {
            continue;
        }
        let book = tables::book(master(table)).ok_or_else(bad)?;
        let factor = MAX.get(table).ok_or_else(bad)? + 1;
        let extra = *EXTRA.get(table).ok_or_else(bad)?;
        for pair in slice.as_chunks::<2>().0 {
            let [x, y] = pair;
            let sym = usize::from(x.magnitude) * factor + usize::from(y.magnitude);
            let &(code, n) = book.get(sym).ok_or_else(bad)?;
            w.put(code, n)?;
            for v in pair {
                if v.magnitude == 15 {
                    w.put(usize::from(v.extra), extra)?;
                }
                if v.magnitude != 0 {
                    w.put(usize::from(v.sign), 1)?;
                }
            }
        }
    }
    let book = tables::book(32 + g.small).ok_or_else(bad)?;
    for quad in values.get(start..).ok_or_else(bad)?.as_chunks::<4>().0 {
        let sym = quad
            .iter()
            .fold(0usize, |acc, v| acc * 2 + usize::from(v.magnitude));
        let &(code, n) = book.get(sym).ok_or_else(bad)?;
        w.put(code, n)?;
        for v in quad {
            if v.magnitude != 0 {
                w.put(usize::from(v.sign), 1)?;
            }
        }
    }
    Ok(())
}
