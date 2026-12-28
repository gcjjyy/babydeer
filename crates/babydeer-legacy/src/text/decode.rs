//! From text to bytes.

use std::io::{self, BufReader, Read};

use babydeer_core::error::Error;

use crate::unpack::{Step, corrupt, next_byte};

/// The characters of UU and XX, which are used in the same way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Alphabet {
    /// The characters from the blank on. A zero can also be written as `` ` ``.
    Uu {
        /// Zeros are blanks, which some programs remove from the end of a line.
        has_blanks: bool,
    },
    Xx,
}

impl Alphabet {
    pub fn value(self, c: u8) -> Option<u8> {
        match self {
            Alphabet::Uu { .. } => (b' '..=b'`').contains(&c).then(|| (c - b' ') & 63),
            Alphabet::Xx => match c {
                b'+' => Some(0),
                b'-' => Some(1),
                b'0'..=b'9' => Some(c - b'0' + 2),
                b'A'..=b'Z' => Some(c - b'A' + 12),
                b'a'..=b'z' => Some(c - b'a' + 38),
                _ => None,
            },
        }
    }

    /// The number of bytes that a line stands for, `None` if it is not one with data.
    /// The first character says how many there are; four characters stand for three
    /// bytes. Some programs add a check character.
    pub fn len(self, line: &[u8]) -> Option<usize> {
        let (&first, characters) = line.split_first()?;
        let len = usize::from(self.value(first)?);
        let needed = len.div_ceil(3) * 4;
        let used = characters.trim_ascii_end().len();
        let has_blanks = self == Alphabet::Uu { has_blanks: true };
        let fits = used <= needed + 1 && (characters.len() >= needed || has_blanks);
        let is_valid = characters[..used].iter().all(|&c| self.value(c).is_some());
        (fits && is_valid).then_some(len)
    }

    /// Append what a line stands for.
    pub fn decode(self, line: &[u8], out: &mut Vec<u8>) -> Option<()> {
        let len = self.len(line)?;
        let end = out.len() + len;
        let value = |i: usize| {
            let c = line.get(i + 1);
            u32::from(c.and_then(|&c| self.value(c)).unwrap_or(0))
        };
        for i in (0..len.div_ceil(3) * 4).step_by(4) {
            let group = (0..4).fold(0, |group, k| group << 6 | value(i + k));
            out.extend(&group.to_be_bytes()[1..]);
        }
        out.truncate(end);
        Some(())
    }
}

/// Decodes lines of UU or XX, among which there is nothing else.
pub(super) struct Lined<R> {
    input: BufReader<R>,
    alphabet: Alphabet,
    line: Vec<u8>,
}

impl<R: Read> Lined<R> {
    pub fn new(input: R, alphabet: Alphabet) -> Self {
        Lined {
            input: BufReader::new(input),
            alphabet,
            line: Vec::new(),
        }
    }
}

impl<R: Read> Step for Lined<R> {
    fn step(&mut self, out: &mut Vec<u8>) -> io::Result<bool> {
        const MAX_LINE: usize = 1024;
        self.line.clear();
        let mut is_last = false;
        loop {
            match next_byte(&mut self.input)? {
                None => is_last = true,
                Some(b'\r' | b'\n') => {}
                Some(_) if self.line.len() == MAX_LINE => {
                    return Err(corrupt("a line of the text is too long"));
                }
                Some(byte) => {
                    self.line.push(byte);
                    continue;
                }
            }
            break;
        }
        if !self.line.is_empty() {
            let decoded = self.alphabet.decode(&self.line, out);
            decoded.ok_or_else(|| corrupt("a line of the text is damaged"))?;
        }
        Ok(!is_last)
    }
}

/// Reads a piece of the text for the decoders that do not care about lines.
fn next_piece(input: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        match input.read(buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            result => return result,
        }
    }
}

const PIECE: usize = 4096;

/// The value of a character of Base64.
pub(super) fn base64_value(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        // The second of each is that of the variant for web addresses.
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    }
}

pub(super) struct Base64<R> {
    input: R,
    /// Characters since the last complete group of four.
    group: u32,
    count: u32,
    /// Whether the last characters were `=`, which fill up the last group.
    filled: bool,
}

impl<R: Read> Base64<R> {
    pub fn new(input: R) -> Self {
        Base64 {
            input,
            group: 0,
            count: 0,
            filled: false,
        }
    }

    fn end_group(&mut self, out: &mut Vec<u8>) -> io::Result<()> {
        let bytes = (self.group << ((4 - self.count) * 6)).to_be_bytes();
        match self.count {
            0 => {}
            1 => return Err(Error::truncated("the encoded data is incomplete").into()),
            count => out.extend(&bytes[1..count as usize]),
        }
        self.count = 0;
        self.group = 0;
        Ok(())
    }
}

