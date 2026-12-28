//! A compiler for the notation in which ZPAQ models are written down.
//!
//! ```text
//! comp hh hm ph pm n       log2 of the sizes of H and M for HCOMP and PCOMP,
//!   0 icm 5                then n numbered components with their arguments
//!   ...
//! hcomp                    program computing the contexts
//!   c-- *c=a halt
//! pcomp name ;             program restoring the data, may be missing
//!   ...
//! end
//! ```
//!
//! Tokens are separated by white space, comments are put in (parentheses).
//! Opcodes are written as in the specification with their operand as a separate
//! token (`a= 5`), and structured statements compile into jumps: `if`, `ifnot`,
//! `else`, `endif`, `do`, `while`, `until`, `forever`, and `ifl`, `ifnotl`,
//! `elsel` for distances over 127 bytes.
//!
//! Ported from `Compiler` in libzpaq by Matt Mahoney (public domain,
//! <https://mattmahoney.net/zpaq/>). The source is always part of this program,
//! so mistakes in it are reported as internal errors.

use babydeer_core::{Error, Result};

use super::model::component_len;

/// A compiled model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Compiled {
    /// The block header from its length field to the end of HCOMP.
    pub header: Vec<u8>,
    /// Empty if the decoded data is the original data.
    pub pcomp: Vec<u8>,
}

const COMPONENTS: [&str; 10] = [
    "", "const", "cm", "icm", "match", "avg", "mix2", "mix", "isse", "sse",
];

const JT: u8 = 39;
const JF: u8 = 47;
const JMP: u8 = 63;
const LJ: u8 = 255;

pub fn compile(source: &str) -> Result<Compiled> {
    let mut compiler = Compiler { rest: source };
    compiler.keyword("comp")?;
    let mut header = vec![0; 2];
    for _ in 0..5 {
        header.push(compiler.number()?);
    }
    for i in 0..header[6] {
        if compiler.number()? != i {
            return Err(compiler.error("components are not numbered in order"));
        }
        let name = compiler.token()?;
        let kind = COMPONENTS.iter().position(|&n| n == name).unwrap_or(0) as u8;
        header.push(kind);
        for _ in 1..component_len(kind) {
            header.push(compiler.number()?);
        }
        if component_len(kind) == 0 {
            return Err(compiler.error("unknown component"));
        }
    }
    header.push(0);
    compiler.keyword("hcomp")?;
    let (program, end) = compiler.program()?;
    header.extend(program);
    let len = u16::try_from(header.len() - 2).map_err(|_| compiler.error("program too long"))?;
    header[..2].copy_from_slice(&len.to_le_bytes());

    let mut pcomp = Vec::new();
    if end == "pcomp" {
        while compiler.token()? != ";" {}
        pcomp = compiler.program()?.0;
    }
    Ok(Compiled { header, pcomp })
}

struct Compiler<'a> {
    rest: &'a str,
}

impl<'a> Compiler<'a> {
    fn error(&self, message: &str) -> Error {
        let near: String = self.rest.chars().take(40).collect();
        Error::internal(format!("model source: {message} before {near:?}"))
    }

