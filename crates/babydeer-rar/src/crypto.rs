//! Keys, ciphers and keyed checksums.
//!
//! **RAR 1** uses one of two byte streams, see [`rar1`].
//!
//! **RAR 2** uses a proprietary block cipher, see [`rar20`].
//!
//! **RAR 3 and 4** use AES-128 in CBC mode. Key and initialisation vector come
//! from one run of SHA-1 over 2^18 repetitions of
//!
//! ```text
//! password in UTF-16LE | salt (8 bytes) | number of the repetition (3 bytes)
//! ```
//!
//! The first 16 bytes of the result, taken as four big-endian words and written
//! in little-endian order, are the key. Whenever another 2^14 repetitions begin,
//! the last byte of the digest up to and including the first of them is a byte
//! of the vector. Nothing in the format tells whether a password is correct.
//!
//! With 29 characters and more, a side effect of the original program becomes
//! part of the algorithm. It hashes blocks of 64 bytes where they lie if they
//! are not split, and like the well-known SHA-1 code of Steve Reid it uses that
//! place for the message schedule. The next repetition starts with what is left
//! there: the last 16 words of the schedule in little-endian order.
//!
//! **RAR 5** uses AES-256 in CBC mode with PBKDF2-HMAC-SHA256 and a salt of 16
//! bytes. The number of rounds is a power of two. After the rounds for the key,
//! 16 more yield a key for checksums and another 16 a value that tells whether
//! the password is correct; the archive holds this value, folded to 8 bytes, and
//! the first 4 bytes of its SHA-256 to detect damage. Checksums of encrypted
//! data would tell something about it, so they are usually replaced by an HMAC
//! of the checksum, folded to 4 bytes in the case of CRC-32.
//!
//! The AES versions ignore what follows the first 127 characters of a password.
//!
//! The facts come from RARLAB's description of RAR 5.0 and from rardecode
//! (<https://github.com/nwaples/rardecode>, BSD-2-Clause); what is said about
//! long passwords comes from experiments with RAR 3.0 to 5.0.

mod rar1;
mod rar20;

use std::{
    fmt,
    io::{self, Read},
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

use aes::{
    Aes128Dec, Aes256Dec,
    cipher::{Array, BlockCipherDecrypt, KeyInit},
};
use babydeer_core::{Ctx, Error, Password, Result};
use hmac::{Hmac, Mac};
use sha1::{Digest, Sha1};
use sha2::Sha256;
use zeroize::Zeroizing;

use self::{rar1::Rar1, rar20::Rar20};
use crate::reader::Verdict;

pub(crate) const BLOCK: usize = 16;

/// Parameters of a RAR 5 key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Kdf5 {
    /// Binary logarithm of the number of rounds.
    pub rounds: u8,
    pub salt: [u8; 16],
}

impl Kdf5 {
    /// More rounds would take minutes; no version of RAR uses that many.
    const MAX_ROUNDS: u8 = 24;
}

pub(crate) struct Keys5 {
    pub cipher: Zeroizing<[u8; 32]>,
    /// Turns checksums into something that says nothing about the data.
    pub checksum: Zeroizing<[u8; 32]>,
    /// Compared with a value in the archive.
    pub check: [u8; 8],
}

impl Keys5 {
    fn derive(password: &Password, kdf: Kdf5, ctx: &Ctx) -> Result<Self> {
        if kdf.rounds > Kdf5::MAX_ROUNDS {
            return Err(Error::unsupported_method(format!(
                "the key needs 2^{} rounds of hashing",
                kdf.rounds
            )));
        }
        let keyed = hmac(password.as_bytes());
        let mut first = keyed.clone();
        first.update(&kdf.salt);
        first.update(&[0, 0, 0, 1]);
        let mut last: [u8; 32] = first.finalize().into_bytes().into();
        let mut sum = Zeroizing::new(last);
        let mut run = |rounds: u32| -> Result<Zeroizing<[u8; 32]>> {
            for round in 0..rounds {
                if round % (1 << 14) == 0 {
                    ctx.check_cancelled()?;
                }
                let mut next = keyed.clone();
                next.update(&last);
                last = next.finalize().into_bytes().into();
                for (sum, byte) in sum.iter_mut().zip(last) {
                    *sum ^= byte;
                }
            }
            Ok(sum.clone())
        };
        let cipher = run((1 << kdf.rounds) - 1)?;
        let checksum = run(16)?;
        let mut check = [0; 8];
        for (i, byte) in run(16)?.iter().enumerate() {
            check[i % 8] ^= byte;
        }
        Ok(Keys5 {
            cipher,
            checksum,
            check,
        })
    }