impl<R: Read> Step for Base64<R> {
    fn step(&mut self, out: &mut Vec<u8>) -> io::Result<bool> {
        let mut buf = [0; PIECE];
        let len = next_piece(&mut self.input, &mut buf)?;
        for &c in &buf[..len] {
            // Mailing lists add a few lines to everything, which often begin with a line
            // of these characters.
            if self.filled && matches!(c, b'_' | b'-') {
                return Ok(false);
            }
            if let Some(value) = base64_value(c) {
                self.filled = false;
                self.group = self.group << 6 | u32::from(value);
                self.count += 1;
                if self.count == 4 {
                    out.extend(&self.group.to_be_bytes()[1..]);
                    self.count = 0;
                    self.group = 0;
                }
            } else if c == b'=' {
                self.end_group(out)?;
                self.filled = true;
            } else if !c.is_ascii_whitespace() {
                if self.filled {
                    return Ok(false);
                }
                return Err(corrupt("the encoded data contains an invalid character"));
            }
        }
        if len == 0 {
            self.end_group(out)?;
        }
        Ok(len > 0)
    }
}

/// "Quoted-printable" text: `=` and two digits stand for a byte, `=` at the end of a line
/// for no end of the line.
pub(super) struct QuotedPrintable<R> {
    input: BufReader<R>,
    /// What was read after a `=`.
    escape: Option<Vec<u8>>,
    /// Blanks that do not count if the line ends behind them.
    blanks: Vec<u8>,
}

impl<R: Read> QuotedPrintable<R> {
    pub fn new(input: R) -> Self {
        QuotedPrintable {
            input: BufReader::new(input),
            escape: None,
            blanks: Vec::new(),
        }
    }

    fn put(&mut self, byte: u8, out: &mut Vec<u8>) {
        match byte {
            b' ' | b'\t' if self.blanks.len() < PIECE => self.blanks.push(byte),
            b'\r' | b'\n' => {
                self.blanks.clear();
                out.push(byte);
            }
            _ => {
                out.append(&mut self.blanks);
                out.push(byte);
            }
        }
    }
}

impl<R: Read> Step for QuotedPrintable<R> {
    fn step(&mut self, out: &mut Vec<u8>) -> io::Result<bool> {
        let byte = next_byte(&mut self.input)?;
        let Some(mut escape) = self.escape.take() else {
            match byte {
                Some(b'=') => self.escape = Some(Vec::new()),
                Some(byte) => self.put(byte, out),
                None => out.append(&mut self.blanks),
            }
            return Ok(byte.is_some());
        };
        let is_blank = |c: &u8| matches!(c, b' ' | b'\t' | b'\r');
        match byte {
            // The end of a line that goes on.
            Some(b'\n') | None if escape.iter().all(is_blank) => {
                out.append(&mut self.blanks);
                return Ok(byte.is_some());
            }
            Some(byte) => escape.push(byte),
            None => {}
        }
        let digit = |c: u8| char::from(c).to_digit(16);
        match escape[..] {
            [first, second] if digit(first).is_some() && digit(second).is_some() => {
                out.append(&mut self.blanks);
                let digits = [first, second].map(|c| digit(c).unwrap_or(0) as u8);
                out.push(digits[0] << 4 | digits[1]);
            }
            [first] if digit(first).is_some() && byte.is_some() => self.escape = Some(escape),
            _ if escape.iter().all(is_blank) && escape.len() < PIECE => {
                self.escape = Some(escape);
            }
            // It means nothing, so it stays as it is.
            _ => {
                self.put(b'=', out);
                for byte in escape {
                    self.put(byte, out);
                }
            }
        }
        Ok(byte.is_some())
    }
}

/// yEnc: bytes are moved by 42, and those that would be special in a message are marked
/// by a `=` and moved by another 64.
pub(super) struct YEnc<R> {
    input: R,
    /// A full stop at the start of a line was doubled for sending the message.
    has_double_stops: bool,
    is_escaped: bool,
    at_start: bool,
}

impl<R: Read> YEnc<R> {
    pub fn new(input: R, has_double_stops: bool) -> Self {
        YEnc {
            input,
            has_double_stops,
            is_escaped: false,
            at_start: true,
        }
    }
}

