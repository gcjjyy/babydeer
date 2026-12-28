//! CRC-16/ARC, the checksum of LHA, ARC and ZOO archives.
//!
//! Polynomial 0x8005 processed with the least significant bit first (0xA001),
//! initial value 0, no final inversion; `"123456789"` gives 0xBB3D.

use std::{
    fmt,
    io::{self, Read},
};

use babydeer_core::Error;

/// `TABLES[n][b]` is the CRC of byte `b` followed by `n` zero bytes, so that
/// eight bytes can be processed with eight independent lookups.
static TABLES: [[u16; 256]; 8] = tables();

const fn tables() -> [[u16; 256]; 8] {
    let mut tables = [[0u16; 256]; 8];
    let mut byte = 0;
    while byte < 256 {
        let mut crc = byte as u16;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 != 0 {
                crc >> 1 ^ 0xa001
            } else {
                crc >> 1
            };
            bit += 1;
        }
        tables[0][byte] = crc;
        byte += 1;
    }
    let mut n = 1;
    while n < 8 {
        let mut byte = 0;
        while byte < 256 {
            let crc = tables[n - 1][byte];
            tables[n][byte] = crc >> 8 ^ tables[0][(crc & 0xff) as usize];
            byte += 1;
        }
        n += 1;
    }
    tables
}

/// A checksum in the making.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Crc16(u16);

impl Crc16 {
    pub fn update(&mut self, data: &[u8]) {
        let mut crc = self.0;
        let (chunks, rest) = data.as_chunks::<8>();
        for &[a, b, c, d, e, f, g, h] in chunks {
            let [a, b] = (u16::from_le_bytes([a, b]) ^ crc).to_le_bytes();
            crc = TABLES[7][usize::from(a)]
                ^ TABLES[6][usize::from(b)]
                ^ TABLES[5][usize::from(c)]
                ^ TABLES[4][usize::from(d)]
                ^ TABLES[3][usize::from(e)]
                ^ TABLES[2][usize::from(f)]
                ^ TABLES[1][usize::from(g)]
                ^ TABLES[0][usize::from(h)];
        }
        for &byte in rest {
            crc = crc >> 8 ^ TABLES[0][usize::from(crc as u8 ^ byte)];
        }
        self.0 = crc;
    }

    pub fn value(self) -> u16 {
        self.0
    }
}

/// The checksum of a complete piece of data.
pub fn crc16(data: &[u8]) -> u16 {
    let mut crc = Crc16::default();
    crc.update(data);
    crc.value()
}

/// Checks size and CRC-16 of the data passing through, as
/// [`VerifyingReader`](babydeer_core::reader::VerifyingReader) does for CRC-32:
/// whoever reads to the end without an error has intact data.
pub struct Crc16Reader<R> {
    inner: R,
    crc: Crc16,
    expected_crc: Option<u16>,
    /// Bytes that still have to come.
    left: u64,
    finished: bool,
}

impl<R> fmt::Debug for Crc16Reader<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Crc16Reader")
            .field("left", &self.left)
            .finish_non_exhaustive()
    }
}

impl<R: Read> Crc16Reader<R> {
    /// Expect exactly `size` bytes, and their checksum if the archive has one.
    pub fn new(inner: R, size: u64, crc: Option<u16>) -> Self {
        Crc16Reader {
            inner,
            crc: Crc16::default(),
            expected_crc: crc,
            left: size,
            finished: false,
        }
    }

    fn verify(&self) -> Result<(), Error> {
        if self.left > 0 {
            return Err(Error::truncated(format!(
                "entry ends {} bytes before its recorded size",
                self.left
            )));
        }
        let actual = self.crc.value();
        match self.expected_crc {
            Some(expected) if expected != actual => Err(Error::checksum(format!(
                "CRC-16 is {actual:04x} but should be {expected:04x}"
            ))),
            _ => Ok(()),
        }
    }
}

impl<R: Read> Read for Crc16Reader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.finished || buf.is_empty() {
            return Ok(0);
        }
        let n = self.inner.read(buf)?;
        if n == 0 {
            self.finished = true;
            self.verify()?;
            return Ok(0);
        }
        let Some(left) = self.left.checked_sub(n as u64) else {
            self.finished = true;
            return Err(Error::corrupt("entry is larger than its recorded size").into());
        };
        self.left = left;
        self.crc.update(&buf[..n]);
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use babydeer_core::ErrorCode;

    use super::*;

    #[test]
    fn known_values() {
        assert_eq!(crc16(b"123456789"), 0xbb3d);
        assert_eq!(crc16(b""), 0);
        // Every split of the input must give the same result.
        let data: Vec<u8> = (0..40u32).map(|i| (i * i * 37) as u8).collect();
        let whole = crc16(&data);
        for at in 0..data.len() {
            let mut crc = Crc16::default();
            crc.update(&data[..at]);
            crc.update(&data[at..]);
            assert_eq!(crc.value(), whole, "split at {at}");
        }
    }

    #[test]
    fn reader_reports_each_problem() {
        let check = |size, crc| {
            let mut out = Vec::new();
            let result = Crc16Reader::new(&b"123456789"[..], size, crc).read_to_end(&mut out);
            result.map_err(|e| Error::from(e).code())
        };
        assert_eq!(check(9, Some(0xbb3d)), Ok(9));
        assert_eq!(check(9, None), Ok(9));
        assert_eq!(check(9, Some(1)), Err(ErrorCode::ChecksumMismatch));
        assert_eq!(check(10, None), Err(ErrorCode::Truncated));
        assert_eq!(check(8, None), Err(ErrorCode::Corrupt));
    }
}
