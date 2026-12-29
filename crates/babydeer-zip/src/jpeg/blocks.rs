//! Predict and recover quantized DCT coefficients one block at a time.
//! Adapted from [unpackio](https://github.com/bwhitn/unpackio/tree/b70a5e23e75c83f045593e2106a26d9f62b2245f)
//! and [XArchive](https://github.com/horsicq/XArchive/tree/c17ca22a2ae75f1d6f97d0a56725655c49b97295),
//! MIT. See mod.rs and THIRD-PARTY-NOTICES.md.

use super::{
    Control,
    arithmetic::{ArithmeticDecoder, Bin},
    format_error, try_reserve, usize_to_u64,
};
use babydeer_core::{Limits, Result};

const MODEL_COUNT: usize = 28_328;

const ZIGZAG: [[usize; 8]; 8] = [
    [0, 1, 5, 6, 14, 15, 27, 28],
    [2, 4, 7, 13, 16, 26, 29, 42],
    [3, 8, 12, 17, 25, 30, 41, 43],
    [9, 11, 18, 24, 31, 40, 44, 53],
    [10, 19, 23, 32, 39, 45, 52, 54],
    [20, 22, 33, 38, 46, 51, 55, 60],
    [21, 34, 37, 47, 50, 56, 59, 61],
    [35, 36, 48, 49, 57, 58, 62, 63],
];
const ROW: [usize; 64] = [
    0, 0, 1, 2, 1, 0, 0, 1, 2, 3, 4, 3, 2, 1, 0, 0, 1, 2, 3, 4, 5, 6, 5, 4, 3, 2, 1, 0, 0, 1, 2, 3,
    4, 5, 6, 7, 7, 6, 5, 4, 3, 2, 1, 2, 3, 4, 5, 6, 7, 7, 6, 5, 4, 3, 4, 5, 6, 7, 7, 6, 5, 6, 7, 7,
];
const COLUMN: [usize; 64] = [
    0, 1, 0, 0, 1, 2, 3, 2, 1, 0, 0, 1, 2, 3, 4, 5, 4, 3, 2, 1, 0, 0, 1, 2, 3, 4, 5, 6, 7, 6, 5, 4,
    3, 2, 1, 0, 1, 2, 3, 4, 5, 6, 7, 7, 6, 5, 4, 3, 2, 3, 4, 5, 6, 7, 7, 6, 5, 4, 5, 6, 7, 7, 6, 7,
];

const EOB_OFFSET: usize = 0;
const ZERO_OFFSET: usize = EOB_OFFSET + 4 * 13 * 63;
const PIVOT_OFFSET: usize = ZERO_OFFSET + 4 * 62 * 3 * 6;
const AC_MAGNITUDE_OFFSET: usize = PIVOT_OFFSET + 4 * 63 * 5 * 7;
const AC_REMAINDER_OFFSET: usize = AC_MAGNITUDE_OFFSET + 4 * 3 * 9 * 9 * 9;
const AC_SIGN_OFFSET: usize = AC_REMAINDER_OFFSET + 4 * 3 * 7 * 13;
const DC_MAGNITUDE_OFFSET: usize = AC_SIGN_OFFSET + 4 * 27 * 3 * 2;
const DC_REMAINDER_OFFSET: usize = DC_MAGNITUDE_OFFSET + 4 * 13 * 10;
const DC_SIGN_OFFSET: usize = DC_REMAINDER_OFFSET + 4 * 13 * 14;

pub(super) struct Models {
    bins: Vec<Bin>,
}

impl Models {
    pub(super) fn required_bytes() -> Result<u64> {
        let bytes = MODEL_COUNT
            .checked_mul(size_of::<Bin>())
            .ok_or_else(|| format_error("WinZip JPEG model size overflows"))?;
        usize_to_u64(bytes, "WinZip JPEG model size is not representable as u64")
    }

    pub(super) fn new(limits: Limits, control: &mut Control<'_>) -> Result<Self> {
        let bytes = Self::required_bytes()?;
        limits.check_decoder_memory(bytes)?;
        let mut bins = Vec::new();
        try_reserve(&mut bins, MODEL_COUNT)?;
        while bins.len() < MODEL_COUNT {
            control.checkpoint(0)?;
            bins.resize((bins.len() + 4096).min(MODEL_COUNT), Bin::adaptive());
        }
        Ok(Self { bins })
    }