impl<R: Read> Step for YEnc<R> {
    fn step(&mut self, out: &mut Vec<u8>) -> io::Result<bool> {
        let mut buf = [0; PIECE];
        let len = next_piece(&mut self.input, &mut buf)?;
        for &c in &buf[..len] {
            if matches!(c, b'\r' | b'\n') {
                self.at_start = true;
                continue;
            }
            let at_start = std::mem::take(&mut self.at_start);
            if std::mem::take(&mut self.is_escaped) {
                out.push(c.wrapping_sub(64 + 42));
            } else if c == b'=' {
                self.is_escaped = true;
            } else if c != b'.' || !at_start || !self.has_double_stops {
                out.push(c.wrapping_sub(42));
            }
        }
        Ok(len > 0)
    }
}

const BINHEX: &[u8; 64] = b"!\"#$%&'()*+,-012345689@ABCDEFGHIJKLMNPQRSTUVXYZ[`abcdefhijklmpqr";

/// The characters of BinHex. What they stand for is packed with
/// [`Rle90`](crate::unpack::Rle90).
pub(super) struct BinHex<R> {
    input: R,
    ready: u32,
    bits: u32,
}

impl<R: Read> BinHex<R> {
    pub fn new(input: R) -> Self {
        BinHex {
            input,
            ready: 0,
            bits: 0,
        }
    }
}

impl<R: Read> Step for BinHex<R> {
    fn step(&mut self, out: &mut Vec<u8>) -> io::Result<bool> {
        let mut buf = [0; PIECE];
        let len = next_piece(&mut self.input, &mut buf)?;
        for &c in &buf[..len] {
            if c.is_ascii_whitespace() {
                continue;
            }
            let value = BINHEX.iter().position(|&known| known == c);
            let value = value.ok_or_else(|| corrupt("the text contains an invalid character"))?;
            self.ready = self.ready << 6 | value as u32;
            self.bits += 6;
            if self.bits >= 8 {
                self.bits -= 8;
                out.push((self.ready >> self.bits) as u8);
            }
        }
        Ok(len > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unpack::Unpacked;

    fn decode(decoder: impl Step) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        Unpacked::new(decoder).read_to_end(&mut out)?;
        Ok(out)
    }

    #[test]
    fn lines_of_uu_and_xx() {
        let uu = Alphabet::Uu { has_blanks: true };
        // The example of the article about xxencode in the Wikipedia, in both ways.
        let expected = b"http://www.wikipedia.org\r\n";
        for (alphabet, line) in [
            (Alphabet::Xx, &b"OO5FoQ1cj9rRrRmtrOKhdQ4JYOK2iPr7b1Ec+"[..]),
            (uu, b"::'1T<#HO+W=W=RYW:6MI<&5D:6$N;W)G#0H "),
        ] {
            let mut out = Vec::new();
            alphabet.decode(line, &mut out).unwrap();
            assert_eq!(out, expected);
        }
        // Without the blanks at the end, and with a check character.
        assert_eq!(
            decode(Lined::new(&b"#0V%T\r\n#\r\n#0V%TA"[..], uu)).unwrap(),
            b"Cat\0\0\0Cat"
        );
        for line in ["#0V%", "#0V%TAA", "#0v%T", ""] {
            let strict = Alphabet::Uu { has_blanks: false };
            assert_eq!(strict.len(line.as_bytes()), None, "{line}");
        }
    }

    #[test]
    fn base64_with_all_kinds_of_ends() {
        let decode = |text: &str| decode(Base64::new(text.as_bytes()));
        assert_eq!(decode("QUJD\r\nREU=\r\n").unwrap(), b"ABCDE");
        assert_eq!(decode("QUJDRA").unwrap(), b"ABCD");
        assert_eq!(decode("QQ==QUI=").unwrap(), b"AAB");
        assert_eq!(decode("QQ==\n_____\nlist@example.org").unwrap()[0], b'A');
        assert!(decode("QUJDR").is_err());
        assert!(decode("QUJD!").is_err());
    }

    #[test]
    fn quoted_printable_text() {
        let text = "a=3D=C3=A9 \t\r\nsoft = \r\nend=\nof = line=4";
        let decoded = decode(QuotedPrintable::new(text.as_bytes())).unwrap();
        let expected = "a=\u{e9}\r\nsoft endof = line=4";
        assert_eq!(String::from_utf8(decoded).unwrap(), expected);
    }

    #[test]
    fn yenc_with_marked_bytes() {
        // 0, 0x13 (which becomes "="), and 4 (which becomes ".") at the start of a line.
        let decoded = decode(YEnc::new(&b"*=}\r\n..+"[..], true)).unwrap();
        assert_eq!(decoded, [0, 0x13, 4, 1]);
        let decoded = decode(YEnc::new(&b"..+"[..], false)).unwrap();
        assert_eq!(decoded, [4, 4, 1]);
    }
}
