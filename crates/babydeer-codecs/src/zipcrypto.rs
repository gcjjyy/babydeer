//! The original PKZIP cipher ("ZipCrypto", "ZIP 2.0 encryption").
//!
//! It is weak and only offered for compatibility. ALZ and EGG use it as well.

use std::{
    fmt,
    io::{self, Read, Write},
};

use zeroize::{Zeroize, ZeroizeOnDrop};

/// Random bytes plus a check byte precede the encrypted data.
pub const HEADER_LEN: usize = 12;

#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct Keys([u32; 3]);

impl Keys {
    pub fn new(password: &[u8]) -> Self {
        let mut keys = Keys([0x1234_5678, 0x2345_6789, 0x3456_7890]);
        for &byte in password {
            keys.update(byte);
        }
        keys
    }

    /// Decrypt the header. `None` if its last byte is not `check`, which means
    /// the password is wrong. One in 256 wrong passwords passes.
    pub fn open(password: &[u8], header: &[u8; HEADER_LEN], check: u8) -> Option<Self> {
        let mut keys = Keys::new(password);
        let mut plain = *header;
        keys.decrypt(&mut plain);
        (plain[HEADER_LEN - 1] == check).then_some(keys)
    }

    /// Start encrypting. Returns the header to write in front of the data.
    pub fn create(password: &[u8], check: u8) -> io::Result<(Self, [u8; HEADER_LEN])> {
        let mut random = [0];
        crate::random_bytes(&mut random)?;
        Self::create_with_two(password, [random[0], check])
    }

    /// Like [`Keys::create`] with two check bytes, as written by ALZip.
    pub fn create_with_two(
        password: &[u8],
        check: [u8; 2],
    ) -> io::Result<(Self, [u8; HEADER_LEN])> {
        let mut header = [0; HEADER_LEN];
        crate::random_bytes(&mut header)?;
        header[HEADER_LEN - 2..].copy_from_slice(&check);
        let mut keys = Keys::new(password);
        keys.encrypt(&mut header);
        Ok((keys, header))
    }

    fn update(&mut self, plain: u8) {
        let [k0, k1, k2] = &mut self.0;
        *k0 = crc32(*k0, plain);
        *k1 = k1
            .wrapping_add(*k0 & 0xff)
            .wrapping_mul(134_775_813)
            .wrapping_add(1);
        *k2 = crc32(*k2, (*k1 >> 24) as u8);
    }

    fn stream_byte(&self) -> u8 {
        let t = (self.0[2] | 2) & 0xffff;
        (t.wrapping_mul(t ^ 1) >> 8) as u8
    }

    pub fn decrypt(&mut self, data: &mut [u8]) {
        for byte in data {
            *byte ^= self.stream_byte();
            self.update(*byte);
        }
    }

    pub fn encrypt(&mut self, data: &mut [u8]) {
        for byte in data {
            let plain = *byte;
            *byte ^= self.stream_byte();
            self.update(plain);
        }
    }
}

impl fmt::Debug for Keys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Keys(***)")
    }
}

static CRC_TABLE: [u32; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut value = i as u32;
        let mut bit = 0;
        while bit < 8 {
            value = if value & 1 == 1 {
                (value >> 1) ^ 0xedb8_8320
            } else {
                value >> 1
            };
            bit += 1;
        }
        table[i] = value;
        i += 1;
    }
    table
};

fn crc32(crc: u32, byte: u8) -> u32 {
    (crc >> 8) ^ CRC_TABLE[usize::from(crc as u8 ^ byte)]
}

/// Decrypts what it reads. The header has already been consumed.
#[derive(Debug)]
pub struct DecryptReader<R> {
    inner: R,
    keys: Keys,
}

impl<R: Read> DecryptReader<R> {
    pub fn new(inner: R, keys: Keys) -> Self {
        DecryptReader { inner, keys }
    }
}

impl<R: Read> Read for DecryptReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.keys.decrypt(&mut buf[..n]);
        Ok(n)
    }
}

/// Encrypts what is written to it. The header is up to the caller.
#[derive(Debug)]
pub struct EncryptWriter<W> {
    inner: W,
    keys: Keys,
    buf: Vec<u8>,
}

impl<W: Write> EncryptWriter<W> {
    pub fn new(inner: W, keys: Keys) -> Self {
        EncryptWriter {
            inner,
            keys,
            buf: Vec::new(),
        }
    }

    pub fn into_inner(self) -> W {
        self.inner
    }
}

impl<W: Write> Write for EncryptWriter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let data = &data[..data.len().min(64 << 10)];
        self.buf.clear();
        self.buf.extend_from_slice(data);
        self.keys.encrypt(&mut self.buf);
        // The key stream has advanced, so a partial write cannot be reported.
        self.inner.write_all(&self.buf)?;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{PLAIN, unhex};

    /// Made by Info-ZIP 3.0 with the password "pass".
    const FOREIGN: &str = "ca481edeb719715501c95c28097ef5cee9b7c6d4ab5838349f75c5dcde456cce\
                           9fe50f83345d70273bdd9f5a1f06ea48dd7a29204a20bb1c031631d844ac1305\
                           116554";

    #[test]
    fn decrypts_foreign_data() {
        let data = unhex(FOREIGN);
        let (header, data) = data.split_first_chunk().unwrap();
        // The check byte is the high byte of the modification time.
        let keys = Keys::open(b"pass", header, 0x52).unwrap();
        let mut plain = Vec::new();
        DecryptReader::new(data, keys)
            .read_to_end(&mut plain)
            .unwrap();
        assert_eq!(plain, PLAIN);
        assert!(Keys::open(b"Pass", header, 0x52).is_none());
    }

    #[test]
    fn both_check_bytes_are_the_last_of_the_header() {
        let (_, mut header) = Keys::create_with_two(b"pass", [0x12, 0x34]).unwrap();
        Keys::new(b"pass").decrypt(&mut header);
        assert_eq!(header[10..], [0x12, 0x34]);
    }

    #[test]
    fn round_trip() {
        let data: Vec<u8> = (0..200_000u32)
            .map(|i| (i.wrapping_mul(i) >> 5) as u8)
            .collect();
        let (keys, header) = Keys::create("비밀".as_bytes(), 0xa7).unwrap();
        let mut writer = EncryptWriter::new(Vec::new(), keys);
        writer.write_all(&data).unwrap();
        let secret = writer.into_inner();
        assert_ne!(secret, data);
        let keys = Keys::open("비밀".as_bytes(), &header, 0xa7).unwrap();
        let mut plain = Vec::new();
        DecryptReader::new(&secret[..], keys)
            .read_to_end(&mut plain)
            .unwrap();
        assert!(plain == data);
    }
}
