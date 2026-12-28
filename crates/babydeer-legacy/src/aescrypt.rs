//! Files encrypted with AES Crypt (`name.ext.aes`).
//!
//! Such a file holds the content of a single file and nothing about it, so its name is
//! that of the encrypted file without `.aes`. Numbers are big-endian.
//!
//! ```text
//! "AES", version 0 to 3, one byte (see below)
//! version 2 and 3: extensions, each with its size u16 in front, up to one of size 0
//! version 3:       rounds u32 of the key derivation
//! first initialisation vector, 16 bytes
//! version 1 to 3:  48 bytes: the second initialisation vector and the key of the data,
//!                  encrypted with the first vector and the key made from the password;
//!                  HMAC-SHA-256 of them, 32 bytes
//! content, AES-256-CBC in blocks of 16 bytes
//! version 1 and 2: size of the last block modulo 16; version 0 has it in byte 5
//! HMAC-SHA-256 of the encrypted content, 32 bytes
//! ```
//!
//! In version 0 the content is encrypted directly with the key made from the password.
//! Version 3 fills up the last block as described in PKCS #7.
//!
//! The format is described at <https://www.aescrypt.com/aes_stream_format.html>. How
//! versions 0 to 2 make the key can be seen in pyAesCrypt by Marco Bellaccini
//! (<https://github.com/marcobellaccini/pyAesCrypt>, Apache-2.0).

use std::{
    io::{self, Read},
    path::PathBuf,
    sync::{Arc, OnceLock},
};

use aes::cipher::{Array, BlockModeDecrypt, KeyIvInit};
use babydeer_core::{
    ctx::Ctx,
    entry::{ArchiveInfo, Entry},
    error::{Error, Result},
    format::{Confidence, FormatHandler, FormatInfo, Input, OpenOptions, Probe},
    password::{Password, Passwords},
    reader::{ArchiveReader, VerifyingReader},
    source::{SharedSource, SourceCursor, SourceExt},
};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256, Sha512};
use zeroize::Zeroizing;

use crate::members::{MemberReader, Members};

static FORMAT: FormatInfo = FormatInfo {
    id: "aes",
    name: "AES Crypt",
    extensions: &["aes"],
    mime_types: &["application/x-aescrypt"],
    write: None,
};

const MAGIC: &[u8] = b"AES";
const BLOCK: usize = 16;
const MAC_LEN: usize = 32;
/// The program uses 300,000, which takes a fraction of a second.
const MAX_ROUNDS: u32 = 20_000_000;

type Decryptor = cbc::Decryptor<aes::Aes256>;

#[derive(Debug)]
pub(crate) struct AesCrypt;

impl FormatHandler for AesCrypt {
    fn formats(&self) -> &'static [FormatInfo] {
        std::slice::from_ref(&FORMAT)
    }

    fn probe(&self, probe: &Probe<'_>) -> Option<(&'static FormatInfo, Confidence)> {
        // "AES" may as well be the beginning of a text.
        let is_version = |byte: &u8| matches!(byte, 0..=3);
        if !probe.starts_with(MAGIC) || !probe.head.get(3).is_some_and(is_version) {
            return None;
        }
        let is_valid = Header::read(probe.source).is_ok();
        Some(match (is_valid, probe.has_extension(FORMAT.extensions)) {
            (true, _) => (&FORMAT, Confidence::STRONG),
            (false, true) => (&FORMAT, Confidence::WEAK),
            (false, false) => return None,
        })
    }

    fn open(
        &self,
        _format: &'static FormatInfo,
        input: Input,
        options: &OpenOptions,
        _ctx: &Ctx,
    ) -> Result<Box<dyn ArchiveReader>> {
        let header = Header::read(&input.source)?;
        let ending = input.name.len().saturating_sub(4);
        let name = match input.name.split_at_checked(ending) {
            Some((name, ending)) if !name.is_empty() && ending.eq_ignore_ascii_case(".aes") => {
                name.to_owned()
            }
            _ if input.name.is_empty() => "unnamed".into(),
            _ => format!("{}.decrypted", input.name),
        };
        let entry = Entry {
            path: name,
            size: header.last_block.map(|last| header.size(last)),
            packed_size: Some(input.source.size()),
            method: Some("AES-256".into()),
            encrypted: true,
            ..Entry::default()
        };
        let info = ArchiveInfo {
            variant: Some(format!("version {}", header.version)),
            encrypted: true,
            ..ArchiveInfo::default()
        };
        let data = Data {
            source: input.source,
            header,
            path: input.path,
            passwords: Arc::clone(&options.passwords),
            keys: OnceLock::new(),
        };
        Ok(Box::new(MemberReader::new(info, vec![entry], data)))
    }
}

