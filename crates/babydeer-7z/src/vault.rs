//! Finding the password of an archive.
//!
//! The format has nothing to check a password against. A wrong one turns the data
//! into garbage, which most decoders notice soon and checksums always. Something can
//! also be learnt from the last block: programs fill it up with zeros.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
};

use babydeer_core::{
    Ctx, Error, ErrorCode, Password, Result, password::Passwords, source::SourceExt,
};

use crate::{
    crypto::{BLOCK, Keys, Params, decrypt_last, read_full},
    decode::{self, Place, Request, Secret},
    header::{Origin, START_LEN},
    methods,
};

/// Unpacked for a trial if the decoder notices garbage by itself. All of them do so
/// within a few bytes.
const SHORT_TRIAL: u64 = 256 << 10;
/// Unpacked for a trial if only the checksum of a file can tell.
const LONG_TRIAL: u64 = 16 << 20;
/// So many zeros at the end are no coincidence.
const CONVINCING_ZEROS: usize = 3;

pub struct Vault {
    passwords: Arc<Passwords>,
    path: Option<PathBuf>,
    keys: Keys,
    /// Passwords that are right without a doubt, at least for a part of the archive.
    proven: Mutex<Vec<Password>>,
}

/// The password of a folder.
pub struct Access {
    pub password: Password,
    /// Nothing speaks against it, but it is not certain either.
    pub doubtful: bool,
}

/// What the end of the encrypted data looks like.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ending {
    /// Nothing was added.
    Full,
    Zeros(usize),
    Garbage,
}

fn is_damage(error: &Error) -> bool {
    matches!(
        error.code(),
        ErrorCode::Corrupt | ErrorCode::ChecksumMismatch | ErrorCode::Truncated
    )
}

impl Vault {
    pub fn new(passwords: Arc<Passwords>, path: Option<PathBuf>) -> Self {
        Vault {
            passwords,
            path,
            keys: Keys::default(),
            proven: Mutex::default(),
        }
    }

