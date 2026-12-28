//! Synthetic RAR 1.3 layout verified with RAR 4.20 for Linux. The first file
//! now uses neutral sample text and an independently calculated rolling sum.

use super::*;
use babydeer_core::testing::mutate;

fn sample() -> Vec<u8> {
    let mut bytes = b"RE~^\x07\x00\x80".to_vec();
    for (name, data, sum) in [
        ("HELLO.TXT", b"Archive\r\n".to_vec(), 0x5771u16),
        ("DIR\\TEST.BIN", (0..=255).collect(), 0xc1ffu16),
    ] {
        let len = data.len() as u32;
        bytes.extend(len.to_le_bytes());
        bytes.extend(len.to_le_bytes());
        bytes.extend(sum.to_le_bytes());
        bytes.extend((21 + name.len() as u16).to_le_bytes());
        bytes.extend(0x50006000u32.to_le_bytes());
        bytes.extend([0x20, 0, 2, name.len() as u8, 0]);
        bytes.extend(name.as_bytes());
        bytes.extend(data);
    }
    bytes
}

#[test]
fn pre_15_stored_files_use_a_rolling_sum() {
    let mut archive = open_bytes(sample(), &OpenOptions::default()).unwrap();
    assert_eq!(archive.info().variant.as_deref(), Some("RAR 1.3"));
    assert_eq!(archive.entries()[0].crc32, None);
    assert_eq!(
        read_all(&mut archive),
        [
            ("HELLO.TXT".into(), Ok(b"Archive\r\n".to_vec())),
            ("DIR/TEST.BIN".into(), Ok((0..=255).collect())),
        ]
    );
    let mut data = sample();
    data[7 + 21 + 9] ^= 1;
    let mut damaged = open_bytes(data, &OpenOptions::default()).unwrap();
    let read = read_all(&mut damaged);
    assert_eq!(read[0].1, Err(ErrorCode::ChecksumMismatch));
    assert!(read[1].1.is_ok());
}

#[test]
fn early_compression_and_encryption_are_only_listed() {
    for (at, value) in [(20, 3), (17, 4)] {
        let mut data = sample();
        data[7 + at] = value;
        let mut archive = open_bytes(data, &OpenOptions::default()).unwrap();
        assert_eq!(archive.entries()[0].encrypted, at == 17);
        let read = read_all(&mut archive);
        assert_eq!(read[0].1, Err(ErrorCode::UnsupportedMethod));
        assert!(read[1].1.is_ok());
    }
}

#[test]
fn early_damage_keeps_the_prefix() {
    let mut data = sample();
    data.truncate(55);
    assert!(open_bytes(data.clone(), &OpenOptions::default()).is_err());
    let mut archive = open_bytes(data, &lenient()).unwrap();
    assert!(archive.info().damaged);
    assert_eq!(
        read_all(&mut archive),
        [("HELLO.TXT".into(), Ok(b"Archive\r\n".to_vec()))]
    );
    mutate(&engine(), &sample(), "x.rar", 200);
}
