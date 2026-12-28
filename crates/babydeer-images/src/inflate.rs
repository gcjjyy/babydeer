//! Blocks of zlib data.

use babydeer_core::{Error, Result};
use flate2::{Decompress, FlushDecompress, Status};

/// Unpack zlib data of exactly `len` bytes and verify its checksum.
pub(crate) fn zlib(packed: &[u8], len: usize) -> Result<Vec<u8>> {
    let wrong_len = || Error::corrupt("a compressed block has the wrong length");
    let mut data = vec![0; len];
    let mut state = Decompress::new(true);
    match state.decompress(packed, &mut data, FlushDecompress::Finish) {
        Ok(Status::StreamEnd) if state.total_out() == len as u64 => Ok(data),
        Ok(Status::StreamEnd) => Err(wrong_len()),
        Ok(_) if state.total_in() == packed.len() as u64 => {
            Err(Error::truncated("a compressed block ends too early"))
        }
        Ok(_) => Err(wrong_len()),
        Err(e) => Err(Error::corrupt("a compressed block is damaged").with_source(e)),
    }
}
