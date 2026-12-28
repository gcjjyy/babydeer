//! Just enough knowledge of the headers to damage or change certain parts of an
//! archive.

use std::ops::Range;

/// A header and what follows it.
#[derive(Debug, Clone)]
pub struct Block {
    pub kind: u8,
    pub header: Range<usize>,
    pub data: Range<usize>,
}

impl Block {
    pub fn is_file(&self) -> bool {
        matches!(self.kind, 0x74 | 2)
    }
}

/// Whether it has the format of RAR 5.
fn is_new(archive: &[u8]) -> bool {
    archive[6] == 1
}

/// Reads a number of variable length at `at` and moves on.
fn vint(archive: &[u8], at: &mut usize) -> usize {
    let mut value = 0;
    for shift in (0..).step_by(7) {
        let byte = archive[*at];
        *at += 1;
        value |= usize::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            break;
        }
    }
    value
}

/// All blocks of a volume whose headers are not encrypted.
pub fn blocks(archive: &[u8]) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut start = if is_new(archive) { 8 } else { 7 };
    while start < archive.len() {
        let (kind, end, len);
        if is_new(archive) {
            let mut at = start + 4;
            let size = vint(archive, &mut at);
            end = at + size;
            kind = archive[at];
            at += 1;
            let flags = vint(archive, &mut at);
            if flags & 1 != 0 {
                vint(archive, &mut at);
            }
            len = if flags & 2 != 0 {
                vint(archive, &mut at)
            } else {
                0
            };
        } else {
            let header = &archive[start..];
            kind = header[2];
            end = start + usize::from(u16::from_le_bytes([header[5], header[6]]));
            len = if header[4] & 0x80 != 0 {
                u32::from_le_bytes(header[7..11].try_into().unwrap()) as usize
            } else {
                0
            };
        }
        blocks.push(Block {
            kind,
            header: start..end,
            data: end..end + len,
        });
        start = end + len;
        // Only padding follows after the end of the archive.
        if matches!(kind, 0x7b | 5) {
            break;
        }
    }
    blocks
}

/// Change a header and make its checksum right again.
pub fn change(archive: &mut [u8], block: &Block, change: impl FnOnce(&mut [u8])) {
    let is_new = is_new(archive);
    let header = &mut archive[block.header.clone()];
    change(header);
    let crc_len = if is_new { 4 } else { 2 };
    let crc = crc32fast::hash(&header[crc_len..]).to_le_bytes();
    header[..crc_len].copy_from_slice(&crc[..crc_len]);
}

/// The places in a RAR 5 file header of the flags for files and of the number
/// that describes the compression.
pub fn flags_and_compression(header: &[u8]) -> (usize, usize) {
    // Size, type and flags.
    let mut at = 4;
    vint(header, &mut at);
    vint(header, &mut at);
    let flags = vint(header, &mut at);
    // Sizes of the extra area and of the data.
    for _ in 0..(flags & 3).count_ones() {
        vint(header, &mut at);
    }
    let place = at;
    let flags = vint(header, &mut at);
    // Unpacked size, attributes, then time and CRC-32.
    vint(header, &mut at);
    vint(header, &mut at);
    (place, at + 4 * (flags >> 1 & 3).count_ones() as usize)
}
