//! The compression methods of the zpaq program and their ZPAQL programs.
//!
//! A ZPAQ block says itself how it is unpacked, so any method is possible. In
//! practice nearly all archives are made by zpaq, which combines a [`Transform`]
//! with an optional context model. The PCOMP programs undoing the transforms are
//! generated here. The writer puts them into its blocks, and the reader
//! recognises them in order to run compiled Rust code in their place.
//!
//! Ported from `makeConfig` and `compressBlock` in libzpaq by Matt Mahoney
//! (public domain, <https://mattmahoney.net/zpaq/>).

use std::{fmt::Write, sync::OnceLock};

use babydeer_core::Result;

use super::compile::{Compiled, compile};

/// What happens to the data of a block before it is modelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Transform {
    pub kind: Kind,
    /// Jump targets in x86 code were made absolute.
    pub e8e9: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    None,
    /// LZ77 with codes of variable length. The lowest `low_bits` bits of a
    /// distance are stored separately in blocks of more than 16 MiB.
    BitLz { low_bits: u8 },
    /// LZ77 with codes made of whole bytes and matches of at least `min` bytes.
    ByteLz { min: u8 },
    /// Burrows-Wheeler transform. There are two versions of the program.
    Bwt { small: bool },
}

/// Parameters of a block, in the notation of zpaq: `x4,1,4,0,3,24`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Method {
    /// The block has no programs at all, like `0` in the notation of zpaq.
    pub bare: bool,
    /// log2 of the block size in MiB.
    pub size: u8,
    pub transform: Transform,
    /// Shortest match.
    pub min_match: u8,
    /// log2 of the number of candidates looked at.
    pub search: u8,
    /// log2 of the size of the hash table, or 21 + `size` for a suffix array.
    pub table: u8,
    /// How many bytes ahead to look for a better match.
    pub look_ahead: u8,
    pub model: Model,
}

/// The context models of the fast and medium methods.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Model {
    #[default]
    None,
    /// `ci1`: orders 0 and 1, for BWT output.
    Order1,
    /// `c0,0,511i2`: the state of the LZ77 parser and one more byte.
    LzState,
}

/// Properties of the data that decide how a block is compressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Traits {
    /// 0 for random data to 255 for data that compresses extremely well.
    pub redundancy: u32,
    pub text: bool,
    pub x86: bool,
}

impl Default for Traits {
    /// What zpaq assumes about data it has not analysed.
    fn default() -> Self {
        Traits {
            redundancy: 128,
            text: false,
            x86: false,
        }
    }
}

impl Method {
    /// The parameters zpaq uses for `level` (0 to 3) and a block of `len` bytes.
    pub fn choose(level: u8, len: usize, traits: Traits) -> Self {
        // The block has to be a page smaller than a power of two.
        let bits = usize::BITS - (len + 4095).leading_zeros();
        let size = bits.saturating_sub(20) as u8;
        let hashed = 19 + size + u8::from(size <= 6);
        let sorted = 21 + size;
        let lz = |min_match, search, table| Method {
            size,
            transform: Transform {
                kind: Kind::BitLz {
                    low_bits: size.saturating_sub(4),
                },
                e8e9: traits.x86,
            },
            min_match,
            search,
            table,
            ..Method::default()
        };
        let stored = Method {
            size,
            ..Method::default()
        };
        let value = traits.redundancy * 4 + u32::from(traits.x86) * 2 + u32::from(traits.text);
        match level {
            0 => Method {
                bare: true,
                ..stored
            },
            1 => match value {
                0..40 => stored,
                40..80 => lz(4, 1, 15),
                80..128 => lz(4, 2, 16),
                128..256 => lz(4, 2, hashed),
                256..960 => lz(5, 3, hashed),
                _ => lz(6, 3, hashed),
            },
            2 => match value {
                0..32 => stored,
                32..64 => lz(4, 3, hashed),
                _ => Method {
                    look_ahead: 1,
                    ..lz(4, 7, sorted)
                },
            },
            _ => match value {
                0..20 => stored,
                20..48 => lz(4, 3, hashed),
                _ if value >= 640 || traits.text => Method {
                    transform: Transform {
                        kind: Kind::Bwt { small: size <= 4 },
                        e8e9: traits.x86,
                    },
                    model: Model::Order1,
                    ..stored
                },
                _ => Method {
                    transform: Transform {
                        kind: Kind::ByteLz { min: 12 },
                        e8e9: traits.x86,
                    },
                    model: Model::LzState,
                    ..lz(12, 7, sorted)
                },
            },
        }
    }