    fn decode(
        &mut self,
        index: usize,
        decoder: &mut ArithmeticDecoder<'_, '_>,
        control: &mut Control<'_>,
    ) -> Result<u8> {
        let bin = self
            .bins
            .get_mut(index)
            .ok_or_else(|| format_error("WinZip JPEG probability model index is out of range"))?;
        decoder.decode_bit(bin, control)
    }
}

#[inline(always)]
fn model_index(offset: usize, coordinates: &[usize], dimensions: &[usize]) -> Result<usize> {
    if coordinates.len() != dimensions.len() {
        return Err(format_error(
            "WinZip JPEG probability model rank is invalid",
        ));
    }
    let mut index = 0_usize;
    for (coordinate, dimension) in coordinates.iter().zip(dimensions) {
        if coordinate >= dimension {
            return Err(format_error(
                "WinZip JPEG probability context is out of range",
            ));
        }
        index = index
            .checked_mul(*dimension)
            .and_then(|value| value.checked_add(*coordinate))
            .ok_or_else(|| format_error("WinZip JPEG probability model index overflows"))?;
    }
    offset
        .checked_add(index)
        .filter(|value| *value < MODEL_COUNT)
        .ok_or_else(|| format_error("WinZip JPEG probability model index is out of range"))
}

fn eob_index(component: usize, context: usize, node: usize) -> Result<usize> {
    model_index(EOB_OFFSET, &[component, context, node], &[4, 13, 63])
}

fn zero_index(component: usize, coefficient: usize, first: usize, second: usize) -> Result<usize> {
    model_index(
        ZERO_OFFSET,
        &[component, coefficient, first, second],
        &[4, 62, 3, 6],
    )
}

fn pivot_index(component: usize, coefficient: usize, first: usize, second: usize) -> Result<usize> {
    model_index(
        PIVOT_OFFSET,
        &[component, coefficient, first, second],
        &[4, 63, 5, 7],
    )
}

fn ac_magnitude_index(
    component: usize,
    kind: usize,
    first: usize,
    second: usize,
    context: usize,
) -> Result<usize> {
    model_index(
        AC_MAGNITUDE_OFFSET,
        &[component, kind, first, second, context],
        &[4, 3, 9, 9, 9],
    )
}

fn ac_remainder_index(component: usize, kind: usize, position: usize, bit: usize) -> Result<usize> {
    model_index(
        AC_REMAINDER_OFFSET,
        &[component, kind, position, bit],
        &[4, 3, 7, 13],
    )
}

fn ac_sign_index(component: usize, context: usize, magnitude: usize, sign: usize) -> Result<usize> {
    model_index(
        AC_SIGN_OFFSET,
        &[component, context, magnitude, sign],
        &[4, 27, 3, 2],
    )
}

fn dc_magnitude_index(component: usize, value_context: usize, context: usize) -> Result<usize> {
    model_index(
        DC_MAGNITUDE_OFFSET,
        &[component, value_context, context],
        &[4, 13, 10],
    )
}

fn dc_remainder_index(component: usize, value_context: usize, bit: usize) -> Result<usize> {
    model_index(
        DC_REMAINDER_OFFSET,
        &[component, value_context, bit],
        &[4, 13, 14],
    )
}

fn dc_sign_index(component: usize, north: usize, west: usize, predicted: usize) -> Result<usize> {
    model_index(
        DC_SIGN_OFFSET,
        &[component, north, west, predicted],
        &[4, 2, 2, 2],
    )
}

#[derive(Clone, Copy)]
pub(super) struct Block {
    pub(super) coefficients: [i16; 64],
    pub(super) eob: u8,
}

impl Default for Block {
    fn default() -> Self {
        Self {
            coefficients: [0; 64],
            eob: 0,
        }
    }
}

fn row_of(coefficient: usize) -> Result<usize> {
    ROW.get(coefficient)
        .copied()
        .ok_or_else(|| format_error("WinZip JPEG coefficient index is out of range"))
}

fn column_of(coefficient: usize) -> Result<usize> {
    COLUMN
        .get(coefficient)
        .copied()
        .ok_or_else(|| format_error("WinZip JPEG coefficient index is out of range"))
}

fn zigzag_at(row: usize, column: usize) -> Result<usize> {
    ZIGZAG
        .get(row)
        .and_then(|values| values.get(column))
        .copied()
        .ok_or_else(|| format_error("WinZip JPEG zigzag coordinate is out of range"))
}

