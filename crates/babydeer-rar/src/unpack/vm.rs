//! The virtual machine of RAR 3 and 4, for which archives can bring programs that
//! transform unpacked data.
//!
//! The machine has 256 KiB of memory, eight registers of 32 bits, three flags
//! and instructions like those of an x86 processor. A program finds the data at
//! address 0 and parameters at 0x3c000, where it also leaves the place of the
//! result:
//!
//! | offset | size | content                                                   |
//! |--------|------|-----------------------------------------------------------|
//! | 0x00   | 28   | initial values of registers 0 to 6                        |
//! | 0x1c   | 4    | length of the data, later of the result                   |
//! | 0x20   | 4    | 0, later the address of the result                        |
//! | 0x24   | 8    | position of the data in the file                          |
//! | 0x2c   | 4    | how often this program has been run before                |
//! | 0x30   | 4    | how much of what follows to keep for the next run         |
//! | 0x40   |      | parameters of this run or data kept from the last, then   |
//! |        |      | constants of the program                                  |
//!
//! Register 3 begins with the address 0x3c000, register 4 with the length of the
//! data, 5 with the number of runs, 6 with the position and 7, the stack
//! pointer, with the size of the memory; a run can give others values for
//! registers 0 to 6.
//!
//! **Code** is a string of bits. After a byte that is the exclusive or of all
//! others comes a bit that tells whether there are constants, then their length
//! less one (as a [number](Bits::number)) and the constants, then instructions
//! until the end. An instruction consists of
//!
//! * its number: 4 bits for the first 8, otherwise a set bit and 5 more bits for
//!   the number less 8,
//! * for some of them a bit that is set if they work on bytes,
//! * up to two operands: `1` and 3 bits for a register; `00` and a number (or 8
//!   bits, if the instruction works on bytes) for the number itself; `010` and 3
//!   bits for the memory a register points to; `0110`, 3 bits and a number for the
//!   memory at the sum of a register and the number; `0111` and a number for the
//!   memory at that address.
//!
//! Nearly all archives use one of six programs by RARLAB, for which there are
//! [faster replacements](super::filters).
//!
//! This is a port of the virtual machine of rardecode
//! (<https://github.com/nwaples/rardecode>, Copyright (c) 2015 Nicholas Waples,
//! BSD-2-Clause).

use babydeer_core::{Error, Result};

const MEMORY: usize = 0x40000;
const MASK: u32 = MEMORY as u32 - 1;
const PARAMETERS: usize = 0x3c000;
const PARAMETERS_SIZE: usize = 0x2000;
const FIXED_PARAMETERS: usize = 0x40;
/// Most data a program can get from its caller or keep for the next run.
pub(super) const MAX_EXTRA: usize = PARAMETERS_SIZE - FIXED_PARAMETERS;

const CARRY: u32 = 1;
const ZERO: u32 = 2;
const SIGN: u32 = 1 << 31;

/// A string of bits, the highest bit of a byte first.
pub(super) struct Bits<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> Bits<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Bits { data, position: 0 }
    }

    /// Up to 32 bits, or `None` if there are not so many left.
    pub fn bits(&mut self, count: usize) -> Option<u32> {
        let end = self.position + count;
        if end > self.data.len() * 8 {
            return None;
        }
        let first = self.position / 8;
        let bytes = self.data.get(first..end.div_ceil(8))?;
        let word = bytes.iter().fold(0u64, |word, b| word << 8 | u64::from(*b));
        let unused = end.next_multiple_of(8) - end;
        self.position = end;
        Some((word >> unused & ((1 << count) - 1)) as u32)
    }

    /// A number in a form that is short for small ones: `00` and 4 bits, `10` and
    /// 16 bits, `11` and 32 bits, or `01` and 8 bits, whose upper half is not
    /// zero; if it is, 8 more bits follow, of which the last 8 are the lowest of
    /// a small negative number.
    pub fn number(&mut self) -> Option<u32> {
        match self.bits(2)? {
            0 => self.bits(4),
            1 => match self.bits(4)? {
                0 => Some(self.bits(8)? | 0xffff_ff00),
                high => Some(high << 4 | self.bits(4)?),
            },
            2 => self.bits(16),
            _ => self.bits(32),
        }
    }

    pub fn bytes(&mut self, count: usize) -> Option<Vec<u8>> {
        // Do not trust the count before looking at what is there.
        if self.position.checked_add(count.checked_mul(8)?)? > self.data.len() * 8 {
            return None;
        }
        (0..count).map(|_| Some(self.bits(8)? as u8)).collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Mov,
    Cmp,
    Add,
    Sub,
    Jz,
    Jnz,
    Inc,
    Dec,
    Jmp,
    Xor,
    And,
    Or,
    Test,
    Js,
    Jns,
    Jb,
    Jbe,
    Ja,
    Jae,
    Push,
    Pop,
    Call,
    Ret,
    Not,
    Shl,
    Shr,
    Sar,
    Neg,
    Pusha,
    Popa,
    Pushf,
    Popf,
    Movzx,
    Movsx,
    Xchg,
    Mul,
    Div,
    Adc,
    Sbb,
    Print,
}