    /// The block header and the program undoing the transform.
    pub fn compile(&self) -> Result<Compiled> {
        if self.bare {
            return compile("comp 0 0 0 0 0 hcomp end");
        }
        let Method {
            size, transform, ..
        } = self;
        // Bits of context that fit into memory of the size of the block.
        let limit = size + 20;
        let (h, m) = match transform.kind {
            Kind::None => (0, 0),
            Kind::Bwt { .. } => (limit, limit),
            _ => (0, limit),
        };
        let mut hcomp = String::from("c-- *c=a a+= 255 d=a *d=c\n");
        if let Kind::ByteLz { .. } = transform.kind {
            // The model has to skip the program in front of the data.
            let _ = write!(
                hcomp,
                "(R1: bytes until the next code + 1, or 0 at the start; R2: the code)
                 a=r 1 a== 0 if
                   a= {}
                 else a== 1 if
                   a=*c r=a 2
                   a> 63 if a>>= 6 a++ a++
                   else a++ a++ endif
                 else
                   a--
                 endif endif
                 r=a 1\n",
                if transform.e8e9 { 168 } else { 111 }
            );
        }
        let components = match self.model {
            Model::None => "0".into(),
            Model::Order1 => {
                hcomp += "d= 0 *d=0
                    d= 0 b=c a=*d d++
                    hash *d=a\n";
                "2 0 icm 5 1 isse 11 0".into()
            }
            Model::LzState => {
                hcomp += "d= 0 *d=0 b=c
                    a=r 1 a> 1 if
                      a=r 2 a< 64 if
                        a=*b hashd
                      else
                        a>>= 6 hashd a=r 1 hashd
                      endif
                    else
                      a= 255 hashd a=r 2 hashd
                    endif
                    d= 0 b=c a=*d d++
                    hash b++ hash *d=a\n";
                format!("2 0 icm 11 1 isse {} 0", limit.min(29) - 6)
            }
        };
        let pcomp = postprocessor(*transform);
        compile(&format!(
            "comp 9 16 {h} {m} {components} hcomp {hcomp} halt {pcomp}"
        ))
    }
}

/// Undoes the E8E9 filter in M\[B..D\] and writes the result. The filter adds
/// the position to the 24 bit operand of CALL and JMP if the byte behind it is
/// 00 or FF.
const E8E9: &str = "
    do
      a=b a==d ifnot
        a+= 4 a<d if
          a=*b a&= 254 a== 232 if
            c=b b++ b++ b++ b++ a=*b a++ a&= 254 a== 0 if
              b-- a=*b
              b-- a<<= 8 a+=*b
              b-- a<<= 8 a+=*b
              a-=b a++
              *b=a a>>= 8 b++
              *b=a a>>= 8 b++
              *b=a b++
            endif
            b=c
          endif
        endif
        a=*b out b++
      forever
    endif\n";

