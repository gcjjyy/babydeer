//! Password-based authenticated encryption as specified by WinZip (AE-1, AE-2).
//!
//! PBKDF2-HMAC-SHA1 with 1000 rounds turns the password and a random salt into a
//! cipher key, an authentication key and a two-byte verifier. The data is
//! encrypted in counter mode with a little-endian counter starting at one. The
//! first ten bytes of an HMAC-SHA1 over the ciphertext follow.
//!
//! ```text
//! salt (half the key length) | verifier (2) | ciphertext | MAC (10)
//! ```
//!
//! EGG uses the same construction, also with the LEA cipher, so the block cipher
//! is exchangeable. It keeps salt, verifier and authentication code apart from
//! the ciphertext, see [`Encryptor`].

use std::{
    fmt,
    io::{self, Read, Write},
};

use aes::cipher::{Array, BlockCipherEncrypt, KeyInit};
use babydeer_core::{Error, ErrorCode};
use hmac::{Hmac, Mac};
use sha1::Sha1;
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

pub const VERIFIER_LEN: usize = 2;
pub const MAC_LEN: usize = 10;

const ROUNDS: u32 = 1000;
const BLOCK: usize = 16;
/// Blocks encrypted at once; hardware works on several in parallel.
const BATCH: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySize {
    Bits128,
    Bits192,
    Bits256,
}

impl KeySize {
    pub const fn key_len(self) -> usize {
        match self {
            KeySize::Bits128 => 16,
            KeySize::Bits192 => 24,
            KeySize::Bits256 => 32,
        }
    }

    pub const fn salt_len(self) -> usize {
        self.key_len() / 2
    }

    /// Bytes in front of the ciphertext.
    pub const fn header_len(self) -> usize {
        self.salt_len() + VERIFIER_LEN
    }

    /// Bytes by which encryption makes data longer.
    pub const fn overhead(self) -> usize {
        self.header_len() + MAC_LEN
    }
}

/// A keyed block cipher with 128-bit blocks.
pub trait BlockEncrypt: Send {
    fn encrypt_blocks(&self, blocks: &mut [[u8; 16]]);

    /// How the blocks of the key stream are numbered.
    fn counter(&self) -> Counter {
        Counter::LittleEndianFromOne
    }
}

/// What a cipher encrypts to get its key stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Counter {
    /// 1, 2, 3... with the lowest byte first, as specified by WinZip.
    LittleEndianFromOne,
    /// 0, 1, 2... with the highest byte first.
    BigEndianFromZero,
}

/// Creates a cipher from a key of 16, 24 or 32 bytes.
pub type NewCipher = fn(key: &[u8]) -> Box<dyn BlockEncrypt>;

/// The cipher used by ZIP.
pub fn aes(key: &[u8]) -> Box<dyn BlockEncrypt> {
    struct Aes<C>(C);
    impl<C> BlockEncrypt for Aes<C>
    where
        C: BlockCipherEncrypt<BlockSize = aes::cipher::consts::U16> + Send,
    {
        fn encrypt_blocks(&self, blocks: &mut [[u8; 16]]) {
            self.0
                .encrypt_blocks(Array::cast_slice_from_core_mut(blocks));
        }
    }
    const LENGTH: &str = "the key length matches the cipher";
    match key.len() {
        16 => Box::new(Aes(aes::Aes128::new_from_slice(key).expect(LENGTH))),
        24 => Box::new(Aes(aes::Aes192::new_from_slice(key).expect(LENGTH))),
        _ => Box::new(Aes(aes::Aes256::new_from_slice(key).expect(LENGTH))),
    }
}

/// Everything derived from a password and a salt.
pub struct Keys {
    stream: KeyStream,
    mac: Hmac<Sha1>,
    verifier: [u8; VERIFIER_LEN],
}

impl Keys {
    pub fn derive(password: &[u8], salt: &[u8], size: KeySize, cipher: NewCipher) -> Self {
        let key_len = size.key_len();
        let mut derived = Zeroizing::new(vec![0; 2 * key_len + VERIFIER_LEN]);
        pbkdf2::pbkdf2_hmac::<Sha1>(password, salt, ROUNDS, &mut derived);
        let (keys, verifier) = derived.split_at(2 * key_len);
        let (cipher_key, mac_key) = keys.split_at(key_len);
        Keys {
            stream: KeyStream::new(cipher(cipher_key)),
            mac: Hmac::new_from_slice(mac_key).expect("HMAC takes keys of any length"),
            verifier: [verifier[0], verifier[1]],
        }
    }