fn left_of(coefficient: usize) -> Result<usize> {
    let column = column_of(coefficient)?;
    zigzag_at(
        row_of(coefficient)?,
        column
            .checked_sub(1)
            .ok_or_else(|| format_error("WinZip JPEG left coefficient underflows"))?,
    )
}

fn up_of(coefficient: usize) -> Result<usize> {
    let row = row_of(coefficient)?;
    zigzag_at(
        row.checked_sub(1)
            .ok_or_else(|| format_error("WinZip JPEG upper coefficient underflows"))?,
        column_of(coefficient)?,
    )
}

fn up_left_of(coefficient: usize) -> Result<usize> {
    let row = row_of(coefficient)?;
    let column = column_of(coefficient)?;
    zigzag_at(
        row.checked_sub(1)
            .ok_or_else(|| format_error("WinZip JPEG upper-left row underflows"))?,
        column
            .checked_sub(1)
            .ok_or_else(|| format_error("WinZip JPEG upper-left column underflows"))?,
    )
}

fn right_of(coefficient: usize) -> Result<usize> {
    zigzag_at(
        row_of(coefficient)?,
        column_of(coefficient)?
            .checked_add(1)
            .ok_or_else(|| format_error("WinZip JPEG right coefficient overflows"))?,
    )
}

fn down_of(coefficient: usize) -> Result<usize> {
    zigzag_at(
        row_of(coefficient)?
            .checked_add(1)
            .ok_or_else(|| format_error("WinZip JPEG lower coefficient overflows"))?,
        column_of(coefficient)?,
    )
}

fn coefficient(block: &Block, index: usize) -> Result<i64> {
    block
        .coefficients
        .get(index)
        .copied()
        .map(i64::from)
        .ok_or_else(|| format_error("WinZip JPEG coefficient index is out of range"))
}

fn absolute_coefficient(block: &Block, index: usize) -> Result<i64> {
    coefficient(block, index)?
        .checked_abs()
        .ok_or_else(|| format_error("WinZip JPEG coefficient magnitude overflows"))
}

fn coefficient_sum(coefficient_index: usize, block: &Block) -> Result<i64> {
    let row = row_of(coefficient_index)?;
    let column = column_of(coefficient_index)?;
    let mut sum = 0_i64;
    for index in 0..64_usize {
        if index != coefficient_index && row_of(index)? >= row && column_of(index)? >= column {
            sum = sum
                .checked_add(absolute_coefficient(block, index)?)
                .ok_or_else(|| format_error("WinZip JPEG coefficient sum overflows"))?;
        }
    }
    Ok(sum)
}

fn quant_value(quant: &[u16; 64], index: usize) -> Result<i64> {
    let value = i64::from(
        *quant
            .get(index)
            .ok_or_else(|| format_error("WinZip JPEG quantization index is out of range"))?,
    );
    if value == 0 {
        return Err(format_error(
            "WinZip JPEG quantization values must be nonzero",
        ));
    }
    Ok(value)
}

fn scale_neighbours(
    north: &Block,
    west: &Block,
    index: usize,
    target: usize,
    quant: &[u16; 64],
) -> Result<i64> {
    let magnitude = absolute_coefficient(north, index)?
        .checked_add(absolute_coefficient(west, index)?)
        .ok_or_else(|| format_error("WinZip JPEG neighbour scaling overflows"))?;
    let numerator = magnitude
        .checked_mul(quant_value(quant, index)?)
        .ok_or_else(|| format_error("WinZip JPEG neighbour scaling overflows"))?;
    Ok(numerator / quant_value(quant, target)?)
}

