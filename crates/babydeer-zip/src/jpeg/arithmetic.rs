//! Log-domain arithmetic decoder and adaptive binary contexts.
//! Adapted from [unpackio](https://github.com/bwhitn/unpackio/tree/b70a5e23e75c83f045593e2106a26d9f62b2245f)
//! and [XArchive](https://github.com/horsicq/XArchive/tree/c17ca22a2ae75f1d6f97d0a56725655c49b97295),
//! MIT. See mod.rs and THIRD-PARTY-NOTICES.md.

use super::{
    Control, Input, format_error,
    tables::{ANTILOG_TABLE, LOG_TABLE},
};
use babydeer_core::Result;

const LOG_P: [i32; 49] = [
    1024, 895, 795, 706, 628, 559, 493, 437, 379, 331, 287, 247, 212, 186, 158, 143, 127, 110, 98,
    84, 72, 65, 59, 53, 48, 45, 42, 40, 37, 35, 33, 30, 28, 26, 23, 21, 19, 17, 15, 13, 11, 9, 7,
    5, 4, 3, 2, 1, 1024,
];
const LOG_QP: [i32; 49] = [
    0, 272, 502, 726, 941, 1150, 1371, 1578, 1819, 2044, 2278, 2521, 2765, 2971, 3227, 3382, 3566,
    3788, 3965, 4200, 4435, 4590, 4737, 4899, 5050, 5147, 5250, 5325, 5441, 5527, 5617, 5758, 5863,
    5976, 6157, 6295, 6447, 6616, 6806, 7024, 7278, 7585, 7972, 8495, 8884, 9309, 10065, 11689, 0,
];
const N_MAX_LP: [i32; 49] = [
    16384, 16110, 15105, 14826, 14444, 13975, 13804, 13547, 13265, 13240, 12915, 12844, 12720,
    12648, 12482, 12441, 12319, 12320, 12250, 12180, 12168, 12155, 12154, 12084, 12096, 12105,
    12096, 12080, 12062, 12075, 12078, 12060, 12068, 12090, 12075, 12075, 12103, 12121, 12150,
    12181, 12221, 12294, 12411, 12615, 13120, 13113, 14574, 21860, 0,
];
const HALF_I: [usize; 49] = [
    8, 8, 7, 7, 7, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 8, 9, 10, 10, 10, 10, 10, 10, 9, 9, 8,
    8, 7, 7, 6, 6, 6, 5, 5, 4, 4, 3, 3, 3, 3, 2, 2, 1, 0, 0,
];
const DBL_I: [usize; 49] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 7, 7, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 7, 8, 8, 9, 9, 10,
    10, 10, 10, 10, 10, 9, 8, 7, 6, 6, 5, 4, 3, 3, 3, 2, 1, 0,
];

#[derive(Clone, Copy)]
pub(super) struct Bin {
    index: usize,
    dlrm: i32,
    mps: u8,
    k: u8,
}

impl Bin {
    pub(super) const fn adaptive() -> Self {
        Self {
            index: 0,
            dlrm: N_MAX_LP[0],
            mps: 0,
            k: 0,
        }
    }

    pub(super) const fn fixed() -> Self {
        Self {
            index: 48,
            dlrm: N_MAX_LP[0],
            mps: 0,
            k: 0,
        }
    }
}

pub(super) struct ArithmeticDecoder<'cursor, 'input> {
    input: &'cursor mut Input<'input>,
    current_byte: u8,
    last_byte: u8,
    x: u32,
    lr: i32,
    lrm: i32,
    lx: i32,
}

impl<'cursor, 'input> ArithmeticDecoder<'cursor, 'input> {
    pub(super) fn new(
        input: &'cursor mut Input<'input>,
        control: &mut Control<'_>,
    ) -> Result<Self> {
        let mut decoder = Self {
            input,
            current_byte: 0,
            last_byte: 0,
            x: 0,
            lr: 0x1001,
            lrm: 0x1001,
            lx: 0,
        };
        let first = decoder.byte_in(control)?;
        let second = decoder.byte_in(control)?;
        decoder.x = (u32::from(first) << 8) | u32::from(second);
        decoder.lx = log_x(decoder.x)?;
        if decoder.x == 0xffff {
            let _ = decoder.byte_in(control)?;
        }
        Ok(decoder)
    }

    fn byte_in(&mut self, control: &mut Control<'_>) -> Result<u8> {
        self.last_byte = self.current_byte;
        self.current_byte = self.input.read_byte(control)?;
        Ok(self.current_byte)
    }

    fn renormalize(&mut self, control: &mut Control<'_>) -> Result<()> {
        while self.lr > 0x1fff {
            if self.current_byte == 0xff && self.last_byte == 0xff {
                self.x = self.x.wrapping_add(u32::from(self.byte_in(control)?));
            }
            self.x = self.x.wrapping_shl(8) | u32::from(self.byte_in(control)?);
            self.lr = self
                .lr
                .checked_sub(0x2000)
                .ok_or_else(|| format_error("WinZip JPEG arithmetic range underflows"))?;
            self.lrm = self
                .lrm
                .checked_sub(0x2000)
                .ok_or_else(|| format_error("WinZip JPEG arithmetic model range underflows"))?;
        }
        self.lx = log_x(self.x)?;
        Ok(())
    }

