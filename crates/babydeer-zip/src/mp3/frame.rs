//! MPEG header, side information, bit reservoir and ancillary data.
//! Adapted from wzmp3_tail, wzmp3_make and wzmp3_mpeg (MIT-0, see mod.rs).
//! [WZ-MP3 source](https://github.com/johnsonjh/infozip-av/tree/dbaf78b0ab418e5174264764c49ed044733cb1de/unzip60/wzmp3-src)

use super::{
    Bits, Header, bad,
    model::{Binary, Model, Range},
    side::Granule,
};
use babydeer_core::Result;

const KBPS: [usize; 15] = [
    0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
];

#[derive(Default)]
struct Ancillary {
    control: Binary<16>,
    raw: Binary<256>,
    constant: Option<u8>,
    phase: bool,
    text: Vec<u8>,
}

impl Ancillary {
    fn write(&mut self, r: &mut Range<'_>, w: &mut Bits, n: usize) -> Result<()> {
        let predict = self.control.read(r, 0)? != 0;
        let full = n / 8;
        let rem = n % 8;
        if predict {
            for i in 0..n.div_ceil(8) {
                let byte = if let Some(c) = self.constant {
                    c
                } else if full >= 1 && i < 4 {
                    *b"LAME".get(i).ok_or_else(bad)?
                } else if full >= 8 && i < self.text.len() {
                    *self.text.get(i).ok_or_else(bad)?
                } else if self.phase {
                    0xaa
                } else {
                    0x55
                };
                let width = (n - 8 * i).min(8);
                w.put(usize::from(byte) >> (8 - width), width)?;
            }
        } else {
            let mut history = 255;
            let mut bytes = [0u8; 20];
            for i in 0..n {
                let bit = self.raw.read(r, history)?;
                history = ((history << 1) | bit) & 255;
                if let Some(byte) = bytes.get_mut(i / 8) {
                    *byte |= (bit as u8) << (7 - i % 8);
                }
                w.put(bit, 1)?;
            }
            self.constant = None;
            if full >= 8 && bytes.starts_with(b"LAME") {
                self.text.clear();
                for (i, &byte) in bytes.iter().take(full).enumerate() {
                    if i >= 4 && matches!(byte, 0x55 | 0xaa) {
                        // Phase flips once below, even for literal data.
                        self.phase = (byte == 0xaa) ^ (rem & 1 != 0);
                        break;
                    }
                    self.text.push(byte);
                }
            } else if full > 0 && matches!(bytes[0], 0 | 255) {
                self.constant = Some(bytes[0]);
            } else if full == 0 && rem > 1 {
                let mask = 0xffu8 << (8 - rem);
                if bytes[0] == 0 {
                    self.constant = Some(0);
                } else if bytes[0] == mask {
                    self.constant = Some(255);
                }
            }
        }
        self.phase ^= rem & 1 != 0;
        Ok(())
    }
}

pub(super) struct Tail {
    bitrate: Model,
    aux: Model,
    last: usize,
    pub reservoir: usize,
    ancillary: Ancillary,
}

impl Tail {
    pub fn new() -> Self {
        Self {
            bitrate: Model::new(16),
            aux: Model::new(256),
            last: 0,
            reservoir: 0,
            ancillary: Ancillary::default(),
        }
    }

    pub fn finish(
        &mut self,
        r: &mut Range<'_>,
        h: &Header,
        frame: &Frame,
        w: &mut Bits,
    ) -> Result<(Bits, usize)> {
        let main = w.len.div_ceil(8);
        let index = if h.bitrate == 0 {
            let expected = if main == 0 {
                0
            } else {
                KBPS.iter()
                    .position(|&rate| main < 144000 * rate / h.rate)
                    .unwrap_or(15)
            };
            self.bitrate.read(r, &[expected])?
        } else {
            h.bitrate
        };
        let kbps = *KBPS.get(index).ok_or_else(bad)?;
        let length = 144000 * kbps / h.rate + frame.pad;
        let head = frame.header(h, index, self.reservoir)?;
        let body = length.checked_sub(head.bytes.len()).ok_or_else(bad)?;
        let space = (body + self.reservoir).checked_sub(main).ok_or_else(bad)?;
        let mut extra = space;
        if h.extra & 128 != 0 && frame.number + 1 < h.frames {
            // The next frame has only nine bits for main_data_begin.
            // Any excess is implicit, even if the entire frame is padding.
            extra = space.saturating_sub(511);
            loop {
                self.last = self.aux.read(r, &[self.last])?;
                extra += self.last;
                if extra > space {
                    return Err(bad());
                }
                if self.last < 255 {
                    break;
                }
            }
        }
        self.reservoir = space - extra;
        if self.reservoir > 511 || main + extra > 2048 {
            return Err(bad());
        }
        self.ancillary.write(r, w, (main + extra) * 8 - w.len)?;
        Ok((head, body))
    }
}

