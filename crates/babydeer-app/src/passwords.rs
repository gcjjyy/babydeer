//! Passwords the user has saved.
//!
//! They are kept in the credential store of the system: the Credential Manager
//! of Windows, the keychain of macOS, or the Secret Service (GNOME Keyring,
//! KWallet, KeePassXC) of Linux desktops. Baby Deer never writes them to a file.

use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, LazyLock, Mutex, PoisonError, mpsc},
    thread,
    time::{Duration, Instant},
};

#[cfg(target_os = "macos")]
use apple_native_keyring_store::keychain::Store;
use babydeer_core::{CancelToken, Error, ErrorCode, Password, Result};
use keyring_core::{self as keyring, CredentialStore, Entry};
use serde::Serialize;
#[cfg(windows)]
use windows_native_keyring_store::Store;
#[cfg(all(unix, not(target_os = "macos")))]
use zbus_secret_service_keyring_store::Store;

/// A place for passwords. Names are unique.
pub trait Vault: Send + Sync {
    /// Sorted.
    fn names(&self) -> Result<Vec<String>>;

    fn get(&self, name: &str) -> Result<Option<Password>>;

    /// Save a password, replacing one with the same name.
    fn set(&self, name: &str, password: &Password) -> Result<()>;

    /// `false` if there was none.
    fn remove(&self, name: &str) -> Result<bool>;

    /// Give a password another name.
    fn rename(&self, old: &str, new: &str) -> Result<()> {
        let new = check_name(new)?;
        if new == old {
            return Ok(());
        }
        if self.names()?.iter().any(|name| name == new) {
            let message = format!("there is already a password with the name {new:?}");
            return Err(Error::new(ErrorCode::AlreadyExists, message));
        }
        let password = self.get(old)?.ok_or_else(|| {
            let message = format!("there is no saved password with the name {old:?}");
            Error::new(ErrorCode::NotFound, message)
        })?;
        // In this order, so that it cannot get lost on the way.
        self.set(new, &password)?;
        self.remove(old).map(drop)
    }

    /// Everything there is to try on an archive. The store being locked or
    /// missing is no reason to fail, since a person may still know the password.
    fn all(&self, cancel: &CancelToken) -> Vec<Password> {
        let names = self.names().unwrap_or_default();
        names
            .iter()
            .take_while(|_| !cancel.is_cancelled())
            .filter_map(|name| self.get(name).ok().flatten())
            .collect()
    }
}

/// As the desktop app lists them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SavedPassword {
    pub id: String,
    pub name: String,
}

impl From<String> for SavedPassword {
    fn from(name: String) -> Self {
        SavedPassword {
            // No two have the same.
            id: name.clone(),
            name,
        }
    }
}

/// Longer names are refused by some of the stores.
const MAX_NAME_LEN: usize = 200;

/// Clean up a name somebody has typed, or say why it cannot be used.
pub(crate) fn check_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() {
        return Err(Error::invalid_argument("the password needs a name"));
    }
    if name.len() > MAX_NAME_LEN {
        return Err(Error::invalid_argument("the name is too long"));
    }
    if name.chars().any(char::is_control) {
        return Err(Error::invalid_argument(
            "the name contains control characters",
        ));
    }
    Ok(name)
}

const SERVICE: &str = "BabyDeer";

// Give the new application its own service in the native keyring. Initialize
// once on the password worker so a locked keychain cannot block the main thread.
static STORE: LazyLock<keyring::Result<Arc<CredentialStore>>> = LazyLock::new(|| Ok(Store::new()?));

/// The credential store of the system.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemVault;

impl SystemVault {
    /// Asking the store may bring up a dialog of the system and take as long as
    /// the user does, or for ever if nobody can see the dialog.
    fn patience() -> Duration {
        let visible = !cfg!(all(unix, not(target_os = "macos")))
            || ["DISPLAY", "WAYLAND_DISPLAY"]
                .iter()
                .any(|v| std::env::var_os(v).is_some_and(|v| !v.is_empty()));
        Duration::from_secs(if visible { 120 } else { 5 })
    }