/// The PCOMP program undoing `transform`.
fn postprocessor(transform: Transform) -> String {
    let e8e9 = transform.e8e9;
    // Without the filter, output can be written as soon as it is known.
    let out = if e8e9 { "" } else { "out" };
    match transform.kind {
        Kind::None if !e8e9 => "end".into(),
        Kind::None => "
            pcomp e8e9 d ;
              (B: the last four bytes, C: how many there are)
              a> 255 if
                a=c a> 4 if
                  c= 4
                else
                  a! a+= 5 a<<= 3 d=a a=b a>>=d b=a
                endif
                do a=c a> 0 if
                  a=b out a>>= 8 b=a c--
                forever endif
              else
                *b=b a<<= 24 d=a a=b a>>= 8 a+=d b=a c++
                a=c a> 4 if
                  a=*b out
                  a&= 254 a== 232 if
                    a=b a>>= 24 a++ a&= 254 a== 0 if
                      a=b a>>= 24 a<<= 24 d=a
                      a=b a-=c a+= 5
                      a<<= 8 a>>= 8 a|=d b=a
                    endif
                  endif
                endif
              endif
              halt
            end"
        .into(),
        Kind::BitLz { low_bits } => {
            let filter = if e8e9 {
                format!("b=0 d=r 4 {E8E9}")
            } else {
                String::new()
            };
            let (next, read_low, insert_low) = if low_bits > 0 {
                let mask = (1u32 << low_bits) - 1;
                (
                    5,
                    format!(
                        "a=r 1 a== 5 if a=d a> {} if
                           a=c a&= {mask} r=a 5
                           a=c a>>= {low_bits} c=a
                           a=d a-= {low_bits} d=a
                           a= 2 r=a 1
                         endif endif",
                        low_bits - 1
                    ),
                    format!("a<<= {low_bits} d=r 5 a+=d a-= {mask}"),
                )
            } else {
                (2, String::new(), String::new())
            };
            format!(
                "pcomp lazy2 3 ;
                   (R1: state, R2: length, R3: number of distance bits,
                    R4: end of the output, R5: low bits of the distance,
                    C: bits not used yet, D: how many)
                   a> 255 if
                     {filter}
                     a=0 b=0 c=0 d=0 r=a 1 r=a 2 r=a 3 r=a 4
                     halt
                   endif

                   a<<=d a+=c c=a
                   a= 8 a+=d d=a

                   (0: a new code)
                   a=r 1 a== 0 if
                     a= 1 r=a 2
                     a=c a&= 3 a> 0 if
                       a-- a<<= 3 r=a 3
                       a=c a>>= 2 c=a
                       b=r 3 a&= 7 a+=b r=a 3
                       a=c a>>= 3 c=a
                       a=d a-= 5 d=a
                       a= 1 r=a 1
                     else
                       a=c a>>= 2 c=a
                       d-- d--
                       a= 3 r=a 1
                     endif
                   endif

                   (1: length of a match)
                   do a=r 1 a== 1 if a=d a> 2 if
                     a=c a&= 1 a== 1 if
                       a=c a>>= 1 c=a
                       b=r 2 a=c a&= 1 a+=b a+=b r=a 2
                       a=c a>>= 1 c=a
                       d-- d--
                     else
                       a=c a>>= 1 c=a
                       a=r 2 a<<= 2 b=a
                       a=c a&= 3 a+=b r=a 2
                       a=c a>>= 2 c=a
                       d-- d-- d--
                       a= {next} r=a 1
                     endif
                   forever endif endif

                   (5: low bits of the distance)
                   {read_low}

                   (2: distance, then copy)
                   a=r 1 a== 2 if a=r 3 a>d ifnot
                     a=c r=a 6 a=d r=a 7
                     b=r 3 a= 1 a<<=b d=a
                     a-- a&=c a+=d
                     {insert_low}
                     d=a b=r 4 a=b a-=d c=a
                     d=r 2 do a=d a> 0 if d--
                       a=*c *b=a c++ b++ {out}
                     forever endif
                     a=b r=a 4
                     a=r 6 b=r 3 a>>=b c=a
                     a=r 7 a-=b d=a
                     a=0 r=a 1
                   endif endif

                   (3: number of literals)
                   do a=r 1 a== 3 if a=d a> 1 if
                     a=c a&= 1 a== 1 if
                       a=c a>>= 1 c=a
                       b=r 2 a&= 1 a+=b a+=b r=a 2
                       a=c a>>= 1 c=a
                       d-- d--
                     else
                       a=c a>>= 1 c=a
                       d--
                       a= 4 r=a 1
                     endif
                   forever endif endif

                   (4: literals)
                   a=r 1 a== 4 if a=d a> 7 if
                     b=r 4 a=c *b=a {out}
                     b++ a=b r=a 4
                     a=c a>>= 8 c=a
                     a=d a-= 8 d=a
                     a=r 2 a-- r=a 2 a== 0 if
                       a=0 r=a 1
                     endif
                   endif endif
                   halt
                 end"
            )
        }
        Kind::ByteLz { min } => {
            let filter = if e8e9 {
                format!("d=b b=0 {E8E9}")
            } else {
                String::new()
            };
            format!(
                "pcomp lzpre c ;
                   (B: end of the output, D: state, R1: length, R2: distance)
                   a> 255 if
                     {filter}
                     b=0 c=0 d=0 a=0 r=a 1 r=a 2
                   halt
                   endif

                   c=a a=d a== 0 if
                     a=c a>>= 6 a++ d=a
                     a== 1 if
                       a+=c r=a 1 a=0 r=a 2
                     else
                       d++ a=c a&= 63 a+= {min} r=a 1 a=0 r=a 2
                     endif
                   else
                     a== 1 if
                       a=c *b=a b++ {out}
                       a=r 1 a-- a== 0 if d=0 endif r=a 1
                     else
                       a> 2 if
                         a=r 2 a<<= 8 a|=c r=a 2 d--
                       else
                         a=r 2 a<<= 8 a|=c c=a a=b a-=c a-- c=a
                         d=r 1
                         do
                           a=*c *b=a c++ b++ {out}
                         d-- a=d a> 0 while
                       endif
                     endif
                   endif
                   halt
                 end"
            )
        }
        Kind::Bwt { small } => {
            let traverse = match (small, e8e9) {
                // The bytes move into the low bits of the list, which saves a
                // cache miss for each of them.
                (true, _) => format!(
                    "b=0 do
                       a=c a>b if
                         d=b a=*d a<<= 8 a+=*b *d=a
                       b++ forever
                     endif
                     d=r 1 b=0 do
                       a=d a== 0 ifnot
                         a=*d a>>= 8 d=a
                         {}
                       forever
                     endif
                     {}",
                    if e8e9 { "*b=*d b++" } else { "a=*d out" },
                    if e8e9 {
                        format!("d=b b=0 {E8E9}")
                    } else {
                        String::new()
                    }
                ),
                (false, false) => "
                    d=r 1 do
                      a=d a== 0 ifnot
                        d=*d
                        b=d a=*b out
                      forever
                    endif"
                    .into(),
                (false, true) => "
                    (R4: the last four bytes, R5: the one before)
                    a=r 2 a-- r=a 2
                    c=0 d=r 1 do
                      a=d a== 0 ifnot
                        d=*d
                        b=d a=*b a<<= 24 b=a
                        a=r 4 r=a 5 a>>= 8 a|=b r=a 4
                        a=c a> 3 if
                          a=r 5 a&= 254 a== 232 if
                            a=r 4 a>>= 24 b=a a++ a&= 254 a< 2 if
                              a=r 4 a-=c a+= 4 a<<= 8 a>>= 8
                              b<>a a<<= 24 a+=b r=a 4
                            endif
                          endif
                        endif
                        a=c a> 3 if a=r 5 out endif c++
                      forever
                    endif
                    b=r 4
                    a=c a> 3 a=b if out endif a>>= 8 b=a
                    a=c a> 2 a=b if out endif a>>= 8 b=a
                    a=c a> 1 a=b if out endif a>>= 8 b=a
                    a=c a> 0 a=b if out endif"
                    .into(),
            };
            format!(
                "pcomp bwtrle c ;
                   a> 255 ifnot
                     *b=a b++
                   elsel
                     (the place of the end marker is in the last four bytes)
                     b-- a=*b
                     b-- a<<= 8 a+=*b
                     b-- a<<= 8 a+=*b
                     b-- a<<= 8 a+=*b c=a r=a 1
                     a=b r=a 2

                     (count bytes, then add up the counts)
                     do
                       a=b a> 0 if
                         b-- a=*b a++ a&= 255 d=a d! *d++
                       forever
                     endif
                     d=0 d! *d= 1 a=0
                     do
                       a+=*d *d=a d--
                     d<>a a! a> 255 a! d<>a until

                     (link each byte to its successor)
                     b=0 do
                       a=c a>b if
                         d=*b d! *d++ d=*d d-- *d=b
                       b++ forever
                     endif
                     b=c b++ c=r 2 do
                       a=c a>b if
                         d=*b d! *d++ d=*d d-- *d=b
                       b++ forever
                     endif
                     {traverse}
                   endif
                   halt
                 end"
            )
        }
    }
}

