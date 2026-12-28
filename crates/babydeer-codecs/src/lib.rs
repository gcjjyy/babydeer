//! Algorithms used by more than one archive format.
//!
//! Everything here works on plain readers, writers and byte slices and knows
//! nothing about containers. Decoders accept arbitrary input: they return errors
//! but never panic, and only allocate what the caller allowed.

pub mod ace;
pub mod adc;
pub mod azo;
pub mod bzip2;
pub mod crc16;
pub mod deflate;
pub mod dlz;
mod history;
pub mod incompressible;
pub mod lea;
pub mod lz4;
pub mod lzbitmap;
pub mod lzfse;
pub mod lzh;
pub mod lzma2;
pub mod lzms;
pub mod lzo;
pub mod lzx;
mod output;
pub mod parts;
pub mod pbzx;
pub mod pkzip;
mod prefix;
pub mod quantum;
pub mod winzip_aes;
mod words;
pub mod xpress;
pub mod xz;
pub mod zipcrypto;
pub mod zstd;

use std::io;

use babydeer_core::{Error, ErrorCode};

/// How many bytes behind packed data [`is_padding`] has to see.
pub const PADDING_LEN: usize = (1 << 20) + 1;

/// Whether `rest`, which is what follows packed data, only fills up the last block of a
/// tape or a disk. More zeros than that are rather a part that was never downloaded.
pub fn is_padding(rest: &[u8]) -> bool {
    rest.len() < PADDING_LEN && rest.iter().all(|byte| *byte == 0)
}

/// Fill `buf` with random bytes from the operating system.
pub fn random_bytes(buf: &mut [u8]) -> io::Result<()> {
    getrandom::fill(buf).map_err(|e| io::Error::other(format!("no random numbers: {e}")))
}

fn truncated() -> io::Error {
    Error::new(ErrorCode::Truncated, "unexpected end of encrypted data").into()
}

#[cfg(test)]
mod test_support {
    pub const PLAIN: &[u8] = b"The quick brown fox jumps over the lazy dog. 0123456789";

    pub fn unhex(text: &str) -> Vec<u8> {
        let digits: Vec<u8> = text
            .chars()
            .map(|c| c.to_digit(16).expect("a hex digit") as u8)
            .collect();
        digits
            .chunks(2)
            .map(|pair| pair[0] << 4 | pair[1])
            .collect()
    }
}