    fn token(&mut self) -> Result<&'a str> {
        let mut depth = 0;
        let start = self.rest.find(|c: char| {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => return depth == 0 && !c.is_ascii_whitespace(),
            }
            false
        });
        let Some(start) = start else {
            return Err(self.error("unexpected end"));
        };
        let text = &self.rest[start..];
        let end = text
            .find(|c: char| c.is_ascii_whitespace() || c == '(')
            .unwrap_or(text.len());
        self.rest = &text[end..];
        Ok(&text[..end])
    }

    fn keyword(&mut self, word: &str) -> Result<()> {
        if self.token()? == word {
            Ok(())
        } else {
            Err(self.error(word))
        }
    }

    fn number(&mut self) -> Result<u8> {
        let token = self.token()?;
        token.parse().map_err(|_| self.error("invalid number"))
    }

    /// Compile up to `end` or `pcomp`; returns the code and that word.
    fn program(&mut self) -> Result<(Vec<u8>, &'a str)> {
        let mut code = Vec::new();
        // Places of jumps whose target is not known yet, and starts of loops.
        let mut jumps: Vec<usize> = Vec::new();
        let mut loops: Vec<usize> = Vec::new();
        let end = loop {
            let token = self.token()?;
            match token {
                "end" | "pcomp" => break token,
                "if" | "ifnot" => {
                    jumps.push(code.len());
                    code.extend([if token == "if" { JF } else { JT }, 0]);
                }
                "ifl" | "ifnotl" => {
                    code.extend([if token == "ifl" { JT } else { JF }, 3]);
                    jumps.push(code.len());
                    code.extend([LJ, 0, 0]);
                }
                "else" | "elsel" => {
                    let from = jumps.pop().ok_or_else(|| self.error("no if"))?;
                    let jump = code.len();
                    code.extend(if token == "else" {
                        &[JMP, 0][..]
                    } else {
                        &[LJ, 0, 0]
                    });
                    self.connect(&mut code, from)?;
                    jumps.push(jump);
                }
                "endif" => {
                    let from = jumps.pop().ok_or_else(|| self.error("no if"))?;
                    self.connect(&mut code, from)?;
                }
                "do" => loops.push(code.len()),
                "while" | "until" | "forever" => {
                    let to = loops.pop().ok_or_else(|| self.error("no do"))?;
                    let distance = code.len() + 2 - to;
                    if distance <= 127 {
                        code.push(match token {
                            "while" => JT,
                            "until" => JF,
                            _ => JMP,
                        });
                        code.push((distance as u8).wrapping_neg());
                    } else {
                        match token {
                            "while" => code.extend([JF, 3]),
                            "until" => code.extend([JT, 3]),
                            _ => {}
                        }
                        code.push(LJ);
                        code.extend((to as u16).to_le_bytes());
                    }
                }
                _ => {
                    let Some(opcode) = opcode(token) else {
                        return Err(self.error(token));
                    };
                    code.push(opcode);
                    if opcode & 7 == 7 {
                        code.push(self.number()?);
                    }
                }
            }
        };
        if !jumps.is_empty() || !loops.is_empty() || code.len() >= usize::from(u16::MAX) {
            return Err(self.error("unfinished statement"));
        }
        code.push(0);
        Ok((code, end))
    }

    /// Make the jump at `from` lead to the end of the code.
    fn connect(&self, code: &mut [u8], from: usize) -> Result<()> {
        let to = code.len();
        if code[from] == LJ {
            code[from + 1..from + 3].copy_from_slice(&(to as u16).to_le_bytes());
            return Ok(());
        }
        let distance = to - from - 2;
        if distance > 127 {
            return Err(self.error("jump too long"));
        }
        code[from + 1] = distance as u8;
        Ok(())
    }
}

/// The opcode of an instruction without its operand.
fn opcode(token: &str) -> Option<u8> {
    const REGISTERS: [&str; 7] = ["a", "b", "c", "d", "*b", "*c", "*d"];
    const OPERATORS: [&str; 14] = [
        "+=", "-=", "*=", "/=", "%=", "&=", "&~", "|=", "^=", "<<=", ">>=", "==", "<", ">",
    ];
    let fixed = match token {
        "halt" => 56,
        "out" => 57,
        "hash" => 59,
        "hashd" => 60,
        "jt" => JT,
        "jf" => JF,
        "jmp" => JMP,
        "lj" => LJ,
        "r=a" => 55,
        _ => 0,
    };
    if fixed != 0 {
        return Some(fixed);
    }
    // The right-hand side is a register or, if empty, a number that follows.
    let source = |text: &str| match text {
        "" => Some(7),
        _ => REGISTERS.iter().position(|&r| r == text).map(|r| r as u8),
    };
    let target = REGISTERS.iter().rposition(|&r| token.starts_with(r))?;
    let operation = &token[REGISTERS[target].len()..];
    let row = target as u8 * 8;
    match operation {
        "<>a" if target > 0 => return Some(row),
        "++" => return Some(row + 1),
        "--" => return Some(row + 2),
        "!" => return Some(row + 3),
        "=0" => return Some(row + 4),
        "=r" if target < 4 => return Some(row + 7),
        _ => {}
    }
    if target == 0
        && let Some((index, right)) = OPERATORS
            .iter()
            .enumerate()
            .find_map(|(i, operator)| Some((i, operation.strip_prefix(operator)?)))
    {
        return Some(128 + index as u8 * 8 + source(right)?);
    }
    Some(64 + row + source(operation.strip_prefix('=')?)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opcodes_match_the_specification() {
        for (token, code) in [
            ("a++", 1),
            ("a=0", 4),
            ("a=r", 7),
            ("b<>a", 8),
            ("*b!", 35),
            ("*d--", 50),
            ("a=b", 65),
            ("a=", 71),
            ("*c=*d", 110),
            ("*d=", 119),
            ("a+=a", 128),
            ("a%=*c", 165),
            ("a&~*b", 180),
            ("a<<=", 207),
            ("a==d", 219),
            ("a<", 231),
            ("a>*d", 238),
        ] {
            assert_eq!(opcode(token), Some(code), "{token}");
        }
        for token in ["b+=a", "*b=r", "a<>a", "x", "a=x"] {
            assert_eq!(opcode(token), None, "{token}");
        }
    }

    #[test]
    fn structured_statements_become_jumps() {
        let source = "comp 0 0 0 0 0 hcomp
            do a-- a> 0 if b++ else c++ endif while (back to a--)
            halt end";
        let code = compile(source).unwrap().header;
        assert_eq!(code[..8], [19, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(code[8..], [2, 239, 0, 47, 3, 9, 63, 1, 17, 39, 245, 56, 0]);
    }
}
