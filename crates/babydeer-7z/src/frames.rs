//! Brotli and LZ4 the way the extended versions of 7-Zip store them.
//!
//! What was packed on several threads consists of parts that do not refer to each
//! other. A frame of a kind that decoders of LZ4 pass over tells the size of each:
//!
//! ```text
//! 50 2A 4D 18 | 4 (u32) | packed size (u32) | LZ4 frame
//! 50 2A 4D 18 | 8 (u32) | packed size (u32) | "BR" | unpacked size / 64 KiB (u16) | Brotli stream
//! ```
//!
//! Otherwise there is just one LZ4 frame or Brotli stream.
//!
//! The format is that of [zstdmt](https://github.com/mcmilk/zstdmt).

use std::io::{self, BufReader, Read};

use babydeer_core::{
    Ctx, Result,
    source::{SharedSource, SourceExt},
};
use brotli_decompressor::Decompressor;
use lz4_flex::frame::FrameDecoder;

use crate::decode::{BUFFER, Stage};

const MARK: [u8; 4] = 0x184d_2a50_u32.to_le_bytes();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    Brotli,
    Lz4,
}

pub struct FramesReader {
    packed: SharedSource,
    codec: Codec,
    /// Where the next part begins.
    position: u64,
    part: Stage,
    ctx: Ctx,
}

impl FramesReader {
    pub fn new(packed: SharedSource, codec: Codec, ctx: &Ctx) -> Self {
        FramesReader {
            packed,
            codec,
            position: 0,
            part: Box::new(io::empty()),
            ctx: ctx.clone(),
        }
    }

    /// Begin with the next part. Returns false if there is none.
    fn advance(&mut self) -> Result<bool> {
        self.ctx.check_cancelled()?;
        let mut len = self.packed.size().saturating_sub(self.position);
        if len == 0 {
            return Ok(false);
        }
        let mut header = [0; 16];
        let header = match self.codec {
            Codec::Brotli => &mut header[..],
            Codec::Lz4 => &mut header[..12],
        };
        let size = header.len() as u64;
        if len >= size {
            self.packed.read_exact_at(self.position, header)?;
            if let [a, b, c, d, extra, 0, 0, 0, packed @ ..] = &*header
                && [*a, *b, *c, *d] == MARK
                && u64::from(*extra) == size - 8
                && let Some(packed) = packed.first_chunk()
            {
                self.position += size;
                len = u64::from(u32::from_le_bytes(*packed)).min(len - size);
            }
        }
        let part = self.packed.cursor_at(self.position, len);
        self.position += len;
        self.part = match self.codec {
            Codec::Brotli => Box::new(Decompressor::new(part, BUFFER)),
            Codec::Lz4 => Box::new(FrameDecoder::new(BufReader::with_capacity(BUFFER, part))),
        };
        Ok(true)
    }
}