fn average(
    coefficient_index: usize,
    north: &Block,
    west: &Block,
    quant: &[u16; 64],
) -> Result<i64> {
    let direct = absolute_coefficient(north, coefficient_index)?
        .checked_add(absolute_coefficient(west, coefficient_index)?)
        .ok_or_else(|| format_error("WinZip JPEG coefficient average overflows"))?;
    if coefficient_index <= 2 {
        return direct
            .checked_add(1)
            .map(|value| value / 2)
            .ok_or_else(|| format_error("WinZip JPEG coefficient average overflows"));
    }
    let mut total = direct;
    let divisor = if row_of(coefficient_index)? == 0 {
        total = total
            .checked_add(scale_neighbours(
                north,
                west,
                left_of(coefficient_index)?,
                coefficient_index,
                quant,
            )?)
            .and_then(|value| value.checked_add(2))
            .ok_or_else(|| format_error("WinZip JPEG coefficient average overflows"))?;
        4
    } else if column_of(coefficient_index)? == 0 {
        total = total
            .checked_add(scale_neighbours(
                north,
                west,
                up_of(coefficient_index)?,
                coefficient_index,
                quant,
            )?)
            .and_then(|value| value.checked_add(2))
            .ok_or_else(|| format_error("WinZip JPEG coefficient average overflows"))?;
        4
    } else if coefficient_index == 4 {
        let upper = scale_neighbours(
            north,
            west,
            up_of(coefficient_index)?,
            coefficient_index,
            quant,
        )?;
        let left = scale_neighbours(
            north,
            west,
            left_of(coefficient_index)?,
            coefficient_index,
            quant,
        )?;
        total = total
            .checked_add(upper)
            .and_then(|value| value.checked_add(left))
            .and_then(|value| value.checked_add(3))
            .ok_or_else(|| format_error("WinZip JPEG coefficient average overflows"))?;
        6
    } else {
        for neighbour in [
            up_of(coefficient_index)?,
            left_of(coefficient_index)?,
            up_left_of(coefficient_index)?,
        ] {
            total = total
                .checked_add(scale_neighbours(
                    north,
                    west,
                    neighbour,
                    coefficient_index,
                    quant,
                )?)
                .ok_or_else(|| format_error("WinZip JPEG coefficient average overflows"))?;
        }
        total = total
            .checked_add(4)
            .ok_or_else(|| format_error("WinZip JPEG coefficient average overflows"))?;
        8
    };
    Ok(total / divisor)
}

fn boundary_difference(
    coefficient_index: usize,
    current: &Block,
    north: &Block,
    west: &Block,
    quant: &[u16; 64],
) -> Result<i64> {
    if row_of(coefficient_index)? == 0 {
        let down = down_of(coefficient_index)?;
        let neighbour_sum = coefficient(north, down)?
            .checked_add(coefficient(current, down)?)
            .ok_or_else(|| format_error("WinZip JPEG boundary prediction overflows"))?;
        let adjustment = neighbour_sum
            .checked_mul(quant_value(quant, down)?)
            .ok_or_else(|| format_error("WinZip JPEG boundary prediction overflows"))?
            / quant_value(quant, coefficient_index)?;
        coefficient(north, coefficient_index)?
            .checked_sub(adjustment)
            .ok_or_else(|| format_error("WinZip JPEG boundary prediction overflows"))
    } else if column_of(coefficient_index)? == 0 {
        let right = right_of(coefficient_index)?;
        let neighbour_sum = coefficient(west, right)?
            .checked_add(coefficient(current, right)?)
            .ok_or_else(|| format_error("WinZip JPEG boundary prediction overflows"))?;
        let adjustment = neighbour_sum
            .checked_mul(quant_value(quant, right)?)
            .ok_or_else(|| format_error("WinZip JPEG boundary prediction overflows"))?
            / quant_value(quant, coefficient_index)?;
        coefficient(west, coefficient_index)?
            .checked_sub(adjustment)
            .ok_or_else(|| format_error("WinZip JPEG boundary prediction overflows"))
    } else {
        Ok(0)
    }
}

