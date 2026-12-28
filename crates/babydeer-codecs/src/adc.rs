//! Apple Data Compression, used by disk images of the first Mac OS X versions.
//!
//! The data is a sequence of instructions whose first byte tells them apart:
//!
//! ```text
//! 1nnnnnnn                    n + 1 literal bytes follow
//! 01nnnnnn dddddddd dddddddd  repeat n + 4 bytes from distance d + 1
//! 00nnnndd dddddddd           repeat n + 3 bytes from distance d + 1
//! ```
//!
//! There is no end mark: the data ends with the input. Repeated stretches may
//! overlap with their source, as usual.
//!
//! The facts are from the documentation of
//! [libmodi](https://github.com/libyal/libmodi/blob/main/documentation/Mac%20OS%20disk%20image%20types.asciidoc).

use babydeer_core::Result;

use crate::output::{Output, truncated};

/// Unpack `input`, which must not hold more than `max_len` bytes.
pub fn decompress(input: &[u8], max_len: usize) -> Result<Vec<u8>> {
    let mut out = Output::new(max_len);
    let mut rest = input;
    while let Some((&first, tail)) = rest.split_first() {
        let first = usize::from(first);
        rest = if first & 0x80 != 0 {
            out.literals(tail, (first & 0x7f) + 1)?
        } else if first & 0x40 != 0 {
            let ([high, low], tail) = tail.split_first_chunk().ok_or_else(truncated)?;
            let distance = usize::from(u16::from_be_bytes([*high, *low])) + 1;
            out.repeat(distance, (first & 0x3f) + 4)?;
            tail
        } else {
            let (&low, tail) = tail.split_first().ok_or_else(truncated)?;
            let distance = (first & 3) << 8 | usize::from(low);
            out.repeat(distance + 1, (first >> 2) + 3)?;
            tail
        };
    }
    Ok(out.finish())
}

#[cfg(test)]
mod tests {
    use babydeer_core::ErrorCode;

    use super::*;

    #[test]
    fn every_kind_of_instruction() {
        let packed = [
            0x83, b'a', b'b', b'c', b'd', // four literals
            0x04, 0x03, // four bytes from distance 4
            0x43, 0x00, 0x00, // seven times the last byte
            0x80, b'!',
        ];
        assert_eq!(decompress(&packed, 100).unwrap(), b"abcdabcdddddddd!");
        assert_eq!(decompress(&packed, 16).unwrap().len(), 16);
        assert_eq!(decompress(&[], 100).unwrap(), b"");
    }

    #[test]
    fn damaged_data_is_refused() {
        let code = |packed: &[u8], max| decompress(packed, max).unwrap_err().code();
        assert_eq!(code(&[0x83, b'a'], 100), ErrorCode::Truncated);
        assert_eq!(code(&[0x80, b'a', 0x40, 0], 100), ErrorCode::Truncated);
        assert_eq!(code(&[0x80, b'a', 0x00], 100), ErrorCode::Truncated);
        assert_eq!(code(&[0x80, b'a', 0x00, 0x01], 100), ErrorCode::Corrupt);
        assert_eq!(code(&[0x80, b'a', 0x7f, 0, 0], 60), ErrorCode::Corrupt);
        assert_eq!(code(&[0x82, 1, 2, 3], 2), ErrorCode::Corrupt);
    }
}
