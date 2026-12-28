//! Encrypted archives.

use std::sync::Mutex;

use babydeer_core::{
    EntryKind,
    ErrorCode::{PasswordRequired, UnsupportedMethod, WrongPassword},
    password::PasswordRequest,
};

use super::*;

/// The archives encrypted with [`PASSWORD`], and whether their names are, too.
const ENCRYPTED: [(&str, bool); 4] = [
    ("rar4-password.rar", false),
    ("rar4-hidden.rar", true),
    ("rar5-password.rar", false),
    ("rar5-hidden.part01.rar", true),
];

/// Of `rar4-long-password.rar`.
const LONG: &str = "abcdefghijklmnopqrstuvwxyz0123456789ABCD";

#[test]
fn the_right_password() {
    for (name, hidden) in ENCRYPTED {
        let mut archive = open(&fixture(name));
        let info = archive.info();
        assert!(info.encrypted);
        assert_eq!(info.names_encrypted, hidden);
        let all = archive.entries().len();
        assert_eq!(all, 3 + usize::from(name == "rar5-password.rar"));
        assert_eq!(intact(&read_all(&mut archive)).len(), all, "{name}");
    }
}

#[test]
fn a_wrong_password_or_none() {
    let wrong = (with_password("PW"), WrongPassword);
    let missing = (OpenOptions::default(), PasswordRequired);
    for (options, code) in [wrong, missing] {
        for (name, hidden) in ENCRYPTED {
            let result = try_open(&fixture(name), &options);
            if hidden {
                let error = result.unwrap_err();
                assert_eq!(error.code(), code);
                assert_eq!(error.path(), Some(&*fixture(name)));
                continue;
            }
            for (path, data) in read_all(&mut result.unwrap()) {
                assert_eq!(data, Err(code), "{name}, {path}");
            }
        }
    }
}

#[test]
fn people_are_asked_until_the_password_is_right() {
    for (name, _) in ENCRYPTED {
        let attempts = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&attempts);
        let provider = move |request: &PasswordRequest<'_>| {
            log.lock().unwrap().push(request.attempt);
            let answer = ["no", "PW", PASSWORD].get(request.attempt as usize);
            answer.map(|&password| Password::new(password))
        };
        let options = OpenOptions {
            passwords: Arc::new(Passwords::none().with_provider(Arc::new(provider))),
            ..OpenOptions::default()
        };
        let mut archive = try_open(&fixture(name), &options).unwrap();
        let all = archive.entries().len();
        assert_eq!(intact(&read_all(&mut archive)).len(), all);
        assert_eq!(*attempts.lock().unwrap(), [0, 1, 2], "{name}");
    }
}

/// Whoever has no password at hand for the first file may well have one later. The
/// next file needs the first one, too.
#[test]
fn dismissing_the_question_and_trying_again() {
    for name in ["rar4-solid-password.rar", "rar5-solid-password.rar"] {
        let answers = Mutex::new(vec![Some(Password::new(PASSWORD)), None]);
        let provider = move |_: &PasswordRequest<'_>| answers.lock().unwrap().pop().unwrap();
        let options = OpenOptions {
            passwords: Arc::new(Passwords::none().with_provider(Arc::new(provider))),
            ..OpenOptions::default()
        };
        let mut archive = try_open(&fixture(name), &options).unwrap();
        let first = read_selected(&mut archive, &Selection::from_iter([0]));
        assert_eq!(first[0].1, Err(PasswordRequired), "{name}");
        let second = read_selected(&mut archive, &Selection::from_iter([1]));
        assert_eq!(second[0].1.as_ref().err(), None, "{name}");
        assert_eq!(intact(&second), ["notes.txt"]);
    }
}

/// From 29 characters on, RAR 3 and 4 do not compute the SHA-1 one would expect.
#[test]
fn long_passwords() {
    let path = fixture("rar4-long-password.rar");
    let mut archive = try_open(&path, &with_password(LONG)).unwrap();
    let all = ["empty.txt", "sound.bin", "folder/empty"];
    assert_eq!(intact(&read_all(&mut archive)), all);
    let mut archive = try_open(&path, &with_password(&LONG[..39])).unwrap();
    let found = read_all(&mut archive);
    assert_eq!(found[1], ("sound.bin".to_owned(), Err(WrongPassword)));
}

/// They are part of the data in RAR 3 and 4. Nobody is asked for a password just
/// to see them, but after encrypted headers it is known.
#[test]
fn targets_of_encrypted_links() {
    let link = |target: &str| EntryKind::Symlink {
        target: target.to_owned(),
    };
    for (name, listed) in [
        ("rar4-hidden-link.rar", "notes.txt"),
        ("rar4-password-link.rar", ""),
    ] {
        let mut archive = open(&fixture(name));
        assert_eq!(entry(&archive, "link").meta.kind, link(listed));
        let mut found = None;
        let mut sink = |entry: &Entry, _: &mut dyn Read| {
            found = Some(entry.meta.kind.clone());
            Ok(Flow::Continue)
        };
        archive
            .read_entries(&Selection::All, &Ctx::default(), &mut sink)
            .unwrap();
        assert_eq!(found, Some(link("notes.txt")));
    }
}

/// The checksums are useless without the password and are not shown.
#[test]
fn checksums_of_encrypted_files() {
    let archive = open(&fixture("rar5-password.rar"));
    assert_eq!(entry(&archive, "notes.txt").crc32, None);
    let archive = open(&fixture("rar4-password.rar"));
    let expected = crc32fast::hash(&content("notes.txt"));
    assert_eq!(entry(&archive, "notes.txt").crc32, Some(expected));
}

#[test]
fn the_encryption_of_rar_2_is_unsupported() {
    let mut archive = open(&fixture("rar2-password.rar"));
    let mut messages = Vec::new();
    let mut sink = |_: &Entry, data: &mut dyn Read| {
        let error = Error::from(data.read_to_end(&mut Vec::new()).unwrap_err());
        assert_eq!(error.code(), UnsupportedMethod);
        messages.push(error.message().to_owned());
        Ok(Flow::Continue)
    };
    archive
        .read_entries(&Selection::All, &Ctx::default(), &mut sink)
        .unwrap();
    assert_eq!(messages, ["the encryption of RAR 2.0 is not supported"]);
}
