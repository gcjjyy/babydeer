//! Single-track data images from the ISO to LCD converter of CDSpace 5.0.
//! The [fixture](../../../tests/fixtures/README.md) is one such conversion.
//! The 4096-byte header includes a CD table of contents and a description
//! of the data track. Every stored sector has its own one-byte tag.

use std::sync::Arc;

use babydeer_core::{Error, Result, source::SharedSource};

use super::{Mode, Run, SECTOR};
use crate::fields::Fields;

pub(super) const MAGIC: &[u8] = b"Shin, Joon-il. SPACE INTERNATIONAL/SOUTH KOREA\x1a\xff";
pub(super) const MARKER: &[u8] = b"S";

pub(super) fn track(file: &SharedSource, head: &[u8]) -> Result<Run> {
    const AT: u64 = 4096;
    const STRIDE: u64 = SECTOR + 1;
    if head.len() < AT as usize {
        return Err(Error::truncated("incomplete CDSpace LCD header"));
    }
    let count = u64::from(head.u32_le(0x93c));
    if head.u16_le(0x30) != 0x0210
        || head.byte(0xa4) != 1
        || head.byte(0xaf) != 1
        || head.u32_le(0x934) != AT as u32
        || head.u32_le(0x940) != SECTOR as u32
        || head.u32_le(0x950) != SECTOR as u32
    {
        return Err(Error::unsupported_format(
            "only plain single-track CDSpace LCD data images are supported",
        ));
    }
    if count == 0 || count != u64::from(head.u32_le(0x948)) {
        return Err(Error::corrupt("invalid CDSpace LCD sector count"));
    }
    if file.size() < AT + count * STRIDE {
        return Err(Error::truncated("the CDSpace LCD data track is incomplete"));
    }
    Ok(Run {
        track: 1,
        session: 1,
        first: 0,
        count,
        file: Arc::clone(file),
        at: AT,
        sector_len: STRIDE,
        data_at: 1,
        mode: Mode::Lcd,
        is_swapped: false,
    })
}
