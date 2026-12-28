use babydeer_core::{ErrorCode, testing::mutate};

use super::{engine, fixture, open, read_all, unpack};

#[test]
fn a_help_file() {
    let files = unpack("chm/help.chm");
    let names: Vec<&str> = files.iter().map(|(name, _)| &name[..]).collect();
    assert_eq!(
        names,
        ["data.bin", "index.htm", "long.htm", "sub/푸른 숲.htm"]
    );
    let data: Vec<u8> = (0..40000u32).map(|i| (i * i % 251) as u8).collect();
    assert!(files[0].1 == data);
    assert!(files[1].1.starts_with(b"<html><head><title>Start</title>"));
    let line = |i: u32| format!("{} green bottles\n", i * 7919 % 997);
    let long = format!("<pre>{}</pre>", (0..5000).map(line).collect::<String>());
    assert!(files[2].1 == long.as_bytes());
    assert!(files[3].1.ends_with(b"</body></html>"));
}

#[test]
fn damage_is_noticed() {
    let whole = fixture("chm/help.chm");
    let archive = open(whole.clone(), "x.chm", false).unwrap();
    assert_eq!(archive.format().id, "chm");
    let entry = &archive.entries()[2];
    assert_eq!(entry.method.as_deref(), Some("LZX"));

    let half = whole[..whole.len() - 1000].to_vec();
    match open(half, "x.chm", false) {
        Err(error) => assert_eq!(error.code(), ErrorCode::Truncated),
        Ok(mut archive) => {
            let all = read_all(&mut archive);
            assert!(all.iter().any(|(_, data)| data.is_err()));
        }
    }
    let at = whole.windows(4).position(|w| w == b"PMGL").unwrap();
    let mut data = whole.clone();
    // The length of the first name.
    data[at + 20] = 0xff;
    let error = open(data.clone(), "x.chm", false).err().unwrap();
    assert_eq!(error.code(), ErrorCode::Corrupt);
    assert!(open(data, "x.chm", true).unwrap().info().damaged);

    let mut data = whole;
    data[4] = 4;
    let error = open(data, "x.chm", false).err().unwrap();
    assert_eq!(error.code(), ErrorCode::UnsupportedFormat);
}

#[test]
fn the_beginning_of_a_help_file() {
    let whole = fixture("chm/help.chm");
    let all = read_all(&mut open(whole.clone(), "x.chm", false).unwrap());
    // The packed content is what comes last.
    let half = whole[..whole.len() - 2500].to_vec();
    let cut = read_all(&mut open(half, "x.chm", false).unwrap());
    let mut intact = 0;
    for ((_, expected), (_, data)) in all.iter().zip(&cut) {
        match data {
            Ok(data) => {
                assert!(data == expected.as_ref().unwrap());
                intact += 1;
            }
            Err(e) => assert_eq!(e.code(), ErrorCode::Truncated),
        }
    }
    assert!(0 < intact && intact < all.len(), "{intact}");
}

/// The directory claims to have billions of chunks.
#[test]
fn a_directory_that_never_ends() {
    let mut data = fixture("chm/help.chm");
    let directory = u64::from_le_bytes(data[72..80].try_into().unwrap()) as usize;
    data[80..88].copy_from_slice(&(1u64 << 60).to_le_bytes());
    data[directory + 44..directory + 48].fill(0xff);
    let error = open(data.clone(), "x.chm", false).err().unwrap();
    assert_eq!(error.code(), ErrorCode::Truncated);
    assert!(!open(data, "x.chm", true).unwrap().entries().is_empty());
}

#[test]
fn hostile_input() {
    mutate(&engine(), &fixture("chm/help.chm"), "x.chm", 400);
}