    /// Do something with the store without waiting for it longer than sensible.
    fn with<T: Send + 'static>(
        cancel: &CancelToken,
        work: impl FnOnce(&Arc<CredentialStore>) -> keyring::Result<T> + Send + 'static,
    ) -> Result<T> {
        wait_for(cancel, Self::patience(), move || {
            let store = STORE.as_ref().map_err(unavailable)?;
            work(store).map_err(|e| store_error(&e))
        })
    }

    fn entries(store: &Arc<CredentialStore>) -> keyring::Result<Vec<(String, Entry)>> {
        // Every store has its own language for this.
        let query = if cfg!(windows) {
            HashMap::from([("pattern", r"\.BabyDeer$")])
        } else {
            HashMap::from([("service", SERVICE)])
        };
        let mut entries: Vec<_> = Entry::search_in_store(store, &query)?
            .into_iter()
            .filter_map(|entry| {
                let (service, name) = entry.get_specifiers()?;
                (service == SERVICE).then_some((name, entry))
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries.dedup_by(|a, b| a.0 == b.0);
        Ok(entries)
    }
}

/// Run something on a thread of its own that may never come back.
fn wait_for<T: Send + 'static>(
    cancel: &CancelToken,
    patience: Duration,
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    let (sender, receiver) = mpsc::channel();
    thread::Builder::new()
        .name("password store".into())
        .spawn(move || {
            let _ = sender.send(work());
        })?;
    let deadline = Instant::now() + patience;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match receiver.recv_timeout(left.min(Duration::from_millis(100))) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(Error::internal("the password store failed"));
            }
            Err(mpsc::RecvTimeoutError::Timeout) if cancel.is_cancelled() => {
                return Err(Error::cancelled());
            }
            Err(mpsc::RecvTimeoutError::Timeout) if left.is_zero() => {
                return Err(Error::new(
                    ErrorCode::PermissionDenied,
                    "the password store of the system does not answer",
                ));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

fn unavailable(error: &keyring::Error) -> Error {
    Error::unsupported_operation(format!(
        "this system has no password store that Baby Deer can use ({error})"
    ))
}

fn store_error(error: &keyring::Error) -> Error {
    use keyring::Error as E;
    match error {
        E::NoDefaultStore | E::NotSupportedByStore(_) => unavailable(error),
        E::NoStorageAccess(e) => Error::new(
            ErrorCode::PermissionDenied,
            format!("the password store is locked ({e})"),
        ),
        E::TooLong(what, limit) => Error::invalid_argument(format!(
            "the {what} is too long for the password store, which takes {limit} characters"
        )),
        E::Invalid(what, why) => Error::invalid_argument(format!("the {what} {why}")),
        _ => Error::new(
            ErrorCode::Io,
            format!("the password store failed ({error})"),
        ),
    }
}

impl Vault for SystemVault {
    fn names(&self) -> Result<Vec<String>> {
        Self::with(&CancelToken::new(), |store| {
            Ok(Self::entries(store)?
                .into_iter()
                .map(|(name, _)| name)
                .collect())
        })
    }

    fn get(&self, name: &str) -> Result<Option<Password>> {
        let name = name.to_owned();
        Self::with(&CancelToken::new(), move |store| {
            let entry = Entry::new_in_store(store, SERVICE, &name)?;
            match entry.get_password() {
                Ok(password) => Ok(Some(Password::new(password))),
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(e) => Err(e),
            }
        })
    }

    fn set(&self, name: &str, password: &Password) -> Result<()> {
        let (name, password) = (check_name(name)?.to_owned(), password.clone());
        Self::with(&CancelToken::new(), move |store| {
            Entry::new_in_store(store, SERVICE, &name)?.set_password(password.as_str())
        })
    }

    fn remove(&self, name: &str) -> Result<bool> {
        let name = name.to_owned();
        Self::with(&CancelToken::new(), move |store| {
            let entry = Entry::new_in_store(store, SERVICE, &name)?;
            match entry.delete_credential() {
                Ok(()) => Ok(true),
                Err(keyring::Error::NoEntry) => Ok(false),
                Err(e) => Err(e),
            }
        })
    }

    fn all(&self, cancel: &CancelToken) -> Vec<Password> {
        // One visit to the store instead of one for every password.
        Self::with(cancel, |store| {
            let entries = Self::entries(store)?;
            let passwords = entries.iter().filter_map(|(_, e)| e.get_password().ok());
            Ok(passwords.map(Password::new).collect())
        })
        .unwrap_or_default()
    }
}

/// Forgets everything when the program ends. For tests and private windows.
#[derive(Debug, Default)]
pub struct MemoryVault(Mutex<BTreeMap<String, Password>>);

impl MemoryVault {
    fn passwords(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Password>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Vault for MemoryVault {
    fn names(&self) -> Result<Vec<String>> {
        Ok(self.passwords().keys().cloned().collect())
    }

    fn get(&self, name: &str) -> Result<Option<Password>> {
        Ok(self.passwords().get(name).cloned())
    }

    fn set(&self, name: &str, password: &Password) -> Result<()> {
        let name = check_name(name)?.to_owned();
        self.passwords().insert(name, password.clone());
        Ok(())
    }

    fn remove(&self, name: &str) -> Result<bool> {
        Ok(self.passwords().remove(name).is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_entries_are_found_only_under_the_original_service() {
        let store: Arc<CredentialStore> = keyring::mock::Store::new().unwrap();
        for (service, user) in [("BabyDeer", "회사"), ("OtherBabyDeer", "Home")] {
            Entry::new_in_store(&store, service, user)
                .unwrap()
                .set_password("example")
                .unwrap();
        }
        let entries = SystemVault::entries(&store).unwrap();
        assert_eq!(entries.len(), 1);
        let (name, entry) = entries.first().unwrap();
        assert_eq!(name, "회사");
        assert_eq!(entry.get_password().unwrap(), "example");
    }

    #[test]
    fn names_are_trimmed_and_checked() {
        let vault = MemoryVault::default();
        vault.set("  Work ", &Password::new("a")).unwrap();
        vault.set("회사", &Password::new("b")).unwrap();
        vault.set("Work", &Password::new("c")).unwrap();
        assert_eq!(vault.names().unwrap(), ["Work", "회사"]);
        let all = vault.all(&CancelToken::new());
        assert_eq!(all, ["c", "b"].map(Password::new));
        for name in ["", "  ", "a\nb", &"x".repeat(300)] {
            let e = vault.set(name, &Password::new("x")).unwrap_err();
            assert_eq!(e.code(), ErrorCode::InvalidArgument, "{name:?}");
        }
        assert!(vault.remove("Work").unwrap());
        assert!(!vault.remove("Work").unwrap());
    }

    #[test]
    fn passwords_get_other_names() {
        let vault = MemoryVault::default();
        vault.set("Work", &Password::new("a")).unwrap();
        vault.set("Home", &Password::new("b")).unwrap();
        vault.rename("Work", " Office ").unwrap();
        vault.rename("Office", "Office").unwrap();
        assert_eq!(vault.names().unwrap(), ["Home", "Office"]);
        assert_eq!(vault.get("Office").unwrap(), Some(Password::new("a")));
        for (old, new, code) in [
            ("Office", "Home", ErrorCode::AlreadyExists),
            ("Work", "School", ErrorCode::NotFound),
            ("Office", " ", ErrorCode::InvalidArgument),
        ] {
            assert_eq!(vault.rename(old, new).unwrap_err().code(), code);
        }
        // None of them has done any harm.
        let all = vault.all(&CancelToken::new());
        assert_eq!(all, ["b", "a"].map(Password::new));
    }

    #[test]
    fn a_store_that_never_answers_can_be_left() {
        let cancel = CancelToken::new();
        cancel.cancel();
        let started = Instant::now();
        // Takes the place of a dialog nobody sees; the store is not touched.
        let (sender, receiver) = mpsc::channel::<()>();
        let waiting = thread::spawn(move || receiver.recv());
        let e = wait_for(&cancel, Duration::from_secs(60), move || {
            let _ = waiting.join();
            Ok(())
        })
        .unwrap_err();
        assert!(e.is_cancelled());
        let e = wait_for(&CancelToken::new(), Duration::from_millis(50), || {
            thread::sleep(Duration::from_secs(1));
            Ok(())
        })
        .unwrap_err();
        assert_eq!(e.code(), ErrorCode::PermissionDenied);
        assert!(started.elapsed() < Duration::from_secs(10));
        drop(sender);
    }
}