    fn lrm_big(&mut self, control: &mut Control<'_>) -> Result<()> {
        if self.lrm > 0x7ff {
            self.renormalize(control)?;
        }
        Ok(())
    }

    pub(super) fn flush(&mut self, control: &mut Control<'_>) -> Result<()> {
        self.renormalize(control)?;
        if self.current_byte == 0xff && self.last_byte == 0xff {
            let _ = self.byte_in(control)?;
        }
        Ok(())
    }

    pub(super) fn decode_bit(&mut self, bin: &mut Bin, control: &mut Control<'_>) -> Result<u8> {
        control.checkpoint(1)?;
        self.lrm = self
            .lr
            .checked_add(bin.dlrm)
            .ok_or_else(|| format_error("WinZip JPEG arithmetic model range overflows"))?;
        self.lrm_big(control)?;
        self.lr = self
            .lr
            .checked_add(table_i32(&LOG_P, bin.index)?)
            .ok_or_else(|| format_error("WinZip JPEG arithmetic range overflows"))?;

        let mut bit = bin.mps;
        let threshold = self.lrm.min(self.lx);
        if self.lr >= threshold {
            if self.lr < self.lx {
                self.update_mps(bin, control)?;
            } else {
                self.renormalize(control)?;
                if self.lr < self.lx {
                    if self.lr >= self.lrm {
                        self.update_mps(bin, control)?;
                    }
                } else {
                    bit ^= 1;
                    bin.k = bin
                        .k
                        .checked_add(1)
                        .ok_or_else(|| format_error("WinZip JPEG probability count overflows"))?;
                    self.x = self
                        .x
                        .checked_sub(antilog_x(self.lr)?)
                        .ok_or_else(|| format_error("invalid WinZip JPEG arithmetic code state"))?;
                    self.lx = log_x(self.x)?;
                    self.update_lps(bin)?;
                }
            }
        }
        bin.dlrm = self
            .lrm
            .checked_sub(self.lr)
            .ok_or_else(|| format_error("WinZip JPEG probability distance underflows"))?;
        Ok(bit)
    }

    fn update_mps(&mut self, bin: &mut Bin, control: &mut Control<'_>) -> Result<()> {
        if bin.k <= 5 {
            q_smaller(bin)?;
        }
        bin.k = 0;
        self.lrm = self
            .lr
            .checked_add(table_i32(&N_MAX_LP, bin.index)?)
            .ok_or_else(|| format_error("WinZip JPEG MPS range overflows"))?;
        self.lrm_big(control)
    }

    fn update_lps(&mut self, bin: &mut Bin) -> Result<()> {
        let increment = table_i32(&LOG_QP, bin.index)?;
        self.lr = self
            .lr
            .checked_add(increment)
            .ok_or_else(|| format_error("WinZip JPEG LPS range overflows"))?;
        self.lrm = self
            .lrm
            .checked_add(increment)
            .ok_or_else(|| format_error("WinZip JPEG LPS model range overflows"))?;
        if bin.k >= 11 {
            q_bigger(self, bin)?;
            bin.k = 0;
            self.lrm = self
                .lr
                .checked_add(table_i32(&N_MAX_LP, bin.index)?)
                .ok_or_else(|| format_error("WinZip JPEG adapted range overflows"))?;
        } else if self.lrm < self.lr {
            self.lrm = self.lr;
        }
        Ok(())
    }
}

fn table_i32(table: &[i32; 49], index: usize) -> Result<i32> {
    table
        .get(index)
        .copied()
        .ok_or_else(|| format_error("WinZip JPEG probability index is out of range"))
}

fn q_smaller(bin: &mut Bin) -> Result<()> {
    if bin.index >= 47 {
        return Ok(());
    }
    bin.index = bin
        .index
        .checked_add(1)
        .ok_or_else(|| format_error("WinZip JPEG probability index overflows"))?;
    if bin.k <= 1 {
        bin.index = bin
            .index
            .checked_add(
                *HALF_I
                    .get(bin.index)
                    .ok_or_else(|| format_error("WinZip JPEG probability index is out of range"))?,
            )
            .ok_or_else(|| format_error("WinZip JPEG probability index overflows"))?;
        if bin.k == 0 {
            bin.index =
                bin.index
                    .checked_add(*HALF_I.get(bin.index).ok_or_else(|| {
                        format_error("WinZip JPEG probability index is out of range")
                    })?)
                    .ok_or_else(|| format_error("WinZip JPEG probability index overflows"))?;
        }
    }
    if bin.index > 47 {
        return Err(format_error(
            "WinZip JPEG probability index exceeds its adaptive range",
        ));
    }
    Ok(())
}

