//! Encryption: AES-256 in CBC mode with a key made from the password.
//!
//! The properties of the coder tell how the key is made and how the first block is
//! mixed:
//!
//! ```text
//! byte 0: bits 0-5 = c, bit 6 = v0, bit 7 = s0
//! byte 1: high half = s1, low half = v1      (both bytes absent if s0 = v0 = 0)
//! salt (s0 + s1 bytes) | initialisation vector (v0 + v1 bytes, rest zero)
//! ```
//!
//! The key is the SHA-256 of 2^c repetitions of salt, password in UTF-16 and a
//! counter of 64 bits. With c = 63 it is salt and password themselves.
//!
//! The data is filled up with zeros to a multiple of 16 bytes. There is no checksum
//! of its own, so whether a password is right only shows in what it reveals.

use std::{
    collections::HashMap,
    fmt,
    io::{self, Read},
    sync::{Arc, Mutex, PoisonError},
};

use aes::cipher::{Array, BlockModeDecrypt, BlockModeEncrypt, KeyIvInit};
use babydeer_core::{
    Ctx, Error, Password, Result,
    source::{SharedSource, Source, SourceExt},
};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

pub const BLOCK: usize = 16;

/// 2^19 rounds, as in every program that writes this format.
const USUAL_POWER: u8 = 19;
/// The key is not hashed at all.
const PLAIN_KEY: u8 = 0x3f;
/// More takes minutes, and 7-Zip refuses it as well.
const MAX_POWER: u8 = 24;

pub type Key = Zeroizing<[u8; 32]>;
type Decryptor = cbc::Decryptor<aes::Aes256>;
type Encryptor = cbc::Encryptor<aes::Aes256>;

/// The properties of an encryption coder.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Params {
    power: u8,
    salt: Vec<u8>,
    iv: [u8; BLOCK],
}

impl Params {
    pub fn parse(properties: &[u8]) -> Result<Self> {
        let damaged = || Error::corrupt("the parameters of the encryption are damaged");
        let (&first, rest) = properties.split_first().ok_or_else(damaged)?;
        let mut params = Params {
            power: first & 0x3f,
            salt: Vec::new(),
            iv: [0; BLOCK],
        };
        if params.power > MAX_POWER && params.power != PLAIN_KEY {
            return Err(Error::unsupported_method(
                "the key derivation takes unreasonably many rounds",
            ));
        }
        if first & 0xc0 == 0 {
            return if rest.is_empty() {
                Ok(params)
            } else {
                Err(damaged())
            };
        }
        let (&second, rest) = rest.split_first().ok_or_else(damaged)?;
        let salt_len = usize::from(first >> 7) + usize::from(second >> 4);
        let iv_len = usize::from(first >> 6 & 1) + usize::from(second & 0x0f);
        let (salt, iv) = rest.split_at_checked(salt_len).ok_or_else(damaged)?;
        if iv.len() != iv_len {
            return Err(damaged());
        }
        params.salt = salt.to_vec();
        params.iv[..iv_len].copy_from_slice(iv);
        Ok(params)
    }

    /// Parameters for encrypting something new. All parts of an archive may share a
    /// salt, so that the key has to be computed only once, but never the vector.
    pub fn generate(salt: &[u8; BLOCK]) -> Result<Self> {
        let mut iv = [0; BLOCK];
        babydeer_codecs::random_bytes(&mut iv)?;
        Ok(Params {
            power: USUAL_POWER,
            salt: salt.to_vec(),
            iv,
        })
    }

    pub fn to_properties(&self) -> Vec<u8> {
        let salt_bits = u8::from(!self.salt.is_empty());
        let salt_len = self.salt.len() as u8 - salt_bits;
        let mut out = vec![
            self.power | salt_bits << 7 | 1 << 6,
            salt_len << 4 | (BLOCK as u8 - 1),
        ];
        out.extend(&self.salt);
        out.extend(&self.iv);
        out
    }

    fn derive(&self, password: &Password, ctx: &Ctx) -> Result<Key> {
        /// Rounds between two looks at whether the user has cancelled.
        const STEP: u64 = 1 << 14;
        let password = password.to_utf16le();
        let mut key = Key::default();
        if self.power == PLAIN_KEY {
            let secret = self.salt.iter().chain(password.iter());
            for (byte, &secret) in key.iter_mut().zip(secret) {
                *byte = secret;
            }
            return Ok(key);
        }
        // Hashing many rounds with one call is much faster than one by one.
        let mut round = Zeroizing::new(self.salt.clone());
        round.extend_from_slice(&password);
        let counter_at = round.len();
        round.extend([0; 8]);
        let rounds = 1_u64 << self.power;
        let batch = rounds.min(64);
        let mut text = Zeroizing::new(round.repeat(batch as usize));
        let mut hash = Sha256::new();
        for first in (0..rounds).step_by(batch as usize) {
            if first % STEP == 0 {
                ctx.check_cancelled()?;
            }
            for (i, round) in text.chunks_exact_mut(round.len()).enumerate() {
                round[counter_at..].copy_from_slice(&(first + i as u64).to_le_bytes());
            }
            hash.update(&*text);
        }
        key.copy_from_slice(&hash.finalize());
        Ok(key)
    }
}

