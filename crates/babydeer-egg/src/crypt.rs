//! Passwords, decryption and encryption.

use std::{
    io::{self, Cursor, Read},
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use babydeer_codecs::{
    lea::lea,
    winzip_aes::{self, MAC_LEN, NewCipher},
    zipcrypto,
};
use babydeer_core::{Error, Password, Result, charset::CodePage, password::Passwords};
use zeroize::Zeroizing;

use crate::{record::Cipher, scan::Encryption};

/// ALZip converts a password to the code page of the computer, which in most
/// cases is a Korean one.
const CODE_PAGES: [CodePage; 6] = [
    CodePage::KOREAN,
    CodePage::UTF_8,
    CodePage::WESTERN,
    CodePage::JAPANESE,
    CodePage::CHINESE_SIMPLIFIED,
    CodePage::CHINESE_TRADITIONAL,
];

type Bytes = Zeroizing<Vec<u8>>;

/// All byte strings that a password may have been turned into, most likely one
/// first.
fn byte_forms(password: &Password) -> Vec<Bytes> {
    let text = password.as_str();
    let mut forms: Vec<Bytes> = Vec::new();
    let mut add = |form: Vec<u8>| {
        if !forms.iter().any(|f| **f == form) {
            forms.push(Zeroizing::new(form));
        }
    };
    CODE_PAGES
        .iter()
        .filter_map(|page| page.encode(text))
        .for_each(&mut add);
    if !text.is_ascii() {
        CODE_PAGES
            .iter()
            .map(|&page| encode_lossy(page, text))
            .for_each(&mut add);
    }
    forms
}

/// Windows writes a question mark for every unit of UTF-16 it cannot convert.
fn encode_lossy(page: CodePage, text: &str) -> Vec<u8> {
    let mut buffer = [0; 4];
    text.chars()
        .flat_map(|c| {
            page.encode(c.encode_utf8(&mut buffer))
                .unwrap_or_else(|| vec![b'?'; c.len_utf16()])
        })
        .collect()
}

/// The bytes used for encrypting. The flag tells whether ALZip turns the password
/// into the same bytes on a Korean computer; if not, it may be unable to open the
/// archive.
pub fn bytes_for_writing(password: &Password) -> (Bytes, bool) {
    match CodePage::KOREAN.encode(password.as_str()) {
        Some(bytes) => (Zeroizing::new(bytes), true),
        None => (Zeroizing::new(password.as_bytes().to_vec()), false),
    }
}

/// The block cipher of the methods that work like WinZip's.
pub fn new_cipher(cipher: Cipher) -> NewCipher {
    match cipher {
        Cipher::Lea128 | Cipher::Lea256 => lea,
        _ => winzip_aes::aes,
    }
}

/// Everything needed to decrypt a file.
#[derive(Debug)]
pub enum Key {
    ZipCrypto(zipcrypto::Keys),
    Authenticated {
        keys: Box<winzip_aes::Keys>,
        /// Missing in very old archives.
        code: Option<[u8; MAC_LEN]>,
    },
}

/// Finds the password of files.
#[derive(Debug)]
pub struct Unlocker {
    passwords: Arc<Passwords>,
    archive: Option<PathBuf>,
    /// The password that fitted last and the bytes it stands for. Nearly always
    /// all files of an archive have the same one.
    last: Mutex<Option<(Password, Bytes)>>,
}

impl Unlocker {
    pub fn new(passwords: Arc<Passwords>, archive: Option<PathBuf>) -> Self {
        Unlocker {
            passwords,
            archive,
            last: Mutex::default(),
        }
    }

    /// Find the key for `entry`. `fits` tells whether the data looks right with a
    /// key; it is only asked if the header leaves doubts.
    pub fn unlock(
        &self,
        entry: &str,
        encryption: &Encryption,
        fits: &dyn Fn(Key) -> bool,
    ) -> Result<Key> {
        let cipher = Cipher::from_id(encryption.id).ok_or_else(|| {
            Error::unsupported_method(format!(
                "encryption method {} is not supported",
                encryption.id
            ))
        })?;
        let open = |password: &[u8]| open(&encryption.header, cipher, password, fits);
        let archive = self.archive.as_deref();
        self.passwords.unlock(archive, Some(entry), |password| {
            let last = self.last().clone().filter(|(p, _)| p == password);
            if let Some((_, bytes)) = &last
                && let Some(key) = open(bytes)?
            {
                return Ok(Some(key));
            }
            for bytes in byte_forms(password) {
                if let Some(key) = open(&bytes)? {
                    *self.last() = Some((password.clone(), bytes));
                    return Ok(Some(key));
                }
            }
            Ok(None)
        })
    }

    fn last(&self) -> MutexGuard<'_, Option<(Password, Bytes)>> {
        self.last.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `None` if the password is wrong.
fn open(
    header: &[u8],
    cipher: Cipher,
    password: &[u8],
    fits: &dyn Fn(Key) -> bool,
) -> Result<Option<Key>> {
    let damaged = || Error::corrupt("the record about the encryption is damaged");
    let Some(size) = cipher.key_size() else {
        let (header, crc) = header.split_first_chunk().ok_or_else(damaged)?;
        let [_, _, second, first] = *crc.first_chunk().ok_or_else(damaged)?;
        let Some(keys) = zipcrypto::Keys::open(password, header, first) else {
            return Ok(None);
        };
        let mut plain = *header;
        zipcrypto::Keys::new(password).decrypt(&mut plain);
        // ALZip makes the byte before that one recognisable as well, but not all
        // other programs do.
        let certain = plain[zipcrypto::HEADER_LEN - 2] == second;
        let right = certain || fits(Key::ZipCrypto(keys.clone()));
        return Ok(right.then_some(Key::ZipCrypto(keys)));
    };
    let (start, code) = header
        .split_at_checked(size.header_len())
        .ok_or_else(damaged)?;
    let code = match code {
        [] => None,
        _ => Some(*code.first_chunk().ok_or_else(damaged)?),
    };
    let keys = winzip_aes::Keys::open(password, start, size, new_cipher(cipher));
    Ok(keys.map(|keys| Key::Authenticated {
        keys: Box::new(keys),
        code,
    }))
}

/// Decrypt the packed data of a file, `len` bytes in all its blocks together. The
/// authentication code is verified when the end is reached.
pub fn decrypt<'a>(key: Key, len: u64, data: impl Read + 'a) -> Box<dyn Read + 'a> {
    match key {
        Key::ZipCrypto(keys) => Box::new(zipcrypto::DecryptReader::new(data, keys)),
        Key::Authenticated { keys, code } => {
            let stored = Cursor::new(code.unwrap_or_default());
            let data = winzip_aes::DecryptReader::new(data.take(len).chain(stored), len, *keys);
            match code {
                Some(_) => Box::new(data),
                None => Box::new(data.take(len)),
            }
        }
    }
}