#[derive(Default)]
pub(super) struct Frame {
    pub number: usize,
    pub pad: usize,
    pub ms: usize,
    pub granules: [[Granule; 2]; 2],
}

impl Frame {
    fn header(&self, h: &Header, index: usize, mut reservoir: usize) -> Result<Bits> {
        let mut w = Bits::default();
        let mut private = (h.attr >> 4) & 1;
        let mut original = (h.attr >> 6) & 1;
        let mut copyright = (h.attr >> 5) & 1;
        let mut granules = self.granules;
        if self.number < h.repairs.len() / h.record {
            let offset = self.number * h.record;
            let repair = h.repairs.get(offset..offset + h.record).ok_or_else(bad)?;
            let [flags, lo, records @ ..] = repair else {
                return Err(bad());
            };
            private = flags >> 7;
            original = (flags >> 6) & 1;
            copyright = (flags >> 5) & 1;
            reservoir = (usize::from(flags & 1) << 8) | usize::from(*lo);
            for (i, record) in records.as_chunks::<4>().0.iter().enumerate() {
                let [a, b, c, d] = record;
                let g = granules
                    .get_mut(i % 2)
                    .and_then(|row| row.get_mut(i / 2))
                    .ok_or_else(bad)?;
                g.length = (usize::from(*a) << 4) | usize::from(b >> 4);
                g.slen = usize::from(b & 15);
                g.big = (usize::from(*c) << 1) | usize::from(d >> 7);
            }
        }
        let extension = if h.mode == 1 {
            self.ms * 2 + usize::from((h.flags >> 5) & 1)
        } else {
            0
        };
        if self.ms != 0 && h.mode != 1 {
            return Err(bad());
        }
        let crc = h.attr & 128 != 0;
        w.put(if crc { 0xfffa } else { 0xfffb }, 16)?;
        w.put(index, 4)?;
        w.put(h.rate_index, 2)?;
        w.put(self.pad, 1)?;
        w.put(usize::from(private), 1)?;
        w.put(h.mode, 2)?;
        w.put(extension, 2)?;
        w.put(usize::from(copyright), 1)?;
        w.put(usize::from(original), 1)?;
        w.put(usize::from((h.attr >> 2) & 3), 2)?;
        if crc {
            w.put(0, 16)?;
        }
        w.put(reservoir, 9)?;
        w.put(0, if h.channels == 1 { 5 } else { 3 })?;
        for g in granules[0].iter().take(h.channels) {
            w.put(g.share, 4)?;
        }
        for row in granules {
            for g in row.iter().take(h.channels) {
                g.write_side(&mut w)?;
            }
        }
        if crc {
            // MPEG-1 Layer III protects the last two header bytes and side
            // information with CRC-16 (polynomial 0x8005, MSB first).
            let mut sum = 0xffffu16;
            for &byte in w.bytes.iter().skip(2).take(2).chain(w.bytes.iter().skip(6)) {
                sum ^= u16::from(byte) << 8;
                for _ in 0..8 {
                    sum = (sum << 1) ^ if sum & 0x8000 != 0 { 0x8005 } else { 0 };
                }
            }
            w.bytes
                .get_mut(4..6)
                .ok_or_else(bad)?
                .copy_from_slice(&sum.to_be_bytes());
        }
        Ok(w)
    }
}

impl Granule {
    fn write_side(&self, w: &mut Bits) -> Result<()> {
        if self.big > 288 {
            return Err(bad());
        }
        w.put(self.length, 12)?;
        w.put(self.big, 9)?;
        w.put(self.gain, 8)?;
        w.put(self.slen, 4)?;
        w.put(usize::from(self.switched), 1)?;
        if self.switched {
            w.put(self.ty, 2)?;
            w.put(0, 1)?;
            w.put(self.table[0], 5)?;
            w.put(self.table[1], 5)?;
            for x in self.sub {
                w.put(x, 3)?;
            }
        } else {
            for x in self.table {
                w.put(x, 5)?;
            }
            w.put(self.r0, 4)?;
            w.put(self.r1, 3)?;
        }
        w.put(self.pre, 1)?;
        w.put(self.coarse, 1)?;
        w.put(self.small, 1)
    }
}