    /// Derive the keys from the header (salt and verifier) in front of the data.
    /// `None` if the password is wrong. One in 65536 wrong passwords passes.
    pub fn open(password: &[u8], header: &[u8], size: KeySize, cipher: NewCipher) -> Option<Self> {
        let (salt, verifier) = header.split_at_checked(size.salt_len())?;
        let keys = Keys::derive(password, salt, size, cipher);
        (keys.verifier == verifier).then_some(keys)
    }
}

impl fmt::Debug for Keys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Keys(***)")
    }
}

struct KeyStream {
    cipher: Box<dyn BlockEncrypt>,
    order: Counter,
    counter: u128,
    buf: Zeroizing<[[u8; BLOCK]; BATCH]>,
    used: usize,
}

impl KeyStream {
    fn new(cipher: Box<dyn BlockEncrypt>) -> Self {
        let order = cipher.counter();
        KeyStream {
            cipher,
            order,
            counter: match order {
                Counter::LittleEndianFromOne => 1,
                Counter::BigEndianFromZero => 0,
            },
            buf: Zeroizing::new([[0; BLOCK]; BATCH]),
            used: BATCH * BLOCK,
        }
    }

    fn apply(&mut self, mut data: &mut [u8]) {
        while !data.is_empty() {
            if self.used == BATCH * BLOCK {
                for block in self.buf.iter_mut() {
                    *block = match self.order {
                        Counter::LittleEndianFromOne => self.counter.to_le_bytes(),
                        Counter::BigEndianFromZero => self.counter.to_be_bytes(),
                    };
                    self.counter = self.counter.wrapping_add(1);
                }
                self.cipher.encrypt_blocks(&mut self.buf[..]);
                self.used = 0;
            }
            let key = &self.buf.as_flattened()[self.used..];
            let n = key.len().min(data.len());
            let (now, later) = data.split_at_mut(n);
            for (byte, key) in now.iter_mut().zip(key) {
                *byte ^= key;
            }
            self.used += n;
            data = later;
        }
    }
}

/// Decrypts data and verifies its authentication code at the end.
#[derive(Debug)]
pub struct DecryptReader<R> {
    inner: R,
    keys: Keys,
    remaining: u64,
    verified: bool,
}

impl<R: Read> DecryptReader<R> {
    /// `inner` stands behind the verifier. `len` is the length of the ciphertext
    /// without the authentication code.
    pub fn new(inner: R, len: u64, keys: Keys) -> Self {
        DecryptReader {
            inner,
            keys,
            remaining: len,
            verified: false,
        }
    }

    fn verify(&mut self) -> io::Result<()> {
        let mut stored = [0; MAC_LEN];
        self.inner
            .read_exact(&mut stored)
            .map_err(|e| match e.kind() {
                io::ErrorKind::UnexpectedEof => crate::truncated(),
                _ => e,
            })?;
        let computed = self.keys.mac.clone().finalize().into_bytes();
        if bool::from(computed[..MAC_LEN].ct_eq(&stored)) {
            self.verified = true;
            Ok(())
        } else {
            Err(Error::new(
                ErrorCode::ChecksumMismatch,
                "the encrypted data was damaged or modified",
            )
            .into())
        }
    }
}

impl<R: Read> Read for DecryptReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 {
            if !self.verified {
                self.verify()?;
            }
            return Ok(0);
        }
        let limit = usize::try_from(self.remaining).unwrap_or(usize::MAX);
        let limit = limit.min(buf.len());
        if limit == 0 {
            return Ok(0);
        }
        let n = self.inner.read(&mut buf[..limit])?;
        if n == 0 {
            return Err(crate::truncated());
        }
        self.keys.mac.update(&buf[..n]);
        self.keys.stream.apply(&mut buf[..n]);
        self.remaining -= n as u64;
        Ok(n)
    }
}

/// Encrypts data in place, for formats that keep the salt and the authentication
/// code apart from it.
#[derive(Debug)]
pub struct Encryptor(Keys);