/// Encrypts the packed data of one file, all its blocks together.
#[derive(Debug)]
pub enum Encryptor {
    ZipCrypto(zipcrypto::Keys),
    Authenticated(Box<winzip_aes::Encryptor>),
}

impl Encryptor {
    /// `crc` is the CRC-32 of the unpacked file; only ZipCrypto needs it. Also
    /// returns the data of the ENCRYPT record, which [`finish`](Self::finish)
    /// completes.
    pub fn new(cipher: Cipher, password: &[u8], crc: u32) -> io::Result<(Self, Vec<u8>)> {
        let mut record = vec![cipher as u8];
        let encryptor = match cipher.key_size() {
            None => {
                let [_, _, second, first] = crc.to_le_bytes();
                let (keys, header) = zipcrypto::Keys::create_with_two(password, [second, first])?;
                record.extend(header);
                record.extend(crc.to_le_bytes());
                Encryptor::ZipCrypto(keys)
            }
            Some(size) => {
                let (encryptor, header) =
                    winzip_aes::Encryptor::new(password, size, new_cipher(cipher))?;
                record.extend(header);
                Encryptor::Authenticated(Box::new(encryptor))
            }
        };
        Ok((encryptor, record))
    }

    pub fn encrypt(&mut self, data: &mut [u8]) {
        match self {
            Encryptor::ZipCrypto(keys) => keys.encrypt(data),
            Encryptor::Authenticated(encryptor) => encryptor.encrypt(data),
        }
    }

    /// What is missing at the end of the ENCRYPT record.
    pub fn finish(self) -> Vec<u8> {
        match self {
            Encryptor::ZipCrypto(_) => Vec::new(),
            Encryptor::Authenticated(encryptor) => encryptor.finish().to_vec(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forms_of_a_password() {
        let forms = |text: &str| -> Vec<Vec<u8>> {
            byte_forms(&Password::new(text))
                .iter()
                .map(|f| f.to_vec())
                .collect()
        };
        assert_eq!(forms("abc"), [b"abc"]);
        let korean = forms("비밀");
        assert_eq!(korean[..2], [b"\xba\xf1\xb9\xd0".to_vec(), "비밀".into()]);
        assert!(korean.contains(&b"????".to_vec()) || korean.contains(&b"??".to_vec()));
        let western = forms("é1");
        assert_eq!(western[0], "é1".as_bytes());
        assert!(western.contains(&b"\xe91".to_vec()));
        assert!(western.contains(&b"?1".to_vec()));
        assert!(forms("a😀").contains(&b"a??".to_vec()));
    }

    #[test]
    fn passwords_are_written_in_korean_if_possible() {
        let bytes = |text: &str| {
            let (bytes, common) = bytes_for_writing(&Password::new(text));
            (bytes.to_vec(), common)
        };
        assert_eq!(bytes("비밀1"), (b"\xba\xf1\xb9\xd01".to_vec(), true));
        assert_eq!(bytes("é"), ("é".into(), false));
    }
}
