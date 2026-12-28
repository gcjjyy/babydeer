//! Finds out how large the content of a stream is without unpacking it.

use babydeer_codecs::lz4;
use babydeer_core::source::{SharedSource, SourceExt};

/// Give up after so many blocks. Damaged data may consist of very small ones.
const MAX_BLOCKS: usize = 200_000;

fn little_endian(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .rev()
        .fold(0, |value, byte| value << 8 | u64::from(*byte))
}

/// Add up what the headers of all Zstandard frames say
/// ([RFC 8878](https://www.rfc-editor.org/rfc/rfc8878)).
///
/// ```text
/// frame  28 B5 2F FD | flags | window (0-1) | dictionary (0-4) | size (0-8) | blocks | checksum (0-4)
/// block  whether it is the last (1 bit), type (2 bits), length (21 bits) | data
/// ```
pub(super) fn zstd(source: &SharedSource) -> Option<u64> {
    let mut total = 0u64;
    let mut at = 0u64;
    let mut blocks = 0;
    while at < source.size() {
        let header = source.read_up_to_at(at, 18).ok()?;
        if let [0x50..=0x5f, 0x2a, 0x4d, 0x18, len @ ..] = &header[..] {
            at = at.checked_add(8 + little_endian(len.get(..4)?))?;
            continue;
        }
        let [0x28, 0xb5, 0x2f, 0xfd, flags, rest @ ..] = &header[..] else {
            return None;
        };
        let has_window = flags & 0x20 == 0;
        let dictionary_len = [0, 1, 2, 4][usize::from(flags & 3)];
        let size_len = match flags >> 6 {
            0 if has_window => return None,
            0 => 1,
            size => 1 << size,
        };
        let size_at = usize::from(has_window) + dictionary_len;
        let size = little_endian(rest.get(size_at..size_at + size_len)?);
        // Two bytes begin where one ends.
        let size = if size_len == 2 { size + 256 } else { size };
        total = total.checked_add(size)?;
        at += (5 + size_at + size_len) as u64;
        loop {
            blocks += 1;
            if blocks > MAX_BLOCKS {
                return None;
            }
            let block = little_endian(&source.read_vec_at(at, 3).ok()?);
            let len = match block >> 1 & 3 {
                // A single byte that is repeated.
                1 => 1,
                _ => block >> 3,
            };
            at += 3 + len;
            if block & 1 != 0 {
                break;
            }
        }
        if flags & 4 != 0 {
            at += 4;
        }
    }
    (at == source.size()).then_some(total)
}

/// Add up what the headers of all LZ4 frames say, see [`lz4`] for the layout.
pub(super) fn lz4(source: &SharedSource) -> Option<u64> {
    let mut total = 0u64;
    let mut at = 0u64;
    let mut blocks = 0;
    while at < source.size() {
        let header = source.read_up_to_at(at, lz4::Header::MAX_LEN).ok()?;
        if let [0x50..=0x5f, 0x2a, 0x4d, 0x18, len @ ..] = &header[..] {
            at = at.checked_add(8 + little_endian(len.get(..4)?))?;
            continue;
        }
        let header = lz4::Header::parse(&header).ok()?;
        total = total.checked_add(header.size?)?;
        at += header.len as u64;
        loop {
            blocks += 1;
            if blocks > MAX_BLOCKS {
                return None;
            }
            let block = little_endian(&source.read_vec_at(at, 4).ok()?);
            at += 4;
            if block == 0 {
                break;
            }
            // The highest bit tells whether the block is compressed.
            at += block & 0x7fff_ffff;
            if header.has_block_checksums {
                at += 4;
            }
        }
        if header.has_checksum {
            at += 4;
        }
    }
    (at == source.size()).then_some(total)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn size(data: Vec<u8>) -> Option<u64> {
        let source: SharedSource = Arc::new(data);
        zstd(&source)
    }

    #[test]
    fn sizes_of_lz4_frames_are_added_up() {
        // Made by lz4 1.10.0 from "hello hello hello hello hello\n", with checksums of the
        // blocks.
        let small = b"\x04\x22\x4d\x18\x7c\x40\x1e\0\0\0\0\0\0\0\x7b\x10\0\0\0\
            \x6f\x68\x65\x6c\x6c\x6f\x20\x06\0\0\x50\x65\x6c\x6c\x6f\x0a\x8f\xf1\x2d\x4f\
            \0\0\0\0\x2d\x82\x03\x39";
        let size = |data: &[u8]| lz4(&(Arc::new(data.to_vec()) as SharedSource));
        assert_eq!(size(small), Some(30));
        let frames = [&small[..], b"\x50\x2a\x4d\x18\x01\0\0\0.", small].concat();
        assert_eq!(size(&frames), Some(60));
        assert_eq!(size(&frames[..frames.len() - 1]), None);
        assert_eq!(size(&[&small[..], b"garbage"].concat()), None);
    }

    #[test]
    fn sizes_of_zstandard_frames_are_added_up() {
        // Made by zstd 1.5.7 from "hello\n", with a checksum.
        let small =
            *b"\x28\xb5\x2f\xfd\x24\x06\x31\x00\x00\x68\x65\x6c\x6c\x6f\x0a\x53\x88\xbd\x91";
        assert_eq!(size(small.to_vec()), Some(6));
        let mut data = b"\x53\x2a\x4d\x18\x03\0\0\0abc".to_vec();
        data.extend(small);
        data.extend(small);
        assert_eq!(size(data.clone()), Some(12));
        data.pop();
        assert_eq!(size(data.clone()), None);
        data.extend(b"\0garbage");
        assert_eq!(size(data), None);
        // Four blocks in a frame with a size of two bytes.
        let mut data = b"\x28\xb5\x2f\xfd\x60\x04\x00".to_vec();
        data.extend(b"\x08\0\0a\x0a\x08\0a\x08\0\0b\x09\0\0c");
        assert_eq!(size(data), Some(260));
    }
}