    /// The stored form of a CRC-32.
    pub fn keyed_crc32(&self, crc: u32) -> u32 {
        let mut mac = hmac(&*self.checksum);
        mac.update(&crc.to_le_bytes());
        let mut folded = [0; 4];
        for (i, byte) in mac.finalize().into_bytes().iter().enumerate() {
            folded[i % 4] ^= byte;
        }
        u32::from_le_bytes(folded)
    }

    /// The stored form of a BLAKE2sp digest.
    pub fn keyed_digest(&self, digest: &[u8; 32]) -> [u8; 32] {
        let mut mac = hmac(&*self.checksum);
        mac.update(digest);
        mac.finalize().into_bytes().into()
    }
}

fn hmac(key: &[u8]) -> Hmac<Sha256> {
    Hmac::new_from_slice(key).expect("HMAC takes keys of any length")
}

/// The value in an archive that tells whether a password is correct, or `None`
/// if its own checksum is wrong.
pub(crate) fn password_check(stored: [u8; 12]) -> Option<[u8; 8]> {
    let (value, sum) = stored.split_first_chunk::<8>()?;
    Sha256::digest(value).starts_with(sum).then_some(*value)
}

/// The update for a single byte of reflected CRC-32 starting with zero.
fn crc(byte: u8) -> u32 {
    static TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut value = i as u32;
            let mut n = 8;
            while n > 0 {
                value = (value >> 1) ^ (0xedb8_8320 * (value & 1));
                n -= 1;
            }
            table[i] = value;
            i += 1;
        }
        table
    };
    TABLE[usize::from(byte)]
}

/// Which pre-AES algorithm the file uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Legacy {
    Rar13,
    Rar15,
    Rar20,
}

pub(crate) struct LegacyKeys {
    cipher: LegacyCipher,
    pub verdict: OnceLock<Verdict>,
}

#[derive(Clone)]
pub(crate) enum LegacyCipher {
    Stream(Rar1),
    Block(Box<Rar20>),
}

impl LegacyKeys {
    pub fn start(&self) -> FileCipher {
        FileCipher::Legacy(self.cipher.clone())
    }
}

pub(crate) struct Keys3 {
    pub key: Zeroizing<[u8; 16]>,
    pub iv: [u8; 16],
    /// Whether these are the right ones, once somebody has tried.
    pub verdict: OnceLock<Verdict>,
}

impl Keys3 {
    const ROUNDS: u32 = 1 << 18;
    const ROUNDS_PER_IV_BYTE: u32 = Self::ROUNDS / 16;

    fn derive(password: &Password, salt: Option<[u8; 8]>) -> Self {
        let mut secret = password.to_utf16le();
        secret.extend(salt.iter().flatten());
        let (digest, iv) = if secret.len() <= SHA1_BLOCK {
            Self::hash(&secret)
        } else {
            Self::hash_in_place(&mut secret)
        };
        let mut key = Zeroizing::new([0; 16]);
        let words = digest.as_chunks::<4>().0;
        for (out, word) in key.as_chunks_mut().0.iter_mut().zip(words) {
            *out = u32::from_be_bytes(*word).to_le_bytes();
        }
        Keys3 {
            key,
            iv,
            verdict: OnceLock::new(),
        }
    }

    fn hash(secret: &[u8]) -> ([u8; 20], [u8; 16]) {
        /// Repetitions hashed with one call.
        const BATCH: u32 = 64;
        let len = secret.len() + 3;
        let mut unit = Zeroizing::new(secret.to_vec());
        unit.resize(len, 0);
        let mut batch = Zeroizing::new(unit.repeat(BATCH as usize));
        let mut hash = Sha1::new();
        let mut iv = [0; 16];
        for start in (0..Self::ROUNDS).step_by(BATCH as usize) {
            for (i, unit) in batch.chunks_exact_mut(len).enumerate() {
                let number = (start + i as u32).to_le_bytes();
                unit[len - 3..].copy_from_slice(&number[..3]);
            }
            if start % Self::ROUNDS_PER_IV_BYTE == 0 {
                let mut hash = hash.clone();
                hash.update(&batch[..len]);
                iv[(start / Self::ROUNDS_PER_IV_BYTE) as usize] = hash.finalize()[19];
            }
            hash.update(&*batch);
        }
        (hash.finalize().into(), iv)
    }