impl Encryptor {
    /// Also returns salt and verifier.
    pub fn new(password: &[u8], size: KeySize, cipher: NewCipher) -> io::Result<(Self, Vec<u8>)> {
        let mut header = vec![0; size.salt_len()];
        crate::random_bytes(&mut header)?;
        let keys = Keys::derive(password, &header, size, cipher);
        header.extend_from_slice(&keys.verifier);
        Ok((Encryptor(keys), header))
    }

    pub fn encrypt(&mut self, data: &mut [u8]) {
        self.0.stream.apply(data);
        self.0.mac.update(data);
    }

    /// The authentication code of everything encrypted so far.
    pub fn finish(self) -> [u8; MAC_LEN] {
        let mut code = [0; MAC_LEN];
        code.copy_from_slice(&self.0.mac.finalize().into_bytes()[..MAC_LEN]);
        code
    }
}

/// Encrypts what is written to it. Call [`EncryptWriter::finish`] at the end.
#[derive(Debug)]
pub struct EncryptWriter<W> {
    inner: W,
    encryptor: Encryptor,
    buf: Vec<u8>,
}

impl<W: Write> EncryptWriter<W> {
    /// Writes salt and verifier in front of the data.
    pub fn new(
        mut inner: W,
        password: &[u8],
        size: KeySize,
        cipher: NewCipher,
    ) -> io::Result<Self> {
        let (encryptor, header) = Encryptor::new(password, size, cipher)?;
        inner.write_all(&header)?;
        Ok(EncryptWriter {
            inner,
            encryptor,
            buf: Vec::new(),
        })
    }

    /// Write the authentication code.
    pub fn finish(mut self) -> io::Result<W> {
        self.inner.write_all(&self.encryptor.finish())?;
        Ok(self.inner)
    }
}