fn decrement_index(index: &mut usize, saved: &mut usize) -> Result<()> {
    if *index > 0 {
        *index = index
            .checked_sub(1)
            .ok_or_else(|| format_error("WinZip JPEG probability index underflows"))?;
    } else {
        *saved = saved
            .checked_add(1)
            .ok_or_else(|| format_error("WinZip JPEG probability adjustment overflows"))?;
    }
    Ok(())
}

fn double_index(index: &mut usize, saved: &mut usize) -> Result<()> {
    let delta = *DBL_I
        .get(*index)
        .ok_or_else(|| format_error("WinZip JPEG probability index is out of range"))?;
    if *index > 0 {
        *index = index
            .checked_sub(delta)
            .ok_or_else(|| format_error("WinZip JPEG probability index underflows"))?;
    } else {
        *saved = saved
            .checked_add(delta)
            .ok_or_else(|| format_error("WinZip JPEG probability adjustment overflows"))?;
    }
    Ok(())
}

fn q_bigger(decoder: &mut ArithmeticDecoder<'_, '_>, bin: &mut Bin) -> Result<()> {
    if bin.index >= 48 {
        return Ok(());
    }
    let maximum = table_i32(&N_MAX_LP, bin.index)?;
    let mut dlrm = decoder
        .lrm
        .checked_sub(decoder.lr)
        .ok_or_else(|| format_error("WinZip JPEG adaptation distance underflows"))?;
    let mut saved = 0_usize;
    if dlrm >= maximum / 2 {
        dlrm = maximum
            .checked_sub(dlrm)
            .ok_or_else(|| format_error("WinZip JPEG adaptation distance is invalid"))?;
        if dlrm <= maximum / 4 {
            double_index(&mut bin.index, &mut saved)?;
        }
        double_index(&mut bin.index, &mut saved)?;
    } else {
        if dlrm >= maximum / 4 {
            decrement_index(&mut bin.index, &mut saved)?;
        }
        decrement_index(&mut bin.index, &mut saved)?;
    }
    if bin.index == 0 {
        bin.index = saved;
        bin.mps ^= 1;
    }
    if bin.index >= 48 {
        return Err(format_error(
            "WinZip JPEG probability adaptation is out of range",
        ));
    }
    decoder.lrm = decoder
        .lr
        .checked_add(dlrm)
        .ok_or_else(|| format_error("WinZip JPEG adapted model range overflows"))?;
    Ok(())
}

fn log_x(value: u32) -> Result<i32> {
    let high = value >> 12;
    if high == 0 {
        return Ok(0x2000);
    }
    let whole = if high < 512 {
        let floor_log = 31_u32
            .checked_sub(high.leading_zeros())
            .ok_or_else(|| format_error("WinZip JPEG logarithm underflows"))?;
        8_i32
            .checked_sub(
                i32::try_from(floor_log)
                    .map_err(|_| format_error("WinZip JPEG logarithm is not representable"))?,
            )
            .ok_or_else(|| format_error("WinZip JPEG logarithm underflows"))?
    } else {
        0
    };
    let shift = 8_i32
        .checked_sub(whole)
        .ok_or_else(|| format_error("WinZip JPEG logarithm shift underflows"))?;
    let shifted = if shift >= 0 {
        value
            >> u32::try_from(shift)
                .map_err(|_| format_error("WinZip JPEG logarithm shift is invalid"))?
    } else {
        value.wrapping_shl(shift.unsigned_abs())
    };
    let index = usize::try_from(shifted & 0xfff)
        .map_err(|_| format_error("WinZip JPEG logarithm index is not representable"))?;
    let fraction = i32::from(
        *LOG_TABLE
            .get(index)
            .ok_or_else(|| format_error("WinZip JPEG logarithm index is out of range"))?,
    );
    whole
        .checked_shl(10)
        .and_then(|item| item.checked_sub(fraction))
        .ok_or_else(|| format_error("WinZip JPEG logarithm overflows"))
}

fn antilog_x(lr: i32) -> Result<u32> {
    let whole = lr >> 10;
    let fraction = usize::try_from(lr & 0x3ff)
        .map_err(|_| format_error("WinZip JPEG antilogarithm index is invalid"))?;
    let value = u32::from(
        *ANTILOG_TABLE
            .get(fraction)
            .ok_or_else(|| format_error("WinZip JPEG antilogarithm index is out of range"))?,
    );
    let shift = 7_i32
        .checked_sub(whole)
        .ok_or_else(|| format_error("WinZip JPEG antilogarithm shift underflows"))?;
    if shift >= 0 {
        value
            .checked_shl(shift.unsigned_abs())
            .ok_or_else(|| format_error("WinZip JPEG antilogarithm overflows"))
    } else {
        Ok(value >> shift.unsigned_abs())
    }
}
