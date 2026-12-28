//! Transformations of unpacked data.
//!
//! RAR changes some kinds of data before compression to make them more regular:
//! it stores differences instead of samples, and absolute instead of relative
//! addresses in machine code. A filter turns a region of the unpacked data back
//! into what it was.
//!
//! The functions follow rardecode (<https://github.com/nwaples/rardecode>,
//! Copyright (c) 2015 Nicholas Waples, BSD-2-Clause).

use std::sync::{Arc, Mutex, PoisonError};

use babydeer_core::Result;

use super::vm::{Arguments, Machine, Program};

pub(crate) enum Filter {
    /// The bytes of each of several channels follow each other, each as the
    /// difference to the one before.
    Delta { channels: usize },
    /// Operands of the instruction CALL (E8), and also JMP (E9) if `jumps`, are
    /// absolute. RAR 5 takes the position in the file modulo 16 MiB.
    X86 { jumps: bool, wraps: bool },
    /// The same for the instruction BL.
    Arm,
    /// The same for branches of the Itanium.
    Itanium,
    /// Lines of pixels, predicted from their neighbours. `line` is the number of
    /// bytes in a line, `red` the position of the first red one.
    Rgb { line: usize, red: usize },
    /// Samples, predicted from the last ones of the same channel.
    Audio { channels: usize },
    /// A program that came with the archive.
    Program(Arc<Mutex<Program>>, Box<Arguments>),
}

/// Memory that all filters use one after the other.
#[derive(Default)]
pub(crate) struct Workspace {
    scratch: Vec<u8>,
    machine: Option<Machine>,
    /// Instructions of programs executed for the present file.
    pub steps: u64,
}

impl Filter {
    /// Transform the region that begins at `position` in the file.
    pub fn apply(
        &self,
        data: &mut Vec<u8>,
        position: u64,
        workspace: &mut Workspace,
    ) -> Result<()> {
        match self {
            Filter::X86 { jumps, wraps } => {
                x86(data, position, *jumps, *wraps);
                return Ok(());
            }
            Filter::Arm => {
                arm(data, position);
                return Ok(());
            }
            Filter::Itanium => {
                itanium(data, position);
                return Ok(());
            }
            Filter::Program(program, arguments) => {
                let mut program = program.lock().unwrap_or_else(PoisonError::into_inner);
                let machine = workspace.machine.get_or_insert_with(Machine::new);
                return program.run(machine, arguments, data, position, &mut workspace.steps);
            }
            Filter::Delta { .. } | Filter::Rgb { .. } | Filter::Audio { .. } => {}
        }
        let scratch = &mut workspace.scratch;
        scratch.clear();
        scratch.resize(data.len(), 0);
        match *self {
            Filter::Delta { channels } => delta(data, scratch, channels),
            Filter::Rgb { line, red } => rgb(data, scratch, line, red),
            Filter::Audio { channels } => audio(data, scratch, channels),
            _ => {}
        }
        std::mem::swap(data, scratch);
        Ok(())
    }
}

fn delta(data: &[u8], out: &mut [u8], channels: usize) {
    let mut data = data.iter();
    for channel in 0..channels.min(out.len()) {
        let mut value = 0u8;
        let places = out[channel..].iter_mut().step_by(channels);
        for (place, difference) in places.zip(&mut data) {
            value = value.wrapping_sub(*difference);
            *place = value;
        }
    }
}

fn x86(data: &mut [u8], position: u64, jumps: bool, wraps: bool) {
    const SIZE: i32 = 1 << 24;
    let mut i = 0;
    while i + 5 <= data.len() {
        let opcode = data[i];
        i += 1;
        if opcode != 0xe8 && !(jumps && opcode == 0xe9) {
            continue;
        }
        let Some(operand) = data[i..].first_chunk_mut::<4>() else {
            break;
        };
        let mut here = position.wrapping_add(i as u64);
        if wraps {
            here %= SIZE as u64;
        }
        let here = here as i32;
        let address = i32::from_le_bytes(*operand);
        if address < 0 {
            if address.wrapping_add(here) >= 0 {
                *operand = address.wrapping_add(SIZE).to_le_bytes();
            }
        } else if address < SIZE {
            *operand = address.wrapping_sub(here).to_le_bytes();
        }
        i += 4;
    }
}