    /// The same with the side effect on long passwords.
    fn hash_in_place(secret: &mut [u8]) -> ([u8; 20], [u8; 16]) {
        let mut hash = Sha1::new();
        let mut iv = [0; 16];
        let mut hashed = 0;
        for round in 0..Self::ROUNDS {
            hash.update(&*secret);
            let split = SHA1_BLOCK - hashed % SHA1_BLOCK;
            let whole = secret.get_mut(split..).unwrap_or_default();
            for block in whole.as_chunks_mut::<SHA1_BLOCK>().0 {
                leave_schedule(block);
            }
            hash.update(&round.to_le_bytes()[..3]);
            hashed += secret.len() + 3;
            if round % Self::ROUNDS_PER_IV_BYTE == 0 {
                iv[(round / Self::ROUNDS_PER_IV_BYTE) as usize] = hash.clone().finalize()[19];
            }
        }
        (hash.finalize().into(), iv)
    }
}

const SHA1_BLOCK: usize = 64;

/// Replace a block by the last 16 words of its message schedule.
fn leave_schedule(block: &mut [u8; SHA1_BLOCK]) {
    let bytes = block.as_chunks_mut::<4>().0;
    let mut words = [0; 16];
    for (word, bytes) in words.iter_mut().zip(&*bytes) {
        *word = u32::from_be_bytes(*bytes);
    }
    for i in 16..80 {
        let word = words[(i - 3) % 16] ^ words[(i - 8) % 16] ^ words[(i - 14) % 16] ^ words[i % 16];
        words[i % 16] = word.rotate_left(1);
    }
    for (bytes, word) in bytes.iter_mut().zip(words) {
        *bytes = word.to_le_bytes();
    }
}

/// The part of a password that RAR uses.
fn shorten(password: &Password) -> Option<Password> {
    const MAX_CHARS: usize = 127;
    let (end, _) = password.as_str().char_indices().nth(MAX_CHARS)?;
    Some(Password::new(&password.as_str()[..end]))
}

/// Remembers derived keys, because deriving them is slow on purpose and most
/// files of an archive share them.
pub(crate) struct KeyStore {
    legacy: Cache<(Legacy, usize), LegacyKeys>,
    rar3: Cache<Option<[u8; 8]>, Keys3>,
    rar5: Cache<Kdf5, Keys5>,
    /// Passwords that have opened encrypted headers. RAR uses the same one for
    /// the files then.
    trusted: Mutex<Vec<Password>>,
}

type Cache<I, K> = Mutex<Vec<(Password, I, Arc<K>)>>;

impl KeyStore {
    /// Archives with more salts than this are possible but not worth the memory.
    const MAX_KEYS: usize = 256;

    pub fn new() -> Self {
        KeyStore {
            legacy: Mutex::default(),
            rar3: Mutex::default(),
            rar5: Mutex::default(),
            trusted: Mutex::default(),
        }
    }

    pub fn trust(&self, password: &Password) {
        let mut trusted = self.trusted.lock().unwrap_or_else(PoisonError::into_inner);
        if !trusted.contains(password) {
            trusted.push(password.clone());
        }
    }

    pub fn is_trusted(&self, password: &Password) -> bool {
        let trusted = self.trusted.lock().unwrap_or_else(PoisonError::into_inner);
        trusted.contains(password)
    }

    /// The same password can have different byte values in different code pages.
    pub fn legacy(
        &self,
        method: Legacy,
        password: &Password,
        encoding: usize,
        bytes: &[u8],
    ) -> Arc<LegacyKeys> {
        let id = (method, encoding);
        find(&self.legacy, password, &id).unwrap_or_else(|| {
            let cipher = match method {
                Legacy::Rar13 => LegacyCipher::Stream(Rar1::early(bytes)),
                Legacy::Rar15 => LegacyCipher::Stream(Rar1::later(bytes)),
                Legacy::Rar20 => LegacyCipher::Block(Box::new(Rar20::new(bytes))),
            };
            let keys = LegacyKeys {
                cipher,
                verdict: OnceLock::new(),
            };
            remember(&self.legacy, password, id, Arc::new(keys))
        })
    }

