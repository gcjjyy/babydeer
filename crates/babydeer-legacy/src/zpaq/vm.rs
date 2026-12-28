//! ZPAQL, the byte code carried by ZPAQ blocks.
//!
//! One program (HCOMP) computes the contexts of the model, another (PCOMP) turns
//! decoded bytes back into the original data. Both run on a machine with four 32
//! bit registers A-D, a condition flag, 256 further registers R, an array H of
//! 32 bit words and an array M of bytes. The sizes of H and M are powers of two
//! and indexes wrap around, so no access can fail. The program is started once
//! per byte with the byte in A; everything else keeps its value between runs.
//!
//! The opcodes are described in section 4 of the ZPAQ specification
//! (<https://mattmahoney.net/dc/zpaq206.pdf>); this interpreter follows the one
//! in libzpaq by Matt Mahoney (public domain, <https://mattmahoney.net/zpaq/>).
//!
//! Programs come from the archive. They cannot do anything but compute, yet they
//! may run forever, so loops use up a [`Budget`].

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use babydeer_core::{Ctx, Error, Result};

/// Work a program may do on top of what its input and output justify.
const FREE_WORK: u64 = 1 << 24;
/// Work allowed for every byte read or written. Real programs need a few dozen
/// instructions, elaborate models some hundred.
const WORK_PER_BYTE: u64 = 4096;
/// Programs may prepare tables, so this much of their memory counts like a byte
/// of input.
const MEMORY_PER_BYTE: u64 = 1024;
/// How often to look for cancellation.
const SLICE: i64 = 1 << 22;

/// Limits the running time of the programs of a block.
#[derive(Debug)]
pub struct Budget {
    ctx: Ctx,
    stop: Option<Arc<AtomicBool>>,
    /// Left until the next look at the total.
    slice: i64,
    used: u64,
    bytes: u64,
}

impl Budget {
    /// `memory` is what the programs have asked for. `stop` ends the work like a
    /// cancellation once it is set.
    pub fn new(ctx: &Ctx, memory: u64, stop: Option<Arc<AtomicBool>>) -> Self {
        Budget {
            ctx: ctx.clone(),
            stop,
            slice: SLICE,
            used: 0,
            bytes: memory / MEMORY_PER_BYTE,
        }
    }

    /// Allow more work because this many bytes went in or came out.
    pub fn earn(&mut self, bytes: u64) {
        self.bytes += bytes;
    }

    pub fn check_cancelled(&self) -> Result<()> {
        if let Some(stop) = &self.stop
            && stop.load(Ordering::Relaxed)
        {
            return Err(Error::cancelled());
        }
        self.ctx.check_cancelled()
    }

    #[cold]
    fn next_slice(&mut self) -> Result<()> {
        self.check_cancelled()?;
        self.used += (SLICE - self.slice) as u64;
        self.slice = SLICE;
        if self.used > FREE_WORK + self.bytes.saturating_mul(WORK_PER_BYTE) {
            return Err(Error::corrupt("a ZPAQL program does not come to an end"));
        }
        Ok(())
    }
}

/// Why a program returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// It is done with its input.
    Halted,
    /// The output is full; it has to be resumed.
    Paused,
}

/// An instruction, prepared so that running it needs no decoding.
#[derive(Debug, Clone, Copy)]
struct Op {
    code: u8,
    /// The operand of two byte instructions.
    n: u8,
    /// Offset of the following instruction.
    next: u16,
    /// Where a jump leads to.
    target: u16,
}

const LONG_JUMP: u8 = 255;
const JUMP_IF: u8 = 39;
const JUMP_UNLESS: u8 = 47;
const JUMP: u8 = 63;

pub struct Machine {
    /// The instruction starting at each byte, because jumps can lead anywhere.
    ops: Vec<Op>,
    m: Vec<u8>,
    h: Vec<u32>,
    r: Box<[u32; 256]>,
    a: u32,
    b: u32,
    c: u32,
    d: u32,
    flag: bool,
    pc: usize,
}

