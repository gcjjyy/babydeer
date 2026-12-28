//! What is packed in BinHex 4.0: a file of the old Macintosh with its two parts.
//!
//! Behind the length of the name (one byte) and the name come a zero byte, type and
//! creator with four letters each, flags u16, the sizes of the data and of the resource
//! fork u32, and a checksum u16. Both forks follow, each with a checksum behind it.
//! Numbers are big-endian. The checksum is CRC-16/XMODEM.

use std::io::{self, Read};

use babydeer_core::{
    error::{Error, Result},
    source::SharedSource,
};

use super::decode::BinHex;
use crate::unpack::{Rle90, Unpacked};
use babydeer_core::source::SourceExt;

#[derive(Debug, Clone)]
pub(super) struct Header {
    pub name: Vec<u8>,
    pub data_size: u32,
    pub resource_size: u32,
}

fn update_crc(crc: u16, bytes: &[u8]) -> u16 {
    bytes.iter().fold(crc, |crc, &byte| {
        (0..8).fold(crc ^ u16::from(byte) << 8, |crc, _| {
            crc << 1 ^ if crc & 0x8000 != 0 { 0x1021 } else { 0 }
        })
    })
}

/// The unpacked content behind the header.
pub(super) fn open(text: &SharedSource) -> Result<(Header, impl Read + use<>)> {
    let packed = Unpacked::new(BinHex::new(text.cursor()));
    let mut data = Unpacked::new(Rle90::new(packed));
    let mut len = [0];
    data.read_exact(&mut len)?;
    let name_len = usize::from(len[0]);
    let mut rest = vec![0; name_len + 21];
    data.read_exact(&mut rest)?;
    let (fields, stored) = rest.split_at(name_len + 19);
    let crc = update_crc(update_crc(0, &len), fields);
    if crc.to_be_bytes() != *stored {
        return Err(Error::corrupt("the header of the encoded file is damaged"));
    }
    let (name, fields) = fields.split_at(name_len);
    let number = |at: usize| u32::from_be_bytes([0, 1, 2, 3].map(|i| fields[at + i]));
    let header = Header {
        name: name.to_vec(),
        data_size: number(11),
        resource_size: number(15),
    };
    Ok((header, data))
}

/// Reads a fork and compares its checksum.
pub(super) struct Fork<R> {
    pub input: R,
    pub left: u64,
    pub crc: u16,
    pub is_checked: bool,
}

impl<R: Read> Fork<R> {
    pub fn new(input: R, size: u64) -> Self {
        Fork {
            input,
            left: size,
            crc: 0,
            is_checked: false,
        }
    }
}

impl<R: Read> Read for Fork<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.is_checked {
            return Ok(0);
        }
        if self.left == 0 {
            self.is_checked = true;
            let mut stored = [0; 2];
            self.input.read_exact(&mut stored)?;
            if stored != self.crc.to_be_bytes() {
                return Err(Error::checksum("the encoded file has the wrong checksum").into());
            }
            return Ok(0);
        }
        let len = usize::try_from(self.left).map_or(buf.len(), |left| left.min(buf.len()));
        let n = self.input.read(&mut buf[..len])?;
        if n == 0 {
            return Err(Error::truncated("the encoded file is incomplete").into());
        }
        self.crc = update_crc(self.crc, &buf[..n]);
        self.left -= n as u64;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn checksum() {
        assert_eq!(super::update_crc(0, b"123456789"), 0x31c3);
    }
}