    pub fn rar3(&self, password: &Password, salt: Option<[u8; 8]>) -> Arc<Keys3> {
        find(&self.rar3, password, &salt).unwrap_or_else(|| {
            let short = shorten(password);
            let keys = Arc::new(Keys3::derive(short.as_ref().unwrap_or(password), salt));
            remember(&self.rar3, password, salt, keys)
        })
    }

    pub fn rar5(&self, password: &Password, kdf: Kdf5, ctx: &Ctx) -> Result<Arc<Keys5>> {
        if let Some(keys) = find(&self.rar5, password, &kdf) {
            return Ok(keys);
        }
        let short = shorten(password);
        let keys = Keys5::derive(short.as_ref().unwrap_or(password), kdf, ctx)?;
        let keys = Arc::new(keys);
        Ok(remember(&self.rar5, password, kdf, keys))
    }
}

impl fmt::Debug for KeyStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("KeyStore(***)")
    }
}

fn find<I: PartialEq, K>(cache: &Cache<I, K>, password: &Password, id: &I) -> Option<Arc<K>> {
    let cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
    let found = cache.iter().find(|(p, i, _)| i == id && p == password);
    found.map(|(_, _, keys)| Arc::clone(keys))
}

fn remember<I, K>(cache: &Cache<I, K>, password: &Password, id: I, keys: Arc<K>) -> Arc<K> {
    let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
    if cache.len() >= KeyStore::MAX_KEYS {
        cache.remove(0);
    }
    cache.push((password.clone(), id, Arc::clone(&keys)));
    keys
}

/// A block cipher in CBC mode.
pub(crate) struct Cbc {
    cipher: Cipher,
    previous: [u8; BLOCK],
}

enum Cipher {
    Aes128(Box<Aes128Dec>),
    Aes256(Box<Aes256Dec>),
}

impl Cbc {
    pub fn aes128(key: &[u8; 16], iv: [u8; BLOCK]) -> Self {
        Cbc {
            cipher: Cipher::Aes128(Box::new(Aes128Dec::new(key.into()))),
            previous: iv,
        }
    }

    pub fn aes256(key: &[u8; 32], iv: [u8; BLOCK]) -> Self {
        Cbc {
            cipher: Cipher::Aes256(Box::new(Aes256Dec::new(key.into()))),
            previous: iv,
        }
    }

    pub fn decrypt(&mut self, data: &mut [[u8; BLOCK]]) {
        /// Blocks decrypted at once; hardware works on several in parallel.
        const BATCH: usize = 64;
        let mut encrypted = [[0; BLOCK]; BATCH];
        for blocks in data.chunks_mut(BATCH) {
            let encrypted = &mut encrypted[..blocks.len()];
            encrypted.copy_from_slice(blocks);
            let aligned = Array::cast_slice_from_core_mut(blocks);
            match &self.cipher {
                Cipher::Aes128(aes) => aes.decrypt_blocks(aligned),
                Cipher::Aes256(aes) => aes.decrypt_blocks(aligned),
            }
            for (block, encrypted) in blocks.iter_mut().zip(encrypted) {
                let block_value = u128::from_ne_bytes(*block) ^ u128::from_ne_bytes(self.previous);
                *block = block_value.to_ne_bytes();
                self.previous = *encrypted;
            }
        }
    }
}

/// Cipher state for a single member across all its volumes.
pub(crate) enum FileCipher {
    Cbc(Cbc),
    Legacy(LegacyCipher),
}

impl From<Cbc> for FileCipher {
    fn from(cbc: Cbc) -> Self {
        Self::Cbc(cbc)
    }
}

/// Decrypts what it reads.
pub(crate) struct DecryptReader<R> {
    inner: R,
    cipher: FileCipher,
    /// A decrypted block that did not fit into the caller's buffer.
    block: [u8; BLOCK],
    unread: usize,
    /// How the data ended.
    end: Option<Result<()>>,
}