/// Find out what a PCOMP program does, if it is one of ours.
pub fn recognise(program: &[u8]) -> Option<Transform> {
    /// Stands for the minimum match length, which can be anything.
    const ANY: u8 = 0;
    static KNOWN: OnceLock<Vec<(Vec<u8>, Transform)>> = OnceLock::new();
    let known = KNOWN.get_or_init(|| {
        let kinds = (0..=7)
            .map(|low_bits| Kind::BitLz { low_bits })
            .chain([true, false].map(|small| Kind::Bwt { small }))
            .chain([Kind::ByteLz { min: ANY }, Kind::None]);
        kinds
            .flat_map(|kind| [false, true].map(|e8e9| Transform { kind, e8e9 }))
            .filter_map(|transform| {
                let source = format!("comp 0 0 0 0 0 hcomp {}", postprocessor(transform));
                Some((compile(&source).ok()?.pcomp, transform))
            })
            .filter(|(program, _)| !program.is_empty())
            .collect()
    });
    known.iter().find_map(|(template, transform)| {
        if let Kind::ByteLz { .. } = transform.kind {
            // `a+= min` is the only instruction with a variable operand.
            let at = template.windows(3).position(|w| w == [135, ANY, 55])? + 1;
            let min = *program.get(at)?;
            let same = program.len() == template.len()
                && program[..at] == template[..at]
                && program[at + 1..] == template[at + 1..];
            return (same && min > 0).then_some(Transform {
                kind: Kind::ByteLz { min },
                ..*transform
            });
        }
        (program == template).then_some(*transform)
    })
}