impl Op {
    /// In the order of their numbers.
    const ALL: [Op; 40] = [
        Op::Mov,
        Op::Cmp,
        Op::Add,
        Op::Sub,
        Op::Jz,
        Op::Jnz,
        Op::Inc,
        Op::Dec,
        Op::Jmp,
        Op::Xor,
        Op::And,
        Op::Or,
        Op::Test,
        Op::Js,
        Op::Jns,
        Op::Jb,
        Op::Jbe,
        Op::Ja,
        Op::Jae,
        Op::Push,
        Op::Pop,
        Op::Call,
        Op::Ret,
        Op::Not,
        Op::Shl,
        Op::Shr,
        Op::Sar,
        Op::Neg,
        Op::Pusha,
        Op::Popa,
        Op::Pushf,
        Op::Popf,
        Op::Movzx,
        Op::Movsx,
        Op::Xchg,
        Op::Mul,
        Op::Div,
        Op::Adc,
        Op::Sbb,
        Op::Print,
    ];

    fn is_jump(self) -> bool {
        matches!(
            self,
            Op::Jz
                | Op::Jnz
                | Op::Jmp
                | Op::Js
                | Op::Jns
                | Op::Jb
                | Op::Jbe
                | Op::Ja
                | Op::Jae
                | Op::Call
        )
    }

    fn operands(self) -> usize {
        match self {
            Op::Ret | Op::Pusha | Op::Popa | Op::Pushf | Op::Popf | Op::Print => 0,
            Op::Inc | Op::Dec | Op::Not | Op::Neg | Op::Push | Op::Pop => 1,
            _ if self.is_jump() => 1,
            _ => 2,
        }
    }