impl std::fmt::Debug for Machine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Machine")
            .field("program", &self.ops.len())
            .field("m", &self.m.len())
            .field("h", &self.h.len())
            .finish_non_exhaustive()
    }
}

/// Bytes needed for arrays of 2^`h_bits` words and 2^`m_bits` bytes.
pub fn memory(h_bits: u8, m_bits: u8) -> u64 {
    let size = |bits: u8| 1u64.checked_shl(bits.into()).unwrap_or(u64::MAX);
    size(h_bits).saturating_mul(4).saturating_add(size(m_bits))
}

impl Machine {
    /// The caller has checked that the memory may be used.
    pub fn new(program: &[u8], h_bits: u8, m_bits: u8) -> Result<Self> {
        let size = |bits: u8| {
            // The format allows 32, which does not fit into 32 bit systems.
            1usize
                .checked_shl(bits.into())
                .filter(|_| bits <= 32)
                .ok_or_else(|| Error::corrupt("a ZPAQL program asks for too much memory"))
        };
        Ok(Machine {
            ops: decode(program),
            m: vec![0; size(m_bits)?],
            h: vec![0; size(h_bits)?],
            r: Box::new([0; 256]),
            a: 0,
            b: 0,
            c: 0,
            d: 0,
            flag: false,
            pc: 0,
        })
    }

    /// The word H\[`index`\].
    pub fn h(&self, index: usize) -> u32 {
        self.h[index & (self.h.len() - 1)]
    }

    /// Start the program with `input` in A.
    pub fn start(&mut self, input: u32) {
        self.a = input;
        self.pc = 0;
    }