fn arm(data: &mut [u8], position: u64) {
    let (instructions, _) = data.as_chunks_mut::<4>();
    for (i, instruction) in instructions.iter_mut().enumerate() {
        let [a, b, c, 0xeb] = *instruction else {
            continue;
        };
        let here = (position.wrapping_add(4 * i as u64) / 4) as u32;
        let [a, b, c, _] = u32::from_le_bytes([a, b, c, 0])
            .wrapping_sub(here)
            .to_le_bytes();
        *instruction = [a, b, c, 0xeb];
    }
}

/// Instructions come in bundles of 16 bytes: 5 bits that tell the types of the
/// three instructions and 41 bits for each of them.
fn itanium(data: &mut [u8], position: u64) {
    /// For every type which of the three instructions can be a branch.
    const BRANCHES: [u8; 16] = [4, 4, 6, 6, 0, 0, 7, 7, 4, 4, 0, 0, 4, 4, 0, 0];
    /// The last bundle is left alone, as is an incomplete one.
    const TAIL: usize = 21;
    let mut number = (position >> 4) as u32;
    let mut start = 0;
    while data.len() - start > TAIL {
        let Some(bundle) = data[start..].first_chunk_mut::<16>() else {
            return;
        };
        let mut bits = u128::from_le_bytes(*bundle);
        let kind = (bits & 0x1f) as usize;
        let branches = kind.checked_sub(16).map_or(0, |kind| BRANCHES[kind]);
        for i in (0..3).filter(|i| branches >> i & 1 != 0) {
            const FIELD: u128 = 0xf_ffff;
            let field = i * 41 + 18;
            if bits >> (field + 24) & 15 == 5 {
                let address = (bits >> field & FIELD) as u32;
                let address = u128::from(address.wrapping_sub(number)) & FIELD;
                bits = bits & !(FIELD << field) | address << field;
            }
        }
        *bundle = bits.to_le_bytes();
        number = number.wrapping_add(1);
        start += 16;
    }
}

fn rgb(data: &[u8], out: &mut [u8], line: usize, red: usize) {
    let mut data = data.iter();
    for color in 0..3 {
        let mut left = 0i32;
        for i in (color..out.len()).step_by(3) {
            let Some(&difference) = data.next() else {
                return;
            };
            let mut predicted = left;
            if let Some(above_left) = i.checked_sub(line.saturating_add(3)) {
                let above = i32::from(out[above_left + 3]);
                let above_left = i32::from(out[above_left]);
                let guess = left + above - above_left;
                let distances = [
                    (guess - left).abs(),
                    (guess - above).abs(),
                    (guess - above_left).abs(),
                ];
                predicted = match distances {
                    [a, b, c] if a <= b && a <= c => left,
                    [_, b, c] if b <= c => above,
                    _ => above_left,
                };
            }
            left = (predicted - i32::from(difference)) & 0xff;
            out[i] = left as u8;
        }
    }
    // Red and blue were stored relative to green.
    let mut i = red;
    while i.saturating_add(2) < out.len() {
        let green = out[i + 1];
        out[i] = out[i].wrapping_add(green);
        out[i + 2] = out[i + 2].wrapping_add(green);
        i += 3;
    }
}