struct Header {
    version: u8,
    rounds: u32,
    first_vector: [u8; BLOCK],
    /// The encrypted keys with their checksum.
    sealed: Option<([u8; 48], [u8; MAC_LEN])>,
    /// Where the content is.
    start: u64,
    len: u64,
    /// Size of the last block modulo 16, where it is not encrypted.
    last_block: Option<u8>,
    mac: [u8; MAC_LEN],
}

impl Header {
    fn read(source: &SharedSource) -> Result<Self> {
        /// More than any program writes.
        const MAX_EXTENSIONS: u64 = 1 << 20;
        let mut start = [0; 5];
        source.read_exact_at(0, &mut start)?;
        let [magic @ .., version, reserved] = start;
        if magic != *MAGIC {
            return Err(Error::corrupt("the file is not encrypted with AES Crypt"));
        }
        if version > 3 {
            let message = format!("version {version} of AES Crypt files is not supported");
            return Err(Error::unsupported_method(message));
        }
        let mut at = 5;
        if version >= 2 {
            loop {
                let mut len = [0; 2];
                source.read_exact_at(at, &mut len)?;
                let len = u64::from(u16::from_be_bytes(len));
                at += 2 + len;
                if len == 0 {
                    break;
                }
                if at > MAX_EXTENSIONS {
                    return Err(Error::corrupt("the header is too large"));
                }
            }
        }
        let mut rounds = [0; 4];
        if version == 3 {
            source.read_exact_at(at, &mut rounds)?;
            at += 4;
        }
        let mut first_vector = [0; BLOCK];
        source.read_exact_at(at, &mut first_vector)?;
        at += BLOCK as u64;
        let mut sealed = None;
        if version >= 1 {
            let (mut keys, mut mac) = ([0; 48], [0; MAC_LEN]);
            source.read_exact_at(at, &mut keys)?;
            source.read_exact_at(at + 48, &mut mac)?;
            at += 80;
            sealed = Some((keys, mac));
        }

        let has_size = matches!(version, 1 | 2);
        let trailer = MAC_LEN as u64 + u64::from(has_size);
        let len = source.size().checked_sub(at + trailer);
        let len = len.filter(|len| len % BLOCK as u64 == 0 && (version < 3 || *len > 0));
        let len = len.ok_or_else(|| Error::truncated("a part of the file is missing"))?;
        let mut last_block = [reserved];
        if has_size {
            source.read_exact_at(at + len, &mut last_block)?;
        }
        let mut mac = [0; MAC_LEN];
        source.read_exact_at(source.size() - MAC_LEN as u64, &mut mac)?;
        Ok(Header {
            version,
            rounds: u32::from_be_bytes(rounds),
            first_vector,
            sealed,
            start: at,
            len,
            last_block: (version < 3).then_some(last_block[0] & 15),
            mac,
        })
    }

    /// Size of the content if the last block has this many bytes, modulo 16.
    fn size(&self, last_block: u8) -> u64 {
        let missing = (BLOCK as u64 - u64::from(last_block)) % BLOCK as u64;
        self.len.saturating_sub(missing)
    }

    /// The key that is made from the password.
    fn derive(&self, password: &Password, ctx: &Ctx) -> Result<Zeroizing<[u8; 32]>> {
        let mut key = Zeroizing::new([0; 32]);
        if self.version == 3 {
            if self.rounds == 0 {
                return Err(Error::corrupt("the header is invalid"));
            }
            if self.rounds > MAX_ROUNDS {
                let message = format!("the file asks for {} rounds of hashing", self.rounds);
                return Err(Error::limit(message));
            }
            pbkdf2::pbkdf2_hmac::<Sha512>(
                password.as_bytes(),
                &self.first_vector,
                self.rounds,
                &mut *key,
            );
        } else {
            let password = password.to_utf16le();
            key[..BLOCK].copy_from_slice(&self.first_vector);
            for _ in 0..8192 {
                let digest = Sha256::new().chain_update(*key).chain_update(&*password);
                *key = digest.finalize().into();
            }
        }
        ctx.check_cancelled()?;
        Ok(key)
    }
}

/// What the content is encrypted with.
struct Keys {
    vector: [u8; BLOCK],
    key: Zeroizing<[u8; 32]>,
}

struct Data {
    source: SharedSource,
    header: Header,
    path: Option<PathBuf>,
    passwords: Arc<Passwords>,
    keys: OnceLock<Keys>,
}

fn hmac(key: &[u8; 32]) -> Hmac<Sha256> {
    Hmac::new_from_slice(key).expect("HMAC takes keys of any length")
}