pub(super) fn category(value: u64) -> Result<usize> {
    if value == 0 {
        Ok(0)
    } else {
        usize::try_from(u64::BITS - value.leading_zeros())
            .map_err(|_| format_error("WinZip JPEG category is not representable"))
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_ac_binarization(
    decoder: &mut ArithmeticDecoder<'_, '_>,
    models: &mut Models,
    component: usize,
    kind: usize,
    first: usize,
    second: usize,
    position: usize,
    control: &mut Control<'_>,
) -> Result<i32> {
    let mut ones = 0_usize;
    while ones < 14 {
        let context = ones.min(8);
        let bit = models.decode(
            ac_magnitude_index(component, kind, first, second, context)?,
            decoder,
            control,
        )?;
        if bit == 0 {
            break;
        }
        ones = ones
            .checked_add(1)
            .ok_or_else(|| format_error("WinZip JPEG AC magnitude width overflows"))?;
    }
    decode_remainder(ones, 13, |bit| {
        models.decode(
            ac_remainder_index(component, kind, position, bit)?,
            decoder,
            control,
        )
    })
}

fn decode_dc_binarization(
    decoder: &mut ArithmeticDecoder<'_, '_>,
    models: &mut Models,
    component: usize,
    value_context: usize,
    control: &mut Control<'_>,
) -> Result<i32> {
    let mut ones = 0_usize;
    while ones < 15 {
        let context = ones.min(9);
        let bit = models.decode(
            dc_magnitude_index(component, value_context, context)?,
            decoder,
            control,
        )?;
        if bit == 0 {
            break;
        }
        ones = ones
            .checked_add(1)
            .ok_or_else(|| format_error("WinZip JPEG DC magnitude width overflows"))?;
    }
    decode_remainder(ones, 14, |bit| {
        models.decode(
            dc_remainder_index(component, value_context, bit)?,
            decoder,
            control,
        )
    })
}

fn decode_remainder<F>(ones: usize, maximum_bit: usize, mut decode: F) -> Result<i32>
where
    F: FnMut(usize) -> Result<u8>,
{
    if ones == 0 {
        return Ok(0);
    }
    if ones == 1 {
        return Ok(1);
    }
    let bits = ones
        .checked_sub(1)
        .ok_or_else(|| format_error("WinZip JPEG binarization width underflows"))?;
    if bits > maximum_bit {
        return Err(format_error("WinZip JPEG binarization is too wide"));
    }
    let mut value = 1_u32
        .checked_shl(
            u32::try_from(bits)
                .map_err(|_| format_error("WinZip JPEG binarization width is not representable"))?,
        )
        .ok_or_else(|| format_error("WinZip JPEG binarization overflows"))?;
    for bit_index in (0..bits).rev() {
        let bit = u32::from(decode(bit_index)?);
        value |=
            bit.checked_shl(u32::try_from(bit_index).map_err(|_| {
                format_error("WinZip JPEG remainder position is not representable")
            })?)
            .ok_or_else(|| format_error("WinZip JPEG remainder overflows"))?;
    }
    i32::try_from(value).map_err(|_| format_error("WinZip JPEG magnitude is not representable"))
}

fn decode_fixed(
    decoder: &mut ArithmeticDecoder<'_, '_>,
    fixed: &mut Bin,
    control: &mut Control<'_>,
) -> Result<u8> {
    decoder.decode_bit(fixed, control)
}

#[allow(clippy::too_many_arguments)]
fn decode_ac_sign(
    decoder: &mut ArithmeticDecoder<'_, '_>,
    models: &mut Models,
    fixed: &mut Bin,
    sign_contexts: &[usize; 64],
    component: usize,
    coefficient_index: usize,
    absolute_value: i32,
    current: &Block,
    north: &Block,
    west: &Block,
    quant: &[u16; 64],
    control: &mut Control<'_>,
) -> Result<u8> {
    let predicted_sign = if row_of(coefficient_index)? == 0 || column_of(coefficient_index)? == 0 {
        let difference = boundary_difference(coefficient_index, current, north, west, quant)?;
        if difference == 0 {
            return decode_fixed(decoder, fixed, control);
        }
        usize::from(difference < 0)
    } else if coefficient_index == 4 {
        let sum = coefficient(north, coefficient_index)?
            .signum()
            .checked_add(coefficient(west, coefficient_index)?.signum())
            .ok_or_else(|| format_error("WinZip JPEG sign prediction overflows"))?;
        if sum == 0 {
            return decode_fixed(decoder, fixed, control);
        }
        usize::from(sum < 0)
    } else if row_of(coefficient_index)? == 1 {
        let value = coefficient(north, coefficient_index)?;
        if value == 0 {
            return decode_fixed(decoder, fixed, control);
        }
        usize::from(value < 0)
    } else if column_of(coefficient_index)? == 1 {
        let value = coefficient(west, coefficient_index)?;
        if value == 0 {
            return decode_fixed(decoder, fixed, control);
        }
        usize::from(value < 0)
    } else {
        return decode_fixed(decoder, fixed, control);
    };
    let context = *sign_contexts
        .get(coefficient_index)
        .ok_or_else(|| format_error("WinZip JPEG sign context is out of range"))?;
    let magnitude = category(
        u64::try_from(absolute_value)
            .map_err(|_| format_error("WinZip JPEG AC magnitude is negative"))?,
    )? / 2;
    let magnitude = magnitude.min(2);
    models.decode(
        ac_sign_index(component, context, magnitude, predicted_sign)?,
        decoder,
        control,
    )
}

#[allow(clippy::too_many_arguments)]
fn decode_ac_component(
    decoder: &mut ArithmeticDecoder<'_, '_>,
    models: &mut Models,
    fixed: &mut Bin,
    sign_contexts: &[usize; 64],
    component: usize,
    coefficient_index: usize,
    can_be_zero: bool,
    current: &Block,
    north: Option<&Block>,
    west: Option<&Block>,
    quant: &[u16; 64],
    control: &mut Control<'_>,
) -> Result<i16> {
    let zero = Block::default();
    let north = match north {
        Some(value) => value,
        None => &zero,
    };
    let west = match west {
        Some(value) => value,
        None => &zero,
    };
    let row = row_of(coefficient_index)?;
    let column = column_of(coefficient_index)?;
    let coefficient_context = coefficient_index
        .checked_sub(1)
        .ok_or_else(|| format_error("WinZip JPEG AC coefficient context underflows"))?;
    let first_value = if row == 0 || column == 0 {
        boundary_difference(coefficient_index, current, north, west, quant)?
            .checked_abs()
            .ok_or_else(|| format_error("WinZip JPEG AC prediction magnitude overflows"))?
    } else {
        average(coefficient_index, north, west, quant)?
    };
    let second_value = coefficient_sum(coefficient_index, current)?;
    if can_be_zero {
        let first_context = category(
            u64::try_from(first_value)
                .map_err(|_| format_error("WinZip JPEG AC zero context is negative"))?,
        )?
        .min(2);
        let second_context = category(
            u64::try_from(second_value)
                .map_err(|_| format_error("WinZip JPEG AC zero context is negative"))?,
        )?
        .min(5);
        let nonzero = models.decode(
            zero_index(
                component,
                coefficient_context,
                first_context,
                second_context,
            )?,
            decoder,
            control,
        )?;
        if nonzero == 0 {
            return Ok(0);
        }
    }

    let first_context = category(
        u64::try_from(first_value)
            .map_err(|_| format_error("WinZip JPEG AC pivot context is negative"))?,
    )?
    .min(4);
    let second_context = category(
        u64::try_from(second_value)
            .map_err(|_| format_error("WinZip JPEG AC pivot context is negative"))?,
    )?
    .min(6);
    let pivot = models.decode(
        pivot_index(
            component,
            coefficient_context,
            first_context,
            second_context,
        )?,
        decoder,
        control,
    )?;
    let absolute_value = if pivot == 0 {
        1
    } else {
        let (kind, position) = if row == 0 {
            (
                0,
                column
                    .checked_sub(1)
                    .ok_or_else(|| format_error("WinZip JPEG AC column context underflows"))?,
            )
        } else if column == 0 {
            (
                1,
                row.checked_sub(1)
                    .ok_or_else(|| format_error("WinZip JPEG AC row context underflows"))?,
            )
        } else {
            let adjusted = coefficient_index
                .checked_sub(4)
                .ok_or_else(|| format_error("WinZip JPEG AC magnitude context underflows"))?;
            (
                2,
                category(
                    u64::try_from(adjusted)
                        .map_err(|_| format_error("WinZip JPEG AC context is not representable"))?,
                )?,
            )
        };
        let magnitude_first = category(
            u64::try_from(first_value)
                .map_err(|_| format_error("WinZip JPEG AC magnitude context is negative"))?,
        )?
        .min(8);
        let magnitude_second = category(
            u64::try_from(second_value)
                .map_err(|_| format_error("WinZip JPEG AC magnitude context is negative"))?,
        )?
        .min(8);
        decode_ac_binarization(
            decoder,
            models,
            component,
            kind,
            magnitude_first,
            magnitude_second,
            position,
            control,
        )?
        .checked_add(2)
        .ok_or_else(|| format_error("WinZip JPEG AC magnitude overflows"))?
    };
    let sign = decode_ac_sign(
        decoder,
        models,
        fixed,
        sign_contexts,
        component,
        coefficient_index,
        absolute_value,
        current,
        north,
        west,
        quant,
        control,
    )?;
    let value = if sign == 0 {
        absolute_value
    } else {
        absolute_value
            .checked_neg()
            .ok_or_else(|| format_error("WinZip JPEG AC coefficient overflows"))?
    };
    i16::try_from(value).map_err(|_| format_error("WinZip JPEG AC coefficient is out of range"))
}

fn rounded_prediction(value: i64) -> Result<i64> {
    let adjusted = if value < 0 {
        value.checked_sub(5000)
    } else {
        value.checked_add(5000)
    }
    .ok_or_else(|| format_error("WinZip JPEG DC rounding overflows"))?;
    Ok(adjusted / 10_000)
}

fn directional_prediction(
    neighbour: &Block,
    current: &Block,
    neighbour_coefficient: usize,
    quant: &[u16; 64],
) -> Result<i64> {
    let base = coefficient(neighbour, 0)?
        .checked_mul(10_000)
        .ok_or_else(|| format_error("WinZip JPEG DC prediction overflows"))?;
    let neighbour_sum = coefficient(neighbour, neighbour_coefficient)?
        .checked_add(coefficient(current, neighbour_coefficient)?)
        .ok_or_else(|| format_error("WinZip JPEG DC prediction overflows"))?;
    let adjustment = 11_038_i64
        .checked_mul(quant_value(quant, neighbour_coefficient)?)
        .and_then(|value| value.checked_mul(neighbour_sum))
        .ok_or_else(|| format_error("WinZip JPEG DC prediction overflows"))?
        / quant_value(quant, 0)?;
    rounded_prediction(
        base.checked_sub(adjustment)
            .ok_or_else(|| format_error("WinZip JPEG DC prediction overflows"))?,
    )
}

#[allow(clippy::too_many_arguments)]
fn decode_dc_component(
    decoder: &mut ArithmeticDecoder<'_, '_>,
    models: &mut Models,
    component: usize,
    current: &Block,
    north: Option<&Block>,
    west: Option<&Block>,
    quant: &[u16; 64],
    control: &mut Control<'_>,
) -> Result<i16> {
    let predicted = match (north, west) {
        (None, None) => 0_i64,
        (None, Some(west)) => directional_prediction(west, current, 1, quant)?,
        (Some(north), None) => directional_prediction(north, current, 2, quant)?,
        (Some(north), Some(west)) => {
            let north_prediction = directional_prediction(north, current, 2, quant)?;
            let west_prediction = directional_prediction(west, current, 1, quant)?;
            let mut north_difference = 0_i64;
            let mut west_difference = 0_i64;
            for coordinate in 1..8_usize {
                let vertical = zigzag_at(coordinate, 0)?;
                let horizontal = zigzag_at(0, coordinate)?;
                north_difference = north_difference
                    .checked_add(
                        coefficient(north, vertical)?
                            .checked_sub(coefficient(current, vertical)?)
                            .and_then(i64::checked_abs)
                            .ok_or_else(|| format_error("WinZip JPEG DC refinement overflows"))?,
                    )
                    .ok_or_else(|| format_error("WinZip JPEG DC refinement overflows"))?;
                west_difference = west_difference
                    .checked_add(
                        coefficient(west, horizontal)?
                            .checked_sub(coefficient(current, horizontal)?)
                            .and_then(i64::checked_abs)
                            .ok_or_else(|| format_error("WinZip JPEG DC refinement overflows"))?,
                    )
                    .ok_or_else(|| format_error("WinZip JPEG DC refinement overflows"))?;
            }
            let (weighted, other, difference) = if north_difference > west_difference {
                let difference = north_difference
                    .checked_sub(west_difference)
                    .ok_or_else(|| format_error("WinZip JPEG DC refinement underflows"))?;
                (west_prediction, north_prediction, difference)
            } else {
                let difference = west_difference
                    .checked_sub(north_difference)
                    .ok_or_else(|| format_error("WinZip JPEG DC refinement underflows"))?;
                (north_prediction, west_prediction, difference)
            };
            let shift = u32::try_from(difference.min(31))
                .map_err(|_| format_error("WinZip JPEG DC weight is not representable"))?;
            let weight = 1_i64
                .checked_shl(shift)
                .ok_or_else(|| format_error("WinZip JPEG DC weight overflows"))?;
            let denominator = weight
                .checked_add(1)
                .ok_or_else(|| format_error("WinZip JPEG DC weight overflows"))?;
            weight
                .checked_mul(weighted)
                .and_then(|value| value.checked_add(other))
                .and_then(|value| value.checked_div(denominator))
                .ok_or_else(|| format_error("WinZip JPEG DC refinement overflows"))?
        }
    };
    let sum = coefficient_sum(0, current)?;
    let value_context = category(
        u64::try_from(sum)
            .map_err(|_| format_error("WinZip JPEG DC magnitude context is negative"))?,
    )?
    .min(12);
    let absolute_value = i64::from(decode_dc_binarization(
        decoder,
        models,
        component,
        value_context,
        control,
    )?);
    let value = if absolute_value == 0 {
        predicted
    } else {
        let zero = Block::default();
        let north_value = coefficient(
            match north {
                Some(value) => value,
                None => &zero,
            },
            0,
        )?;
        let west_value = coefficient(
            match west {
                Some(value) => value,
                None => &zero,
            },
            0,
        )?;
        let sign = models.decode(
            dc_sign_index(
                component,
                usize::from(north_value < predicted),
                usize::from(west_value < predicted),
                usize::from(predicted < 0),
            )?,
            decoder,
            control,
        )?;
        if sign == 0 {
            predicted.checked_add(absolute_value)
        } else {
            predicted.checked_sub(absolute_value)
        }
        .ok_or_else(|| format_error("WinZip JPEG DC coefficient overflows"))?
    };
    i16::try_from(value).map_err(|_| format_error("WinZip JPEG DC coefficient is out of range"))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn decode_block(
    decoder: &mut ArithmeticDecoder<'_, '_>,
    models: &mut Models,
    fixed: &mut Bin,
    sign_contexts: &[usize; 64],
    component: usize,
    north: Option<&Block>,
    west: Option<&Block>,
    quant: &[u16; 64],
    control: &mut Control<'_>,
) -> Result<Block> {
    let average_value = match (north, west) {
        (None, None) => 0_i64,
        (None, Some(west)) => coefficient_sum(0, west)?,
        (Some(north), None) => coefficient_sum(0, north)?,
        (Some(north), Some(west)) => coefficient_sum(0, north)?
            .checked_add(coefficient_sum(0, west)?)
            .and_then(|value| value.checked_add(1))
            .map(|value| value / 2)
            .ok_or_else(|| format_error("WinZip JPEG EOB context overflows"))?,
    };
    let eob_context = category(
        u64::try_from(average_value)
            .map_err(|_| format_error("WinZip JPEG EOB context is negative"))?,
    )?
    .min(12);
    let mut bit_string = 1_usize;
    for _ in 0..6 {
        let node = bit_string
            .checked_sub(1)
            .ok_or_else(|| format_error("WinZip JPEG EOB node underflows"))?;
        let bit = usize::from(models.decode(
            eob_index(component, eob_context, node)?,
            decoder,
            control,
        )?);
        bit_string = bit_string
            .checked_mul(2)
            .and_then(|value| value.checked_add(bit))
            .ok_or_else(|| format_error("WinZip JPEG EOB value overflows"))?;
    }
    let eob = bit_string & 0x3f;
    let mut current = Block {
        coefficients: [0; 64],
        eob: u8::try_from(eob).map_err(|_| format_error("WinZip JPEG EOB is not representable"))?,
    };
    for coefficient_index in (1..=eob).rev() {
        let value = decode_ac_component(
            decoder,
            models,
            fixed,
            sign_contexts,
            component,
            coefficient_index,
            coefficient_index != eob,
            &current,
            north,
            west,
            quant,
            control,
        )?;
        *current
            .coefficients
            .get_mut(coefficient_index)
            .ok_or_else(|| format_error("WinZip JPEG AC coefficient index is out of range"))? =
            value;
    }
    current.coefficients[0] = decode_dc_component(
        decoder, models, component, &current, north, west, quant, control,
    )?;
    Ok(current)
}

pub(super) fn sign_contexts() -> Result<[usize; 64]> {
    let mut contexts = [0_usize; 64];
    let mut next = 0_usize;
    for (coefficient_index, context) in contexts.iter_mut().enumerate().skip(1) {
        let row = row_of(coefficient_index)?;
        let column = column_of(coefficient_index)?;
        if row == 0 || column == 0 || row == 1 || column == 1 {
            *context = next;
            next = next
                .checked_add(1)
                .ok_or_else(|| format_error("WinZip JPEG sign context count overflows"))?;
        }
    }
    if next != 27 {
        return Err(format_error(
            "WinZip JPEG sign context table is inconsistent",
        ));
    }
    Ok(contexts)
}