impl<W: Write> Write for EncryptWriter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let data = &data[..data.len().min(64 << 10)];
        self.buf.clear();
        self.buf.extend_from_slice(data);
        self.encryptor.encrypt(&mut self.buf);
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
    use crate::{
        lea::lea,
        test_support::{PLAIN, unhex},
    };

    /// Made by 7-Zip with the password "pass".
    const FOREIGN: [(KeySize, &str); 3] = [
        (
            KeySize::Bits128,
            "c01721670f629708287291bfdd637dfcb01861491491eb50a3b3df7931d74038\
             1362b52dc29ff7fe140e9ec1449d588da7bc2d560bbc8f5ec7b9993a05c6f22b\
             85e7c3665da04a3577e2cd",
        ),
        (
            KeySize::Bits192,
            "80e1ccdcb78e5ee7bacef5e188e622280854c649fd6a4737293f3fe2bd24d94e\
             7d9722ebe32cbb07a6ac454f1c0fe5631321b08d2264fc595e2b407e9083ec5c\
             244d6347883c054d0ba89fc6f7afb1",
        ),
        (
            KeySize::Bits256,
            "f9dae63fd2ebedf04555c51c898749563e5d431bd3d271433cb48a114be63aca\
             acf559b4a1b683238b54237405826fc16bcb745586edf9f2731457fff31fbedc\
             7aa6d3ba9ef03ccbad7e85988c473bdcb890a2",
        ),
    ];

    fn decrypt(password: &[u8], data: &[u8], size: KeySize) -> Option<io::Result<Vec<u8>>> {
        let (header, body) = data.split_at(size.header_len());
        let keys = Keys::open(password, header, size, aes)?;
        let len = (body.len() - MAC_LEN) as u64;
        let mut plain = Vec::new();
        Some(
            DecryptReader::new(body, len, keys)
                .read_to_end(&mut plain)
                .map(|_| plain),
        )
    }

    #[test]
    fn decrypts_foreign_data() {
        for (size, hex) in FOREIGN {
            let data = unhex(hex);
            assert_eq!(data.len(), PLAIN.len() + size.overhead());
            assert_eq!(
                decrypt(b"pass", &data, size).unwrap().unwrap(),
                PLAIN,
                "{size:?}"
            );
            assert!(decrypt(b"wrong", &data, size).is_none(), "{size:?}");
        }
    }

    #[test]
    fn notices_modification_and_truncation() {
        for (size, hex) in FOREIGN {
            let good = unhex(hex);
            for position in size.header_len()..good.len() {
                let mut bad = good.clone();
                bad[position] ^= 1;
                let error = decrypt(b"pass", &bad, size).unwrap().unwrap_err();
                assert_eq!(Error::from(error).code(), ErrorCode::ChecksumMismatch);
            }
            let (header, body) = good.split_at(size.header_len());
            let len = (body.len() - MAC_LEN) as u64;
            for cut in [0, 5, body.len() - 1] {
                let keys = Keys::open(b"pass", header, size, aes).unwrap();
                let error = DecryptReader::new(&body[..cut], len, keys)
                    .read_to_end(&mut Vec::new())
                    .unwrap_err();
                assert_eq!(Error::from(error).code(), ErrorCode::Truncated);
            }
        }
    }

    #[test]
    fn round_trip_with_uneven_writes() {
        let data: Vec<u8> = (0..300_000u32)
            .map(|i| (i.wrapping_mul(i) >> 7) as u8)
            .collect();
        for size in [KeySize::Bits128, KeySize::Bits192, KeySize::Bits256] {
            let mut writer = EncryptWriter::new(Vec::new(), b"pw", size, aes).unwrap();
            let mut rest = &data[..];
            let mut step = 1;
            while !rest.is_empty() {
                let (now, later) = rest.split_at(step.min(rest.len()));
                writer.write_all(now).unwrap();
                rest = later;
                step = step * 3 + 1;
            }
            let secret = writer.finish().unwrap();
            assert_eq!(secret.len(), data.len() + size.overhead());
            assert!(decrypt(b"pw", &secret, size).unwrap().unwrap() == data);
        }
    }

    /// Verifier, ciphertext of the bytes 0 to 39 and authentication code for the
    /// password "test1234" and the salt 0, 1, 2... They come from a separate
    /// program in Python that opens real archives made by ALZip.
    #[test]
    fn detached_data_of_egg() {
        let plain: Vec<u8> = (0..40).collect();
        let vectors: [(KeySize, NewCipher, &str, &str, &str); 4] = [
            (
                KeySize::Bits128,
                aes,
                "2c8d",
                "7ca08814d7bc689b753821db41ff506ce4630fbc9fdbd16366593592a615f5cdddf77d4f7d918a27",
                "d6cefc8fa5a1b2f6f177",
            ),
            (
                KeySize::Bits256,
                aes,
                "735f",
                "2dcced62d810e585676d6dfe00159fe9a8e9c3ec5d35089f5c0d86e1fd400d70446f5791076ff891",
                "746963e0f2ec54c0bfee",
            ),
            (
                KeySize::Bits128,
                lea,
                "2c8d",
                "2883ef3d5f1b890b08011f73df58458353fcd6ad8cc8ac2bbfc67eb7efce543a41da31b1094f6417",
                "d7807d548704fec3cdc7",
            ),
            (
                KeySize::Bits256,
                lea,
                "735f",
                "c9b058042bda1b520b607d80d4179147e25c8da9d049c00de68d4cdf13b43d0343247168fd3c2adb",
                "c45168a4fb95ac3134ef",
            ),
        ];
        for (size, cipher, verifier, ciphertext, mac) in vectors {
            let salt: Vec<u8> = (0..size.salt_len() as u8).collect();
            let header = [salt, unhex(verifier)].concat();
            let keys = Keys::open(b"test1234", &header, size, cipher).unwrap();
            let stored = unhex(&[ciphertext, mac].concat());
            let mut out = Vec::new();
            DecryptReader::new(&stored[..], plain.len() as u64, keys)
                .read_to_end(&mut out)
                .unwrap();
            assert_eq!(out, plain);

            let mut data = plain.clone();
            let (mut encryptor, header) = Encryptor::new(b"test1234", size, cipher).unwrap();
            let (first, second) = data.split_at_mut(7);
            encryptor.encrypt(first);
            encryptor.encrypt(second);
            data.extend(encryptor.finish());
            let keys = Keys::open(b"test1234", &header, size, cipher).unwrap();
            let mut out = Vec::new();
            DecryptReader::new(&data[..], plain.len() as u64, keys)
                .read_to_end(&mut out)
                .unwrap();
            assert_eq!(out, plain);
        }
    }

    #[test]
    fn empty_data_is_authenticated_too() {
        let secret = EncryptWriter::new(Vec::new(), b"pw", KeySize::Bits256, aes)
            .unwrap()
            .finish()
            .unwrap();
        assert!(
            decrypt(b"pw", &secret, KeySize::Bits256)
                .unwrap()
                .unwrap()
                .is_empty()
        );
    }
}
