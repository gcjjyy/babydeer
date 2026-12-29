//! Recovery records are used only on a salvage pass.

use super::*;

const DATA: usize = 1703;

fn plain() -> Vec<u8> {
    (0..DATA).map(|i| i.wrapping_mul(17) as u8).collect()
}

fn sum(header: &mut [u8]) {
    let crc = crc32fast::hash(&header[2..]) as u16;
    header[..2].copy_from_slice(&crc.to_le_bytes());
}

/// A single stored file and two parity sectors. The first sector in
/// each pair goes into the first parity sector, the second into the other.
fn protected(old: bool) -> Vec<u8> {
    let data = plain();
    let mut bytes = build::rar4(&[build::PackedFile {
        size: DATA as u32,
        solid: false,
        data: data.clone(),
    }]);
    bytes.truncate(bytes.len() - 7);
    bytes[10] = 0x40;
    sum(&mut bytes[7..20]);
    bytes[36..40].copy_from_slice(&crc32fast::hash(&data).to_le_bytes());
    bytes[44] = if old { 20 } else { 29 };
    bytes[45] = 0x30;
    sum(&mut bytes[20..53]);

    let mut parity = [0u8; 1024];
    let mut body = Vec::new();
    for (i, &byte) in bytes.iter().enumerate() {
        parity[i % 1024] ^= byte;
    }
    for chunk in bytes.chunks(512) {
        let mut full = [0; 512];
        full[..chunk.len()].copy_from_slice(chunk);
        body.extend((!crc32fast::hash(&full) as u16).to_le_bytes());
    }
    assert_eq!(body.len(), 8);
    body.extend(parity);
    let length = (body.len() as u32).to_le_bytes();
    let mut header = if old {
        let mut h = vec![0, 0, 0x78, 0, 0xc0, 26, 0];
        h.extend(length);
        h.extend([20, 2, 0, 4, 0, 0, 0]);
        h.extend(b"Protect!");
        h
    } else {
        let mut h = vec![0, 0, 0x7a, 0, 0xc0, 54, 0];
        h.extend(length);
        h.extend(length);
        h.push(2);
        let mut checksum = crc32fast::Hasher::new_with_initial(0xf000_0000);
        checksum.update(&body);
        h.extend(checksum.finalize().to_le_bytes());
        h.extend([0, 0, 0, 0, 29, 0x30, 2, 0, 0, 0, 0, 0]);
        h.extend(b"RRProtect+");
        h.extend(2u32.to_le_bytes());
        h.extend(4u64.to_le_bytes());
        h
    };
    sum(&mut header);
    bytes.extend(header);
    bytes.extend(body);
    bytes
}

#[test]
fn parity_restores_file_headers_and_data_only_in_salvage_mode() {
    for old in [true, false] {
        let mut data = protected(old);
        data[1550] ^= 0x55;
        let mut strict = open_bytes(data.clone(), &OpenOptions::default()).unwrap();
        assert_eq!(read_all(&mut strict)[0].1, Err(ErrorCode::ChecksumMismatch));
        let mut repaired = open_bytes(data.clone(), &lenient()).unwrap();
        assert_eq!(read_all(&mut repaired)[0].1, Ok(plain()));
        data[22] ^= 0x20;
        let mut repaired = open_bytes(data, &lenient()).unwrap();
        assert_eq!(read_all(&mut repaired), [("0".into(), Ok(plain()))]);
    }
}

#[test]
fn parity_cannot_replace_two_sectors_in_one_group_or_bad_parity() {
    for old in [true, false] {
        for second in [1100, 53 + DATA + if old { 26 } else { 54 } + 8 + 100] {
            let mut data = protected(old);
            data[100] ^= 0x55;
            data[second] ^= 0x66;
            let mut repaired = open_bytes(data, &lenient()).unwrap();
            assert_eq!(
                read_all(&mut repaired)[0].1,
                Err(ErrorCode::ChecksumMismatch)
            );
        }
    }
}

#[test]
fn rar5_single_sector() {
    let mut data = load("rar5-stored.rar");
    let needle = "안녕하세요".as_bytes();
    let at = data
        .windows(needle.len())
        .position(|s| s == needle)
        .unwrap();
    data[at] ^= 1;
    let mut strict = open_bytes(data.clone(), &OpenOptions::default()).unwrap();
    assert_eq!(read_all(&mut strict)[0].1, Err(ErrorCode::ChecksumMismatch));
    let mut repaired = open_bytes(data, &lenient()).unwrap();
    assert_eq!(
        read_all(&mut repaired)[0].1,
        Ok("안녕하세요\n".as_bytes().to_vec())
    );
}

#[test]
fn rar5_does_not_trust_a_damaged_or_multi_sector_copy() {
    let mut data = load("rar5-stored.rar");
    let text = "안녕하세요".as_bytes();
    let record = data.windows(4).position(|s| s == b"{RB}").unwrap();
    let first = data.windows(text.len()).position(|s| s == text).unwrap();
    data[first] ^= 1;
    for offset in [record + 80 + first, record + 58, record + 34, record + 16] {
        let mut bad = data.clone();
        bad[offset] ^= 3;
        let mut archive = open_bytes(bad, &lenient()).unwrap();
        assert_eq!(
            read_all(&mut archive)[0].1,
            Err(ErrorCode::ChecksumMismatch)
        );
    }
}

#[test]
fn a_bad_count_cannot_increase_the_repair_budget() {
    for old in [true, false] {
        let mut data = protected(old);
        data[100] ^= 0x55;
        let header = &mut data[53 + DATA..];
        if old {
            header[14..18].fill(0xff);
            sum(&mut header[..26]);
        } else {
            header[46..54].fill(0xff);
            sum(&mut header[..54]);
        }
        let mut archive = open_bytes(data, &lenient()).unwrap();
        assert_eq!(
            read_all(&mut archive)[0].1,
            Err(ErrorCode::ChecksumMismatch)
        );
    }
}

/// Keep the same envelope but replace the member with a single zero byte
/// and a BLAKE2sp digest in its extra area. The known digest comes from
/// the one-byte test in src/blake2sp.rs. There is no CRC-32 on the payload.
#[test]
fn rar5_single_sector_with_blake2sp_only() {
    let mut data = load("rar5-stored.rar");
    let mut fields = vec![62, 2, 3, 35, 1, 0, 1, 0, 0, 1, 17];
    fields.extend("folder/한글.txt".as_bytes());
    fields.extend([34, 2, 0]);
    fields.extend([
        0xa6, 0xb9, 0xee, 0xcc, 0x25, 0x22, 0x7a, 0xd7, 0x88, 0xc9, 0x9d, 0x3f, 0x23, 0x6d, 0xeb,
        0xc8, 0xda, 0x40, 0x88, 0x49, 0xe9, 0xa5, 0x17, 0x89, 0x78, 0x72, 0x7a, 0x81, 0x45, 0x7f,
        0x72, 0x39,
    ]);
    data[26..30].copy_from_slice(&crc32fast::hash(&fields).to_le_bytes());
    data[30..93].copy_from_slice(&fields);
    data[93] = 0;
    data.copy_within(0..94, 197);
    data[93] = 1;
    let mut strict = open_bytes(data.clone(), &OpenOptions::default()).unwrap();
    assert_eq!(read_all(&mut strict)[0].1, Err(ErrorCode::ChecksumMismatch));
    let mut repaired = open_bytes(data, &lenient()).unwrap();
    assert_eq!(read_all(&mut repaired)[0].1, Ok(vec![0]));
}
