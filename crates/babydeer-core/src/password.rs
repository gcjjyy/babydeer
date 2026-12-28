//! Passwords and how readers obtain them.

use std::{
    fmt,
    path::Path,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::error::{Error, ErrorCode, Result};

/// A secret that is wiped from memory on drop and never printed.
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct Password(String);

impl Password {
    pub fn new(password: impl Into<String>) -> Self {
        Password(password.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// UTF-16LE without terminator, as used by 7z and RAR.
    pub fn to_utf16le(&self) -> Zeroizing<Vec<u8>> {
        Zeroizing::new(self.0.encode_utf16().flat_map(u16::to_le_bytes).collect())
    }

    /// Byte strings a legacy program may have derived from this password.
    ///
    /// ZIP, ALZ and EGG hash the raw bytes the user's code page produced. UTF-8
    /// comes first; for non-ASCII passwords the common legacy code pages follow.
    pub fn legacy_byte_candidates(&self) -> Vec<Zeroizing<Vec<u8>>> {
        let mut out = vec![Zeroizing::new(self.as_bytes().to_vec())];
        if crate::FULL && !self.0.is_ascii() {
            for encoding in [
                encoding_rs::EUC_KR,
                encoding_rs::SHIFT_JIS,
                encoding_rs::GBK,
                encoding_rs::BIG5,
                encoding_rs::WINDOWS_1252,
                encoding_rs::WINDOWS_1251,
            ] {
                let (bytes, _, lossy) = encoding.encode(&self.0);
                if !lossy && !out.iter().any(|b| b.as_slice() == bytes.as_ref()) {
                    out.push(Zeroizing::new(bytes.into_owned()));
                }
            }
        }
        out
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(***)")
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PasswordRequest<'a> {
    pub archive: Option<&'a Path>,
    /// The encrypted entry; `None` when the file list itself is encrypted.
    pub entry: Option<&'a str>,
    /// How many answers were already wrong.
    pub attempt: u32,
}

/// Asks a human (or some other oracle) for a password.
pub trait PasswordProvider: Send + Sync {
    /// Return `None` to give up.
    fn password(&self, request: &PasswordRequest<'_>) -> Option<Password>;
}

impl<F> PasswordProvider for F
where
    F: Fn(&PasswordRequest<'_>) -> Option<Password> + Send + Sync,
{
    fn password(&self, request: &PasswordRequest<'_>) -> Option<Password> {
        self(request)
    }
}

/// A password to try, and what is known about it.
#[derive(Clone)]
struct Known {
    password: Password,
    /// The user named it for this archive, as opposed to one that is merely
    /// worth a try.
    given: bool,
    /// It has opened something.
    verified: bool,
    /// It only seemed to work.
    rejected: bool,
}

type SavedPasswords = Box<dyn FnOnce() -> Vec<Password> + Send>;

/// The passwords available to one operation.
///
/// Readers call [`Passwords::unlock`] with a verification closure. Passwords
/// given by the user are tried first, then saved ones; the provider is asked
/// last, and whatever worked is remembered.
#[derive(Default)]
pub struct Passwords {
    known: Mutex<Vec<Known>>,
    /// Not fetched yet.
    saved: Mutex<Option<SavedPasswords>>,
    provider: Option<Arc<dyn PasswordProvider>>,
    /// Serialises prompts when several threads need the same password.
    prompt: Mutex<()>,
    declined: AtomicBool,
}

impl Passwords {
    pub fn none() -> Self {
        Self::default()
    }

    /// Passwords the user gave for this archive.
    pub fn new(given: impl IntoIterator<Item = Password>) -> Self {
        let passwords = Self::default();
        passwords.append(given, true);
        passwords
    }

    /// Also try these, e.g. from the user's password store. They are fetched
    /// when they are needed, since the store may want to be unlocked first.
    ///
    /// They are no answer of the user: if none fits, the error still says that a
    /// password is required, and none of them is ever used to encrypt before it
    /// has proved to be the right one.
    #[must_use]
    pub fn with_saved(self, saved: impl FnOnce() -> Vec<Password> + Send + 'static) -> Self {
        Passwords {
            saved: Mutex::new(Some(Box::new(saved))),
            ..self
        }
    }

    fn append(&self, passwords: impl IntoIterator<Item = Password>, given: bool) {
        let mut known = self.known();
        for password in passwords {
            match known.iter_mut().find(|k| k.password == password) {
                Some(k) => k.given |= given,
                None => known.push(Known {
                    password,
                    given,
                    verified: false,
                    rejected: false,
                }),
            }
        }
    }

    /// Another password the user gave for this archive.
    pub fn offer(&self, password: Password) {
        self.append([password], true);
    }

    #[must_use]
    pub fn with_provider(mut self, provider: Arc<dyn PasswordProvider>) -> Self {
        self.provider = Some(provider);
        self
    }

    fn known(&self) -> std::sync::MutexGuard<'_, Vec<Known>> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A copy, because trying them takes time and changes the list.
    fn candidates(&self) -> Vec<Known> {
        self.known().clone()
    }

    /// Move a working password to the front so that it is tried first next time.
    fn remember(&self, password: &Password, given: bool) {
        let mut known = self.known();
        if let Some(first) = known.first_mut()
            && first.password == *password
        {
            first.verified = true;
            first.rejected = false;
            first.given |= given;
            return;
        }
        let given = given || known.iter().any(|k| k.given && k.password == *password);
        known.retain(|k| k.password != *password);
        known.insert(
            0,
            Known {
                password: password.clone(),
                given,
                verified: true,
                rejected: false,
            },
        );
    }

    /// The password that worked most recently, otherwise the first one the user
    /// gave.
    pub fn current(&self) -> Option<Password> {
        let known = self.known();
        let found = known.iter().find(|k| k.verified || k.given);
        found.map(|k| k.password.clone())
    }

    /// The password that worked most recently.
    pub fn verified(&self) -> Option<Password> {
        let known = self.known();
        known
            .iter()
            .find(|k| k.verified)
            .map(|k| k.password.clone())
    }

    /// Do not try a password again that seemed to work but gave garbage. Only
    /// for those that were just worth a try; if the user gave it, it is more
    /// likely that the data is damaged, and the result is `false`.
    pub fn reject(&self, password: &Password) -> bool {
        let mut known = self.known();
        let found = known
            .iter_mut()
            .find(|k| !k.given && k.password == *password);
        found.is_some_and(|k| {
            k.verified = false;
            k.rejected = true;
            true
        })
    }

    /// The user may be asked again although they dismissed an earlier prompt.
    /// The engine calls this at the beginning of everything an opened archive
    /// is used for.
    pub fn begin_operation(&self) {
        self.declined.store(false, Ordering::Relaxed);
    }

    /// Find a password accepted by `verify`, which returns `Ok(None)` for a
    /// wrong password and `Err` for unrelated failures.
    pub fn unlock<T>(
        &self,
        archive: Option<&Path>,
        entry: Option<&str>,
        mut verify: impl FnMut(&Password) -> Result<Option<T>>,
    ) -> Result<T> {
        let mut tried: Vec<Known> = Vec::new();
        for known in self.candidates() {
            if !known.rejected
                && let Some(value) = verify(&known.password)?
            {
                self.remember(&known.password, known.given);
                return Ok(value);
            }
            tried.push(known);
        }

        let guard = self.prompt.lock().unwrap_or_else(PoisonError::into_inner);
        let saved = self
            .saved
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(saved) = saved {
            self.append(saved(), false);
        }
        // Another thread may also have learnt the password in the meantime.
        for known in self.candidates() {
            if known.rejected || tried.iter().any(|t| t.password == known.password) {
                continue;
            }
            if let Some(value) = verify(&known.password)? {
                self.remember(&known.password, known.given);
                return Ok(value);
            }
        }
        let mut attempt = 0;
        if let Some(provider) = &self.provider
            && !self.declined.load(Ordering::Relaxed)
        {
            let request = |attempt| PasswordRequest {
                archive,
                entry,
                attempt,
            };
            while let Some(password) = provider.password(&request(attempt)) {
                if let Some(value) = verify(&password)? {
                    self.remember(&password, true);
                    return Ok(value);
                }
                attempt += 1;
            }
            // Do not nag for every remaining entry once the user gave up.
            self.declined.store(true, Ordering::Relaxed);
        }
        drop(guard);

        let mut error = if attempt == 0 && !tried.iter().any(|t| t.given) {
            Error::new(ErrorCode::PasswordRequired, "a password is required")
        } else {
            Error::new(ErrorCode::WrongPassword, "the password is wrong")
        };
        if let Some(entry) = entry {
            error = error.with_entry(entry);
        }
        if let Some(archive) = archive {
            error = error.with_path(archive);
        }
        Err(error)
    }
}

impl fmt::Debug for Passwords {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Passwords")
            .field("known", &self.known().len())
            .field("interactive", &self.provider.is_some())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU32;

    use super::*;

    fn check(expected: &str) -> impl FnMut(&Password) -> Result<Option<()>> {
        move |p| Ok((p.as_str() == expected).then_some(()))
    }

    #[test]
    fn known_passwords_are_tried_and_the_winner_is_promoted() {
        let passwords = Passwords::new(["a", "b", "c"].map(Password::new));
        passwords.unlock(None, None, check("c")).unwrap();
        assert_eq!(passwords.verified().unwrap().as_str(), "c");
    }

    #[test]
    fn error_distinguishes_missing_from_wrong() {
        let e = Passwords::none()
            .unlock(None, Some("x"), check("s"))
            .unwrap_err();
        assert_eq!(e.code(), ErrorCode::PasswordRequired);
        assert_eq!(e.entry(), Some("x"));
        let e = Passwords::new([Password::new("bad")])
            .unlock(None, None, check("s"))
            .unwrap_err();
        assert_eq!(e.code(), ErrorCode::WrongPassword);
    }

    #[test]
    fn provider_is_retried_until_it_gives_up_and_then_left_alone() {
        let calls = Arc::new(AtomicU32::new(0));
        let counter = Arc::clone(&calls);
        let passwords =
            Passwords::none().with_provider(Arc::new(move |r: &PasswordRequest<'_>| {
                counter.fetch_add(1, Ordering::Relaxed);
                (r.attempt < 2).then(|| Password::new("wrong"))
            }));
        assert!(passwords.unlock(None, None, check("s")).is_err());
        assert_eq!(calls.load(Ordering::Relaxed), 3);
        assert!(passwords.unlock(None, None, check("s")).is_err());
        assert_eq!(calls.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn a_dismissed_prompt_counts_for_one_operation_only() {
        let calls = Arc::new(AtomicU32::new(0));
        let counter = Arc::clone(&calls);
        let passwords =
            Passwords::none().with_provider(Arc::new(move |_: &PasswordRequest<'_>| {
                let first = counter.fetch_add(1, Ordering::Relaxed) == 0;
                (!first).then(|| Password::new("s"))
            }));
        assert!(passwords.unlock(None, None, check("s")).is_err());
        passwords.begin_operation();
        assert!(passwords.unlock(None, None, check("s")).is_ok());
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }

    fn saved() -> Vec<Password> {
        ["one", "two"].map(Password::new).to_vec()
    }

    #[test]
    fn a_saved_password_that_the_user_gives_as_well_is_an_answer() {
        let passwords = Passwords::none().with_saved(saved);
        assert!(passwords.unlock(None, None, check("s")).is_err());
        passwords.offer(Password::new("two"));
        assert_eq!(passwords.current().unwrap().as_str(), "two");
        assert!(!passwords.reject(&Password::new("two")));
        let e = passwords.unlock(None, None, check("s")).unwrap_err();
        assert_eq!(e.code(), ErrorCode::WrongPassword);
    }

    #[test]
    fn saved_passwords_are_tried_but_are_no_answer() {
        let passwords = Passwords::none().with_saved(saved);
        let e = passwords.unlock(None, None, check("s")).unwrap_err();
        assert_eq!(e.code(), ErrorCode::PasswordRequired);
        assert!(passwords.current().is_none(), "would encrypt with a guess");

        passwords.unlock(None, None, check("two")).unwrap();
        assert_eq!(passwords.current().unwrap().as_str(), "two");
        // It worked for something else, but nobody gave it for this one.
        let e = passwords.unlock(None, None, check("s")).unwrap_err();
        assert_eq!(e.code(), ErrorCode::PasswordRequired);

        let mixed = Passwords::new([Password::new("given")]).with_saved(saved);
        let e = mixed.unlock(None, None, check("s")).unwrap_err();
        assert_eq!(e.code(), ErrorCode::WrongPassword);
        assert_eq!(mixed.current().unwrap().as_str(), "given");
        assert!(mixed.verified().is_none());
    }

    #[test]
    fn saved_passwords_are_left_alone_until_they_are_needed() {
        let fetched = Arc::new(AtomicU32::new(0));
        let counter = Arc::clone(&fetched);
        let passwords = Passwords::new([Password::new("given")]).with_saved(move || {
            counter.fetch_add(1, Ordering::Relaxed);
            saved()
        });
        passwords.unlock(None, None, check("given")).unwrap();
        assert_eq!(fetched.load(Ordering::Relaxed), 0);
        passwords.unlock(None, None, check("one")).unwrap();
        passwords.unlock(None, None, check("two")).unwrap();
        assert_eq!(fetched.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn debug_output_never_contains_the_secret() {
        let p = Password::new("hunter2");
        assert!(!format!("{p:?} {:?}", Passwords::new([p.clone()])).contains("hunter2"));
    }

    #[test]
    fn korean_passwords_offer_the_cp949_form() {
        let candidates = Password::new("암호").legacy_byte_candidates();
        assert_eq!(candidates[0].as_slice(), "암호".as_bytes());
        assert!(
            candidates
                .iter()
                .any(|b| b.as_slice() == [0xbe, 0xcf, 0xc8, 0xa3])
        );
        assert_eq!(Password::new("ascii").legacy_byte_candidates().len(), 1);
    }
}
