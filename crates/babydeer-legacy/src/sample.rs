//! Telling right passwords from wrong ones if the format does not: by unpacking a small
//! file.

use std::{
    io::Read,
    sync::{Mutex, MutexGuard, PoisonError},
};

use babydeer_core::{
    ctx::Ctx,
    error::{Error, ErrorCode, Result},
};

/// How much has to be unpacked of data with Huffman codes. Wrongly decrypted data hardly
/// ever has complete codes, and there is one at least every 64 KiB.
pub(crate) const ENOUGH: u64 = 1 << 20;

/// Whether the data is right, as far as its reader can tell.
pub(crate) fn is_readable(mut data: impl Read, ctx: &Ctx) -> Result<bool> {
    let mut buf = vec![0; 64 * 1024];
    loop {
        ctx.check_cancelled()?;
        let error = match data.read(&mut buf) {
            Ok(0) => return Ok(true),
            Ok(_) => continue,
            Err(e) => Error::from(e),
        };
        return match error.code() {
            ErrorCode::Corrupt | ErrorCode::ChecksumMismatch | ErrorCode::Truncated => Ok(false),
            _ => Err(error),
        };
    }
}

/// What was made from the passwords that turned out to be right. Usually it is one for all
/// files, but files may have been added with another one. `K` is cheap to clone.
#[derive(Debug)]
pub(crate) struct Keys<K>(Mutex<Vec<K>>);

impl<K: Clone> Keys<K> {
    pub fn new() -> Self {
        Keys(Mutex::new(Vec::new()))
    }

    /// The one that worked last.
    pub fn last(&self) -> Option<K> {
        self.known().last().cloned()
    }

    fn known(&self) -> MutexGuard<'_, Vec<K>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The first one that is right for a file. If there is none, `unlock` has to find it.
    pub fn find(
        &self,
        is_right: impl Fn(&K) -> Result<bool>,
        unlock: impl FnOnce() -> Result<K>,
    ) -> Result<K> {
        // A copy, because other threads have to use the list while this one unpacks.
        let known = Vec::clone(&self.known());
        for key in known.iter().rev() {
            if is_right(key)? {
                return Ok(key.clone());
            }
        }
        let key = unlock().map_err(|e| match e.code() {
            ErrorCode::PasswordRequired | ErrorCode::WrongPassword if !known.is_empty() => {
                let message = "this file has another password than others, or it is damaged";
                Error::new(ErrorCode::WrongPassword, message)
            }
            _ => e,
        })?;
        self.known().push(key.clone());
        Ok(key)
    }
}