impl<R> fmt::Debug for DecryptReader<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DecryptReader").finish_non_exhaustive()
    }
}

impl<R: Read> DecryptReader<R> {
    pub fn new(inner: R, cipher: impl Into<FileCipher>) -> Self {
        DecryptReader {
            inner,
            cipher: cipher.into(),
            block: [0; BLOCK],
            unread: 0,
            end: None,
        }
    }

    pub fn get_ref(&self) -> &R {
        &self.inner
    }
}

impl<R: Read> DecryptReader<R> {
    /// Read and decrypt whole blocks; `buf` holds at least one. If the data ends
    /// with an error, what is in front of it is returned first.
    fn read_blocks(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let whole = buf.len().min(256 << 10) / BLOCK * BLOCK;
        let mut len = 0;
        while len < whole && self.end.is_none() {
            match self.inner.read(&mut buf[len..whole]) {
                Ok(0) => self.end = Some(Ok(())),
                Ok(n) => len += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => self.end = Some(Err(e.into())),
            }
        }
        let (blocks, rest) = buf[..len].as_chunks_mut::<BLOCK>();
        if !rest.is_empty() && matches!(self.end, Some(Ok(()))) {
            let message = "the encrypted data ends in the middle of a block";
            self.end = Some(Err(Error::truncated(message)));
        }
        match &mut self.cipher {
            FileCipher::Cbc(cbc) => cbc.decrypt(blocks),
            FileCipher::Legacy(LegacyCipher::Block(rar)) => rar.decrypt(blocks),
            FileCipher::Legacy(LegacyCipher::Stream(rar)) => rar.decrypt(blocks.as_flattened_mut()),
        }
        match &self.end {
            Some(Err(error)) if blocks.is_empty() => Err(error.clone().into()),
            _ => Ok(blocks.len() * BLOCK),
        }
    }
}

impl<R: Read> Read for DecryptReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if let FileCipher::Legacy(LegacyCipher::Stream(stream)) = &mut self.cipher {
            let len = buf.len().min(256 << 10);
            let n = self.inner.read(&mut buf[..len])?;
            stream.decrypt(&mut buf[..n]);
            return Ok(n);
        }
        if self.unread == 0 {
            if buf.len() >= BLOCK {
                return self.read_blocks(buf);
            }
            let mut block = [0; BLOCK];
            self.unread = self.read_blocks(&mut block)?;
            self.block = block;
        }
        let n = self.unread.min(buf.len());
        let from = BLOCK - self.unread;
        buf[..n].copy_from_slice(&self.block[from..from + n]);
        self.unread -= n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The official program ignores the rest, too.
    #[test]
    fn only_the_first_127_characters_count() {
        let password = |len: usize| Password::new("비".repeat(len));
        assert_eq!(shorten(&password(127)), None);
        assert_eq!(shorten(&password(128)), Some(password(127)));
        let kdf = Kdf5 {
            rounds: 1,
            salt: [7; 16],
        };
        let store = KeyStore::new();
        let check = |len| {
            store
                .rar5(&password(len), kdf, &Ctx::default())
                .unwrap()
                .check
        };
        assert_eq!(check(127), check(200));
        assert_ne!(check(126), check(127));
    }

    #[test]
    fn data_in_front_of_an_error_is_not_lost() {
        struct Broken(usize);
        impl Read for Broken {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.0 == 0 {
                    return Err(Error::corrupt("gone").into());
                }
                let n = self.0.min(buf.len()).min(7);
                buf[..n].fill(1);
                self.0 -= n;
                Ok(n)
            }
        }
        for (len, complete) in [(0, 0), (15, 0), (16, 16), (40, 32)] {
            let mut reader = DecryptReader::new(Broken(len), Cbc::aes128(&[3; 16], [4; 16]));
            let mut data = Vec::new();
            let error = Error::from(reader.read_to_end(&mut data).unwrap_err());
            assert_eq!(error.message(), "gone");
            assert_eq!(data.len(), complete);
        }
        let end = DecryptReader::new(io::repeat(1).take(20), Cbc::aes128(&[3; 16], [4; 16]))
            .read_to_end(&mut Vec::new());
        assert!(end.is_err());
    }
}