    pub fn secret<'a>(&'a self, password: &'a Password, ctx: &'a Ctx) -> Secret<'a> {
        Secret {
            password,
            keys: &self.keys,
            ctx,
        }
    }

    fn is_proven(&self, password: &Password) -> bool {
        let proven = self.proven.lock().unwrap_or_else(PoisonError::into_inner);
        proven.contains(password)
    }

    /// The password has given correct data.
    pub fn prove(&self, password: &Password) {
        let mut proven = self.proven.lock().unwrap_or_else(PoisonError::into_inner);
        if !proven.contains(password) {
            proven.push(password.clone());
        }
    }

    /// The password has given wrong data.
    pub fn reject(&self, password: &Password) -> Error {
        self.passwords.reject(password);
        Error::new(
            ErrorCode::WrongPassword,
            "the password is wrong, or the data is damaged",
        )
    }

    /// Find the password that lets `read` succeed.
    pub fn unlock_header(
        &self,
        place: Place<'_>,
        ctx: &Ctx,
        read: impl Fn(Option<Secret<'_>>) -> Result<Vec<u8>>,
    ) -> Result<Vec<u8>> {
        let path = self.path.as_deref();
        self.passwords.unlock(path, None, |password| {
            match read(Some(self.secret(password, ctx))) {
                Ok(data) => {
                    self.prove(password);
                    Ok(Some(data))
                }
                Err(e) if !is_damage(&e) => Err(e),
                Err(e) => match self.ending(place, password, ctx)? {
                    Ending::Zeros(CONVINCING_ZEROS..) => Err(e),
                    _ => Ok(None),
                },
            }
        })
    }

    /// Find the password of a folder. `None` if it has none.
    pub fn unlock(&self, place: Place<'_>, entry: &str, ctx: &Ctx) -> Result<Option<Access>> {
        if !place.folder.is_encrypted() {
            return Ok(None);
        }
        let path = self.path.as_deref();
        let access = self.passwords.unlock(path, Some(entry), |password| {
            self.try_password(place, password, ctx)
        });
        access.map(Some)
    }

    fn try_password(
        &self,
        place: Place<'_>,
        password: &Password,
        ctx: &Ctx,
    ) -> Result<Option<Access>> {
        let access = |doubtful| {
            Ok(Some(Access {
                password: password.clone(),
                doubtful,
            }))
        };
        let ending = self.ending(place, password, ctx)?;
        if ending != Ending::Garbage && self.is_proven(password) {
            return access(false);
        }
        match (self.trial(place, password, ctx), ending) {
            (Ok(true), _) => {
                self.prove(password);
                access(false)
            }
            (Ok(false), Ending::Garbage) => Ok(None),
            (Ok(false), _) => access(true),
            (Err(e), _) if !is_damage(&e) => Err(e),
            // Then it is the data that is damaged, which reading will show.
            (Err(_), Ending::Zeros(CONVINCING_ZEROS..)) => access(false),
            (Err(_), _) => Ok(None),
        }
    }

    /// Unpack the beginning. Returns whether that proves anything.
    fn trial(&self, place: Place<'_>, password: &Password, ctx: &Ctx) -> Result<bool> {
        let Place {
            streams, folder, ..
        } = place;
        let files = &streams.files[folder.files.clone()];
        let Some(first) = files.iter().find(|file| file.size > 0) else {
            return Ok(false);
        };
        let notices_garbage = folder.shape.coders.iter().any(|coder| {
            !matches!(coder.method, methods::COPY | methods::PPMD | methods::AES)
                && !methods::is_filter(coder.method)
        });
        let limit = if notices_garbage {
            SHORT_TRIAL
        } else {
            LONG_TRIAL
        };
        let mut left = first.size.min(limit);
        let request = Request::plain(Some(self.secret(password, ctx)));
        let mut data = decode::open(place, request, ctx)?;
        let mut buf = vec![0; 64 << 10];
        let mut crc = crc32fast::Hasher::new();
        while left > 0 {
            ctx.check_cancelled()?;
            let len = usize::try_from(left).map_or(buf.len(), |left| left.min(buf.len()));
            let read = read_full(&mut data, &mut buf[..len])?;
            if read < len {
                return Err(Error::truncated("the packed data ends too early"));
            }
            crc.update(&buf[..len]);
            left -= len as u64;
        }
        match first.crc {
            Some(expected) if first.size <= limit => {
                if crc.finalize() == expected {
                    Ok(true)
                } else {
                    Err(Error::checksum("the checksum of the data is wrong"))
                }
            }
            _ => Ok(notices_garbage && first.size >= limit),
        }
    }

    /// Look at what was added to the encrypted data to fill up its last block.
    fn ending(&self, place: Place<'_>, password: &Password, ctx: &Ctx) -> Result<Ending> {
        let Place {
            source,
            streams,
            folder,
        } = place;
        let shape = &folder.shape;
        let mut zeros = 0;
        for (index, coder) in shape.coders.iter().enumerate() {
            let [Origin::Packed(number)] = shape.inputs[coder.inputs.clone()] else {
                continue;
            };
            let (start, len) = streams.packed_stream(folder, number);
            let added = len.saturating_sub(streams.coder_size(folder, index)) as usize;
            if coder.method != methods::AES
                || !(1..BLOCK).contains(&added)
                || !len.is_multiple_of(BLOCK as u64)
            {
                continue;
            }
            let end = start.saturating_add(len + START_LEN as u64);
            let mut block = [0; BLOCK];
            let mut before = None;
            if source.read_exact_at(end - 16, &mut block).is_err() {
                continue;
            }
            if len > BLOCK as u64 {
                source.read_exact_at(end - 32, before.insert([0; BLOCK]))?;
            }
            let params = Params::parse(&coder.properties)?;
            let key = self.keys.get(password, &params, ctx)?;
            decrypt_last(&key, &params, before, &mut block);
            if block[BLOCK - added..].iter().any(|&b| b != 0) {
                return Ok(Ending::Garbage);
            }
            zeros += added;
        }
        Ok(match zeros {
            0 => Ending::Full,
            zeros => Ending::Zeros(zeros),
        })
    }
}
