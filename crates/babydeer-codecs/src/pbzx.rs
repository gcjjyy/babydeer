//! `pbzx`, a wrapper around xz that Apple uses for the files in software packages.
//!
//! ```text
//! "pbzx"   u64 length of most parts
//! for each part:   u64 unpacked length   u64 packed length   the data
//! ```
//!
//! Numbers are big-endian. The data of a part is a complete xz stream, or the content as it
//! is if both lengths are the same. The last part may be followed by an empty one. Apple
//! has not documented the format; the facts are from the crate
//! [pbzx](https://crates.io/crates/pbzx) and from real packages.

use std::{
    fmt,
    io::{self, Read},
    sync::Arc,
};

use babydeer_core::{
    Error, Limits, Result,
    source::{SharedSource, SourceExt},
};

use crate::{
    parts::{PartReader, threads_for},
    xz,
};

pub const MAGIC: &[u8] = b"pbzx";

const HEADER_LEN: u64 = 12;
const PART_HEADER_LEN: usize = 16;

/// A part of the data.
#[derive(Debug, Clone, Copy)]
struct Part {
    at: u64,
    packed_len: u64,
    len: u64,
}

/// Finds one part after the other. Ends after an error.
struct Parts {
    source: SharedSource,
    at: u64,
}

impl Parts {
    fn read(&mut self) -> Result<Option<Part>> {
        let truncated = || Error::truncated("the pbzx data ends too early");
        let header = self.source.read_up_to_at(self.at, PART_HEADER_LEN)?;
        if header.is_empty() {
            return Ok(None);
        }
        let header = header.first_chunk::<PART_HEADER_LEN>();
        let [len, packed_len] = *header.ok_or_else(truncated)?.as_chunks::<8>().0 else {
            return Err(truncated());
        };
        let (len, packed_len) = (u64::from_be_bytes(len), u64::from_be_bytes(packed_len));
        let at = self.at + PART_HEADER_LEN as u64;
        let end = at.checked_add(packed_len);
        if packed_len == 0 && len == 0 && at == self.source.size() {
            return Ok(None);
        }
        // Nothing gets smaller than this. Small parts can become longer, if the program
        // packs them nevertheless.
        if packed_len == 0 || len / 8000 > packed_len {
            return Err(Error::corrupt(
                "the length of a part of the pbzx data is wrong",
            ));
        }
        if end.is_none_or(|end| end > self.source.size()) {
            return Err(truncated());
        }
        self.at = at + packed_len;
        Ok(Some(Part {
            at,
            packed_len,
            len,
        }))
    }
}

impl Iterator for Parts {
    type Item = Result<Part>;

    fn next(&mut self) -> Option<Self::Item> {
        let part = self.read().transpose();
        if matches!(part, Some(Err(_))) {
            self.at = self.source.size();
        }
        part
    }
}

/// Size of the content. `None` if something is wrong with the data.
pub fn unpacked_size(source: &SharedSource) -> Option<u64> {
    let source = Arc::clone(source);
    let mut parts = Parts {
        source,
        at: HEADER_LEN,
    };
    parts.try_fold(0u64, |sum, part| sum.checked_add(part.ok()?.len))
}

/// Unpacks up to `threads` parts at a time.
pub struct Decoder(PartReader<Parts, Result<Part>>);

impl fmt::Debug for Decoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Decoder").field(&self.0).finish()
    }
}

impl Decoder {
    pub fn new(source: SharedSource, threads: usize, limits: &Limits) -> Result<Self> {
        let header = source.read_vec_at(0, HEADER_LEN as usize)?;
        let usual_len = match header
            .strip_prefix(MAGIC)
            .and_then(|rest| rest.first_chunk())
        {
            Some(len) => u64::from_be_bytes(*len),
            None => return Err(Error::corrupt("this is not pbzx data")),
        };
        let limits = *limits;
        let parts = Parts {
            source: Arc::clone(&source),
            at: HEADER_LEN,
        };
        let unpack = move |part: Result<Part>| unpack(&source, part?, &limits);
        let threads = threads_for(usual_len, threads);
        Ok(Decoder(PartReader::new(parts, threads, unpack)))
    }
}

