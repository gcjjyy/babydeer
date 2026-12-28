//! Encrypted disk images.
//!
//! The image is encrypted as a whole with a random key, which is stored in encrypted form,
//! once for each password or certificate. All numbers are big-endian.
//!
//! ```text
//!  0 "encrcdsa"   8 u32 version (2)   24 u32 bits of the key (128 or 256)
//! 52 u32 length of a chunk (512)   56 u64 length of the image   64 u64 where it begins
//! 72 u32 number of keys, then for each: u32 kind (1: password), u64 position, u64 length
//! key:  8 u32 iterations   12 u32 length and 16 the salt   48 u32 length and 52 the first
//!       block of the chain   84 u32 bits and 88 u32 method for the password's key
//!      100 u32 length and 104 the encrypted key
//! ```
//!
//! PBKDF2 with HMAC-SHA1 makes a key of 24 bytes from the password. It decrypts, with
//! AES-192 or, in older images, Triple DES, what is needed for the image: the key for AES,
//! 20 bytes for HMAC-SHA1, and `CKIE` with a zero. The HMAC of the number of a chunk is the
//! first block of its chain.
//!
//! The facts are from the documentation of
//! [libmodi](https://github.com/libyal/libmodi/blob/main/documentation/Mac%20OS%20disk%20image%20types.asciidoc)
//! and from images made with `hdiutil`.

use std::sync::Arc;

use aes::cipher::{
    BlockModeDecrypt, KeyInit, KeyIvInit,
    block_padding::{NoPadding, Pkcs7},
};
use babydeer_core::{
    Error, Result,
    format::{Input, OpenOptions},
    mapped::Blocks,
    source::{SharedSource, SourceExt},
};
use hmac::{Hmac, Mac};
use sha1::Sha1;

use crate::fields::Fields;

pub(super) const MAGIC: &[u8] = b"encrcdsa";

const CHUNK_LEN: usize = 512;
/// Chunks that are decrypted together.
const BLOCK_LEN: usize = 128 * CHUNK_LEN;
const MAC_KEY_LEN: usize = 20;
/// Of all keys together. Takes about ten seconds. Macs choose what takes a fraction of one.
const MAX_ITERATIONS: u64 = 20_000_000;

type Iv = [u8; 16];

/// What the image is encrypted with.
struct Keys {
    aes: Vec<u8>,
    mac: Hmac<Sha1>,
}

/// Decrypt an image with the password of the user.
pub(super) fn open(input: &Input, options: &OpenOptions) -> Result<SharedSource> {
    const PASSWORD: u32 = 1;
    const MAX_KEYS: u32 = 64;
    const KEY_ENTRY: usize = 20;
    let file = &input.source;
    let head = file.read_up_to_at(0, 76 + MAX_KEYS as usize * KEY_ENTRY)?;
    let (version, key_bits) = (head.u32_be(8), head.u32_be(24));
    let count = head.u32_be(72);
    if version != 2 || !matches!(key_bits, 128 | 256) || head.u32_be(52) != CHUNK_LEN as u32 {
        return Err(Error::unsupported_method(
            "the disk image is encrypted in a way that is not known here",
        ));
    }
    if count > MAX_KEYS {
        return Err(Error::corrupt("the disk image has too many keys"));
    }
    let entries = (0..count as usize).map(|index| head.part(76 + KEY_ENTRY * index, KEY_ENTRY));
    let mut wrapped = Vec::new();
    for entry in entries.filter(|entry| entry.u32_be(0) == PASSWORD) {
        let key = file.read_up_to_at(entry.u64_be(4), 104 + 256)?;
        wrapped.push(Wrapped::new(&key)?);
    }
    let iterations = wrapped.iter().map(|key| u64::from(key.iterations));
    if iterations.sum::<u64>() > MAX_ITERATIONS {
        return Err(Error::limit(
            "checking a password of the disk image takes too long",
        ));
    }
    if wrapped.is_empty() {
        return Err(Error::unsupported_method(
            "the disk image can be opened with a certificate only, not with a password",
        ));
    }
    let keys = options
        .passwords
        .unlock(input.path.as_deref(), None, |password| {
            for wrapped in &wrapped {
                if let Some(keys) = wrapped.open(password.as_bytes(), key_bits as usize / 8)? {
                    return Ok(Some(keys));
                }
            }
            Ok(None)
        })?;

    let (size, start) = (head.u64_be(56), head.u64_be(64));
    let stored = file.size().saturating_sub(start);
    if size > stored {
        return Err(Error::truncated(
            "a part of the encrypted disk image is missing",
        ));
    }
    let file = Arc::clone(file);
    Ok(Arc::new(Blocks::new(size, BLOCK_LEN, move |index| {
        let at = (index * BLOCK_LEN) as u64;
        // Only the last chunk of the image can be incomplete.
        let len = (size - at).min(BLOCK_LEN as u64) as usize;
        let mut data = file.read_vec_at(start + at, len.next_multiple_of(16))?;
        for (number, chunk) in (index * BLOCK_LEN / CHUNK_LEN..).zip(data.chunks_mut(CHUNK_LEN)) {
            keys.decrypt(number as u32, chunk)?;
        }
        data.truncate(len);
        Ok(data)
    })))
}