    /// Run until the program halts or `out` holds `limit` bytes.
    pub fn run(&mut self, out: &mut Vec<u8>, limit: usize, budget: &mut Budget) -> Result<Stop> {
        let Machine { ops, m, h, r, .. } = self;
        let (m_mask, h_mask) = (m.len() - 1, h.len() - 1);
        let (mut a, mut b, mut c, mut d) = (self.a, self.b, self.c, self.d);
        let mut flag = self.flag;
        let mut pc = self.pc;
        let start = pc;

        let stop = loop {
            // Running off the end is an error like any other undefined opcode.
            let Some(&op) = ops.get(pc) else {
                return Err(bad_program());
            };
            let n = op.n;

            macro_rules! m {
                ($i:expr) => {
                    m[$i as usize & m_mask]
                };
            }
            macro_rules! h {
                ($i:expr) => {
                    h[$i as usize & h_mask]
                };
            }
            macro_rules! jump {
                ($condition:expr) => {
                    if $condition {
                        let target = usize::from(op.target);
                        // Steps forward are counted at the end of the program.
                        if target <= pc {
                            budget.slice -= (pc - target) as i64 + 1;
                            if budget.slice < 0 {
                                budget.next_slice()?;
                            }
                        }
                        pc = target;
                        continue;
                    }
                };
            }
            // The low byte of A is exchanged with memory, the others stay.
            macro_rules! swap_byte {
                ($i:expr) => {{
                    let byte = m!($i);
                    m!($i) = a as u8;
                    a = a & !0xff | u32::from(byte);
                }};
            }
            // Eight consecutive opcodes differ only in their right-hand side.
            macro_rules! dispatch {
                (
                    $( $code:literal => $action:expr, )*
                    with_operand |$x:ident| {
                        $( $oa:literal $ob:literal $oc:literal $od:literal
                           $omb:literal $omc:literal $ohd:literal $on:literal
                           => $operation:expr, )*
                    }
                ) => {
                    match op.code {
                        $( $code => $action, )*
                        $(
                            $oa => { let $x = a; $operation }
                            $ob => { let $x = b; $operation }
                            $oc => { let $x = c; $operation }
                            $od => { let $x = d; $operation }
                            $omb => { let $x = u32::from(m!(b)); $operation }
                            $omc => { let $x = u32::from(m!(c)); $operation }
                            $ohd => { let $x = h!(d); $operation }
                            $on => { let $x = u32::from(n); $operation }
                        )*
                        _ => return Err(bad_program()),
                    }
                };
            }

            dispatch! {
                1 => a = a.wrapping_add(1),
                2 => a = a.wrapping_sub(1),
                3 => a = !a,
                4 => a = 0,
                7 => a = r[usize::from(n)],
                8 => std::mem::swap(&mut a, &mut b),
                9 => b = b.wrapping_add(1),
                10 => b = b.wrapping_sub(1),
                11 => b = !b,
                12 => b = 0,
                15 => b = r[usize::from(n)],
                16 => std::mem::swap(&mut a, &mut c),
                17 => c = c.wrapping_add(1),
                18 => c = c.wrapping_sub(1),
                19 => c = !c,
                20 => c = 0,
                23 => c = r[usize::from(n)],
                24 => std::mem::swap(&mut a, &mut d),
                25 => d = d.wrapping_add(1),
                26 => d = d.wrapping_sub(1),
                27 => d = !d,
                28 => d = 0,
                31 => d = r[usize::from(n)],
                32 => swap_byte!(b),
                33 => m!(b) = m!(b).wrapping_add(1),
                34 => m!(b) = m!(b).wrapping_sub(1),
                35 => m!(b) = !m!(b),
                36 => m!(b) = 0,
                39 => jump!(flag),
                40 => swap_byte!(c),
                41 => m!(c) = m!(c).wrapping_add(1),
                42 => m!(c) = m!(c).wrapping_sub(1),
                43 => m!(c) = !m!(c),
                44 => m!(c) = 0,
                47 => jump!(!flag),
                48 => std::mem::swap(&mut a, &mut h!(d)),
                49 => h!(d) = h!(d).wrapping_add(1),
                50 => h!(d) = h!(d).wrapping_sub(1),
                51 => h!(d) = !h!(d),
                52 => h!(d) = 0,
                55 => r[usize::from(n)] = a,
                56 => break Stop::Halted,
                57 => {
                    out.push(a as u8);
                    if out.len() >= limit {
                        pc = usize::from(op.next);
                        break Stop::Paused;
                    }
                },
                59 => a = hash(a, u32::from(m!(b))),
                60 => h!(d) = hash(h!(d), a),
                63 => jump!(true),
                255 => jump!(true),
                with_operand |x| {
                    64 65 66 67 68 69 70 71 => a = x,
                    72 73 74 75 76 77 78 79 => b = x,
                    80 81 82 83 84 85 86 87 => c = x,
                    88 89 90 91 92 93 94 95 => d = x,
                    96 97 98 99 100 101 102 103 => m!(b) = x as u8,
                    104 105 106 107 108 109 110 111 => m!(c) = x as u8,
                    112 113 114 115 116 117 118 119 => h!(d) = x,
                    128 129 130 131 132 133 134 135 => a = a.wrapping_add(x),
                    136 137 138 139 140 141 142 143 => a = a.wrapping_sub(x),
                    144 145 146 147 148 149 150 151 => a = a.wrapping_mul(x),
                    152 153 154 155 156 157 158 159 => a = a.checked_div(x).unwrap_or(0),
                    160 161 162 163 164 165 166 167 => a = a.checked_rem(x).unwrap_or(0),
                    168 169 170 171 172 173 174 175 => a &= x,
                    176 177 178 179 180 181 182 183 => a &= !x,
                    184 185 186 187 188 189 190 191 => a |= x,
                    192 193 194 195 196 197 198 199 => a ^= x,
                    200 201 202 203 204 205 206 207 => a = a.wrapping_shl(x),
                    208 209 210 211 212 213 214 215 => a = a.wrapping_shr(x),
                    216 217 218 219 220 221 222 223 => flag = a == x,
                    224 225 226 227 228 229 230 231 => flag = a < x,
                    232 233 234 235 236 237 238 239 => flag = a > x,
                }
            }
            pc = usize::from(op.next);
        };
        budget.slice -= pc as i64 - start as i64;
        if budget.slice < 0 {
            budget.next_slice()?;
        }
        (self.a, self.b, self.c, self.d) = (a, b, c, d);
        self.flag = flag;
        self.pc = pc;
        Ok(stop)
    }
}

