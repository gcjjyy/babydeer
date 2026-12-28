//! Parsing and writing of the records described in the [crate documentation](crate).

/// Size of the header that every volume begins with.
pub const VOLUME_HEADER_LEN: u64 = 8;
/// Size of the record that every volume ends with.
pub const TRAILER_LEN: u64 = 16;
/// The only version seen in real archives.
pub const VERSION: u16 = 10;

pub const VOLUME: [u8; 4] = *b"ALZ\x01";
pub const MEMBER: [u8; 4] = *b"BLZ\x01";
pub const COMMENTS: [u8; 4] = *b"ELZ\x01";
pub const END: [u8; 4] = *b"CLZ\x01";
/// Last four bytes of the last volume.
pub const NO_MORE_VOLUMES: [u8; 4] = *b"CLZ\x02";
/// Last four bytes of all other volumes.
pub const MORE_VOLUMES: [u8; 4] = *b"CLZ\x03";

pub const ATTRIBUTE_READ_ONLY: u8 = 0x01;
pub const ATTRIBUTE_HIDDEN: u8 = 0x02;
pub const ATTRIBUTE_SYSTEM: u8 = 0x04;
pub const ATTRIBUTE_DIRECTORY: u8 = 0x10;
pub const ATTRIBUTE_ARCHIVE: u8 = 0x20;

pub const FLAG_ENCRYPTED: u8 = 0x01;
/// The check byte of the cipher header comes from the time, not the checksum.
pub const FLAG_CHECK_TIME: u8 = 0x08;

pub const METHOD_STORE: u8 = 0;
pub const METHOD_BZIP2: u8 = 1;
pub const METHOD_DEFLATE: u8 = 2;
pub const METHOD_OBFUSCATED: u8 = 3;

/// Length of a [`Head`] with the widest size fields.
pub const MAX_HEAD_LEN: usize = 35;
const MIN_HEAD_LEN: usize = 13;

/// The part of a member record in front of the name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Head {
    /// Length of the name in bytes.
    pub name_len: u16,
    pub attributes: u8,
    /// DOS date in the upper half, DOS time in the lower one.
    pub time: u32,
    /// `FLAG_*`, the lower half of the descriptor.
    pub flags: u8,
    /// Missing for folders and empty files.
    pub body: Option<Body>,
}

/// Header fields describing the content of a member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Body {
    /// Number of bytes of each size field: 1, 2, 4 or 8.
    pub width: u8,
    pub method: u8,
    /// CRC-32 of the unpacked content.
    pub crc: u32,
    /// Length of the data, without the header of the cipher.
    pub packed: u64,
    pub unpacked: u64,
}

/// Why something is not the head of a member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadHead {
    /// The data ends too early.
    Short,
    /// The width of the size fields is impossible.
    Width,
}

fn number(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .rev()
        .fold(0, |value, &byte| value << 8 | u64::from(byte))
}

impl Head {
    /// Parse a head whose signature has been checked. Returns its length, too.
    pub fn parse(bytes: &[u8]) -> Result<(Head, usize), BadHead> {
        let field = |at: usize, len: usize| {
            let bytes = bytes.get(at..at + len).ok_or(BadHead::Short)?;
            Ok(number(bytes))
        };
        let descriptor = field(11, 1)? as u8;
        // Read for its presence only; its meaning is unknown.
        field(12, 1)?;
        let mut head = Head {
            name_len: field(4, 2)? as u16,
            attributes: field(6, 1)? as u8,
            time: field(7, 4)? as u32,
            flags: descriptor & 0x0f,
            body: None,
        };
        let width = descriptor >> 4;
        if width == 0 {
            return Ok((head, MIN_HEAD_LEN));
        }
        if !matches!(width, 1 | 2 | 4 | 8) {
            return Err(BadHead::Width);
        }
        let n = usize::from(width);
        head.body = Some(Body {
            width,
            method: field(13, 1)? as u8,
            crc: field(15, 4)? as u32,
            packed: field(19, n)?,
            unpacked: field(19 + n, n)?,
        });
        Ok((head, 19 + 2 * n))
    }