impl Read for FramesReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            let len = self.part.read(buf)?;
            if len > 0 || !self.advance()? {
                return Ok(len);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{io::Write, sync::Arc};

    use babydeer_codecs::zstd;
    use babydeer_core::{
        Entry, Error, ErrorCode,
        engine::Engine,
        format::{Input, OpenOptions},
        reader::{Flow, Selection},
        testing::{Rng, mutate},
    };
    use lz4_flex::frame::FrameEncoder;

    use super::*;
    use crate::{
        header::{Contents, FileKind, FileRecord, NewFile, NewFolder, START_LEN, Start},
        methods,
    };

    /// The simplest Brotli stream: a block that is stored and an empty one.
    fn brotli(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        if !data.is_empty() {
            let start = (data.len() as u32 - 1) << 4 | 1 << 20;
            out.extend(&start.to_le_bytes()[..3]);
            out.extend(data);
            out.push(3);
        } else {
            out.push(6);
        }
        out
    }

    fn lz4(data: &[u8]) -> Vec<u8> {
        let mut encoder = FrameEncoder::new(Vec::new());
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }

    fn unpack(packed: Vec<u8>, codec: Codec) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        FramesReader::new(Arc::new(packed), codec, &Ctx::default()).read_to_end(&mut out)?;
        Ok(out)
    }

    #[test]
    fn parts_are_joined() {
        type Pack = fn(&[u8]) -> Vec<u8>;
        let data = Rng(5).text(150_000);
        for (codec, pack) in [(Codec::Brotli, brotli as Pack), (Codec::Lz4, lz4)] {
            // A single one without a frame around it.
            assert!(unpack(pack(&data[..60_000]), codec).unwrap() == data[..60_000]);
            assert!(unpack(Vec::new(), codec).unwrap().is_empty());

            let mut packed = Vec::new();
            for part in data.chunks(40_000).chain([&[][..]]) {
                let part = pack(part);
                packed.extend(MARK);
                packed.extend(if codec == Codec::Brotli { 8_u32 } else { 4 }.to_le_bytes());
                packed.extend((part.len() as u32).to_le_bytes());
                if codec == Codec::Brotli {
                    packed.extend(*b"BR\x01\x00");
                }
                packed.extend(part);
            }
            assert!(unpack(packed.clone(), codec).unwrap() == data, "{codec:?}");
            packed.truncate(packed.len() / 2);
            // LZ4 does not notice when whole blocks are missing.
            let cut = unpack(packed, codec);
            assert!(cut.map_or(true, |found| found.len() < data.len()));
        }
    }
    /// An archive with a block for each method, which all contain the same.
    fn archive(blocks: Vec<(u64, Vec<u8>)>, content: &[u8]) -> Vec<u8> {
        let mut contents = Contents::default();
        let mut out = vec![0; START_LEN];
        for (method, packed) in blocks {
            contents.folders.push(NewFolder {
                shape: crate::header::describe_chain(&[(method, vec![1, 0, 3])]),
                packed_sizes: vec![packed.len() as u64],
                coder_sizes: vec![content.len() as u64],
                crc: None,
                files: 1,
            });
            contents.files.push(NewFile {
                record: FileRecord {
                    name: format!("{method:x}"),
                    kind: FileKind::Empty,
                    anti: false,
                    attributes: None,
                    created: None,
                    accessed: None,
                    modified: None,
                },
                size: content.len() as u64,
                crc: Some(crc32fast::hash(content)),
            });
            out.extend(packed);
        }
        let header = contents.to_bytes();
        let start = Start {
            offset: (out.len() - START_LEN) as u64,
            size: header.len() as u64,
            crc: crc32fast::hash(&header),
        };
        out[..START_LEN].copy_from_slice(&start.to_bytes());
        out.extend(header);
        out
    }

    #[test]
    fn methods_of_extended_versions_are_known() {
        let content = Rng(6).text(3000);
        let mut encoder = zstd::Encoder::new(Vec::new(), 3, None, 1).unwrap();
        encoder.write_all(&content).unwrap();
        let archive = archive(
            vec![
                (methods::ZSTD, encoder.finish().unwrap()),
                (methods::BROTLI, brotli(&content)),
                (methods::LZ4, lz4(&content)),
                (methods::LZ5, content.clone()),
                (methods::LIZARD, content.clone()),
                (0x1234, content.clone()),
            ],
            &content,
        );
        let engine = Engine::new(crate::handlers());
        let input = Input::from_source(Arc::new(archive.clone()), "x.7z");
        let ctx = Ctx::default();
        let mut opened = engine
            .open_input(input, &OpenOptions::default(), &ctx)
            .unwrap();
        let mut results = Vec::new();
        opened
            .read_entries(
                &Selection::All,
                &ctx,
                &mut |entry: &Entry, data: &mut dyn Read| {
                    let mut found = Vec::new();
                    let error = data.read_to_end(&mut found).err().map(Error::from);
                    assert!(error.is_some() || found == content);
                    results.push((entry.method.clone().unwrap(), error));
                    Ok(Flow::Continue)
                },
            )
            .unwrap();
        for ((method, error), expected) in results.iter().zip([
            ("Zstandard", None),
            ("Brotli", None),
            ("LZ4", None),
            ("LZ5", Some("LZ5 is not supported")),
            ("Lizard", Some("Lizard is not supported")),
            ("method 1234", Some("method 1234 is not supported")),
        ]) {
            assert_eq!(method, expected.0);
            assert_eq!(error.as_ref().map(Error::message), expected.1);
            let code = error.as_ref().map(Error::code);
            assert!(code.is_none_or(|code| code == ErrorCode::UnsupportedMethod));
        }
        assert_eq!(results.len(), 6);
        mutate(&engine, &archive, "x.7z", 300);
    }
}