/// Keys that were computed before. That takes a good part of a second, and most
/// archives need only one for everything.
#[derive(Default)]
pub struct Keys(Mutex<KnownKeys>);

/// By number of rounds and salt.
type KnownKeys = HashMap<(u8, Vec<u8>), Vec<(Password, Arc<Key>)>>;

impl fmt::Debug for Keys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Keys")
    }
}

impl Keys {
    pub fn get(&self, password: &Password, params: &Params, ctx: &Ctx) -> Result<Arc<Key>> {
        // Others wait meanwhile, because they most likely want the same key.
        let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let same = known
            .entry((params.power, params.salt.clone()))
            .or_default();
        if let Some((_, key)) = same.iter().find(|(p, _)| p == password) {
            return Ok(Arc::clone(key));
        }
        let key = Arc::new(params.derive(password, ctx)?);
        same.push((password.clone(), Arc::clone(&key)));
        Ok(key)
    }
}

/// Read until `buf` is full or the input ends.
pub fn read_full(input: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut len = 0;
    while len < buf.len() {
        match input.read(&mut buf[len..]) {
            Ok(0) => break,
            Ok(n) => len += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(len)
}

/// Encrypted data. It can be read from anywhere, because every block only depends on
/// the one before it. What was added to fill up the last block is returned as well.
pub struct Decrypted {
    inner: SharedSource,
    key: Arc<Key>,
    iv: [u8; BLOCK],
}

impl Decrypted {
    pub fn new(inner: SharedSource, key: Arc<Key>, params: &Params) -> Self {
        Decrypted {
            inner,
            key,
            iv: params.iv,
        }
    }

    /// Decrypt whole blocks from the beginning of a block on. Returns how many bytes
    /// there are.
    fn read_blocks(&self, position: u64, buf: &mut [u8]) -> io::Result<usize> {
        let mut iv = self.iv;
        if let Some(before) = position.checked_sub(BLOCK as u64) {
            self.inner.read_exact_at(before, &mut iv)?;
        }
        let mut input = self.inner.cursor_at(position, buf.len() as u64);
        let len = read_full(&mut input, buf)?;
        let (blocks, rest) = Array::slice_as_chunks_mut(&mut buf[..len]);
        if !rest.is_empty() {
            return Err(Error::truncated("the encrypted data is incomplete").into());
        }
        Decryptor::new((&**self.key).into(), (&iv).into()).decrypt_blocks(blocks);
        Ok(len)
    }
}

impl Source for Decrypted {
    fn size(&self) -> u64 {
        self.inner.size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let size = self.size();
        if offset >= size || buf.is_empty() {
            return Ok(0);
        }
        let left = usize::try_from(size - offset).unwrap_or(usize::MAX);
        let within = (offset % BLOCK as u64) as usize;
        let start = offset - within as u64;
        if within == 0 && buf.len().min(left) >= BLOCK {
            let len = buf.len() - buf.len() % BLOCK;
            return self.read_blocks(start, &mut buf[..len]);
        }
        let mut block = [0; BLOCK];
        let len = self.read_blocks(start, &mut block)?;
        let found = block[..len].get(within..).unwrap_or_default();
        let len = found.len().min(buf.len());
        buf[..len].copy_from_slice(&found[..len]);
        Ok(len)
    }
}

/// Decrypt the last block of something, given the block before it if there is one.
pub fn decrypt_last(
    key: &Key,
    params: &Params,
    before: Option<[u8; BLOCK]>,
    block: &mut [u8; BLOCK],
) {
    let iv = before.unwrap_or(params.iv);
    let mut cipher = Decryptor::new((&**key).into(), (&iv).into());
    cipher.decrypt_block(block.into());
}

/// Encrypts something piece by piece.
pub struct Encryption {
    cipher: Encryptor,
    /// The beginning of the next block.
    rest: Vec<u8>,
}

impl Encryption {
    pub fn new(key: &Key, params: &Params) -> Self {
        Encryption {
            cipher: Encryptor::new((&**key).into(), (&params.iv).into()),
            rest: Vec::new(),
        }
    }

    /// Replace `data` by its encrypted form. Without `last` some bytes may be missing
    /// at its end, which then come with the next piece.
    pub fn encrypt(&mut self, data: &mut Vec<u8>, last: bool) {
        if !self.rest.is_empty() {
            data.splice(..0, self.rest.drain(..));
        }
        if last {
            data.resize(data.len().next_multiple_of(BLOCK), 0);
        }
        self.rest = data.split_off(data.len() - data.len() % BLOCK);
        let (blocks, _) = Array::slice_as_chunks_mut(data);
        self.cipher.encrypt_blocks(blocks);
    }
}

#[cfg(test)]
mod tests {
    use babydeer_core::{CancelToken, ErrorCode};

    use super::*;

    /// Computed with Python's hashlib from the description above.
    #[test]
    fn key_matches_an_independent_implementation() {
        let mut params = Params::parse(&[19]).unwrap();
        let key = |params: &Params| {
            let key = params
                .derive(&Password::new("pass 암호"), &Ctx::default())
                .unwrap();
            key.iter().map(|b| format!("{b:02x}")).collect::<String>()
        };
        assert_eq!(key(&params), KEY_WITHOUT_SALT);
        params.salt = b"0123456789".to_vec();
        params.power = 6;
        assert_eq!(key(&params), KEY_WITH_SALT);
        params.power = PLAIN_KEY;
        assert!(key(&params).starts_with("303132333435363738397000610073007300"));
    }

    const KEY_WITHOUT_SALT: &str =
        "1ddb21f1ce4c0f56c7cff94a159a5a31e2dd4fc8fa79e25419e9df65cceafca6";
    const KEY_WITH_SALT: &str = "89d5546bb68a2b7d212d0c0dfa33a1b78240b88df409fac5ad9c95a7affa9c76";

    #[test]
    fn properties_survive_a_round_trip() {
        let params = Params::generate(&[7; BLOCK]).unwrap();
        let bytes = params.to_properties();
        assert_eq!(bytes[..2], [0xd3, 0xff]);
        assert_eq!(Params::parse(&bytes).unwrap(), params);
        for bad in [
            &[][..],
            &[19, 0],
            &[0x53],
            &[0x53, 7, 1, 2],
            &[0xd3, 0xff, 1],
        ] {
            assert_eq!(Params::parse(bad).unwrap_err().code(), ErrorCode::Corrupt);
        }
        assert_eq!(
            Params::parse(&[25]).unwrap_err().code(),
            ErrorCode::UnsupportedMethod
        );
        // Seven bytes of a vector, the way 7-Zip shortened it for a time.
        let short = Params::parse(&[0x53, 6, 1, 2, 3, 4, 5, 6, 7]).unwrap();
        assert_eq!(short.iv, [1, 2, 3, 4, 5, 6, 7, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn data_survives_a_round_trip() {
        let ctx = Ctx::default();
        let params = Params::generate(&[1; BLOCK]).unwrap();
        let keys = Keys::default();
        let key = keys.get(&Password::new("pw"), &params, &ctx).unwrap();
        for len in [0_usize, 1, 16, 17, 70_000, 70_005] {
            let data: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            let mut encryption = Encryption::new(&key, &params);
            let mut packed = Vec::new();
            for part in data.chunks(1000) {
                let mut part = part.to_vec();
                encryption.encrypt(&mut part, false);
                packed.append(&mut part);
            }
            let mut end = Vec::new();
            encryption.encrypt(&mut end, true);
            packed.append(&mut end);
            assert_eq!(packed.len(), len.next_multiple_of(BLOCK));
            let decrypted = |packed: &[u8]| -> SharedSource {
                let packed = Arc::new(packed.to_vec());
                Arc::new(Decrypted::new(packed, Arc::clone(&key), &params))
            };
            let source = decrypted(&packed);
            let back = source.read_vec_at(0, packed.len()).unwrap();
            assert_eq!(back[..len], data);
            assert!(back[len..].iter().all(|&b| b == 0));
            // From any position, however little is asked for.
            for (at, count) in [(0, 5), (3, 1), (15, 2), (16, 16), (40, 1000), (69_990, 26)] {
                if let Some(expected) = back.get(at..at + count) {
                    let found = source.read_vec_at(at as u64, count).unwrap();
                    assert_eq!(found, expected, "{at}");
                }
            }
            if len == 17 {
                let mut last = *packed.last_chunk().unwrap();
                let before = packed[..].first_chunk().copied();
                decrypt_last(&key, &params, before, &mut last);
                assert_eq!(last, *back.last_chunk().unwrap());
                let cut = decrypted(&packed[..20]).read_vec_at(0, 20);
                assert_eq!(cut.unwrap_err().code(), ErrorCode::Truncated);
            }
        }
    }

    #[test]
    fn computing_a_key_can_be_cancelled() {
        let token = CancelToken::new();
        token.cancel();
        let ctx = Ctx::builder().cancel(token).build();
        let params = Params::parse(&[MAX_POWER]).unwrap();
        let result = Keys::default().get(&Password::new("pw"), &params, &ctx);
        assert!(result.unwrap_err().is_cancelled());
    }
}