    /// Length of the written form.
    pub fn len(&self) -> usize {
        match self.body {
            Some(body) => 19 + 2 * usize::from(body.width),
            None => MIN_HEAD_LEN,
        }
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        let width = self.body.map_or(0, |body| body.width);
        out.extend(MEMBER);
        out.extend(self.name_len.to_le_bytes());
        out.push(self.attributes);
        out.extend(self.time.to_le_bytes());
        out.push(width << 4 | self.flags);
        out.push(0);
        if let Some(body) = self.body {
            out.push(body.method);
            out.push(0);
            out.extend(body.crc.to_le_bytes());
            for size in [body.packed, body.unpacked] {
                out.extend(size.to_le_bytes().iter().take(usize::from(width)));
            }
        }
    }

    /// Folders have no content. If there is some, the attribute must be damaged,
    /// and nobody would notice that the content is missing.
    pub fn is_directory(&self) -> bool {
        self.attributes & ATTRIBUTE_DIRECTORY != 0 && self.body.is_none_or(|b| b.unpacked == 0)
    }

    pub fn is_encrypted(&self) -> bool {
        self.flags & FLAG_ENCRYPTED != 0
    }
}

/// The narrowest size fields ALZip would use for these sizes.
pub fn width_for(packed: u64, unpacked: u64) -> u8 {
    match packed.max(unpacked) {
        0..=0xffff => 2,
        0x1_0000..=0xffff_ffff => 4,
        _ => 8,
    }
}

/// The header of volume `index`.
pub fn volume_header(index: u32) -> [u8; 8] {
    let [v0, v1] = VERSION.to_le_bytes();
    let [i0, i1, ..] = index.to_le_bytes();
    let [a, l, z, one] = VOLUME;
    [a, l, z, one, v0, v1, i0, i1]
}

/// The end of a volume. In the last volume this is the end record of the
/// archive.
pub fn trailer(last: bool) -> [u8; 16] {
    let mut out = [0; 16];
    out[..4].copy_from_slice(&END);
    out[12..].copy_from_slice(if last {
        &NO_MORE_VOLUMES
    } else {
        &MORE_VOLUMES
    });
    out
}

/// Whether these 16 bytes are the end of a volume, with `mark` as its last four.
pub fn is_trailer(bytes: &[u8], mark: [u8; 4]) -> bool {
    bytes.starts_with(&END) && bytes.ends_with(&mark)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heads_survive_a_round_trip_with_every_width() {
        for (width, value) in [(1, 0x7f), (2, 0xfedc), (4, 0xfedc_ba98), (8, u64::MAX - 5)] {
            let head = Head {
                name_len: 0x1234,
                attributes: 0x21,
                time: 0x5d97_645c,
                flags: FLAG_ENCRYPTED,
                body: Some(Body {
                    width,
                    method: METHOD_DEFLATE,
                    crc: 0xdead_beef,
                    packed: value,
                    unpacked: value - 1,
                }),
            };
            let mut bytes = Vec::new();
            head.write(&mut bytes);
            assert_eq!(bytes.len(), head.len());
            assert_eq!(Head::parse(&bytes), Ok((head, bytes.len())));
            for len in 0..bytes.len() {
                assert_eq!(Head::parse(&bytes[..len]), Err(BadHead::Short));
            }
        }
    }

    #[test]
    fn impossible_widths_are_refused() {
        let mut bytes = MEMBER.to_vec();
        bytes.resize(MAX_HEAD_LEN, 0);
        for width in [3, 5, 6, 7, 9, 15] {
            bytes[11] = width << 4;
            assert_eq!(Head::parse(&bytes), Err(BadHead::Width));
        }
    }

    #[test]
    fn widths_follow_the_larger_size() {
        assert_eq!(width_for(0xffff, 1), 2);
        assert_eq!(width_for(1, 0x1_0000), 4);
        assert_eq!(width_for(0xffff_ffff, 0xffff_ffff), 4);
        assert_eq!(width_for(0x1_0000_0000, 5), 8);
    }
}