impl Data {
    /// The keys, if the password is right.
    fn unseal(&self, password: &Password, ctx: &Ctx) -> Result<Option<Keys>> {
        let header = &self.header;
        let key = header.derive(password, ctx)?;
        let Some((mut sealed, expected)) = header.sealed else {
            // Only the checksum of the whole content tells.
            let mut mac = hmac(&key);
            let mut data = self.source.cursor_at(header.start, header.len);
            let mut buf = vec![0; 64 * 1024];
            loop {
                ctx.check_cancelled()?;
                match data.read(&mut buf)? {
                    0 => break,
                    n => mac.update(&buf[..n]),
                }
            }
            let is_right = mac.verify_slice(&header.mac).is_ok();
            return Ok(is_right.then_some(Keys {
                vector: header.first_vector,
                key,
            }));
        };
        let mut mac = hmac(&key);
        mac.update(&sealed);
        if header.version == 3 {
            mac.update(&[3]);
        }
        if mac.verify_slice(&expected).is_err() {
            return Ok(None);
        }
        let mut cipher = Decryptor::new(&Array::from(*key), &Array::from(header.first_vector));
        cipher.decrypt_blocks(Array::slice_as_chunks_mut(&mut sealed).0);
        let mut keys = Keys {
            vector: [0; BLOCK],
            key: Zeroizing::new([0; 32]),
        };
        let (vector, data_key) = sealed.split_at(BLOCK);
        keys.vector.copy_from_slice(vector);
        keys.key.copy_from_slice(data_key);
        Ok(Some(keys))
    }
}

impl Members for Data {
    fn open<'a>(&'a self, entry: &Entry, ctx: &'a Ctx) -> Result<Box<dyn Read + 'a>> {
        let keys = match self.keys.get() {
            Some(keys) => keys,
            None => {
                let archive = self.path.as_deref();
                let keys = self
                    .passwords
                    .unlock(archive, Some(&entry.path), |p| self.unseal(p, ctx))?;
                self.keys.get_or_init(|| keys)
            }
        };
        let header = &self.header;
        let content = Content {
            input: self.source.cursor_at(header.start, header.len),
            left: header.len,
            cipher: Decryptor::new(&Array::from(*keys.key), &Array::from(keys.vector)),
            mac: Some(hmac(&keys.key)),
            expected: header.mac,
            last_block: header.last_block,
            buf: Vec::new(),
            ready: 0..0,
        };
        Ok(Box::new(VerifyingReader::new(content, entry.size, None)))
    }
}

/// Decrypts the content.
struct Content {
    input: SourceCursor,
    left: u64,
    cipher: Decryptor,
    /// Taken away once it has been compared.
    mac: Option<Hmac<Sha256>>,
    expected: [u8; MAC_LEN],
    last_block: Option<u8>,
    buf: Vec<u8>,
    ready: std::ops::Range<usize>,
}

impl Content {
    fn fill(&mut self) -> Result<()> {
        const STEP: usize = 64 * 1024;
        let len = usize::try_from(self.left).map_or(STEP, |left| left.min(STEP));
        self.buf.resize(len, 0);
        self.input.read_exact(&mut self.buf)?;
        self.left -= len as u64;
        if let Some(mac) = &mut self.mac {
            mac.update(&self.buf);
        }
        let blocks = Array::slice_as_chunks_mut(&mut self.buf).0;
        self.cipher.decrypt_blocks(blocks);
        self.ready = 0..len;
        if self.left > 0 {
            return Ok(());
        }
        if let Some(mac) = self.mac.take()
            && mac.verify_slice(&self.expected).is_err()
        {
            return Err(Error::checksum(
                "the authentication code of the file is wrong",
            ));
        }
        let filling = match self.last_block {
            // An empty file has no blocks, and some programs write a size nevertheless.
            _ if len == 0 => 0,
            Some(last) => (BLOCK - usize::from(last)) % BLOCK,
            None => usize::from(self.buf.last().copied().unwrap_or(0)),
        };
        let content = len.checked_sub(filling);
        let is_valid = self.last_block.is_some() || (1..=BLOCK).contains(&filling);
        let content = content.filter(|_| is_valid);
        self.ready = 0..content.ok_or_else(|| Error::corrupt("the last block is invalid"))?;
        Ok(())
    }
}

impl Read for Content {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        // An empty file has a checksum, too.
        while self.ready.is_empty() && (self.left > 0 || self.mac.is_some()) {
            self.fill()?;
        }
        let ready = &self.buf[self.ready.clone()];
        let n = ready.len().min(buf.len());
        buf[..n].copy_from_slice(&ready[..n]);
        self.ready.start += n;
        Ok(n)
    }
}