fn audio(data: &[u8], out: &mut [u8], channels: usize) {
    let mut data = data.iter();
    for channel in 0..channels.min(out.len()) {
        let mut last = 0i32;
        let mut weights = [0i32; 3];
        let mut deltas = [0i32; 3];
        let mut errors = [0i32; 7];
        for (count, i) in (channel..out.len()).step_by(channels).enumerate() {
            let Some(&difference) = data.next() else {
                return;
            };
            let sum: i32 = weights.iter().zip(deltas).map(|(w, d)| w * d).sum();
            let predicted = ((8 * last + sum) >> 3) as i8;
            let difference = i32::from(difference as i8);
            let sample = i32::from(predicted) - difference;
            out[i] = sample as u8;

            let error = difference << 3;
            errors[0] += error.abs();
            let pairs = errors[1..].as_chunks_mut().0;
            for ([less, more], delta) in pairs.iter_mut().zip(deltas) {
                *less += (error - delta).abs();
                *more += (error + delta).abs();
            }
            let delta = i32::from((sample - last) as i8);
            last = sample;
            deltas = [delta, delta - deltas[0], deltas[1]];

            if count % 32 == 0 {
                adjust(&mut weights, &mut errors);
            }
        }
    }
}

/// Change the weight that would have made the largest difference. `errors` holds
/// the sum of errors as it is, and with each weight one less or one more.
pub(super) fn adjust(weights: &mut [i32], errors: &mut [i32]) {
    let mut best = 0;
    for (i, &error) in errors.iter().enumerate() {
        if error < errors[best] {
            best = i;
        }
    }
    errors.fill(0);
    let Some(best) = best.checked_sub(1) else {
        return;
    };
    if let Some(weight) = weights.get_mut(best / 2) {
        if best % 2 == 0 {
            if *weight >= -16 {
                *weight -= 1;
            }
        } else if *weight < 16 {
            *weight += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(filter: Filter, data: &[u8], position: u64) -> Vec<u8> {
        let mut data = data.to_vec();
        let len = data.len();
        filter
            .apply(&mut data, position, &mut Workspace::default())
            .unwrap();
        assert_eq!(data.len(), len);
        data
    }

    #[test]
    fn differences_of_channels() {
        // Channel 0: 10, 11, 13; channel 1: 200, 200.
        let packed = [246, 255, 254, 56, 0];
        let filter = Filter::Delta { channels: 2 };
        assert_eq!(apply(filter, &packed, 0), [10, 200, 11, 200, 13]);
        for channels in [0, 1, 7, 32, 1 << 40] {
            apply(Filter::Delta { channels }, &packed, 0);
            apply(Filter::Audio { channels }, &packed, 0);
        }
    }

    #[test]
    fn calls_become_relative() {
        let filter = |jumps, wraps| Filter::X86 { jumps, wraps };
        let code = [0x90, 0xe8, 0, 2, 0, 0, 0xe9, 0, 2, 0, 0, 0xe8, 1, 0, 0];
        let mut expected = code;
        expected[2..6].copy_from_slice(&(0x200i32 - 0x102).to_le_bytes());
        assert_eq!(apply(filter(false, false), &code, 0x100), expected);
        expected[7..11].copy_from_slice(&(0x200i32 - 0x107).to_le_bytes());
        assert_eq!(apply(filter(true, false), &code, 0x100), expected);
        // Only RAR 5 forgets about the upper bits of the position.
        assert_eq!(apply(filter(true, true), &code, 0x500_0100), expected);
        assert_ne!(apply(filter(true, false), &code, 0x500_0100), expected);
    }

    #[test]
    fn arm_branches_become_relative() {
        let code = [
            0x10, 0, 0, 0xeb, 0x10, 0, 0, 0xea, 0x10, 0, 0, 0xeb, 1, 2, 3,
        ];
        let expected = [
            0x0c, 0, 0, 0xeb, 0x10, 0, 0, 0xea, 0x0a, 0, 0, 0xeb, 1, 2, 3,
        ];
        assert_eq!(apply(Filter::Arm, &code, 0x10), expected);
    }

    #[test]
    fn regions_of_any_size() {
        let data: Vec<u8> = (0..200u8).map(|i| i.wrapping_mul(167) | 0x10).collect();
        for len in 0..data.len() {
            apply(Filter::Itanium, &data[..len], u64::MAX - 5);
            apply(Filter::Arm, &data[..len], u64::MAX - 5);
            for (line, red) in [(0, 0), (5, 1), (300, 2), (usize::MAX, usize::MAX)] {
                apply(Filter::Rgb { line, red }, &data[..len], 0);
            }
        }
    }
}