    /// Whether there is a variant that works on bytes.
    fn has_byte_mode(self) -> bool {
        !self.is_jump()
            && self.operands() > 0
            && !matches!(self, Op::Push | Op::Pop | Op::Movzx | Op::Movsx)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Operand {
    Number(u32),
    Register(usize),
    /// Memory at the sum of a register and a number.
    Memory(usize, u32),
    Address(u32),
}

#[derive(Debug, Clone, Copy)]
struct Instruction {
    op: Op,
    bytes: bool,
    a: Operand,
    b: Operand,
}

fn read_operand(code: &mut Bits<'_>, bytes: bool) -> Option<Operand> {
    if code.bits(1)? == 1 {
        return Some(Operand::Register(code.bits(3)? as usize));
    }
    if code.bits(1)? == 0 {
        let number = if bytes { code.bits(8)? } else { code.number()? };
        return Some(Operand::Number(number));
    }
    if code.bits(1)? == 0 {
        return Some(Operand::Memory(code.bits(3)? as usize, 0));
    }
    if code.bits(1)? == 0 {
        let register = code.bits(3)? as usize;
        return Some(Operand::Memory(register, code.number()?));
    }
    Some(Operand::Address(code.number()? & MASK))
}

fn read_instruction(code: &mut Bits<'_>, position: usize) -> Option<Instruction> {
    let number = match code.bits(4)? {
        short @ 0..8 => short,
        long => (long << 2 | code.bits(2)?) - 24,
    };
    let op = *Op::ALL.get(number as usize)?;
    let bytes = op.has_byte_mode() && code.bits(1)? == 1;
    let unused = Operand::Number(0);
    let mut a = match op.operands() {
        0 => unused,
        _ => read_operand(code, bytes)?,
    };
    let b = match op.operands() {
        2 => read_operand(code, bytes)?,
        _ => unused,
    };
    if op.is_jump()
        && let Operand::Number(target) = &mut a
    {
        // Large numbers are absolute, small ones relative.
        *target = match *target {
            256.. => *target - 256,
            distance => {
                let distance = match distance {
                    136.. => distance.wrapping_sub(264),
                    16.. => distance - 8,
                    8.. => distance.wrapping_sub(16),
                    _ => distance,
                };
                distance.wrapping_add(position as u32)
            }
        };
    }
    Some(Instruction { op, bytes, a, b })
}

/// What a program is given for one run.
#[derive(Debug, Default)]
pub(crate) struct Arguments {
    pub registers: [Option<u32>; 7],
    pub extra: Vec<u8>,
}

#[derive(Debug)]
pub(crate) struct Program {
    instructions: Vec<Instruction>,
    constants: Vec<u8>,
    /// What the last run wanted to keep.
    kept: Vec<u8>,
    runs: u32,
}

impl Program {
    /// `code` still has its check byte.
    pub fn new(code: &[u8]) -> Result<Self> {
        let invalid = || Error::corrupt("the packed data contains an invalid program");
        let mut code = Bits::new(code.get(1..).unwrap_or_default());
        let mut constants = Vec::new();
        if code.bits(1).ok_or_else(invalid)? == 1 {
            let len = code.number().ok_or_else(invalid)? as usize;
            if len >= MAX_EXTRA {
                return Err(invalid());
            }
            constants = code.bytes(len + 1).ok_or_else(invalid)?;
        }
        let mut instructions = Vec::new();
        while let Some(instruction) = read_instruction(&mut code, instructions.len()) {
            instructions.push(instruction);
        }
        Ok(Program {
            instructions,
            constants,
            kept: Vec::new(),
            runs: 0,
        })
    }

    /// Transform `data`, which begins at `position` in the file. `steps` counts
    /// the instructions that were executed.
    pub fn run(
        &mut self,
        machine: &mut Machine,
        arguments: &Arguments,
        data: &mut Vec<u8>,
        position: u64,
        steps: &mut u64,
    ) -> Result<()> {
        if data.len() > PARAMETERS {
            return Err(Error::corrupt("a program has to work on too much data"));
        }
        machine.start(data, position, self.runs, arguments);
        *steps += Machine::START;
        let allowed = allowed_steps(position.saturating_add(data.len() as u64));
        let extra = if self.kept.is_empty() {
            &arguments.extra
        } else {
            &self.kept
        };
        let mut free = &mut machine.memory[PARAMETERS + FIXED_PARAMETERS..][..MAX_EXTRA];
        for source in [extra, &self.constants] {
            let n = source.len().min(free.len());
            free[..n].copy_from_slice(&source[..n]);
            free = &mut free[n..];
        }
        machine.execute(&self.instructions, steps, allowed);

        self.runs = self.runs.wrapping_add(1);
        let kept = (machine.word(PARAMETERS + 0x30) as usize).min(MAX_EXTRA);
        let start = PARAMETERS + FIXED_PARAMETERS;
        self.kept.clear();
        self.kept
            .extend_from_slice(&machine.memory[start..start + kept]);

        let len = (machine.word(PARAMETERS + 0x1c) & MASK) as usize;
        let start = (machine.word(PARAMETERS + 0x20) & MASK) as usize;
        data.clear();
        if start + len <= MEMORY {
            data.extend_from_slice(&machine.memory[start..start + len]);
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(crate) struct Machine {
    /// Slightly larger than the machine believes, so that the last addresses
    /// can be used for whole words.
    memory: Vec<u8>,
    registers: [u32; 8],
    flags: u32,
}

impl Machine {
    /// Programs that need more steps than this for one region do not end.
    const MAX_STEPS: u64 = 25_000_000;
    /// Setting up the memory takes as long as so many steps.
    const START: u64 = 1 << 14;

    pub fn new() -> Self {
        Machine {
            memory: vec![0; MEMORY + 4],
            registers: [0; 8],
            flags: 0,
        }
    }

    fn start(&mut self, data: &[u8], position: u64, runs: u32, arguments: &Arguments) {
        self.memory[..data.len()].copy_from_slice(data);
        self.memory[data.len()..].fill(0);
        self.flags = 0;
        let len = data.len() as u32;
        self.registers = [0, 0, 0, PARAMETERS as u32, len, runs, 0, 0];
        for (register, value) in self.registers.iter_mut().zip(arguments.registers) {
            *register = value.unwrap_or(*register);
        }
        for i in 0..7 {
            self.set_word(PARAMETERS + 4 * i, self.registers[i]);
        }
        self.set_word(PARAMETERS + 0x1c, len);
        self.set_word(PARAMETERS + 0x24, position as u32);
        self.set_word(PARAMETERS + 0x28, (position >> 32) as u32);
        self.set_word(PARAMETERS + 0x2c, runs);
        self.registers[6] = position as u32;
        self.registers[7] = MEMORY as u32;
    }

    /// The word at an address, which is at most `MASK`.
    fn word(&self, address: usize) -> u32 {
        let bytes = self.memory.get(address..).and_then(|m| m.first_chunk());
        bytes.map_or(0, |bytes| u32::from_le_bytes(*bytes))
    }

    fn set_word(&mut self, address: usize, value: u32) {
        let bytes = self.memory.get_mut(address..);
        if let Some(bytes) = bytes.and_then(|m| m.first_chunk_mut()) {
            *bytes = value.to_le_bytes();
        }
    }

    fn address(&self, register: usize, offset: u32) -> usize {
        (self.registers[register % 8].wrapping_add(offset) & MASK) as usize
    }

    fn get(&self, operand: Operand, bytes: bool) -> u32 {
        let value = match operand {
            Operand::Number(number) => return number,
            Operand::Register(register) => self.registers[register % 8],
            Operand::Memory(register, offset) => self.word(self.address(register, offset)),
            Operand::Address(address) => self.word(address as usize),
        };
        if bytes { value & 0xff } else { value }
    }

    fn set(&mut self, operand: Operand, bytes: bool, value: u32) {
        let address = match operand {
            Operand::Number(_) => return,
            Operand::Register(register) => {
                let register = &mut self.registers[register % 8];
                *register = if bytes {
                    *register & !0xff | value & 0xff
                } else {
                    value
                };
                return;
            }
            Operand::Memory(register, offset) => self.address(register, offset),
            Operand::Address(address) => address as usize,
        };
        if bytes {
            self.memory[address] = value as u8;
        } else {
            self.set_word(address, value);
        }
    }

    fn push(&mut self, value: u32) {
        self.registers[7] = self.registers[7].wrapping_sub(4);
        self.set_word(self.address(7, 0), value);
    }

    fn pop(&mut self) -> u32 {
        let value = self.word(self.address(7, 0));
        self.registers[7] = self.registers[7].wrapping_add(4);
        value
    }

    /// Store a result and set the flags for it.
    fn finish(&mut self, i: Instruction, value: u32, carry: bool) {
        self.set(i.a, i.bytes, value);
        self.compare(value, carry);
    }

    fn compare(&mut self, value: u32, carry: bool) {
        self.flags = match value {
            0 => ZERO,
            _ => value & SIGN,
        };
        if carry {
            self.flags |= CARRY;
        }
    }

    fn execute(&mut self, program: &[Instruction], steps: &mut u64, allowed: u64) {
        let mut next = 0u32;
        // One more than allowed, so that it is noticed afterwards.
        let end = (*steps + Self::MAX_STEPS).min(allowed.saturating_add(1));
        while *steps < end {
            let Some(&i) = program.get(next as usize) else {
                return;
            };
            *steps += 1;
            next = match self.step(i, next.wrapping_add(1)) {
                Some(next) => next,
                None => return,
            };
        }
    }

    /// Execute one instruction. Returns the number of the next one, usually
    /// `next`, or `None` at the end of the program.
    fn step(&mut self, i: Instruction, next: u32) -> Option<u32> {
        let has = |flags: u32| self.flags & flags != 0;
        let jumps = match i.op {
            Op::Jmp | Op::Call => true,
            Op::Jz => has(ZERO),
            Op::Jnz => !has(ZERO),
            Op::Js => has(SIGN),
            Op::Jns => !has(SIGN),
            Op::Jb => has(CARRY),
            Op::Jbe => has(CARRY | ZERO),
            Op::Ja => !has(CARRY | ZERO),
            Op::Jae => !has(CARRY),
            _ => false,
        };
        if jumps {
            if i.op == Op::Call {
                self.push(next);
            }
            return Some(self.get(i.a, false));
        }
        if i.op.is_jump() {
            return Some(next);
        }
        let a = self.get(i.a, i.bytes);
        let b = self.get(i.b, i.bytes);
        let mask = if i.bytes { 0xff } else { u32::MAX };
        let borrow = self.flags & CARRY;
        match i.op {
            Op::Mov => self.set(i.a, i.bytes, b),
            Op::Cmp | Op::Sub => {
                let result = a.wrapping_sub(b);
                if i.op == Op::Sub {
                    self.set(i.a, i.bytes, result);
                }
                self.compare(result, result > a);
            }
            Op::Add => {
                let result = a.wrapping_add(b) & mask;
                self.finish(i, result, result < a);
                if i.bytes && result & 0x80 != 0 {
                    self.flags |= SIGN;
                }
            }
            Op::Adc => {
                let result = a.wrapping_add(b).wrapping_add(borrow) & mask;
                self.finish(i, result, result < a || result == a && borrow != 0);
            }
            Op::Sbb => {
                let result = a.wrapping_sub(b).wrapping_sub(borrow) & mask;
                self.finish(i, result, result > a || result == a && borrow != 0);
            }
            Op::Inc => self.finish(i, a.wrapping_add(1) & mask, false),
            Op::Dec => self.finish(i, a.wrapping_sub(1), false),
            Op::Xor => self.finish(i, a ^ b, false),
            Op::And => self.finish(i, a & b, false),
            Op::Or => self.finish(i, a | b, false),
            Op::Test => self.compare(a & b, false),
            Op::Not => self.set(i.a, i.bytes, !a),
            Op::Neg => self.finish(i, a.wrapping_neg(), a != 0),
            Op::Shl => {
                let shift = |by: u32| a.checked_shl(by).unwrap_or(0);
                self.finish(i, shift(b), shift(b.wrapping_sub(1)) & SIGN != 0);
            }
            Op::Shr => {
                let shift = |by: u32| a.checked_shr(by).unwrap_or(0);
                self.finish(i, shift(b), shift(b.wrapping_sub(1)) & 1 != 0);
            }
            Op::Sar => {
                let result = (a as i32 >> b.min(31)) as u32;
                let last = a.checked_shr(b.wrapping_sub(1)).unwrap_or(0);
                self.finish(i, result, last & 1 != 0);
            }
            Op::Mul => self.set(i.a, i.bytes, a.wrapping_mul(b)),
            Op::Div => {
                if let Some(result) = a.checked_div(b) {
                    self.set(i.a, i.bytes, result);
                }
            }
            Op::Xchg => {
                self.set(i.a, i.bytes, b);
                self.set(i.b, i.bytes, a);
            }
            Op::Movzx => {
                let value = self.get(i.b, true);
                self.set(i.a, false, value);
            }
            Op::Movsx => {
                let value = self.get(i.b, true) as i8;
                self.set(i.a, false, i32::from(value) as u32);
            }
            Op::Push => {
                self.registers[7] = self.registers[7].wrapping_sub(4);
                let value = self.get(i.a, false);
                self.set_word(self.address(7, 0), value);
            }
            Op::Pop => {
                let value = self.word(self.address(7, 0));
                self.set(i.a, false, value);
                self.registers[7] = self.registers[7].wrapping_add(4);
            }
            Op::Pusha => {
                let mut place = self.registers[7];
                for register in self.registers {
                    place = place.wrapping_sub(4) & MASK;
                    self.set_word(place as usize, register);
                }
                self.registers[7] = place;
            }
            Op::Popa => {
                let mut place = self.registers[7] & MASK;
                for register in (0..8).rev() {
                    self.registers[register] = self.word(place as usize);
                    place = place.wrapping_add(4) & MASK;
                }
            }
            Op::Pushf => self.push(self.flags),
            Op::Popf => self.flags = self.pop(),
            Op::Ret => {
                // The main program has no caller.
                if self.registers[7] as usize >= MEMORY {
                    return None;
                }
                return Some(self.pop());
            }
            Op::Print => {}
            _ => {}
        }
        Some(next)
    }
}

/// How many steps are plausible for so much unpacked data of a file. There can be
/// many files that are tiny, so there is not much to spare for each.
fn allowed_steps(unpacked: u64) -> u64 {
    const ALWAYS: u64 = 1 << 20;
    const PER_BYTE: u64 = 1 << 9;
    unpacked.saturating_mul(PER_BYTE).saturating_add(ALWAYS)
}

/// Programs that keep a computer busy for much longer than the size of the
/// file suggests.
pub(super) fn check_steps(steps: u64, unpacked: u64) -> Result<()> {
    if steps <= allowed_steps(unpacked) {
        return Ok(());
    }
    Err(Error::corrupt(
        "the programs in the packed data take too long",
    ))
}