impl Keys {
    fn decrypt(&self, number: u32, chunk: &mut [u8]) -> Result<()> {
        let mut mac = self.mac.clone();
        mac.update(&number.to_be_bytes());
        let iv: Iv = mac.finalize().into_bytes().array(0);
        let result = match self.aes.len() {
            16 => cbc::Decryptor::<aes::Aes128>::new_from_slices(&self.aes, &iv)
                .map(|d| d.decrypt_padded::<NoPadding>(chunk).is_ok()),
            _ => cbc::Decryptor::<aes::Aes256>::new_from_slices(&self.aes, &iv)
                .map(|d| d.decrypt_padded::<NoPadding>(chunk).is_ok()),
        };
        match result {
            Ok(true) => Ok(()),
            _ => Err(Error::internal("the length of a key is wrong")),
        }
    }
}

#[derive(Clone, Copy)]
enum Cipher {
    TripleDes,
    Aes,
}

/// The keys of the image, encrypted with a password.
struct Wrapped {
    iterations: u32,
    salt: Vec<u8>,
    iv: Iv,
    cipher: Cipher,
    keys: Vec<u8>,
}

impl Wrapped {
    fn new(record: &[u8]) -> Result<Self> {
        const PBKDF2: u32 = 103;
        const TRIPLE_DES: u32 = 17;
        const AES: u32 = 0x8000_0001;
        const KEY_BITS: u32 = 192;
        let broken = || Error::corrupt("a key of the encrypted disk image is damaged");
        let unknown = || {
            Error::unsupported_method("the key of the disk image is encrypted in an unknown way")
        };
        let cipher = match record.u32_be(88) {
            TRIPLE_DES => Cipher::TripleDes,
            AES => Cipher::Aes,
            _ => return Err(unknown()),
        };
        if record.u32_be(0) != PBKDF2 || record.u32_be(84) != KEY_BITS {
            return Err(unknown());
        }
        let (iterations, salt_len) = (record.u32_be(8), record.u32_be(12) as usize);
        let (iv_len, len) = (record.u32_be(48) as usize, record.u32_be(100) as usize);
        let keys = record.part(104, len);
        if iterations == 0 || salt_len > 32 || iv_len > 32 || keys.len() != len {
            return Err(broken());
        }
        let mut iv = Iv::default();
        let given = record.part(52, iv_len.min(iv.len()));
        iv[..given.len()].copy_from_slice(given);
        Ok(Wrapped {
            iterations,
            salt: record.part(16, salt_len).to_vec(),
            iv,
            cipher,
            keys: keys.to_vec(),
        })
    }

    /// `None` if the password is wrong.
    fn open(&self, password: &[u8], key_len: usize) -> Result<Option<Keys>> {
        let mut key = [0; 24];
        pbkdf2::pbkdf2_hmac::<Sha1>(password, &self.salt, self.iterations, &mut key);
        let mut keys = self.keys.clone();
        let decrypted = match self.cipher {
            Cipher::Aes => cbc::Decryptor::<aes::Aes192>::new_from_slices(&key, &self.iv)
                .ok()
                .and_then(|d| d.decrypt_padded::<Pkcs7>(&mut keys).ok()),
            Cipher::TripleDes => {
                cbc::Decryptor::<des::TdesEde3>::new_from_slices(&key, &self.iv[..8])
                    .ok()
                    .and_then(|d| d.decrypt_padded::<Pkcs7>(&mut keys).ok())
            }
        };
        // A wrong password can look right with one of 256.
        let Some(keys) = decrypted.and_then(|keys| keys.strip_suffix(b"CKIE\0")) else {
            return Ok(None);
        };
        if keys.len() != key_len + MAC_KEY_LEN {
            return Ok(None);
        }
        let (aes, mac) = keys.split_at(key_len);
        let mac = Hmac::new_from_slice(mac)
            .map_err(|_| Error::internal("the length of a key is wrong"))?;
        Ok(Some(Keys {
            aes: aes.to_vec(),
            mac,
        }))
    }
}
