//! The compression methods of PKZIP before Deflate: Shrink, Reduce and Implode.
//!
//! Archives from around 1990 use them, and they are still found on old CD-ROMs. None
//! of them marks the end of the data, so the unpacked size has to be known.
//!
//! Written from sections 5.1 to 5.3 of PKWARE's
//! [APPNOTE](https://pkware.cachefly.net/webdocs/casestudies/APPNOTE.TXT).

pub mod implode;
pub mod reduce;
pub mod shrink;

use std::io::{self, BufRead, ErrorKind, Read};

use babydeer_core::Error;

/// Takes codes of up to 32 bits from a stream, least significant bit first.
#[derive(Debug)]
struct Bits<R> {
    source: R,
    /// Bits read ahead.
    waiting: u64,
    count: u32,
}

impl<R: BufRead> Bits<R> {
    fn new(source: R) -> Self {
        Bits {
            source,
            waiting: 0,
            count: 0,
        }
    }

    fn take(&mut self, len: u32) -> io::Result<u32> {
        while self.count < len {
            let byte = match self.source.fill_buf() {
                Ok([]) => return Err(Error::truncated("the packed data ends too early").into()),
                Ok([byte, ..]) => *byte,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            self.source.consume(1);
            self.waiting |= u64::from(byte) << self.count;
            self.count += 8;
        }
        let value = self.waiting & ((1 << len) - 1);
        self.waiting >>= len;
        self.count -= len;
        Ok(value as u32)
    }

    fn byte(&mut self) -> io::Result<u8> {
        self.take(8).map(|byte| byte as u8)
    }
}

/// Unpacked data, of which the end is kept because later data refers to it.
#[derive(Debug)]
struct Unpacked {
    data: Vec<u8>,
    /// How much of `data` has been handed out.
    served: usize,
    /// How much is still to be unpacked.
    missing: u64,
}

impl Unpacked {
    /// The largest distance of a repetition is 8 KiB.
    const HISTORY: usize = 8 << 10;
    const PORTION: usize = 32 << 10;

    fn new(size: u64) -> Self {
        Unpacked {
            data: Vec::new(),
            served: 0,
            missing: size,
        }
    }

    fn push(&mut self, byte: u8) {
        if self.missing > 0 {
            self.missing -= 1;
            self.data.push(byte);
        }
    }

    /// Repeat what is `distance` bytes back. There are zeros before the beginning.
    fn repeat(&mut self, distance: usize, len: usize) {
        for _ in 0..len {
            let from = self.data.len().checked_sub(distance);
            let byte = from.and_then(|at| self.data.get(at)).copied();
            self.push(byte.unwrap_or(0));
        }
    }

    /// Hand out data, calling `decode` for more when there is none.
    fn read(
        &mut self,
        buf: &mut [u8],
        mut decode: impl FnMut(&mut Self) -> io::Result<()>,
    ) -> io::Result<usize> {
        if self.served == self.data.len() {
            let old = self.data.len().saturating_sub(Self::HISTORY);
            self.data.drain(..old);
            self.served = self.data.len();
            while self.missing > 0 && self.data.len() - self.served < Self::PORTION {
                decode(self)?;
            }
        }
        let mut ready = self.data.get(self.served..).unwrap_or_default();
        let n = ready.read(buf)?;
        self.served += n;
        Ok(n)
    }
}

fn corrupt(message: &'static str) -> io::Error {
    Error::corrupt(message).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bits_come_from_the_low_end() {
        let mut bits = Bits::new(&[0b1010_0101, 0xff, 0x01][..]);
        assert_eq!(bits.take(4).unwrap(), 0b0101);
        assert_eq!(bits.take(0).unwrap(), 0);
        assert_eq!(bits.take(13).unwrap(), 0b1_1111_1111_1010);
        assert_eq!(bits.take(7).unwrap(), 0);
        assert!(bits.take(1).is_err());
    }

    #[test]
    fn repetitions_reach_back_over_portions() {
        let mut data = Unpacked::new(100_000);
        let mut out = Vec::new();
        let mut n = 0u32;
        let mut buf = [0; 777];
        loop {
            let len = data.read(&mut buf, |data| {
                if n < 256 * 32 {
                    data.push(n as u8);
                    n += 1;
                } else {
                    data.repeat(8192, 300);
                }
                Ok(())
            });
            let len = len.unwrap();
            if len == 0 {
                break;
            }
            out.extend_from_slice(&buf[..len]);
        }
        assert_eq!(out.len(), 100_000);
        assert!(out.iter().enumerate().all(|(i, &b)| b == i as u8));
        let mut data = Unpacked::new(3);
        data.push(7);
        data.repeat(2, 9);
        assert_eq!(data.data, [7, 0, 7]);
    }
}
