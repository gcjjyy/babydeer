use babydeer_core::{EntryKind, ErrorCode, testing, time};

use super::{engine, fixture, open, read_all, unpack};

#[test]
fn methods_paths_and_unix_attributes() {
    let mut archive = open(fixture("ha/methods.ha"), "unknown", false).unwrap();
    assert_eq!(archive.format().id, "ha");
    let files = read_all(&mut archive);
    assert_eq!(files.len(), 4);
    assert_eq!(files[0].0.path, "demo");
    assert_eq!(files[0].1.as_ref().unwrap(), b"abc");
    let mut pattern = b"BabyDeer!\n".repeat(12);
    pattern.extend(0..=255);
    for (i, method) in [(1, "ASC"), (2, "HSC")] {
        let (entry, content) = &files[i];
        assert_eq!(entry.path, format!("한글/{}.txt", method.to_lowercase()));
        assert_eq!(entry.meta.unix_mode, Some(0o644));
        assert_eq!(entry.meta.modified, time::from_unix(1049522828));
        assert_eq!(entry.method.as_deref(), Some(method));
        assert_eq!(content.as_ref().unwrap(), &pattern.repeat(150));
    }
    assert_eq!(files[3].0.path, "한글");
    assert_eq!(files[3].0.meta.kind, EntryKind::Directory);
}

#[test]
fn the_last_length_escape_has_weight_one() {
    let files = unpack("ha/small.ha");
    assert_eq!(files[0].1.len(), 6200);
    assert_eq!(&files[0].1[4132..4138], &[4, 5, 0, 5, 1, 2]);
}

#[test]
fn independently_packed_text() {
    let asc = unpack("ha/asc.ha");
    let hsc = unpack("ha/hsc.ha");
    assert!(asc[0].1.len() > 11_000);
    assert_eq!(asc[0].1, hsc[0].1);
}

#[test]
fn damage_is_local_and_partial_headers_can_be_skipped_at_the_end() {
    let mut file = fixture("ha/methods.ha");
    file[13] ^= 1;
    file.pop();
    assert!(open(file.clone(), "example.ha", false).is_err());
    let mut archive = open(file, "example.ha", true).unwrap();
    assert!(archive.info().damaged);
    let files = read_all(&mut archive);
    assert_eq!(files.len(), 3);
    assert_eq!(
        files[0].1.as_ref().unwrap_err().code(),
        ErrorCode::ChecksumMismatch
    );
    assert!(files[1].1.is_ok() && files[2].1.is_ok());
}

#[test]
fn a_short_magic_number_is_not_enough() {
    for data in [b"HA! This is plain text.".to_vec(), b"HA\0\0junk".to_vec()] {
        assert!(open(data, "sample.ha", false).is_err());
    }
}

#[test]
fn malformed_archives_do_no_harm() {
    let sample = fixture("ha/methods.ha");
    testing::mutate(&engine(), &sample, "sample.ha", 120);
}
