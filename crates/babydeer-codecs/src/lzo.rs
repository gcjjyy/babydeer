//! LZO1X, which SquashFS images and the files of `lzop` are compressed with.
//!
//! LZO trades density for speed: a block is a sequence of instructions made of whole
//! bytes, each of which copies earlier output (a match) and up to three bytes of the
//! input (literals), or a longer run of literals. The facts are those of
//! <https://docs.kernel.org/staging/lzo.html>.
//!
//! | Instruction | Meaning |
//! |---|---|
//! | `0000LLLL`, unless it follows literals | `L` + 3 literals |
//! | `0000DDSS HHHHHHHH`, after 1 to 3 literals | match of 2, distance `HD` + 1 |
//! | `0000DDSS HHHHHHHH`, after a run of 4 or more | match of 3, distance `HD` + 2049 |
//! | `0001HLLL DDDDDDSS DDDDDDDD` | match of `L` + 2, distance `HD` + 16384 |
//! | `001LLLLL DDDDDDSS DDDDDDDD` | match of `L` + 2, distance `D` + 1 |
//! | `01LDDDSS HHHHHHHH` | match of `L` + 3, distance `HD` + 1 |
//! | `1LLDDDSS HHHHHHHH` | match of `L` + 5, distance `HD` + 1 |
//!
//! `S` is the number of literals that belong to a match. Numbers that are spread over
//! several bytes have their low bits in the first one, except that `H` stands for the
//! bits above `D`. Where the length `L` has a field of its own (rows 1, 4 and 5), 0
//! means that it goes on in the following bytes: to the largest value of the field, 255
//! is added for each zero byte, and then the first byte that is not zero.
//!
//! The distance 16384 in row 4 marks the end. The very first byte is special if it is
//! above 17: it is followed by that many literals less 17.
//!
//! There is no checksum. Linux knows an extension that encodes runs of zeros; it is
//! only used in memory, not in files, and is not supported here.

use babydeer_core::{Error, Result};

fn too_short() -> Error {
    Error::truncated("the LZO data ends too early")
}

fn too_long() -> Error {
    Error::corrupt("the LZO data is longer than it should be")
}

/// Unpack a block into `output` and return the number of bytes written to it.
///
/// It is an error when `input` does not end with the end marker, or when `output` is too
/// small.
pub fn decompress(input: &[u8], output: &mut [u8]) -> Result<usize> {
    let mut input = Input {
        data: input,
        pos: 0,
    };
    let mut output = Output {
        data: output,
        pos: 0,
    };
    // How many literals precede the instruction, 4 standing for any larger number.
    let mut literals = 0;

    if let Some(&first @ 18..) = input.data.first() {
        input.pos = 1;
        literals = usize::from(first) - 17;
        output.literals(&mut input, literals)?;
        literals = literals.min(4);
    }
    loop {
        let code = input.byte()?;
        let (distance, len, trailing) = match code {
            0..=15 if literals == 0 => {
                let len = input.length(code, 15)? + 3;
                output.literals(&mut input, len)?;
                literals = 4;
                continue;
            }
            0..=15 => {
                let distance = input.byte()? << 2 | code >> 2;
                match literals {
                    4 => (distance + 2049, 3, code),
                    _ => (distance + 1, 2, code),
                }
            }
            16..=31 => {
                let len = input.length(code & 7, 7)? + 2;
                let low = input.byte()? | input.byte()? << 8;
                let distance = (code & 8) << 11 | low >> 2;
                if distance == 0 {
                    break;
                }
                (distance + 16384, len, low)
            }
            32..=63 => {
                let len = input.length(code & 31, 31)? + 2;
                let low = input.byte()? | input.byte()? << 8;
                ((low >> 2) + 1, len, low)
            }
            _ => {
                let distance = input.byte()? << 3 | code >> 2 & 7;
                (distance + 1, (code >> 5) + 1, code)
            }
        };
        output.repeat(distance, len)?;
        literals = trailing & 3;
        output.literals(&mut input, literals)?;
    }
    if input.pos != input.data.len() {
        return Err(Error::corrupt("the LZO data goes on after its end"));
    }
    Ok(output.pos)
}

