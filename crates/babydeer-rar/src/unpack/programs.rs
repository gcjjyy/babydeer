//! Filter records of RAR 3 and 4.
//!
//! Between the compressed data there are records that ask for a region of the
//! output to be transformed by a program for the [virtual machine](super::vm).
//! A record starts with a byte of flags, everything else is a string of bits
//! with [numbers](Bits::number) in it:
//!
//! 1. With flag 0x80 the program: 0 to forget all programs and define the first
//!    one anew, otherwise `n + 1` for program `n`. If there is no such program
//!    yet, its code follows below. Without the flag it is the last one used.
//! 2. Where the region begins, counted from the present end of the output, or
//!    from 258 bytes later with flag 0x40.
//! 3. With flag 0x20 the length of the region, otherwise it is as long as the
//!    last one for this program.
//! 4. With flag 0x10 seven bits, the lowest one for register 0, that tell which
//!    registers are given a value, and the values.
//! 5. For a new program the length of the code and the code.
//! 6. With flag 0x08 the length of additional parameters, and these.
//!
//! The programs that RAR itself uses are recognised by length and CRC-32 and
//! replaced by functions, all others are interpreted.
//!
//! This follows rardecode (<https://github.com/nwaples/rardecode>, Copyright (c)
//! 2015 Nicholas Waples, BSD-2-Clause).

use std::sync::{Arc, Mutex};

use babydeer_core::{Error, Result};

use super::{
    filters::Filter,
    output::Output,
    vm::{Arguments, Bits, MAX_EXTRA, Program},
};

/// The programs a solid archive has defined so far.
#[derive(Default)]
pub(crate) struct Programs {
    known: Vec<Known>,
    /// The one used last.
    current: usize,
    /// Bytes of code that had to be translated, even if it is forgotten by now.
    translated: usize,
}

struct Known {
    kind: Kind,
    /// Length of the last region.
    len: usize,
}

#[derive(Clone)]
enum Kind {
    Delta,
    Calls,
    CallsAndJumps,
    Itanium,
    Rgb,
    Audio,
    Other(Arc<Mutex<Program>>),
}

impl Programs {
    const MAX_PROGRAMS: usize = 1024;
    const MAX_CODE: usize = 1 << 16;
    /// For all programs of a solid chain. They take up fifty times as much memory
    /// as their code.
    const MAX_TRANSLATED: usize = 1 << 20;

    /// Take over a filter record.
    pub fn add(&mut self, record: &[u8], output: &mut Output) -> Result<()> {
        let invalid = || Error::corrupt("the packed data contains an invalid filter");
        let (&flags, data) = record.split_first().ok_or_else(invalid)?;
        let mut bits = Bits::new(data);
        if flags & 0x80 != 0 {
            match bits.number().ok_or_else(invalid)? {
                0 => {
                    self.known.clear();
                    self.current = 0;
                }
                n => self.current = n as usize - 1,
            }
            if self.current > self.known.len() || self.current >= Self::MAX_PROGRAMS {
                return Err(invalid());
            }
        }
        let mut offset = u64::from(bits.number().ok_or_else(invalid)?);
        if flags & 0x40 != 0 {
            offset += 258;
        }
        let known = self.known.get(self.current);
        let mut len = known.map_or(0, |known| known.len);
        if flags & 0x20 != 0 {
            len = bits.number().ok_or_else(invalid)? as usize;
        }
        let mut arguments = Arguments::default();
        if flags & 0x10 != 0 {
            let given = bits.bits(7).ok_or_else(invalid)?;
            for (i, register) in arguments.registers.iter_mut().enumerate() {
                if given >> i & 1 != 0 {
                    *register = Some(bits.number().ok_or_else(invalid)?);
                }
            }
        }
        let kind = match known {
            Some(known) => known.kind.clone(),
            None => {
                let size = bits.number().ok_or_else(invalid)? as usize;
                if !(1..=Self::MAX_CODE).contains(&size) {
                    return Err(invalid());
                }
                let code = bits.bytes(size).ok_or_else(invalid)?;
                let kind = Kind::of(&code)?;
                if let Kind::Other(_) = kind {
                    self.translated += size;
                    if self.translated > Self::MAX_TRANSLATED {
                        return Err(Error::corrupt(
                            "the programs in the packed data are too large",
                        ));
                    }
                }
                kind
            }
        };
        if flags & 0x08 != 0 {
            let size = bits.number().ok_or_else(invalid)? as usize;
            if size > MAX_EXTRA {
                return Err(invalid());
            }
            arguments.extra = bits.bytes(size).ok_or_else(invalid)?;
        }

        let filter = kind.filter(arguments);
        let known = Known { kind, len };
        match self.known.get_mut(self.current) {
            Some(place) => *place = known,
            None => self.known.push(known),
        }
        output.filter(offset, len, filter)
    }
}

impl Kind {
    fn of(code: &[u8]) -> Result<Self> {
        let sum = code.iter().fold(0, |sum, byte| sum ^ byte);
        if sum != 0 {
            return Err(Error::corrupt("a program in the packed data is damaged"));
        }
        Ok(match (code.len(), crc32fast::hash(code)) {
            (29, 0x0e06_077d) => Kind::Delta,
            (53, 0xad57_6887) => Kind::Calls,
            (57, 0x3cd7_e57e) => Kind::CallsAndJumps,
            (120, 0x3769_893f) => Kind::Itanium,
            (149, 0x1c2c_5dc8) => Kind::Rgb,
            (216, 0xbc85_e701) => Kind::Audio,
            _ => Kind::Other(Arc::new(Mutex::new(Program::new(code)?))),
        })
    }

    fn filter(&self, arguments: Arguments) -> Filter {
        let register = |i: usize| arguments.registers[i].unwrap_or(0);
        match self {
            Kind::Delta => Filter::Delta {
                channels: register(0) as usize,
            },
            Kind::Calls => Filter::X86 {
                jumps: false,
                wraps: false,
            },
            Kind::CallsAndJumps => Filter::X86 {
                jumps: true,
                wraps: false,
            },
            Kind::Itanium => Filter::Itanium,
            Kind::Rgb => Filter::Rgb {
                line: register(0).wrapping_sub(3) as usize,
                red: register(1) as usize,
            },
            Kind::Audio => Filter::Audio {
                channels: register(0) as usize,
            },
            Kind::Other(program) => Filter::Program(Arc::clone(program), Box::new(arguments)),
        }
    }
}
