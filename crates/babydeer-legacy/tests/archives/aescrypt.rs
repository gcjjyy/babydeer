use babydeer_core::{ErrorCode, format::OpenOptions};

use super::{fixture, fixture_names, helpers, open, read_all, with_password};

fn decrypt(name: &str, password: &str) -> Vec<u8> {
    let data = fixture(&format!("aescrypt/{name}.txt.aes"));
    let options = with_password(password);
    let mut archive = helpers::open(data, &format!("{name}.txt.aes"), &options).unwrap();
    assert!(archive.info().encrypted);
    let (entry, content) = read_all(&mut archive).remove(0);
    let content = content.unwrap();
    assert_eq!(entry.path, format!("{name}.txt"));
    assert_eq!(entry.size.is_none(), name == "version3");
    content
}

#[test]
fn all_versions_are_decrypted() {
    let digits = b"0123456789ABCDEF".repeat(4);
    assert_eq!(decrypt("version0", "Hello"), b"0123456789ABCDEF0");
    assert_eq!(decrypt("version1-empty", "Hello"), b"");
    assert_eq!(decrypt("version1", "Hello"), b"0123456789ABCDEF0");
    assert_eq!(decrypt("version2", "Hello"), digits[..63]);
    assert_eq!(decrypt("version3", "apples"), b"Hello, World!\n");
}

#[test]
fn wrong_passwords_are_recognised() {
    for name in fixture_names("aescrypt") {
        for (options, code) in [
            (with_password("hello"), ErrorCode::WrongPassword),
            (OpenOptions::default(), ErrorCode::PasswordRequired),
        ] {
            let mut archive = helpers::open(fixture(&name), &name, &options).unwrap();
            let (_, data) = read_all(&mut archive).remove(0);
            assert_eq!(data.unwrap_err().code(), code, "{name}");
        }
    }
}

#[test]
fn changed_content_is_noticed() {
    let mut data = fixture("aescrypt/version2.txt.aes");
    let at = data.len() - 70;
    data[at] ^= 1;
    let mut archive = helpers::open(data, "x.aes", &with_password("Hello")).unwrap();
    let (_, data) = read_all(&mut archive).remove(0);
    assert_eq!(data.unwrap_err().code(), ErrorCode::ChecksumMismatch);
}

#[test]
fn other_files_are_not_taken_for_encrypted_ones() {
    let data = b"AES\x02 is what this file happens to begin with".to_vec();
    let error = open(data.clone(), "x.txt", false).unwrap_err();
    assert_eq!(error.code(), ErrorCode::UnknownFormat);
    let error = open(data, "x.aes", false).unwrap_err();
    assert_eq!(error.code(), ErrorCode::Truncated);
}

#[test]
fn damaged_input_does_no_harm() {
    for name in fixture_names("aescrypt") {
        // Making the key takes a while.
        let iterations = if name.contains('3') { 10 } else { 100 };
        helpers::mutate(&name, iterations);
    }
}