struct Input<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Input<'_> {
    fn byte(&mut self) -> Result<usize> {
        let byte = *self.data.get(self.pos).ok_or_else(too_short)?;
        self.pos += 1;
        Ok(usize::from(byte))
    }

    /// The value of a length field that can hold numbers up to `max`.
    fn length(&mut self, field: usize, max: usize) -> Result<usize> {
        if field != 0 {
            return Ok(field);
        }
        let rest = self.data.get(self.pos..).unwrap_or_default();
        let zeros = rest.iter().take_while(|&&b| b == 0).count();
        self.pos += zeros;
        // Not more than 255 times the size of the input.
        Ok(max + zeros * 255 + self.byte()?)
    }
}

/// Copying a constant number of bytes takes a single instruction of the processor, so
/// short copies write up to this many bytes, of which the superfluous ones are
/// overwritten later.
const CHUNK: usize = 16;

struct Output<'a> {
    data: &'a mut [u8],
    pos: usize,
}

impl Output<'_> {
    fn literals(&mut self, input: &mut Input<'_>, len: usize) -> Result<()> {
        if len <= CHUNK
            && let Some(from) = input.data.get(input.pos..input.pos + CHUNK)
            && let Some(to) = self.data.get_mut(self.pos..self.pos + CHUNK)
        {
            to.copy_from_slice(from);
        } else {
            let from = input.data.get(input.pos..).unwrap_or_default();
            let from = from.get(..len).ok_or_else(too_short)?;
            let to = self.data.get_mut(self.pos..).unwrap_or_default();
            to.get_mut(..len)
                .ok_or_else(too_long)?
                .copy_from_slice(from);
        }
        input.pos += len;
        self.pos += len;
        Ok(())
    }

    /// Copy `len` bytes from `distance` bytes ago, which may include some that this very
    /// copy produces.
    fn repeat(&mut self, distance: usize, len: usize) -> Result<()> {
        let start = self
            .pos
            .checked_sub(distance)
            .ok_or_else(|| Error::corrupt("LZO data refers to something before its start"))?;
        let end = self.pos + len;
        if end > self.data.len() {
            return Err(too_long());
        }
        if distance >= CHUNK && end + CHUNK <= self.data.len() {
            let mut done = 0;
            while done < len {
                let from = start + done;
                self.data.copy_within(from..from + CHUNK, self.pos + done);
                done += CHUNK;
            }
        } else {
            // What has been copied can serve as the source of the rest, so the portions
            // double in size.
            let mut at = self.pos;
            while at < end {
                let portion = (at - start).min(end - at);
                self.data.copy_within(start..start + portion, at);
                at += portion;
            }
        }
        self.pos = end;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use babydeer_core::{ErrorCode, testing};

    use super::*;
    use crate::test_support::unhex;

    // The text below, packed by lzop 1.04 with the options -1 and -9. Together they
    // contain every kind of instruction.
    const FAST: &str = "0024303132333435363738396162636465666768696a6b6c6d6e6f707172737475767778797a6162586162\
         5961625a63645863645963645a2ad6006162202b0500782000009c00000151525379200000000000000000\
         1a00000c212324252651525328292a2b2c2d00200000000000000000000000000000000000000000000000\
         00000000000000000000000000000000000000000000000000000000000000000000000000000000000000\
         88000010030c3716e6372d341329387a200000000000000000000000000000000000000000000000000000\
         0000000000000000000000000000000000000000000000000000000000000000000000009c0000024b4c4d\
         4e4f1f1e043c3e18025932781b3b323b3a7720000000000000000000000000000000000000000000000000\
         00000000000000000000000000000000000000000000000000000046000000037777777777777777777777\
         77777777777777777777200000000000000000002a0000000b4b4c4d4e4fa0a1a2a3a4a5a6a7a8a9aaabac\
         adaeafb0b1b2b3b4b5b6b77003002f3f3031323334353637383961626364656665636964706f706d676470\
         616d6e616f6968646b616161616d676e61686f70686c68686f6a616e64666a646b6e676a6a110000";
    const DENSE: &str = "47303132333435363738396162636465666768696a6b6c6d6e6f707172737475767778797a616258616259\
         61625a63645863645963645a2ad400202d0500782000009c000001515253792000000000000000e6000020\
         1200000221232425260c0e0428292a2b2c2d002000000000000000e600002000000000000000e600002000\
         000000000000e600002000000000000000e600002000000000000000e600002000000000000000e6000020\
         00000000000000e600002000000000000000e60000200000480000100be5372da1027a2000000000000000\
         e600002000000000000000e600002000000000000000e600002000000000000000e6000020000000000000\
         00e600002000000000000000e600002000000000000000e6000020000000000000640000024b4c4d4e4f27\
         a2fa3c3e180258321c3b323b3a772000000000000000e600002000000000000000e6000020000000000000\
         00e600002000000000000000e600002000000000000000e600002000000000000000e60000200000000000\
         0000e6000020000000006e000023b8f20006a0a1a2a3a4a5a6a7a8a9aaabacadaeafb0b1b2b3b4b5b6b771\
         033f1007b0ed000365636964706f706d676470616d6e616f6968646b6142006d670103680c050e686c6868\
         6f6a616e64666a646b6e676a6a110000";

    fn text() -> Vec<u8> {
        let mut text = b"0123456789abcdefghijklmnopqrstuvwxyzabXabYabZcdXcdYcdZ0123456789".to_vec();
        text.extend(b"ab".repeat(40));
        text.extend([b'x'; 700]);
        text.extend(b"QRS");
        text.extend([b'y'; 2100]);
        text.extend(b"!#$%&QRS()*+,-");
        text.extend([0; 17000]);
        text.extend(b"0123456789abcdefghij-456789");
        text.extend([b'z'; 16000]);
        text.extend(b"KLMNO\0\0\0\0\0\0\0\0\0<>efghijklmnoxyzabX;:");
        text.extend([b'w'; 15500]);
        text.extend(b"KLMNO");
        text.extend(0xa0..0xb8);
        text.extend(b"KLMN?0123456789abcdefecidpopmgdpamnaoihdkaaaamgnahophlhhojandfjdkngjj");
        text
    }

    fn unpack(packed: &[u8], room: usize) -> Result<Vec<u8>> {
        let mut output = vec![0; room];
        let len = decompress(packed, &mut output)?;
        output.truncate(len);
        Ok(output)
    }

    #[test]
    fn data_of_lzop_is_unpacked() {
        let text = text();
        for packed in [FAST, DENSE].map(unhex) {
            assert!(unpack(&packed, text.len()).unwrap() == text);
            assert!(unpack(&packed, text.len() + 100).unwrap() == text);
            for room in [0, 1, 70, text.len() - 1] {
                let error = unpack(&packed, room).unwrap_err();
                assert_eq!(error.code(), ErrorCode::Corrupt, "room for {room} bytes");
            }
        }
        assert_eq!(unpack(&[0x11, 0, 0], 10).unwrap(), b"");
        assert_eq!(unpack(b"\x14Hi!\x11\0\0", 3).unwrap(), b"Hi!");
    }

    #[test]
    fn missing_and_surplus_data_is_noticed() {
        for packed in [FAST, DENSE].map(unhex) {
            for len in 0..packed.len() {
                let error = unpack(&packed[..len], 60_000).unwrap_err();
                assert_eq!(error.code(), ErrorCode::Truncated, "{len} bytes");
            }
            let error = unpack(&[&packed[..], b"\0"].concat(), 60_000).unwrap_err();
            assert_eq!(error.code(), ErrorCode::Corrupt);
        }
    }

    #[test]
    fn damaged_data_does_no_harm() {
        for packed in [FAST, DENSE].map(unhex) {
            for seed in 0..3000 {
                let _ = unpack(&testing::damaged(&packed, seed), 60_000);
            }
        }
    }
}
