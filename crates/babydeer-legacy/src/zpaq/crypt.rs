//! Encrypted ZPAQ archives.
//!
//! Encryption covers the complete file with everything described elsewhere. It
//! starts with a random salt of 32 bytes in the clear, followed by the archive
//! encrypted with AES-256 in counter mode. The key is
//! `scrypt(SHA-256(password), salt, N = 16384, r = 8, p = 1)`, the counter blocks
//! consist of the first 8 bytes of the salt and the position in the file divided
//! by 16 as a 64 bit big-endian number. There is no check value; the password is
//! right if a block starts behind the salt.
//!
//! As nothing marks such files, zpaq never lets the salt begin like an archive.
//!
//! See `Archive` and `stretchKey` in zpaq.cpp and libzpaq.cpp (public domain,
//! <https://mattmahoney.net/zpaq/>).

use std::io;

use aes::{
    Aes256,
    cipher::{InnerIvInit, KeyInit, StreamCipher, StreamCipherSeek},
};
use babydeer_core::{
    Error, Password, Result,
    source::{SharedSource, Source},
};
use ctr::{Ctr64BE, CtrCore};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

pub const SALT_LEN: usize = 32;

#[derive(Clone)]
pub struct Cipher {
    aes: Aes256,
    nonce: [u8; 16],
}

impl std::fmt::Debug for Cipher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Cipher")
    }
}

impl Cipher {
    pub fn new(password: &Password, salt: &[u8; SALT_LEN]) -> Result<Self> {
        let hash = Zeroizing::new(<[u8; 32]>::from(Sha256::digest(password.as_bytes())));
        let mut key = Zeroizing::new([0; 32]);
        let params = scrypt::Params::new(14, 8, 1).map_err(|e| Error::internal(e.to_string()))?;
        scrypt::scrypt(&*hash, salt, &params, &mut *key)
            .map_err(|e| Error::internal(e.to_string()))?;
        let mut nonce = [0; 16];
        nonce[..8].copy_from_slice(&salt[..8]);
        Ok(Cipher {
            aes: Aes256::new(&(*key).into()),
            nonce,
        })
    }

    /// Encrypt or decrypt the bytes at `position` of the file.
    pub fn apply(&self, position: u64, data: &mut [u8]) {
        let core = CtrCore::inner_iv_init(self.aes.clone(), &self.nonce.into());
        let mut stream = Ctr64BE::from_core(core);
        stream.seek(position);
        stream.apply_keystream(data);
    }
}

/// An encrypted archive without its salt and in plain text.
#[derive(Debug)]
pub struct Decrypted {
    pub source: SharedSource,
    pub cipher: Cipher,
}

impl Source for Decrypted {
    fn size(&self) -> u64 {
        self.source.size().saturating_sub(SALT_LEN as u64)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let position = offset.saturating_add(SALT_LEN as u64);
        let count = self.source.read_at(position, buf)?;
        self.cipher.apply(position, &mut buf[..count]);
        Ok(count)
    }
}