impl Read for Decoder {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

fn unpack(source: &SharedSource, part: Part, limits: &Limits) -> Result<Vec<u8>> {
    limits.check_decoder_memory(part.len.saturating_add(part.packed_len))?;
    let too_large = |_| Error::limit("a part of the pbzx data is too large");
    if part.packed_len == part.len {
        let len = usize::try_from(part.len).map_err(too_large)?;
        return source.read_vec_at(part.at, len);
    }
    let packed = source.slice(part.at, part.packed_len)?;
    let mut data = Vec::new();
    data.reserve_exact(usize::try_from(part.len).map_err(too_large)?);
    xz::Decoder::new(packed, None, 1, limits)
        .take(part.len + 1)
        .read_to_end(&mut data)?;
    match data.len() as u64 == part.len {
        true => Ok(data),
        false => Err(Error::corrupt(
            "a part of the pbzx data has the wrong length",
        )),
    }
}

#[cfg(test)]
mod tests {
    use babydeer_core::ErrorCode;
    use lzma_rust2::{XzOptions, XzWriter};
    use std::io::Write;

    use super::*;

    fn part(content: &[u8], is_packed: bool) -> Vec<u8> {
        let data = match is_packed {
            false => content.to_vec(),
            true => {
                let mut writer = XzWriter::new(Vec::new(), XzOptions::with_preset(1)).unwrap();
                writer.write_all(content).unwrap();
                writer.finish().unwrap()
            }
        };
        let lens = [content.len(), data.len()].map(|len| (len as u64).to_be_bytes());
        [lens.concat(), data].concat()
    }

    fn unpack(data: Vec<u8>) -> Result<Vec<u8>> {
        let mut content = Vec::new();
        let source: SharedSource = Arc::new(data);
        Decoder::new(source, 3, &Limits::default())?.read_to_end(&mut content)?;
        Ok(content)
    }

    fn sample() -> (Vec<u8>, Vec<u8>) {
        let long = b"some text ".repeat(100);
        let data = [
            b"pbzx\0\0\0\0\0\0\x03\xe8".to_vec(),
            part(&long, true),
            part(b"xyz", false),
            part(&long, true),
        ];
        (data.concat(), [&long[..], b"xyz", &long].concat())
    }

    #[test]
    fn parts_are_joined() {
        let (data, content) = sample();
        assert!(unpack(data.clone()).unwrap() == content);
        let ended = [&data[..], &[0; 16]].concat();
        assert!(unpack(ended.clone()).unwrap() == content);
        let source: SharedSource = Arc::new(ended);
        assert_eq!(unpacked_size(&source), Some(2003));
    }

    #[test]
    fn a_small_part_can_be_longer_when_packed() {
        let data = [&b"pbzx\0\0\0\0\0\0\x03\xe8"[..], &part(b"xyz", true)].concat();
        assert!(data.len() > 50);
        assert_eq!(unpack(data).unwrap(), b"xyz");
    }

    #[test]
    fn damage_is_noticed() {
        let (data, _) = sample();
        for len in 13..data.len() {
            // Without the last part or parts the data is complete.
            let result = unpack(data[..len].to_vec());
            assert!(
                result.is_err() || result.unwrap().len() % 1003 % 1000 == 0,
                "{len}"
            );
        }
        assert_eq!(
            unpack(b"pbz".to_vec()).unwrap_err().code(),
            ErrorCode::Truncated
        );
        let mut huge = data[..12].to_vec();
        huge.extend([0x7f; 20]);
        assert_eq!(unpack(huge).unwrap_err().code(), ErrorCode::Truncated);
        for at in 12..data.len() {
            let mut damaged = data.clone();
            damaged[at] ^= 0x10;
            let _ = unpack(damaged);
        }
    }
}
