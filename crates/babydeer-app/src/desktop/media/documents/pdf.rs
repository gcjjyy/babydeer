//! Extract text-showing operands from plain or Flate-compressed content streams.
//! PDF pages that contain only pictures or require custom font maps may have no usable text.
use std::io::Read;

use babydeer_core::Ctx;
use flate2::read::ZlibDecoder;

use super::{MAX_EXPANDED, Text};

fn find(data: &[u8], token: &[u8]) -> Option<usize> {
    data.windows(token.len()).position(|w| w == token)
}

pub(super) fn read(mut bytes: &[u8], out: &mut Text, ctx: &Ctx) -> Option<()> {
    if !bytes.starts_with(b"%PDF-") || find(bytes, b"/Encrypt").is_some() {
        return None;
    }
    let mut left = MAX_EXPANDED;
    for _ in 0..512 {
        ctx.check_cancelled().ok()?;
        let Some(start) = find(bytes, b"stream") else {
            return Some(());
        };
        let (prefix, rest) = bytes.split_at_checked(start)?;
        let rest = rest.strip_prefix(b"stream")?;
        let Some(data) = rest
            .strip_prefix(b"\r\n")
            .or_else(|| rest.strip_prefix(b"\n"))
            .or_else(|| rest.strip_prefix(b"\r"))
        else {
            bytes = rest;
            continue;
        };
        let (raw, rest) = data.split_at_checked(find(data, b"endstream")?)?;
        bytes = rest.strip_prefix(b"endstream")?;
        let dict = prefix
            .windows(3)
            .rposition(|w| w == b"obj")
            .and_then(|start| prefix.get(start..))
            .unwrap_or(prefix);
        if find(dict, b"/Image").is_some() {
            continue;
        }
        let mut decoded = Vec::new();
        let data = if find(dict, b"/FlateDecode").is_some() {
            if ZlibDecoder::new(raw)
                .take(left as u64 + 1)
                .read_to_end(&mut decoded)
                .is_err()
            {
                left = left.saturating_sub(decoded.len());
                if left == 0 {
                    break;
                }
                continue;
            }
            decoded.as_slice()
        } else if find(dict, b"/Filter").is_none() {
            raw
        } else {
            continue;
        };
        let len = left.min(data.len());
        commands(data.get(..len)?, out);
        left -= len;
        if out.clipped || left == 0 {
            break;
        }
    }
    out.clipped = true;
    Some(())
}

fn next(bytes: &mut &[u8]) -> Option<u8> {
    let (b, rest) = bytes.split_first()?;
    *bytes = rest;
    Some(*b)
}

fn literal(bytes: &mut &[u8]) -> Option<Vec<u8>> {
    let mut value = Vec::new();
    let mut depth = 1usize;
    loop {
        let mut byte = next(bytes)?;
        match byte {
            b'(' => depth = depth.checked_add(1)?,
            b')' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(value);
                }
            }
            b'\\' => {
                byte = match next(bytes)? {
                    b'n' => b'\n',
                    b'r' => b'\r',
                    b't' => b'\t',
                    b'b' => 8,
                    b'f' => 12,
                    b'\n' => continue,
                    b'\r' => {
                        if bytes.starts_with(b"\n") {
                            next(bytes)?;
                        }
                        continue;
                    }
                    digit @ b'0'..=b'7' => {
                        let mut n = digit - b'0';
                        for _ in 0..2 {
                            if !matches!(bytes.first(), Some(b'0'..=b'7')) {
                                break;
                            }
                            n = (n << 3) | (next(bytes)? - b'0');
                        }
                        n
                    }
                    ch => ch,
                }
            }
            _ => {}
        }
        value.push(byte);
    }
}

fn hex(bytes: &mut &[u8]) -> Option<Vec<u8>> {
    let mut value = Vec::new();
    let mut high = None;
    loop {
        let b = next(bytes)?;
        if b == b'>' {
            if let Some(hi) = high {
                value.push(hi << 4);
            }
            return Some(value);
        }
        if b.is_ascii_whitespace() {
            continue;
        }
        let digit = char::from(b).to_digit(16)? as u8;
        if let Some(hi) = high.take() {
            value.push((hi << 4) | digit);
        } else {
            high = Some(digit);
        }
    }
}

fn append(value: &mut String, data: &[u8]) {
    if let Some(bytes) = data.strip_prefix(b"\xfe\xff") {
        let chars = bytes.as_chunks().0.iter().copied().map(u16::from_be_bytes);
        value.extend(char::decode_utf16(chars).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)));
    } else if let Ok(s) = std::str::from_utf8(data) {
        value.push_str(s);
    } else {
        value.extend(data.iter().copied().map(char::from));
    }
}

fn commands(mut bytes: &[u8], out: &mut Text) {
    let mut inside = false;
    let mut operand = String::new();
    while let Some(b) = next(&mut bytes) {
        if out.clipped {
            break;
        }
        match b {
            b'%' => {
                bytes = bytes
                    .splitn(2, |b| matches!(*b, b'\n' | b'\r'))
                    .nth(1)
                    .unwrap_or_default()
            }
            b'(' => {
                let Some(data) = literal(&mut bytes) else {
                    break;
                };
                if inside {
                    append(&mut operand, &data);
                }
            }
            b'<' if bytes.starts_with(b"<") => {
                next(&mut bytes);
            }
            b'<' if inside => {
                let Some(data) = hex(&mut bytes) else {
                    break;
                };
                append(&mut operand, &data);
            }
            b'B' if bytes.starts_with(b"T") => {
                next(&mut bytes);
                inside = true;
                operand.clear();
            }
            b'E' if bytes.starts_with(b"T") => {
                next(&mut bytes);
                inside = false;
            }
            b'T' if inside && matches!(bytes.first(), Some(b'j' | b'J')) => {
                next(&mut bytes);
                out.push(&operand);
                out.push("\n");
                operand.clear();
            }
            b'\'' | b'"' if inside => {
                out.push(&operand);
                out.push("\n");
                operand.clear();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, read::ZlibEncoder};

    #[test]
    fn compressed_text_and_utf16_in_a_pdf() {
        let mut pdf = b"%PDF-1.5\n1 0 obj << /Filter /FlateDecode >>\nstream\n".to_vec();
        let stream = br"(hidden) BT [(one\040)20(\(two\))] TJ <FEFFD55C> Tj ET";
        ZlibEncoder::new(stream.as_slice(), Compression::fast())
            .read_to_end(&mut pdf)
            .unwrap();
        pdf.extend_from_slice(b"\nendstream\n");
        let mut out = Text {
            value: String::new(),
            left: 1024,
            clipped: false,
        };
        read(&pdf, &mut out, &Ctx::default()).unwrap();
        assert_eq!(out.value, "one (two)\n한\n");
        pdf.extend_from_slice(b"/Encrypt");
        assert!(read(&pdf, &mut out, &Ctx::default()).is_none());
    }
}