/// Combines a context with another byte or word.
fn hash(value: u32, x: u32) -> u32 {
    value.wrapping_add(x).wrapping_add(512).wrapping_mul(773)
}

fn bad_program() -> Error {
    Error::corrupt("a ZPAQL program does something undefined")
}

fn decode(program: &[u8]) -> Vec<Op> {
    // Programs have a 16 bit length, so the last offset is never used and can
    // stand for all places outside.
    let offset = |at: Option<usize>| at.and_then(|at| u16::try_from(at).ok()).unwrap_or(u16::MAX);
    let byte = |at: usize| program.get(at).copied().unwrap_or(0);
    (0..program.len().min(usize::from(u16::MAX)))
        .map(|at| {
            let code = byte(at);
            let n = byte(at + 1);
            let len = match code {
                LONG_JUMP => 3,
                _ if code & 7 == 7 => 2,
                _ => 1,
            };
            let target = match code {
                LONG_JUMP => Some(usize::from(u16::from_le_bytes([n, byte(at + 2)]))),
                JUMP_IF | JUMP_UNLESS | JUMP => {
                    (at + len).checked_add_signed(isize::from(n.cast_signed()))
                }
                _ => None,
            };
            Op {
                code,
                n,
                next: offset(Some(at + len)),
                target: offset(target),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use babydeer_core::{CancelToken, ErrorCode};

    use super::*;

    fn run_forever(ctx: &Ctx) -> ErrorCode {
        // A jump to itself.
        let mut machine = Machine::new(&[JUMP, 254, 0], 0, 0).unwrap();
        machine.start(0);
        let mut budget = Budget::new(ctx, 0, None);
        let result = machine.run(&mut Vec::new(), 1, &mut budget);
        result.unwrap_err().code()
    }

    #[test]
    fn endless_programs_are_stopped() {
        assert_eq!(run_forever(&Ctx::default()), ErrorCode::Corrupt);
        let token = CancelToken::new();
        let ctx = Ctx::builder().cancel(token.clone()).build();
        token.cancel();
        assert_eq!(run_forever(&ctx), ErrorCode::Cancelled);
    }

    #[test]
    fn long_programs_are_stopped() {
        // As many instructions as a program can have for every byte, but no jump.
        let mut program = vec![1; 60_000];
        program.extend([56, 0]);
        let mut machine = Machine::new(&program, 0, 0).unwrap();
        let mut budget = Budget::new(&Ctx::default(), 0, None);
        let result = (0..1000).try_for_each(|_| {
            budget.earn(1);
            machine.start(0);
            machine.run(&mut Vec::new(), 1, &mut budget).map(|_| ())
        });
        assert_eq!(result.unwrap_err().code(), ErrorCode::Corrupt);
    }

    #[test]
    fn programs_cannot_leave_their_memory() {
        let mut budget = Budget::new(&Ctx::default(), 0, None);
        let mut run = |program: &[u8]| {
            let mut machine = Machine::new(program, 1, 2).unwrap();
            machine.start(0x1234);
            let mut out = Vec::new();
            let result = machine.run(&mut out, 1, &mut budget);
            result.map(|stop| (stop, out, machine.h(5)))
        };
        // B = A, *B = A, D = A, *D = A, output *B
        let (stop, out, word) = run(&[72, 96, 25, 112, 68, 57, 56, 0]).unwrap();
        assert_eq!((stop, out), (Stop::Paused, vec![0x34]));
        assert_eq!(word, 0x1234);
        // Undefined, behind the end and before the start.
        for program in [&[0][..], &[1], &[JUMP, 100, 56], &[JUMP, 200, 56]] {
            assert_eq!(run(program).unwrap_err().code(), ErrorCode::Corrupt);
        }
    }
}
