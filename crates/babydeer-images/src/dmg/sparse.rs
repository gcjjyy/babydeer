//! `.sparseimage`: a disk of which only the parts in use are stored.
//!
//! ```text
//!  0 "sprs"   4 u32 version (3)   8 u32 sectors in a band
//! 16 u32 sectors of the disk, or 0 if there are too many, 28 u64 the same
//! 20 u64 where the next table is, or 0
//! 64 u32 for each band in the file: its number on the disk, beginning with 1, or 0
//! ```
//!
//! Numbers are big-endian, sectors have 512 bytes. This takes 4096 bytes, and the bands
//! follow. If there are more than fit into the table, another one is behind them, again
//! with its bands:
//!
//! ```text
//!  0 "sprs"   4 u32 number of this table, from 0   12 u64 where the next one is, or 0
//! 56 u32 for each band, as above
//! ```
//!
//! The facts are from the documentation of
//! [libmodi](https://github.com/libyal/libmodi/blob/main/documentation/Mac%20OS%20disk%20image%20types.asciidoc),
//! those about further tables from [fstool](https://crates.io/crates/fstool) (MIT).

use std::sync::Arc;

use babydeer_core::{
    Error, Result,
    mapped::{Extents, Piece},
    source::{SharedSource, SourceExt},
};

use crate::fields::Fields;

pub(super) const MAGIC: &[u8] = b"sprs\0\0\0\x03";

pub(super) fn open(file: &SharedSource) -> Result<SharedSource> {
    const HEAD_LEN: usize = 4096;
    const SECTOR: u64 = 512;
    let broken = || Error::corrupt("the table of the sparse image is damaged");
    let mut head = file.read_vec_at(0, HEAD_LEN)?;
    let band_len = u64::from(head.u32_be(8)) * SECTOR;
    let sectors = match head.u32_be(16) {
        0 => head.u64_be(28),
        sectors => sectors.into(),
    };
    let size = sectors.checked_mul(SECTOR).ok_or_else(broken)?;
    if band_len == 0 {
        return Err(Error::corrupt(
            "the sparse image has bands without a length",
        ));
    }
    let mut bands = Vec::new();
    let (mut table_at, mut next_at) = (64, 20);
    let mut bands_at = HEAD_LEN as u64;
    loop {
        for (place, number) in (0..).zip(head[table_at..].as_chunks::<4>().0) {
            let number = u32::from_be_bytes(*number);
            if let Some(number) = number.checked_sub(1) {
                let start = u64::from(number).checked_mul(band_len);
                let start = start.ok_or_else(broken)?;
                bands.push((start, bands_at.saturating_add(place * band_len)));
            }
        }
        let next = head.u64_be(next_at);
        if next == 0 {
            break;
        }
        // Always further on, so that this comes to an end.
        if next < bands_at {
            return Err(broken());
        }
        head = file.read_vec_at(next, HEAD_LEN)?;
        if !head.starts_with(b"sprs") {
            return Err(broken());
        }
        (table_at, next_at) = (56, 12);
        bands_at = next + HEAD_LEN as u64;
    }
    bands.sort_unstable();
    let mut pieces = Vec::with_capacity(2 * bands.len() + 1);
    let mut end = 0;
    for (start, at) in bands {
        let gap = start.checked_sub(end).filter(|_| start < size);
        let gap = gap.ok_or_else(broken)?;
        let len = band_len.min(size - start);
        pieces.extend([Piece::Zeros { len: gap }, Piece::Data { at, len }]);
        end = start + len;
    }
    pieces.push(Piece::Zeros { len: size - end });
    Ok(Arc::new(Extents::new(Arc::clone(file), pieces)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bands_are_in_the_order_of_the_table() {
        let mut file = vec![0; 4096];
        file[..8].copy_from_slice(MAGIC);
        file[11] = 1;
        file[19] = 4;
        file[67] = 3;
        file[71] = 1;
        file.extend([7; 512]);
        file.extend([9; 512]);
        let disk = open(&(Arc::new(file.clone()) as SharedSource)).unwrap();
        let expected = [[9; 512], [0; 512], [7; 512], [0; 512]].concat();
        assert!(disk.read_vec_at(0, 2048).unwrap() == expected);
        assert_eq!(disk.size(), 2048);
        let mut far = file.clone();
        far[8..12].fill(0xff);
        far[64..68].fill(0xff);
        assert!(open(&(Arc::new(far) as SharedSource)).is_err());
        for number in [5, 1] {
            file[67] = number;
            assert!(open(&(Arc::new(file.clone()) as SharedSource)).is_err());
        }
    }

    #[test]
    fn further_tables_follow_the_bands() {
        const BANDS: usize = 1008;
        let mut file = vec![0; 4096];
        file[..8].copy_from_slice(MAGIC);
        file[11] = 1;
        file[34..36].copy_from_slice(&2000u16.to_be_bytes());
        for band in 0..BANDS {
            file[64 + 4 * band..][..4].copy_from_slice(&(band as u32 + 1).to_be_bytes());
            file.extend([band as u8; 512]);
        }
        let next = file.len() as u64;
        file[20..28].copy_from_slice(&next.to_be_bytes());
        let mut table = vec![0; 4096];
        table[..4].copy_from_slice(b"sprs");
        table[56..60].copy_from_slice(&1500u32.to_be_bytes());
        file.extend(table);
        file.extend([77; 512]);
        let open = |file: &[u8]| open(&(Arc::new(file.to_vec()) as SharedSource));
        let disk = open(&file).unwrap();
        assert_eq!(disk.size(), 2000 * 512);
        assert_eq!(
            disk.read_vec_at(1007 * 512, 1).unwrap(),
            [(1007 % 256) as u8]
        );
        assert_eq!(disk.read_vec_at(1499 * 512, 512).unwrap(), [77; 512]);
        assert_eq!(disk.read_vec_at(1500 * 512, 1).unwrap(), [0]);
        // A table that follows itself.
        file[next as usize + 12..][..8].copy_from_slice(&next.to_be_bytes());
        assert!(open(&file).is_err());
    }
}
